//! What is known about a game that does not start: its launch settings,
//! what the launcher logged about it, and the newest log and crash files
//! in the game's own folders. The text goes to the AI as evidence; it is
//! read here, by the app, so the agent needs no access outside the game's
//! folders for it.

use std::fmt::Write as _;
use std::fs;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use crate::paths;
use crate::steam::{self, Game, GamePaths};

/// How much of the end of a log is read.
const TAIL_BYTES: u64 = 256 * 1024;
/// The longest line passed on; logs can hold megabyte-long lines.
const MAX_LINE: usize = 400;
/// The whole report is kept below this, so it fits in a prompt.
const MAX_REPORT: usize = 40 * 1024;
/// Files and folders looked at while searching a game's folders.
const MAX_VISITED: usize = 40_000;
const MAX_DEPTH: usize = 8;
/// Only logs written this recently say anything about the last start.
const RECENT: Duration = Duration::from_secs(3 * 24 * 3600);
/// How many of the game's own log files are quoted.
const MAX_GAME_LOGS: usize = 4;

/// The last `lines` lines of a file, without reading all of it.
fn tail(path: &Path, lines: usize) -> Option<Vec<String>> {
    let mut file = fs::File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    file.seek(SeekFrom::Start(len.saturating_sub(TAIL_BYTES))).ok()?;
    let mut bytes = Vec::new();
    file.take(TAIL_BYTES).read_to_end(&mut bytes).ok()?;
    let text = String::from_utf8_lossy(&bytes);
    let mut all: Vec<&str> = text.lines().collect();
    // The first line of a cut is usually half a line.
    if len > TAIL_BYTES && !all.is_empty() {
        all.remove(0);
    }
    let start = all.len().saturating_sub(lines);
    Some(all[start..].iter().map(|line| shorten(line)).collect())
}

/// The first `lines` lines of a file: launchers put the command line and
/// the settings they used there.
fn head(path: &Path, lines: usize) -> Vec<String> {
    let mut bytes = Vec::new();
    let read = fs::File::open(path).and_then(|file| file.take(32 * 1024).read_to_end(&mut bytes));
    if read.is_err() {
        return Vec::new();
    }
    String::from_utf8_lossy(&bytes).lines().take(lines).map(shorten).collect()
}

/// Drop what says nothing about a failure: Wine's "fixme" chatter, Steam's
/// controller lines, and a line repeated straight after itself.
fn without_noise(lines: Vec<String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for line in lines {
        let noise = line.contains(":fixme:")
            || line.contains("Local Selection Path")
            || line.contains("Last Resort Path")
            || line.trim().is_empty();
        if !noise && out.last() != Some(&line) {
            out.push(line);
        }
    }
    out
}

/// One line, without control characters and cut to a sensible length.
fn shorten(line: &str) -> String {
    let clean: String = line.chars().filter(|c| !c.is_control() || *c == '\t').collect();
    match clean.char_indices().nth(MAX_LINE) {
        Some((at, _)) => format!("{}…", &clean[..at]),
        None => clean,
    }
}

/// Does a line of one of Steam's logs speak about this game? Steam writes
/// "AppID 730", "appID 730", "gameID 730" and "App ID 730".
fn mentions(line: &str, appid: u32) -> bool {
    let id = appid.to_string();
    let words: Vec<&str> = line.split(|c: char| !c.is_ascii_alphanumeric()).filter(|w| !w.is_empty()).collect();
    words.windows(2).any(|pair| {
        pair[1] == id && matches!(pair[0].to_ascii_lowercase().as_str(), "appid" | "gameid" | "id" | "app")
    })
}

fn age(modified: SystemTime) -> String {
    let seconds = SystemTime::now().duration_since(modified).map(|d| d.as_secs()).unwrap_or(0);
    match seconds {
        0..=119 => "just now".to_owned(),
        120..=7199 => format!("{} minutes ago", seconds / 60),
        7200..=172_799 => format!("{} hours ago", seconds / 3600),
        _ => format!("{} days ago", seconds / 86_400),
    }
}

fn section(out: &mut String, title: &str, lines: &[String]) {
    if lines.is_empty() {
        return;
    }
    let _ = writeln!(out, "### {title}\n```");
    for line in lines {
        let _ = writeln!(out, "{line}");
    }
    out.push_str("```\n\n");
}

/// A file's tail under a heading that says how old the file is.
fn quote(out: &mut String, what: &str, path: &Path, lines: usize) -> bool {
    let Some(all) = tail(path, 4000).map(without_noise).filter(|text| !text.is_empty()) else {
        return false;
    };
    // A long log gets its beginning quoted too: launchers put the command
    // line and the settings they used there.
    const START: usize = 40;
    let whole = fs::metadata(path).is_ok_and(|m| m.len() <= TAIL_BYTES);
    let text: Vec<String> = if all.len() <= lines + START {
        all
    } else {
        let mut text = if whole { all[..START].to_vec() } else { without_noise(head(path, START)) };
        text.push("[…]".to_owned());
        text.extend_from_slice(&all[all.len() - lines..]);
        text
    };
    let when = fs::metadata(path).and_then(|m| m.modified()).map(age).unwrap_or_default();
    section(out, &format!("{what}: {} (written {when})", path.display()), &text);
    true
}

