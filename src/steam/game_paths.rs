//! The folders that belong to one game. This list is the single source of
//! truth for what the agent is told about, what the app will write to, and
//! (from Phase 3) what the sandbox makes visible.

use std::fs;
use std::path::{Path, PathBuf};

use super::Game;
use crate::paths;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GamePaths {
    pub install_dir: PathBuf,
    /// `steamapps/compatdata/<appid>`, if the game has a Proton prefix.
    pub compatdata: Option<PathBuf>,
    /// `<steam>/userdata/<account>/<appid>`: per-account settings and saves.
    pub userdata: Vec<PathBuf>,
    /// Folders under `~/.config` and `~/.local/share` named after the game.
    pub native_config: Vec<PathBuf>,
}

impl GamePaths {
    pub fn for_game(game: &Game) -> Self {
        let home = paths::home_dir();
        Self::for_game_in(game, home.as_deref())
    }

    pub fn for_game_in(game: &Game, home: Option<&Path>) -> Self {
        let appid = game.appid.to_string();
        let mut userdata: Vec<PathBuf> = fs::read_dir(game.steam_root.join("userdata"))
            .into_iter()
            .flatten()
            .flatten()
            .map(|account| account.path().join(&appid))
            .filter(|p| p.is_dir())
            .collect();
        userdata.sort();

        let install_name = game
            .install_dir
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let native_config = home
            .map(|home| find_native_config(home, &[&game.name, &install_name]))
            .unwrap_or_default();

        Self {
            install_dir: game.install_dir.clone(),
            compatdata: game.compatdata.clone(),
            userdata,
            native_config,
        }
    }

    /// Every folder, existing or not, in a stable order.
    pub fn all(&self) -> Vec<&Path> {
        std::iter::once(self.install_dir.as_path())
            .chain(self.compatdata.as_deref())
            .chain(self.userdata.iter().map(PathBuf::as_path))
            .chain(self.native_config.iter().map(PathBuf::as_path))
            .collect()
    }
}

/// Lowercase letters and digits only, so "Slay the Spire 2", "SlayTheSpire2"
/// and "slay-the-spire-2" all compare equal.
pub fn normalize(name: &str) -> String {
    name.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

/// Look for folders whose name matches the game, directly inside the XDG
/// config and data folders or one level down (`<vendor>/<game>`, as Unity
/// and several publishers do). Only exact name matches count: a wrong guess
/// here would give the agent access to another program's files.
fn find_native_config(home: &Path, names: &[&str]) -> Vec<PathBuf> {
    let wanted: Vec<String> = names
        .iter()
        .map(|n| normalize(n))
        // Very short names ("Go", "Ib") would match unrelated folders.
        .filter(|n| n.len() >= 4)
        .collect();
    if wanted.is_empty() {
        return Vec::new();
    }
    let matches = |path: &Path| {
        path.file_name()
            .map(|n| normalize(&n.to_string_lossy()))
            .is_some_and(|n| wanted.contains(&n))
    };
    let subdirs = |dir: &Path| -> Vec<PathBuf> {
        fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            // `is_dir` follows symlinks; a link could point anywhere.
            .filter(|p| p.is_dir() && !p.is_symlink())
            .collect()
    };

    let mut found = Vec::new();
    for base in [home.join(".config"), home.join(".local/share")] {
        for dir in subdirs(&base) {
            if matches(&dir) {
                found.push(dir);
                continue;
            }
            // Don't descend into Steam itself or this app's own data.
            let name = dir.file_name().map(|n| n.to_string_lossy().to_lowercase());
            if matches!(name.as_deref(), Some("steam" | "steam-optimizer")) {
                continue;
            }
            let children = subdirs(&dir);
            if name.as_deref() == Some("unity3d") {
                // Unity games use ~/.config/unity3d/<company>/<game>.
                for company in &children {
                    found.extend(subdirs(company).into_iter().filter(|p| matches(p)));
                }
            }
            found.extend(children.into_iter().filter(|p| matches(p)));
        }
    }
    found.sort();
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn game(root: &Path, appid: u32, name: &str, dir: &str) -> Game {
        Game {
            appid,
            name: name.to_owned(),
            install_dir: root.join("steamapps/common").join(dir),
            size_bytes: 0,
            library: root.to_owned(),
            steam_root: root.to_owned(),
            last_played: 0,
            compatdata: None,
            cover: None,
            heroic: None,
        }
    }

    #[test]
    fn normalizes_names() {
        assert_eq!(normalize("Slay the Spire 2"), "slaythespire2");
        assert_eq!(normalize("Stick Fight: The Game"), normalize("StickFightTheGame"));
        assert_eq!(normalize("---"), "");
    }

    #[test]
    fn finds_userdata_and_native_config_folders() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let home = tmp.path();
        let root = home.join(".local/share/Steam");
        for dir in [
            ".local/share/Steam/userdata/111/504230",
            ".local/share/Steam/userdata/222/504230",
            ".local/share/Steam/userdata/222/999",
            ".local/share/Celeste",
            ".config/unity3d/Maddy Makes Games/celeste",
            ".config/CelesteLauncher",
            ".config/unrelated/deeper/Celeste",
            ".local/share/Steam/Celeste",
        ] {
            fs::create_dir_all(home.join(dir)).expect("mkdir");
        }
        fs::write(home.join(".config/Celeste"), "a file, not a folder").expect("write");

        let paths = GamePaths::for_game_in(&game(&root, 504230, "Celeste", "Celeste"), Some(home));
        assert_eq!(
            paths.userdata,
            [
                root.join("userdata/111/504230"),
                root.join("userdata/222/504230")
            ]
        );
        assert_eq!(
            paths.native_config,
            [
                home.join(".config/unity3d/Maddy Makes Games/celeste"),
                home.join(".local/share/Celeste"),
            ],
            "exact name only, at most one level down, never inside Steam"
        );
        assert_eq!(paths.all().len(), 5);
        assert_eq!(paths.all()[0], paths.install_dir);
    }

    #[test]
    fn matches_by_install_folder_name_and_skips_short_names() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let home = tmp.path();
        let root = home.join(".local/share/Steam");
        fs::create_dir_all(home.join(".config/StickFightTheGame")).expect("mkdir");
        fs::create_dir_all(home.join(".config/Ib")).expect("mkdir");

        let g = game(&root, 674940, "Stick Fight: The Game", "StickFightTheGame");
        assert_eq!(
            GamePaths::for_game_in(&g, Some(home)).native_config,
            [home.join(".config/StickFightTheGame")]
        );
        let short = game(&root, 1, "Ib", "Ib");
        assert!(GamePaths::for_game_in(&short, Some(home)).native_config.is_empty());
        assert!(GamePaths::for_game_in(&g, None).native_config.is_empty());
    }
}
