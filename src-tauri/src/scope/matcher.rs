//! The scope matcher (PRD §12.2, §12.3). Out of scope always wins.

use super::{Effect, Kind, Rule};
use ipnet::IpNet;
use serde::Serialize;
use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use ts_rs::TS;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export)]
pub enum Verdict {
    In,
    Out,
    /// Check 2 only: no hostname rule matched, but in-scope IP or CIDR rules exist, so the
    /// host is resolved and decided at check 3 with its IPs (SCOPE-10).
    Pending,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum Reason {
    /// The hostname matches an in-scope rule.
    InRule,
    /// A resolved IP matches an in-scope IP or CIDR rule.
    IpInRule,
    /// The hostname matches an out-of-scope rule.
    OutRule,
    /// A resolved IP matches an out-of-scope IP or CIDR rule.
    IpOutRule,
    /// Nothing in scope matches.
    NoInScopeMatch,
    /// Waiting for resolved IPs (SCOPE-10).
    AwaitingIps,
    /// A resolved IP is a private, local or special address (loopback, RFC 1918, link-local,
    /// CGNAT, cloud metadata, multicast, ...) and no in-scope IP or CIDR rule covers it.
    PrivateAddress,
    /// httpx connected to an address that dnsx did not record for the host: its own lookup gave
    /// a different answer than the one that passed check 3.
    DnsMismatch,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export)]
pub struct Decision {
    pub verdict: Verdict,
    pub reason: Reason,
    /// The rule that decided it, if one did.
    pub rule: Option<Rule>,
}

#[derive(Debug, Clone)]
enum Seg {
    /// `*` as a whole first or last label: one or more labels.
    Multi,
    /// A label, where each `*` matches one or more characters inside the label.
    Label(String),
}

fn compile_pattern(p: &str) -> Vec<Seg> {
    let labels: Vec<&str> = p.split('.').collect();
    let last = labels.len() - 1;
    labels.iter().enumerate().map(|(i, l)| if *l == "*" && (i == 0 || i == last) { Seg::Multi } else { Seg::Label(l.to_string()) }).collect()
}

/// Matches one label against a pattern where each `*` stands for one or more characters.
///
/// Linear in the label length times the pattern length: when a literal fails, the match returns to
/// the last `*` only and lets it take one more character, instead of trying every split of every
/// star (which is exponential: ten stars against a 63-character label was seconds). A `*` needs at
/// least one character, so it is handled as "one character, then any number more".
fn glob_label(p: &[u8], s: &[u8]) -> bool {
    let (mut pi, mut si) = (0usize, 0usize);
    // Where to resume if a literal fails: the pattern position after the last star, and the label
    // position that star has reached.
    let mut last_star: Option<(usize, usize)> = None;
    while si < s.len() {
        match p.get(pi) {
            Some(b'*') => {
                pi += 1;
                si += 1;
                last_star = Some((pi, si));
            }
            Some(&c) if c == s[si] => {
                pi += 1;
                si += 1;
            }
            _ => match last_star {
                Some((star_pi, star_si)) => {
                    pi = star_pi;
                    si = star_si + 1;
                    last_star = Some((star_pi, si));
                }
                None => return false,
            },
        }
    }
    // The label is used up; a star left in the pattern would need one more character.
    pi == p.len()
}

fn match_segs(segs: &[Seg], labels: &[&str]) -> bool {
    match segs.first() {
        None => labels.is_empty(),
        Some(Seg::Multi) => (1..=labels.len()).any(|k| match_segs(&segs[1..], &labels[k..])),
        Some(Seg::Label(g)) => !labels.is_empty() && glob_label(g.as_bytes(), labels[0].as_bytes()) && match_segs(&segs[1..], &labels[1..]),
    }
}

