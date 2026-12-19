use super::validate::{HEADERS_MAX, RULES_MAX, VALUE_MAX, epoch_days};
use super::*;

fn header(name: &str, value: &str) -> Header {
    Header { name: name.into(), value: value.into() }
}

fn profile(headers: &[(&str, &str)]) -> ProgramProfile {
    ProgramProfile { headers: headers.iter().map(|(n, v)| header(n, v)).collect(), ..Default::default() }
}

fn issues(p: &ProgramProfile) -> Vec<ProgramIssue> {
    checked(p).err().unwrap_or_default()
}

fn only_issue(p: &ProgramProfile) -> ProgramIssue {
    let mut i = issues(p);
    assert_eq!(i.len(), 1, "{i:?}");
    i.remove(0)
}

fn db() -> (tempfile::TempDir, Connection) {
    let dir = tempfile::tempdir().unwrap();
    let mut c = crate::db::open(&dir.path().join("engagement.db")).unwrap();
    crate::db::migrate(&mut c, crate::db::ENGAGEMENT_MIGRATIONS, None).unwrap();
    (dir, c)
}

// ---------- ENG-10: header names ----------

#[test]
fn every_header_name_the_prd_refuses_is_refused() {
    for name in [
        "Host",
        "host",
        "HOST",
        "Authorization",
        "authorization",
        "Cookie",
        "COOKIE",
        "Proxy-Authorization",
        "Content-Length",
        "content-length",
        "Transfer-Encoding",
        "Proxy-Connection",
        "proxy-anything",
        "PROXY-X",
    ] {
        let i = only_issue(&profile(&[(name, "x")]));
        assert_eq!((i.field, i.index), (ProgramField::HeaderName, Some(0)), "{name}");
        assert!(i.message.contains("not allowed"), "{name}: {}", i.message);
    }
    // Names that only start like a refused one are fine.
    assert!(checked(&profile(&[("Hostname", "x"), ("X-Cookie-Id", "x"), ("Proxy", "x")])).is_ok());
}

#[test]
fn a_header_name_must_be_an_rfc_9110_token() {
    for name in ["Bad Name", "X:Y", "X Y", "caf\u{e9}", "a,b", "a;b", "a=b", "a/b", "(x)", "x\"y", "x\ty"] {
        let i = only_issue(&profile(&[(name, "x")]));
        assert_eq!(i.field, ProgramField::HeaderName, "{name}");
        assert!(i.message.contains("not a valid header name"), "{name}: {}", i.message);
    }
    for name in ["X-Bug-Bounty", "X_Test", "a", "X.Y", "A1!#$%&'*+^`|~"] {
        assert!(checked(&profile(&[(name, "x")])).is_ok(), "{name}");
    }
    // A name that starts with a hyphen could be read as a flag by a tool: refused as defence in depth.
    assert!(only_issue(&profile(&[("-proxy", "x")])).message.contains("hyphen"));
    assert!(only_issue(&profile(&[("A".repeat(101).as_str(), "x")])).message.contains("100"));
}

#[test]
fn user_agent_belongs_in_its_own_field_and_names_are_unique() {
    assert!(only_issue(&profile(&[("user-agent", "x")])).message.contains("User-Agent field"));
    let i = only_issue(&profile(&[("X-A", "1"), ("x-a", "2")]));
    assert_eq!(i.index, Some(1));
    assert!(i.message.contains("twice"));
}

// ---------- ENG-10: header values ----------

