//! Local model backend: Ollama on this PC, over its HTTP API.
//!
//! Unlike the CLI backends the model gets no tools at all. The app reads
//! the game's settings files itself, from the game's own folders only, and
//! puts them in the prompt; the model answers once, as JSON. The model is
//! only ever reached on this PC: the address is always loopback. Unless
//! the user switched it off, the app also searches the web for the run and
//! adds what it read (see `web`); only the game's name leaves the PC then.

use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use super::{proposal, prompt, web, AgentError, Answer, Backend, CancelToken, LogKind, LogLine, Request, Task};
use crate::backup;
use crate::steam::GamePaths;

pub const LABEL: &str = "Ollama";
const DEFAULT_PORT: u16 = 11434;
/// The default context of many models is too small for the system scan
/// plus a few settings files; a prompt that does not fit is cut silently.
const CONTEXT_TOKENS: u32 = 16384;
const MAX_ANSWER_TOKENS: u32 = 8192;
/// A model larger than this is not picked by default: with the context it
/// would not fit a 16 GB graphics card that is also showing a desktop.
const DEFAULT_MODEL_MAX_BYTES: u64 = 10_000_000_000;

pub struct Ollama {
    base: String,
    /// Installed models, the default first.
    models: &'static [&'static str],
}

/// The port from `OLLAMA_HOST` ("host:port", ":port" or a URL), if it
/// names one. The host part is ignored: only this PC is ever contacted.
fn port_from(host: Option<&str>) -> u16 {
    host.map(|host| host.trim().trim_end_matches('/'))
        .and_then(|host| host.rsplit_once(':'))
        .and_then(|(_, port)| port.parse().ok())
        .unwrap_or(DEFAULT_PORT)
}

/// Order the installed models: the largest that still fits a common
/// graphics card first, as the default, then the rest by name.
fn order_models(mut found: Vec<(String, u64)>) -> Vec<String> {
    found.sort_by(|a, b| a.0.cmp(&b.0));
    let default = found
        .iter()
        .filter(|(_, size)| *size <= DEFAULT_MODEL_MAX_BYTES)
        .max_by_key(|(_, size)| *size)
        .or_else(|| found.iter().min_by_key(|(_, size)| *size))
        .map(|(name, _)| name.clone());
    let mut names: Vec<String> = found.into_iter().map(|(name, _)| name).collect();
    if let Some(default) = default {
        names.retain(|name| *name != default);
        names.insert(0, default);
    }
    names
}

/// Where the Ollama on this PC listens. Never another machine.
pub fn local_base() -> String {
    let port = port_from(std::env::var("OLLAMA_HOST").ok().as_deref());
    format!("http://127.0.0.1:{port}")
}

impl Ollama {
    /// Present when Ollama answers on this PC and has at least one model.
    pub fn detect() -> Option<Self> {
        let base = local_base();
        let agent = ureq::AgentBuilder::new().timeout(Duration::from_millis(800)).build();
        let text = agent.get(&format!("{base}/api/tags")).call().ok()?.into_string().ok()?;
        let tags: Value = serde_json::from_str(&text).ok()?;
        let found: Vec<(String, u64)> = tags
            .get("models")?
            .as_array()?
            .iter()
            .filter_map(|model| {
                let name = model.get("name")?.as_str()?.to_owned();
                Some((name, model.get("size").and_then(Value::as_u64).unwrap_or(0)))
            })
            .filter(|(name, _)| crate::settings::valid_model(name))
            .collect();
        if found.is_empty() {
            return None;
        }
        // Detected once per run; the list lives as long as the app.
        let models: Vec<&'static str> =
            order_models(found).into_iter().map(|name| &*Box::leak(name.into_boxed_str())).collect();
        Some(Self { base, models: Box::leak(models.into_boxed_slice()) })
    }
}

