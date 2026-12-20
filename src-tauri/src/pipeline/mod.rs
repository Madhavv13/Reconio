//! The run engine (PRD §7.4, §11): subfinder → dnsx → httpx per engagement, with the scope
//! checks of §11.3 between the stages. The webview only starts, stops and watches runs; the
//! core builds every argument and writes every result (§9.2).

pub mod adapters;
pub mod admit;
pub mod details;
pub mod log;
pub mod manager;
pub mod orchestrator;
pub mod private;
pub mod profile;
pub mod provider_config;
pub mod resume;
pub mod store;
pub mod thirdparty;
pub mod wildcard;

use crate::tools::Tool;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

pub use log::{Level, LogLine};
pub use manager::RunManager;
pub use profile::{Profile, ProfileName};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export)]
pub enum Stage {
    Enumerate,
    Bruteforce,
    Resolve,
    Probe,
}

impl Stage {
    pub const ALL: [Stage; 4] = [Stage::Enumerate, Stage::Bruteforce, Stage::Resolve, Stage::Probe];

    pub fn as_str(self) -> &'static str {
        match self {
            Stage::Enumerate => "enumerate",
            Stage::Bruteforce => "bruteforce",
            Stage::Resolve => "resolve",
            Stage::Probe => "probe",
        }
    }
    pub fn parse(s: &str) -> Option<Stage> {
        Stage::ALL.into_iter().find(|x| x.as_str() == s)
    }
    pub fn tool(self) -> Tool {
        match self {
            Stage::Enumerate => Tool::Subfinder,
            Stage::Bruteforce | Stage::Resolve => Tool::Dnsx,
            Stage::Probe => Tool::Httpx,
        }
    }
    /// The scope check that follows this stage (§11.3).
    pub fn check(self) -> u8 {
        match self {
            Stage::Enumerate | Stage::Bruteforce => 2,
            Stage::Resolve => 3,
            Stage::Probe => 4,
        }
    }
    fn index(self) -> usize {
        self as usize
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export)]
pub enum RunState {
    Queued,
    Running,
    Pausing,
    Paused,
    Stopping,
    Completed,
    Stopped,
    Failed,
    Interrupted,
}

impl RunState {
    pub fn as_str(self) -> &'static str {
        match self {
            RunState::Queued => "queued",
            RunState::Running => "running",
            RunState::Pausing => "pausing",
            RunState::Paused => "paused",
            RunState::Stopping => "stopping",
            RunState::Completed => "completed",
            RunState::Stopped => "stopped",
            RunState::Failed => "failed",
            RunState::Interrupted => "interrupted",
        }
    }
    pub fn parse(s: &str) -> RunState {
        match s {
            "queued" => RunState::Queued,
            "running" => RunState::Running,
            "pausing" => RunState::Pausing,
            "paused" => RunState::Paused,
            "stopping" => RunState::Stopping,
            "completed" => RunState::Completed,
            "stopped" => RunState::Stopped,
            "interrupted" => RunState::Interrupted,
            _ => RunState::Failed,
        }
    }
    /// A run in this state is still going, or can still continue.
    pub fn is_active(self) -> bool {
        matches!(self, RunState::Queued | RunState::Running | RunState::Pausing | RunState::Paused | RunState::Stopping)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export)]
pub enum StageState {
    Pending,
    Running,
    Paused,
    Done,
    Failed,
    Skipped,
}

impl StageState {
    pub fn as_str(self) -> &'static str {
        match self {
            StageState::Pending => "pending",
            StageState::Running => "running",
            StageState::Paused => "paused",
            StageState::Done => "done",
            StageState::Failed => "failed",
            StageState::Skipped => "skipped",
        }
    }
    pub fn parse(s: &str) -> StageState {
        match s {
            "running" => StageState::Running,
            "paused" => StageState::Paused,
            "done" => StageState::Done,
            "failed" => StageState::Failed,
            "skipped" => StageState::Skipped,
            _ => StageState::Pending,
        }
    }
}

/// One stage on the stage cards and the pipeline bar (RUN-04).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export)]
pub struct StageView {
    pub stage: Stage,
    pub tool: Tool,
    pub state: StageState,
    pub in_count: u32,
    pub out_count: u32,
    pub drop_count: u32,
    pub error_count: u32,
    pub chunks_done: u32,
    pub chunks_failed: u32,
    pub chunks_total: u32,
    /// The number of chunks is final, so progress is determinate (RUN-04, §11.4).
    pub total_known: bool,
    #[ts(type = "number | null")]
    pub started_at: Option<i64>,
    #[ts(type = "number | null")]
    pub ended_at: Option<i64>,
}

