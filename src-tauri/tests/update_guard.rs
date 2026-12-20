//! UPD-03: an update is never applied while any run is active. Uses the RunManager with the fake
//! tool (`examples/faketool.rs`), like tests/pipeline.rs: `slow.example` keeps the run going.

use reconio_lib::engagements::{NewEngagement, Store};
use reconio_lib::error::ErrorCode;
use reconio_lib::pipeline::log::LogLine;
use reconio_lib::pipeline::manager::{StartRequest, TermsAccepted};
use reconio_lib::pipeline::orchestrator::ToolSet;
use reconio_lib::pipeline::{Events, ProfileName, RunManager, RunView};
use reconio_lib::settings::Settings;
use reconio_lib::tools::Tool;
use reconio_lib::update::apply_guard;
use std::collections::HashMap;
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

fn tools() -> ToolSet {
    let deps = std::env::current_exe().unwrap().parent().unwrap().to_path_buf();
    let p = deps.parent().unwrap().join("examples").join(format!("faketool{}", std::env::consts::EXE_SUFFIX));
    assert!(p.is_file(), "build the fake tool first: cargo build --example faketool ({})", p.display());
    ToolSet {
        paths: [Tool::Subfinder, Tool::Dnsx, Tool::Httpx].into_iter().map(|t| (t, p.clone())).collect(),
        versions: HashMap::from([(Tool::Subfinder, "2.17.0".into()), (Tool::Dnsx, "1.3.1".into()), (Tool::Httpx, "1.12.0".into())]),
    }
}

async fn wait_idle(m: &RunManager, id: &str) {
    let t = Instant::now();
    while m.is_active(id) {
        assert!(t.elapsed() < Duration::from_secs(30), "the run did not end");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_update_is_refused_while_a_run_is_active_and_allowed_after() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    let e = store
        .create(NewEngagement { name: "t".into(), client: None, notes: None, in_text: "slow.example".into(), out_text: String::new(), authorized: true })
        .unwrap();
    let folder = store.folder(&e.id);

    let m = RunManager::new();
    // Nothing is running: an update may be applied.
    assert!(apply_guard(&m).is_ok());

    let req = StartRequest {
        engagement_id: e.id.clone(),
        folder: folder.clone(),
        settings: Settings::default(),
        profile: ProfileName::Default,
        tools: Some(tools()),
        terms: terms(),
    };
    m.start(req, Arc::new(Quiet)).await.unwrap();

    // The run is going: the update waits, and the message says what to do.
    let refused = apply_guard(&m).unwrap_err();
    assert_eq!(refused.code, ErrorCode::RunBlocked);
    assert!(refused.message.contains("run is active") && refused.message.contains("stop it"), "{}", refused.message);

    // Stopping the run lets the update through.
    m.stop(&e.id, &folder).unwrap();
    wait_idle(&m, &e.id).await;
    assert!(apply_guard(&m).is_ok());
}
