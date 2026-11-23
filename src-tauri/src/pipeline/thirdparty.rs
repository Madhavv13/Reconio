//! Third-party hosts (PRD §12.4, SCOPE-11). A host can be in scope by name and still be served
//! by someone else: `shop.acme.example` with a CNAME to `acme-shop.myshopify.com`. Probing it
//! sends requests to Shopify. After resolve, every in-scope host's CNAME chain is checked; a
//! flagged host is held before the probe stage (policy Ask), probed or skipped, and a remembered
//! decision applies first. Third-party checks never change the scope decision.

use super::store::RunDb;
use super::Stage;
use crate::db;
use crate::error::{AppError, AppResult, ErrorCode};
use crate::scope::{Effect, Matcher};
use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::OnceLock;
use ts_rs::TS;

pub const UNKNOWN: &str = "Unknown third party";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export)]
pub enum ProviderClass {
    /// Serves the client's own site; not flagged unless the engagement says so.
    Cdn,
    /// Cloud load balancers and traffic managers; treated like a CDN (proposed).
    Cloud,
    /// A service run by someone else for the client; always flagged.
    Hosted,
    /// In no row of the provider list; always flagged.
    Unknown,
}

#[derive(Debug, Clone, Deserialize)]
struct Row {
    suffix: String,
    provider: String,
    class: ProviderClass,
}

#[derive(Deserialize)]
struct List {
    providers: Vec<Row>,
}

fn list() -> &'static [Row] {
    static L: OnceLock<Vec<Row>> = OnceLock::new();
    L.get_or_init(|| serde_json::from_str::<List>(include_str!("providers.json")).map(|l| l.providers).unwrap_or_default())
}

/// The provider a CNAME target belongs to: the row with the longest matching suffix.
pub fn provider_of(target: &str) -> Option<(&'static str, ProviderClass)> {
    list()
        .iter()
        .filter(|r| target == r.suffix || target.ends_with(&format!(".{}", r.suffix)))
        .max_by_key(|r| r.suffix.len())
        .map(|r| (r.provider.as_str(), r.class))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export)]
pub enum Policy {
    Ask,
    Probe,
    Skip,
}

impl Policy {
    pub fn as_str(self) -> &'static str {
        match self {
            Policy::Ask => "ask",
            Policy::Probe => "probe",
            Policy::Skip => "skip",
        }
    }
    pub fn parse(s: &str) -> Policy {
        match s {
            "probe" => Policy::Probe,
            "skip" => Policy::Skip,
            _ => Policy::Ask,
        }
    }
}

/// The engagement setting "Hosts that point to a third party" (SCOPE-11, §12.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct TpPolicy {
    pub policy: Policy,
    pub cdn_as_third_party: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export)]
pub enum TpDecision {
    Probe,
    Skip,
}

impl TpDecision {
    pub fn as_str(self) -> &'static str {
        match self {
            TpDecision::Probe => "probe",
            TpDecision::Skip => "skip",
        }
    }
}

/// Why a host is flagged.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Flag {
    pub provider: String,
    pub class: ProviderClass,
    /// The first flagged target in the chain.
    pub target: String,
    /// Set when the target matches an out-of-scope rule (§12.4 step 2; Q13: held, not dropped).
    pub out_rule: Option<String>,
}

/// §12.4: walks the CNAME chain and returns the first target that makes the host a third-party host.
pub fn classify(chain: &[String], m: &Matcher, cdn_as_third_party: bool) -> Option<Flag> {
    for t in chain {
        if let Some(rule) = m.match_name(Effect::Out, t) {
            let (provider, class) = provider_of(t).map(|(p, c)| (p.to_string(), c)).unwrap_or((UNKNOWN.to_string(), ProviderClass::Unknown));
            return Some(Flag { provider, class, target: t.clone(), out_rule: Some(rule.pattern.clone()) });
        }
        if m.match_name(Effect::In, t).is_some() {
            continue; // internal: www.acme.example → web.acme.example
        }
        match provider_of(t) {
            Some((_, ProviderClass::Cdn | ProviderClass::Cloud)) if !cdn_as_third_party => continue,
            Some((p, c)) => return Some(Flag { provider: p.to_string(), class: c, target: t.clone(), out_rule: None }),
            None => return Some(Flag { provider: UNKNOWN.to_string(), class: ProviderClass::Unknown, target: t.clone(), out_rule: None }),
        }
    }
    None
}

