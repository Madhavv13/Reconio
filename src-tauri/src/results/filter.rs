//! The results filter language (PRD §13, RES-04).
//!
//! `status:200,301 tech:nginx -title:"default page" host:*.dev.acme.example`
//!
//! Terms are separated by spaces and ANDed. Values separated by commas inside one term are ORed.
//! A leading `-` or `!` negates a term. Double quotes allow spaces. A term without a field is free
//! text: a substring of the host (and of the title in Live hosts).
//!
//! `compile` checks a query against a view and turns it into a SQL condition with `?`
//! placeholders. Each field maps to a fixed SQL fragment; what the user typed only ever reaches
//! SQLite as a bound parameter, never as SQL text. An error names the character it starts at, its
//! length and what was expected, so the filter bar can point at it.

use super::{LATEST_ANSWERS, View};
use crate::pipeline::orchestrator::fmt_n;
use ipnet::IpNet;
use rusqlite::Connection;
use rusqlite::functions::FunctionFlags;
use rusqlite::types::Value;
use serde::Serialize;
use std::net::IpAddr;
use ts_rs::TS;

/// The longest filter accepted, in characters.
pub const MAX_LEN: usize = 1000;

/// A filter that can't be used. `pos` and `len` count characters (not bytes) from the start.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export)]
pub struct FilterError {
    pub pos: u32,
    pub len: u32,
    pub message: String,
}

fn err(pos: usize, len: usize, message: impl Into<String>) -> FilterError {
    FilterError { pos: pos as u32, len: len as u32, message: message.into() }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    Host,
    Status,
    Title,
    Tech,
    Server,
    Ip,
    Port,
    Scheme,
    Cname,
    Cdn,
    Source,
    New,
    Wildcard,
    Error,
    ThirdParty,
}

impl Field {
    const ALL: [Field; 15] = [
        Field::Host,
        Field::Status,
        Field::Title,
        Field::Tech,
        Field::Server,
        Field::Ip,
        Field::Port,
        Field::Scheme,
        Field::Cname,
        Field::Cdn,
        Field::Source,
        Field::New,
        Field::Wildcard,
        Field::Error,
        Field::ThirdParty,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Field::Host => "host",
            Field::Status => "status",
            Field::Title => "title",
            Field::Tech => "tech",
            Field::Server => "server",
            Field::Ip => "ip",
            Field::Port => "port",
            Field::Scheme => "scheme",
            Field::Cname => "cname",
            Field::Cdn => "cdn",
            Field::Source => "source",
            Field::New => "new",
            Field::Wildcard => "wildcard",
            Field::Error => "error",
            Field::ThirdParty => "thirdparty",
        }
    }

    fn from_name(s: &str) -> Option<Field> {
        let s = s.to_ascii_lowercase();
        Field::ALL.into_iter().find(|f| f.name() == s)
    }

    /// The views a field works in (PRD §13.2).
    fn views(self) -> &'static [View] {
        use View::*;
        match self {
            Field::Host | Field::New => &[Subdomains, Resolved, Live],
            Field::Status | Field::Title | Field::Tech | Field::Server | Field::Port | Field::Scheme | Field::Cdn | Field::Error => &[Live],
            Field::Ip => &[Resolved, Live],
            Field::Cname => &[Resolved],
            Field::Source | Field::Wildcard => &[Subdomains],
            Field::ThirdParty => &[Subdomains, Resolved],
        }
    }
}

fn view_name(v: View) -> &'static str {
    match v {
        View::Subdomains => "Subdomains",
        View::Resolved => "Resolved",
        View::Live => "Live hosts",
    }
}