/// An address in its one canonical form: an IPv4-mapped IPv6 address (`::ffff:10.0.0.5`) is the
/// IPv4 address it carries. Without this, `::ffff:10.0.0.5` escapes an out-of-scope `10.0.0.0/8`
/// and the private-address guard, although the connection goes to 10.0.0.5.
pub fn canonical_ip(ip: &IpAddr) -> IpAddr {
    ip.to_canonical()
}

fn is_local_v4(ip: &Ipv4Addr) -> bool {
    let o = ip.octets();
    ip.is_unspecified()
        || o[0] == 0 // 0.0.0.0/8, "this network"
        || ip.is_loopback() // 127.0.0.0/8
        || ip.is_private() // 10/8, 172.16/12, 192.168/16
        || ip.is_link_local() // 169.254/16, which holds the cloud metadata address 169.254.169.254
        || (o[0] == 100 && (o[1] & 0xc0) == 64) // 100.64.0.0/10, carrier-grade NAT
        || ip.is_multicast() // 224.0.0.0/4
        || o[0] >= 240 // 240.0.0.0/4, reserved, and the broadcast address 255.255.255.255
}

/// The IPv4 address an IPv6 address carries inside it, for the forms a gateway turns back into IPv4:
/// NAT64 (`64:ff9b::/96`), 6to4 (`2002::/16`) and the old IPv4-compatible form (`::a.b.c.d`).
fn embedded_v4(ip: &Ipv6Addr) -> Option<Ipv4Addr> {
    let b = ip.octets();
    let s = ip.segments();
    if s[..6] == [0x64, 0xff9b, 0, 0, 0, 0] || s[..6] == [0, 0, 0, 0, 0, 0] {
        return Some(Ipv4Addr::new(b[12], b[13], b[14], b[15]));
    }
    if s[0] == 0x2002 {
        return Some(Ipv4Addr::new(b[2], b[3], b[4], b[5]));
    }
    None
}

/// True for an address a recon run must never send traffic to unless the user put it in scope by an
/// IP or CIDR rule: loopback, unspecified, private (RFC 1918, fc00::/7), link-local (169.254/16,
/// fe80::/10), carrier-grade NAT (100.64/10), cloud metadata (169.254.169.254, fd00:ec2::254),
/// multicast and broadcast. An IPv6 address that carries one of these (IPv4-mapped, NAT64, 6to4)
/// counts too. A hostile or misconfigured DNS answer can point a name in scope at the user's own
/// network or at a cloud metadata service; this is what stops the request.
pub fn is_local_address(ip: &IpAddr) -> bool {
    match canonical_ip(ip) {
        IpAddr::V4(v4) => is_local_v4(&v4),
        IpAddr::V6(v6) => {
            let seg0 = v6.segments()[0];
            v6.is_unspecified()
                || v6.is_loopback()
                || (seg0 & 0xfe00) == 0xfc00 // fc00::/7, unique local, which holds fd00:ec2::254
                || (seg0 & 0xffc0) == 0xfe80 // fe80::/10, link-local
                || (seg0 & 0xffc0) == 0xfec0 // fec0::/10, site-local (deprecated, still routed by some networks)
                || v6.is_multicast() // ff00::/8
                || embedded_v4(&v6).is_some_and(|v4| is_local_v4(&v4))
        }
    }
}

/// Rules indexed for fast lookup, one set per effect.
#[derive(Default)]
struct Side {
    domains: HashMap<String, usize>,
    wildcard_bases: HashMap<String, usize>,
    patterns: Vec<(Vec<Seg>, usize)>,
    nets: Vec<(IpNet, usize)>,
}

impl Side {
    fn match_name(&self, host: &str) -> Option<usize> {
        if let Some(&i) = self.domains.get(host) {
            return Some(i);
        }
        let mut rest = host;
        while let Some(p) = rest.find('.') {
            rest = &rest[p + 1..];
            if let Some(&i) = self.wildcard_bases.get(rest) {
                return Some(i);
            }
        }
        if self.patterns.is_empty() {
            return None;
        }
        let labels: Vec<&str> = host.split('.').collect();
        self.patterns.iter().find(|(segs, _)| match_segs(segs, &labels)).map(|(_, i)| *i)
    }

