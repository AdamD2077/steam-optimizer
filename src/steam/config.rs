//! Reading and writing the two settings that live in Steam's own config:
//! a game's launch options and its Proton build.
//!
//! Steam keeps these in memory and writes its config files when it exits,
//! so a change made while Steam is running is silently lost. Callers must
//! check [`is_running`] first.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime};

use super::vdf::{self, Document, Value};
use super::{read_vdf, RootKind, SteamError, SteamRoot};

/// `userdata/<id>/config/localconfig.vdf` -> launch options.
const LAUNCH_OPTIONS_PATH: [&str; 4] = ["Software", "Valve", "Steam", "apps"];
/// `config/config.vdf` -> Proton build per game.
const COMPAT_MAPPING_PATH: [&str; 4] = ["Software", "Valve", "Steam", "CompatToolMapping"];

/// Is the Steam client running for this user?
pub fn is_running() -> bool {
    use std::os::unix::fs::MetadataExt;
    let Ok(my_uid) = fs::metadata("/proc/self").map(|m| m.uid()) else {
        return false;
    };
    fs::read_dir("/proc")
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().bytes().all(|b| b.is_ascii_digit()))
        .filter(|e| e.metadata().map(|m| m.uid()).ok() == Some(my_uid))
        .any(|e| fs::read_to_string(e.path().join("comm")).is_ok_and(|comm| comm.trim() == "steam"))
}

/// Is this game running? Steam sets `SteamAppId` in the environment of
/// every process of a game it starts, native or Proton.
/// Every Steam game with a running process of this user, by appid.
pub fn running_games() -> std::collections::BTreeSet<u32> {
    use std::os::unix::fs::MetadataExt;
    let Ok(my_uid) = fs::metadata("/proc/self").map(|m| m.uid()) else {
        return Default::default();
    };
    fs::read_dir("/proc")
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().bytes().all(|b| b.is_ascii_digit()))
        .filter(|e| e.metadata().map(|m| m.uid()).ok() == Some(my_uid))
        .filter_map(|e| fs::read(e.path().join("environ")).ok())
        .filter_map(|env| {
            let value = env.split(|b| *b == 0).find_map(|var| var.strip_prefix(b"SteamAppId="))?;
            std::str::from_utf8(value).ok()?.parse::<u32>().ok().filter(|appid| *appid != 0)
        })
        .collect()
}

pub fn is_game_running(appid: u32) -> bool {
    use std::os::unix::fs::MetadataExt;
    let Ok(my_uid) = fs::metadata("/proc/self").map(|m| m.uid()) else {
        return false;
    };
    let wanted = format!("SteamAppId={appid}");
    fs::read_dir("/proc")
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().bytes().all(|b| b.is_ascii_digit()))
        .filter(|e| e.metadata().map(|m| m.uid()).ok() == Some(my_uid))
        .any(|e| {
            fs::read(e.path().join("environ"))
                .is_ok_and(|env| env.split(|b| *b == 0).any(|var| var == wanted.as_bytes()))
        })
}

/// Ask Steam to exit, the same way its own menu does.
pub fn request_shutdown(root: &SteamRoot) -> std::io::Result<()> {
    let mut command = match root.kind {
        RootKind::Flatpak => {
            let mut c = Command::new("flatpak");
            c.args(["run", "com.valvesoftware.Steam", "-shutdown"]);
            c
        }
        RootKind::Native | RootKind::Snap => {
            let mut c = Command::new("steam");
            c.arg("-shutdown");
            c
        }
    };
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(drop)
}

/// Wait for Steam to finish exiting. Returns false on timeout.
pub fn wait_until_closed(timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    while is_running() {
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    // Steam writes its config as the last thing it does; give the files a
    // moment to land before they are read.
    std::thread::sleep(Duration::from_millis(1500));
    true
}

/// Start Steam again, detached from this app.
pub fn start(root: &SteamRoot) -> std::io::Result<()> {
    spawn_steam(root, None)
}

/// Ask Steam to launch a game (starting Steam first if it is closed).
pub fn launch_game(root: &SteamRoot, appid: u32) -> std::io::Result<()> {
    spawn_steam(root, Some(format!("steam://rungameid/{appid}")))
}

fn spawn_steam(root: &SteamRoot, url: Option<String>) -> std::io::Result<()> {
    let mut command = match root.kind {
        RootKind::Flatpak => {
            let mut c = Command::new("flatpak");
            c.args(["run", "com.valvesoftware.Steam"]);
            c
        }
        RootKind::Native | RootKind::Snap => Command::new("steam"),
    };
    command.args(url);
    use std::os::unix::process::CommandExt;
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        // Its own process group, so closing this app does not close Steam.
        .process_group(0)
        .spawn()
        .map(drop)
}

/// A Steam account that has logged in on this machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Account {
    /// The folder name under `userdata` (the 32-bit account id).
    pub id: String,
    /// Display name from `loginusers.vdf`, if known.
    pub name: Option<String>,
    pub localconfig: PathBuf,
    modified: SystemTime,
}

