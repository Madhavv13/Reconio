//! Performance checks against the PRD budgets (§8, NFR-P2 to NFR-P6). All opt-in, because they
//! need a release build and seed large databases:
//!
//! ```text
//! cargo build --profile perf --example faketool
//! cargo test --profile perf --test perf -- --ignored --nocapture --test-threads=1
//! ```
//!
//! Each test asserts its threshold and prints the numbers that `docs/PERF.md` records. The tests
//! share one machine-wide lock, so they never run beside each other even without --test-threads=1.
// The lock is what keeps the tests apart, so it is held across the awaits on purpose.
#![allow(clippy::await_holding_lock)]

use reconio_lib::engagements::{NewEngagement, Store};
use reconio_lib::export::{self, Context, Format, Preset, Spec};
use reconio_lib::pipeline::log::LogLine;
use reconio_lib::pipeline::manager::{StartRequest, TermsAccepted};
use reconio_lib::pipeline::orchestrator::ToolSet;
use reconio_lib::pipeline::store::RunDb;
use reconio_lib::pipeline::{Events, ProfileName, RunManager, RunState, RunView, Stage, StageState};
use reconio_lib::results::{self, ResultsQuery, Sort, SortCol, View};
use reconio_lib::settings::Settings;
use reconio_lib::supervisor::{self, BATCH_INTERVAL, BATCH_MAX};
use reconio_lib::tools::Tool;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

fn exclusive() -> MutexGuard<'static, ()> {
    ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner())
}

// ---------- this process: CPU time and memory ----------

#[cfg(windows)]
mod proc {
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};

    fn secs(t: FILETIME) -> f64 {
        ((u64::from(t.dwHighDateTime) << 32) | u64::from(t.dwLowDateTime)) as f64 / 1e7
    }

    /// User plus kernel CPU seconds this process has used.
    pub fn cpu_secs() -> f64 {
        let z = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
        let (mut c, mut e, mut k, mut u) = (z, z, z, z);
        // SAFETY: the pseudo-handle is always valid and the four out-pointers are live locals.
        unsafe { GetProcessTimes(GetCurrentProcess(), &mut c, &mut e, &mut k, &mut u) };
        secs(k) + secs(u)
    }

    /// (current, peak) working set in MB.
    pub fn rss_mb() -> (f64, f64) {
        // SAFETY: an all-zero PROCESS_MEMORY_COUNTERS is valid; cb is set to its size before the call.
        let mut m: PROCESS_MEMORY_COUNTERS = unsafe { std::mem::zeroed() };
        m.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
        // SAFETY: the pseudo-handle is always valid and `m` is a live local of the size given.
        unsafe { GetProcessMemoryInfo(GetCurrentProcess(), &mut m, m.cb) };
        (m.WorkingSetSize as f64 / 1_048_576.0, m.PeakWorkingSetSize as f64 / 1_048_576.0)
    }
}

#[cfg(unix)]
mod proc {
    fn usage() -> libc::rusage {
        // SAFETY: an all-zero rusage is valid, and getrusage fills it.
        let mut r: libc::rusage = unsafe { std::mem::zeroed() };
        // SAFETY: `r` is a live local.
        unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut r) };
        r
    }

    pub fn cpu_secs() -> f64 {
        let r = usage();
        (r.ru_utime.tv_sec + r.ru_stime.tv_sec) as f64 + (r.ru_utime.tv_usec + r.ru_stime.tv_usec) as f64 / 1e6
    }

    /// (current, peak) in MB. Unix reports only the peak cheaply; current is read as the peak.
    pub fn rss_mb() -> (f64, f64) {
        let kb = usage().ru_maxrss as f64;
        // Linux counts kilobytes, macOS bytes.
        let mb = if cfg!(target_os = "macos") { kb / 1_048_576.0 } else { kb / 1024.0 };
        (mb, mb)
    }
}

// ---------- seeded data ----------

/// splitmix64: a small seeded generator, so every run sees the same rows.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
    fn pick<'a>(&mut self, items: &[&'a str]) -> &'a str {
        items[self.below(items.len())]
    }
    /// An index weighted towards the front of a list, like real data.
    fn skewed(&mut self, n: usize) -> usize {
        let a = self.below(n);
        let b = self.below(n);
        a.min(b)
    }
}

