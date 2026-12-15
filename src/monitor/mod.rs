//! Monitor mode: record a play session with MangoHud, then summarise the
//! log so the agent can propose the next round of changes.
//!
//! Logging is switched on per game through its Steam launch options, which
//! is the only place that reaches a game Steam starts. The app adds one
//! environment variable (and the `mangohud` wrapper if it is not already
//! there) and removes exactly that again when logging is turned off.

mod log;

use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

#[cfg(test)]
pub use log::parse;
pub use log::Stats;

use crate::backup::Change;
use crate::{fmt, paths};

/// Larger logs are refused rather than read into memory.
/// A guard against a file that is not a session log at all. A long session
/// at a high frame rate writes about 75 MB an hour.
const MAX_LOG_BYTES: u64 = 2 * 1024 * 1024 * 1024;

/// How the app's own logging variable starts. `read_cfg` keeps the user's
/// MangoHud config file in effect alongside the logging options.
const TOKEN_START: &str = "MANGOHUD_CONFIG=read_cfg,";
const WRAPPED: &str = "mangohud %command%";

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum MonitorError {
    #[error("could not find a data directory (is HOME set?)")]
    NoDataDir,
    #[error("the log folder {0} has characters that are not safe in launch options")]
    UnsafePath(String),
    #[error(
        "the launch options already set MANGOHUD_CONFIG. Add \
         `output_folder=<folder>,autostart_log=1` to it yourself, or remove it first."
    )]
    OwnConfig,
    #[error("{path}: {message}")]
    Read { path: String, message: String },
    #[error("the log is larger than {} MB", MAX_LOG_BYTES / 1024 / 1024)]
    TooLarge,
    #[error("this is not a MangoHud log (no column header found)")]
    NotALog,
    #[error("the log has no samples")]
    Empty,
}

/// Where MangoHud writes the logs for one game.
pub fn log_dir(appid: u32) -> Result<PathBuf, MonitorError> {
    Ok(paths::data_dir()
        .ok_or(MonitorError::NoDataDir)?
        .join("mangohud")
        .join(appid.to_string()))
}

/// The app's logging variable in `options`, if it is there.
fn find_token(options: &str) -> Option<&str> {
    options.split_whitespace().find(|word| {
        word.starts_with(TOKEN_START)
            && word.contains("output_folder=")
            && word.contains("autostart_log=1")
    })
}

/// Whether these launch options have the app's logging switched on.
pub fn is_enabled(options: &str) -> bool {
    find_token(options).is_some()
}

/// MangoHud's option that keeps its overlay off the screen. Logging goes on.
const NO_DISPLAY: &str = "no_display";

/// Is the overlay hidden while the app records?
pub fn hud_hidden(options: &str) -> bool {
    find_token(options).is_some_and(|token| token.split(',').any(|part| part == NO_DISPLAY))
}

/// Launch options with the overlay shown or hidden while recording. Without
/// the app's logging in them there is nothing to change.
pub fn set_hud(options: &str, show: bool) -> String {
    let Some(token) = find_token(options) else {
        return options.to_owned();
    };
    let mut parts: Vec<&str> = token.split(',').filter(|part| *part != NO_DISPLAY).collect();
    if !show {
        parts.push(NO_DISPLAY);
    }
    options.replacen(token, &parts.join(","), 1)
}

/// Launch options with logging into `dir` added. Everything already there
/// is kept.
pub fn enable(options: &str, dir: &Path) -> Result<String, MonitorError> {
    enable_new(options, dir).map(|new| set_hud(&new, !hud_hidden(options)))
}

