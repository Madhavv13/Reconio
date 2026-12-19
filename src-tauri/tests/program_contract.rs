//! Program caps and headers against the real pinned httpx (PRD §17, ENG-10, Q24): the headers
//! and the program's User-Agent must arrive at a server exactly as the user wrote them, and the
//! per-minute rate flag must exist and slow the probes down.
//!
//! The server is a local fixture on 127.0.0.1 that records the headers of every request it gets,
//! so the test needs no network. It needs the real binary, so it is opt-in, like `real_tools_smoke`:
//!
//!     cargo test --test program_contract -- --ignored --nocapture

use reconio_lib::pipeline::adapters::httpx;
use reconio_lib::pipeline::{Profile, ProfileName};
use reconio_lib::program::{Header, ProgramProfile, ProgramRules, RateUnit};
use reconio_lib::settings::Settings;
use reconio_lib::supervisor::run_job;
use reconio_lib::tools::{Tool, resolve_path};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::watch;

/// One request as the fixture saw it: header names in lower case, in the order they arrived.
type Request = Vec<(String, String)>;

struct Fixture {
    ports: Vec<u16>,
    requests: Arc<Mutex<Vec<Request>>>,
}

impl Fixture {
    /// `servers` listeners on free ports of 127.0.0.1, all recording into one list.
    fn start(servers: usize) -> Fixture {
        let requests = Arc::new(Mutex::new(Vec::new()));
        let ports = (0..servers)
            .map(|_| {
                let listener = TcpListener::bind("127.0.0.1:0").unwrap();
                let port = listener.local_addr().unwrap().port();
                let seen = requests.clone();
                std::thread::spawn(move || {
                    for stream in listener.incoming().flatten() {
                        let seen = seen.clone();
                        std::thread::spawn(move || serve(stream, &seen));
                    }
                });
                port
            })
            .collect();
        Fixture { ports, requests }
    }

    fn requests(&self) -> Vec<Request> {
        self.requests.lock().unwrap().clone()
    }
}

/// Reads one request, records its headers and answers 200. A TLS hello (httpx tries https first
/// on a bare port) is not a request and is ignored.
fn serve(mut stream: TcpStream, seen: &Mutex<Vec<Request>>) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
    let mut buf = Vec::new();
    let mut chunk = [0u8; 2048];
    while !buf.windows(4).any(|w| w == b"\r\n\r\n") && buf.len() < 16 * 1024 {
        match stream.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
        }
    }
    let text = String::from_utf8_lossy(&buf);
    let mut lines = text.split("\r\n");
    if !lines.next().is_some_and(|l| l.ends_with("HTTP/1.1") || l.ends_with("HTTP/1.0")) {
        return;
    }
    let headers: Request =
        lines.take_while(|l| !l.is_empty()).filter_map(|l| l.split_once(':')).map(|(n, v)| (n.trim().to_ascii_lowercase(), v.trim().to_string())).collect();
    seen.lock().unwrap().push(headers);
    let body = "<html><head><title>fixture</title></head><body>ok</body></html>";
    let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
}

fn value<'a>(r: &'a Request, name: &str) -> Vec<&'a str> {
    r.iter().filter(|(n, _)| n == name).map(|(_, v)| v.as_str()).collect()
}

/// Thorough, with the program rules resolved the way a run does when it starts.
fn profile(ports: &[u16], program: &ProgramProfile) -> Profile {
    let mut p = Profile::build(ProfileName::Thorough, &Settings::default());
    p.probe.ports = ports.to_vec();
    p.program = ProgramRules::resolve(program).unwrap();
    p
}

/// Runs the real httpx with the arguments Reconio builds, on `hosts`, and returns how long it took.
async fn probe(p: &Profile, hosts: &str) -> Duration {
    let args = httpx::args(p);
    println!("httpx {}", args.join(" "));
    let (_tx, rx) = watch::channel(false);
    let started = Instant::now();
    let end = run_job(&resolve_path(Tool::Httpx), &args, Some(hosts.to_string()), rx, |lines| {
        for l in lines {
            println!("  httpx> {}", l.text);
        }
    })
    .await
    .unwrap();
    assert_eq!(end.code, Some(0), "httpx exited with an error");
    started.elapsed()
}

fn header(name: &str, value: &str) -> Header {
    Header { name: name.into(), value: value.into() }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "runs the real httpx binary"]
async fn httpx_sends_the_program_headers_and_user_agent() {
    let server = Fixture::start(1);
    let program = ProgramProfile {
        handle: Some("pentester".into()),
        user_agent: Some("Infomaniak-YWH-Bugbounty/{handle}".into()),
        headers: vec![header("X-Intigriti-Username", "{handle}"), header("X-Bug-Bounty", "h1-{handle}")],
        ..Default::default()
    };
    probe(&profile(&server.ports, &program), "127.0.0.1\n").await;

    let requests = server.requests();
    assert!(!requests.is_empty(), "the fixture got no request");
    for r in &requests {
        assert_eq!(value(r, "x-intigriti-username"), ["pentester"], "{r:?}");
        assert_eq!(value(r, "x-bug-bounty"), ["h1-pentester"], "{r:?}");
        // Q24: the program's User-Agent is the only one sent, never httpx's random one.
        assert_eq!(value(r, "user-agent"), ["Infomaniak-YWH-Bugbounty/pentester"], "{r:?}");
    }
}

/// What httpx does with no program User-Agent: it picks a random browser one. This is the
/// behaviour the program's value has to beat, so the test above proves something.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "runs the real httpx binary"]
async fn without_a_program_user_agent_httpx_sends_its_own() {
    let server = Fixture::start(1);
    probe(&profile(&server.ports, &ProgramProfile::default()), "127.0.0.1\n").await;
    let requests = server.requests();
    assert!(!requests.is_empty());
    for r in &requests {
        let ua = value(r, "user-agent");
        assert_eq!(ua.len(), 1, "{r:?}");
        assert!(ua[0].starts_with("Mozilla/"), "expected a random browser User-Agent, got {ua:?}");
    }
}

/// `-rlm` is accepted by the pinned httpx and holds the probes to the per-minute cap. The limiter
/// lets a burst of one cap's worth through at once and then waits for the next minute window, so
/// the test sends one request more than the cap: the last one has to wait. An uncapped run of the
/// same probes finishes at once.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "runs the real httpx binary"]
async fn a_per_minute_cap_slows_the_probes() {
    let server = Fixture::start(3);
    let program = ProgramProfile { rate_cap: Some(2), rate_unit: RateUnit::Minute, ..Default::default() };
    let p = profile(&server.ports, &program);
    let args = httpx::args(&p);
    assert!(args.iter().any(|a| a == "-rlm") && !args.iter().any(|a| a == "-rl"), "{args:?}");
    let took = probe(
        &p,
        "127.0.0.1
",
    )
    .await;
    println!("{} requests in {took:?}", server.requests().len());
    assert_eq!(server.requests().len(), 3, "every port was probed");
    assert!(took >= Duration::from_secs(5), "2 a minute cannot send 3 requests at once, but they took {took:?}");

    let free = Fixture::start(3);
    let quick = probe(
        &profile(&free.ports, &ProgramProfile::default()),
        "127.0.0.1
",
    )
    .await;
    assert_eq!(free.requests().len(), 3);
    assert!(quick < Duration::from_secs(15), "uncapped probes took {quick:?}");
}
