//! Codex CLI backend: `codex exec` with JSONL events.
//!
//! Flags and event shapes are taken from the openai/codex source
//! (`codex-rs/exec/src/cli.rs` and `exec_events.rs`) because Codex was not
//! installed when this was written. The parser is covered by tests, but the
//! backend as a whole has not been run against a real Codex yet.

use std::ffi::OsString;
use std::fs;
use std::path::PathBuf;

use serde_json::Value;

use super::cli::{self, Invocation};
use super::{proposal, prompt, AgentError, Answer, Backend, CancelToken, LogKind, LogLine, Request};
use crate::{paths, sandbox};

const SCHEMA_FILE: &str = "proposal-schema.json";
const ANSWER_FILE: &str = "codex-answer.json";

pub struct Codex {
    program: PathBuf,
}

impl Codex {
    pub fn detect() -> Option<Self> {
        paths::which("codex").map(|program| Self { program })
    }

    fn invocation(&self, request: &Request) -> Invocation {
        let workdir = &request.workdir;
        let mut args: Vec<OsString> = vec![
            "exec".into(),
            // "-" reads the whole prompt from stdin.
            "-".into(),
            "--json".into(),
            // Model-run shell commands can read but not write. This is also
            // exec's default; stated explicitly so a user config can't widen it.
            "--sandbox".into(),
            "read-only".into(),
            // The scratch folder is not a git repository.
            "--skip-git-repo-check".into(),
            "--ephemeral".into(),
            "--color".into(),
            "never".into(),
            "--cd".into(),
            workdir.into(),
            // `--search` is only accepted by the interactive TUI; for exec,
            // live web search is switched on through the config key.
            "-c".into(),
            "web_search=\"live\"".into(),
            "--output-schema".into(),
            workdir.join(SCHEMA_FILE).into(),
            "--output-last-message".into(),
            workdir.join(ANSWER_FILE).into(),
        ];
        if let Some(model) = &request.model {
            args.extend(["--model".into(), model.into()]);
        }
        Invocation {
            program: self.program.clone(),
            args,
            cwd: workdir.clone(),
            stdin: prompt::build_for(request, prompt::Flavor::Codex),
        }
    }
}

impl Backend for Codex {
    fn label(&self) -> &'static str {
        "Codex"
    }

    /// Codex model names change often; the user types the one they want.
    fn models(&self) -> &'static [&'static str] {
        &[]
    }

    fn run(
        &self,
        request: &Request,
        log: &mut dyn FnMut(LogLine),
        cancel: &CancelToken,
    ) -> Result<Answer, AgentError> {
        let schema = request.workdir.join(SCHEMA_FILE);
        let answer = request.workdir.join(ANSWER_FILE);
        fs::write(&schema, request.task.schema())
            .map_err(|e| AgentError::Setup(format!("{}: {e}", schema.display())))?;
        // A stale answer from an earlier run must never be mistaken for this one.
        match fs::remove_file(&answer) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(AgentError::Setup(format!("{}: {e}", answer.display()))),
        }

        // Codex keeps its login in ~/.codex. An npm-installed Codex also
        // needs to see `node`, which may live under the home folder (nvm).
        let state = std::env::var_os("CODEX_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| request.sandbox.home.join(".codex"));
        let mut install = sandbox::program_paths(&self.program);
        if let Some(node) = paths::which("node") {
            install.extend(sandbox::program_paths(&node));
        }
        let invocation = request.sandboxed(&self.invocation(request), &install, &[state]);
        log(LogLine::new(LogKind::Info, "Starting Codex in the sandbox…"));

        let mut stream = Stream::default();
        let stderr = cli::run(&invocation, cancel, &mut |line| {
            stream.line(line).into_iter().for_each(&mut *log);
        })?;
        request.task.parse(stream.finish(fs::read_to_string(&answer).ok(), &stderr)?)
    }
}

/// Parser for `codex exec --json` event lines.
#[derive(Default)]
struct Stream {
    /// Text of the most recent agent message; the last one is the answer.
    last_message: Option<String>,
    error: Option<String>,
}