/// Words in a file name that suggest it holds settings.
const HINTS: [&str; 12] = [
    "setting", "config", "graphic", "video", "option", "pref", "quality", "render", "display",
    "user", "engine", "launcher",
];
const MAX_FILES: usize = 8;
const MAX_FILE_BYTES: u64 = 24 * 1024;
const MAX_TOTAL_CHARS: usize = 36_000;
const MAX_DEPTH: usize = 7;
/// Stop looking after this many folder entries; game folders can be huge.
const MAX_ENTRIES: usize = 60_000;

fn score(path: &Path) -> usize {
    let name = path.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
    // `.exe.config` and `.dll.config` configure the .NET runtime, not the game.
    if ["readme", "license", "licence", "eula", "changelog", "credits", "steam_appid", ".exe.", ".dll."]
        .iter()
        .any(|skip| name.contains(skip))
    {
        return 0;
    }
    let hints = HINTS.iter().filter(|hint| name.contains(**hint)).count();
    let extension = path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    hints * 2 + usize::from(hints > 0 && matches!(extension.as_str(), "ini" | "cfg" | "conf"))
}

/// The game's likely settings files, with their contents. Only regular
/// files inside the game's own folders are read: links are never followed,
/// so nothing outside those folders can be reached.
fn gather(paths: &GamePaths, max_chars: usize) -> Vec<(PathBuf, String)> {
    let mut roots: Vec<PathBuf> = vec![paths.install_dir.clone()];
    // Of a Proton prefix only the Windows user's files: the rest is Windows itself.
    roots.extend(paths.compatdata.iter().flat_map(|prefix| crate::steam::windows_users(prefix)));
    roots.extend(paths.userdata.iter().cloned());
    roots.extend(paths.native_config.iter().cloned());

    let mut candidates: Vec<(usize, PathBuf)> = Vec::new();
    let mut budget = MAX_ENTRIES;
    let mut stack: Vec<(PathBuf, usize)> = roots.into_iter().map(|root| (root, 0)).collect();
    while let Some((dir, depth)) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else { continue };
        for entry in entries.flatten() {
            if budget == 0 {
                break;
            }
            budget -= 1;
            let path = entry.path();
            // `symlink_metadata` describes a link itself, not its target.
            let Ok(meta) = fs::symlink_metadata(&path) else { continue };
            if meta.is_dir() {
                if depth < MAX_DEPTH {
                    stack.push((path, depth + 1));
                }
            } else if meta.is_file()
                && meta.len() > 0
                && meta.len() <= MAX_FILE_BYTES
                && backup::may_be_config(&path)
            {
                let score = score(&path);
                if score > 0 {
                    candidates.push((score, path));
                }
            }
        }
    }
    candidates.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));

    let mut files = Vec::new();
    let mut total = 0;
    for (_, path) in candidates {
        if files.len() == MAX_FILES {
            break;
        }
        // Not text: not a settings file after all.
        let Ok(text) = fs::read_to_string(&path) else { continue };
        if text.contains('\0') || total + text.len() > max_chars {
            continue;
        }
        total += text.len();
        files.push((path, text));
    }
    files
}

/// What a local run adds to the usual instructions.
fn local_notes(request: &Request, files: &[(PathBuf, String)], pages: &[web::Page]) -> String {
    let online = !pages.is_empty();
    let mut p = if online {
        web::section(pages)
    } else {
        String::new()
    };
    p.push_str(if online {
        "\n## How this run works\nYou cannot search the web or open files yourself in this run; \
         ignore any step above that says to. The app did both for you. Work from the web pages \
         above, from what you know about this game and its engine"
    } else {
        "\n## This run is offline\nYou cannot search the web or open files in this run; ignore \
         any step above that says to. Work from what you know about this game and its engine"
    });
    if request.task.save_check() {
        p.push_str(
            ". The save files are given in full below; read them there. If you do not know \
             the full list of what the achievement requires, say so in \"note\" instead of \
             inventing one.\n",
        );
        return p;
    }
    if request.task.web_only() {
        p.push_str(
            ". If you are not sure how something is earned, say so plainly instead of \
             inventing details.",
        );
        p.push_str(if online { "\n" } else { " Leave \"sources\" empty.\n" });
        return p;
    }
    p.push_str(
        " and from the settings files below. Only list \"settings\" and \"config_edits\" for \
         these files, with every \"text\" and \"match_text\" copied exactly from what is shown.",
    );
    p.push_str(if online {
        " Add the warning \"A local model wrote this from a few web pages\" to every level."
    } else {
        " Leave \"sources\" empty, and add the warning \"Not checked against the web: a local \
         model wrote this\" to every level."
    });
    p.push_str("\n\n## The game's settings files\n");
    if files.is_empty() {
        p.push_str(
            "No settings file was found. Use \"manual_settings\" for in-game settings and \
             leave \"config_edits\" empty.\n",
        );
    }
    for (path, text) in files {
        p.push_str(&format!("### {}\n```\n{}\n```\n", path.display(), text.trim_end()));
    }
    p
}

