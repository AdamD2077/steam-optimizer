//! The few choices the app remembers between runs.

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::paths;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Frame rate to aim for, per game (by appid). A game without an entry
    /// aims for the display's refresh rate.
    pub fps_targets: BTreeMap<u32, u32>,
    /// Model chosen per AI backend, by the backend's label. A missing entry
    /// means the tool's own default.
    pub models: BTreeMap<String, String>,
}

fn file() -> Option<PathBuf> {
    Some(paths::data_dir()?.join("settings.json"))
}

/// The saved settings; defaults if there are none or they cannot be read.
pub fn load() -> Settings {
    file()
        .and_then(|path| fs::read_to_string(path).ok())
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

/// Best effort: a choice that fails to save still applies to this run.
pub fn save(settings: &Settings) {
    let Some(path) = file() else { return };
    if let (Some(dir), Ok(json)) = (path.parent(), serde_json::to_string_pretty(settings)) {
        let _ = fs::create_dir_all(dir).and_then(|()| fs::write(&path, json));
    }
}

/// A model name is passed to the AI tool as a command-line argument, so it
/// must look like a name and can never be mistaken for an option.
pub fn valid_model(name: &str) -> bool {
    let allowed = |c: char| c.is_ascii_alphanumeric() || "._:-[]/".contains(c);
    !name.is_empty() && name.len() <= 80 && !name.starts_with('-') && name.chars().all(allowed)
}

impl Settings {
    pub fn fps_target_for(&self, appid: u32) -> Option<u32> {
        self.fps_targets.get(&appid).copied()
    }

    /// Set or clear (`None` = aim for the display's refresh rate) the
    /// target of one game. Other games are not affected.
    pub fn set_fps_target(&mut self, appid: u32, target: Option<u32>) {
        match target {
            Some(fps) => self.fps_targets.insert(appid, fps),
            None => self.fps_targets.remove(&appid),
        };
    }

    /// The model to ask `backend` for, if one is chosen and usable.
    pub fn model_for(&self, backend: &str) -> Option<String> {
        self.models.get(backend).filter(|m| valid_model(m)).cloned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_names_cannot_be_options_or_shell_text() {
        for good in ["opus", "fable", "claude-opus-5-5", "gpt-5.2-codex", "sonnet[1m]", "org/model:tag"] {
            assert!(valid_model(good), "{good}");
        }
        for bad in ["", "--dangerously-skip-permissions", "-m", "a b", "x;rm", "$(id)", "a\nb"] {
            assert!(!valid_model(bad), "{bad:?}");
        }
        assert!(!valid_model(&"a".repeat(81)));
    }

    #[test]
    fn old_or_partial_files_load_with_defaults() {
        // A file from before targets were per game still loads.
        let settings: Settings = serde_json::from_str(r#"{"fps_target": 120}"#).expect("parse");
        assert!(settings.fps_targets.is_empty() && settings.models.is_empty());

        let mut settings = Settings::default();
        settings.set_fps_target(10, Some(60));
        settings.set_fps_target(20, Some(144));
        assert_eq!(settings.fps_target_for(10), Some(60));
        assert_eq!(settings.fps_target_for(20), Some(144));
        assert_eq!(settings.fps_target_for(30), None);
        settings.set_fps_target(10, None);
        assert_eq!(settings.fps_target_for(10), None);
        let json = serde_json::to_string(&settings).expect("json");
        assert_eq!(serde_json::from_str::<Settings>(&json).expect("parse"), settings);

        let mut settings = Settings::default();
        settings.models.insert("Claude Code".into(), "opus".into());
        settings.models.insert("Codex".into(), "--bad".into());
        assert_eq!(settings.model_for("Claude Code").as_deref(), Some("opus"));
        assert_eq!(settings.model_for("Codex"), None);
        assert_eq!(settings.model_for("Other"), None);
    }
}
