//! AI backends. Each one takes a [`Request`] and returns a [`Proposal`];
//! none of them changes any file. Applying a proposal is the app's job
//! (see `backup`), after the user has reviewed it.
//!
//! [`Backend`] is deliberately small so that a backend which is not a CLI
//! (a local model through Ollama, with our own tools) fits it too. The two
//! CLI backends share the process handling in [`cli`].

mod claude;
mod cli;
mod codex;
mod prompt;
mod proposal;

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use crate::sandbox;
use crate::steam::GamePaths;

#[cfg(test)]
pub use cli::run as run_cli;
pub use cli::{tail, Invocation};
pub use proposal::{ConfigEdit, Proposal, Recommendation};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Best image quality that still holds a stable frame rate.
    Fidelity,
    /// Highest and most consistent frame rate.
    Performance,
}

impl Mode {
    pub fn label(self) -> &'static str {
        match self {
            Mode::Fidelity => "Fidelity",
            Mode::Performance => "Performance",
        }
    }
}

/// What the agent is asked to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Task {
    /// Research the game and propose settings from scratch.
    Optimize(Mode),
    /// Propose the next round from a recorded play session. `report` is
    /// the text from `monitor::report`.
    Monitor { mode: Mode, report: String },
}

impl Task {
    pub fn mode(&self) -> Mode {
        match self {
            Task::Optimize(mode) | Task::Monitor { mode, .. } => *mode,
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
    /// The sandbox every CLI backend must run inside.
    pub sandbox: sandbox::Env,
    /// Frame rate to aim for; `None` aims for the display's refresh rate.
    pub fps_target: Option<u32>,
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
    ) -> Result<Proposal, AgentError>;
}

/// The backends whose CLI is installed, in display order.
pub fn available_backends() -> Vec<Arc<dyn Backend>> {
    let mut backends: Vec<Arc<dyn Backend>> = Vec::new();
    if let Some(backend) = claude::ClaudeCode::detect() {
        backends.push(Arc::new(backend));
    }
    if let Some(backend) = codex::Codex::detect() {
        backends.push(Arc::new(backend));
    }
    backends
}
