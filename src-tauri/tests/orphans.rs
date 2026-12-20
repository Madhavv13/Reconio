//! NFR-R2: no tool process outlives Reconio, even when Reconio is killed outright (a crash, or
//! End task). A child process starts a run whose tool hangs, the test kills that child the hard
//! way, and then checks that the tool is gone. On Windows the Job Object ends it; on Linux the
//! parent-death signal; on macOS the process group is ended by the next launch (PRD §9.3).

use reconio_lib::engagements::{NewEngagement, Store};
use reconio_lib::pipeline::log::LogLine;
use reconio_lib::pipeline::manager::{StartRequest, TermsAccepted};
use reconio_lib::pipeline::orchestrator::ToolSet;
use reconio_lib::pipeline::{Events, ProfileName, RunManager, RunView};
use reconio_lib::settings::Settings;
use reconio_lib::tools::Tool;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The proof of accepted terms every start needs (PRD 15.3): a store of its own that accepted them.
fn terms() -> TermsAccepted {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    reconio_lib::terms::accept(&store, reconio_lib::terms::TERMS_VERSION).unwrap();
    TermsAccepted::check(&store).unwrap()
}

struct Quiet;
impl Events for Quiet {
    fn state(&self, _: &RunView) {}
    fn log(&self, _: &str, _: i64, _: &[LogLine]) {}
}

fn fake_tool() -> PathBuf {
    let deps = std::env::current_exe().unwrap().parent().unwrap().to_path_buf();
    deps.parent().unwrap().join("examples").join(format!("faketool{}", std::env::consts::EXE_SUFFIX))
}

/// True while a process with this executable name is running.
fn running(name: &str) -> bool {
    #[cfg(windows)]
    {
        let out = Command::new("tasklist").args(["/FI", &format!("IMAGENAME eq {name}"), "/NH"]).output().unwrap();
        String::from_utf8_lossy(&out.stdout).to_lowercase().contains(&name.to_lowercase())
    }
    #[cfg(not(windows))]
    {
        Command::new("pgrep").args(["-f", name]).output().map(|o| o.status.success()).unwrap_or(false)
    }
}

fn wait_until(limit: Duration, f: impl Fn() -> bool) -> bool {
    let t = Instant::now();
    while t.elapsed() < limit {
        if f() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    f()
}

/// The child: starts a run whose subfinder hangs (root `slow.example`) and then waits to be killed.
/// Does nothing unless the parent test below starts it.
#[tokio::test(flavor = "multi_thread")]
async fn orphan_child_process() {
    let (Ok(dir), Ok(tool)) = (std::env::var("RECONIO_ORPHAN_DIR"), std::env::var("RECONIO_ORPHAN_TOOL")) else { return };
    let mut store = Store::open(Path::new(&dir)).unwrap();
    let e = store
        .create(NewEngagement { name: "orphan".into(), client: None, notes: None, in_text: "slow.example".into(), out_text: String::new(), authorized: true })
        .unwrap();
    let tool = PathBuf::from(tool);
    let tools = ToolSet { paths: [Tool::Subfinder, Tool::Dnsx, Tool::Httpx].into_iter().map(|t| (t, tool.clone())).collect(), versions: HashMap::new() };
    let m = RunManager::new();
    let req = StartRequest {
        engagement_id: e.id.clone(),
        folder: store.folder(&e.id),
        settings: Settings::default(),
        profile: ProfileName::Passive,
        tools: Some(tools),
        terms: terms(),
    };
    m.start(req, Arc::new(Quiet)).await.unwrap();
    println!("ORPHAN-CHILD-STARTED");
    tokio::time::sleep(Duration::from_secs(120)).await;
}

#[test]
fn no_tool_outlives_a_killed_reconio() {
    let dir = tempfile::tempdir().unwrap();
    let name = format!("faketool-orphan-{}{}", std::process::id(), std::env::consts::EXE_SUFFIX);
    let tool = dir.path().join(&name);
    std::fs::copy(fake_tool(), &tool).expect("build the fake tool first: cargo build --example faketool");

    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["orphan_child_process", "--exact", "--nocapture", "--test-threads=1"])
        .env("RECONIO_ORPHAN_DIR", dir.path().join("data"))
        .env("RECONIO_ORPHAN_TOOL", &tool)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();

    assert!(wait_until(Duration::from_secs(20), || running(&name)), "the run did not start its tool");
    // Kill Reconio the hard way: no shutdown code runs (TerminateProcess / SIGKILL).
    child.kill().unwrap();
    child.wait().unwrap();
    let gone = wait_until(Duration::from_secs(5), || !running(&name));
    if !gone {
        #[cfg(windows)]
        let _ = Command::new("taskkill").args(["/F", "/IM", &name]).output();
    }
    assert!(gone, "{name} outlived the killed Reconio process");
}