/// One checked value of a term.
#[derive(Debug, Clone, PartialEq)]
enum Val {
    HostExact(String),
    HostGlob(String),
    Code(u16),
    Range(u16, u16),
    NoResponse,
    /// Case-insensitive substring.
    Contains(String),
    /// Exact, already lowercase.
    Exact(String),
    Net(IpNet),
    Port(u16),
    Bool(bool),
    Decision(&'static str),
}

#[derive(Debug, Clone, PartialEq)]
struct Term {
    neg: bool,
    /// None: free text.
    field: Option<Field>,
    vals: Vec<Val>,
}

/// A compiled filter: a SQL condition over the view's tables (`s` subdomain, `h` http_service)
/// and its parameters, in order. An empty filter compiles to an empty condition.
#[derive(Debug, Clone, Default)]
pub struct Compiled {
    pub sql: String,
    pub params: Vec<Value>,
}

impl Compiled {
    pub fn is_empty(&self) -> bool {
        self.sql.is_empty()
    }
}

/// Checks a filter against a view without running it (`filter_parse`, RES-04).
pub fn check(view: View, input: &str) -> Option<FilterError> {
    parse(view, input).err()
}

/// Checks a filter and turns it into SQL for a view. `record_cut` is the highest DNS record id the
/// filter may see (the snapshot's, in Resolved); `i64::MAX` sees every record.
pub fn compile(view: View, input: &str, record_cut: i64) -> Result<Compiled, FilterError> {
    let terms = parse(view, input)?;
    let mut params = Vec::new();
    let parts: Vec<String> = terms
        .iter()
        .map(|t| {
            let ors = t.vals.iter().map(|v| frag(view, t.field, v, record_cut, &mut params)).collect::<Result<Vec<String>, _>>()?;
            let any = ors.join(" OR ");
            // A negated term keeps rows where the field is empty: NOT NULL would drop them.
            Ok(if t.neg { format!("NOT COALESCE(({any}), 0)") } else { format!("({any})") })
        })
        .collect::<Result<_, FilterError>>()?;
    Ok(Compiled { sql: parts.join(" AND "), params })
}

// ---------- parsing ----------

fn parse(view: View, input: &str) -> Result<Vec<Term>, FilterError> {
    // Count before collecting, so a huge string from the webview is never copied.
    let n = input.chars().count();
    if n > MAX_LEN {
        return Err(err(MAX_LEN, n - MAX_LEN, format!("A filter can be at most {} characters long.", fmt_n(MAX_LEN as u64))));
    }
    let s: Vec<char> = input.chars().collect();
    let mut terms = Vec::new();
    let mut i = 0;
    while i < s.len() {
        if s[i].is_whitespace() {
            i += 1;
            continue;
        }
        let start = i;
        let neg = s[i] == '-' || s[i] == '!';
        if neg {
            i += 1;
            if i >= s.len() || s[i].is_whitespace() {
                return Err(err(start, 1, format!("Expected a filter right after \"{}\", with no space.", s[start])));
            }
        }

        // Quoted free text.
        if s[i] == '"' {
            let (text, end) = quoted(&s, i)?;
            ends_term(&s, end)?;
            if !text.is_empty() {
                terms.push(Term { neg, field: None, vals: vec![Val::Contains(text)] });
            }
            i = end;
            continue;
        }

        // `word:` is a field when the word is all letters; anything else is free text, so
        // addresses like 2001:db8::1 can be searched without quotes.
        let word_start = i;
        let mut j = i;
        while j < s.len() && s[j].is_ascii_alphabetic() {
            j += 1;
        }
        if j > word_start && j < s.len() && s[j] == ':' {
            let name: String = s[word_start..j].iter().collect();
            let field = known_field(view, &name, word_start)?;
            let (vals, end) = values(field, &s, j + 1, word_start)?;
            terms.push(Term { neg, field: Some(field), vals });
            i = end;
            continue;
        }

        // Bare free text: up to the next space.
        let mut end = i;
        while end < s.len() && !s[end].is_whitespace() {
            end += 1;
        }
        terms.push(Term { neg, field: None, vals: vec![Val::Contains(s[i..end].iter().collect())] });
        i = end;
    }
    Ok(terms)
}

fn known_field(view: View, name: &str, pos: usize) -> Result<Field, FilterError> {
    let len = name.chars().count() + 1;
    let Some(field) = Field::from_name(name) else {
        let here: Vec<&str> = Field::ALL.iter().filter(|f| f.views().contains(&view)).map(|f| f.name()).collect();
        return Err(err(
            pos,
            len,
            format!(
                "There is no field called \"{name}\". Fields in {}: {}. To search for text with a colon, put it in quotes.",
                view_name(view),
                here.join(", ")
            ),
        ));
    };
    if !field.views().contains(&view) {
        let names: Vec<&str> = field.views().iter().map(|v| view_name(*v)).collect();
        let only = if names.len() == 1 { " only" } else { "" };
        return Err(err(pos, len, format!("\"{}\" works in {}{only}, not in {}.", field.name(), and_list(&names), view_name(view))));
    }
    Ok(field)
}

/// The value list after `field:`, starting at `i`. Returns the values and where the term ends.
fn values(field: Field, s: &[char], mut i: usize, term_start: usize) -> Result<(Vec<Val>, usize), FilterError> {
    let mut vals = Vec::new();
    loop {
        if i >= s.len() || s[i].is_whitespace() {
            let msg = if vals.is_empty() {
                format!("Expected a value after \"{}:\". {}", field.name(), expected(field))
            } else {
                "Expected another value after the comma.".to_string()
            };
            let (pos, len) = if vals.is_empty() { (term_start, i - term_start) } else { (i - 1, 1) };
            return Err(err(pos, len, msg));
        }
        let start = i;
        let raw: String = if s[i] == '"' {
            let (v, end) = quoted(s, i)?;
            i = end;
            v
        } else {
            while i < s.len() && !s[i].is_whitespace() && s[i] != ',' {
                i += 1;
            }
            s[start..i].iter().collect()
        };
        if raw.trim().is_empty() {
            return Err(err(start, (i - start).max(1), format!("Expected a value here. {}", expected(field))));
        }
        vals.push(value(field, raw.trim(), start, i - start)?);
        if i < s.len() && s[i] == ',' {
            i += 1;
            continue;
        }
        ends_term(s, i)?;
        return Ok((vals, i));
    }
}

/// A quoted string starting at the quote at `i`. Returns its text and the index after the
/// closing quote.
fn quoted(s: &[char], i: usize) -> Result<(String, usize), FilterError> {
    match s[i + 1..].iter().position(|&c| c == '"') {
        Some(k) => Ok((s[i + 1..i + 1 + k].iter().collect(), i + k + 2)),
        None => Err(err(i, s.len() - i, "This quote is never closed. Add a closing \" after the text.")),
    }
}

/// After a closing quote, a term ends at a space, a comma (inside a value list) or the end.
fn ends_term(s: &[char], i: usize) -> Result<(), FilterError> {
    if i < s.len() && !s[i].is_whitespace() && s[i] != ',' {
        return Err(err(i, 1, "Expected a space after the closing quote."));
    }
    Ok(())
}

fn expected(field: Field) -> &'static str {
    match field {
        Field::Host => "Use a host name, with * for any labels, like *.api.acme.example.",
        Field::Status => "Use a status code like 200, a class like 2xx, a range like 400-499, or err for no response.",
        Field::Title | Field::Tech | Field::Server | Field::Cname => "Use some text to look for.",
        Field::Ip => "Use an IP address like 203.0.113.5 or a CIDR range like 203.0.113.0/24.",
        Field::Port => "Use a port number from 1 to 65535.",
        Field::Scheme => "Use http or https.",
        Field::Cdn => "Use true, false or a CDN name.",
        Field::Source => "Use a source name like crtsh.",
        Field::New | Field::Wildcard => "Use true or false.",
        Field::Error => "Use an error kind like timeout.",
        Field::ThirdParty => "Use true, false, held, probe, skip or a provider name.",
    }
}