impl Account {
    pub fn label(&self) -> String {
        match &self.name {
            Some(name) => format!("{name} ({})", self.id),
            None => self.id.clone(),
        }
    }
}

/// Accounts with a `localconfig.vdf`, most recently used first.
pub fn accounts(root: &Path) -> Vec<Account> {
    let names = fs::read(root.join("config/loginusers.vdf"))
        .ok()
        .and_then(|bytes| vdf::parse(&String::from_utf8_lossy(&bytes)).ok())
        .map(|doc| login_names(&doc))
        .unwrap_or_default();

    let mut accounts: Vec<Account> = fs::read_dir(root.join("userdata"))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let id = entry.file_name().to_string_lossy().into_owned();
            let localconfig = entry.path().join("config/localconfig.vdf");
            let modified = localconfig.metadata().ok()?.modified().ok()?;
            let name = names.iter().find(|(account, _)| *account == id).map(|(_, n)| n.clone());
            Some(Account {
                id,
                name,
                localconfig,
                modified,
            })
        })
        .collect();
    accounts.sort_by(|a, b| b.modified.cmp(&a.modified).then_with(|| a.id.cmp(&b.id)));
    accounts
}

/// (account id, display name) pairs from `loginusers.vdf`, which is keyed
/// by 64-bit SteamID. The account id is its low 32 bits.
pub fn login_names(doc: &Document) -> Vec<(String, String)> {
    doc.value
        .entries()
        .iter()
        .filter_map(|(steam_id, user)| {
            let account = steam_id.parse::<u64>().ok()? & 0xFFFF_FFFF;
            let name = user.str_at("PersonaName").or_else(|| user.str_at("AccountName"))?;
            Some((account.to_string(), name.to_owned()))
        })
        .collect()
}

pub fn read(path: &Path) -> Result<Document, SteamError> {
    read_vdf(path)
}

/// Write a config file back. The new contents go to a temporary file first
/// and are renamed into place, so Steam never sees a half-written file.
pub fn write(path: &Path, doc: &Document) -> Result<(), SteamError> {
    let io = |source| SteamError::Io {
        path: path.to_owned(),
        source,
    };
    let tmp = path.with_extension("vdf.steam-optimizer-tmp");
    fs::write(&tmp, vdf::to_string(doc)).map_err(io)?;
    if let Ok(meta) = fs::metadata(path) {
        // Keep the original's permissions on the replacement.
        let _ = fs::set_permissions(&tmp, meta.permissions());
    }
    fs::rename(&tmp, path).map_err(io)
}

fn app_block<'a>(doc: &'a Document, path: &[&str], appid: u32) -> Option<&'a Value> {
    doc.value.path(path)?.get(&appid.to_string())
}

fn app_block_mut<'a>(doc: &'a mut Document, path: &[&str], appid: u32) -> Option<&'a mut Value> {
    let mut node = &mut doc.value;
    for key in path {
        node = node.obj_entry(key)?;
    }
    node.obj_entry(&appid.to_string())
}