#[test]
fn a_value_cannot_hold_cr_lf_or_nul_or_exceed_1024_characters() {
    for bad in ["a\r\nX-Evil: 1", "a\nb", "a\rb", "a\0b", "a\u{7f}b", "a\u{1b}[0m"] {
        let i = only_issue(&profile(&[("X-A", bad)]));
        assert_eq!((i.field, i.index), (ProgramField::HeaderValue, Some(0)), "{bad:?}");
        assert!(i.message.contains("control characters"), "{bad:?}");
    }
    assert!(checked(&profile(&[("X-A", "a\tb")])).is_ok(), "a tab is allowed in a header value");
    assert!(checked(&profile(&[("X-A", &"v".repeat(VALUE_MAX))])).is_ok());
    let i = only_issue(&profile(&[("X-A", &"v".repeat(VALUE_MAX + 1))]));
    assert!(i.message.contains("1,024"), "{}", i.message);
    // A name with no value is refused; so is the reverse.
    assert!(only_issue(&profile(&[("X-A", "")])).message.contains("needs a value"));
    assert_eq!(only_issue(&profile(&[("", "x")])).field, ProgramField::HeaderName);
}

#[test]
fn the_length_limit_counts_the_value_as_it_is_sent() {
    let mut p = profile(&[("X-A", &"{handle}".repeat(20))]);
    p.handle = Some("h".repeat(60));
    let i = only_issue(&p);
    assert_eq!(i.field, ProgramField::HeaderValue);
    assert!(i.message.contains("once {handle} is replaced"), "{}", i.message);
    p.handle = Some("h".into());
    assert!(checked(&p).is_ok());
}

#[test]
fn at_most_ten_headers_and_blank_rows_do_not_count() {
    let ten: Vec<(String, String)> = (0..HEADERS_MAX).map(|i| (format!("X-H{i}"), "v".to_string())).collect();
    let mut p = ProgramProfile { headers: ten.iter().map(|(n, v)| header(n, v)).collect(), ..Default::default() };
    p.headers.push(header("", ""));
    p.headers.insert(0, header("  ", " "));
    let ok = checked(&p).unwrap();
    assert_eq!(ok.headers.len(), 10, "blank rows are dropped");
    p.headers.push(header("X-Eleven", "v"));
    let i = only_issue(&p);
    assert_eq!(i.field, ProgramField::Headers);
    assert!(i.message.contains("at most 10"));
}

#[test]
fn issues_keep_the_row_numbers_of_the_form() {
    // Row 0 is blank, row 1 is fine, row 2 is refused.
    let i = only_issue(&profile(&[("", ""), ("X-A", "1"), ("Host", "x")]));
    assert_eq!((i.field, i.index), (ProgramField::HeaderName, Some(2)));
}

#[test]
fn the_user_agent_follows_the_value_rules() {
    let mut p = ProgramProfile { user_agent: Some("bad\r\nagent".into()), ..Default::default() };
    assert_eq!(only_issue(&p).field, ProgramField::UserAgent);
    p.user_agent = Some("v".repeat(VALUE_MAX + 1));
    assert_eq!(only_issue(&p).field, ProgramField::UserAgent);
    p.user_agent = Some("Infomaniak-YWH-Bugbounty/{handle}".into());
    assert!(checked(&p).is_ok());
}

// ---------- ENG-09 ----------

#[test]
fn rules_are_limited_to_50000_characters_and_the_error_says_so() {
    let mut p = ProgramProfile { rules: Some("r".repeat(RULES_MAX)), ..Default::default() };
    assert!(checked(&p).is_ok());
    p.rules = Some("r".repeat(RULES_MAX + 1));
    let i = only_issue(&p);
    assert_eq!(i.field, ProgramField::Rules);
    assert!(i.message.contains("50,000") && i.message.contains("50,001"), "{}", i.message);
    // Multi-byte text is counted in characters, not bytes.
    p.rules = Some("\u{e9}".repeat(RULES_MAX));
    assert!(checked(&p).is_ok());
}