/// Log and crash files found in the game's folders.
#[derive(Default)]
struct Found {
    logs: Vec<(SystemTime, PathBuf)>,
    dumps: Vec<(SystemTime, PathBuf)>,
    visited: usize,
}

fn is_log(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    name.ends_with(".log")
        || (name.ends_with(".txt") && ["crash", "error", "log", "exception"].iter().any(|word| name.contains(word)))
}

fn is_dump(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    name.ends_with(".dmp") || name.ends_with(".mdmp")
}

/// Search `dir` for recent logs and crash dumps. Links are never followed:
/// a Wine prefix links to the whole filesystem.
fn search(dir: &Path, depth: usize, found: &mut Found) {
    if depth > MAX_DEPTH {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        found.visited += 1;
        if found.visited > MAX_VISITED {
            return;
        }
        let Ok(kind) = entry.file_type() else { continue };
        let path = entry.path();
        if kind.is_dir() {
            // Windows itself is not the game.
            if depth == 0 && entry.file_name() == "windows" {
                continue;
            }
            search(&path, depth + 1, found);
        } else if kind.is_file() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            let (log, dump) = (is_log(&name), is_dump(&name));
            if !log && !dump {
                continue;
            }
            let Ok(modified) = entry.metadata().and_then(|m| m.modified()) else { continue };
            if modified.elapsed().is_ok_and(|age| age > RECENT) {
                continue;
            }
            if log {
                found.logs.push((modified, path));
            } else {
                found.dumps.push((modified, path));
            }
        }
    }
}

/// Where Heroic keeps what a game printed when it was last started.
fn heroic_log(entry: &crate::heroic::Entry, home: &Path) -> PathBuf {
    let state = if entry.flatpak {
        home.join(".var/app").join(crate::heroic::FLATPAK_ID).join(".local/state")
    } else {
        std::env::var_os("XDG_STATE_HOME")
            .map(PathBuf::from)
            .filter(|dir| dir.is_absolute())
            .unwrap_or_else(|| home.join(".local/state"))
    };
    state
        .join("Heroic/logs/games")
        .join(format!("{}_{}", entry.app_name, entry.store.runner()))
        .join("launch.log")
}

/// Everything the app can find out about why `game` does not start.
/// `launch` and `proton` are the game's current settings in its launcher.
pub fn evidence(game: &Game, paths: &GamePaths, launch: Option<&str>, proton: Option<&str>) -> String {
    evidence_in(game, paths, launch, proton, paths::home_dir().as_deref())
}

