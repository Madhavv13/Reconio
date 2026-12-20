use super::*;
use crate::pipeline::store::RunDb;
use crate::results::testutil::*;
use crate::results::{ResultsQuery, View};

fn ctx() -> Context {
    Context { engagement: "acme.example".into(), exported_at: 1_700_000_000 }
}

fn spec(view: View, filter: &str, preset: Preset, format: Format) -> Spec {
    Spec { view, filter: filter.into(), preset, format, as_of: None }
}

fn run(c: &Connection, s: &Spec) -> (String, u32) {
    let mut buf = Vec::new();
    let n = write(c, s, &ctx(), &mut buf).unwrap_or_else(|e| panic!("{s:?}: {e}"));
    (String::from_utf8(buf).unwrap(), n)
}

fn out(c: &Connection, view: View, preset: Preset, format: Format) -> String {
    run(c, &spec(view, "", preset, format)).0
}

fn filtered(c: &Connection, view: View, filter: &str, preset: Preset, format: Format) -> String {
    run(c, &spec(view, filter, preset, format)).0
}

/// Lines with a line break after each, as the text formats write them.
fn lines(l: &[&str]) -> String {
    l.iter().map(|x| format!("{x}\n")).collect()
}

/// The seed with tech, CDN and a third-party host, and fixed times so exports are exact.
fn seeded() -> (tempfile::TempDir, RunDb) {
    let (d, db) = db();
    seed_more(&db);
    db.conn.execute_batch("UPDATE subdomain SET first_seen_at = 1700000000, last_seen_at = 1700003600;").unwrap();
    (d, db)
}