fn enable_new(options: &str, dir: &Path) -> Result<String, MonitorError> {
    let options = disable(options);
    let words = || options.split_whitespace();
    if words().any(|w| w.starts_with("MANGOHUD_CONFIG=")) {
        return Err(MonitorError::OwnConfig);
    }
    let folder = dir.display().to_string();
    // The value goes into a shell command line unquoted.
    let safe = |c: char| c.is_ascii_alphanumeric() || "/._-+".contains(c);
    if !folder.starts_with('/') || !folder.chars().all(safe) {
        return Err(MonitorError::UnsafePath(folder));
    }
    let rest = options.trim();
    // The order of the two options records whether the `mangohud` wrapper
    // is the user's own, so `disable` knows whether to take it out again.
    if words().any(|w| w == "mangohud") {
        return Ok(format!("{TOKEN_START}autostart_log=1,output_folder={folder} {rest}"));
    }
    let body = if rest.contains("%command%") {
        rest.replacen("%command%", WRAPPED, 1)
    } else if rest.is_empty() {
        WRAPPED.to_owned()
    } else {
        format!("{WRAPPED} {rest}")
    };
    Ok(format!("{TOKEN_START}output_folder={folder},autostart_log=1 {body}"))
}

/// Launch options with the app's logging taken out again.
pub fn disable(options: &str) -> String {
    let Some(token) = find_token(options) else {
        return options.to_owned();
    };
    let added_wrapper = token.starts_with(&format!("{TOKEN_START}output_folder="));
    // `token` is a slice of `options`, so the search cannot fail.
    let start = options.find(token).unwrap_or(0);
    let mut rest = format!(
        "{}{}",
        &options[..start],
        options[start + token.len()..].trim_start()
    )
    .trim()
    .to_owned();
    if added_wrapper {
        rest = rest.replacen(WRAPPED, "%command%", 1);
    }
    if rest == "%command%" {
        rest.clear();
    }
    rest
}

/// One recorded session on disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogFile {
    pub path: PathBuf,
    /// Seconds since the epoch.
    pub modified: u64,
    pub bytes: u64,
}

/// The logs in `dir`, newest first. A missing folder is simply empty.
pub fn logs(dir: &Path) -> Vec<LogFile> {
    let mut found: Vec<LogFile> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            // MangoHud also writes a one-line summary file; skip it.
            if !name.ends_with(".csv") || name.ends_with("_summary.csv") {
                return None;
            }
            // Not following symlinks: only real files MangoHud wrote here.
            let meta = entry.metadata().ok().filter(fs::Metadata::is_file)?;
            let modified = meta.modified().ok()?.duration_since(UNIX_EPOCH).ok()?.as_secs();
            Some(LogFile {
                path: entry.path(),
                modified,
                bytes: meta.len(),
            })
        })
        .collect();
    found.sort_by(|a, b| b.modified.cmp(&a.modified).then_with(|| b.path.cmp(&a.path)));
    found
}

/// Read and summarise one log.
pub fn read_stats(file: &LogFile) -> Result<Stats, MonitorError> {
    if file.bytes > MAX_LOG_BYTES {
        return Err(MonitorError::TooLarge);
    }
    let opened = fs::File::open(&file.path).map_err(|e| MonitorError::Read {
        path: file.path.display().to_string(),
        message: e.to_string(),
    })?;
    // A game that crashed can leave a torn last line; the parser skips it.
    log::parse_reader(std::io::BufReader::with_capacity(1 << 20, opened))
}

/// What the agent is told about a recorded session.
pub struct Session<'a> {
    pub stats: &'a Stats,
    /// When the log was last written, seconds since the epoch.
    pub recorded_at: u64,
    pub launch_options: Option<&'a str>,
    /// The Proton build's name, or `None` for Steam's default.
    pub proton: Option<&'a str>,
    /// Every change this app made to the game, including undone ones.
    pub changes: &'a [&'a Change],
    /// The game's other recorded sessions.
    pub others: &'a [Past<'a>],
}

/// Another recorded session of the same game.
pub struct Past<'a> {
    /// When the log was last written, seconds since the epoch.
    pub recorded_at: u64,
    pub stats: &'a Stats,
}

fn describe(stats: &Stats) -> String {
    let mut text = format!(
        "{} long, {:.0} fps average, 1% low {:.0}, 0.1% low {:.0}",
        fmt::elapsed(stats.duration_s as u64),
        stats.fps_avg,
        stats.fps_low_1,
        stats.fps_low_01
    );
    if let Some(gpu) = stats.gpu_load_avg {
        let _ = write!(text, ", GPU {gpu:.0}%");
    }
    if let Some(cpu) = stats.cpu_load_avg {
        let _ = write!(text, ", CPU {cpu:.0}%");
    }
    text
}

