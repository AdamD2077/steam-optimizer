//! Games installed through Heroic Games Launcher: Epic, GOG and Amazon.
//!
//! Heroic keeps plain JSON files under its config folder; this module only
//! reads them. Games added to Heroic by hand are left out: their folder can
//! be any folder on the disk, so it cannot be treated as the game's own.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde::Deserialize;
use sha2::{Digest, Sha256};

use crate::paths;
use crate::steam::{Cover, Game};

pub const FLATPAK_ID: &str = "com.heroicgameslauncher.hgl";
/// Heroic asks the store for covers at this size and caches them under the
/// SHA-256 of the full address.
const COVER_QUERY: &str = "?h=400&resize=1&w=300";
/// The largest JSON file read (the Epic library list runs to several MB).
const MAX_JSON: u64 = 64 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Store {
    Epic,
    Gog,
    Amazon,
}

impl Store {
    /// The name Heroic uses for the store's helper program.
    pub fn runner(self) -> &'static str {
        match self {
            Store::Epic => "legendary",
            Store::Gog => "gog",
            Store::Amazon => "nile",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Store::Epic => "Epic",
            Store::Gog => "GOG",
            Store::Amazon => "Amazon",
        }
    }
}

/// What ties a library entry to Heroic.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub store: Store,
    /// The store's own id for the game.
    pub app_name: String,
    pub flatpak: bool,
    /// Heroic's config folder this game was found in.
    pub config_dir: PathBuf,
    /// A Windows game, run through Wine or Proton.
    pub windows: bool,
    /// Minutes played, as Heroic counted them.
    pub minutes: u64,
}

/// Heroic's config folders that exist, and whether each is the Flatpak's.
pub fn config_dirs(home: &Path) -> Vec<(PathBuf, bool)> {
    let native = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute())
        .unwrap_or_else(|| home.join(".config"))
        .join("heroic");
    let flatpak = home.join(".var/app").join(FLATPAK_ID).join("config/heroic");
    [(native, false), (flatpak, true)]
        .into_iter()
        .filter(|(dir, _)| dir.is_dir())
        .collect()
}

/// A number for a Heroic game that no Steam game can have, and that stays
/// the same between runs: everything the app stores is filed by this number.
pub fn id_for(store: Store, app_name: &str) -> u32 {
    // FNV-1a.
    let mut hash: u32 = 0x811C_9DC5;
    for byte in store.runner().bytes().chain(std::iter::once(b':')).chain(app_name.bytes()) {
        hash ^= u32::from(byte);
        hash = hash.wrapping_mul(0x0100_0193);
    }
    hash | 0x8000_0000
}

/// Every installed Heroic game of this user.
pub fn games() -> Vec<Game> {
    paths::home_dir().map(|home| games_in(&home)).unwrap_or_default()
}

pub fn games_in(home: &Path) -> Vec<Game> {
    let mut games: Vec<Game> = Vec::new();
    for (config, flatpak) in config_dirs(home) {
        let found = installed(&config);
        if found.is_empty() {
            continue;
        }
        let details = Details::read(&config, &found);
        for item in found {
            let appid = id_for(item.store, &item.app_name);
            if games.iter().any(|game| game.appid == appid) {
                continue;
            }
            let Some(install_dir) = own_folder(&item.install_path, home) else {
                continue;
            };
            let known = details.library.get(&(item.store, item.app_name.clone()));
            let name = item
                .title
                .clone()
                .or_else(|| known.map(|k| k.title.clone()))
                .filter(|title| !title.trim().is_empty())
                .or_else(|| install_dir.file_name().map(|n| n.to_string_lossy().into_owned()))
                .unwrap_or_else(|| item.app_name.clone());
            let played = details.played.get(&item.app_name);
            games.push(Game {
                appid,
                name,
                size_bytes: item.size_bytes,
                library: install_dir.parent().map(Path::to_owned).unwrap_or_default(),
                // A folder that does not exist: nothing of Steam's is ever
                // found for this game.
                steam_root: config.join("not-steam"),
                last_played: played.map_or(0, |p| p.last),
                compatdata: details.prefix(&item.app_name, home),
                cover: known.and_then(|k| k.art.as_deref()).and_then(|art| cached_cover(&config, art)),
                heroic: Some(Entry {
                    store: item.store,
                    app_name: item.app_name,
                    flatpak,
                    config_dir: config.clone(),
                    windows: item.windows,
                    minutes: played.map_or(0, |p| p.minutes),
                }),
                install_dir,
            });
        }
    }
    games
}