fn value(field: Field, raw: &str, pos: usize, len: usize) -> Result<Val, FilterError> {
    let bad = || err(pos, len.max(1), format!("\"{raw}\" isn't a valid {} value. {}", field.name(), expected(field)));
    let lower = raw.to_lowercase();
    let boolean = |s: &str| match s {
        "true" => Some(true),
        "false" => Some(false),
        _ => None,
    };
    Ok(match field {
        Field::Host => {
            let h = lower.trim_end_matches('.').to_string();
            if h.is_empty() {
                return Err(bad());
            }
            if h.contains('*') { Val::HostGlob(h) } else { Val::HostExact(h) }
        }
        Field::Status => status(&lower).ok_or_else(bad)?,
        Field::Title | Field::Tech | Field::Server | Field::Cname => Val::Contains(raw.to_string()),
        Field::Ip => match raw.parse::<IpNet>() {
            Ok(n) => Val::Net(n.trunc()),
            Err(_) => Val::Net(IpNet::from(raw.parse::<IpAddr>().map_err(|_| bad())?)),
        },
        Field::Port => match raw.parse::<u16>() {
            Ok(p) if p > 0 => Val::Port(p),
            _ => return Err(bad()),
        },
        Field::Scheme => match lower.as_str() {
            "http" | "https" => Val::Exact(lower),
            _ => return Err(bad()),
        },
        Field::Cdn => boolean(&lower).map(Val::Bool).unwrap_or(Val::Contains(raw.to_string())),
        Field::New | Field::Wildcard => Val::Bool(boolean(&lower).ok_or_else(bad)?),
        Field::Source | Field::Error => Val::Exact(lower),
        Field::ThirdParty => match lower.as_str() {
            "true" | "false" => Val::Bool(lower == "true"),
            "held" => Val::Decision("held"),
            "probe" => Val::Decision("probe"),
            "skip" => Val::Decision("skip"),
            _ => Val::Exact(lower),
        },
    })
}