/// Remembered decisions of an engagement, and its policy: what a run applies before holding.
#[derive(Debug, Clone)]
pub struct TpConfig {
    pub policy: TpPolicy,
    pub hosts: HashMap<String, TpDecision>,
    pub providers: HashMap<String, TpDecision>,
}

impl TpConfig {
    /// What happens to a flagged host: (decision, how). None means held for review.
    pub fn decide(&self, host: &str, provider: &str) -> (Option<TpDecision>, &'static str) {
        if let Some(d) = self.hosts.get(host) {
            return (Some(*d), "remembered_host");
        }
        if provider != UNKNOWN {
            if let Some(d) = self.providers.get(provider) {
                return (Some(*d), "remembered_provider");
            }
        }
        match self.policy.policy {
            Policy::Ask => (None, "policy"),
            Policy::Probe => (Some(TpDecision::Probe), "policy"),
            Policy::Skip => (Some(TpDecision::Skip), "policy"),
        }
    }
}

#[derive(Debug, Clone, Serialize, TS)]
#[ts(export)]
pub struct Remembered {
    #[ts(type = "number")]
    pub id: i64,
    /// `host` or `provider`.
    pub match_kind: String,
    pub value: String,
    pub decision: TpDecision,
    pub decided_by: String,
    #[ts(type = "number")]
    pub decided_at: i64,
}

#[derive(Debug, Clone, Serialize, TS)]
#[ts(export)]
pub struct TpHost {
    pub host: String,
    pub chain: Vec<String>,
    pub ips: Vec<String>,
    /// `held`, `probe` or `skip`.
    pub decision: String,
    /// How it was decided: host, provider, policy, remembered_host, remembered_provider.
    pub how: Option<String>,
    pub decided_by: Option<String>,
    #[ts(type = "number | null")]
    pub decided_at: Option<i64>,
    /// Whether httpx has probed it in this run.
    pub probed: bool,
}

#[derive(Debug, Clone, Serialize, TS)]
#[ts(export)]
pub struct TpGroup {
    pub provider: String,
    pub class: ProviderClass,
    /// The out-of-scope rule a target matched, if any (§12.4 step 2).
    pub out_rule: Option<String>,
    pub hosts: Vec<TpHost>,
}

#[derive(Debug, Clone, Serialize, TS)]
#[ts(export)]
pub struct ThirdPartyView {
    #[ts(type = "number | null")]
    pub run_id: Option<i64>,
    pub policy: TpPolicy,
    pub held: u32,
    pub groups: Vec<TpGroup>,
    pub remembered: Vec<Remembered>,
}

#[derive(Debug, Clone, Deserialize, TS)]
#[ts(export)]
pub struct HostChoice {
    pub host: String,
    pub decision: TpDecision,
}

#[derive(Debug, Clone, Deserialize, TS)]
#[ts(export)]
pub struct ProviderChoice {
    pub provider: String,
    pub decision: TpDecision,
}

impl RunDb {
    pub fn tp_policy(&self) -> AppResult<TpPolicy> {
        let get = |k: &str| -> AppResult<Option<String>> {
            Ok(self.conn.query_row("SELECT value FROM meta WHERE key = ?1", [k], |r| r.get(0)).optional()?)
        };
        Ok(TpPolicy {
            policy: get("third_party_policy")?.map(|v| Policy::parse(&v)).unwrap_or(Policy::Ask),
            cdn_as_third_party: get("cdn_as_third_party")?.as_deref() == Some("1"),
        })
    }

    pub fn set_tp_policy(&self, p: TpPolicy) -> AppResult<()> {
        self.conn.execute("INSERT OR REPLACE INTO meta (key, value) VALUES ('third_party_policy', ?1)", [p.policy.as_str()])?;
        self.conn.execute(
            "INSERT OR REPLACE INTO meta (key, value) VALUES ('cdn_as_third_party', ?1)",
            [if p.cdn_as_third_party { "1" } else { "0" }],
        )?;
        Ok(())
    }

