//! A Heroic game's own settings: `GamesConfig/<id>.json`.
//!
//! Heroic has no launch-options line. It keeps environment variables,
//! wrapper programs, game arguments, GameMode and MangoHud as separate
//! fields. This module shows them as one Steam-style launch options line
//! and writes such a line back into those fields, so the rest of the app
//! handles Steam and Heroic games the same way.
//!
//! Heroic holds a game's settings in memory while it runs and writes the
//! whole file again whenever one of them changes, so nothing is written
//! here while Heroic is running.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{json, Map, Value};

use crate::heroic::{Entry, FLATPAK_ID};
use crate::steam::config::Setting;
use crate::steam::{Game, ProtonBuild};

const COMMAND: &str = "%command%";
const GAMEMODE: &str = "gamemoderun";
const MANGOHUD: &str = "mangohud";
const MAX_BYTES: u64 = 4 * 1024 * 1024;

/// A Proton build Heroic can be pointed at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Build {
    /// The name Heroic shows for it, such as "Proton - GE-Proton10-4".
    pub name: String,
    /// Its `proton` script.
    pub bin: PathBuf,
}

/// The name Heroic gives a Proton build: "Proton - " and the folder name.
pub fn build_name(build: &ProtonBuild) -> Option<String> {
    let folder = build.path.file_name()?.to_string_lossy().into_owned();
    build.path.join("proton").is_file().then(|| format!("Proton - {folder}"))
}

/// Where one game's settings live.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Files {
    /// `GamesConfig/<id>.json`; may not exist yet.
    pub path: PathBuf,
    /// Heroic's own `config.json`, whose values apply where the game's
    /// file says nothing.
    global: PathBuf,
    app_name: String,
    builds: Vec<Build>,
}

impl Files {
    pub fn for_game(game: &Game, proton: &[ProtonBuild]) -> Option<Self> {
        let entry: &Entry = game.heroic.as_ref()?;
        Some(Self::new(&entry.config_dir, &entry.app_name, proton))
    }

    pub fn new(config_dir: &Path, app_name: &str, proton: &[ProtonBuild]) -> Self {
        let mut builds: Vec<Build> = proton
            .iter()
            .filter_map(|build| Some(Build { name: build_name(build)?, bin: build.path.join("proton") }))
            .collect();
        // The builds Heroic downloaded itself.
        let own = config_dir.join("tools/proton");
        for dir in fs::read_dir(&own).into_iter().flatten().flatten().map(|e| e.path()) {
            let bin = dir.join("proton");
            if let (true, Some(folder)) = (bin.is_file(), dir.file_name()) {
                let name = format!("Proton - {}", folder.to_string_lossy());
                if !builds.iter().any(|build| build.name == name) {
                    builds.push(Build { name, bin });
                }
            }
        }
        Self {
            path: config_dir.join("GamesConfig").join(format!("{app_name}.json")),
            global: config_dir.join("config.json"),
            app_name: app_name.to_owned(),
            builds,
        }
    }

    fn read(path: &Path) -> Result<Value, String> {
        let meta = fs::metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
        if !meta.is_file() || meta.len() > MAX_BYTES {
            return Err(format!("{} is not a settings file", path.display()));
        }
        let bytes = fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
        serde_json::from_slice(&bytes).map_err(|e| format!("{}: {e}", path.display()))
    }

    /// The whole file, or an empty one in Heroic's layout if there is none.
    fn document(&self) -> Result<Map<String, Value>, String> {
        if !self.path.exists() {
            let mut doc = Map::new();
            doc.insert(self.app_name.clone(), json!({}));
            doc.insert("version".to_owned(), json!("v0"));
            doc.insert("explicit".to_owned(), json!(true));
            return Ok(doc);
        }
        match Self::read(&self.path)? {
            Value::Object(doc) => Ok(doc),
            _ => Err(format!("{} does not have the structure Heroic writes", self.path.display())),
        }
    }

    /// The game's settings as Heroic sees them: its defaults, with the
    /// game's own values on top.
    fn effective(&self) -> Result<Map<String, Value>, String> {
        let mut settings = match Self::read(&self.global).ok().and_then(|v| v.get("defaultSettings").cloned()) {
            Some(Value::Object(defaults)) => defaults,
            _ => Map::new(),
        };
        if let Some(Value::Object(own)) = self.document()?.remove(&self.app_name) {
            settings.extend(own);
        }
        Ok(settings)
    }

    /// Current (launch options line, Wine or Proton build name).
    pub fn current(&self) -> Result<(Option<String>, Option<String>), String> {
        let settings = self.effective()?;
        let launch = to_launch(&settings);
        let build = settings
            .get("wineVersion")
            .and_then(|wine| wine.get("name"))
            .and_then(Value::as_str)
            .map(str::to_owned);
        Ok(((!launch.is_empty()).then_some(launch), build))
    }

