//! Save-game backups through Ludusavi, when it is installed.
//!
//! Ludusavi knows where each game keeps its saves. The app only asks it
//! to back one game up; the backup lands wherever Ludusavi is set up to
//! put it, and is restored from Ludusavi itself.

use std::path::Path;
use std::process::{Command, Stdio};

use crate::paths;

const PROGRAM: &str = "ludusavi";

/// What one backup covered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Summary {
    pub title: String,
    pub files: usize,
    pub bytes: u64,
}

fn run(args: &[&str]) -> Result<serde_json::Value, String> {
    let program = paths::which(PROGRAM).ok_or("Ludusavi is not installed")?;
    let output = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("could not run Ludusavi: {e}"))?;
    // On some errors Ludusavi prints no JSON at all.
    serde_json::from_slice(&output.stdout).map_err(|_| {
        let said = String::from_utf8_lossy(&output.stderr);
        match said.lines().find(|line| !line.trim().is_empty()) {
            Some(line) => line.trim().to_owned(),
            None => "Ludusavi gave no answer".to_owned(),
        }
    })
}

/// The first game named in a Ludusavi answer.
fn first_title(answer: &serde_json::Value) -> Option<String> {
    answer.get("games")?.as_object()?.keys().next().cloned()
}

/// Files and bytes Ludusavi handled for `title`.
fn summary(answer: &serde_json::Value, title: &str) -> Summary {
    let files = answer
        .get("games")
        .and_then(|games| games.get(title))
        .and_then(|game| game.get("files"))
        .and_then(|files| files.as_object());
    Summary {
        title: title.to_owned(),
        files: files.map_or(0, |files| files.len()),
        bytes: files
            .into_iter()
            .flat_map(|files| files.values())
            .filter_map(|file| file.get("bytes")?.as_u64())
            .sum(),
    }
}

/// Back up one Steam game's saves. Slow; call it off the UI thread.
pub fn backup(appid: u32, prefix: Option<&Path>) -> Result<Summary, String> {
    let id = appid.to_string();
    let found = run(&["find", "--api", "--backup", "--steam-id", &id])?;
    let title = first_title(&found).ok_or("Ludusavi does not know this game")?;
    let mut args = vec!["backup", "--force", "--api"];
    let prefix = prefix.and_then(|path| path.to_str());
    if let Some(prefix) = prefix {
        args.extend(["--wine-prefix", prefix]);
    }
    // "--" keeps a title that starts with a dash from being read as an option.
    args.extend(["--", title.as_str()]);
    let done = run(&args)?;
    let summary = summary(&done, &title);
    if summary.files == 0 {
        return Err("No save files were found for this game".to_owned());
    }
    Ok(summary)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_ludusavi_answers() {
        let answer: serde_json::Value = serde_json::from_str(
            r#"{"overall": {"totalGames": 1},
                "games": {"Celeste": {"decision": "Processed",
                    "files": {"/a/0.celeste": {"bytes": 100}, "/a/1.celeste": {"bytes": 50}},
                    "registry": {}}}}"#,
        )
        .expect("json");
        assert_eq!(first_title(&answer).as_deref(), Some("Celeste"));
        assert_eq!(summary(&answer, "Celeste"), Summary { title: "Celeste".into(), files: 2, bytes: 150 });
        assert_eq!(summary(&answer, "Other").files, 0);
        assert_eq!(first_title(&serde_json::json!({"games": {}})), None);
    }
}