/// The decoded saves of a save check, to go into the prompt: a local model
/// has no tools to open them with.
fn save_texts(request: &Request) -> Result<String, AgentError> {
    let Task::Check { saves, .. } = &request.task else { return Ok(String::new()) };
    let mut p = String::from("\n## The save files\n");
    for save in saves {
        let Ok(text) = fs::read_to_string(request.workdir.join(&save.name)) else { continue };
        p.push_str(&format!("### {}\n```\n{}\n```\n", save.name, text.trim_end()));
        if p.len() > MAX_TOTAL_CHARS {
            return Err(AgentError::Setup(
                "this game's save is too large for a local model; choose Claude Code or Codex in Settings".into(),
            ));
        }
    }
    Ok(p)
}

impl Backend for Ollama {
    fn label(&self) -> &'static str {
        LABEL
    }

    fn models(&self) -> &'static [&'static str] {
        self.models
    }

    fn run(
        &self,
        request: &Request,
        log: &mut dyn FnMut(LogLine),
        cancel: &CancelToken,
    ) -> Result<Answer, AgentError> {
        let model = match &request.model {
            Some(model) => model.as_str(),
            None => self.models.first().copied().ok_or_else(|| {
                AgentError::Setup("Ollama has no model installed (try `ollama pull`)".into())
            })?,
        };
        let reads_settings = !request.task.web_only() && !request.task.save_check();
        // The app does the searching a local model cannot do itself.
        let pages = if web::enabled() {
            let found = web::research(
                request,
                &mut |line| log(LogLine::new(LogKind::Tool, line)),
                &|| cancel.is_cancelled(),
            );
            if found.is_empty() {
                log(LogLine::new(LogKind::Info, "Nothing usable found on the web; going on without it."));
            }
            found
        } else {
            Vec::new()
        };
        if cancel.is_cancelled() {
            return Err(AgentError::Cancelled);
        }
        // Web pages take room in the model's small context.
        let web_chars: usize = pages.iter().map(|page| page.text.len()).sum();
        let room = MAX_TOTAL_CHARS.saturating_sub(web_chars);
        let files = if reads_settings { gather(&request.paths, room) } else { Vec::new() };
        let saves = save_texts(request)?;
        if reads_settings {
            let names: Vec<String> = files
                .iter()
                .filter_map(|(path, _)| Some(path.file_name()?.to_string_lossy().into_owned()))
                .collect();
            log(LogLine::new(
                LogKind::Tool,
                match names.len() {
                    0 => "Found no settings files in the game's folders".to_owned(),
                    n => format!("Read {n} settings files: {}", names.join(", ")),
                },
            ));
        }
        let content = format!("{}{}{saves}", prompt::build(request), local_notes(request, &files, &pages));
        log(LogLine::new(
            LogKind::Info,
            format!("Asking {model} on this PC. Loading the model can take a minute…"),
        ));

        let schema: Value = serde_json::from_str(&request.task.schema())
            .map_err(|e| AgentError::Setup(format!("schema: {e}")))?;
        let body = |format: Value| {
            json!({
                "model": model,
                "messages": [{ "role": "user", "content": content }],
                "stream": true,
                "format": format,
                "options": {
                    "num_ctx": CONTEXT_TOKENS,
                    "num_predict": MAX_ANSWER_TOKENS,
                    "temperature": 0.2,
                },
            })
        };
        // Older Ollama versions and some models only take plain JSON mode.
        let answer = match self.chat(&body(schema), log, cancel) {
            Err(AgentError::Failed { status, .. }) if status.starts_with("HTTP 4") => {
                log(LogLine::new(LogKind::Info, "Retrying without the answer schema…"));
                self.chat(&body(json!("json")), log, cancel)?
            }
            other => other?,
        };
        log(LogLine::new(LogKind::Info, "Checking the answer…"));
        if answer.trim().is_empty() {
            return Err(AgentError::NoProposal("the model returned nothing".into()));
        }
        request.task.parse(proposal::value_from_text(&answer)?)
    }
}