/// `200`, `2xx`, `400-499` or `err`.
fn status(s: &str) -> Option<Val> {
    let code = |t: &str| t.parse::<u16>().ok().filter(|c| (100..=599).contains(c) && t.len() == 3);
    if s == "err" {
        return Some(Val::NoResponse);
    }
    if let Some(d) = s.strip_suffix("xx") {
        let d: u16 = d.parse().ok().filter(|d| (1..=5).contains(d) && s.len() == 3)?;
        return Some(Val::Range(d * 100, d * 100 + 99));
    }
    if let Some((lo, hi)) = s.split_once('-') {
        let (lo, hi) = (code(lo)?, code(hi)?);
        return (lo <= hi).then_some(Val::Range(lo, hi));
    }
    code(s).map(Val::Code)
}

// ---------- SQL ----------

/// The text range that every address of an IPv4 network ends up in, when the network ends on a dot
/// (/8, /16, /24): 203.0.10.0/24 is `203.0.10.` up to, not including, `203.0.10/`.
fn dotted_range(n: &IpNet) -> Option<(String, String)> {
    let IpNet::V4(v4) = n else { return None };
    let octets = match v4.prefix_len() {
        8 => 1,
        16 => 2,
        24 => 3,
        _ => return None,
    };
    let a = v4.network().octets();
    let head = a[..octets].iter().map(|o| o.to_string()).collect::<Vec<_>>().join(".");
    Some((format!("{head}."), format!("{head}/")))
}

/// `%text%` for LIKE, with LIKE's own wildcards escaped so they match literally.
fn like_escape(s: &str) -> String {
    s.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_")
}

fn contains(s: &str) -> Value {
    Value::Text(format!("%{}%", like_escape(s)))
}

pub(crate) const LATEST_DONE: &str = "(SELECT MAX(r.id) FROM run r WHERE r.state = 'completed')";

/// True for a row first seen in the latest completed run (RES-07). `t` is the table alias that
/// holds `first_seen_run`: `s` for a host, `h` for an HTTP response. The rows' "New" marker, the
/// inspector and the `new:` filter all use this one rule. A run that is paused or interrupted is
/// not completed yet, so its hosts become new only when it completes after Resume.
pub(crate) fn is_new(t: &str) -> String {
    format!("COALESCE({t}.first_seen_run = {LATEST_DONE}, 0)")
}

