//! Claude Code CLI backend: `claude -p` with streamed JSON events.
//!
//! Flags checked against `claude --help` for 2.1.x. The CLI uses the user's
//! existing login; this app never sees credentials.

use std::ffi::OsString;
use std::path::PathBuf;

use serde_json::Value;

use super::cli::{self, Invocation};
use super::{prompt, AgentError, Answer, Backend, CancelToken, LogKind, LogLine, Request};
use crate::{paths, sandbox};

/// The only tools the agent gets: read files, search files, search and read
/// the web. Nothing that writes or runs commands.
const TOOLS: &str = "Read,Glob,Grep,WebSearch,WebFetch";
/// For achievement research: the web, and no files at all.
const WEB_TOOLS: &str = "WebSearch,WebFetch";

pub struct ClaudeCode {
    program: PathBuf,
}

impl ClaudeCode {
    pub fn detect() -> Option<Self> {
        paths::which("claude").map(|program| Self { program })
    }

    fn invocation(&self, request: &Request) -> Invocation {
        let web_only = request.task.web_only();
        let tools = if web_only { WEB_TOOLS } else { TOOLS };
        let mut args: Vec<OsString> = [
            "--print",
            "--output-format",
            "stream-json",
            // stream-json requires --verbose in print mode.
            "--verbose",
            // No Bash or other code-running tools, file tools confined to the
            // working directories, user/project settings ignored.
            "--restricted",
            "--strict-mcp-config",
            "--disable-slash-commands",
            "--no-session-persistence",
            // Nobody is there to answer a prompt; deny instead of hanging.
            "--permission-prompts",
            "none",
            "--tools",
            tools,
            "--allowedTools",
            tools,
            "--json-schema",
        ]
        .into_iter()
        .map(OsString::from)
        .collect();
        args.push(request.task.schema_compact().into());

        if let Some(model) = &request.model {
            args.extend(["--model".into(), model.into()]);
        }

        // --add-dir takes a list, so it goes last.
        let dirs: Vec<_> = request.paths.all().into_iter().filter(|p| p.is_dir()).collect();
        if !dirs.is_empty() && !web_only && !request.task.save_check() {
            args.push("--add-dir".into());
            args.extend(dirs.into_iter().map(OsString::from));
        }

        Invocation {
            program: self.program.clone(),
            args,
            cwd: request.workdir.clone(),
            stdin: prompt::build_for(request, prompt::Flavor::Claude),
        }
    }
}

impl Backend for ClaudeCode {
    fn label(&self) -> &'static str {
        "Claude Code"
    }

    /// Aliases `claude --model` accepts for the latest model of each kind.
    fn models(&self) -> &'static [&'static str] {
        &["fable", "opus", "sonnet", "haiku"]
    }

    fn run(
        &self,
        request: &Request,
        log: &mut dyn FnMut(LogLine),
        cancel: &CancelToken,
    ) -> Result<Answer, AgentError> {
        // Claude Code keeps its login in ~/.claude and ~/.claude.json.
        let home = &request.sandbox.home;
        let state = match std::env::var_os("CLAUDE_CONFIG_DIR") {
            Some(dir) => vec![PathBuf::from(dir)],
            None => vec![home.join(".claude"), home.join(".claude.json")],
        };
        let invocation = request.sandboxed(
            &self.invocation(request),
            &sandbox::program_paths(&self.program),
            &state,
        );
        log(LogLine::new(LogKind::Info, "Starting Claude Code in the sandbox…"));

        let mut stream = Stream::default();
        let mut said = Vec::new();
        let outcome = cli::run(&invocation, cancel, &mut |line| {
            for line in stream.line(line) {
                said.push(line.text.clone());
                log(line);
            }
        });
        let stderr = match outcome {
            Ok(stderr) => stderr,
            // The exit status says nothing; what Claude Code said does.
            Err(AgentError::Failed { stderr, .. }) => {
                let reason = stream.error.take().or_else(|| said.pop()).unwrap_or_default();
                return Err(match explain(&format!("{reason}\n{stderr}")) {
                    Some(plain) => AgentError::Refused(plain.to_owned()),
                    None if !reason.is_empty() => AgentError::Refused(format!("Claude Code stopped: {reason}")),
                    None => AgentError::Failed { program: "Claude Code".to_owned(), status: "it stopped early".to_owned(), stderr },
                });
            }
            Err(other) => return Err(other),
        };
        request.task.parse(stream.finish(&stderr)?)
    }
}

/// A plain sentence for the failures a user can fix themselves.
fn explain(output: &str) -> Option<&'static str> {
    let text = output.to_lowercase();
    let has = |needles: &[&str]| needles.iter().any(|needle| text.contains(needle));
    if has(&["failed to authenticate", "not logged in", "auth login", "/login", "invalid api key", "oauth token"]) {
        Some("Claude Code is not logged in. Run `claude auth login` in a terminal, then try again.")
    } else if has(&["usage limit", "rate limit", "limit reached"]) {
        Some("Your Claude usage limit is reached. Try again later, or pick another AI in AI settings.")
    } else {
        None
    }
}