impl Stream {
    fn line(&mut self, line: &str) -> Vec<LogLine> {
        let Ok(event) = serde_json::from_str::<Value>(line) else {
            return vec![LogLine::new(LogKind::Info, cli::one_line(line, 300))];
        };
        let kind = event.get("type").and_then(Value::as_str).unwrap_or("");
        match kind {
            "thread.started" => vec![LogLine::new(LogKind::Info, "Connected")],
            "item.started" | "item.completed" => event
                .get("item")
                .and_then(|item| self.item(item, kind == "item.completed"))
                .into_iter()
                .collect(),
            "turn.failed" | "error" => {
                let message = event
                    .pointer("/error/message")
                    .or_else(|| event.get("message"))
                    .and_then(Value::as_str)
                    .unwrap_or("unknown error")
                    .to_owned();
                self.error = Some(message.clone());
                vec![LogLine::new(LogKind::Error, message)]
            }
            _ => Vec::new(),
        }
    }

    fn item(&mut self, item: &Value, completed: bool) -> Option<LogLine> {
        let field = |key: &str| item.get(key).and_then(Value::as_str).unwrap_or("");
        match (field("type"), completed) {
            ("agent_message", true) => {
                let text = field("text").trim();
                self.last_message = Some(text.to_owned());
                // The final answer is the JSON proposal; don't dump it in the log.
                if text.starts_with('{') {
                    Some(LogLine::new(LogKind::Info, "Writing the proposal…"))
                } else if text.is_empty() {
                    None
                } else {
                    Some(LogLine::new(LogKind::Text, text))
                }
            }
            ("reasoning", true) => {
                let text = cli::one_line(field("text"), 300);
                (!text.is_empty()).then(|| LogLine::new(LogKind::Text, text))
            }
            // Shown when it starts, so a slow command is visible while it runs.
            ("command_execution", false) => Some(LogLine::new(
                LogKind::Tool,
                cli::one_line(&format!("Running: {}", field("command")), 300),
            )),
            ("web_search", true) => {
                let action = |key: &str| {
                    item.pointer(&format!("/action/{key}"))
                        .and_then(Value::as_str)
                        .unwrap_or("")
                };
                let text = match action("type") {
                    "open_page" | "find_in_page" if !action("url").is_empty() => {
                        format!("Reading {}", action("url"))
                    }
                    _ if !field("query").is_empty() => {
                        format!("Searching the web: {}", field("query"))
                    }
                    _ => return None,
                };
                Some(LogLine::new(LogKind::Tool, cli::one_line(&text, 300)))
            }
            ("error", _) => Some(LogLine::new(LogKind::Error, field("message"))),
            _ => None,
        }
    }