fn evidence_in(
    game: &Game,
    paths: &GamePaths,
    launch: Option<&str>,
    proton: Option<&str>,
    home: Option<&Path>,
) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "### Current settings");
    let _ = writeln!(out, "- Launch options: {}", launch.filter(|l| !l.is_empty()).unwrap_or("(none)"));
    let _ = writeln!(out, "- Proton build: {}", proton.unwrap_or("(the launcher's default)"));
    match &paths.compatdata {
        Some(prefix) => {
            let made_by = fs::read_to_string(prefix.join("version")).ok();
            let made_by = made_by.as_deref().map(str::trim).filter(|v| !v.is_empty() && v.len() < 80);
            let _ = writeln!(
                out,
                "- Prefix: exists{}",
                made_by.map(|v| format!(", last set up by {v}")).unwrap_or_default()
            );
        }
        None if game.heroic.as_ref().is_some_and(|entry| !entry.windows) => {
            let _ = writeln!(out, "- Prefix: none; the game is a native Linux build");
        }
        None if game.heroic.is_some() => {
            let _ = writeln!(
                out,
                "- Prefix: not the game's own (Heroic's default, or shared with another game), so \
                 it is not among the game's folders"
            );
        }
        None => {
            let _ = writeln!(
                out,
                "- Prefix: none. Either a native Linux build, or a Windows game that has never \
                 got as far as creating one"
            );
        }
    }
    out.push('\n');

    let mut have_log = false;
    match (&game.heroic, home) {
        (Some(entry), Some(home)) => {
            have_log |= quote(&mut out, "Heroic's log of the last start", &heroic_log(entry, home), 160);
        }
        (None, _) => {
            // Written by Proton when PROTON_LOG=1 is in the launch options.
            if let Some(home) = home {
                let log = home.join(format!("steam-{}.log", game.appid));
                have_log |= quote(&mut out, "Proton log", &log, 140);
            }
            let logs = game.steam_root.join("logs");
            for (file, keep) in [("gameprocess_log.txt", 12), ("console_log.txt", 25), ("compat_log.txt", 10)] {
                let lines: Vec<String> = without_noise(tail(&logs.join(file), 4000).unwrap_or_default())
                    .into_iter()
                    .filter(|line| mentions(line, game.appid))
                    .collect();
                let start = lines.len().saturating_sub(keep);
                section(&mut out, &format!("Steam's {file}, lines about this game"), &lines[start..]);
            }
        }
        (Some(_), None) => {}
    }

    // The game's own logs and crash reports.
    let mut found = Found::default();
    let mut roots = vec![paths.install_dir.clone()];
    if let Some(prefix) = &paths.compatdata {
        roots.extend(steam::windows_users(prefix));
    }
    roots.extend(paths.native_config.iter().cloned());
    for root in &roots {
        search(root, 0, &mut found);
    }
    found.logs.sort_by_key(|entry| std::cmp::Reverse(entry.0));
    found.dumps.sort_by_key(|entry| std::cmp::Reverse(entry.0));
    for (_, path) in found.logs.iter().take(MAX_GAME_LOGS) {
        have_log |= quote(&mut out, "Game log", path, 60);
    }
    if !found.dumps.is_empty() {
        let lines: Vec<String> = found
            .dumps
            .iter()
            .take(5)
            .map(|(modified, path)| format!("{} (written {})", path.display(), age(*modified)))
            .collect();
        section(&mut out, &format!("Crash dumps ({} in the last three days)", found.dumps.len()), &lines);
    }
    if !have_log {
        out.push_str(
            "No log of a failed start was found. Steam only keeps a game's output when \
             PROTON_LOG=1 is in its launch options.\n",
        );
    }

    if out.len() > MAX_REPORT {
        let mut at = MAX_REPORT;
        while !out.is_char_boundary(at) {
            at -= 1;
        }
        out.truncate(at);
        out.push_str("\n```\n(cut short)\n");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn game(root: &Path) -> (Game, GamePaths) {
        let install = root.join("steamapps/common/Game");
        fs::create_dir_all(&install).expect("install");
        let game = Game {
            appid: 730,
            name: "Game".to_owned(),
            install_dir: install.clone(),
            size_bytes: 0,
            library: root.to_owned(),
            steam_root: root.to_owned(),
            last_played: 0,
            compatdata: None,
            cover: None,
            heroic: None,
        };
        let paths = GamePaths { install_dir: install, compatdata: None, userdata: Vec::new(), native_config: Vec::new() };
        (game, paths)
    }

    #[test]
    fn steam_log_lines_are_matched_by_the_whole_appid() {
        assert!(mentions("[x] AppID 730 no longer tracking PID 5, exit code -1", 730));
        assert!(mentions("Adding process 5 for gameID 730", 730));
        assert!(mentions("Loaded Config for App ID 730, Controller 0", 730));
        assert!(!mentions("AppID 7300 state changed", 730));
        assert!(!mentions("took 730 ms for AppID 10", 730));
    }

    #[test]
    fn gathers_launcher_lines_and_the_games_own_logs() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let (game, paths) = game(tmp.path());
        fs::create_dir_all(tmp.path().join("logs")).expect("logs");
        fs::write(
            tmp.path().join("logs/gameprocess_log.txt"),
            "[t] AppID 10 started\n[t] AppID 730 no longer tracking PID 9, exit code 53\n",
        )
        .expect("write");
        fs::create_dir_all(paths.install_dir.join("Saved/Logs")).expect("dir");
        fs::write(paths.install_dir.join("Saved/Logs/Game.log"), "Fatal error: device lost\n").expect("write");
        fs::write(paths.install_dir.join("readme.txt"), "not a log").expect("write");
        fs::write(paths.install_dir.join("crash.dmp"), [0u8; 8]).expect("write");
        fs::write(tmp.path().join("steam-730.log"), "err:vulkan:wine_vk_init failed\n").expect("write");

        let text = evidence_in(&game, &paths, Some("gamemoderun %command%"), None, Some(tmp.path()));
        assert!(text.contains("Launch options: gamemoderun %command%"), "{text}");
        assert!(text.contains("exit code 53"));
        assert!(!text.contains("AppID 10 started"));
        assert!(text.contains("Fatal error: device lost"));
        assert!(text.contains("err:vulkan:wine_vk_init failed"));
        assert!(text.contains("crash.dmp"));
        assert!(!text.contains("not a log"));
        assert!(!text.contains("No log of a failed start"));
    }

    #[test]
    fn says_so_when_there_is_no_log_and_never_follows_links() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let (game, paths) = game(tmp.path());
        let outside = tmp.path().join("outside");
        fs::create_dir_all(&outside).expect("dir");
        fs::write(outside.join("secret.log"), "private line\n").expect("write");
        std::os::unix::fs::symlink(&outside, paths.install_dir.join("link")).expect("link");

        let text = evidence_in(&game, &paths, None, None, Some(tmp.path()));
        assert!(text.contains("No log of a failed start was found"), "{text}");
        assert!(!text.contains("private line"));
    }

    #[test]
    fn long_lines_and_control_characters_are_cut() {
        let line = format!("a\u{1b}[31m{}", "x".repeat(1000));
        let short = shorten(&line);
        assert!(!short.contains('\u{1b}'));
        assert!(short.chars().count() <= MAX_LINE + 1);
    }
}