    pub fn remembered(&self) -> AppResult<Vec<Remembered>> {
        let mut st = self.conn.prepare(
            "SELECT id, match_kind, value, decision, decided_by, decided_at FROM third_party_decision ORDER BY decided_at DESC",
        )?;
        let rows = st
            .query_map([], |r| {
                let d: String = r.get(3)?;
                Ok(Remembered {
                    id: r.get(0)?,
                    match_kind: r.get(1)?,
                    value: r.get(2)?,
                    decision: if d == "probe" { TpDecision::Probe } else { TpDecision::Skip },
                    decided_by: r.get(4)?,
                    decided_at: r.get(5)?,
                })
            })?
            .collect::<Result<_, _>>()?;
        Ok(rows)
    }

    pub fn tp_config(&self) -> AppResult<TpConfig> {
        let mut c = TpConfig { policy: self.tp_policy()?, hosts: HashMap::new(), providers: HashMap::new() };
        for r in self.remembered()? {
            if r.match_kind == "host" {
                c.hosts.insert(r.value, r.decision);
            } else {
                c.providers.insert(r.value, r.decision);
            }
        }
        Ok(c)
    }

    pub fn forget(&self, id: i64) -> AppResult<()> {
        if self.conn.execute("DELETE FROM third_party_decision WHERE id = ?1", [id])? == 0 {
            return Err(AppError::new(ErrorCode::NotFound, "That decision no longer exists."));
        }
        Ok(())
    }

    /// Marks a host as a third-party host, with what was decided for it. `None` is held.
    pub fn set_third_party(c: &rusqlite::Connection, host: &str, flag: Option<&Flag>, decision: Option<TpDecision>, how: &str) -> rusqlite::Result<()> {
        match flag {
            None => {
                c.execute(
                    "UPDATE subdomain SET third_party = NULL, third_party_target = NULL, probe_decision = NULL,
                       decided_by = NULL, decided_at = NULL, decided_how = NULL WHERE host = ?1",
                    [host],
                )?;
            }
            Some(f) => {
                let d = decision.map(|d| d.as_str()).unwrap_or("held");
                let by = (how != "policy" || decision.is_some()).then(crate::engagements::os_user);
                let at = decision.map(|_| db::now());
                c.execute(
                    "UPDATE subdomain SET third_party = ?2, third_party_target = ?3, probe_decision = ?4,
                       decided_by = ?5, decided_at = ?6, decided_how = ?7 WHERE host = ?1",
                    params![host, f.provider, f.target, d, by, at, decision.map(|_| how)],
                )?;
            }
        }
        Ok(())
    }