#[test]
fn rules_keep_their_line_breaks_and_are_not_changed_otherwise() {
    let p = ProgramProfile { rules: Some("  Max 10/s\r\n<b>bold</b> **x**\r\n\r\nNo DoS  ".into()), ..Default::default() };
    assert_eq!(checked(&p).unwrap().rules.as_deref(), Some("Max 10/s\n<b>bold</b> **x**\n\nNo DoS"), "stored as plain text");
    let bad = ProgramProfile { rules: Some("a\0b".into()), ..Default::default() };
    assert_eq!(only_issue(&bad).field, ProgramField::Rules);
}

#[test]
fn the_program_url_must_be_http_or_https() {
    for ok in ["https://app.intigriti.com/programs/acme", "http://example.com", "HTTPS://Example.com/x?y=1#z"] {
        assert!(checked(&ProgramProfile { url: Some(ok.into()), ..Default::default() }).is_ok(), "{ok}");
        assert!(is_http_url(ok));
    }
    for bad in [
        "ftp://example.com",
        "file:///C:/Windows/System32/calc.exe",
        "javascript:alert(1)",
        "ms-settings:",
        "https://",
        "https:///x",
        "example.com",
        "https://a b",
        "https://a.example/\ncalc",
    ] {
        let p = ProgramProfile { url: Some(bad.into()), ..Default::default() };
        assert_eq!(only_issue(&p).field, ProgramField::Url, "{bad:?}");
        assert!(!is_http_url(bad), "{bad:?}");
    }
    let long = ProgramProfile { url: Some(format!("https://a.example/{}", "x".repeat(2_100))), ..Default::default() };
    assert_eq!(only_issue(&long).field, ProgramField::Url);
}

#[test]
fn a_handle_has_a_sane_length_and_no_control_characters() {
    let mut p = ProgramProfile { handle: Some("  pentester  ".into()), ..Default::default() };
    assert_eq!(checked(&p).unwrap().handle.as_deref(), Some("pentester"));
    p.handle = Some("a".repeat(101));
    assert_eq!(only_issue(&p).field, ProgramField::Handle);
    p.handle = Some("a\r\nb".into());
    assert_eq!(only_issue(&p).field, ProgramField::Handle);
}

#[test]
fn the_rate_cap_is_a_positive_whole_number_within_the_limit() {
    let cap = |n: u32, unit| ProgramProfile { rate_cap: Some(n), rate_unit: unit, ..Default::default() };
    assert!(checked(&cap(1, RateUnit::Second)).is_ok());
    assert!(checked(&cap(2_000, RateUnit::Second)).is_ok());
    assert!(checked(&cap(120_000, RateUnit::Minute)).is_ok());
    for bad in [cap(0, RateUnit::Second), cap(2_001, RateUnit::Second), cap(120_001, RateUnit::Minute), cap(0, RateUnit::Minute)] {
        assert_eq!(only_issue(&bad).field, ProgramField::RateCap, "{bad:?}");
    }
    // A unit without a cap is not stored.
    let p = ProgramProfile { rate_unit: RateUnit::Minute, ..Default::default() };
    assert_eq!(checked(&p).unwrap().rate_unit, RateUnit::Second);
}

#[test]
fn the_scope_copied_date_must_be_a_real_yyyy_mm_dd_date() {
    for ok in ["2026-11-29", "2028-02-29", "2000-01-01"] {
        assert!(epoch_days(ok).is_some(), "{ok}");
    }
    for bad in [
        "2027-02-29",
        "2026-13-01",
        "2026-00-10",
        "2026-04-31",
        "26-11-29",
        "2026-1-1",
        "2026/11/29",
        "29 Nov 2026",
        "2026-11-29 ",
        "2026-11-2x",
        "\u{ff12}026-11-29",
    ] {
        assert!(epoch_days(bad).is_none(), "{bad:?}");
    }
    assert_eq!(epoch_days("1970-01-01"), Some(0));
    assert_eq!(epoch_days("2026-11-29"), Some(20_786));
    let p = ProgramProfile { scope_copied_at: Some("2026-02-30".into()), ..Default::default() };
    assert_eq!(only_issue(&p).field, ProgramField::ScopeCopiedAt);
}