    /// The agent's JSON answer, not yet checked.
    fn finish(self, answer_file: Option<String>, stderr: &str) -> Result<Value, AgentError> {
        let answer = answer_file
            .filter(|text| !text.trim().is_empty())
            .or(self.last_message);
        match answer {
            Some(text) => proposal::value_from_text(&text),
            None => Err(AgentError::NoProposal(
                self.error.unwrap_or_else(|| stderr.to_owned()),
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::Task;
    use crate::steam::GamePaths;

    fn feed(lines: &[&str]) -> (Stream, Vec<LogLine>) {
        let mut stream = Stream::default();
        let log = lines.iter().flat_map(|l| stream.line(l)).collect();
        (stream, log)
    }

    #[test]
    fn turns_events_into_log_lines() {
        let (_, log) = feed(&[
            r#"{"type":"thread.started","thread_id":"0199a213"}"#,
            r#"{"type":"turn.started"}"#,
            r#"{"type":"item.completed","item":{"id":"item_0","type":"reasoning","text":"**Checking**\nProtonDB first"}}"#,
            r#"{"type":"item.started","item":{"id":"item_1","type":"command_execution","command":"bash -lc ls","status":"in_progress"}}"#,
            r#"{"type":"item.completed","item":{"id":"item_1","type":"command_execution","command":"bash -lc ls","aggregated_output":"a\n","exit_code":0,"status":"completed"}}"#,
            r#"{"type":"item.completed","item":{"id":"item_2","type":"web_search","call_id":"ws_1","query":"celeste protondb","action":{"type":"search","query":"celeste protondb"}}}"#,
            r#"{"type":"item.completed","item":{"id":"item_3","type":"web_search","call_id":"ws_2","query":"","action":{"type":"open_page","url":"https://www.protondb.com/app/504230"}}}"#,
            r#"{"type":"item.completed","item":{"id":"item_4","type":"agent_message","text":"Found the settings file."}}"#,
            r#"{"type":"turn.completed","usage":{"input_tokens":1,"output_tokens":2}}"#,
        ]);
        let texts: Vec<(LogKind, &str)> = log.iter().map(|l| (l.kind, l.text.as_str())).collect();
        assert_eq!(
            texts,
            [
                (LogKind::Info, "Connected"),
                (LogKind::Text, "**Checking** ProtonDB first"),
                (LogKind::Tool, "Running: bash -lc ls"),
                (LogKind::Tool, "Searching the web: celeste protondb"),
                (LogKind::Tool, "Reading https://www.protondb.com/app/504230"),
                (LogKind::Text, "Found the settings file."),
            ]
        );
    }

    #[test]
    fn answer_file_wins_over_the_last_message() {
        let (stream, log) = feed(&[
            r#"{"type":"item.completed","item":{"id":"i","type":"agent_message","text":"{\"finding\":\"from stream\",\"levels\":[{},{},{},{},{}]}"}}"#,
        ]);
        assert_eq!(log, [LogLine::new(LogKind::Info, "Writing the proposal…")]);
        let p = stream
            .finish(Some(r#"{"finding":"from file","levels":[{},{},{},{},{}]}"#.into()), "")
            .expect("proposal");
        assert_eq!(p["finding"], "from file");
    }

    #[test]
    fn falls_back_to_the_last_message_then_to_the_error() {
        let (stream, _) = feed(&[
            r#"{"type":"item.completed","item":{"id":"i","type":"agent_message","text":"{\"finding\":\"from stream\",\"levels\":[{},{},{},{},{}]}"}}"#,
        ]);
        assert_eq!(stream.finish(Some("  ".into()), "").expect("proposal")["finding"], "from stream");

        let (stream, log) = feed(&[r#"{"type":"turn.failed","error":{"message":"usage limit reached"}}"#]);
        assert_eq!(log, [LogLine::new(LogKind::Error, "usage limit reached")]);
        match stream.finish(None, "stderr text") {
            Err(AgentError::NoProposal(detail)) => assert_eq!(detail, "usage limit reached"),
            other => panic!("unexpected: {other:?}"),
        }

        let (stream, _) = feed(&[r#"{"type":"error","message":"stream disconnected"}"#]);
        assert!(matches!(stream.finish(None, ""), Err(AgentError::NoProposal(d)) if d == "stream disconnected"));
    }

    #[test]
    fn invocation_is_read_only_with_web_search() {
        let request = Request {
            appid: 1,
            game_name: "Game".into(),
            task: Task::Optimize,
            scan_json: "{}".into(),
            paths: GamePaths::default(),
            workdir: "/tmp/work".into(),
            anti_cheat: Vec::new(),
            heroic: false,
            sandbox: crate::sandbox::Env {
                bwrap: "/usr/bin/bwrap".into(),
                home: "/home/u".into(),
                runtime_dir: None,
            },
            fps_target: None,
            proton: None,
            model: None,
        };
        let inv = Codex { program: "/usr/bin/codex".into() }.invocation(&request);
        let args: Vec<String> = inv.args.iter().map(|a| a.to_string_lossy().into_owned()).collect();
        assert_eq!(args[..2], ["exec", "-"]);
        let value_of = |flag: &str| {
            let i = args.iter().position(|a| a == flag).expect(flag);
            args[i + 1].clone()
        };
        assert_eq!(value_of("--sandbox"), "read-only");
        assert_eq!(value_of("-c"), "web_search=\"live\"");
        assert_eq!(value_of("--output-schema"), "/tmp/work/proposal-schema.json");
        assert_eq!(value_of("--output-last-message"), "/tmp/work/codex-answer.json");
        for forbidden in ["danger-full-access", "workspace-write", "--yolo", "--add-dir", "bypass"] {
            assert!(!args.iter().any(|a| a.contains(forbidden)), "{forbidden} must not appear");
        }
        assert!(inv.stdin.contains("PERFORMANCE:"));
    }
}