const META: &str = r#"{
  "meta": {
    "engagement": "acme.example",
    "view": "VIEW",
    "preset": "PRESET",
    "filter": "",
    "exported_at": "2023-11-14T22:13:20Z",
    "reconio": "VERSION"
  },
  "rows": ["#;

/// A JSON export: the `meta` header, then each row on its own line.
fn json(view: &str, preset: &str, rows: &[&str]) -> String {
    let head = META.replace("VIEW", view).replace("PRESET", preset).replace("VERSION", env!("CARGO_PKG_VERSION"));
    let body: Vec<String> = rows.iter().map(|r| format!("    {r}")).collect();
    format!("{head}\n{}\n  ]\n}}\n", body.join(",\n"))
}

// ---------- every preset in every format ----------

#[test]
fn host_list_in_every_format() {
    let (_d, db) = seeded();
    let c = &db.conn;
    // Live hosts has two URLs for b: the host appears once.
    assert_eq!(out(c, View::Live, Preset::Hosts, Format::Txt), lines(&["a.acme.example", "b.acme.example"]));
    assert_eq!(out(c, View::Live, Preset::Hosts, Format::Csv), "host\r\na.acme.example\r\nb.acme.example\r\n");
    assert_eq!(out(c, View::Live, Preset::Hosts, Format::Json), json("live", "hosts", &[r#"{"host":"a.acme.example"}"#, r#"{"host":"b.acme.example"}"#]));
    assert_eq!(out(c, View::Live, Preset::Hosts, Format::Jsonl), lines(&[r#"{"host":"a.acme.example"}"#, r#"{"host":"b.acme.example"}"#]));
    assert_eq!(out(c, View::Live, Preset::Hosts, Format::Md), lines(&["| host |", "|---|", "| a.acme.example |", "| b.acme.example |"]));
    // The other views list their hosts in host order.
    assert_eq!(out(c, View::Subdomains, Preset::Hosts, Format::Txt), lines(&["a.acme.example", "b.acme.example", "c.acme.example", "w.dev.acme.example"]));
    assert_eq!(out(c, View::Resolved, Preset::Hosts, Format::Txt), lines(&["a.acme.example", "b.acme.example"]));
}

#[test]
fn url_list_in_every_format() {
    let (_d, db) = seeded();
    let c = &db.conn;
    let urls = [B8080, A, B];
    assert_eq!(out(c, View::Live, Preset::Urls, Format::Txt), lines(&urls));
    assert_eq!(out(c, View::Live, Preset::Urls, Format::Csv), format!("url\r\n{B8080}\r\n{A}\r\n{B}\r\n"));
    let objects: Vec<String> = urls.iter().map(|u| format!(r#"{{"url":"{u}"}}"#)).collect();
    let objects: Vec<&str> = objects.iter().map(String::as_str).collect();
    assert_eq!(out(c, View::Live, Preset::Urls, Format::Json), json("live", "urls", &objects));
    assert_eq!(out(c, View::Live, Preset::Urls, Format::Jsonl), lines(&objects));
    assert_eq!(out(c, View::Live, Preset::Urls, Format::Md), lines(&["| url |", "|---|", &format!("| {B8080} |"), &format!("| {A} |"), &format!("| {B} |")]));
}

#[test]
fn nuclei_list_leaves_out_error_and_wildcard_rows() {
    let (_d, db) = seeded();
    let c = &db.conn;
    // b:8080 got no response, so Nuclei has nothing to scan there.
    assert_eq!(out(c, View::Live, Preset::Nuclei, Format::Txt), lines(&[A, B]));
    assert_eq!(out(c, View::Live, Preset::Nuclei, Format::Csv), format!("url\r\n{A}\r\n{B}\r\n"));
    assert_eq!(out(c, View::Live, Preset::Nuclei, Format::Jsonl), lines(&[&format!(r#"{{"url":"{A}"}}"#), &format!(r#"{{"url":"{B}"}}"#)]));
    // A host later found to be a wildcard answer drops out of Nuclei but stays in the URL list.
    db.conn.execute("UPDATE subdomain SET wildcard = 1 WHERE host = 'b.acme.example'", []).unwrap();
    assert_eq!(out(c, View::Live, Preset::Nuclei, Format::Txt), lines(&[A]));
    assert_eq!(out(c, View::Live, Preset::Urls, Format::Txt), lines(&[B8080, A, B]));
    // A row with a status but also an error (a failed TLS handshake after a redirect) is an error row.
    db.conn.execute("UPDATE http_service SET error = 'tls' WHERE url = ?1", [A]).unwrap();
    assert!(out(c, View::Live, Preset::Nuclei, Format::Txt).is_empty());
}

#[test]
fn full_csv_in_every_format() {
    let (_d, db) = seeded();
    let c = &db.conn;
    let head = "url,host,status,title,tech,server,ip,content_length,response_ms,cdn,content_type,location,error";
    let rows = [
        "http://b.acme.example:8080,b.acme.example,,,,nginx,203.0.113.5,,120,,,,timeout",
        "https://a.acme.example,a.acme.example,200,Home,Nginx;React,nginx,203.0.113.5,512,120,cloudflare,,,",
        "https://b.acme.example,b.acme.example,403,Default Page,Apache,nginx,203.0.113.5,90,120,,,,",
    ];
    let csv: String = std::iter::once(head).chain(rows).map(|l| format!("{l}\r\n")).collect();
    assert_eq!(out(c, View::Live, Preset::Csv, Format::Csv), csv);

    let objects = [
        r#"{"url":"http://b.acme.example:8080","host":"b.acme.example","status":null,"title":null,"tech":[],"server":"nginx","ip":"203.0.113.5","content_length":null,"response_ms":120,"cdn":null,"content_type":null,"location":null,"error":"timeout"}"#,
        r#"{"url":"https://a.acme.example","host":"a.acme.example","status":200,"title":"Home","tech":["Nginx","React"],"server":"nginx","ip":"203.0.113.5","content_length":512,"response_ms":120,"cdn":"cloudflare","content_type":null,"location":null,"error":null}"#,
        r#"{"url":"https://b.acme.example","host":"b.acme.example","status":403,"title":"Default Page","tech":["Apache"],"server":"nginx","ip":"203.0.113.5","content_length":90,"response_ms":120,"cdn":null,"content_type":null,"location":null,"error":null}"#,
    ];
    assert_eq!(out(c, View::Live, Preset::Csv, Format::Json), json("live", "csv", &objects));
    assert_eq!(out(c, View::Live, Preset::Csv, Format::Jsonl), lines(&objects));
    let md = lines(&[
        &format!("| {} |", head.replace(',', " | ")),
        &format!("|{}", "---|".repeat(13)),
        "| http://b.acme.example:8080 | b.acme.example |  |  |  | nginx | 203.0.113.5 |  | 120 |  |  |  | timeout |",
        "| https://a.acme.example | a.acme.example | 200 | Home | Nginx, React | nginx | 203.0.113.5 | 512 | 120 | cloudflare |  |  |  |",
        "| https://b.acme.example | b.acme.example | 403 | Default Page | Apache | nginx | 203.0.113.5 | 90 | 120 |  |  |  |  |",
    ]);
    assert_eq!(out(c, View::Live, Preset::Csv, Format::Md), md);
}

#[test]
fn full_csv_of_subdomains_and_resolved() {
    let (_d, db) = seeded();
    let c = &db.conn;
    let t = "2023-11-14T22:13:20Z";
    let l = "2023-11-14T23:13:20Z";
    assert_eq!(
        out(c, View::Subdomains, Preset::Csv, Format::Csv),
        format!(
            "host,sources,resolved,wildcard,third_party,first_seen,last_seen\r\n\
             a.acme.example,crtsh;github,true,false,,{t},{l}\r\n\
             b.acme.example,crtsh,true,false,Shopify,{t},{l}\r\n\
             c.acme.example,crtsh,false,false,,{t},{l}\r\n\
             w.dev.acme.example,crtsh,true,true,,{t},{l}\r\n"
        )
    );
    assert_eq!(
        out(c, View::Resolved, Preset::Csv, Format::Csv),
        format!(
            "host,a,aaaa,cname,third_party,first_seen\r\n\
             a.acme.example,203.0.113.5,,,,{t}\r\n\
             b.acme.example,203.0.113.9,2001:db8::1,b.cdn.example,Shopify,{t}\r\n"
        )
    );
    assert_eq!(
        out(c, View::Resolved, Preset::Csv, Format::Jsonl),
        lines(&[
            &format!(r#"{{"host":"a.acme.example","a":["203.0.113.5"],"aaaa":[],"cname":[],"third_party":null,"first_seen":"{t}"}}"#),
            &format!(
                r#"{{"host":"b.acme.example","a":["203.0.113.9"],"aaaa":["2001:db8::1"],"cname":["b.cdn.example"],"third_party":"Shopify","first_seen":"{t}"}}"#
            ),
        ])
    );
}

#[test]
fn an_empty_export_is_valid_in_every_format() {
    let (_d, db) = seeded();
    let c = &db.conn;
    let none = |f| filtered(c, View::Live, "status:5xx", Preset::Urls, f);
    assert_eq!(none(Format::Txt), "");
    assert_eq!(none(Format::Csv), "url\r\n");
    assert_eq!(none(Format::Jsonl), "");
    assert_eq!(none(Format::Md), lines(&["| url |", "|---|"]));
    let v: serde_json::Value = serde_json::from_str(&none(Format::Json)).unwrap();
    assert_eq!(v["rows"], serde_json::json!([]));
}

// ---------- which combinations are valid ----------

#[test]
fn invalid_combinations_are_refused_with_a_reason() {
    let (_d, db) = seeded();
    let c = &db.conn;
    for (view, preset, format, says) in [
        (View::Resolved, Preset::Urls, Format::Txt, "Live hosts"),
        (View::Subdomains, Preset::Nuclei, Format::Csv, "Live hosts"),
        (View::Live, Preset::Csv, Format::Txt, "one value per line"),
        (View::Subdomains, Preset::Csv, Format::Txt, "one value per line"),
    ] {
        let s = spec(view, "", preset, format);
        for e in [
            write(c, &s, &ctx(), &mut Vec::new()).unwrap_err(),
            preview(c, &s, &ctx()).unwrap_err(),
            clipboard(c, &s, &ctx()).unwrap_err(),
            ensure_rows(c, &s).unwrap_err(),
        ] {
            assert!(matches!(e.code, ErrorCode::Invalid), "{s:?}");
            assert!(e.message.contains(says), "{}", e.message);
        }
    }
    // Everything else holds: 19 of the 20 combinations for Live hosts, and no URL lists elsewhere.
    let valid = |view| {
        [Preset::Hosts, Preset::Urls, Preset::Nuclei, Preset::Csv]
            .iter()
            .flat_map(|&p| [Format::Txt, Format::Csv, Format::Json, Format::Jsonl, Format::Md].map(move |f| (p, f)))
            .filter(|&(p, f)| spec(view, "", p, f).check().is_ok())
            .count()
    };
    assert_eq!((valid(View::Live), valid(View::Resolved), valid(View::Subdomains)), (19, 9, 9));
}

#[test]
fn a_bad_filter_is_refused_and_text_stays_data() {
    let (_d, db) = seeded();
    let c = &db.conn;
    // A Live-only field in the Subdomains view.
    let s = spec(View::Subdomains, "status:200", Preset::Hosts, Format::Txt);
    let e = write(c, &s, &ctx(), &mut Vec::new()).unwrap_err();
    assert!(matches!(e.code, ErrorCode::Invalid) && e.message.contains("works in Live hosts only"), "{}", e.message);
    for f in ["' OR 1=1 --", r#"title:"'; DROP TABLE subdomain; --""#, "host:*' OR '1'='1"] {
        assert_eq!(filtered(c, View::Live, f, Preset::Urls, Format::Txt), "", "{f}");
    }
    assert_eq!(out(c, View::Subdomains, Preset::Hosts, Format::Txt).lines().count(), 4, "the table is still there");
}

// ---------- EXP-01: the export holds what the view shows ----------

#[test]
fn exported_rows_equal_the_filtered_rows_shown() {
    let (_d, db) = seeded();
    let c = &db.conn;
    let cases = [
        (View::Subdomains, ""),
        (View::Subdomains, "source:github"),
        (View::Subdomains, "-wildcard:true host:*.acme.example"),
        (View::Resolved, ""),
        (View::Resolved, "cname:cdn"),
        (View::Resolved, "ip:203.0.113.0/24"),
        (View::Live, ""),
        (View::Live, "status:2xx,4xx"),
        (View::Live, "-status:err"),
        (View::Live, "tech:react,apache"),
        (View::Live, "b.acme"),
    ];
    for (view, f) in cases {
        let shown = results::query(c, &ResultsQuery { view, sort: None, filter: f.into(), offset: 0, limit: 100, as_of: None }).unwrap().total;
        let (text, records) = run(c, &spec(view, f, Preset::Csv, Format::Csv));
        assert_eq!(records, shown, "{view:?} {f:?}");
        assert_eq!(text.lines().count() as u32, shown + 1, "{view:?} {f:?}: header plus one line per row");
        let p = preview(c, &spec(view, f, Preset::Csv, Format::Jsonl), &ctx()).unwrap();
        assert_eq!((p.total_lines, p.records), (shown, shown), "{view:?} {f:?}");
    }
}

#[test]
fn the_filter_decides_which_rows_are_written() {
    let (_d, db) = seeded();
    let c = &db.conn;
    assert_eq!(filtered(c, View::Live, "status:2xx,4xx", Preset::Urls, Format::Txt), lines(&[A, B]));
    assert_eq!(filtered(c, View::Live, "tech:nginx", Preset::Hosts, Format::Txt), lines(&["a.acme.example"]));
    assert_eq!(filtered(c, View::Live, "status:err", Preset::Nuclei, Format::Txt), "", "the only error row is not Nuclei-ready");
    assert_eq!(filtered(c, View::Subdomains, "thirdparty:held", Preset::Hosts, Format::Txt), lines(&["b.acme.example"]));
    // The filter is shown in the JSON meta exactly as typed, trimmed.
    let v: serde_json::Value = serde_json::from_str(&filtered(c, View::Live, "  status:200 ", Preset::Urls, Format::Json)).unwrap();
    assert_eq!(v["meta"]["filter"], "status:200");
    assert_eq!(v["rows"].as_array().unwrap().len(), 1);
}

// ---------- EXP-04: hidden results are never exported ----------

const ALL_PRESETS: [Preset; 4] = [Preset::Hosts, Preset::Urls, Preset::Nuclei, Preset::Csv];
const ALL_FORMATS: [Format; 5] = [Format::Txt, Format::Csv, Format::Json, Format::Jsonl, Format::Md];

/// Every export that can be made of a database, as text.
fn every_export(c: &Connection) -> Vec<(Spec, String)> {
    let mut all = Vec::new();
    for view in [View::Subdomains, View::Resolved, View::Live] {
        for preset in ALL_PRESETS {
            for format in ALL_FORMATS {
                let s = spec(view, "", preset, format);
                if s.check().is_ok() {
                    let text = run(c, &s).0;
                    all.push((s, text));
                }
            }
        }
    }
    all
}

#[test]
fn hidden_by_scope_and_undecided_hosts_are_never_exported() {
    let (_d, db) = seeded();
    let c = &db.conn;
    assert!(every_export(c).iter().any(|(_, t)| t.contains("b.acme.example")), "b is exported while it is visible");

    // SCOPE-07: a scope change hid b. Its host, its two URLs and every cell are gone.
    c.execute("UPDATE subdomain SET hidden_by_scope = 1 WHERE host = 'b.acme.example'", []).unwrap();
    // SCOPE-10: c has no scope decision yet.
    c.execute("UPDATE subdomain SET scope_state = 'pending' WHERE host = 'c.acme.example'", []).unwrap();
    for (s, text) in every_export(c) {
        assert!(!text.contains("b.acme.example"), "{s:?} exported a hidden host:\n{text}");
        assert!(!text.contains("cdn.example") && !text.contains("Shopify") && !text.contains("2001:db8::1"), "{s:?} exported a hidden host's data");
        assert!(!text.contains("c.acme.example"), "{s:?} exported a host still waiting for a scope decision");
    }
    // The visible rows are all still there.
    assert_eq!(out(c, View::Live, Preset::Urls, Format::Txt), lines(&[A]));
    assert_eq!(out(c, View::Subdomains, Preset::Hosts, Format::Txt), lines(&["a.acme.example", "w.dev.acme.example"]));
    // The export counts what it writes, not what the view's total says.
    assert_eq!(
        ensure_rows(c, &spec(View::Live, "host:b.acme.example", Preset::Urls, Format::Txt)).unwrap_err().message,
        "Nothing to export. The view and its filter have no rows."
    );
}

#[test]
fn wildcard_answers_stay_out_of_resolved_and_probe_lists() {
    let (_d, db) = seeded();
    let c = &db.conn;
    // w is only a wildcard answer: it is in Subdomains, flagged, and nowhere else.
    for (s, text) in every_export(c) {
        if s.view != View::Subdomains {
            assert!(!text.contains("w.dev.acme.example"), "{s:?} exported a wildcard answer");
        }
    }
    assert!(out(c, View::Subdomains, Preset::Csv, Format::Csv).contains("w.dev.acme.example,crtsh,true,true"));
}

#[test]
fn program_details_are_never_exported() {
    let (_d, db) = seeded();
    let c = &db.conn;
    c.execute_batch(
        "INSERT INTO meta (key, value) VALUES ('program_handle', 'secret-handle'), ('program_rules', 'secret-rules'),
                ('program_headers', 'X-Bug-Bounty: secret-header'), ('program_url', 'https://secret.example/program');",
    )
    .unwrap();
    for (s, text) in every_export(c) {
        for secret in ["secret-handle", "secret-rules", "secret-header", "secret.example", "program"] {
            assert!(!text.contains(secret), "{s:?} exported {secret}");
        }
    }
    // The JSON meta header holds exactly these keys, and nothing else.
    let text = out(c, View::Live, Preset::Urls, Format::Json);
    let v: serde_json::Value = serde_json::from_str(&text).unwrap();
    let mut keys: Vec<&String> = v["meta"].as_object().unwrap().keys().collect();
    keys.sort();
    assert_eq!(keys, ["engagement", "exported_at", "filter", "preset", "reconio", "view"]);
    assert_eq!(v["meta"]["engagement"], "acme.example");
    assert_eq!(v["meta"]["exported_at"], "2023-11-14T22:13:20Z");
    assert_eq!(v["meta"]["reconio"], env!("CARGO_PKG_VERSION"));
}

// ---------- cells ----------

#[test]
fn csv_escapes_quotes_commas_and_line_breaks() {
    let (_d, db) = seeded();
    let c = &db.conn;
    c.execute("UPDATE http_service SET title = ?1 WHERE url = ?2", rusqlite::params!["He said \"hi\", then\r\nleft\nbye", A]).unwrap();
    let csv = out(c, View::Live, Preset::Csv, Format::Csv);
    // Quotes are doubled and the field is quoted. A line break inside a value becomes a space, so a
    // record is always one line and the preview's line count is exact.
    assert!(csv.contains("\"He said \"\"hi\"\", then left bye\""), "{csv}");
    let rows = parse_csv(&csv);
    assert_eq!(rows.len(), 4);
    assert_eq!(csv.lines().count(), 4);
    assert!(rows.iter().all(|r| r.len() == 13), "{rows:?}");
    assert_eq!(rows[2][3], "He said \"hi\", then left bye");
    // One line per row in a text file, whatever the value holds.
    c.execute("UPDATE http_service SET url = 'https://a.acme.example/\nx' WHERE url = ?1", [A]).unwrap();
    assert_eq!(out(c, View::Live, Preset::Urls, Format::Txt).lines().count(), 3);
}

/// A small RFC 4180 reader, to prove an export parses back into the same fields.
fn parse_csv(text: &str) -> Vec<Vec<String>> {
    let (mut rows, mut row, mut field, mut quoted) = (Vec::new(), Vec::new(), String::new(), false);
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        match (quoted, ch) {
            (true, '"') if chars.peek() == Some(&'"') => {
                field.push('"');
                chars.next();
            }
            (true, '"') => quoted = false,
            (true, ch) => field.push(ch),
            (false, '"') => quoted = true,
            (false, ',') => row.push(std::mem::take(&mut field)),
            (false, '\r') if chars.peek() == Some(&'\n') => {}
            (false, '\n') => {
                row.push(std::mem::take(&mut field));
                rows.push(std::mem::take(&mut row));
            }
            (false, ch) => field.push(ch),
        }
    }
    rows
}

#[test]
fn csv_cells_that_start_like_formulas_are_made_text() {
    let (_d, db) = seeded();
    let c = &db.conn;
    let cases = [
        ("=HYPERLINK(\"http://evil\")", "\"'=HYPERLINK(\"\"http://evil\"\")\""),
        ("+1+1", "'+1+1"),
        ("-2+3", "'-2+3"),
        ("@SUM(A1)", "'@SUM(A1)"),
        ("\tcmd", "' cmd"),
        ("\rcmd", "' cmd"),
        ("safe = fine", "safe = fine"),
        ("", ""),
    ];
    for (title, cell) in cases {
        c.execute("UPDATE http_service SET title = ?1 WHERE url = ?2", rusqlite::params![title, A]).unwrap();
        let csv = filtered(c, View::Live, "status:200", Preset::Csv, Format::Csv);
        let row = csv.split_once("\r\n").unwrap().1;
        assert!(row.starts_with(&format!("https://a.acme.example,a.acme.example,200,{cell},")), "{title:?}: {row}");
    }
    // JSON keeps the value as it is: only spreadsheets read formulas.
    c.execute("UPDATE http_service SET title = '=1+1' WHERE url = ?1", [A]).unwrap();
    assert!(filtered(c, View::Live, "status:200", Preset::Csv, Format::Jsonl).contains(r#""title":"=1+1""#));
}

#[test]
fn markdown_cells_cannot_break_the_table_or_inject_html() {
    let (_d, db) = seeded();
    let c = &db.conn;
    c.execute("UPDATE http_service SET title = ?1 WHERE url = ?2", rusqlite::params!["a | b\r\nc\\d <script>alert(1)</script>", A]).unwrap();
    let md = filtered(c, View::Live, "status:200", Preset::Csv, Format::Md);
    let row = md.lines().last().unwrap();
    assert!(row.contains(r"| a \| b c\\d &lt;script&gt;alert\(1\)&lt;/script&gt; |"), "{row}");
    assert_eq!(md.lines().count(), 3, "header, rule and one row");
}

/// A page title is written by whoever runs the target. In a rendered report it must stay text:
/// no image, link, emphasis, heading, list, HTML, table break or line break.
#[test]
fn markdown_cells_stay_plain_text() {
    use super::layout::md_cell as cell;
    let hostile = [
        "![x](https://attacker.example/p.png)",
        "[click](javascript:alert(1))",
        "**bold** _em_ `code` ~~gone~~ # not a heading",
        "<img src=x onerror=alert(1)> &amp; &lt;",
        "- item\n+ item\n= title\n=====",
        "a | b\r\nc\u{2028}d\u{85}e\u{2029}f\u{1b}[31mred\u{7f}",
        "$x$ ![y][ref]\n[ref]: https://attacker.example",
    ];
    for h in hostile {
        let c = cell(h);
        // Every markdown-significant character is escaped (or an entity), none is bare.
        for (i, ch) in c.char_indices() {
            if "[]()!*_`~#$|<>".contains(ch) {
                assert!(c[..i].ends_with('\\') && !c[..i].ends_with("\\\\"), "{h:?} -> {c:?}: bare {ch:?}");
            }
        }
        assert!(!c.contains(['\n', '\r', '\u{2028}', '\u{2029}', '\u{85}', '\u{1b}', '\u{7f}']), "{h:?} -> {c:?}");
        assert!(!c.contains('&') || c.matches('&').count() == c.matches("&amp;").count() + c.matches("&lt;").count() + c.matches("&gt;").count(), "{c:?}");
    }
    assert_eq!(cell("![x](https://attacker.example/p.png)"), r"\!\[x\]\(https://attacker.example/p.png\)");
    assert_eq!(cell("- a"), r"\- a");
    assert_eq!(cell("a - b"), "a - b", "only a leading marker is escaped");
    assert_eq!(cell("my_host.acme.example"), r"my\_host.acme.example");
}

#[test]
fn text_lines_hold_no_control_characters() {
    let (_d, db) = seeded();
    let c = &db.conn;
    c.execute("UPDATE http_service SET url = ?1 WHERE url = ?2", rusqlite::params!["https://a.acme.example/\u{1b}[2J\u{2028}x\u{85}y\u{7}", A]).unwrap();
    let txt = out(c, View::Live, Preset::Urls, Format::Txt);
    assert_eq!(txt.lines().count(), 3);
    assert!(txt.contains("https://a.acme.example/[2J x y"), "{txt:?}");
    assert!(!txt.contains(['\u{1b}', '\u{2028}', '\u{85}', '\u{7}']));
}

#[test]
fn urls_leave_out_the_default_port() {
    use records::canonical_url as u;
    assert_eq!(u("https://a.example:443"), "https://a.example");
    assert_eq!(u("http://a.example:80"), "http://a.example");
    assert_eq!(u("https://a.example:443/login?x=1"), "https://a.example/login?x=1");
    assert_eq!(u("https://a.example:8443"), "https://a.example:8443");
    assert_eq!(u("http://a.example:443"), "http://a.example:443", "443 is not the default for http");
    assert_eq!(u("https://a.example:80"), "https://a.example:80", "80 is not the default for https");
    assert_eq!(u("https://a.example:1443"), "https://a.example:1443");
    assert_eq!(u("https://[2001:db8::1]:443"), "https://[2001:db8::1]");
    assert_eq!(u("https://[2001:db8::1]:8443/x"), "https://[2001:db8::1]:8443/x");
    assert_eq!(u("HTTPS://A.example:443"), "HTTPS://A.example");
    assert_eq!(u("https://a.example"), "https://a.example");
    assert_eq!(u("a.example:443"), "a.example:443");
    assert_eq!(u("ftp://a.example:443"), "ftp://a.example:443");

    // Stored with an explicit default port, a URL is written without it.
    let (_d, db) = seeded();
    db.conn.execute("UPDATE http_service SET url = 'https://a.acme.example:443' WHERE url = ?1", [A]).unwrap();
    assert_eq!(filtered(&db.conn, View::Live, "status:200", Preset::Urls, Format::Txt), lines(&[A]));
}

#[test]
fn times_are_written_as_utc_dates() {
    use crate::time::rfc3339;
    assert_eq!(rfc3339(0), "1970-01-01T00:00:00Z");
    assert_eq!(rfc3339(1_700_000_000), "2023-11-14T22:13:20Z");
    assert_eq!(rfc3339(951_782_400), "2000-02-29T00:00:00Z", "a leap day");
    assert_eq!(rfc3339(1_709_164_799), "2024-02-28T23:59:59Z");
    assert_eq!(rfc3339(4_102_444_799), "2099-12-31T23:59:59Z");
    assert_eq!(rfc3339(-1), "1969-12-31T23:59:59Z");
}

// ---------- preview, clipboard and files ----------

#[test]
fn the_preview_is_the_start_of_the_file() {
    let (_d, db) = seeded();
    let c = &db.conn;
    let p = preview(c, &spec(View::Live, "", Preset::Urls, Format::Txt), &ctx()).unwrap();
    assert_eq!((p.lines, p.total_lines, p.records), (vec![B8080.to_string(), A.into(), B.into()], 3, 3));
    assert_eq!(p.file_name, "acme.example-live-urls.txt");
    // CSV lines lose their CRLF; the header counts as a line but not as a record.
    let p = preview(c, &spec(View::Live, "", Preset::Urls, Format::Csv), &ctx()).unwrap();
    assert_eq!((p.lines, p.total_lines, p.records), (vec!["url".to_string(), B8080.into(), A.into(), B.into()], 4, 3));
    // Live hosts' host list is hosts, not URLs.
    let p = preview(c, &spec(View::Live, "", Preset::Hosts, Format::Txt), &ctx()).unwrap();
    assert_eq!((p.total_lines, p.records), (2, 2));
    let p = preview(c, &spec(View::Live, "status:5xx", Preset::Urls, Format::Txt), &ctx()).unwrap();
    assert_eq!((p.lines.len(), p.total_lines, p.records), (0, 0, 0));
}

fn many_hosts(db: &RunDb, n: u32) {
    db.conn
        .execute(
            "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < ?1)
             INSERT INTO subdomain (host, root_domain, sources, resolved, first_seen_run, last_seen_run, first_seen_at, last_seen_at)
             SELECT 'h' || i || '.acme.example', 'acme.example', '[]', 0, 1, 1, i, i FROM n",
            [n],
        )
        .unwrap();
}

#[test]
fn the_preview_keeps_50_lines_and_counts_the_rest() {
    let (_d, db) = db();
    many_hosts(&db, 1234);
    let p = preview(&db.conn, &spec(View::Subdomains, "", Preset::Hosts, Format::Txt), &ctx()).unwrap();
    assert_eq!((p.lines.len(), p.total_lines, p.records), (50, 1234, 1234));
    assert_eq!(p.lines[0], "h1.acme.example");
    // Sorted as text, as the view is: h1, h10, h100, h1000, h1001, ...
    assert_eq!(p.lines[1], "h10.acme.example");
    // JSON counts its meta header lines and its closing lines.
    let p = preview(&db.conn, &spec(View::Subdomains, "", Preset::Hosts, Format::Json), &ctx()).unwrap();
    assert_eq!((p.lines.len(), p.total_lines), (50, 1234 + 12));
}

/// EXP-03: the preview counts rows and lines with COUNT queries and writes only its first 50 rows,
/// and what it says is exactly what the file holds, in every format and preset.
#[test]
fn the_preview_agrees_with_the_file_in_every_combination() {
    let (_d, db) = seeded();
    many_hosts(&db, 120);
    let c = &db.conn;
    let views = [View::Subdomains, View::Resolved, View::Live];
    let presets = [Preset::Hosts, Preset::Urls, Preset::Nuclei, Preset::Csv];
    let formats = [Format::Txt, Format::Csv, Format::Json, Format::Jsonl, Format::Md];
    let mut checked = 0;
    for view in views {
        for preset in presets {
            for format in formats {
                for filter in ["", "h1"] {
                    let s = spec(view, filter, preset, format);
                    if s.check().is_err() {
                        continue;
                    }
                    let (file, records) = run(c, &s);
                    let p = preview(c, &s, &ctx()).unwrap_or_else(|e| panic!("{s:?}: {e}"));
                    let all: Vec<&str> = file.split_terminator('\n').map(|l| l.trim_end_matches('\r')).collect();
                    assert_eq!(p.records, records, "{s:?}");
                    assert_eq!(p.total_lines as usize, all.len(), "{s:?}");
                    assert_eq!(p.lines, all[..all.len().min(50)], "{s:?}");
                    assert_eq!(p.pending, 0);
                    checked += 1;
                }
            }
        }
    }
    assert!(checked > 70, "{checked} combinations");
    // An empty export has the lines of its frame and no rows.
    let p = preview(c, &spec(View::Live, "zzz", Preset::Csv, Format::Json), &ctx()).unwrap();
    assert_eq!((p.records, p.total_lines), (0, 11));
}

/// EXP-01 and the snapshot: the preview, the clipboard and the file of one choice read one snapshot,
/// so rows a run adds between them are in none of them until the preview is asked for again.
#[test]
fn preview_clipboard_and_file_read_one_snapshot() {
    let (_d, db) = seeded();
    let c = &db.conn;
    let s = spec(View::Live, "", Preset::Urls, Format::Txt);
    let p = preview(c, &s, &ctx()).unwrap();
    assert_eq!(p.records, 3);

    // A run adds a probed URL after the preview.
    let run_id = db.create_run("{\"name\":\"default\"}", crate::pipeline::RunState::Running).unwrap();
    RunDb::upsert_http(c, run_id, &http("a.acme.example", "https://a.acme.example:8443", Some(200), Some("New"), Some(1))).unwrap();

    let pinned = Spec { as_of: Some(p.snapshot), ..s.clone() };
    assert_eq!(clipboard(c, &pinned, &ctx()).unwrap().records, 3, "the clipboard holds what the preview counted");
    assert_eq!(run(c, &pinned).1, 3, "so does the file");
    ensure_rows(c, &pinned).unwrap();
    // Without a snapshot the export is of the newest rows, and is pinned once for all of it.
    assert_eq!(run(c, &s).1, 4);
    let again = preview(c, &s, &ctx()).unwrap();
    assert_eq!((again.records, again.snapshot > p.snapshot), (4, true));
    // The preview of the old snapshot still says 3.
    assert_eq!(preview(c, &pinned, &ctx()).unwrap().records, 3);
}

#[test]
fn the_clipboard_takes_50000_lines_and_no_more() {
    let (_d, db) = db();
    many_hosts(&db, 50_000);
    let s = spec(View::Subdomains, "", Preset::Hosts, Format::Txt);
    let t = clipboard(&db.conn, &s, &ctx()).unwrap();
    assert_eq!((t.records, t.text.lines().count()), (50_000, 50_000));
    // One more line is one too many.
    db.conn.execute("INSERT INTO subdomain (host, root_domain, first_seen_run, last_seen_run, first_seen_at, last_seen_at) VALUES ('zz.acme.example', 'acme.example', 1, 1, 1, 1)", []).unwrap();
    let e = clipboard(&db.conn, &s, &ctx()).unwrap_err();
    assert!(matches!(e.code, ErrorCode::Invalid));
    assert!(e.message.contains("50,000 lines") && e.message.contains("Save it as a file"), "{}", e.message);
    // A file has no such limit.
    assert_eq!(run(&db.conn, &s).1, 50_001);
}

#[test]
fn nothing_to_export_is_refused_before_a_file_or_clipboard_is_made() {
    let (_d, db) = seeded();
    let s = spec(View::Live, "status:5xx", Preset::Urls, Format::Txt);
    let e = ensure_rows(&db.conn, &s).unwrap_err();
    assert!(matches!(e.code, ErrorCode::Invalid) && e.message.starts_with("Nothing to export"), "{}", e.message);
    assert!(ensure_rows(&db.conn, &spec(View::Live, "", Preset::Urls, Format::Txt)).is_ok());
}

#[test]
fn file_names_follow_the_engagement_view_and_preset() {
    let s = |view, preset, format| spec(view, "", preset, format);
    assert_eq!(default_name("acme.example", &s(View::Live, Preset::Urls, Format::Txt)), "acme.example-live-urls.txt");
    assert_eq!(default_name("acme.example", &s(View::Resolved, Preset::Csv, Format::Jsonl)), "acme.example-resolved-csv.jsonl");
    assert_eq!(default_name("Acme Corp", &s(View::Subdomains, Preset::Hosts, Format::Md)), "Acme Corp-subdomains-hosts.md");
    assert_eq!(default_name("x", &s(View::Live, Preset::Nuclei, Format::Json)), "x-live-nuclei.json");
}

#[test]
fn engagement_names_become_safe_file_names() {
    use super::file::sanitize;
    assert_eq!(sanitize("acme/corp: *test*"), "acme-corp- -test-");
    assert_eq!(sanitize(r#"a\b|c?d"e<f>g"#), "a-b-c-d-e-f-g");
    assert_eq!(sanitize("a\u{0}b\nc"), "a-b-c");
    assert_eq!(sanitize("../../etc/passwd"), "-..-etc-passwd");
    assert_eq!(sanitize("  spaced.  "), "spaced");
    assert_eq!(sanitize("..."), "engagement");
    assert_eq!(sanitize(""), "engagement");
    assert_eq!(sanitize("café ünï"), "café ünï");
    assert_eq!(sanitize("con"), "_con");
    assert_eq!(sanitize("NUL.acme.example"), "_NUL.acme.example", "Windows reserves a name whatever follows its first dot");
    assert_eq!(sanitize("COM1"), "_COM1");
    assert_eq!(sanitize("console"), "console");
    assert_eq!(sanitize(&"a".repeat(200)).chars().count(), 80);
    // A multi-byte name is cut by characters, never in the middle of one.
    assert_eq!(sanitize(&"é".repeat(200)).chars().count(), 80);
}

#[test]
fn a_file_is_written_whole_or_not_at_all() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("out.txt");
    std::fs::write(&path, "old").unwrap();
    let entries = || std::fs::read_dir(dir.path()).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect::<Vec<_>>();

    // A failed export leaves the old file as it was and no temporary file behind.
    let r: AppResult<()> = write_atomic(&path, |w| {
        w.write_all(b"half")?;
        Err(invalid("stopped"))
    });
    assert!(r.is_err());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "old");
    assert_eq!(entries(), ["out.txt"]);

    // A finished export replaces it in one step.
    let n = write_atomic(&path, |w| {
        w.write_all(b"new text")?;
        Ok(8)
    })
    .unwrap();
    assert_eq!((n, std::fs::read_to_string(&path).unwrap()), (8, "new text".to_string()));
    assert_eq!(entries(), ["out.txt"]);

    // A folder that is gone is an error, not a panic.
    assert!(write_atomic(&dir.path().join("gone").join("x.txt"), |_| Ok(())).is_err());
}

// ---------- EXP-05 ----------

/// EXP-05: 100,000 rows exported in under 3 s (release build). Opt-in:
/// `cargo test --release --lib export_100k_rows -- --ignored --nocapture`.
#[test]
#[ignore]
fn export_100k_rows() {
    let (_d, db) = db();
    let run_id = db.create_run("{\"name\":\"default\"}", crate::pipeline::RunState::Completed).unwrap();
    let tx = db.conn.unchecked_transaction().unwrap();
    for i in 0..100_000i64 {
        let host = format!("h{i}.acme.example");
        tx.execute(
            "INSERT INTO subdomain (host, root_domain, sources, resolved, first_seen_run, last_seen_run, first_seen_at, last_seen_at)
             VALUES (?1, 'acme.example', '[\"crtsh\",\"github\"]', 1, ?2, ?2, ?3, ?3)",
            rusqlite::params![host, run_id, 1_700_000_000 + i],
        )
        .unwrap();
        let id = tx.last_insert_rowid();
        for (kind, value) in
            [("A", format!("203.0.{}.{}", (i / 250) % 250, i % 250 + 1)), ("AAAA", format!("2001:db8::{i:x}")), ("CNAME", format!("h{i}.cdn.example"))]
        {
            tx.execute("INSERT INTO dns_record (subdomain_id, type, value, last_seen_run) VALUES (?1, ?2, ?3, ?4)", rusqlite::params![id, kind, value, run_id])
                .unwrap();
        }
        tx.execute(
            "INSERT INTO http_service (subdomain_id, url, scheme, port, status_code, title, web_server, tech, ip, content_length, response_ms, first_seen_run, last_seen_run, last_seen_at)
             VALUES (?1, ?2, 'https', 443, ?3, ?4, 'nginx', '[\"Nginx\",\"React\"]', ?5, 5120, 120, ?6, ?6, ?7)",
            rusqlite::params![id, format!("https://{host}"), [200, 301, 403, 404, 500][(i % 5) as usize], format!("Page, \"{i}\""), format!("203.0.{}.{}", (i / 250) % 250, i % 250 + 1), run_id, i],
        )
        .unwrap();
    }
    tx.commit().unwrap();

    let dir = tempfile::tempdir().unwrap();
    let cases = [
        (View::Live, "", Preset::Csv, Format::Csv),
        (View::Live, "", Preset::Csv, Format::Json),
        (View::Live, "", Preset::Urls, Format::Txt),
        (View::Live, "", Preset::Nuclei, Format::Txt),
        (View::Live, "", Preset::Hosts, Format::Txt),
        (View::Live, "status:2xx,4xx tech:react", Preset::Csv, Format::Csv),
        (View::Resolved, "", Preset::Csv, Format::Csv),
        (View::Subdomains, "", Preset::Csv, Format::Md),
    ];
    for (view, f, preset, format) in cases {
        let s = spec(view, f, preset, format);
        let path = dir.path().join(default_name("bench", &s));
        let t = std::time::Instant::now();
        let n = write_atomic(&path, |w| write(&db.conn, &s, &ctx(), w)).unwrap();
        let took = t.elapsed();
        let t = std::time::Instant::now();
        let p = preview(&db.conn, &s, &ctx()).unwrap();
        println!(
            "{view:?} {f:?} {preset:?} {format:?}: {n} records, {} MB in {took:?}; preview {:?} ({} lines)",
            std::fs::metadata(&path).unwrap().len() / 1_000_000,
            t.elapsed(),
            p.total_lines
        );
        assert!(took.as_millis() < 3000, "{view:?} {preset:?} {format:?}: {took:?}");
        // The preview does not read the whole export: it is quick whatever the size.
        assert!(t.elapsed().as_millis() < 1000, "{view:?} {preset:?} {format:?}: preview {:?}", t.elapsed());
    }
}

/// An export is an ordinary file: 0644 less the umask, never the 0600 of a bare temporary file.
#[cfg(unix)]
#[test]
fn a_saved_file_is_readable_like_any_other() {
    use std::io::Write;
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("out.txt");
    file::write_atomic(&path, |w| Ok(w.write_all(b"a\n")?)).unwrap();
    let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode & !0o644, 0, "no more than 0644: {mode:o}");
    assert_eq!(mode & 0o600, 0o600, "the owner can read and write: {mode:o}");
}