/// Current launch options from a parsed `localconfig.vdf`.
pub fn launch_options(doc: &Document, appid: u32) -> Option<String> {
    app_block(doc, &LAUNCH_OPTIONS_PATH, appid)?
        .str_at("LaunchOptions")
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

/// Minutes played and the time of the last session (Unix seconds), from a
/// parsed `localconfig.vdf`. Steam updates these when a game exits.
pub fn play_stats(doc: &Document, appid: u32) -> (u64, u64) {
    let Some(app) = app_block(doc, &LAUNCH_OPTIONS_PATH, appid) else {
        return (0, 0);
    };
    let number = |key: &str| app.str_at(key).and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
    (number("Playtime"), number("LastPlayed"))
}

/// Set (or with `None`, clear) a game's launch options. Returns false if
/// the file does not have the expected structure.
pub fn set_launch_options(doc: &mut Document, appid: u32, value: Option<&str>) -> bool {
    let Some(app) = app_block_mut(doc, &LAUNCH_OPTIONS_PATH, appid) else {
        return false;
    };
    app.set("LaunchOptions", Value::Str(value.unwrap_or("").to_owned()));
    true
}

/// The Proton build forced for a game in a parsed `config.vdf`, by its
/// internal name. `None` means Steam's default.
pub fn compat_tool(doc: &Document, appid: u32) -> Option<String> {
    app_block(doc, &COMPAT_MAPPING_PATH, appid)?
        .str_at("name")
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

/// Force a Proton build for a game, or with `None` go back to the default.
pub fn set_compat_tool(doc: &mut Document, appid: u32, internal_name: Option<&str>) -> bool {
    match internal_name {
        Some(name) => {
            let Some(app) = app_block_mut(doc, &COMPAT_MAPPING_PATH, appid) else {
                return false;
            };
            // The same three keys Steam writes when a build is forced in
            // the game's Compatibility settings.
            app.set("name", Value::Str(name.to_owned()));
            app.set("config", Value::Str(String::new()));
            app.set("priority", Value::Str("250".to_owned()));
            true
        }
        None => {
            let mut node = &mut doc.value;
            for key in COMPAT_MAPPING_PATH {
                match node.get_mut(key) {
                    Some(next) => node = next,
                    None => return true, // nothing mapped, nothing to remove
                }
            }
            node.remove(&appid.to_string());
            true
        }
    }
}

/// One of the two per-game settings kept in Steam's config.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Setting {
    /// The full launch options string; `None` clears them.
    LaunchOptions(Option<String>),
    /// A Proton build's internal name; `None` returns to Steam's default.
    Proton(Option<String>),
}

/// Where the settings for one account live.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Files {
    /// `userdata/<id>/config/localconfig.vdf`
    pub localconfig: PathBuf,
    /// `config/config.vdf`
    pub config: PathBuf,
}

impl Files {
    pub fn new(root: &Path, account: &Account) -> Self {
        Self {
            localconfig: account.localconfig.clone(),
            config: root.join("config/config.vdf"),
        }
    }

    pub fn file_for(&self, setting: &Setting) -> &Path {
        match setting {
            Setting::LaunchOptions(_) => &self.localconfig,
            Setting::Proton(_) => &self.config,
        }
    }

    /// Current (launch options, Proton internal name) for a game.
    pub fn current(&self, appid: u32) -> Result<(Option<String>, Option<String>), SteamError> {
        Ok((
            launch_options(&read(&self.localconfig)?, appid),
            compat_tool(&read(&self.config)?, appid),
        ))
    }

    /// Write one setting. Refuses while Steam is running, because Steam
    /// would overwrite the file with its in-memory copy on exit.
    pub fn apply(&self, appid: u32, setting: &Setting) -> Result<(), SteamError> {
        if is_running() {
            return Err(SteamError::Running);
        }
        self.apply_unchecked(appid, setting)
    }