/// Parser for the `stream-json` event lines.
#[derive(Default)]
struct Stream {
    /// `structured_output` from the final result event.
    structured: Option<Value>,
    /// Input of the last StructuredOutput tool call, as a fallback.
    tool_output: Option<Value>,
    error: Option<String>,
}

impl Stream {
    fn line(&mut self, line: &str) -> Vec<LogLine> {
        let Ok(event) = serde_json::from_str::<Value>(line) else {
            // Not JSON: show it rather than hide a possible error message.
            return vec![LogLine::new(LogKind::Info, cli::one_line(line, 300))];
        };
        match event.get("type").and_then(Value::as_str) {
            Some("system") if event.get("subtype").and_then(Value::as_str) == Some("init") => {
                let model = event.get("model").and_then(Value::as_str).unwrap_or("unknown model");
                vec![LogLine::new(LogKind::Info, format!("Connected ({model})"))]
            }
            Some("assistant") => self.assistant(&event),
            Some("result") => {
                self.result(&event);
                Vec::new()
            }
            _ => Vec::new(),
        }
    }

    fn assistant(&mut self, event: &Value) -> Vec<LogLine> {
        let blocks = event
            .pointer("/message/content")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or_default();
        let mut lines = Vec::new();
        for block in blocks {
            match block.get("type").and_then(Value::as_str) {
                Some("text") => {
                    let text = block.get("text").and_then(Value::as_str).unwrap_or("").trim();
                    if !text.is_empty() {
                        lines.push(LogLine::new(LogKind::Text, text));
                    }
                }
                Some("tool_use") => {
                    let name = block.get("name").and_then(Value::as_str).unwrap_or("");
                    let input = block.get("input").cloned().unwrap_or(Value::Null);
                    if name == "StructuredOutput" {
                        // The CLI may call this again after a validation
                        // retry; say so once.
                        if self.tool_output.is_none() {
                            lines.push(LogLine::new(LogKind::Info, "Writing the proposal…"));
                        }
                        self.tool_output = Some(input);
                    } else {
                        lines.push(LogLine::new(LogKind::Tool, describe_tool(name, &input)));
                    }
                }
                _ => {}
            }
        }
        lines
    }

    fn result(&mut self, event: &Value) {
        let is_error = event.get("is_error").and_then(Value::as_bool).unwrap_or(false);
        let subtype = event.get("subtype").and_then(Value::as_str).unwrap_or("");
        if is_error || (subtype != "success" && !subtype.is_empty()) {
            let detail = event
                .get("result")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .unwrap_or(subtype);
            self.error = Some(detail.to_owned());
        }
        if let Some(output) = event.get("structured_output").filter(|v| v.is_object()) {
            self.structured = Some(output.clone());
        }
    }

    /// The agent's JSON answer, not yet checked.
    fn finish(self, stderr: &str) -> Result<Value, AgentError> {
        if let Some(value) = self.structured.or(self.tool_output) {
            return Ok(value);
        }
        Err(AgentError::NoProposal(self.error.unwrap_or_else(|| stderr.to_owned())))
    }
}