/// Sessions and changes in the order they happened, so the effect of each
/// round can be read off. Empty when there is nothing but this session.
fn history(session: &Session) -> String {
    // (when, order within the same second, text)
    let mut events: Vec<(u64, u8, String)> = Vec::new();
    for past in session.others {
        events.push((past.recorded_at, 1, format!("session: {}", describe(past.stats))));
    }
    for change in session.changes {
        let old = change.old_value.as_deref().unwrap_or("(not set)");
        events.push((
            change.applied_at,
            0,
            format!("applied: {}: {old} -> {}", change.key, change.new_value),
        ));
        if let Some(undone_at) = change.undone_at {
            events.push((undone_at, 0, format!("undone by the user: {}: back to {old}", change.key)));
        }
    }
    if events.is_empty() {
        return String::new();
    }
    events.push((
        session.recorded_at,
        1,
        format!("session: {} <- THE SESSION MEASURED ABOVE", describe(session.stats)),
    ));
    events.sort();
    let mut out = String::from(
        "### History of this game, oldest first\nEarlier recorded sessions and what the app \
         changed between them. A session reflects the changes listed before it.\n",
    );
    for (when, _, text) in events {
        let _ = writeln!(out, "- {} {text}", fmt::date_time(when));
    }
    out.push('\n');
    out
}