    /// The line as it reads once it has been through Heroic's fields.
    pub fn normalize(launch: &str) -> String {
        let mut settings = Map::new();
        set_launch(&mut settings, launch);
        to_launch(&settings)
    }

    /// Make sure the file exists, so there is something to back up.
    pub fn prepare(&self) -> Result<(), String> {
        if self.path.exists() {
            return Ok(());
        }
        self.write(&self.document()?)
    }

    /// Write one setting. Refuses while Heroic is running.
    pub fn apply(&self, setting: &Setting) -> Result<(), String> {
        refuse_while_running()?;
        self.apply_unchecked(setting)
    }

    fn apply_unchecked(&self, setting: &Setting) -> Result<(), String> {
        self.change(|own| {
            match setting {
                Setting::LaunchOptions(line) => set_launch(own, line.as_deref().unwrap_or_default()),
                Setting::Proton(Some(name)) => {
                    let build = self
                        .builds
                        .iter()
                        .find(|build| build.name == *name)
                        .ok_or_else(|| format!("Heroic has no build named \"{name}\""))?;
                    own.insert(
                        "wineVersion".to_owned(),
                        json!({ "bin": build.bin, "name": build.name, "type": "proton" }),
                    );
                }
                // Back to whatever Heroic uses by default.
                Setting::Proton(None) => {
                    own.remove("wineVersion");
                }
            }
            Ok(())
        })
    }

    /// Put the Wine or Proton build back as a backup of the file has it.
    pub fn restore_build(&self, backup: &Path) -> Result<(), String> {
        refuse_while_running()?;
        self.restore_build_unchecked(backup)
    }

    fn restore_build_unchecked(&self, backup: &Path) -> Result<(), String> {
        let before = Self::read(backup)?
            .get(&self.app_name)
            .and_then(|own| own.get("wineVersion"))
            .cloned();
        self.change(|own| {
            match before {
                Some(wine) => own.insert("wineVersion".to_owned(), wine),
                None => own.remove("wineVersion"),
            };
            Ok(())
        })
    }

    fn change(&self, edit: impl FnOnce(&mut Map<String, Value>) -> Result<(), String>) -> Result<(), String> {
        let mut doc = self.document()?;
        let own = doc.entry(self.app_name.clone()).or_insert_with(|| json!({}));
        let Value::Object(own) = own else {
            return Err(format!("{} does not have the structure Heroic writes", self.path.display()));
        };
        edit(own)?;
        self.write(&doc)
    }

    fn write(&self, doc: &Map<String, Value>) -> Result<(), String> {
        let text = serde_json::to_string_pretty(doc).map_err(|e| e.to_string())?;
        let problem = |e: std::io::Error| format!("{}: {e}", self.path.display());
        if let Some(dir) = self.path.parent() {
            fs::create_dir_all(dir).map_err(problem)?;
        }
        let tmp = self.path.with_extension("json.steam-optimizer-tmp");
        fs::write(&tmp, text).map_err(problem)?;
        fs::rename(&tmp, &self.path).map_err(|e| {
            let _ = fs::remove_file(&tmp);
            problem(e)
        })
    }
}

fn refuse_while_running() -> Result<(), String> {
    if is_running() {
        return Err("Heroic is running. Close Heroic first, or it will overwrite the change.".to_owned());
    }
    Ok(())
}

/// Split a line into words; quotes keep a word together and are dropped.
fn words(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut word = String::new();
    let mut quote: Option<char> = None;
    let mut started = false;
    for c in line.chars() {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => word.push(c),
            None if c == '"' || c == '\'' => {
                quote = Some(c);
                started = true;
            }
            None if c.is_whitespace() => {
                if started || !word.is_empty() {
                    out.push(std::mem::take(&mut word));
                    started = false;
                }
            }
            None => word.push(c),
        }
    }
    if started || !word.is_empty() {
        out.push(word);
    }
    out
}

fn quoted(word: &str) -> String {
    if word.is_empty() || word.chars().any(char::is_whitespace) {
        format!("\"{word}\"")
    } else {
        word.to_owned()
    }
}

/// `NAME=value`, with a name a shell would accept.
fn variable(word: &str) -> Option<(&str, &str)> {
    let (name, value) = word.split_once('=')?;
    let mut chars = name.chars();
    let first = chars.next()?;
    ((first.is_ascii_alphabetic() || first == '_') && chars.all(|c| c.is_ascii_alphanumeric() || c == '_'))
        .then_some((name, value))
}