impl StageView {
    pub fn new(stage: Stage) -> StageView {
        StageView {
            stage,
            tool: stage.tool(),
            state: StageState::Pending,
            in_count: 0,
            out_count: 0,
            drop_count: 0,
            error_count: 0,
            chunks_done: 0,
            chunks_failed: 0,
            chunks_total: 0,
            total_known: false,
            started_at: None,
            ended_at: None,
        }
    }
}

/// Live hosts by status class, for the funnel's Live bar.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, TS)]
#[ts(export)]
pub struct StatusClasses {
    pub s2xx: u32,
    pub s3xx: u32,
    pub s4xx: u32,
    pub s5xx: u32,
    pub err: u32,
}

/// Everything the Pipeline screen and the pipeline bar show about one run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export)]
pub struct RunView {
    pub engagement_id: String,
    #[ts(type = "number")]
    pub run_id: i64,
    pub state: RunState,
    pub profile: ProfileName,
    pub roots: Vec<String>,
    #[ts(type = "number | null")]
    pub started_at: Option<i64>,
    #[ts(type = "number | null")]
    pub ended_at: Option<i64>,
    pub error: Option<String>,
    pub stages: Vec<StageView>,
    /// Hosts whose answers are wildcard DNS: kept, hidden and not probed (§11.2).
    pub wildcard: u32,
    pub classes: StatusClasses,
    /// Position in the queue of runs waiting for a free slot (RUN-08). None when not queued.
    pub queue_position: Option<u32>,
    /// Third-party hosts waiting for Probe or Skip (SCOPE-11).
    pub held: u32,
    /// Chunks that failed after every retry, with Retry and Skip actions (RUN-09).
    pub failed_chunks: Vec<ChunkRef>,
    /// Unfinished chunks per stage: what Resume runs (RUN-06, RUN-07).
    pub pending_chunks: Vec<ChunkCount>,
    /// The program caps and headers this run follows, for the pipeline bar (ENG-10).
    pub caps: Option<crate::program::CapsView>,
}

/// One chunk, as the failed-chunk banner and run details show it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export)]
pub struct ChunkRef {
    pub stage: Stage,
    pub seq: u32,
    /// The stage's chunk count when this was read.
    pub of: u32,
    pub hosts: u32,
    pub attempts: u32,
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export)]
pub struct ChunkCount {
    pub stage: Stage,
    pub chunks: u32,
    pub hosts: u32,
}

impl RunView {
    pub fn stage(&self, s: Stage) -> &StageView {
        &self.stages[s.index()]
    }
    pub fn stage_mut(&mut self, s: Stage) -> &mut StageView {
        &mut self.stages[s.index()]
    }
    pub fn dropped(&self) -> u32 {
        self.stages.iter().map(|s| s.drop_count).sum()
    }
    /// Results that a Stop keeps (RUN-05): subdomains, resolved hosts and live hosts.
    pub fn kept(&self) -> u32 {
        self.stage(Stage::Enumerate).out_count + self.stage(Stage::Resolve).out_count + self.stage(Stage::Probe).out_count
    }
}

/// One row of the Run history table.
#[derive(Debug, Clone, Serialize, TS)]
#[ts(export)]
pub struct RunSummary {
    #[ts(type = "number")]
    pub run_id: i64,
    pub profile: ProfileName,
    pub state: RunState,
    #[ts(type = "number | null")]
    pub started_at: Option<i64>,
    #[ts(type = "number | null")]
    pub ended_at: Option<i64>,
    pub found: u32,
    pub resolved: u32,
    pub live: u32,
    pub dropped: u32,
    /// The probe stage ran (false for Passive only).
    pub probed: bool,
}

/// Where run events go: the Tauri window in the app, a collector in tests.
pub trait Events: Send + Sync + 'static {
    fn state(&self, view: &RunView);
    fn log(&self, engagement_id: &str, run_id: i64, lines: &[LogLine]);
}

pub const EVT_RUN_STATE: &str = "run:state";
pub const EVT_RUN_LOG: &str = "run:log";

#[derive(Debug, Clone, Serialize, TS)]
#[ts(export)]
pub struct RunLogEvent {
    pub engagement_id: String,
    #[ts(type = "number")]
    pub run_id: i64,
    pub lines: Vec<LogLine>,
}