    /// `ip` must already be canonical (`canonical_ip`).
    fn match_ip(&self, ip: &IpAddr) -> Option<usize> {
        self.nets.iter().find(|(n, _)| n.contains(ip)).map(|(_, i)| *i)
    }
}

pub struct Matcher {
    rules: Vec<Rule>,
    ins: Side,
    outs: Side,
}

impl Matcher {
    pub fn new(rules: &[Rule]) -> Matcher {
        let mut m = Matcher { rules: rules.to_vec(), ins: Side::default(), outs: Side::default() };
        for (i, r) in rules.iter().enumerate() {
            let side = if r.effect == Effect::In { &mut m.ins } else { &mut m.outs };
            match r.kind {
                Kind::Domain => {
                    side.domains.entry(r.normalized.clone()).or_insert(i);
                }
                Kind::Wildcard => {
                    let base = r.normalized.trim_start_matches("*.").to_string();
                    side.wildcard_bases.entry(base).or_insert(i);
                }
                Kind::Pattern => side.patterns.push((compile_pattern(&r.normalized), i)),
                // Rules are stored canonical (normalize.rs); canonicalise again here so a rule saved
                // by an older build, or written straight into the database, matches the same way.
                Kind::Ip => {
                    if let Ok(ip) = r.normalized.parse::<IpAddr>() {
                        side.nets.push((IpNet::from(canonical_ip(&ip)), i));
                    }
                }
                Kind::Cidr => {
                    if let Ok(n) = r.normalized.parse::<IpNet>() {
                        side.nets.push((super::normalize::canonical_net(n), i));
                    }
                }
            }
        }
        m
    }

    pub fn rules(&self) -> &[Rule] {
        &self.rules
    }

    pub fn has_in_rule(&self) -> bool {
        self.rules.iter().any(|r| r.effect == Effect::In)
    }

    pub fn has_in_ip_rule(&self) -> bool {
        !self.ins.nets.is_empty()
    }

    fn decision(&self, verdict: Verdict, reason: Reason, rule: Option<usize>) -> Decision {
        Decision { verdict, reason, rule: rule.map(|i| self.rules[i].clone()) }
    }

    /// Index of the rule with this effect whose hostname part matches `host`.
    pub fn match_name(&self, effect: Effect, host: &str) -> Option<&Rule> {
        let side = if effect == Effect::In { &self.ins } else { &self.outs };
        side.match_name(host).map(|i| &self.rules[i])
    }

    /// A wildcard rule with this effect whose base is a proper parent of `host`.
    pub fn wildcard_above(&self, effect: Effect, host: &str) -> Option<&Rule> {
        let side = if effect == Effect::In { &self.ins } else { &self.outs };
        let mut rest = host;
        while let Some(p) = rest.find('.') {
            rest = &rest[p + 1..];
            if let Some(&i) = side.wildcard_bases.get(rest) {
                return Some(&self.rules[i]);
            }
        }
        None
    }

    /// An out-of-scope wildcard or pattern rule that covers every host under `root`
    /// (scope check 1, SCOPE-08). An out-of-scope *domain* rule for the root itself does not
    /// block enumeration: it excludes only that one host.
    pub fn out_namespace_rule(&self, root: &str) -> Option<&Rule> {
        if let Some(&i) = self.outs.wildcard_bases.get(root) {
            return Some(&self.rules[i]);
        }
        let probe = self.outs.match_name(root)?;
        (self.rules[probe].kind != Kind::Domain).then(|| &self.rules[probe])
    }