const WORDS: &[&str] = &[
    "www", "api", "mail", "vpn", "dev", "staging", "test", "admin", "portal", "shop", "cdn", "static", "app", "beta", "git", "ci", "auth", "sso", "docs",
    "status",
];
const TITLES: &[&str] = &["Welcome", "Login", "Dashboard", "Page not found", "Index of /", "Home", "Admin Console", "API Reference", "Sign in", "Status page"];
const SERVERS: &[&str] = &["nginx", "Apache", "cloudflare", "Microsoft-IIS/10.0", "gunicorn", "envoy", "AmazonS3", "Caddy"];
const TECH: &[&str] = &[
    "[\"Nginx\"]",
    "[\"Nginx\",\"React\"]",
    "[\"Apache HTTP Server\"]",
    "[\"Cloudflare\",\"React\",\"HSTS\"]",
    "[\"Microsoft IIS\",\"ASP.NET\"]",
    "[\"Envoy\"]",
    "[\"Amazon S3\",\"Amazon Web Services\"]",
    "[\"Caddy\",\"Go\"]",
];
const SOURCES: &[&str] =
    &["[\"crtsh\"]", "[\"crtsh\",\"github\"]", "[\"hackertarget\"]", "[\"alienvault\",\"crtsh\"]", "[\"anubis\",\"crtsh\",\"rapiddns\"]", "[\"dnsrepo\"]"];
const STATUS: &[i64] = &[200, 200, 200, 200, 301, 302, 403, 404, 404, 500, 401, 503];

/// `n` hosts. About 95% resolve (2% of those are wildcard answers); each resolved host has an A
/// record, a fifth an AAAA and a quarter a CNAME; each also has a web service, and 8% a second
/// one on 8080. So the Subdomains view holds `n` rows and Resolved and Live hold about `n`.
fn seed(folder: &Path, n: usize) -> RunDb {
    let db = RunDb::open(folder).unwrap();
    let run = db.create_run("{\"name\":\"default\"}", RunState::Completed).unwrap();
    let mut rng = Rng(0x5eed);
    let tx = db.conn.unchecked_transaction().unwrap();
    {
        let mut sub = tx
            .prepare(
                "INSERT INTO subdomain (host, root_domain, sources, resolved, wildcard, first_seen_run, last_seen_run, first_seen_at, last_seen_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6, ?7, ?8)",
            )
            .unwrap();
        let mut dns = tx.prepare("INSERT INTO dns_record (subdomain_id, type, value, last_seen_run) VALUES (?1, ?2, ?3, ?4)").unwrap();
        let mut http = tx
            .prepare(
                "INSERT INTO http_service (subdomain_id, url, scheme, port, status_code, title, web_server, tech, ip, content_length, response_ms, first_seen_run, last_seen_run, last_seen_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?12, ?13)",
            )
            .unwrap();
        for i in 0..n {
            let root = format!("corp{}.example", i % 40);
            let host = format!("{}{}.{}{}{}", rng.pick(WORDS), i, if i % 7 == 0 { "eu." } else { "" }, if i % 11 == 0 { "int." } else { "" }, root);
            let resolved = rng.below(100) < 95;
            let wildcard = resolved && rng.below(100) < 2;
            let seen = 1_700_000_000 + (i as i64) * 7;
            sub.execute(rusqlite::params![
                host,
                root,
                SOURCES[rng.skewed(SOURCES.len())],
                resolved as i64,
                wildcard as i64,
                run,
                seen,
                seen + rng.below(100_000) as i64
            ])
            .unwrap();
            let id = tx.last_insert_rowid();
            if !resolved {
                continue;
            }
            let ip = format!("203.{}.{}.{}", (i / 60_000) % 250, (i / 250) % 250, i % 250 + 1);
            dns.execute(rusqlite::params![id, "A", ip, run]).unwrap();
            if rng.below(5) == 0 {
                dns.execute(rusqlite::params![id, "AAAA", format!("2001:db8:{:x}::{:x}", i / 65_536, i % 65_536), run]).unwrap();
            }
            if rng.below(4) == 0 {
                dns.execute(rusqlite::params![id, "CNAME", format!("edge{}.cdn.example", rng.below(5000)), run]).unwrap();
            }
            if wildcard {
                continue;
            }
            let services = if rng.below(100) < 8 { 2 } else { 1 };
            for s in 0..services {
                let (scheme, port) = if s == 0 { ("https", 443) } else { ("http", 8080) };
                let url = if s == 0 { format!("https://{host}") } else { format!("http://{host}:8080") };
                let title = format!("{} {}", rng.pick(TITLES), rng.below(2000));
                http.execute(rusqlite::params![
                    id,
                    url,
                    scheme,
                    port,
                    STATUS[rng.below(STATUS.len())],
                    title,
                    rng.pick(SERVERS),
                    TECH[rng.skewed(TECH.len())],
                    ip,
                    rng.below(200_000) as i64,
                    5 + rng.below(1500) as i64,
                    run,
                    seen
                ])
                .unwrap();
            }
        }
    }
    tx.commit().unwrap();
    db.conn.execute_batch("ANALYZE").unwrap();
    db
}