/// One line of a store's "installed" list.
#[derive(Debug, PartialEq, Eq)]
struct Installed {
    store: Store,
    app_name: String,
    title: Option<String>,
    install_path: PathBuf,
    size_bytes: u64,
    windows: bool,
}

fn read_json(path: &Path) -> Option<serde_json::Value> {
    let meta = fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > MAX_JSON {
        return None;
    }
    serde_json::from_slice(&fs::read(path).ok()?).ok()
}

/// Ids end up in a file name and in a link, so only plain ones are taken.
fn safe_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && !id.starts_with('.')
        && id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

fn installed(config: &Path) -> Vec<Installed> {
    use serde_json::Value;
    let text = |value: &Value, key: &str| value.get(key).and_then(Value::as_str).map(str::to_owned);
    let mut out = Vec::new();
    let mut push = |store: Store, id: Option<String>, game: &Value, path: Option<String>, size: u64| {
        if let (Some(app_name), Some(path)) = (id, path) {
            if safe_id(&app_name) {
                // Everything but a Linux build runs through Wine or Proton.
                let windows = !text(game, "platform").is_some_and(|p| p.eq_ignore_ascii_case("linux"));
                out.push(Installed {
                    store,
                    app_name,
                    title: text(game, "title"),
                    install_path: path.into(),
                    size_bytes: size,
                    windows,
                });
            }
        }
    };

    // Epic: an object keyed by the game's id.
    if let Some(Value::Object(map)) = read_json(&config.join("legendaryConfig/legendary/installed.json")) {
        for (id, game) in &map {
            if game.get("is_dlc").and_then(Value::as_bool) == Some(true) {
                continue;
            }
            let size = game.get("install_size").and_then(Value::as_u64).unwrap_or(0);
            push(Store::Epic, Some(id.clone()), game, text(game, "install_path"), size);
        }
    }
    // GOG: {"installed": [...]}; titles are in the library list.
    if let Some(list) = read_json(&config.join("gog_store/installed.json")) {
        for game in list.get("installed").and_then(Value::as_array).into_iter().flatten() {
            if game.get("is_dlc").and_then(Value::as_bool) == Some(true) {
                continue;
            }
            push(Store::Gog, text(game, "appName"), game, text(game, "install_path"), 0);
        }
    }
    // Amazon: a plain list.
    if let Some(Value::Array(list)) = read_json(&config.join("nile_config/nile/installed.json")) {
        for game in &list {
            let size = game.get("size").and_then(Value::as_u64).unwrap_or(0);
            push(Store::Amazon, text(game, "id"), game, text(game, "path"), size);
        }
    }
    out
}

/// The install folder, if it can be treated as belonging to one game: it
/// must exist and must not be the home folder or anything above it.
fn own_folder(path: &Path, home: &Path) -> Option<PathBuf> {
    if !path.is_absolute() {
        return None;
    }
    let real = fs::canonicalize(path).ok()?;
    let home = fs::canonicalize(home).unwrap_or_else(|_| home.to_owned());
    (real.is_dir() && !home.starts_with(&real) && real.components().count() > 2).then_some(real)
}