fn describe_tool(name: &str, input: &Value) -> String {
    let field = |key: &str| input.get(key).and_then(Value::as_str).unwrap_or("");
    let text = match name {
        "WebSearch" => format!("Searching the web: {}", field("query")),
        "WebFetch" => format!("Reading {}", field("url")),
        "Read" => format!("Reading file {}", field("file_path")),
        "Glob" => match field("path") {
            "" => format!("Listing files: {}", field("pattern")),
            path => format!("Listing files: {} in {path}", field("pattern")),
        },
        "Grep" => format!("Searching files for: {}", field("pattern")),
        other => format!("Using {other}"),
    };
    cli::one_line(&text, 300)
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
            r#"{"type":"system","subtype":"init","model":"claude-opus-5-5","tools":["Read"]}"#,
            r#"{"type":"assistant","message":{"content":[{"type":"text","text":" Looking at ProtonDB. "},{"type":"tool_use","name":"WebSearch","input":{"query":"Celeste ProtonDB"}}]}}"#,
            r#"{"type":"rate_limit_event","rate_limit_info":{}}"#,
            r#"{"type":"user","message":{"content":[{"type":"tool_result","content":"..."}]}}"#,
            r#"{"type":"assistant","message":{"content":[{"type":"tool_use","name":"Read","input":{"file_path":"/g/settings.ini"}},{"type":"tool_use","name":"Glob","input":{"pattern":"**/*.ini","path":"/g"}},{"type":"tool_use","name":"WebFetch","input":{"url":"https://example.com","prompt":"x"}}]}}"#,
            "plain text warning",
        ]);
        let texts: Vec<(LogKind, &str)> = log.iter().map(|l| (l.kind, l.text.as_str())).collect();
        assert_eq!(
            texts,
            [
                (LogKind::Info, "Connected (claude-opus-5-5)"),
                (LogKind::Text, "Looking at ProtonDB."),
                (LogKind::Tool, "Searching the web: Celeste ProtonDB"),
                (LogKind::Tool, "Reading file /g/settings.ini"),
                (LogKind::Tool, "Listing files: **/*.ini in /g"),
                (LogKind::Tool, "Reading https://example.com"),
                (LogKind::Info, "plain text warning"),
            ]
        );
    }

    #[test]
    fn takes_the_proposal_from_the_result_event() {
        let (stream, log) = feed(&[
            r#"{"type":"assistant","message":{"content":[{"type":"tool_use","name":"StructuredOutput","input":{"finding":"draft","levels":[{},{},{},{},{}]}}]}}"#,
            r#"{"type":"result","subtype":"success","is_error":false,"result":"","structured_output":{"finding":"final","current_fps":null,"levels":[{},{},{},{},{}]}}"#,
        ]);
        assert_eq!(log, [LogLine::new(LogKind::Info, "Writing the proposal…")]);
        assert_eq!(stream.finish("").expect("proposal")["finding"], "final");
    }

    #[test]
    fn falls_back_to_the_structured_output_tool_call() {
        let (stream, _) = feed(&[
            r#"{"type":"assistant","message":{"content":[{"type":"tool_use","name":"StructuredOutput","input":{"finding":"from tool","levels":[{},{},{},{},{}]}}]}}"#,
            r#"{"type":"result","subtype":"success","is_error":false}"#,
        ]);
        assert_eq!(stream.finish("").expect("proposal")["finding"], "from tool");
    }

    #[test]
    fn reports_errors_when_there_is_no_proposal() {
        let (stream, _) = feed(&[
            r#"{"type":"result","subtype":"error_during_execution","is_error":true,"result":"Usage limit reached"}"#,
        ]);
        match stream.finish("ignored stderr") {
            Err(AgentError::NoProposal(detail)) => assert_eq!(detail, "Usage limit reached"),
            other => panic!("unexpected: {other:?}"),
        }
        let (stream, _) = feed(&[]);
        match stream.finish("not logged in") {
            Err(AgentError::NoProposal(detail)) => assert_eq!(detail, "not logged in"),
            other => panic!("unexpected: {other:?}"),
        }
    }

    #[test]
    fn invocation_is_read_only_and_scoped_to_existing_game_folders() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let install = tmp.path().join("install");
        std::fs::create_dir_all(&install).expect("mkdir");
        let request = Request {
            appid: 1,
            game_name: "Game".into(),
            task: Task::Optimize,
            scan_json: "{}".into(),
            paths: GamePaths {
                install_dir: install.clone(),
                compatdata: Some(tmp.path().join("missing-prefix")),
                ..Default::default()
            },
            workdir: tmp.path().join("work"),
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
        let inv = ClaudeCode { program: "/usr/bin/claude".into() }.invocation(&request);
        let args: Vec<String> = inv.args.iter().map(|a| a.to_string_lossy().into_owned()).collect();

        let value_of = |flag: &str| {
            let i = args.iter().position(|a| a == flag).expect(flag);
            args[i + 1].clone()
        };
        assert_eq!(value_of("--tools"), TOOLS);
        assert_eq!(value_of("--allowedTools"), TOOLS);
        assert_eq!(value_of("--permission-prompts"), "none");
        assert!(args.contains(&"--restricted".to_owned()));
        for forbidden in ["Bash", "Edit", "Write", "bypassPermissions", "--dangerously-skip-permissions"] {
            assert!(!args.iter().any(|a| a.contains(forbidden)), "{forbidden} must not appear");
        }
        // Only the folder that exists is added, and it comes last.
        assert_eq!(args[args.len() - 2..], ["--add-dir".to_owned(), install.display().to_string()]);
        assert_eq!(inv.cwd, request.workdir);
        assert!(inv.stdin.contains("3. BALANCED:"));
    }
}

#[cfg(test)]
mod explain_tests {
    use super::explain;

    #[test]
    fn a_lapsed_login_is_named_with_the_command_that_fixes_it() {
        let said = "Failed to authenticate: this login reached its time limit. Run `claude auth login`";
        assert!(explain(said).is_some_and(|plain| plain.contains("claude auth login")));
        assert!(explain("Usage limit reached").is_some_and(|plain| plain.contains("usage limit")));
        assert_eq!(explain("something else broke"), None);
    }
}