    fn apply_unchecked(&self, appid: u32, setting: &Setting) -> Result<(), SteamError> {
        let path = self.file_for(setting);
        let mut doc = read(path)?;
        let ok = match setting {
            Setting::LaunchOptions(value) => set_launch_options(&mut doc, appid, value.as_deref()),
            Setting::Proton(name) => set_compat_tool(&mut doc, appid, name.as_deref()),
        };
        if !ok {
            return Err(SteamError::Malformed {
                path: path.to_owned(),
            });
        }
        write(path, &doc)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOCALCONFIG: &str = "\"UserLocalConfigStore\"\n{\n\t\"Software\"\n\t{\n\t\t\"Valve\"\n\t\t{\n\t\t\t\"Steam\"\n\t\t\t{\n\t\t\t\t\"apps\"\n\t\t\t\t{\n\t\t\t\t\t\"730\"\n\t\t\t\t\t{\n\t\t\t\t\t\t\"LastPlayed\"\t\t\"1796479682\"\n\t\t\t\t\t\t\"LaunchOptions\"\t\t\"LD_PRELOAD=\\\"$LD_PRELOAD:/x.so\\\" %command%\"\n\t\t\t\t\t}\n\t\t\t\t}\n\t\t\t}\n\t\t}\n\t}\n\t\"friends\"\n\t{\n\t\t\"VoiceReceiveVolume\"\t\t\"0\"\n\t}\n}\n";

    const CONFIG: &str = "\"InstallConfigStore\"\n{\n\t\"Software\"\n\t{\n\t\t\"Valve\"\n\t\t{\n\t\t\t\"Steam\"\n\t\t\t{\n\t\t\t\t\"CompatToolMapping\"\n\t\t\t\t{\n\t\t\t\t\t\"218620\"\n\t\t\t\t\t{\n\t\t\t\t\t\t\"name\"\t\t\"proton_11\"\n\t\t\t\t\t\t\"config\"\t\t\"\"\n\t\t\t\t\t\t\"priority\"\t\t\"250\"\n\t\t\t\t\t}\n\t\t\t\t}\n\t\t\t}\n\t\t}\n\t}\n}\n";

    #[test]
    fn reads_and_sets_launch_options() {
        let mut doc = vdf::parse(LOCALCONFIG).expect("parse");
        assert_eq!(
            launch_options(&doc, 730).as_deref(),
            Some("LD_PRELOAD=\"$LD_PRELOAD:/x.so\" %command%")
        );
        assert_eq!(launch_options(&doc, 440), None);

        assert!(set_launch_options(&mut doc, 730, Some("gamemoderun %command%")));
        assert!(set_launch_options(&mut doc, 440, Some("-novid")));
        let again = vdf::parse(&vdf::to_string(&doc)).expect("reparse");
        assert_eq!(launch_options(&again, 730).as_deref(), Some("gamemoderun %command%"));
        assert_eq!(launch_options(&again, 440).as_deref(), Some("-novid"));
        // Everything else in the file is untouched.
        assert_eq!(
            again.value.path(&["Software", "Valve", "Steam", "apps", "730", "LastPlayed"]).and_then(Value::as_str),
            Some("1796479682")
        );
        assert_eq!(again.value.path(&["friends", "VoiceReceiveVolume"]).and_then(Value::as_str), Some("0"));

        assert!(set_launch_options(&mut doc, 730, None));
        assert_eq!(launch_options(&doc, 730), None);
    }

    #[test]
    fn an_unchanged_file_is_written_back_byte_for_byte() {
        for text in [LOCALCONFIG, CONFIG] {
            let doc = vdf::parse(text).expect("parse");
            assert_eq!(vdf::to_string(&doc), text);
        }
    }

    #[test]
    fn key_case_differences_are_tolerated() {
        // Older Steam versions wrote lower-case keys.
        let mut doc = vdf::parse(r#""UserLocalConfigStore" { "software" { "valve" { "steam" { "Apps" { "10" { "launchoptions" "-old" } } } } } }"#)
            .expect("parse");
        assert_eq!(launch_options(&doc, 10).as_deref(), Some("-old"));
        assert!(set_launch_options(&mut doc, 10, Some("-new")));
        let apps = doc.value.path(&["software", "valve", "steam", "Apps", "10"]).expect("block");
        assert_eq!(apps.entries().len(), 1, "the existing key is reused, not duplicated");
        assert_eq!(launch_options(&doc, 10).as_deref(), Some("-new"));
    }

    #[test]
    fn creates_missing_structure_but_refuses_a_malformed_file() {
        let mut empty = vdf::parse(r#""UserLocalConfigStore" { }"#).expect("parse");
        assert!(set_launch_options(&mut empty, 5, Some("-x")));
        assert_eq!(launch_options(&empty, 5).as_deref(), Some("-x"));

        let mut odd = vdf::parse(r#""UserLocalConfigStore" { "Software" "not a block" }"#).expect("parse");
        assert!(!set_launch_options(&mut odd, 5, Some("-x")));
        assert!(!set_compat_tool(&mut odd, 5, Some("proton_11")));
    }

    #[test]
    fn reads_sets_and_clears_the_proton_build() {
        let mut doc = vdf::parse(CONFIG).expect("parse");
        assert_eq!(compat_tool(&doc, 218620).as_deref(), Some("proton_11"));
        assert_eq!(compat_tool(&doc, 730), None);

        assert!(set_compat_tool(&mut doc, 730, Some("Proton-GE Latest")));
        let block = doc.value.path(&["Software", "Valve", "Steam", "CompatToolMapping", "730"]).expect("block");
        assert_eq!(block.str_at("name"), Some("Proton-GE Latest"));
        assert_eq!(block.str_at("config"), Some(""));
        assert_eq!(block.str_at("priority"), Some("250"));

        assert!(set_compat_tool(&mut doc, 218620, Some("proton_experimental")));
        assert_eq!(compat_tool(&doc, 218620).as_deref(), Some("proton_experimental"));

        assert!(set_compat_tool(&mut doc, 730, None));
        assert_eq!(compat_tool(&doc, 730), None);
        assert!(set_compat_tool(&mut doc, 999, None), "clearing an unmapped game is fine");
        assert_eq!(compat_tool(&doc, 218620).as_deref(), Some("proton_experimental"));
    }

    #[test]
    fn write_replaces_the_file_and_keeps_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().expect("tempdir");
        let path = tmp.path().join("localconfig.vdf");
        fs::write(&path, LOCALCONFIG).expect("write");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).expect("chmod");

        let mut doc = read(&path).expect("read");
        set_launch_options(&mut doc, 730, Some("-novid"));
        write(&path, &doc).expect("write");

        assert_eq!(launch_options(&read(&path).expect("read"), 730).as_deref(), Some("-novid"));
        assert_eq!(fs::metadata(&path).expect("meta").permissions().mode() & 0o777, 0o640);
        assert_eq!(fs::read_dir(tmp.path()).expect("dir").count(), 1, "no temp file left behind");
    }

    #[test]
    fn files_read_and_write_both_settings() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let files = Files {
            localconfig: tmp.path().join("localconfig.vdf"),
            config: tmp.path().join("config.vdf"),
        };
        fs::write(&files.localconfig, LOCALCONFIG).expect("write");
        fs::write(&files.config, CONFIG).expect("write");

        let (launch, proton) = files.current(218620).expect("current");
        assert_eq!((launch, proton.as_deref()), (None, Some("proton_11")));

        // `apply_unchecked` so the test does not depend on whether Steam
        // happens to be running on the machine running the tests.
        files
            .apply_unchecked(218620, &Setting::LaunchOptions(Some("mangohud %command%".into())))
            .expect("launch");
        files
            .apply_unchecked(218620, &Setting::Proton(Some("Proton-GE Latest".into())))
            .expect("proton");
        let (launch, proton) = files.current(218620).expect("current");
        assert_eq!(launch.as_deref(), Some("mangohud %command%"));
        assert_eq!(proton.as_deref(), Some("Proton-GE Latest"));
        // The other game in localconfig is untouched.
        assert!(launch_options(&read(&files.localconfig).expect("read"), 730).is_some());

        files.apply_unchecked(218620, &Setting::Proton(None)).expect("clear");
        assert_eq!(files.current(218620).expect("current").1, None);

        fs::write(&files.config, r#""InstallConfigStore" { "Software" "broken" }"#).expect("write");
        assert!(matches!(
            files.apply_unchecked(1, &Setting::Proton(Some("x".into()))),
            Err(SteamError::Malformed { .. })
        ));
    }

    #[test]
    fn lists_accounts_most_recent_first_with_names() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let root = tmp.path();
        for id in ["111", "222", "0"] {
            fs::create_dir_all(root.join("userdata").join(id).join("config")).expect("mkdir");
        }
        fs::write(root.join("userdata/111/config/localconfig.vdf"), "x").expect("write");
        fs::write(root.join("userdata/222/config/localconfig.vdf"), "x").expect("write");
        let old = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000);
        fs::File::options()
            .write(true)
            .open(root.join("userdata/111/config/localconfig.vdf"))
            .and_then(|f| f.set_modified(old))
            .expect("set mtime");
        fs::create_dir_all(root.join("config")).expect("mkdir");
        // 76561197960265728 is the SteamID64 base; + 222 gives account 222.
        fs::write(
            root.join("config/loginusers.vdf"),
            r#""users" { "76561197960265950" { "AccountName" "login" "PersonaName" "Adam" } }"#,
        )
        .expect("write");

        let found = accounts(root);
        let labels: Vec<String> = found.iter().map(Account::label).collect();
        assert_eq!(labels, ["Adam (222)", "111"], "folder 0 has no localconfig and is skipped");
    }

    /// Checks the writer against this machine's real Steam files without
    /// changing them. Run with `cargo test -- --ignored`.
    #[test]
    #[ignore = "reads the real Steam install"]
    fn round_trips_the_real_steam_config_files() {
        let mut checked = 0;
        for root in crate::steam::find_roots() {
            let mut files = vec![root.path.join("config/config.vdf")];
            files.extend(accounts(&root.path).into_iter().map(|a| a.localconfig));
            for file in files.into_iter().filter(|f| f.is_file()) {
                let original = fs::read_to_string(&file).expect("read");
                let doc = vdf::parse(&original).expect("parse");
                let written = vdf::to_string(&doc);
                if written != original {
                    let line = original
                        .lines()
                        .zip(written.lines())
                        .position(|(a, b)| a != b)
                        .map_or(0, |i| i + 1);
                    panic!("{} differs after a round trip, first at line {line}", file.display());
                }
                checked += 1;
            }
        }
        assert!(checked > 0, "no Steam config files found");
    }
}