#[derive(Debug, Deserialize)]
struct LibraryGame {
    app_name: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    art_square: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct LibraryFile {
    #[serde(default, alias = "games")]
    library: Vec<LibraryGame>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Known {
    title: String,
    art: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Played {
    last: u64,
    minutes: u64,
}

/// What Heroic's other files say about the installed games.
#[derive(Debug, Default)]
struct Details {
    library: BTreeMap<(Store, String), Known>,
    played: BTreeMap<String, Played>,
    /// Wine prefix per game, from the game's own settings file.
    prefixes: BTreeMap<String, PathBuf>,
    /// The prefix Heroic falls back to; shared, so never a game's own.
    shared_prefix: Option<PathBuf>,
}

impl Details {
    fn read(config: &Path, installed: &[Installed]) -> Self {
        let mut out = Self::default();
        for (store, file) in [
            (Store::Epic, "legendary_library.json"),
            (Store::Gog, "gog_library.json"),
            (Store::Amazon, "nile_library.json"),
        ] {
            if !installed.iter().any(|item| item.store == store) {
                continue;
            }
            let path = config.join("store_cache").join(file);
            let Some(list) = fs::metadata(&path)
                .ok()
                .filter(|meta| meta.len() <= MAX_JSON)
                .and_then(|_| fs::read(&path).ok())
                .and_then(|bytes| serde_json::from_slice::<LibraryFile>(&bytes).ok())
            else {
                continue;
            };
            for game in list.library {
                if installed.iter().any(|item| item.store == store && item.app_name == game.app_name) {
                    out.library.insert((store, game.app_name), Known { title: game.title, art: game.art_square });
                }
            }
        }

        if let Some(serde_json::Value::Object(map)) = read_json(&config.join("store/timestamp.json")) {
            for (id, entry) in map {
                let last = entry.get("lastPlayed").and_then(|v| v.as_str()).and_then(unix_from_iso);
                let minutes = entry.get("totalPlayed").and_then(serde_json::Value::as_u64);
                out.played.insert(id, Played { last: last.unwrap_or(0), minutes: minutes.unwrap_or(0) });
            }
        }

        let prefix_of = |value: &serde_json::Value| {
            value.get("winePrefix").and_then(|v| v.as_str()).filter(|p| !p.is_empty()).map(PathBuf::from)
        };
        out.shared_prefix = read_json(&config.join("config.json"))
            .and_then(|settings| settings.get("defaultSettings").and_then(prefix_of));
        for item in installed {
            let file = config.join("GamesConfig").join(format!("{}.json", item.app_name));
            if let Some(prefix) = read_json(&file).and_then(|v| v.get(&item.app_name).and_then(prefix_of)) {
                out.prefixes.insert(item.app_name.clone(), prefix);
            }
        }
        out
    }

    /// The game's Wine prefix, only when it is this game's alone: a prefix
    /// shared with other games would hand their files to the agent too.
    fn prefix(&self, app_name: &str, home: &Path) -> Option<PathBuf> {
        let prefix = self.prefixes.get(app_name)?;
        let shared = self.shared_prefix.as_ref() == Some(prefix)
            || self.prefixes.iter().any(|(other, path)| other != app_name && path == prefix)
            || *prefix == home.join(".wine");
        if shared {
            return None;
        }
        own_folder(prefix, home)
    }
}

/// The cover Heroic already downloaded, if it did.
fn cached_cover(config: &Path, art: &str) -> Option<Cover> {
    let name: String = Sha256::digest(format!("{art}{COVER_QUERY}").as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let path = config.join("images-cache").join(name);
    path.is_file().then_some(Cover { path, portrait: true })
}

/// Seconds since 1970 for a time like `2026-12-14T16:02:11.123Z`.
fn unix_from_iso(text: &str) -> Option<u64> {
    let number = |range: std::ops::Range<usize>| text.get(range)?.parse::<i64>().ok();
    let (year, month, day) = (number(0..4)?, number(5..7)?, number(8..10)?);
    let (hour, minute, second) = (number(11..13)?, number(14..16)?, number(17..19)?);
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    // Days since 1970-01-01 (Howard Hinnant's civil-date arithmetic).
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let doy = (153 * (if month > 2 { month - 3 } else { month + 9 }) + 2) / 5 + day - 1;
    let days = era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468;
    u64::try_from(days * 86_400 + hour * 3600 + minute * 60 + second).ok()
}

/// Ask Heroic to start a game (starting Heroic first if it is closed).
pub fn launch(entry: &Entry) -> std::io::Result<()> {
    let link = format!("heroic://launch?appName={}&runner={}", entry.app_name, entry.store.runner());
    let mut command = if entry.flatpak {
        let mut c = Command::new("flatpak");
        c.args(["run", FLATPAK_ID]);
        c
    } else if let Some(program) = paths::which("heroic") {
        Command::new(program)
    } else {
        Command::new("xdg-open")
    };
    use std::os::unix::process::CommandExt;
    command
        .arg(link)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        // Its own process group, so closing this app does not close Heroic.
        .process_group(0)
        .spawn()
        .map(drop)
}

/// Is a program from this folder running for this user? Heroic marks its
/// games with nothing as handy as Steam's `SteamAppId`, so this looks at
/// where each process runs and what it was started with.
pub fn is_running(install_dir: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::MetadataExt;
    let Ok(my_uid) = fs::metadata("/proc/self").map(|m| m.uid()) else {
        return false;
    };
    let wanted = install_dir.as_os_str().as_bytes();
    if wanted.len() < 4 {
        return false;
    }
    // Wine programs are often started by their Windows path (Z:\home\...).
    let windows: Vec<u8> = wanted.iter().map(|b| if *b == b'/' { b'\\' } else { *b }).collect();
    let contains = |hay: &[u8], needle: &[u8]| hay.windows(needle.len()).any(|w| w == needle);
    fs::read_dir("/proc")
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().bytes().all(|b| b.is_ascii_digit()))
        .filter(|e| e.metadata().map(|m| m.uid()).ok() == Some(my_uid))
        .any(|e| {
            fs::read_link(e.path().join("cwd")).is_ok_and(|cwd| cwd.starts_with(install_dir))
                || fs::read(e.path().join("cmdline"))
                    .is_ok_and(|cmd| contains(&cmd, wanted) || contains(&cmd, &windows))
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: &Path, text: &str) {
        fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        fs::write(path, text).expect("write");
    }

    /// A home folder with a native Heroic holding one Epic and one GOG game.
    fn home() -> tempfile::TempDir {
        let tmp = tempfile::tempdir().expect("tempdir");
        let home = tmp.path();
        let config = home.join(".config/heroic");
        let games = home.join("Games");
        for dir in ["Alpha", "Beta", "Prefixes/Alpha", "Prefixes/shared"] {
            fs::create_dir_all(games.join(dir)).expect("mkdir");
        }
        let g = games.display();
        write(
            &config.join("legendaryConfig/legendary/installed.json"),
            &format!(
                r#"{{"alpha1": {{"app_name": "alpha1", "title": "Alpha", "install_path": "{g}/Alpha",
                    "install_size": 1234, "is_dlc": false}},
                   "alpha1-dlc": {{"title": "Alpha DLC", "install_path": "{g}/Alpha", "is_dlc": true}},
                   "../evil": {{"title": "Evil", "install_path": "{g}/Alpha"}},
                   "gone": {{"title": "Gone", "install_path": "{g}/Missing"}},
                   "greedy": {{"title": "Greedy", "install_path": "{}"}}}}"#,
                home.display()
            ),
        );
        write(
            &config.join("gog_store/installed.json"),
            &format!(r#"{{"installed": [{{"appName": "1207", "install_path": "{g}/Beta", "platform": "windows"}}]}}"#),
        );
        write(
            &config.join("store_cache/gog_library.json"),
            r#"{"games": [{"app_name": "1207", "title": "Beta Quest", "art_square": "https://example.com/b.jpg"},
                          {"app_name": "9", "title": "Not installed"}]}"#,
        );
        write(
            &config.join("store/timestamp.json"),
            r#"{"alpha1": {"firstPlayed": "2026-12-01T10:00:00.000Z", "lastPlayed": "2026-12-14T16:02:11.123Z", "totalPlayed": 95}}"#,
        );
        write(
            &config.join("config.json"),
            &format!(r#"{{"defaultSettings": {{"winePrefix": "{g}/Prefixes/shared"}}}}"#),
        );
        write(
            &config.join("GamesConfig/alpha1.json"),
            &format!(r#"{{"alpha1": {{"winePrefix": "{g}/Prefixes/Alpha"}}, "version": "v0"}}"#),
        );
        write(
            &config.join("GamesConfig/1207.json"),
            &format!(r#"{{"1207": {{"winePrefix": "{g}/Prefixes/shared"}}, "version": "v0"}}"#),
        );
        tmp
    }

    #[test]
    fn finds_installed_games_from_each_store() {
        let tmp = home();
        let home = fs::canonicalize(tmp.path()).expect("canonical");
        let games = games_in(&home);
        let names: Vec<&str> = games.iter().map(|g| g.name.as_str()).collect();
        // DLC, an unsafe id, a missing folder and the home folder are left out.
        assert_eq!(names, ["Alpha", "Beta Quest"]);

        let alpha = &games[0];
        assert_eq!(alpha.install_dir, home.join("Games/Alpha"));
        assert_eq!(alpha.size_bytes, 1234);
        assert_eq!(alpha.compatdata, Some(home.join("Games/Prefixes/Alpha")));
        assert_eq!(alpha.last_played, 1_797_264_131);
        let entry = alpha.heroic.as_ref().expect("heroic");
        assert_eq!((entry.store, entry.app_name.as_str(), entry.flatpak, entry.windows, entry.minutes),
            (Store::Epic, "alpha1", false, true, 95));
        assert!(alpha.appid >= 0x8000_0000);
        assert!(!alpha.steam_root.exists());

        // The shared prefix is never handed out as a game's own.
        assert_eq!(games[1].compatdata, None);
        assert_eq!(games[1].heroic.as_ref().map(|e| e.store), Some(Store::Gog));
    }

    #[test]
    fn ids_are_stable_and_never_a_steam_id() {
        assert_eq!(id_for(Store::Epic, "Fortnite"), id_for(Store::Epic, "Fortnite"));
        assert_ne!(id_for(Store::Epic, "Fortnite"), id_for(Store::Gog, "Fortnite"));
        assert!(id_for(Store::Amazon, "x") & 0x8000_0000 != 0);
    }

    #[test]
    fn cover_comes_from_heroics_cache() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let art = "https://cdn.example.com/cover.jpg";
        assert_eq!(cached_cover(tmp.path(), art), None);
        // sha256("https://cdn.example.com/cover.jpg?h=400&resize=1&w=300")
        let name: String = Sha256::digest(format!("{art}{COVER_QUERY}")).iter().map(|b| format!("{b:02x}")).collect();
        write(&tmp.path().join("images-cache").join(&name), "jpeg");
        assert_eq!(cached_cover(tmp.path(), art).map(|c| c.portrait), Some(true));
    }

    #[test]
    fn reads_iso_times() {
        assert_eq!(unix_from_iso("1970-01-01T00:00:00.000Z"), Some(0));
        assert_eq!(unix_from_iso("2000-03-01T00:00:00Z"), Some(951_868_800));
        assert_eq!(unix_from_iso("yesterday"), None);
    }

    #[test]
    fn only_plain_ids_are_accepted() {
        assert!(safe_id("2a4ea9858dfc4c838604d7539c0f468a"));
        assert!(safe_id("Fortnite"));
        assert!(!safe_id("../x"));
        assert!(!safe_id("a b"));
        assert!(!safe_id("a&runner=x"));
        assert!(!safe_id(""));
    }
}