/// The settings as one launch options line; empty when nothing is set.
fn to_launch(settings: &Map<String, Value>) -> String {
    let text = |value: &Value, key: &str| value.get(key).and_then(Value::as_str).unwrap_or_default().trim().to_owned();
    let list = |key: &str| settings.get(key).and_then(Value::as_array).cloned().unwrap_or_default();
    let on = |key: &str| settings.get(key).and_then(Value::as_bool).unwrap_or(false);

    let mut front: Vec<String> = Vec::new();
    for variable in list("enviromentOptions") {
        let key = text(&variable, "key");
        if !key.is_empty() {
            front.push(format!("{key}={}", quoted(&text(&variable, "value"))));
        }
    }
    if on("useGameMode") {
        front.push(GAMEMODE.to_owned());
    }
    if on("showMangohud") {
        front.push(MANGOHUD.to_owned());
    }
    for wrapper in list("wrapperOptions") {
        let exe = text(&wrapper, "exe");
        if !exe.is_empty() {
            front.push(quoted(&exe));
            front.extend(Some(text(&wrapper, "args")).filter(|args| !args.is_empty()));
        }
    }
    let arguments = settings.get("launcherArgs").and_then(Value::as_str).unwrap_or_default().trim();
    if front.is_empty() {
        return arguments.to_owned();
    }
    front.push(COMMAND.to_owned());
    front.extend((!arguments.is_empty()).then(|| arguments.to_owned()));
    front.join(" ")
}

/// Write a launch options line into Heroic's fields. Every field the line
/// can express is set, so nothing of the previous line is left behind.
fn set_launch(settings: &mut Map<String, Value>, line: &str) {
    let all = words(line);
    let (front, arguments): (&[String], &[String]) = match all.iter().position(|word| word == COMMAND) {
        Some(at) => (&all[..at], &all[at + 1..]),
        // As in Steam: without %command% the whole line is game arguments.
        None => (&[], &all[..]),
    };
    let variables = front.iter().take_while(|word| variable(word).is_some()).count();
    let environment: Vec<Value> = front[..variables]
        .iter()
        .filter_map(|word| variable(word))
        .map(|(key, value)| json!({ "key": key, "value": value }))
        .collect();
    let mut wrapper: Vec<&String> = front[variables..].iter().collect();
    let gamemode = wrapper.iter().any(|word| *word == GAMEMODE);
    let mangohud = wrapper.iter().any(|word| *word == MANGOHUD);
    wrapper.retain(|word| *word != GAMEMODE && *word != MANGOHUD);
    let wrappers: Vec<Value> = match wrapper.split_first() {
        Some((exe, rest)) => {
            let args: Vec<String> = rest.iter().map(|word| quoted(word)).collect();
            vec![json!({ "exe": exe, "args": args.join(" ") })]
        }
        None => Vec::new(),
    };
    let arguments: Vec<String> = arguments.iter().map(|word| quoted(word)).collect();

    settings.insert("enviromentOptions".to_owned(), Value::Array(environment));
    settings.insert("wrapperOptions".to_owned(), Value::Array(wrappers));
    settings.insert("useGameMode".to_owned(), json!(gamemode));
    settings.insert("showMangohud".to_owned(), json!(mangohud));
    settings.insert("launcherArgs".to_owned(), json!(arguments.join(" ")));
}

/// This user's Heroic processes.
fn processes() -> Vec<u32> {
    use std::os::unix::fs::MetadataExt;
    let Ok(my_uid) = fs::metadata("/proc/self").map(|m| m.uid()) else {
        return Vec::new();
    };
    fs::read_dir("/proc")
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.metadata().map(|m| m.uid()).ok() == Some(my_uid))
        .filter(|e| fs::read_to_string(e.path().join("comm")).is_ok_and(|comm| comm.trim() == "heroic"))
        .filter_map(|e| e.file_name().to_string_lossy().parse().ok())
        .collect()
}

/// Is Heroic running for this user?
pub fn is_running() -> bool {
    !processes().is_empty()
}

/// Ask Heroic to exit, the way closing its window from the tray does.
pub fn request_shutdown() -> std::io::Result<()> {
    let pids: Vec<String> = processes().iter().map(u32::to_string).collect();
    if pids.is_empty() {
        return Ok(());
    }
    Command::new("kill")
        .arg("-TERM")
        .args(pids)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(drop)
}