/// One line of the streamed answer.
enum Chunk {
    /// Answer text, and whether this token was thinking rather than answer.
    Token { text: String, thinking: bool },
    Failed(AgentError),
    Done,
}

impl Ollama {
    /// Send one chat request and collect the streamed answer.
    fn chat(
        &self,
        body: &Value,
        log: &mut dyn FnMut(LogLine),
        cancel: &CancelToken,
    ) -> Result<String, AgentError> {
        if cancel.is_cancelled() {
            return Err(AgentError::Cancelled);
        }
        let failed = |status: String, detail: String| AgentError::Failed {
            program: "ollama".to_owned(),
            status,
            stderr: detail,
        };
        let url = format!("{}/api/chat", self.base);
        let text = body.to_string();
        let (tx, rx) = mpsc::channel();
        let reader_cancel = cancel.clone();
        // The request blocks while the model loads and between tokens, so it
        // runs on its own thread and this one stays able to cancel.
        std::thread::spawn(move || {
            let agent = ureq::AgentBuilder::new()
                .timeout_connect(Duration::from_secs(5))
                .timeout_read(Duration::from_secs(600))
                .build();
            let response = match agent.post(&url).set("Content-Type", "application/json").send_string(&text) {
                Ok(response) => response,
                Err(ureq::Error::Status(code, response)) => {
                    let detail = response.into_string().unwrap_or_default();
                    if detail.contains("out of memory") || detail.contains("unable to allocate") {
                        let _ = tx.send(Chunk::Failed(AgentError::Setup(
                            "the graphics card does not have enough free memory to load this \
                             model. Close the game or other programs using it, or pick a smaller \
                             model in Settings"
                                .to_owned(),
                        )));
                        return;
                    }
                    let _ = tx.send(Chunk::Failed(AgentError::Failed {
                        program: "ollama".to_owned(),
                        status: format!("HTTP {code}"),
                        stderr: super::tail(&detail, 600).to_owned(),
                    }));
                    return;
                }
                Err(error) => {
                    let _ = tx.send(Chunk::Failed(AgentError::Setup(format!(
                        "could not reach Ollama on this PC: {error}"
                    ))));
                    return;
                }
            };
            for line in BufReader::new(response.into_reader()).lines() {
                // Dropping the connection makes Ollama stop generating.
                if reader_cancel.is_cancelled() {
                    return;
                }
                let Ok(line) = line else { break };
                let Ok(event) = serde_json::from_str::<Value>(&line) else { continue };
                if let Some(error) = event.get("error").and_then(Value::as_str) {
                    let _ = tx.send(Chunk::Failed(AgentError::NoProposal(error.to_owned())));
                    return;
                }
                let field = |name: &str| {
                    event.pointer(&format!("/message/{name}")).and_then(Value::as_str).unwrap_or("")
                };
                let (answer, thinking) = (field("content"), field("thinking"));
                let chunk = if answer.is_empty() && !thinking.is_empty() {
                    Chunk::Token { text: String::new(), thinking: true }
                } else {
                    Chunk::Token { text: answer.to_owned(), thinking: false }
                };
                if tx.send(chunk).is_err() {
                    return;
                }
                if event.get("done").and_then(Value::as_bool) == Some(true) {
                    let _ = tx.send(Chunk::Done);
                    return;
                }
            }
            let _ = tx.send(Chunk::Done);
        });

        let mut answer = String::new();
        let (mut tokens, mut thinking_tokens) = (0usize, 0usize);
        let mut reported = Instant::now();
        loop {
            if cancel.is_cancelled() {
                return Err(AgentError::Cancelled);
            }
            match rx.recv_timeout(Duration::from_millis(200)) {
                Ok(Chunk::Token { text, thinking }) => {
                    if thinking {
                        thinking_tokens += 1;
                    } else {
                        tokens += 1;
                        answer.push_str(&text);
                    }
                    if reported.elapsed() >= Duration::from_secs(5) {
                        reported = Instant::now();
                        let line = if tokens == 0 {
                            format!("Thinking… {thinking_tokens} tokens")
                        } else {
                            format!("Writing the answer… {tokens} tokens")
                        };
                        log(LogLine::new(LogKind::Info, line));
                    }
                }
                Ok(Chunk::Failed(error)) => return Err(error),
                Ok(Chunk::Done) => return Ok(answer),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(failed("stopped".to_owned(), "the connection to Ollama closed".to_owned()));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_this_pc_is_contacted() {
        assert_eq!(port_from(None), 11434);
        assert_eq!(port_from(Some("0.0.0.0:8080")), 8080);
        assert_eq!(port_from(Some("http://example.org:9000/")), 9000);
        assert_eq!(port_from(Some("example.org")), 11434);
    }

    #[test]
    fn default_model_is_the_largest_that_fits() {
        let gb = 1_000_000_000;
        let models = order_models(vec![
            ("tiny:1b".to_owned(), gb),
            ("huge:70b".to_owned(), 40 * gb),
            ("mid:14b".to_owned(), 9 * gb),
            ("big:24b".to_owned(), 13 * gb),
        ]);
        assert_eq!(models, ["mid:14b", "big:24b", "huge:70b", "tiny:1b"]);
        // Nothing fits: the smallest is the least bad default.
        let models = order_models(vec![("b:70b".to_owned(), 40 * gb), ("a:30b".to_owned(), 20 * gb)]);
        assert_eq!(models[0], "a:30b");
    }

    #[test]
    fn gathers_settings_files_without_following_links() {
        let dir = std::env::temp_dir().join(format!("so-ollama-test-{}", std::process::id()));
        let game = dir.join("game");
        let outside = dir.join("outside");
        fs::create_dir_all(game.join("cfg")).expect("create");
        fs::create_dir_all(&outside).expect("create");
        fs::write(game.join("cfg/GraphicsSettings.ini"), "[Video]\nShadows=3\n").expect("write");
        fs::write(game.join("readme.txt"), "hello").expect("write");
        fs::write(game.join("game.exe"), "MZ").expect("write");
        fs::write(game.join("game.exe.config"), "<configuration/>").expect("write");
        fs::write(game.join("settings.celeste"), "<Settings><VSync>true</VSync></Settings>").expect("write");
        fs::write(outside.join("settings.ini"), "secret=1").expect("write");
        // A link out of the game's folder, as a file and as a folder.
        std::os::unix::fs::symlink(outside.join("settings.ini"), game.join("user_settings.ini")).expect("link");
        std::os::unix::fs::symlink(&outside, game.join("config_link")).expect("link");

        let paths = GamePaths { install_dir: game.clone(), ..GamePaths::default() };
        let files = gather(&paths, MAX_TOTAL_CHARS);
        let _ = fs::remove_dir_all(&dir);
        let names: Vec<_> = files.iter().map(|(path, _)| path.clone()).collect();
        // The game's own extension counts; programs, .NET configs and links do not.
        assert_eq!(names, [game.join("cfg/GraphicsSettings.ini"), game.join("settings.celeste")]);
        assert!(files[0].1.contains("Shadows=3"));
    }
}