fn p95(times: &mut [Duration]) -> Duration {
    times.sort();
    times[(times.len() * 95).div_ceil(100) - 1]
}

type Case = (View, &'static str, Option<(SortCol, bool)>);

/// The filters and sorts people use most: every sortable column of each view, and filters from
/// one field to several combined (PRD §13).
fn cases() -> Vec<Case> {
    use SortCol::*;
    let mut v: Vec<Case> = vec![(View::Live, "", None), (View::Resolved, "", None), (View::Subdomains, "", None)];
    for (c, d) in
        [(Host, false), (Url, true), (Status, false), (Status, true), (Title, false), (Tech, false), (Server, true), (Ip, false), (Length, true), (Time, true)]
    {
        v.push((View::Live, "", Some((c, d))));
    }
    for (c, d) in [(Host, true), (A, false), (A, true), (Aaaa, false), (Cname, false), (Records, true), (FirstSeen, true)] {
        v.push((View::Resolved, "", Some((c, d))));
    }
    for (c, d) in [(Host, true), (Sources, true), (Resolved, false), (FirstSeen, false), (LastSeen, true)] {
        v.push((View::Subdomains, "", Some((c, d))));
    }
    for f in [
        "status:2xx,4xx",
        "tech:react",
        "server:nginx",
        "title:login",
        "-title:\"page 1\"",
        "status:2xx,4xx tech:react -title:\"page 1\"",
        "ip:203.0.0.0/16 admin",
        "host:*.eu.corp3.example",
        "admin",
        "tech:nginx -status:5xx",
    ] {
        v.push((View::Live, f, None));
    }
    for f in ["status:2xx,4xx tech:react -title:\"page 1\"", "status:5xx server:nginx"] {
        v.push((View::Live, f, Some((SortCol::Title, false))));
    }
    v.push((View::Resolved, "ip:203.0.10.0/24", Some((A, true))));
    v.push((View::Resolved, "host:*.corp7.example", Some((Host, true))));
    v.push((View::Subdomains, "host:*.corp1.example source:crtsh new:true", Some((Host, true))));
    v.push((View::Subdomains, "source:github", Some((Sources, true))));
    v
}

/// NFR-P2: filter and sort p95 (first page) under `limit_ms` over `n` hosts. Opens the database for every
/// query, the way `results_query` does.
fn filter_and_sort(n: usize, limit_ms: u128, samples: usize, deep: bool) {
    let _g = exclusive();
    let dir = tempfile::tempdir().unwrap();
    let t = Instant::now();
    drop(seed(dir.path(), n));
    println!("seeded {n} hosts in {:?}", t.elapsed());
    let live = {
        let db = RunDb::open(dir.path()).unwrap();
        results::counts(&db.conn).unwrap()
    };
    println!("rows: subdomains {} resolved {} live {}", live.subdomains, live.resolved, live.live);

    let mut opens: Vec<Duration> = (0..20)
        .map(|_| {
            let t = Instant::now();
            drop(RunDb::open(dir.path()).unwrap());
            t.elapsed()
        })
        .collect();
    println!("RunDb::open (a fresh connection per query, as results_query does): p95 {:?}", p95(&mut opens));

    // PERF_ONLY=<text> keeps the cases whose label contains it (for profiling one query).
    let only = std::env::var("PERF_ONLY").ok();
    let mut worst = Duration::ZERO;
    let mut failed = Vec::new();
    for (view, filter, sort) in cases() {
        // The first page (what a filter or sort change asks for) and, at 50k, a page far down the list.
        let offsets: &[u32] = if deep { &[0, (n / 2) as u32] } else { &[0] };
        for &offset in offsets {
            let q = ResultsQuery { view, sort: sort.map(|(col, desc)| Sort { col, desc }), filter: filter.into(), offset, limit: 200, as_of: None };
            let label = format!("{view:?} {filter:?} {sort:?}");
            if only.as_ref().is_some_and(|o| !label.contains(o.as_str())) {
                continue;
            }
            let run = || {
                let t = Instant::now();
                let db = RunDb::open(dir.path()).unwrap();
                results::query(&db.conn, &q).unwrap();
                t.elapsed()
            };
            run(); // the first query after a sort or filter is not special: warm the OS cache once
            let mut times: Vec<Duration> = (0..samples).map(|_| run()).collect();
            let p = p95(&mut times);
            let (best, median) = (times[0], times[times.len() / 2]);
            if offset == 0 {
                worst = worst.max(p);
            }
            println!("{view:?} {filter:?} {sort:?} @{offset}: p95 {p:?} (best {best:?}, median {median:?})");
            // A page far down the list costs OFFSET rows of scanning (inherent to offset paging), so it is measured and
            // reported (docs/PERF.md) but the budget applies to what a filter or sort change asks for: the first page.
            if offset == 0 && p.as_millis() >= limit_ms {
                failed.push(format!("{view:?} {filter:?} {sort:?} @{offset}: {p:?}"));
            }
        }
    }
    println!("n={n}: worst first-page p95 {worst:?} (limit {limit_ms} ms)");
    assert!(failed.is_empty(), "p95 over {limit_ms} ms at {n} rows:\n{}", failed.join("\n"));
}

#[test]
#[ignore]
fn filter_and_sort_50k_rows_under_150_ms() {
    filter_and_sort(50_000, 150, 20, true);
}

#[test]
#[ignore]
fn filter_and_sort_250k_rows_under_500_ms() {
    filter_and_sort(250_000, 500, 20, false);
}

// ---------- the pipeline under load ----------

fn fake_tool() -> PathBuf {
    let deps = std::env::current_exe().unwrap().parent().unwrap().to_path_buf();
    let p = deps.parent().unwrap().join("examples").join(format!("faketool{}", std::env::consts::EXE_SUFFIX));
    assert!(p.is_file(), "build the fake tool first: cargo build --profile perf --example faketool ({})", p.display());
    p
}

fn tools() -> ToolSet {
    let p = fake_tool();
    ToolSet {
        paths: [Tool::Subfinder, Tool::Dnsx, Tool::Httpx].into_iter().map(|t| (t, p.clone())).collect(),
        versions: HashMap::from([(Tool::Subfinder, "2.17.0".into()), (Tool::Dnsx, "1.3.1".into()), (Tool::Httpx, "1.12.0".into())]),
    }
}

/// What the app's window would receive, each event stamped with the time and this process's CPU.
#[derive(Default)]
struct Watch {
    states: Mutex<Vec<(Instant, f64, RunView)>>,
    logs: Mutex<Vec<(Instant, usize)>>,
}

impl Events for Watch {
    fn state(&self, v: &RunView) {
        self.states.lock().unwrap().push((Instant::now(), proc::cpu_secs(), v.clone()));
    }
    fn log(&self, _: &str, _: i64, lines: &[LogLine]) {
        self.logs.lock().unwrap().push((Instant::now(), lines.len()));
    }
}

/// Runs a Passive-only pipeline (enumerate then resolve) over a fake root and waits for the end.
async fn run_flood(root: &str, limit: Duration) -> (tempfile::TempDir, PathBuf, Arc<Watch>, Instant) {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    let e = store
        .create(NewEngagement { name: "perf".into(), client: None, notes: None, in_text: format!("*.{root}"), out_text: String::new(), authorized: true })
        .unwrap();
    let folder = store.folder(&e.id);
    let m = RunManager::new();
    let w = Arc::new(Watch::default());
    let req = StartRequest {
        engagement_id: e.id.clone(),
        folder: folder.clone(),
        settings: Settings::default(),
        profile: ProfileName::Passive,
        tools: Some(tools()),
        terms: {
            reconio_lib::terms::accept(&store, reconio_lib::terms::TERMS_VERSION).unwrap();
            TermsAccepted::check(&store).unwrap()
        },
    };
    let t0 = Instant::now();
    m.start(req, w.clone()).await.unwrap();
    while m.is_active(&e.id) {
        assert!(t0.elapsed() < limit, "the run did not end within {limit:?}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    (dir, folder, w, t0)
}

/// NFR-P4 and NFR-P6: results arrive at 1,000 a second for 10 s. The UI gets at most one message
/// per 50 ms or 500 lines, the run state at most twice a second, the core keeps up, and it uses
/// under 10% of one core while doing it.
#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn streaming_1000_results_per_second() {
    let _g = exclusive();
    let (_dir, folder, w, t0) = run_flood("flood.example", Duration::from_secs(120)).await;
    let states = w.states.lock().unwrap();
    let (start, cpu0, _) = &states[0];
    // The stream ends when the enumerate stage does.
    let (end, cpu1, _) = states.iter().find(|(_, _, v)| v.stage(Stage::Enumerate).state == StageState::Done).expect("enumerate finished");
    let wall = end.duration_since(*start).as_secs_f64();
    let cpu = (cpu1 - cpu0) / wall * 100.0;
    let in_window = |t: &Instant| t >= start && t <= end;
    let state_events = states.iter().filter(|(t, _, _)| in_window(t)).count();
    let logs = w.logs.lock().unwrap();
    let log_events = logs.iter().filter(|(t, _)| in_window(t)).count();
    let biggest_log = logs.iter().map(|(_, n)| *n).max().unwrap_or(0);
    let db = RunDb::open(&folder).unwrap();
    let stored: i64 = db.conn.query_row("SELECT COUNT(*) FROM subdomain", [], |r| r.get(0)).unwrap();
    println!(
        "stream: {stored} hosts stored; enumerate window {wall:.2} s; core CPU {cpu:.2}% of one core; \
         {state_events} state events ({:.1}/s), {log_events} log events ({:.1}/s, max {biggest_log} lines); whole run {:?}",
        state_events as f64 / wall,
        log_events as f64 / wall,
        t0.elapsed()
    );
    assert_eq!(stored, 10_000);
    // 10,000 names at 1,000 a second take 10 s; a core that kept up ends within a moment of that.
    assert!(wall < 12.0, "the core fell behind the stream: {wall:.2} s for a 10 s stream");
    assert!(cpu < 10.0, "NFR-P6: {cpu:.2}% of one core");
    assert!(biggest_log <= BATCH_MAX, "a log event held {biggest_log} lines");
    assert!(state_events as f64 / wall <= 2.5, "run state events: {state_events} in {wall:.1} s");
    assert!(log_events as f64 / wall <= 1000.0 / BATCH_INTERVAL.as_millis() as f64 + 1.0, "log events: {log_events} in {wall:.1} s");
}

/// NFR-P4 at the source: a tool printing 1,000 lines a second reaches the handler in batches of
/// at most 500 lines, no later than 50 ms (plus scheduling slack) after a line arrived.
#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn supervisor_batches_every_50_ms_or_500_lines() {
    let _g = exclusive();
    let log: Arc<Mutex<Vec<(Instant, usize)>>> = Arc::default();
    let sink = log.clone();
    let (_tx, rx) = tokio::sync::watch::channel(false);
    let args = ["-cs".to_string()];
    let end = supervisor::run_job(&fake_tool(), &args, Some("flood.example\n".into()), rx, move |b| sink.lock().unwrap().push((Instant::now(), b.len())))
        .await
        .unwrap();
    assert_eq!(end.code, Some(0));
    let log = log.lock().unwrap();
    let total: usize = log.iter().map(|(_, n)| n).sum();
    let max = log.iter().map(|(_, n)| *n).max().unwrap();
    let gaps: Vec<Duration> = log.windows(2).map(|w| w[1].0 - w[0].0).collect();
    let mut sorted = gaps.clone();
    let p95_gap = p95(&mut sorted);
    println!("supervisor: {total} lines in {} batches, max batch {max}, p95 gap {p95_gap:?}", log.len());
    assert_eq!(total, 10_000);
    assert!(max <= BATCH_MAX, "a batch held {max} lines");
    // A 1,000/s stream never reaches 500 lines in 50 ms, so the timer decides: about one batch per 50 ms.
    assert!(log.len() >= 150 && log.len() <= 260, "{} batches for a 10 s stream", log.len());
    assert!(p95_gap < BATCH_INTERVAL * 2, "p95 gap between batches {p95_gap:?}");
}

/// NFR-P5: the core's memory with 100,000 results ingested through the real pipeline, paged
/// through every view and exported. This is the Rust core only: the webview's memory is separate.
#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn core_memory_at_100k_results_under_400_mb() {
    let _g = exclusive();
    let (_, before) = proc::rss_mb();
    let t = Instant::now();
    let (_dir, folder, _w, _) = run_flood("burst.example", Duration::from_secs(600)).await;
    let ingest = t.elapsed();
    let (now, peak_ingest) = proc::rss_mb();
    let db = RunDb::open(&folder).unwrap();
    let stored: i64 = db.conn.query_row("SELECT COUNT(*) FROM subdomain", [], |r| r.get(0)).unwrap();
    assert_eq!(stored, 100_000);
    // What the app does with 100k results: page every view, and export the lot.
    for view in [View::Subdomains, View::Resolved] {
        for offset in [0, 50_000, 99_000] {
            results::query(&db.conn, &ResultsQuery { view, sort: None, filter: String::new(), offset, limit: 200, as_of: None }).unwrap();
        }
    }
    let spec = Spec { view: View::Resolved, filter: String::new(), preset: Preset::Csv, format: Format::Csv, as_of: None };
    let t = Instant::now();
    let n = export::write(&db.conn, &spec, &Context { engagement: "perf".into(), exported_at: 1_700_000_000 }, &mut std::io::sink()).unwrap();
    let exported = t.elapsed();
    let (after, peak) = proc::rss_mb();
    println!(
        "memory: start {before:.0} MB; after ingesting 100k ({stored} hosts) in {ingest:?}: now {now:.0} MB, peak {peak_ingest:.0} MB; \
         after paging and exporting {n} rows in {exported:?}: now {after:.0} MB, peak {peak:.0} MB"
    );
    assert!(peak < 400.0, "NFR-P5: peak working set {peak:.0} MB");
}