/// The measurements and the settings they were taken with, as prompt text.
pub fn report(session: &Session) -> String {
    let mut out = String::new();
    let stats = serde_json::to_string_pretty(session.stats).unwrap_or_else(|_| "{}".to_owned());
    let _ = writeln!(out, "### Measurements (MangoHud)\n```json\n{stats}\n```");
    out.push_str(
        "fps_low_1 and fps_low_01 are the frame rates of the slowest 1% and 0.1% of frames. \
         Loads are percentages; gpu_busy_share is the share of the session with GPU load at \
         95% or more. Temperatures are in °C, memory in GB, power in watts. \"timeline\" \
         splits the session into equal parts. The session includes menus and loading \
         screens.\n\n",
    );
    out.push_str(&history(session));
    let _ = writeln!(out, "### Settings during the session");
    let launch = session.launch_options.map(disable).filter(|o| !o.is_empty());
    let _ = writeln!(
        out,
        "- Steam launch options: {}",
        launch.as_deref().map_or("none".to_owned(), |o| format!("`{o}`"))
    );
    let _ = writeln!(out, "- Proton build: {}", session.proton.unwrap_or("Steam's default"));
    let active: Vec<&&Change> = session.changes.iter().filter(|c| c.is_active()).collect();
    if active.is_empty() {
        let _ = writeln!(out, "- Config changes applied by the app: none");
    } else {
        let _ = writeln!(out, "- Changes applied by the app and still in effect:");
        for change in active {
            let _ = writeln!(
                out,
                "  - {}: {} -> {} ({}){}",
                change.key,
                change.old_value.as_deref().unwrap_or("(not set)"),
                change.new_value,
                change.file.display(),
                if change.applied_at > session.recorded_at {
                    " [applied AFTER this session, so not measured yet]"
                } else {
                    ""
                }
            );
        }
    }
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_overlay_can_be_hidden_while_logging_stays_on() {
        let on = enable("gamemoderun %command%", Path::new("/d/7")).expect("enable");
        assert!(!hud_hidden(&on));
        let hidden = set_hud(&on, false);
        assert_eq!(
            hidden,
            "MANGOHUD_CONFIG=read_cfg,output_folder=/d/7,autostart_log=1,no_display gamemoderun mangohud %command%"
        );
        assert!(is_enabled(&hidden) && hud_hidden(&hidden));
        // Hiding twice changes nothing; showing puts the line back.
        assert_eq!(set_hud(&hidden, false), hidden);
        assert_eq!(set_hud(&hidden, true), on);
        // Switching recording on again keeps the choice; off removes it all.
        assert_eq!(enable(&hidden, Path::new("/d/7")).as_deref(), Ok(hidden.as_str()));
        assert_eq!(disable(&hidden), "gamemoderun %command%");
        // Without the app's logging there is nothing to hide.
        assert_eq!(set_hud("mangohud %command%", false), "mangohud %command%");
    }

    use super::*;
    use crate::backup::ChangeKind;

    const DIR: &str = "/home/u/.local/share/steam-optimizer/mangohud/7";
    const OURS: &str =
        "MANGOHUD_CONFIG=read_cfg,output_folder=/home/u/.local/share/steam-optimizer/mangohud/7,autostart_log=1";
    const THEIRS: &str =
        "MANGOHUD_CONFIG=read_cfg,autostart_log=1,output_folder=/home/u/.local/share/steam-optimizer/mangohud/7";

    #[test]
    fn enable_adds_logging_and_keeps_what_was_there() {
        let on = |options: &str| enable(options, Path::new(DIR)).expect("enable");
        assert_eq!(on(""), format!("{OURS} mangohud %command%"));
        assert_eq!(on("-novid"), format!("{OURS} mangohud %command% -novid"));
        assert_eq!(
            on("DXVK_ASYNC=1 gamemoderun %command% -novid"),
            format!("{OURS} DXVK_ASYNC=1 gamemoderun mangohud %command% -novid")
        );
        // The wrapper goes next to the game, inside gamescope.
        assert_eq!(
            on("gamescope -f -- %command%"),
            format!("{OURS} gamescope -f -- mangohud %command%")
        );
        // The user's own wrapper is left where it is.
        assert_eq!(on("mangohud %command%"), format!("{THEIRS} mangohud %command%"));
        // Enabling twice changes nothing more.
        assert_eq!(on(&on("gamemoderun %command%")), on("gamemoderun %command%"));
        for options in ["", "-novid", "mangohud %command%"] {
            assert!(!is_enabled(options));
            assert!(is_enabled(&on(options)), "{options:?}");
        }
    }

    #[test]
    fn disable_restores_the_original_options() {
        let dir = Path::new(DIR);
        for original in [
            "",
            "gamemoderun %command%",
            "DXVK_ASYNC=1 gamemoderun %command% -novid",
            "mangohud %command%",
            "mangohud gamemoderun %command% -fullscreen",
            "gamescope -f -- %command%",
        ] {
            let on = enable(original, dir).expect("enable");
            assert_eq!(disable(&on), original, "{original:?}");
        }
        // Bare game arguments come back in the equivalent explicit form.
        assert_eq!(disable(&enable("-novid", dir).expect("enable")), "%command% -novid");
        // Options the app did not touch are returned as they are.
        assert_eq!(disable("  -novid  "), "  -novid  ");
        assert_eq!(disable("MANGOHUD_CONFIG=fps_only mangohud %command%"), "MANGOHUD_CONFIG=fps_only mangohud %command%");
    }

    #[test]
    fn enable_refuses_what_it_cannot_do_safely() {
        assert_eq!(
            enable("MANGOHUD_CONFIG=fps_only mangohud %command%", Path::new(DIR)),
            Err(MonitorError::OwnConfig)
        );
        for bad in ["/home/u/my logs", "/home/u/$(id)", "/home/u/a;b", "relative/dir", "/home/u/a,b"] {
            assert!(
                matches!(enable("", Path::new(bad)), Err(MonitorError::UnsafePath(_))),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn lists_logs_newest_first_and_skips_summaries() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let dir = tmp.path();
        assert!(logs(&dir.join("missing")).is_empty());
        for name in ["game_2026-01-01_10-00-00.csv", "game_2026-01-02_10-00-00.csv"] {
            fs::write(dir.join(name), "x").expect("write");
        }
        fs::write(dir.join("game_2026-01-02_10-00-00_summary.csv"), "x").expect("write");
        fs::write(dir.join("notes.txt"), "x").expect("write");
        fs::create_dir(dir.join("folder.csv")).expect("mkdir");
        std::os::unix::fs::symlink("/etc/passwd", dir.join("link.csv")).expect("symlink");
        let names: Vec<String> = logs(dir)
            .iter()
            .map(|l| l.path.file_name().expect("name").to_string_lossy().into_owned())
            .collect();
        // Same modification second, so the name decides: newest date first.
        assert_eq!(names, ["game_2026-01-02_10-00-00.csv", "game_2026-01-01_10-00-00.csv"]);

        let big = LogFile { path: dir.join("x.csv"), modified: 0, bytes: MAX_LOG_BYTES + 1 };
        assert_eq!(read_stats(&big), Err(MonitorError::TooLarge));
        let missing = LogFile { path: dir.join("x.csv"), modified: 0, bytes: 1 };
        assert!(matches!(read_stats(&missing), Err(MonitorError::Read { .. })));
    }

    #[test]
    fn report_describes_the_session_and_its_settings() {
        let stats = parse(log::tests::SAMPLE).expect("parse");
        let change = |applied_at| Change {
            id: 1,
            kind: ChangeKind::File,
            appid: 7,
            applied_at,
            file: "/game/settings.ini".into(),
            key: "Shadows".into(),
            old_value: Some("3".into()),
            new_value: "1".into(),
            match_text: String::new(),
            replace_text: String::new(),
            backup: None,
            undone_at: None,
        };
        let (before, after) = (change(50), change(150));
        let options = format!("{OURS} gamemoderun mangohud %command%");
        let text = report(&Session {
            stats: &stats,
            recorded_at: 100,
            launch_options: Some(&options),
            proton: Some("Proton 11.0"),
            changes: &[&before, &after],
            others: &[],
        });
        assert!(text.contains("\"fps_avg\""));
        // The app's own logging is not reported as one of the user's options.
        assert!(text.contains("- Steam launch options: `gamemoderun %command%`"), "{text}");
        assert!(!text.contains("MANGOHUD_CONFIG"));
        assert!(text.contains("- Proton build: Proton 11.0"));
        assert!(text.contains("  - Shadows: 3 -> 1 (/game/settings.ini)\n"));
        assert!(text.contains("(/game/settings.ini) [applied AFTER this session"));

        let bare = report(&Session {
            stats: &stats,
            recorded_at: 100,
            launch_options: Some(OURS),
            proton: None,
            changes: &[],
            others: &[],
        });
        assert!(bare.contains("- Steam launch options: none"));
        assert!(bare.contains("- Proton build: Steam's default"));
        assert!(bare.contains("applied by the app: none"));
        // Nothing but this session: no history section.
        assert!(!bare.contains("History of this game"));
    }

    #[test]
    fn report_lists_earlier_sessions_and_changes_in_order() {
        let stats = parse(log::tests::SAMPLE).expect("parse");
        let change = |id, key: &str, applied_at, undone_at| Change {
            id,
            kind: ChangeKind::File,
            appid: 7,
            applied_at,
            file: "/game/settings.ini".into(),
            key: key.into(),
            old_value: Some("High".into()),
            new_value: "Low".into(),
            match_text: String::new(),
            replace_text: String::new(),
            backup: None,
            undone_at,
        };
        let kept = change(1, "Shadows", 200, None);
        let reverted = change(2, "Textures", 200, Some(400));
        let text = report(&Session {
            stats: &stats,
            recorded_at: 500,
            launch_options: None,
            proton: None,
            changes: &[&kept, &reverted],
            others: &[
                Past { recorded_at: 300, stats: &stats },
                Past { recorded_at: 100, stats: &stats },
            ],
        });
        let lines: Vec<&str> = text
            .lines()
            .skip_while(|l| !l.starts_with("### History"))
            .filter(|l| l.starts_with("- "))
            .take(6)
            .map(|l| l.split_once(" UTC ").expect("date").1)
            .collect();
        assert_eq!(
            lines,
            [
                "session: 0:04 long, 1 fps average, 1% low 1, 0.1% low 1, GPU 74%, CPU 11%",
                "applied: Shadows: High -> Low",
                "applied: Textures: High -> Low",
                "session: 0:04 long, 1 fps average, 1% low 1, 0.1% low 1, GPU 74%, CPU 11%",
                "undone by the user: Textures: back to High",
                "session: 0:04 long, 1 fps average, 1% low 1, 0.1% low 1, GPU 74%, CPU 11% <- THE SESSION MEASURED ABOVE",
            ]
        );
        // Only the change still in effect is listed under the settings.
        let settings = text.split("### Settings during the session").nth(1).expect("settings");
        assert!(settings.contains("Shadows") && !settings.contains("Textures"));
    }
}
