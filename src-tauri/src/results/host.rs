//! One host's detail (RES-06) and the URL of one probed service.

use super::*;

/// A third-party host's flag and decision (SCOPE-11).
#[derive(Debug, Clone, Serialize, TS)]
#[ts(export)]
pub struct ThirdPartyInfo {
    /// The provider, or `unknown`.
    pub provider: String,
    /// The CNAME target that caused the flag.
    pub target: Option<String>,
    /// `held`, `probe` or `skip`.
    pub decision: String,
    /// host, provider, policy, remembered_host or remembered_provider.
    pub how: Option<String>,
    pub decided_by: Option<String>,
    #[ts(type = "number | null")]
    pub decided_at: Option<i64>,
}

/// Everything known about one host, for the inspector (RES-06).
#[derive(Debug, Clone, Serialize, TS)]
#[ts(export)]
pub struct HostDetail {
    #[ts(type = "number")]
    pub id: i64,
    pub host: String,
    pub sources: Vec<String>,
    pub resolved: bool,
    pub wildcard: bool,
    pub pending: bool,
    /// First seen in the latest completed run (RES-07).
    pub new: bool,
    /// The latest DNS answers. CNAMEs are in chain order.
    pub a: Vec<String>,
    pub aaaa: Vec<String>,
    pub cname: Vec<String>,
    /// Every probed URL of the host, all ports.
    pub http: Vec<LiveRow>,
    pub third_party: Option<ThirdPartyInfo>,
    #[ts(type = "number")]
    pub first_seen_at: i64,
    #[ts(type = "number")]
    pub last_seen_at: i64,
    #[ts(type = "number")]
    pub first_seen_run: i64,
    #[ts(type = "number")]
    pub last_seen_run: i64,
}

/// One host's details for the inspector (RES-06).
pub fn host(c: &Connection, id: i64) -> AppResult<HostDetail> {
    type Raw = (
        String,
        Option<String>,
        bool,
        bool,
        bool,
        bool,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<i64>,
        i64,
        i64,
        i64,
        i64,
    );
    let raw: Option<Raw> = c
        .query_row(
            &format!(
                "SELECT s.host, s.sources, s.resolved, s.wildcard, s.scope_state = 'pending',
                        {},
                        s.third_party, s.third_party_target, s.probe_decision, s.decided_how, s.decided_by, s.decided_at,
                        s.first_seen_at, s.last_seen_at, s.first_seen_run, s.last_seen_run
                 FROM subdomain s WHERE s.id = ?1 AND s.hidden_by_scope = 0",
                filter::is_new("s")
            ),
            [id],
            |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                    r.get(6)?,
                    r.get(7)?,
                    r.get(8)?,
                    r.get(9)?,
                    r.get(10)?,
                    r.get(11)?,
                    r.get(12)?,
                    r.get(13)?,
                    r.get(14)?,
                    r.get(15)?,
                ))
            },
        )
        .optional()?;
    let Some((host, sources, resolved, wildcard, pending, new, tp, target, decision, how, by, at, first_at, last_at, first_run, last_run)) = raw else {
        return Err(AppError::new(ErrorCode::NotFound, "This host is no longer in the engagement. It may have been removed by a scope change."));
    };
    let mut d = HostDetail {
        id,
        host,
        sources: json_list(sources),
        resolved,
        wildcard,
        pending,
        new,
        a: vec![],
        aaaa: vec![],
        cname: vec![],
        http: vec![],
        third_party: tp.map(|provider| ThirdPartyInfo {
            provider,
            target,
            decision: decision.unwrap_or_else(|| "held".into()),
            how,
            decided_by: by,
            decided_at: at,
        }),
        first_seen_at: first_at,
        last_seen_at: last_at,
        first_seen_run: first_run,
        last_seen_run: last_run,
    };
    // The latest answers only, as in Resolved; record order keeps the CNAME chain in order.
    let mut st = c.prepare(&format!("SELECT d.type, d.value FROM dns_record d WHERE {LATEST_ANSWERS} AND d.subdomain_id = ?3 ORDER BY d.id"))?;
    for rec in st.query_map(rusqlite::params![i64::MAX, i64::MAX, id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))? {
        let (kind, value) = rec?;
        match kind.as_str() {
            "A" => d.a.push(value),
            "AAAA" => d.aaaa.push(value),
            "CNAME" => d.cname.push(value),
            _ => {}
        }
    }
    let mut st = c.prepare(&format!("SELECT {} {LIVE_FROM} AND s.id = ?1 ORDER BY h.url", live_cols()))?;
    d.http = st.query_map([id], live_row)?.collect::<Result<_, _>>()?;
    Ok(d)
}

/// The URL of one probed service, for "Open in browser". Only http and https are returned, so
/// nothing else stored in a row can reach the system opener.
pub fn service_url(c: &Connection, http_id: i64) -> AppResult<String> {
    let url: Option<String> = c.query_row("SELECT url FROM http_service WHERE id = ?1", [http_id], |r| r.get(0)).optional()?;
    let url = url.ok_or_else(|| AppError::new(ErrorCode::NotFound, "This URL is no longer in the engagement."))?;
    if !crate::net::is_http_url(&url) {
        return Err(AppError::new(ErrorCode::Invalid, "Only http and https URLs can be opened in the browser."));
    }
    Ok(url)
}