/// Wait for Heroic to finish exiting. Returns false on timeout.
pub fn wait_until_closed(timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    while is_running() {
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    true
}

/// Start Heroic again, detached from this app.
pub fn start(flatpak: bool) -> std::io::Result<()> {
    let mut command = if flatpak {
        let mut c = Command::new("flatpak");
        c.args(["run", FLATPAK_ID]);
        c
    } else {
        Command::new("heroic")
    };
    use std::os::unix::process::CommandExt;
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .map(drop)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn round_trip(line: &str) -> String {
        Files::normalize(line)
    }

    #[test]
    fn a_line_goes_into_heroics_fields() {
        let mut settings = Map::new();
        set_launch(
            &mut settings,
            "PROTON_ENABLE_WAYLAND=1 FOO=\"a b\" gamemoderun mangohud gamescope -f -- %command% -dx12 -name \"my pc\"",
        );
        assert_eq!(
            settings["enviromentOptions"],
            json!([{ "key": "PROTON_ENABLE_WAYLAND", "value": "1" }, { "key": "FOO", "value": "a b" }])
        );
        assert_eq!(settings["useGameMode"], json!(true));
        assert_eq!(settings["showMangohud"], json!(true));
        assert_eq!(settings["wrapperOptions"], json!([{ "exe": "gamescope", "args": "-f --" }]));
        assert_eq!(settings["launcherArgs"], json!("-dx12 -name \"my pc\""));
        assert_eq!(
            to_launch(&settings),
            "PROTON_ENABLE_WAYLAND=1 FOO=\"a b\" gamemoderun mangohud gamescope -f -- %command% -dx12 -name \"my pc\""
        );
    }

    #[test]
    fn lines_survive_the_round_trip() {
        assert_eq!(round_trip(""), "");
        assert_eq!(round_trip("%command%"), "");
        assert_eq!(round_trip("-novid -high"), "-novid -high");
        assert_eq!(round_trip("gamemoderun %command%"), "gamemoderun %command%");
        assert_eq!(round_trip("mangohud gamemoderun %command%"), "gamemoderun mangohud %command%");
        assert_eq!(round_trip("A=1 %command% -x"), "A=1 %command% -x");
        // What the Monitor switch adds.
        let logging = "MANGOHUD_CONFIG=read_cfg,output_folder=/d/7,autostart_log=1 mangohud %command%";
        assert_eq!(round_trip(logging), logging);
    }

    #[test]
    fn a_new_line_replaces_every_field_of_the_old_one() {
        let mut settings = Map::new();
        set_launch(&mut settings, "A=1 gamemoderun strangle 60 %command% -x");
        set_launch(&mut settings, "-y");
        assert_eq!(to_launch(&settings), "-y");
        assert_eq!(settings["useGameMode"], json!(false));
        assert_eq!(settings["enviromentOptions"], json!([]));
    }

    fn files(dir: &Path) -> Files {
        let tools = dir.join("tools/proton/GE-Proton10-4");
        fs::create_dir_all(&tools).expect("mkdir");
        fs::write(tools.join("proton"), "#!/bin/sh\n").expect("write");
        fs::write(
            dir.join("config.json"),
            r#"{"defaultSettings": {"useGameMode": true, "enviromentOptions": [],
                "wineVersion": {"bin": "", "name": "Default Wine - Not Found", "type": "wine"}}}"#,
        )
        .expect("write");
        Files::new(dir, "alpha1", &[])
    }

    #[test]
    fn reads_heroics_defaults_when_the_game_has_no_file() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let files = files(tmp.path());
        assert_eq!(
            files.current(),
            Ok((Some("gamemoderun %command%".to_owned()), Some("Default Wine - Not Found".to_owned())))
        );
        assert!(!files.path.exists(), "reading must not create the file");
    }

    #[test]
    fn writes_only_its_own_keys_and_restores_the_build() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let files = files(tmp.path());
        fs::create_dir_all(files.path.parent().expect("parent")).expect("mkdir");
        fs::write(
            &files.path,
            r#"{"alpha1": {"winePrefix": "/p", "showFps": true}, "version": "v0", "explicit": true}"#,
        )
        .expect("write");
        let backup = tmp.path().join("backup.json");
        fs::copy(&files.path, &backup).expect("copy");

        files.apply_unchecked(&Setting::LaunchOptions(Some("DXVK_ASYNC=1 %command% -dx11".into()))).expect("launch");
        files.apply_unchecked(&Setting::Proton(Some("Proton - GE-Proton10-4".into()))).expect("build");
        assert!(files.apply_unchecked(&Setting::Proton(Some("Proton - Missing".into()))).is_err());

        let doc: Value = serde_json::from_slice(&fs::read(&files.path).expect("read")).expect("json");
        assert_eq!(doc["version"], json!("v0"));
        assert_eq!(doc["alpha1"]["winePrefix"], json!("/p"));
        assert_eq!(doc["alpha1"]["showFps"], json!(true));
        assert_eq!(doc["alpha1"]["wineVersion"]["type"], json!("proton"));
        assert_eq!(
            files.current(),
            Ok((Some("DXVK_ASYNC=1 %command% -dx11".to_owned()), Some("Proton - GE-Proton10-4".to_owned())))
        );

        files.restore_build_unchecked(&backup).expect("restore");
        assert_eq!(files.current().expect("current").1.as_deref(), Some("Default Wine - Not Found"));
        files.apply_unchecked(&Setting::LaunchOptions(None)).expect("clear");
        assert_eq!(files.current().expect("current").0, None);
    }
}
