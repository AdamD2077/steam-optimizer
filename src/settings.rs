//! The few choices the app remembers between runs.

use std::collections::{BTreeMap, BTreeSet};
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
    /// The stop on the performance-to-quality slider, per game.
    pub levels: BTreeMap<u32, usize>,
    /// The AI to use, by its backend's label; the first one found if unset
    /// or not installed.
    pub backend: Option<String>,
    /// Do not start the AI on its own when a recorded session ends.
    pub manual_analysis: bool,
    /// The Proton build to prefer, by its name in the system scan.
    pub proton: Option<String>,
    /// Save launch options and the Proton build through the running Steam
    /// instead of asking to close it (see `steam::remote`).
    pub live_steam: bool,
    /// Steam folders where this app created the marker file that opens
    /// Steam's remote control, so that switching off removes only its own.
    pub live_steam_markers: BTreeSet<std::path::PathBuf>,
    /// Home shows the test look: a plain grid of game tiles (`ui::grid`).
    pub test_look: bool,
    /// Home shows the other test look: a terminal screen (`ui::terminal`).
    pub terminal_look: bool,
    /// Keep the local model's runs off the web (see `agent::web`).
    pub local_offline: bool,
    /// The first-run setup screen has been finished or skipped.
    pub setup_done: bool,
    /// Where pinned achievements are shown over a running game.
    pub pin_place: Place,
    /// Pinned achievements per game, by the achievement's id.
    pub pins: BTreeMap<u32, BTreeSet<String>>,
}

/// A spot on the screen for the pinned achievements, or nowhere.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Place {
    #[default]
    Off,
    TopLeft,
    Top,
    TopRight,
    Left,
    Right,
    BottomLeft,
    Bottom,
    BottomRight,
}

impl Place {
    /// The spots as they lie on the screen, row by row; the middle of
    /// the screen is not one.
    pub const GRID: [[Option<Place>; 3]; 3] = [
        [Some(Place::TopLeft), Some(Place::Top), Some(Place::TopRight)],
        [Some(Place::Left), None, Some(Place::Right)],
        [Some(Place::BottomLeft), Some(Place::Bottom), Some(Place::BottomRight)],
    ];

    pub fn label(self) -> &'static str {
        match self {
            Place::Off => "Off",
            Place::TopLeft => "Top left",
            Place::Top => "Top",
            Place::TopRight => "Top right",
            Place::Left => "Left",
            Place::Right => "Right",
            Place::BottomLeft => "Bottom left",
            Place::Bottom => "Bottom",
            Place::BottomRight => "Bottom right",
        }
    }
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

    /// The slider stop for a game; the middle one unless it was moved.
    pub fn level_for(&self, appid: u32) -> usize {
        let last = crate::agent::LEVELS.len() - 1;
        self.levels.get(&appid).copied().unwrap_or(crate::agent::DEFAULT_LEVEL).min(last)
    }

    pub fn is_pinned(&self, appid: u32, achievement: &str) -> bool {
        self.pins.get(&appid).is_some_and(|set| set.contains(achievement))
    }

    /// Pin an achievement, or unpin it if it is pinned.
    pub fn toggle_pin(&mut self, appid: u32, achievement: &str) {
        let set = self.pins.entry(appid).or_default();
        if !set.remove(achievement) {
            set.insert(achievement.to_owned());
        }
        if set.is_empty() {
            self.pins.remove(&appid);
        }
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
    fn pins_toggle_per_game() {
        let mut settings = Settings::default();
        settings.toggle_pin(10, "A");
        assert!(settings.is_pinned(10, "A") && !settings.is_pinned(11, "A"));
        settings.toggle_pin(10, "A");
        assert!(!settings.is_pinned(10, "A"));
        assert!(settings.pins.is_empty(), "no empty entries are left behind");
    }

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
