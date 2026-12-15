//! AI backends. Each one takes a [`Request`] and returns a [`Proposal`];
//! none of them changes any file. Applying a proposal is the app's job
//! (see `backup`), after the user has reviewed it.
//!
//! [`Backend`] is deliberately small so that a backend which is not a CLI
//! (a local model through Ollama, with our own tools) fits it too. The two
//! CLI backends share the process handling in [`cli`].

mod achieve;
mod claude;
mod cli;
mod codex;
pub mod ollama;
mod prompt;
mod proposal;
pub mod web;

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use crate::sandbox;
use crate::steam::GamePaths;

pub use achieve::{is_web_link, Brief, Check, Guide, Route, Stop};
#[cfg(test)]
pub use cli::run as run_cli;
pub use cli::{tail, Invocation};
#[cfg(test)]
pub use proposal::{Choice, Recommendation};
pub use proposal::{ConfigEdit, Fps, GameSetting, Plan, Proposal, Source, DEFAULT_LEVEL, LEVELS};

/// What the agent is asked to do.
#[derive(Debug, Clone, PartialEq)]
pub enum Task {
    /// Research the game and propose settings from scratch.
    Optimize,
    /// Propose the next round from a recorded play session. `report` is
    /// the text from `monitor::report`.
    Monitor { report: String },
    /// The game does not start: find out why and propose the fix.
    /// `evidence` is the text from `diagnose::evidence`.
    Fix { evidence: String },
    /// Research how one achievement is earned.
    Guide { target: Brief },
    /// Plan the order to earn these locked achievements in.
    Path { achievements: Vec<Brief> },
    /// Read the player's save and say what one achievement still needs.
    /// `saves` are decoded copies in the scratch folder (see `savefile`).
    Check { target: Brief, guide: Option<Guide>, saves: Vec<crate::savefile::Copy> },
}

/// What a finished task returned.
#[derive(Debug, Clone, PartialEq)]
pub enum Answer {
    Plan(Plan),
    Guide(Guide),
    Route(Route),
    Check(Check),
}

impl Answer {
    pub fn into_plan(self) -> Result<Plan, AgentError> {
        match self {
            Answer::Plan(plan) => Ok(plan),
            _ => Err(AgentError::BadProposal("the answer is not a settings plan".into())),
        }
    }
}

impl Task {
    /// Achievement tasks are web research only: no file tools, and the
    /// game's folders are not handed to the agent.
    pub fn web_only(&self) -> bool {
        matches!(self, Task::Guide { .. } | Task::Path { .. })
    }

    /// The save check reads only the decoded copies in the scratch folder,
    /// so the game's folders are not handed to the agent for it either.
    pub fn save_check(&self) -> bool {
        matches!(self, Task::Check { .. })
    }

    /// JSON Schema of the answer this task expects.
    fn schema(&self) -> String {
        match self {
            Task::Optimize | Task::Monitor { .. } | Task::Fix { .. } => proposal::schema(),
            Task::Guide { .. } => achieve::guide_schema(),
            Task::Path { .. } => achieve::route_schema(),
            Task::Check { .. } => achieve::check_schema(),
        }
    }

    /// The schema on one line, for passing as a command-line argument.
    fn schema_compact(&self) -> String {
        let schema = self.schema();
        serde_json::from_str::<serde_json::Value>(&schema).map(|v| v.to_string()).unwrap_or(schema)
    }

    /// Check the agent's JSON and turn it into this task's answer.
    fn parse(&self, value: serde_json::Value) -> Result<Answer, AgentError> {
        match self {
            Task::Optimize | Task::Monitor { .. } | Task::Fix { .. } => proposal::from_value(value).map(Answer::Plan),
            Task::Guide { .. } => achieve::guide_from(value).map(Answer::Guide),
            Task::Path { achievements } => achieve::route_from(value, achievements).map(Answer::Route),
            Task::Check { .. } => achieve::check_from(value).map(Answer::Check),
        }
    }
}

#[derive(Debug, Clone)]
pub struct Request {
    pub appid: u32,
    pub game_name: String,
    pub task: Task,
    /// The system scan, as JSON.
    pub scan_json: String,
    pub paths: GamePaths,
    /// An empty scratch folder the backend runs in and may write to.
    pub workdir: PathBuf,
    /// Anti-cheat systems found in the game's files, if any.
    pub anti_cheat: Vec<String>,
    /// The game is run by Heroic, not Steam: there are no Steam launch
    /// options or Steam Proton setting to propose.
    pub heroic: bool,
    /// The sandbox every CLI backend must run inside.
    pub sandbox: sandbox::Env,
    /// Frame rate to aim for; `None` aims for the display's refresh rate.
    pub fps_target: Option<u32>,
    /// The Proton build the user prefers, by its name in the system scan.
    pub proton: Option<String>,
    /// Model to ask the backend for; `None` is the tool's default. Checked
    /// with `settings::valid_model` before it gets here.
    pub model: Option<String>,
}