#[test]
fn every_problem_is_reported_at_once() {
    let p = ProgramProfile {
        url: Some("ftp://x".into()),
        rate_cap: Some(0),
        headers: vec![header("Host", "x")],
        scope_copied_at: Some("soon".into()),
        ..Default::default()
    };
    let fields: Vec<_> = issues(&p).iter().map(|i| i.field).collect();
    assert_eq!(fields, vec![ProgramField::Url, ProgramField::ScopeCopiedAt, ProgramField::RateCap, ProgramField::HeaderName]);
}

#[test]
fn an_empty_profile_is_valid_and_empty() {
    let p = checked(&ProgramProfile::default()).unwrap();
    assert!(p.is_empty());
    let blank = ProgramProfile { url: Some("  ".into()), rules: Some("\n\n".into()), user_agent: Some(String::new()), ..Default::default() };
    assert!(checked(&blank).unwrap().is_empty(), "blank text is the same as nothing");
}

// ---------- storage ----------

#[test]
fn a_profile_round_trips_through_the_database() {
    let (_d, mut c) = db();
    assert!(load(&c).unwrap().is_empty());
    let p = ProgramProfile {
        platform: Some(Platform::Intigriti),
        url: Some("https://app.intigriti.com/programs/acme/acme".into()),
        handle: Some("pentester".into()),
        scope_copied_at: Some("2026-11-29".into()),
        rules: Some("Max 10/s\nHeader: X-Intigriti-Username".into()),
        rate_cap: Some(30),
        rate_unit: RateUnit::Minute,
        headers: vec![header("X-Intigriti-Username", "{handle}"), header("X-B", "2")],
        user_agent: Some("Ua/{handle}".into()),
    };
    let saved = set(&mut c, &p).unwrap();
    assert!(saved.issues.is_empty());
    assert_eq!(load(&c).unwrap(), p);
    assert_eq!(c.query_row("SELECT value FROM meta WHERE key = 'probe_rate_unit'", [], |r| r.get::<_, String>(0)).unwrap(), "minute");

    // Saving less removes what is gone: no stale key, no stale header.
    let less = ProgramProfile { platform: Some(Platform::Pentest), headers: vec![header("X-C", "3")], ..Default::default() };
    set(&mut c, &less).unwrap();
    assert_eq!(load(&c).unwrap(), less);
    let keys: i64 = c
        .query_row(
            "SELECT COUNT(*) FROM meta WHERE key LIKE 'program_%' OR key IN ('scope_copied_at', 'probe_rate_cap', 'probe_rate_unit', 'user_agent')",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(keys, 1, "only program_platform is left");
    set(&mut c, &ProgramProfile::default()).unwrap();
    assert!(load(&c).unwrap().is_empty());
}

#[test]
fn an_invalid_profile_is_not_saved() {
    let (_d, mut c) = db();
    let good = ProgramProfile { handle: Some("me".into()), ..Default::default() };
    set(&mut c, &good).unwrap();
    let r = set(&mut c, &profile(&[("Host", "x")])).unwrap();
    assert_eq!(r.issues.len(), 1);
    assert!(r.program.is_none());
    assert_eq!(load(&c).unwrap(), good, "the earlier profile is untouched");
}

#[test]
fn the_profile_lives_in_the_engagement_database() {
    // ENG-06: the database file is the only place, so deleting the engagement deletes it.
    let (_d, c) = db();
    let tables: Vec<String> =
        c.prepare("SELECT name FROM sqlite_master WHERE type = 'table'").unwrap().query_map([], |r| r.get(0)).unwrap().map(Result::unwrap).collect();
    assert!(tables.contains(&"program_header".to_string()));
}

// ---------- the Scope screen's card ----------

#[test]
fn the_stale_hint_appears_on_day_61() {
    let copied = epoch_days("2026-08-29").unwrap();
    let on = |days: i64| view(ProgramProfile { scope_copied_at: Some("2026-08-29".into()), ..Default::default() }, (copied + days) * 86_400 + 3_600);
    assert_eq!((on(0).scope_age_days, on(0).scope_stale), (Some(0), false));
    assert_eq!((on(60).scope_age_days, on(60).scope_stale), (Some(60), false), "day 60 is not yet stale");
    assert_eq!((on(61).scope_age_days, on(61).scope_stale), (Some(61), true));
    assert_eq!((on(92).scope_age_days, on(92).scope_stale), (Some(92), true), "the J7 example: 92 days");
    assert_eq!(on(-3).scope_age_days, Some(-3));
    assert!(!on(-3).scope_stale, "a date in the future is not stale");
    let none = view(ProgramProfile::default(), 0);
    assert!((none.scope_age_days, none.scope_stale, none.has_data) == (None, false, false), "no program data, no card");
    assert!(on(0).has_data);
    assert_eq!(STALE_AFTER_DAYS, 60);
}

#[test]
fn only_an_http_program_page_can_be_opened() {
    let with = |u: Option<&str>| ProgramProfile { url: u.map(Into::into), ..Default::default() };
    assert_eq!(page_url(&with(Some("https://example.com/p"))).unwrap(), "https://example.com/p");
    assert_eq!(page_url(&with(None)).unwrap_err().code, ErrorCode::NotFound);
    // A value written to the database by anything else is still refused.
    for bad in ["file:///C:/x", "javascript:alert(1)", "https://a.example/\ncalc"] {
        assert_eq!(page_url(&with(Some(bad))).unwrap_err().code, ErrorCode::Invalid, "{bad:?}");
    }
}

// ---------- what a run follows ----------

fn rules(cap: Option<u32>, unit: RateUnit) -> ProgramRules {
    ProgramRules { rate_cap: cap, rate_unit: unit, headers: Vec::new() }
}

#[test]
fn the_rate_is_the_lower_of_the_profile_and_the_cap() {
    // ENG-10: a cap of 10/s with the Thorough profile (100/s) gives -rl 10.
    assert_eq!(rules(Some(10), RateUnit::Second).rate(100), Rate::PerSecond(10));
    assert_eq!(rules(Some(10), RateUnit::Second).rate(100).flags(), ["-rl", "10"]);
    // A cap above the profile's rate changes nothing.
    assert_eq!(rules(Some(500), RateUnit::Second).rate(100), Rate::PerSecond(100));
    assert_eq!(rules(Some(100), RateUnit::Second).rate(100), Rate::PerSecond(100));
    assert_eq!(rules(None, RateUnit::Second).rate(100), Rate::PerSecond(100));
    // A profile with no limit takes the cap.
    assert_eq!(rules(Some(10), RateUnit::Second).rate(0), Rate::PerSecond(10));
}

#[test]
fn a_per_minute_cap_becomes_rlm_only_when_it_is_the_lower_one() {
    assert_eq!(rules(Some(30), RateUnit::Minute).rate(100), Rate::PerMinute(30));
    assert_eq!(rules(Some(30), RateUnit::Minute).rate(100).flags(), ["-rlm", "30"]);
    assert_eq!(rules(Some(5_999), RateUnit::Minute).rate(100), Rate::PerMinute(5_999));
    // 6,000 a minute is the profile's 100 a second: nothing to cap, so no second flag either.
    assert_eq!(rules(Some(6_000), RateUnit::Minute).rate(100), Rate::PerSecond(100));
    assert_eq!(rules(Some(60_000), RateUnit::Minute).rate(100), Rate::PerSecond(100));
    assert_eq!(rules(Some(30), RateUnit::Minute).rate(0), Rate::PerMinute(30));
}

#[test]
fn handle_is_replaced_in_values_and_the_user_agent_goes_first() {
    let p = ProgramProfile {
        handle: Some("pentester".into()),
        headers: vec![header("X-Intigriti-Username", "{handle}"), header("X-Bug-Bounty", "h1-{handle}"), header("X-Fixed", "1")],
        user_agent: Some("Infomaniak-YWH-Bugbounty/{handle}".into()),
        rate_cap: Some(10),
        ..Default::default()
    };
    let r = ProgramRules::resolve(&p).unwrap();
    let sent: Vec<String> = r.headers.iter().map(|h| format!("{}: {}", h.name, h.value)).collect();
    assert_eq!(sent, ["User-Agent: Infomaniak-YWH-Bugbounty/pentester", "X-Intigriti-Username: pentester", "X-Bug-Bounty: h1-pentester", "X-Fixed: 1"]);
    assert!(r.has_user_agent());
}

#[test]
fn a_header_that_needs_a_handle_names_itself_when_there_is_none() {
    let e = ProgramRules::resolve(&profile(&[("X-Fixed", "1"), ("X-Bug-Bounty", "h1-{handle}")])).unwrap_err();
    assert!(e.contains("X-Bug-Bounty") && e.contains("no handle is set"), "{e}");
    let ua = ProgramProfile { user_agent: Some("ua/{handle}".into()), ..Default::default() };
    assert!(ProgramRules::resolve(&ua).unwrap_err().contains("User-Agent"));
    // No {handle} used: no handle needed.
    assert!(ProgramRules::resolve(&profile(&[("X-Fixed", "1")])).is_ok());
}

#[test]
fn a_stored_profile_that_is_no_longer_valid_blocks_the_run_with_the_reason() {
    let e = ProgramRules::resolve(&profile(&[("Host", "evil.example")])).unwrap_err();
    assert!(e.contains("Host is not allowed") && e.contains("Engagement settings"), "{e}");
}

#[test]
fn the_caps_line_matches_the_prd() {
    let one = ProgramRules { rate_cap: Some(10), rate_unit: RateUnit::Second, headers: vec![header("X-Intigriti-Username", "pentester")] };
    let c = one.caps(100).unwrap();
    assert_eq!(c.line, "httpx 10/s \u{b7} 1 header");
    assert_eq!(c.rate, "10/s");
    assert_eq!(c.rate_note, "10/s (profile 100/s, program cap 10/s). The lower one is used.");
    let two = ProgramRules { headers: vec![header("A", "1"), header("B", "2")], ..one.clone() };
    assert_eq!(two.caps(100).unwrap().line, "httpx 10/s \u{b7} 2 headers");
    // A cap that does not bind shows the rate that is used.
    assert_eq!(rules(Some(500), RateUnit::Second).caps(100).unwrap().line, "httpx 100/s");
    assert_eq!(rules(Some(30), RateUnit::Minute).caps(100).unwrap().line, "httpx 30/min");
    // Headers alone, and nothing at all.
    let headers_only = ProgramRules { headers: vec![header("A", "1")], ..Default::default() };
    assert_eq!(headers_only.caps(100).unwrap().line, "1 header");
    assert!(ProgramRules::default().caps(100).is_none());
}

#[test]
fn the_scope_card_limits_count_the_user_agent_and_need_no_handle() {
    let p = ProgramProfile {
        rate_cap: Some(30),
        rate_unit: RateUnit::Minute,
        headers: vec![header("X-Bug-Bounty", "{handle}")],
        user_agent: Some("ua/{handle}".into()),
        ..Default::default()
    };
    assert_eq!(view(p, 0).limits.as_deref(), Some("httpx 30/min \u{b7} 2 headers"));
    assert_eq!(view(ProgramProfile { rate_cap: Some(10), ..Default::default() }, 0).limits.as_deref(), Some("httpx 10/s"));
    assert_eq!(view(ProgramProfile { handle: Some("h".into()), ..Default::default() }, 0).limits, None);
}