    pub fn held_count(&self, run: i64) -> AppResult<u32> {
        let n: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM subdomain WHERE last_seen_run = ?1 AND probe_decision = 'held'",
            [run],
            |r| r.get(0),
        )?;
        Ok(n.max(0) as u32)
    }

    /// The review list for a run, grouped by provider (§12.4).
    pub fn third_party_view(&self, run: Option<i64>) -> AppResult<ThirdPartyView> {
        let policy = self.tp_policy()?;
        let remembered = self.remembered()?;
        let Some(run) = run else {
            return Ok(ThirdPartyView { run_id: None, policy, held: 0, groups: Vec::new(), remembered });
        };
        let m = Matcher::new(&self.rules()?);
        let probed: HashSet<String> = self
            .chunks(run, Stage::Probe)?
            .into_iter()
            .filter(|(_, st, _)| st == "done")
            .flat_map(|(_, _, i)| i)
            .collect();
        let mut st = self.conn.prepare(
            "SELECT s.id, s.host, s.third_party, s.third_party_target, s.probe_decision, s.decided_how, s.decided_by, s.decided_at
             FROM subdomain s WHERE s.last_seen_run = ?1 AND s.third_party IS NOT NULL ORDER BY s.third_party, s.host",
        )?;
        type Raw = (i64, String, String, Option<String>, Option<String>, Option<String>, Option<String>, Option<i64>);
        let rows: Vec<Raw> = st
            .query_map([run], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?)))?
            .collect::<Result<_, _>>()?;
        let mut rec = self.conn.prepare_cached("SELECT type, value FROM dns_record WHERE subdomain_id = ?1 ORDER BY rowid")?;
        let mut groups: BTreeMap<String, TpGroup> = BTreeMap::new();
        let mut held = 0;
        for (id, host, provider, target, decision, how, by, at) in rows {
            let mut chain = Vec::new();
            let mut ips = Vec::new();
            for r in rec.query_map([id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))? {
                let (t, v) = r?;
                if t == "CNAME" { chain.push(v) } else { ips.push(v) }
            }
            let decision = decision.unwrap_or_else(|| "held".into());
            if decision == "held" {
                held += 1;
            }
            let target = target.unwrap_or_default();
            let g = groups.entry(provider.clone()).or_insert_with(|| TpGroup {
                class: if provider == UNKNOWN { ProviderClass::Unknown } else { provider_of(&target).map(|(_, c)| c).unwrap_or(ProviderClass::Unknown) },
                out_rule: m.match_name(Effect::Out, &target).map(|r| r.pattern.clone()),
                provider,
                hosts: Vec::new(),
            });
            g.hosts.push(TpHost { probed: probed.contains(&host), host, chain, ips, decision, how, decided_by: by, decided_at: at });
        }
        // Providers with held hosts first; Unknown last among them.
        let mut groups: Vec<TpGroup> = groups.into_values().collect();
        groups.sort_by_key(|g| (!g.hosts.iter().any(|h| h.decision == "held"), g.provider == UNKNOWN));
        Ok(ThirdPartyView { run_id: Some(run), policy, held, groups, remembered })
    }

    /// Applies the user's choices for a run (SCOPE-11). Provider choices cover that provider's
    /// held hosts; host choices win. With `remember`, they are stored for later runs; a choice
    /// for "Unknown third party" is remembered per host only. Returns the hosts to probe now.
    pub fn decide(&self, run: i64, hosts: &[HostChoice], providers: &[ProviderChoice], remember: bool) -> AppResult<Vec<String>> {
        let by = crate::engagements::os_user();
        let now = db::now();
        let tx = self.conn.unchecked_transaction()?;
        let mut decided: HashMap<String, (TpDecision, &str)> = HashMap::new();
        for p in providers {
            let mut st = tx.prepare("SELECT host FROM subdomain WHERE last_seen_run = ?1 AND third_party = ?2 AND probe_decision = 'held'")?;
            let list: Vec<String> = st.query_map(params![run, p.provider], |r| r.get(0))?.collect::<Result<_, _>>()?;
            if remember && p.provider == UNKNOWN {
                for h in &list {
                    tx.execute(
                        "INSERT INTO third_party_decision (match_kind, value, decision, decided_by, decided_at) VALUES ('host', ?1, ?2, ?3, ?4)
                         ON CONFLICT (match_kind, value) DO UPDATE SET decision = excluded.decision, decided_by = excluded.decided_by, decided_at = excluded.decided_at",
                        params![h, p.decision.as_str(), by, now],
                    )?;
                }
            }
            for h in list {
                decided.insert(h, (p.decision, "provider"));
            }
            if remember {
                if p.provider != UNKNOWN {
                    tx.execute(
                        "INSERT INTO third_party_decision (match_kind, value, decision, decided_by, decided_at) VALUES ('provider', ?1, ?2, ?3, ?4)
                         ON CONFLICT (match_kind, value) DO UPDATE SET decision = excluded.decision, decided_by = excluded.decided_by, decided_at = excluded.decided_at",
                        params![p.provider, p.decision.as_str(), by, now],
                    )?;
                }
            }
        }
        for h in hosts {
            decided.insert(h.host.clone(), (h.decision, "host"));
            if remember {
                tx.execute(
                    "INSERT INTO third_party_decision (match_kind, value, decision, decided_by, decided_at) VALUES ('host', ?1, ?2, ?3, ?4)
                     ON CONFLICT (match_kind, value) DO UPDATE SET decision = excluded.decision, decided_by = excluded.decided_by, decided_at = excluded.decided_at",
                    params![h.host, h.decision.as_str(), by, now],
                )?;
            }
        }
        let mut probe = Vec::new();
        for (host, (d, how)) in &decided {
            let n = tx.execute(
                "UPDATE subdomain SET probe_decision = ?2, decided_by = ?3, decided_at = ?4, decided_how = ?5
                 WHERE host = ?1 AND last_seen_run = ?6 AND third_party IS NOT NULL",
                params![host, d.as_str(), by, now, how, run],
            )?;
            if n > 0 && *d == TpDecision::Probe {
                probe.push(host.clone());
            }
        }
        tx.commit()?;
        probe.sort();
        Ok(probe)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scope::Rule;

    fn m(ins: &[&str], outs: &[&str]) -> Matcher {
        let mut rules: Vec<Rule> = ins.iter().map(|s| Rule::from_input(s, Effect::In).unwrap()).collect();
        rules.extend(outs.iter().map(|s| Rule::from_input(s, Effect::Out).unwrap()));
        Matcher::new(&rules)
    }
    fn chain(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    /// §12.4 and the regression corpus: internal, CDN, hosted, unknown and out-of-scope targets.
    #[test]
    fn classifies_cname_chains() {
        let m = m(&["acme.example", "*.acme.example"], &["*.zendesk.com"]);
        assert_eq!(classify(&chain(&["web.acme.example"]), &m, false), None, "internal target");
        assert_eq!(classify(&chain(&["d3k2.cloudfront.net"]), &m, false), None, "CDN is not flagged by default");
        let cdn = classify(&chain(&["d3k2.cloudfront.net"]), &m, true).unwrap();
        assert_eq!((cdn.provider.as_str(), cdn.class), ("Amazon CloudFront", ProviderClass::Cdn));
        let shop = classify(&chain(&["acme-shop.myshopify.com", "shops.myshopify.com"]), &m, false).unwrap();
        assert_eq!((shop.provider.as_str(), shop.target.as_str()), ("Shopify", "acme-shop.myshopify.com"));
        let unknown = classify(&chain(&["lb-7731.pagehost.example"]), &m, false).unwrap();
        assert_eq!(unknown.class, ProviderClass::Unknown);
        let out = classify(&chain(&["acme.zendesk.com"]), &m, false).unwrap();
        assert_eq!(out.out_rule.as_deref(), Some("*.zendesk.com"), "an out-of-scope target always flags (Q13: held)");
        // An internal hop then a hosted one: the first flagged target is stored.
        let mixed = classify(&chain(&["www.acme.example", "acme.github.io"]), &m, false).unwrap();
        assert_eq!(mixed.provider, "GitHub Pages");
        assert_eq!(classify(&[], &m, false), None);
    }

    #[test]
    fn remembered_host_beats_provider_beats_policy() {
        let mut c = TpConfig { policy: TpPolicy { policy: Policy::Ask, cdn_as_third_party: false }, hosts: HashMap::new(), providers: HashMap::new() };
        assert_eq!(c.decide("shop.acme.example", "Shopify"), (None, "policy"));
        c.providers.insert("Shopify".into(), TpDecision::Skip);
        assert_eq!(c.decide("shop.acme.example", "Shopify"), (Some(TpDecision::Skip), "remembered_provider"));
        c.hosts.insert("shop.acme.example".into(), TpDecision::Probe);
        assert_eq!(c.decide("shop.acme.example", "Shopify"), (Some(TpDecision::Probe), "remembered_host"));
        c.providers.insert(UNKNOWN.into(), TpDecision::Probe);
        assert_eq!(c.decide("x.acme.example", UNKNOWN), (None, "policy"), "Unknown is never decided per provider");
    }

    #[test]
    fn provider_list_loads() {
        assert!(list().len() > 50);
        assert_eq!(provider_of("acme.zendesk.com").map(|p| p.0), Some("Zendesk"));
        assert_eq!(provider_of("x.custom.intercom.help").map(|p| p.0), Some("Intercom"));
        assert_eq!(provider_of("example.com"), None);
    }
}