    /// Check 2: a hostname before its IPs are known (§12.3).
    pub fn decide_host(&self, host: &str) -> Decision {
        if let Some(i) = self.outs.match_name(host) {
            return self.decision(Verdict::Out, Reason::OutRule, Some(i));
        }
        if let Some(i) = self.ins.match_name(host) {
            return self.decision(Verdict::In, Reason::InRule, Some(i));
        }
        if self.has_in_ip_rule() {
            return self.decision(Verdict::Pending, Reason::AwaitingIps, None);
        }
        self.decision(Verdict::Out, Reason::NoInScopeMatch, None)
    }

    /// The full decision with resolved IPs (checks 3 and 4). `host` is None for a bare IP.
    ///
    /// Every IP is made canonical first, so `::ffff:10.0.0.5` is judged as 10.0.0.5. A private or
    /// local address (`is_local_address`) is refused unless an in-scope IP or CIDR rule covers it,
    /// even when the hostname is in scope: a name in scope must not lead a request into the user's
    /// own network or to a cloud metadata service. An out-of-scope rule still wins over everything.
    pub fn decide(&self, host: Option<&str>, ips: &[IpAddr]) -> Decision {
        let ips: Vec<IpAddr> = ips.iter().map(canonical_ip).collect();
        if let Some(i) = host.and_then(|h| self.outs.match_name(h)) {
            return self.decision(Verdict::Out, Reason::OutRule, Some(i));
        }
        if let Some(i) = ips.iter().find_map(|ip| self.outs.match_ip(ip)) {
            return self.decision(Verdict::Out, Reason::IpOutRule, Some(i));
        }
        if ips.iter().any(|ip| is_local_address(ip) && self.ins.match_ip(ip).is_none()) {
            return self.decision(Verdict::Out, Reason::PrivateAddress, None);
        }
        if let Some(i) = host.and_then(|h| self.ins.match_name(h)) {
            return self.decision(Verdict::In, Reason::InRule, Some(i));
        }
        if let Some(i) = ips.iter().find_map(|ip| self.ins.match_ip(ip)) {
            return self.decision(Verdict::In, Reason::IpInRule, Some(i));
        }
        self.decision(Verdict::Out, Reason::NoInScopeMatch, None)
    }

