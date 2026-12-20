//! A stand-in for subfinder, dnsx and httpx in the pipeline integration tests (PRD §17).
//! It picks its role from the arguments Reconio builds and answers from fixed rules, so a full
//! run needs no network:
//!
//! - subfinder (`-cs`): for each root on stdin, prints www, api, mail, vpn, shop, redir,
//!   a.legacy, status and nx under it, plus w1 to w250 under a root containing `big`. A root
//!   containing `slow` sleeps 60 s first; `fail` exits 2.
//! - dnsx (`-cname`): `nx.*` and wildcard probe names (`rw-*`) do not resolve, except under a root
//!   containing `wild`, where they and `www.*` answer 192.0.2.250. `vpn.*` → 203.0.113.5, `mail.*` → 198.51.100.7, `shop.*` has a CNAME chain
//!   to myshopify.com, anything else gets an address in 192.0.2.0/24.
//! - httpx (`-probe`): every host answers 200 on https, `redir.*` answers 301 to
//!   https://login.partner.example/, and `api.*` also times out on http. A chunk with hosts under
//!   a `big` root takes 2 s, so a test can pause in the middle of the probe stage.
//!
//! Test hooks that change nothing for the other tests:
//!
//! - Input log: when the first resolver after `-r` (dnsx, httpx) is in 198.18.0.0/15, every input
//!   line is appended as `role<TAB>input` to `<temp dir>/reconio-faketool-<resolver>.log`. A test
//!   gives its run a resolver of its own and reads the file to see exactly what each tool was sent.
//! - A root containing `drift` also lists `drift.<root>`, which httpx reaches at an address other
//!   than the one dnsx gave (DNS changed between the two lookups).
//! - dnsx answers the wildcard probe names of a root containing `lagwild` only after 700 ms, so
//!   a chunk that does not wait for the wildcard detection is visibly ahead of it.

use std::io::{BufRead, Write};

/// The test hook: where this run's input log goes, when its resolver asks for one.
fn input_log(args: &[String]) -> Option<std::path::PathBuf> {
    let i = args.iter().position(|a| a == "-r")?;
    let first = args.get(i + 1)?.split(',').next()?.to_string();
    first.starts_with("198.18.").then(|| std::env::temp_dir().join(format!("reconio-faketool-{first}.log")))
}

fn log_inputs(args: &[String], role: &str, input: &[String]) {
    let Some(path) = input_log(args) else { return };
    // One write for the whole input: tools run at the same time append to the same file, and
    // separate small writes would interleave their lines.
    let text: String = input.iter().map(|line| format!("{role}\t{line}\n")).collect();
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = f.write_all(text.as_bytes());
    }
}

fn ip_for(host: &str) -> String {
    if host.starts_with("vpn.") {
        return "203.0.113.5".into();
    }
    if host.starts_with("mail.") {
        return "198.51.100.7".into();
    }
    // Under a root with wildcard DNS, `www` only gets the wildcard answer.
    if host.contains("wild") && (host.starts_with("rw-") || host.starts_with("www.")) {
        return "192.0.2.250".into();
    }
    let n: u32 = host.bytes().map(u32::from).sum();
    format!("192.0.2.{}", n % 200 + 1)
}

/// Prints `h<i>.<root>` lines: all 100,000 at once, or 1,000 a second (on average) for 10 s.
fn flood(out: &mut impl Write, root: &str, burst: bool) {
    let start = std::time::Instant::now();
    let total: u64 = if burst { 100_000 } else { 10_000 };
    let mut sent = 0u64;
    while sent < total {
        let due = if burst { total } else { ((start.elapsed().as_secs_f64() * 1000.0) as u64).min(total) };
        while sent < due {
            let _ = writeln!(out, r#"{{"host":"h{sent}.{root}","input":"{root}","sources":["fake","crtsh"]}}"#);
            sent += 1;
        }
        let _ = out.flush();
        if !burst {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let has = |f: &str| args.iter().any(|a| a == f);
    let input: Vec<String> = std::io::stdin().lock().lines().map_while(Result::ok).filter(|l| !l.trim().is_empty()).collect();
    let out = std::io::stdout();
    let mut out = out.lock();

    if has("-cs") {
        for root in &input {
            if root.contains("slow") {
                std::thread::sleep(std::time::Duration::from_secs(60));
            }
            if root.contains("fail") {
                eprintln!("[ERR] fake failure");
                std::process::exit(2);
            }
            // Performance tests (tests/perf.rs): `flood` streams 1,000 names a second for 10 s;
            // `burst` prints 100,000 names as fast as the pipe takes them.
            if root.contains("flood") || root.contains("burst") {
                flood(&mut out, root, root.contains("burst"));
                continue;
            }
            for w in ["www", "api", "mail", "vpn", "shop", "redir", "a.legacy", "status", "nx"] {
                let _ = writeln!(out, r#"{{"host":"{w}.{root}","input":"{root}","sources":["fake","crtsh"]}}"#);
            }
            if root.contains("drift") {
                let _ = writeln!(out, r#"{{"host":"drift.{root}","input":"{root}","sources":["fake"]}}"#);
            }
            if root.contains("big") {
                for i in 1..=250 {
                    let _ = writeln!(out, r#"{{"host":"w{i}.{root}","input":"{root}","sources":["fake"]}}"#);
                }
            }
        }
    } else if has("-cname") {
        log_inputs(&args, "dnsx", &input);
        if input.iter().any(|h| h.starts_with("rw-") && h.contains("lagwild")) {
            std::thread::sleep(std::time::Duration::from_millis(700));
        }
        for h in &input {
            if h.starts_with("nx.") || (h.starts_with("rw-") && !h.contains("wild")) {
                continue;
            }
            let cname = if h.starts_with("shop.") { r#","cname":["acme-shop.myshopify.com","shops.myshopify.com"]"# } else { "" };
            let _ = writeln!(out, r#"{{"host":"{h}","a":["{}"]{cname},"status_code":"NOERROR"}}"#, ip_for(h));
        }
    } else if has("-probe") {
        log_inputs(&args, "httpx", &input);
        if input.iter().any(|h| h.contains("big.")) {
            std::thread::sleep(std::time::Duration::from_secs(2));
        }
        for h in &input {
            // `drift.*`: httpx's own lookup gave another address than dnsx's.
            let ip = if h.starts_with("drift.") { "192.0.2.251".to_string() } else { ip_for(h) };
            if h.starts_with("redir.") {
                let _ = writeln!(
                    out,
                    r#"{{"port":"443","url":"https://{h}:443","input":"{h}","location":"https://login.partner.example/","scheme":"https","host":"{h}","host_ip":"{ip}","status_code":301,"time":"12ms","failed":false}}"#
                );
                continue;
            }
            let _ = writeln!(
                out,
                r#"{{"port":"443","url":"https://{h}:443","input":"{h}","title":"Fake {h}","scheme":"https","webserver":"nginx","host":"{h}","host_ip":"{ip}","tech":["Nginx"],"status_code":200,"content_length":10,"time":"20.5ms","failed":false}}"#
            );
            if h.starts_with("api.") {
                let _ = writeln!(
                    out,
                    r#"{{"url":"http://{h}:80","input":"{h}","status_code":0,"failed":true,"error":"context deadline exceeded (Client.Timeout)"}}"#
                );
            }
        }
    } else {
        eprintln!("faketool: unknown role");
        std::process::exit(64);
    }
}