impl Request {
    /// Wrap a CLI command in the sandbox: the game's folders read-only, the
    /// CLI's install read-only, its login state and the scratch folder
    /// writable, and nothing else of the home folder visible.
    fn sandboxed(
        &self,
        invocation: &Invocation,
        cli_read_only: &[PathBuf],
        cli_writable: &[PathBuf],
    ) -> Invocation {
        let policy = sandbox::Policy::new(
            &self.sandbox,
            &self.paths,
            sandbox::GameAccess::ReadOnly,
            cli_read_only,
            cli_writable,
            &self.workdir,
        );
        sandbox::wrap(invocation, &policy)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogKind {
    /// Progress from the app or backend ("Starting Claude Code…").
    Info,
    /// The agent's own words.
    Text,
    /// A tool the agent used (search, read a file, fetch a page).
    Tool,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogLine {
    pub kind: LogKind,
    pub text: String,
}

impl LogLine {
    pub fn new(kind: LogKind, text: impl Into<String>) -> Self {
        Self {
            kind,
            text: text.into(),
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum AgentError {
    #[error("could not start {program}: {source}")]
    Spawn {
        program: String,
        #[source]
        source: std::io::Error,
    },
    #[error("could not prepare the run: {0}")]
    Setup(String),
    #[error("cancelled")]
    Cancelled,
    #[error("{program} failed ({status}){}", stderr_suffix(.stderr))]
    Failed {
        program: String,
        status: String,
        stderr: String,
    },
    /// The AI tool itself said why it stopped (not logged in, usage limit).
    #[error("{0}")]
    Refused(String),
    #[error("the agent finished without returning a proposal{}", stderr_suffix(.0))]
    NoProposal(String),
    #[error("the agent's proposal was not in the expected format: {0}")]
    BadProposal(String),
}

fn stderr_suffix(stderr: &str) -> String {
    let stderr = stderr.trim();
    if stderr.is_empty() {
        String::new()
    } else {
        format!(":\n{stderr}")
    }
}

/// Lets the UI stop a running backend. Cloning shares the same token.
#[derive(Debug, Clone, Default)]
pub struct CancelToken {
    inner: Arc<CancelInner>,
}

#[derive(Debug, Default)]
struct CancelInner {
    cancelled: AtomicBool,
    /// Process group of the running CLI, if any.
    process_group: Mutex<Option<u32>>,
}

impl CancelToken {
    pub fn is_cancelled(&self) -> bool {
        self.inner.cancelled.load(Ordering::SeqCst)
    }

    pub fn cancel(&self) {
        self.inner.cancelled.store(true, Ordering::SeqCst);
        let group = *self
            .inner
            .process_group
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(group) = group {
            cli::kill_group(group);
        }
    }

    fn set_process_group(&self, group: Option<u32>) {
        *self
            .inner
            .process_group
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = group;
    }
}

pub trait Backend: Send + Sync {
    /// Name shown in the backend dropdown.
    fn label(&self) -> &'static str;

    /// Model names worth offering in a list. Any other name the tool
    /// accepts can still be typed in.
    fn models(&self) -> &'static [&'static str];

    /// Run the task to completion, reporting progress through `log`.
    /// Blocks, so call it from a worker thread.
    fn run(
        &self,
        request: &Request,
        log: &mut dyn FnMut(LogLine),
        cancel: &CancelToken,
    ) -> Result<Answer, AgentError>;
}

/// A backend the app knows how to use, whether or not it is installed.
pub struct Known {
    /// The same text as the backend's `label()`.
    pub label: &'static str,
    /// What it is, for the Settings screen.
    pub what: &'static str,
    /// How to get it when it is missing.
    pub missing: &'static str,
    /// What the user should know when choosing it.
    pub note: &'static str,
}

/// Every backend, in display order.
pub const KNOWN: [Known; 3] = [
    Known {
        label: "Claude Code",
        what: "Claude subscription",
        missing: "Install `claude` and log in once.",
        note: "Web search · sandboxed",
    },
    Known {
        label: "Codex",
        what: "ChatGPT subscription",
        missing: "Install `codex` and log in once.",
        note: "Web search · sandboxed",
    },
    Known {
        label: ollama::LABEL,
        what: "Local model on this PC",
        missing: "Start Ollama and pull a model.",
        note: "Runs on this PC · weaker advice",
    },
];

/// The backends that can be used right now, in display order.
pub fn available_backends() -> Vec<Arc<dyn Backend>> {
    let mut backends: Vec<Arc<dyn Backend>> = Vec::new();
    if let Some(backend) = claude::ClaudeCode::detect() {
        backends.push(Arc::new(backend));
    }
    if let Some(backend) = codex::Codex::detect() {
        backends.push(Arc::new(backend));
    }
    if let Some(backend) = ollama::Ollama::detect() {
        backends.push(Arc::new(backend));
    }
    backends
}