/// NFR-P1, the part the core owns: how long `Store::open` and reopening the last engagement take
/// with a large engagement on disk (the app's `setup` does exactly these before the window shows).
#[test]
#[ignore]
fn startup_open_with_a_large_engagement() {
    let _g = exclusive();
    let dir = tempfile::tempdir().unwrap();
    let id = {
        let mut store = Store::open(dir.path()).unwrap();
        let e = store
            .create(NewEngagement {
                name: "big".into(),
                client: None,
                notes: None,
                in_text: "*.corp1.example".into(),
                out_text: String::new(),
                authorized: true,
            })
            .unwrap();
        drop(seed(&store.folder(&e.id), 100_000));
        e.id
    };
    let mut times = Vec::new();
    for _ in 0..5 {
        let t = Instant::now();
        let store = Store::open(dir.path()).unwrap();
        let _ = store.last_engagement().unwrap();
        let _ = store.open_engagement(&id).unwrap();
        times.push(t.elapsed());
    }
    println!("startup: Store::open + reopen last engagement (100k hosts): {times:?}");
    assert!(times.iter().all(|t| t.as_millis() < 500));
}

/// Fills the folder named by RECONIO_PERF_DATA with a finished onboarding and one open engagement of
/// 100,000 hosts, for `scripts/measure-startup.ps1`, which starts the release app on it (NFR-P1).
#[test]
#[ignore]
fn prepare_startup_data() {
    let _g = exclusive();
    // A helper for scripts/measure-startup.ps1, not a check: it does nothing unless RECONIO_PERF_DATA names an empty folder.
    let Some(dir) = std::env::var_os("RECONIO_PERF_DATA").map(PathBuf::from) else { return };
    assert!(!dir.join("app.db").exists(), "{} already holds Reconio data", dir.display());
    std::fs::create_dir_all(&dir).unwrap();
    let mut store = Store::open(&dir).unwrap();
    store.set_setting("onboarding_done", "1").unwrap();
    let e = store
        .create(NewEngagement {
            name: "big.example".into(),
            client: None,
            notes: None,
            in_text: "*.corp1.example".into(),
            out_text: String::new(),
            authorized: true,
        })
        .unwrap();
    drop(seed(&store.folder(&e.id), 100_000));
    store.open_engagement(&e.id).unwrap();
}