/// The SQL for one value of a term. Every value goes into `p`; the returned text is fixed per
/// (view, field, kind of value).
fn frag(view: View, field: Option<Field>, v: &Val, cut: i64, p: &mut Vec<Value>) -> Result<String, FilterError> {
    let live = view == View::Live;
    let mut push = |x: Value| p.push(x);
    Ok(match (field, v) {
        (None, Val::Contains(t)) => {
            push(contains(t));
            if live {
                push(contains(t));
                "s.host LIKE ? ESCAPE '\\' OR h.title LIKE ? ESCAPE '\\'".into()
            } else {
                "s.host LIKE ? ESCAPE '\\'".into()
            }
        }
        (Some(Field::Host), Val::HostExact(h)) => {
            push(Value::Text(h.clone()));
            "s.host = ?".into()
        }
        (Some(Field::Host), Val::HostGlob(g)) => {
            push(Value::Text(like_escape(g).replace('*', "%")));
            "s.host LIKE ? ESCAPE '\\'".into()
        }
        // The unary + keeps SQLite off ix_http_status here: a status filter often keeps most rows,
        // and reading them through that index means sorting all of them before the first page,
        // where walking the view's order stops as soon as the page is full (RES-03).
        (Some(Field::Status), Val::Code(c)) => {
            push(Value::Integer(*c as i64));
            "+h.status_code = ?".into()
        }
        (Some(Field::Status), Val::Range(lo, hi)) => {
            push(Value::Integer(*lo as i64));
            push(Value::Integer(*hi as i64));
            "+h.status_code BETWEEN ? AND ?".into()
        }
        // httpx reports 0 for a probe with no response; step A shows both as "err".
        (Some(Field::Status), Val::NoResponse) => "COALESCE(h.status_code, 0) = 0".into(),
        (Some(Field::Title), Val::Contains(t)) => {
            push(contains(t));
            "h.title LIKE ? ESCAPE '\\'".into()
        }
        (Some(Field::Server), Val::Contains(t)) => {
            push(contains(t));
            "h.web_server LIKE ? ESCAPE '\\'".into()
        }
        (Some(Field::Tech), Val::Contains(t)) => {
            // Text that is in some element is also in the stored JSON, so a plain LIKE on the column first
            // spares most rows the JSON parse. Not when the text holds a character JSON would escape.
            let plain = t.chars().all(|c| c.is_ascii() && !c.is_ascii_control() && c != '"' && c != '\\');
            if plain {
                push(contains(t));
            }
            push(contains(t));
            let exists = "EXISTS (SELECT 1 FROM json_each(h.tech) j WHERE j.value LIKE ? ESCAPE '\\')";
            if plain { format!("h.tech LIKE ? ESCAPE '\\' AND {exists}") } else { exists.into() }
        }
        (Some(Field::Ip), Val::Net(n)) => {
            if !live && let Some((lo, hi)) = dotted_range(n) {
                // A range on d.value lets SQLite read the matching records from ix_dns_value and look their
                // hosts up, where EXISTS would test every host (a CIDR filter over 250,000 hosts). The record
                // cut goes in after the range: the order of the `?` in the text.
                push(Value::Text(lo));
                push(Value::Text(hi));
                push(Value::Integer(cut));
                push(Value::Integer(cut));
                push(Value::Text(n.to_string()));
                return Ok(format!(
                    "s.id IN (SELECT d.subdomain_id FROM dns_record d WHERE d.value >= ? AND d.value < ? AND d.type IN ('A', 'AAAA') \
                     AND {LATEST_ANSWERS} AND ip_in(d.value, ?))"
                ));
            }
            if live {
                push(Value::Text(n.to_string()));
                "ip_in(h.ip, ?)".into()
            } else {
                // The record cut goes in twice before the network: the order of the `?` in the text.
                push(Value::Integer(cut));
                push(Value::Integer(cut));
                push(Value::Text(n.to_string()));
                format!(
                    "EXISTS (SELECT 1 FROM dns_record d WHERE d.subdomain_id = s.id AND {LATEST_ANSWERS} AND d.type IN ('A', 'AAAA') AND ip_in(d.value, ?))"
                )
            }
        }
        (Some(Field::Port), Val::Port(n)) => {
            push(Value::Integer(*n as i64));
            "h.port = ?".into()
        }
        (Some(Field::Scheme), Val::Exact(x)) => {
            push(Value::Text(x.clone()));
            "h.scheme = ?".into()
        }
        (Some(Field::Cname), Val::Contains(t)) => {
            push(Value::Integer(cut));
            push(Value::Integer(cut));
            push(contains(t));
            format!("EXISTS (SELECT 1 FROM dns_record d WHERE d.subdomain_id = s.id AND {LATEST_ANSWERS} AND d.type = 'CNAME' AND d.value LIKE ? ESCAPE '\\')")
        }
        (Some(Field::Cdn), Val::Bool(b)) => format!("COALESCE(h.cdn, '') {} ''", if *b { "<>" } else { "=" }),
        (Some(Field::Cdn), Val::Contains(t)) => {
            push(contains(t));
            "h.cdn LIKE ? ESCAPE '\\'".into()
        }
        // Source names are plain words, so the quoted element in the JSON text is an exact match,
        // and far cheaper than json_each over every host (RES-03).
        (Some(Field::Source), Val::Exact(x)) => {
            push(Value::Text(format!("%\"{}\"%", like_escape(x))));
            "s.sources LIKE ? ESCAPE '\\'".into()
        }
        (Some(Field::New), Val::Bool(b)) => {
            let t = if live { "h" } else { "s" };
            let is_new = is_new(t);
            if *b { is_new } else { format!("NOT {is_new}") }
        }
        (Some(Field::Wildcard), Val::Bool(b)) => format!("s.wildcard = {}", *b as i32),
        (Some(Field::Error), Val::Exact(x)) => {
            push(Value::Text(x.clone()));
            "lower(h.error) = ?".into()
        }
        (Some(Field::ThirdParty), Val::Bool(b)) => format!("s.third_party IS {}NULL", if *b { "NOT " } else { "" }),
        (Some(Field::ThirdParty), Val::Decision(d)) => {
            push(Value::Text((*d).to_string()));
            "s.probe_decision = ?".into()
        }
        (Some(Field::ThirdParty), Val::Exact(x)) => {
            push(Value::Text(x.clone()));
            "lower(s.third_party) = ?".into()
        }
        // `value` only builds the pairs above; a new pair without SQL is a bug that must show as a
        // filter error, never as a panic (the release build aborts on panic).
        _ => return Err(err(0, 0, "This filter can't be run. Try a different one.")),
    })
}

