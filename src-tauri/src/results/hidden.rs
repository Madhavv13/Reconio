//! Results hidden by scope (SCOPE-07). When the scope rules change, hosts found by earlier runs may
//! now be out of scope. They are hidden, not deleted: the views, the counts, copy and export all
//! leave out a host whose `hidden_by_scope` is 1, and a later rule change that brings the host back
//! into scope shows it again. The decision is the scope matcher's, read-only, so it is made the
//! same way as in a run (check 3: the host name and its latest A and AAAA answers).

use super::LATEST_ANSWERS;
use crate::error::AppResult;
use crate::scope::{Matcher, Rule, Verdict};
use rusqlite::{Connection, params};
use std::collections::HashMap;
use std::net::IpAddr;

/// What a scope change did to the stored hosts.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Impact {
    /// Hosts hidden by this change.
    pub newly_hidden: u32,
    /// Hosts that were hidden and are in scope again.
    pub shown_again: u32,
    /// Hosts hidden now, in all.
    pub hidden: u32,
}

/// Decides every stored host against `rules` and writes `hidden_by_scope` where it changed. Run it
/// inside the transaction that changes the rules, so the rules and the hidden hosts never disagree.
pub fn recompute(c: &Connection, rules: &[Rule]) -> AppResult<Impact> {
    let matcher = Matcher::new(rules);

    // Each host's latest answers, in one pass.
    let mut ips: HashMap<i64, Vec<IpAddr>> = HashMap::new();
    {
        let mut st = c.prepare(&format!("SELECT d.subdomain_id, d.value FROM dns_record d WHERE {LATEST_ANSWERS} AND d.type IN ('A', 'AAAA')"))?;
        let mut rows = st.query(params![i64::MAX, i64::MAX])?;
        while let Some(r) = rows.next()? {
            if let Ok(ip) = r.get::<_, String>(1)?.parse::<IpAddr>() {
                ips.entry(r.get(0)?).or_default().push(ip);
            }
        }
    }

    let mut impact = Impact::default();
    let mut changes: Vec<(i64, bool)> = Vec::new();
    {
        let mut st = c.prepare("SELECT id, host, hidden_by_scope FROM subdomain")?;
        let mut rows = st.query([])?;
        while let Some(r) = rows.next()? {
            let (id, host, was): (i64, String, bool) = (r.get(0)?, r.get(1)?, r.get(2)?);
            let decision = match ips.get(&id) {
                Some(found) => matcher.decide(Some(&host), found),
                // Not resolved yet: only the name is known. A host that IP rules could still bring
                // in stays visible, as a pending host.
                None => matcher.decide_host(&host),
            };
            let hide = decision.verdict == Verdict::Out;
            impact.hidden += u32::from(hide);
            if hide != was {
                changes.push((id, hide));
                if hide {
                    impact.newly_hidden += 1;
                } else {
                    impact.shown_again += 1;
                }
            }
        }
    }
    let mut set = c.prepare("UPDATE subdomain SET hidden_by_scope = ?2 WHERE id = ?1")?;
    for (id, hide) in changes {
        set.execute(params![id, hide])?;
    }
    Ok(impact)
}
