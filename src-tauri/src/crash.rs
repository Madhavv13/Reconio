//! Crash log (PRD §15.2). The release build aborts on panic (see `[profile.release]`), so a panic
//! hook writes one scrubbed entry to `crash.log` in the data folder first. The entry says where
//! the panic happened and, for a fixed message, what it said. It never holds hostnames, URLs,
//! IP addresses, keys or paths: a message built at run time (which could carry any of them) is
//! reduced to its plain words, and numbers and anything else are replaced with `<redacted>`.
//! Nothing is sent anywhere; the file is for the user to attach to a bug report if they choose.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

pub const FILE: &str = "crash.log";
/// The log is cut back to nothing past this size, so it cannot grow without bound.
const MAX_BYTES: u64 = 256 * 1024;
/// Longest scrubbed message kept.
const MAX_MESSAGE: usize = 300;

static DIR: OnceLock<PathBuf> = OnceLock::new();

/// Where `crash.log` goes. Set once the data folder is known; a panic before that is not logged.
pub fn set_dir(dir: &Path) {
    let _ = DIR.set(dir.to_path_buf());
}

/// Installs the panic hook. Call first thing in `run`.
pub fn install() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let thread = std::thread::current();
        let payload = payload(info.payload());
        let (file, line) = info.location().map(|l| (l.file(), l.line())).unwrap_or(("unknown", 0));
        if let Some(dir) = DIR.get() {
            let entry = render(crate::db::now(), thread.name().unwrap_or("unnamed"), file, line, &payload);
            let _ = append(&dir.join(FILE), &entry);
        }
        // Debug builds also print the full message to the console, where it never leaves the machine.
        if cfg!(debug_assertions) {
            previous(info);
        }
    }));
}

/// Start-up failed (for example no WebView2): logs the scrubbed error and exits with a failure code.
pub fn fatal(context: &str, error: &dyn std::fmt::Display) -> ! {
    let entry = render(crate::db::now(), "main", "startup", 0, &Payload::Built(&format!("{context}: {error}")));
    if let Some(dir) = DIR.get() {
        let _ = append(&dir.join(FILE), &entry);
    }
    eprintln!("Reconio {context}: {error}");
    show_message(&format!("{context}.

{error}

Nothing was deleted. If this keeps happening, keep the data folder as it is and report the problem."));
    std::process::exit(1)
}

/// A message box, for a failure before the window exists. The text stays on this machine.
#[cfg(windows)]
fn show_message(text: &str) {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR, MB_OK};
    let wide = |s: &str| std::ffi::OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect::<Vec<u16>>();
    // SAFETY: both strings are NUL-terminated and outlive the call; a null owner window is allowed.
    unsafe {
        MessageBoxW(std::ptr::null_mut(), wide(text).as_ptr(), wide("Reconio").as_ptr(), MB_OK | MB_ICONERROR);
    }
}

#[cfg(not(windows))]
fn show_message(_text: &str) {}

/// A panic message, and whether it was a fixed literal (safe as written) or built at run time.
pub enum Payload<'a> {
    Fixed(&'a str),
    Built(&'a str),
    Unknown,
}

fn payload<'a>(p: &'a (dyn std::any::Any + Send)) -> Payload<'a> {
    // `&'static str` can only be a literal in the source, so it cannot hold user data.
    if let Some(s) = p.downcast_ref::<&'static str>() {
        Payload::Fixed(s)
    } else if let Some(s) = p.downcast_ref::<String>() {
        Payload::Built(s)
    } else {
        Payload::Unknown
    }
}

/// One log entry: when, where and what, on one line.
pub fn render(at: i64, thread: &str, file: &str, line: u32, payload: &Payload) -> String {
    let message = match payload {
        Payload::Fixed(s) => truncate(s),
        Payload::Built(s) => truncate(&scrub(s)),
        Payload::Unknown => "(no message)".to_string(),
    };
    format!(
        "{} Reconio {} {}-{} thread {} panicked at {}:{}: {}\n",
        utc(at),
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH,
        scrub_word(thread),
        source_path(file),
        line,
        message.replace(['\r', '\n'], " ")
    )
}