/// `ip_in(ip, net)`: true when the address is inside the network. Both are text; anything that
/// doesn't parse is false. Registered on each connection that runs a filter.
pub fn register(c: &Connection) -> rusqlite::Result<()> {
    c.create_scalar_function("ip_in", 2, FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC, |ctx| {
        let ip: Option<String> = ctx.get(0)?;
        let net: Option<String> = ctx.get(1)?;
        Ok(match (ip.and_then(|s| s.parse::<IpAddr>().ok()), net.and_then(|s| s.parse::<IpNet>().ok())) {
            (Some(ip), Some(net)) => net.contains(&ip),
            _ => false,
        })
    })
}

fn and_list(names: &[&str]) -> String {
    match names {
        [] => String::new(),
        [a] => a.to_string(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn ok(view: View, q: &str) -> Vec<Term> {
        parse(view, q).unwrap_or_else(|e| panic!("{q:?} failed: {e:?}"))
    }

    fn bad(view: View, q: &str) -> FilterError {
        parse(view, q).expect_err(q)
    }

    #[test]
    fn the_prd_example_parses() {
        let t = ok(View::Live, r#"status:200,301 tech:nginx -title:"default page" host:*.dev.acme.example"#);
        assert_eq!(t.len(), 4);
        assert_eq!(t[0].vals, [Val::Code(200), Val::Code(301)]);
        assert_eq!(t[1].vals, [Val::Contains("nginx".into())]);
        assert!(t[2].neg);
        assert_eq!(t[2].vals, [Val::Contains("default page".into())]);
        assert_eq!(t[3].vals, [Val::HostGlob("*.dev.acme.example".into())]);
    }

    #[test]
    fn status_forms() {
        let v = |q: &str| ok(View::Live, q)[0].vals.clone();
        assert_eq!(v("status:2xx"), [Val::Range(200, 299)]);
        assert_eq!(v("status:400-499"), [Val::Range(400, 499)]);
        assert_eq!(v("status:ERR,404"), [Val::NoResponse, Val::Code(404)]);
        for b in ["status:abc", "status:6xx", "status:99", "status:499-400", "status:2000", "status:20x"] {
            assert!(bad(View::Live, b).message.contains("status code like 200"), "{b}");
        }
    }

    #[test]
    fn negation_with_dash_or_bang_and_free_text() {
        let t = ok(View::Subdomains, "!new:true admin \"two words\" -dev");
        assert!(t[0].neg && t[3].neg);
        assert_eq!((t[1].field, &t[1].vals), (None, &vec![Val::Contains("admin".into())]));
        assert_eq!(t[2].vals, [Val::Contains("two words".into())]);
        // An address with colons is free text, not a field.
        assert_eq!(ok(View::Resolved, "2001:db8::1")[0].field, None);
    }

    #[test]
    fn errors_point_at_the_problem() {
        // Character positions, not bytes: the é before it is one character.
        let e = bad(View::Live, "é status:abc");
        assert_eq!((e.pos, e.len), (9, 3));
        let e = bad(View::Live, "tech:nginx foo:bar");
        assert_eq!((e.pos, e.len), (11, 4));
        assert!(e.message.contains("no field called \"foo\""));
        let e = bad(View::Live, "status:");
        assert_eq!((e.pos, e.len), (0, 7));
        assert!(e.message.starts_with("Expected a value after \"status:\""));
        let e = bad(View::Live, "status:200,");
        assert_eq!(e.pos, 10);
        let e = bad(View::Live, "title:\"open");
        assert_eq!((e.pos, e.len), (6, 5));
        assert!(e.message.contains("never closed"));
        let e = bad(View::Live, "- admin");
        assert_eq!((e.pos, e.len), (0, 1));
        let e = bad(View::Live, "title:\"a\"b");
        assert_eq!(e.pos, 9);
    }

    #[test]
    fn a_field_from_another_view_is_named() {
        let e = bad(View::Subdomains, "status:200");
        assert_eq!((e.pos, e.len), (0, 7));
        assert_eq!(e.message, "\"status\" works in Live hosts only, not in Subdomains.");
        let e = bad(View::Subdomains, "ip:203.0.113.5");
        assert_eq!(e.message, "\"ip\" works in Resolved and Live hosts, not in Subdomains.");
        let e = bad(View::Resolved, "nope:1");
        assert!(e.message.contains("Fields in Resolved: host, ip, cname, new, thirdparty."), "{}", e.message);
    }

    #[test]
    fn values_are_checked() {
        assert_eq!(ok(View::Live, "ip:203.0.113.77/24")[0].vals, [Val::Net("203.0.113.0/24".parse().unwrap())]);
        assert_eq!(ok(View::Live, "ip:2001:db8::1")[0].vals, [Val::Net("2001:db8::1/128".parse().unwrap())]);
        assert_eq!(ok(View::Live, "HOST:Api.Acme.Example.")[0].vals, [Val::HostExact("api.acme.example".into())]);
        assert_eq!(ok(View::Subdomains, "thirdparty:held,Shopify")[0].vals, [Val::Decision("held"), Val::Exact("shopify".into())]);
        for b in ["ip:300.1.1.1", "ip:10.0.0.0/40", "port:0", "port:99999", "scheme:ftp", "new:maybe"] {
            let view = if b.starts_with("new") { View::Subdomains } else { View::Live };
            assert!(parse(view, b).is_err(), "{b}");
        }
        assert!(parse(View::Subdomains, "wildcard:yes").is_err());
    }

    #[test]
    fn empty_and_too_long() {
        assert!(ok(View::Live, "   ").is_empty());
        assert!(ok(View::Live, "\"\"").is_empty());
        let e = bad(View::Live, &"a".repeat(MAX_LEN + 5));
        assert_eq!((e.pos, e.len), (MAX_LEN as u32, 5));
    }

    #[test]
    fn values_never_become_sql() {
        let c = compile(View::Live, r#"title:"'; DROP TABLE subdomain; --" host:*.a_b.example tech:50%"#, i64::MAX).unwrap();
        assert!(!c.sql.contains("DROP"));
        assert_eq!(c.params[0], Value::Text("%'; DROP TABLE subdomain; --%".into()));
        assert_eq!(c.params[1], Value::Text("%.a\\_b.example".into()));
        assert_eq!(c.params[2], Value::Text("%50\\%%".into()));
        assert_eq!(c.sql.matches('?').count(), c.params.len());
    }

    proptest! {
        #[test]
        fn never_panics_and_errors_stay_inside(q in "\\PC{0,60}") {
            for view in [View::Subdomains, View::Resolved, View::Live] {
                match compile(view, &q, i64::MAX) {
                    Ok(c) => prop_assert_eq!(c.sql.matches('?').count(), c.params.len()),
                    Err(e) => prop_assert!((e.pos + e.len) as usize <= q.chars().count().max(1)),
                }
            }
        }

        #[test]
        fn field_grammar_never_panics(q in "(-|!)?(host|status|ip|port|tech|new|thirdparty|cdn|source):[a-z0-9.*/\"x,-]{0,12}( [a-z]{1,4})?") {
            for view in [View::Subdomains, View::Resolved, View::Live] {
                let _ = compile(view, &q, i64::MAX);
            }
        }
    }
}
