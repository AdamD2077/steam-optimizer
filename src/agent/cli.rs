//! Process handling shared by the CLI backends: start the program, feed the
//! prompt on stdin, hand each stdout line to the backend, support cancel.

use std::ffi::OsString;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use super::{AgentError, CancelToken};

/// A fully described command. Kept as data (rather than a `Command`) so the
/// Phase 3 sandbox can wrap it in bubblewrap before it runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Invocation {
    pub program: PathBuf,
    pub args: Vec<OsString>,
    pub cwd: PathBuf,
    pub stdin: String,
}

impl Invocation {
    pub fn program_name(&self) -> String {
        self.program
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| self.program.display().to_string())
    }
}

/// How much of stderr to keep for error messages.
const STDERR_TAIL: usize = 4000;

/// Run to completion, calling `on_line` for every line of stdout.
/// Returns the tail of stderr on success.
pub fn run(
    invocation: &Invocation,
    cancel: &CancelToken,
    on_line: &mut dyn FnMut(&str),
) -> Result<String, AgentError> {
    let program = invocation.program_name();
    if cancel.is_cancelled() {
        return Err(AgentError::Cancelled);
    }

    let mut child = Command::new(&invocation.program)
        .args(&invocation.args)
        .current_dir(&invocation.cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        // Its own process group, so cancel also stops anything it started.
        .process_group(0)
        .spawn()
        .map_err(|source| AgentError::Spawn {
            program: program.clone(),
            source,
        })?;
    cancel.set_process_group(Some(child.id()));
    // Cancel may have been pressed between the check above and the spawn.
    if cancel.is_cancelled() {
        kill_group(child.id());
    }

    // Feed stdin from its own thread: a large prompt could otherwise fill the
    // pipe while the child is blocked writing to us.
    let stdin_thread = child.stdin.take().map(|mut stdin| {
        let prompt = invocation.stdin.clone();
        std::thread::spawn(move || {
            // The child closing stdin early is not an error worth reporting.
            let _ = stdin.write_all(prompt.as_bytes());
        })
    });
    let stderr_thread = child.stderr.take().map(|mut stderr| {
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            let _ = stderr.read_to_end(&mut bytes);
            let text = String::from_utf8_lossy(&bytes).into_owned();
            tail(&text, STDERR_TAIL).to_owned()
        })
    });

    if let Some(stdout) = child.stdout.take() {
        let mut reader = BufReader::new(stdout);
        let mut line = Vec::new();
        loop {
            line.clear();
            match reader.read_until(b'\n', &mut line) {
                Ok(0) | Err(_) => break,
                Ok(_) => {
                    let text = String::from_utf8_lossy(&line);
                    let text = text.trim_end_matches(['\n', '\r']);
                    if !text.is_empty() {
                        on_line(text);
                    }
                }
            }
        }
    }

    let status = child.wait();
    cancel.set_process_group(None);
    if let Some(thread) = stdin_thread {
        let _ = thread.join();
    }
    let stderr = stderr_thread
        .and_then(|t| t.join().ok())
        .unwrap_or_default();

    if cancel.is_cancelled() {
        return Err(AgentError::Cancelled);
    }
    match status {
        Ok(status) if status.success() => Ok(stderr),
        Ok(status) => Err(AgentError::Failed {
            program,
            status: status.to_string(),
            stderr,
        }),
        Err(e) => Err(AgentError::Failed {
            program,
            status: e.to_string(),
            stderr,
        }),
    }
}

/// The last `max` bytes of `text`, cut at a character boundary.
pub fn tail(text: &str, max: usize) -> &str {
    if text.len() <= max {
        return text;
    }
    let mut start = text.len() - max;
    while !text.is_char_boundary(start) {
        start += 1;
    }
    &text[start..]
}

/// Shorten to one line of at most `max` characters, for the log panel.
pub fn one_line(text: &str, max: usize) -> String {
    let mut line: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() > max {
        line = line.chars().take(max.saturating_sub(1)).collect();
        line.push('…');
    }
    line
}

/// Send SIGTERM to a whole process group.
pub fn kill_group(group: u32) {
    // std has no API for signalling a group; `kill -- -<pgid>` does it
    // without adding a libc dependency.
    let _ = Command::new("kill")
        .args(["-TERM", "--", &format!("-{group}")])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn sh(script: &str, stdin: &str) -> Invocation {
        Invocation {
            program: "/bin/sh".into(),
            args: vec!["-c".into(), script.into()],
            cwd: std::env::temp_dir(),
            stdin: stdin.to_owned(),
        }
    }

    #[test]
    fn streams_lines_and_passes_stdin() {
        let mut lines = Vec::new();
        let stderr = run(
            &sh("cat; echo second; echo oops >&2", "first\n"),
            &CancelToken::default(),
            &mut |l| lines.push(l.to_owned()),
        )
        .expect("run");
        assert_eq!(lines, ["first", "second"]);
        assert_eq!(stderr.trim(), "oops");
    }

    #[test]
    fn reports_failure_with_stderr() {
        let err = run(&sh("echo broken >&2; exit 3", ""), &CancelToken::default(), &mut |_| {})
            .expect_err("should fail");
        match err {
            AgentError::Failed { stderr, status, .. } => {
                assert_eq!(stderr.trim(), "broken");
                assert!(status.contains('3'), "{status}");
            }
            other => panic!("unexpected error: {other}"),
        }
    }

    #[test]
    fn missing_program_is_a_spawn_error() {
        let mut inv = sh("", "");
        inv.program = "/nonexistent/steam-optimizer-test".into();
        assert!(matches!(
            run(&inv, &CancelToken::default(), &mut |_| {}),
            Err(AgentError::Spawn { .. })
        ));
    }

    #[test]
    fn cancel_stops_a_running_process_and_its_children() {
        let cancel = CancelToken::default();
        let canceller = cancel.clone();
        let started = Instant::now();
        let handle = std::thread::spawn(move || {
            // The child shell starts a grandchild, then both sleep.
            run(&sh("echo ready; sleep 30 & sleep 30", ""), &cancel, &mut |_| {})
        });
        std::thread::sleep(Duration::from_millis(300));
        canceller.cancel();
        let result = handle.join().expect("join");
        assert!(matches!(result, Err(AgentError::Cancelled)));
        assert!(started.elapsed() < Duration::from_secs(10), "cancel must not wait for sleep");
    }

    #[test]
    fn cancelled_token_never_starts_the_program() {
        let cancel = CancelToken::default();
        cancel.cancel();
        let mut ran = false;
        let result = run(&sh("echo hi", ""), &cancel, &mut |_| ran = true);
        assert!(matches!(result, Err(AgentError::Cancelled)));
        assert!(!ran);
    }

    #[test]
    fn text_helpers() {
        assert_eq!(tail("hello", 10), "hello");
        assert_eq!(tail("hello", 3), "llo");
        assert_eq!(tail("héllo", 4), "llo", "never splits a character");
        assert_eq!(one_line("a\n  b\tc", 20), "a b c");
        assert_eq!(one_line("abcdefgh", 5), "abcd…");
    }
}