fn truncate(s: &str) -> String {
    s.chars().take(MAX_MESSAGE).collect()
}

/// A thread name is ours (`tokio-runtime-worker`), but it is still passed through the scrubber.
fn scrub_word(s: &str) -> String {
    if s.len() <= 40 && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == ':') {
        s.to_string()
    } else {
        "<redacted>".to_string()
    }
}

/// A source path as the crate sees it (`src/results/filter.rs`). An absolute path, from a
/// dependency, is cut to its last three parts so the user's folders are not in it.
fn source_path(file: &str) -> String {
    let f = file.replace('\\', "/");
    let absolute = f.starts_with('/') || f.as_bytes().get(1) == Some(&b':');
    if !absolute {
        return f;
    }
    let parts: Vec<&str> = f.split('/').filter(|p| !p.is_empty()).collect();
    let keep = parts.len().saturating_sub(3);
    parts.iter().skip(keep).copied().collect::<Vec<_>>().join("/")
}

/// Keeps plain words and drops everything else. A word is kept when it is made of letters only
/// (with `::` allowed between them, as in `Option::unwrap`) or is a short number. Anything with
/// a dot, slash, colon pair, digit mix, underscore or hyphen, which is what hostnames, URLs, IP
/// addresses, paths and keys have, becomes `<redacted>`. The text after `Err` value: is dropped,
/// because that is where a formatted error value (with its own data) comes.
pub fn scrub(message: &str) -> String {
    let message = message.split("` value:").next().unwrap_or(message);
    message
        .split_whitespace()
        .map(|w| {
            let core = w.trim_matches(|c: char| matches!(c, '`' | '\'' | '"' | ',' | ';' | '(' | ')' | '!' | '?' | ':'));
            let word = !core.is_empty() && core.split("::").all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_alphabetic()));
            let number = !core.is_empty() && core.len() <= 6 && core.chars().all(|c| c.is_ascii_digit());
            if core.is_empty() || ((word || number) && core.len() <= 24) { w.to_string() } else { "<redacted>".to_string() }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// `2026-12-17T10:11:12Z` from Unix seconds.
fn utc(secs: i64) -> String {
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    // Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z", rem / 3600, rem % 3600 / 60, rem % 60)
}

/// Appends an entry, starting the file over when it has grown past the cap.
pub fn append(path: &Path, entry: &str) -> std::io::Result<()> {
    let big = std::fs::metadata(path).map(|m| m.len() > MAX_BYTES).unwrap_or(false);
    let mut f = std::fs::OpenOptions::new().create(true).append(!big).write(true).truncate(big).open(path)?;
    f.write_all(entry.as_bytes())?;
    f.sync_all()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utc_is_correct() {
        assert_eq!(utc(0), "1970-01-01T00:00:00Z");
        assert_eq!(utc(1_766_000_000), "2025-12-17T19:33:20Z");
        assert_eq!(utc(951_782_400), "2000-02-29T00:00:00Z");
    }

    #[test]
    fn scrub_keeps_plain_words_and_drops_anything_that_could_be_data() {
        let m = "called `Option::unwrap()` on a `None` value";
        assert_eq!(scrub(m), m);
        assert_eq!(scrub("index out of bounds: the len is 3 but the index is 5"), "index out of bounds: the len is 3 but the index is 5");
        let leaky = "no rule for admin.acme.example at 10.0.0.1:443, see https://x.example/a?k=1 in C:\\Users\\me\\engagements\\abc\\engagement.db with key ghp_abcdefghijklmnop and sk-1234";
        let out = scrub(leaky);
        for s in ["acme", "10.0.0.1", "https", "Users", "engagement.db", "ghp_", "1234", "443"] {
            assert!(!out.contains(s), "{s} survived: {out}");
        }
        assert!(out.starts_with("no rule for <redacted> at <redacted>"), "{out}");
        // A long run of letters (a key, a base64 body) goes too.
        assert!(!scrub("token abcdefghijklmnopqrstuvwxyzABCDEFGH").contains("abcdef"));
        // The value inside an Err is dropped.
        let e = scrub("called `Result::unwrap()` on an `Err` value: Os { code: 2, message: \"admin.acme.example\" }");
        assert_eq!(e, "called `Result::unwrap()` on an `Err");
        assert!(!e.contains("acme"));
    }

    #[test]
    fn entries_hold_location_and_scrubbed_message_only() {
        let built = "bad host admin.acme.example";
        let e = render(0, "main", "src\\results\\filter.rs", 178, &Payload::Built(built));
        assert!(e.starts_with("1970-01-01T00:00:00Z Reconio "), "{e}");
        assert!(e.contains(" thread main panicked at src/results/filter.rs:178: bad host <redacted>\n"), "{e}");
        assert!(!e.contains("acme"));
        // A fixed message is kept as written; a payload of another type has no message.
        assert!(render(0, "main", "a.rs", 1, &Payload::Fixed("engagement.db is open")).contains("engagement.db is open"));
        assert!(render(0, "main", "a.rs", 1, &Payload::Unknown).contains("(no message)"));
        // A thread name that is not ours is not trusted either.
        assert!(render(0, "acme.example worker", "a.rs", 1, &Payload::Unknown).contains("thread <redacted> panicked"));
        // A message cannot add lines to the log.
        assert_eq!(render(0, "main", "a.rs", 1, &Payload::Fixed("a\nb")).matches('\n').count(), 1);
    }

    #[test]
    fn dependency_paths_lose_the_users_folders() {
        assert_eq!(source_path("C:\\Users\\jane\\.cargo\\registry\\src\\index\\tokio-1.0\\src\\runtime\\x.rs"), "src/runtime/x.rs");
        assert_eq!(source_path("/home/jane/.cargo/registry/src/index/tokio-1.0/src/io/y.rs"), "src/io/y.rs");
        assert_eq!(source_path("src\\results\\filter.rs"), "src/results/filter.rs");
    }

    #[test]
    fn the_log_is_appended_and_capped() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join(FILE);
        append(&p, "one\n").unwrap();
        append(&p, "two\n").unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "one\ntwo\n");
        std::fs::write(&p, vec![b'x'; MAX_BYTES as usize + 1]).unwrap();
        append(&p, "fresh\n").unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "fresh\n");
    }

    /// The hook itself: a panic in a thread leaves a scrubbed entry. Runs in a child process
    /// because the hook is process-wide.
    #[test]
    fn the_hook_writes_a_scrubbed_entry() {
        if std::env::var_os("RECONIO_CRASH_CHILD").is_some() {
            let dir = PathBuf::from(std::env::var_os("RECONIO_CRASH_DIR").unwrap());
            set_dir(&dir);
            install();
            let host = std::env::var("RECONIO_CRASH_HOST").unwrap();
            let _ = std::thread::spawn(move || panic!("cannot reach {host}")).join();
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "crash::tests::the_hook_writes_a_scrubbed_entry", "--nocapture"])
            .env("RECONIO_CRASH_CHILD", "1")
            .env("RECONIO_CRASH_DIR", dir.path())
            .env("RECONIO_CRASH_HOST", "admin.acme.example")
            .output()
            .unwrap();
        assert!(status.status.success());
        let log = std::fs::read_to_string(dir.path().join(FILE)).unwrap();
        assert!(log.contains("panicked at src") && log.contains("cannot reach <redacted>"), "{log}");
        assert!(!log.contains("acme"), "{log}");
    }
}