    /// The first address that decided a drop, for the drop log: the one an out-of-scope rule covers,
    /// or the first private or local one. None when no address is to blame.
    pub fn blamed_ip(&self, d: &Decision, ips: &[IpAddr]) -> Option<IpAddr> {
        let ips = ips.iter().map(canonical_ip);
        match d.reason {
            Reason::IpOutRule => ips.into_iter().find(|ip| self.outs.match_ip(ip).is_some()),
            Reason::PrivateAddress => ips.into_iter().find(|ip| is_local_address(ip) && self.ins.match_ip(ip).is_none()),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(ins: &[&str], outs: &[&str]) -> Matcher {
        let mut rules = Vec::new();
        for s in ins {
            rules.push(Rule::from_input(s, Effect::In).unwrap());
        }
        for s in outs {
            rules.push(Rule::from_input(s, Effect::Out).unwrap());
        }
        Matcher::new(&rules)
    }

    #[test]
    fn wildcard_matches_any_depth_but_not_its_base() {
        let s = m(&["*.acme.example"], &[]);
        assert_eq!(s.decide_host("a.acme.example").verdict, Verdict::In);
        assert_eq!(s.decide_host("a.b.acme.example").verdict, Verdict::In);
        assert_eq!(s.decide_host("acme.example").verdict, Verdict::Out);
        assert_eq!(s.decide_host("xacme.example").verdict, Verdict::Out);
    }

    #[test]
    fn out_always_wins() {
        let s = m(&["*.acme.example"], &["*.legacy.acme.example"]);
        let d = s.decide_host("x.legacy.acme.example");
        assert_eq!((d.verdict, d.reason), (Verdict::Out, Reason::OutRule));
        assert_eq!(d.rule.unwrap().normalized, "*.legacy.acme.example");
        assert_eq!(s.decide_host("legacy.acme.example").verdict, Verdict::In);
    }

    #[test]
    fn pattern_forms() {
        let s = m(&["api-*.acme.example", "*.dev.*.acme.example", "www.acme.*", "*hpe.com"], &[]);
        assert_eq!(s.decide_host("api-eu.acme.example").verdict, Verdict::In);
        assert_eq!(s.decide_host("api-eu.x.acme.example").verdict, Verdict::Out);
        assert_eq!(s.decide_host("api-.acme.example").verdict, Verdict::Out);
        assert_eq!(s.decide_host("a.dev.eu.acme.example").verdict, Verdict::In);
        assert_eq!(s.decide_host("a.b.dev.eu.acme.example").verdict, Verdict::In);
        assert_eq!(s.decide_host("dev.eu.acme.example").verdict, Verdict::Out);
        assert_eq!(s.decide_host("www.acme.co.uk").verdict, Verdict::In);
        assert_eq!(s.decide_host("www.acme").verdict, Verdict::Out);
        assert_eq!(s.decide_host("xhpe.com").verdict, Verdict::In);
        assert_eq!(s.decide_host("mail.hpe.com").verdict, Verdict::Out);
    }

    #[test]
    fn pending_hosts_are_decided_by_ip_scope_10() {
        let s = m(&["acme.example", "203.0.113.0/24"], &[]);
        assert_eq!(s.decide_host("vpn.acme.example").verdict, Verdict::Pending);
        let vpn = s.decide(Some("vpn.acme.example"), &["203.0.113.5".parse().unwrap()]);
        assert_eq!((vpn.verdict, vpn.reason), (Verdict::In, Reason::IpInRule));
        let mail = s.decide(Some("mail.acme.example"), &["198.51.100.7".parse().unwrap()]);
        assert_eq!((mail.verdict, mail.reason), (Verdict::Out, Reason::NoInScopeMatch));
        let none = m(&["acme.example"], &[]);
        assert_eq!(none.decide_host("vpn.acme.example").verdict, Verdict::Out);
    }

    #[test]
    fn out_ip_drops_an_in_host() {
        let s = m(&["*.acme.example"], &["203.0.113.200/29"]);
        let d = s.decide(Some("a.acme.example"), &["203.0.113.201".parse().unwrap()]);
        assert_eq!((d.verdict, d.reason), (Verdict::Out, Reason::IpOutRule));
    }

    #[test]
    fn ipv6_cidr() {
        let s = m(&["2001:db8::/32"], &[]);
        assert_eq!(s.decide(None, &["2001:db8:1::5".parse().unwrap()]).verdict, Verdict::In);
        assert_eq!(s.decide(None, &["2001:db9::5".parse().unwrap()]).verdict, Verdict::Out);
    }

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    /// Every range the guard refuses, with one address inside it and one just outside.
    #[test]
    fn the_private_range_guard_covers_every_range() {
        let local = [
            ("loopback v4", "127.0.0.1"),
            ("loopback v4 end", "127.255.255.254"),
            ("loopback v6", "::1"),
            ("unspecified v4", "0.0.0.0"),
            ("this network", "0.1.2.3"),
            ("unspecified v6", "::"),
            ("rfc1918 10/8", "10.0.0.5"),
            ("rfc1918 172.16/12 start", "172.16.0.1"),
            ("rfc1918 172.16/12 end", "172.31.255.254"),
            ("rfc1918 192.168/16", "192.168.1.1"),
            ("unique local fc00::/7", "fc00::1"),
            ("unique local fd", "fd12:3456::1"),
            ("link-local v4", "169.254.1.1"),
            ("link-local v6", "fe80::1"),
            ("link-local v6 end", "febf::1"),
            ("site-local v6", "fec0::1"),
            ("cgnat start", "100.64.0.1"),
            ("cgnat end", "100.127.255.254"),
            ("aws metadata v4", "169.254.169.254"),
            ("aws metadata v6", "fd00:ec2::254"),
            ("multicast v4", "224.0.0.1"),
            ("multicast v4 end", "239.255.255.255"),
            ("multicast v6", "ff02::1"),
            ("reserved", "240.0.0.1"),
            ("broadcast", "255.255.255.255"),
            ("mapped private", "::ffff:10.0.0.5"),
            ("mapped loopback", "::ffff:127.0.0.1"),
            ("mapped metadata", "::ffff:169.254.169.254"),
            ("nat64 private", "64:ff9b::a00:5"),
            ("6to4 private", "2002:c0a8:101::1"),
            ("ipv4-compatible private", "::10.0.0.5"),
        ];
        for (name, a) in local {
            assert!(is_local_address(&ip(a)), "{name}: {a}");
        }
        let public = [
            ("just below 10/8", "9.255.255.255"),
            ("just above 10/8", "11.0.0.1"),
            ("just below 172.16/12", "172.15.255.255"),
            ("just above 172.16/12", "172.32.0.1"),
            ("just below 192.168/16", "192.167.255.255"),
            ("just above 192.168/16", "192.169.0.1"),
            ("just below cgnat", "100.63.255.255"),
            ("just above cgnat", "100.128.0.1"),
            ("just below link-local", "169.253.255.255"),
            ("just above link-local", "169.255.0.1"),
            ("just below multicast", "223.255.255.255"),
            ("documentation 203.0.113/24", "203.0.113.5"),
            ("documentation 198.51.100/24", "198.51.100.7"),
            ("documentation 192.0.2/24", "192.0.2.1"),
            ("public v6", "2606:4700::1111"),
            ("documentation v6", "2001:db8::1"),
            ("below fc00::/7", "fbff::1"),
            ("mapped public", "::ffff:8.8.8.8"),
            ("nat64 public", "64:ff9b::808:808"),
            ("6to4 public", "2002:808:808::1"),
            ("dns", "1.1.1.1"),
        ];
        for (name, a) in public {
            assert!(!is_local_address(&ip(a)), "{name}: {a}");
        }
    }

    /// A name in scope that resolves to a private address is refused, unless an in-scope IP or CIDR
    /// rule names that address; an out-of-scope rule still wins.
    #[test]
    fn a_private_answer_is_refused_unless_an_ip_rule_covers_it() {
        let s = m(&["*.acme.example"], &[]);
        for a in ["10.0.0.5", "127.0.0.1", "169.254.169.254", "fd00:ec2::254", "100.64.1.1", "::ffff:10.0.0.5", "224.0.0.1", "255.255.255.255"] {
            let d = s.decide(Some("a.acme.example"), &[ip("203.0.113.5"), ip(a)]);
            assert_eq!((d.verdict, d.reason, d.rule.is_none()), (Verdict::Out, Reason::PrivateAddress, true), "{a}");
            assert_eq!(s.blamed_ip(&d, &[ip("203.0.113.5"), ip(a)]), Some(ip(a).to_canonical()));
        }
        assert_eq!(s.decide(Some("a.acme.example"), &[ip("203.0.113.5")]).verdict, Verdict::In);
        // An explicit in-scope rule for the address allows it, and only that address.
        let internal = m(&["*.acme.example", "10.0.0.0/8"], &[]);
        assert_eq!(internal.decide(Some("a.acme.example"), &[ip("10.1.2.3")]).verdict, Verdict::In);
        assert_eq!(internal.decide(Some("a.acme.example"), &[ip("::ffff:10.1.2.3")]).verdict, Verdict::In, "mapped form of a covered address");
        assert_eq!(internal.decide(Some("a.acme.example"), &[ip("10.1.2.3"), ip("192.168.0.1")]).reason, Reason::PrivateAddress);
        let single = m(&["*.acme.example", "127.0.0.1"], &[]);
        assert_eq!(single.decide(Some("a.acme.example"), &[ip("127.0.0.1")]).verdict, Verdict::In);
        assert_eq!(single.decide(Some("a.acme.example"), &[ip("127.0.0.2")]).verdict, Verdict::Out);
        // Out of scope wins over an in-scope rule for the same address.
        let both = m(&["10.0.0.0/8"], &["10.0.0.0/24"]);
        assert_eq!(both.decide(None, &[ip("10.0.0.9")]).reason, Reason::IpOutRule);
        // A bare private IP in the test box is refused too.
        assert_eq!(s.decide(None, &[ip("192.168.1.1")]).reason, Reason::PrivateAddress);
    }

    /// `::ffff:10.0.0.5` is 10.0.0.5: it must not slip past an out-of-scope IPv4 CIDR.
    #[test]
    fn mapped_addresses_are_judged_as_ipv4() {
        let s = m(&["*.acme.example", "10.0.0.0/8"], &["10.9.0.0/16"]);
        let d = s.decide(Some("a.acme.example"), &[ip("::ffff:10.9.1.1")]);
        assert_eq!((d.verdict, d.reason), (Verdict::Out, Reason::IpOutRule));
        assert_eq!(d.rule.unwrap().normalized, "10.9.0.0/16");
        // The rule may be written in the mapped form too.
        let mapped_rule = m(&["*.acme.example"], &["::ffff:203.0.113.0/120"]);
        assert_eq!(mapped_rule.decide(Some("a.acme.example"), &[ip("203.0.113.9")]).reason, Reason::IpOutRule);
        assert_eq!(mapped_rule.decide(Some("a.acme.example"), &[ip("::ffff:203.0.113.9")]).reason, Reason::IpOutRule);
        let mapped_ip = m(&["*.acme.example"], &["::ffff:203.0.113.9"]);
        assert_eq!(mapped_ip.decide(Some("a.acme.example"), &[ip("203.0.113.9")]).reason, Reason::IpOutRule);
        // A rule saved by an older build in non-canonical form still matches.
        let old = Rule { id: None, kind: Kind::Ip, effect: Effect::Out, pattern: "x".into(), normalized: "::ffff:203.0.113.9".into(), note: None };
        let host = Rule::from_input("*.acme.example", Effect::In).unwrap();
        assert_eq!(Matcher::new(&[host, old]).decide(Some("a.acme.example"), &[ip("203.0.113.9")]).reason, Reason::IpOutRule);
    }

    #[test]
    fn glob_labels_behave_as_before() {
        for (p, s, want) in [
            ("a*", "ab", true),
            ("a*", "a", false),
            ("*", "x", true),
            ("*", "", false),
            ("", "", true),
            ("a*c", "abc", true),
            ("a*c", "ac", false),
            ("a*c", "abcbc", true),
            ("a*b*c", "axbyc", true),
            ("a*b*c", "abc", false),
            ("*a*", "xax", true),
            ("*a*", "ax", false),
            ("**", "ab", true),
            ("*-eu", "api-eu", true),
            ("api-*", "api-", false),
        ] {
            assert_eq!(glob_label(p.as_bytes(), s.as_bytes()), want, "{p} vs {s}");
        }
    }

    /// Ten stars against a 63-character label took seconds when each star tried every split.
    #[test]
    fn a_pattern_with_many_stars_is_fast() {
        let stars = "a*".repeat(10);
        let s = m(&[&format!("{stars}b.acme.example")], &[]);
        let host = format!("{}.acme.example", "a".repeat(63));
        let t = std::time::Instant::now();
        for _ in 0..20 {
            assert_eq!(s.decide_host(&host).verdict, Verdict::Out);
        }
        assert!(t.elapsed() < std::time::Duration::from_millis(10), "took {:?}", t.elapsed());
        let hit = format!("{}b.acme.example", "a".repeat(40));
        assert_eq!(s.decide_host(&hit).verdict, Verdict::In);
    }
}
