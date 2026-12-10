//! Spot anti-cheat systems from the files a game ships.
//!
//! Changing a protected game's files or launch options can get it to refuse
//! to start, or in the worst case get an account flagged, so the user is
//! warned before optimizing. Detection is by well-known file and folder
//! names; it can miss a system, so "nothing found" is not a guarantee.

use std::fs;
use std::path::Path;

/// (text that appears in a file or folder name, lowercase; system name)
const MARKERS: &[(&str, &str)] = &[
    ("easyanticheat", "EasyAntiCheat"),
    ("battleye", "BattlEye"),
    ("beservice", "BattlEye"),
    ("beclient", "BattlEye"),
    ("eaanticheat", "EA AntiCheat"),
    ("anticheatexpert", "Anti-Cheat Expert (ACE)"),
    ("gameguard", "nProtect GameGuard"),
    ("xigncode", "XIGNCODE3"),
    ("punkbuster", "PunkBuster"),
    ("pnkbstr", "PunkBuster"),
    ("mhyprot", "HoYoProtect"),
    ("hoyokprotect", "HoYoProtect"),
    ("equ8", "EQU8"),
    ("nprotect", "nProtect GameGuard"),
];

/// Valve Anti-Cheat leaves no files in the game folder, so the common
/// VAC-protected games are listed by appid.
const VAC_APPIDS: &[u32] = &[10, 80, 240, 440, 550, 570, 730, 4000, 1422450];

/// How deep to look. Anti-cheat folders sit near the top of the install.
const MAX_DEPTH: usize = 4;
/// Stop after this many entries so a huge install cannot stall the UI.
const MAX_ENTRIES: usize = 20_000;

/// Names of the anti-cheat systems found, without duplicates.
pub fn detect(install_dir: &Path, appid: u32) -> Vec<String> {
    let mut found: Vec<&'static str> = Vec::new();
    if VAC_APPIDS.contains(&appid) {
        found.push("Valve Anti-Cheat (VAC)");
    }
    let mut budget = MAX_ENTRIES;
    walk(install_dir, 0, &mut budget, &mut found);
    found.into_iter().map(str::to_owned).collect()
}

fn walk(dir: &Path, depth: usize, budget: &mut usize, found: &mut Vec<&'static str>) {
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        if *budget == 0 {
            return;
        }
        *budget -= 1;
        let name = entry.file_name().to_string_lossy().to_lowercase();
        for (marker, system) in MARKERS {
            if name.contains(marker) && !found.contains(system) {
                found.push(system);
            }
        }
        // `file_type` does not follow symlinks, so a link cannot lead the
        // walk out of the game folder or into a loop.
        if depth < MAX_DEPTH && entry.file_type().is_ok_and(|t| t.is_dir()) {
            walk(&entry.path(), depth + 1, budget, found);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn touch(path: &Path) {
        fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        fs::write(path, "").expect("write");
    }

    #[test]
    fn finds_systems_by_file_and_folder_names() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let game = tmp.path();
        touch(&game.join("EasyAntiCheat/EasyAntiCheat_EOS_Setup.exe"));
        touch(&game.join("Game/Binaries/Win64/easyanticheat_x64.so"));
        touch(&game.join("Game/Binaries/Win64/BattlEye/BEService_x64.exe"));
        touch(&game.join("Client/Binaries/Win64/AntiCheatExpert/ACE-Base.dll"));
        let mut found = detect(game, 1);
        found.sort();
        assert_eq!(found, ["Anti-Cheat Expert (ACE)", "BattlEye", "EasyAntiCheat"]);
    }

    #[test]
    fn clean_games_and_missing_folders_report_nothing() {
        let tmp = tempfile::tempdir().expect("tempdir");
        touch(&tmp.path().join("bin/game.exe"));
        touch(&tmp.path().join("settings.ini"));
        assert!(detect(tmp.path(), 1).is_empty());
        assert!(detect(&tmp.path().join("missing"), 1).is_empty());
    }

    #[test]
    fn vac_games_are_known_by_appid() {
        let tmp = tempfile::tempdir().expect("tempdir");
        assert_eq!(detect(tmp.path(), 730), ["Valve Anti-Cheat (VAC)"]);
    }

    #[test]
    fn does_not_look_too_deep_or_follow_links() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let game = tmp.path().join("game");
        touch(&game.join("a/b/c/d/e/f/EasyAntiCheat/x"));
        let elsewhere = tmp.path().join("elsewhere");
        touch(&elsewhere.join("BattlEye/x"));
        std::os::unix::fs::symlink(&elsewhere, game.join("link")).expect("symlink");
        assert!(detect(&game, 1).is_empty());
    }
}
