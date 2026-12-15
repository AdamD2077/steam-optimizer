//! Steam discovery: install roots, library folders, installed games, cover
//! art and Proton builds.

pub mod achievements;
pub mod anticheat;
pub mod config;
pub mod launch;
pub mod remote;
mod game_paths;
pub mod vdf;

pub use game_paths::GamePaths;

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::paths;

#[derive(Debug, thiserror::Error)]
pub enum SteamError {
    #[error("could not read {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("could not parse {path}: {source}")]
    Vdf {
        path: PathBuf,
        #[source]
        source: vdf::VdfError,
    },
    #[error("Steam is running. Close Steam first, or it will overwrite the change when it exits.")]
    Running,
    #[error("{path} does not have the structure Steam normally writes, so it was left alone")]
    Malformed { path: PathBuf },
    #[error("{path} is missing \"{key}\"")]
    MissingKey { path: PathBuf, key: &'static str },
}

fn read_vdf(path: &Path) -> Result<vdf::Document, SteamError> {
    let bytes = fs::read(path).map_err(|source| SteamError::Io {
        path: path.to_owned(),
        source,
    })?;
    // Game names are occasionally not valid UTF-8; don't fail the file for it.
    let text = String::from_utf8_lossy(&bytes);
    vdf::parse(&text).map_err(|source| SteamError::Vdf {
        path: path.to_owned(),
        source,
    })
}

/// One Steam installation (native, Flatpak or Snap).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SteamRoot {
    pub path: PathBuf,
    pub kind: RootKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RootKind {
    Native,
    Flatpak,
    Snap,
}

/// Steam roots that exist, with symlinked duplicates removed
/// (`~/.steam/steam` normally points at `~/.local/share/Steam`).
pub fn find_roots() -> Vec<SteamRoot> {
    let Some(home) = paths::home_dir() else {
        return Vec::new();
    };
    find_roots_in(&home)
}

pub fn find_roots_in(home: &Path) -> Vec<SteamRoot> {
    let candidates = [
        (".steam/steam", RootKind::Native),
        (".steam/root", RootKind::Native),
        (".local/share/Steam", RootKind::Native),
        (
            ".var/app/com.valvesoftware.Steam/.local/share/Steam",
            RootKind::Flatpak,
        ),
        (
            ".var/app/com.valvesoftware.Steam/data/Steam",
            RootKind::Flatpak,
        ),
        ("snap/steam/common/.local/share/Steam", RootKind::Snap),
    ];
    let mut seen = BTreeSet::new();
    let mut roots = Vec::new();
    for (rel, kind) in candidates {
        let Ok(path) = fs::canonicalize(home.join(rel)) else {
            continue;
        };
        if path.join("steamapps").is_dir() && seen.insert(path.clone()) {
            roots.push(SteamRoot { path, kind });
        }
    }
    roots
}

/// A folder containing `steamapps/`, and the Steam install it belongs to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Library {
    pub path: PathBuf,
    pub root: PathBuf,
}

/// Library folders listed in a root's `libraryfolders.vdf`. The root itself
/// is always included, even if the file is missing or unreadable.
pub fn find_libraries(root: &Path, warnings: &mut Vec<String>) -> Vec<Library> {
    let mut paths = vec![root.to_owned()];
    let file = [
        root.join("steamapps/libraryfolders.vdf"),
        root.join("config/libraryfolders.vdf"),
    ]
    .into_iter()
    .find(|p| p.is_file());

    if let Some(file) = file {
        match read_vdf(&file) {
            Ok(doc) => paths.extend(library_paths(&doc)),
            Err(e) => warnings.push(e.to_string()),
        }
    }

    let mut seen = BTreeSet::new();
    paths
        .into_iter()
        .filter_map(|p| fs::canonicalize(&p).ok())
        .filter(|p| p.join("steamapps").is_dir() && seen.insert(p.clone()))
        .map(|path| Library {
            path,
            root: root.to_owned(),
        })
        .collect()
}

/// Extract library paths from a parsed `libraryfolders.vdf`. Handles both the
/// current layout (`"0" { "path" "..." }`) and the old one (`"1" "/path"`).
pub fn library_paths(doc: &vdf::Document) -> Vec<PathBuf> {
    doc.value
        .entries()
        .iter()
        .filter(|(key, _)| key.chars().all(|c| c.is_ascii_digit()) && !key.is_empty())
        .filter_map(|(_, value)| match value {
            vdf::Value::Str(path) => Some(PathBuf::from(path)),
            obj => obj.str_at("path").map(PathBuf::from),
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Game {
    pub appid: u32,
    pub name: String,
    /// `<library>/steamapps/common/<installdir>`
    pub install_dir: PathBuf,
    pub size_bytes: u64,
    pub library: PathBuf,
    pub steam_root: PathBuf,
    /// Unix seconds; 0 if never played.
    pub last_played: u64,
    /// Proton prefix, if the game has been run through Proton.
    pub compatdata: Option<PathBuf>,
    pub cover: Option<Cover>,
    /// Set for a game installed through Heroic instead of Steam.
    pub heroic: Option<crate::heroic::Entry>,
}

impl Game {
    /// Does any process of this game run for this user?
    pub fn is_running(&self) -> bool {
        match &self.heroic {
            Some(_) => crate::heroic::is_running(&self.install_dir),
            None => config::is_game_running(self.appid),
        }
    }

    /// A Linux build, as opposed to a Windows one run through Proton or Wine.
    pub fn is_native(&self) -> bool {
        match &self.heroic {
            Some(entry) => !entry.windows,
            None => self.compatdata.is_none(),
        }
    }

    /// Steam games have a ProtonDB page, achievements and Steam's own
    /// per-game settings; Heroic games have none of them.
    pub fn on_steam(&self) -> bool {
        self.heroic.is_none()
    }
}

/// The Windows user folders inside a Proton or Wine prefix. Steam and
/// Heroic's Proton keep the prefix in `pfx/` with one user, `steamuser`;
/// plain Wine has `drive_c` at the top and names the user after the login.
pub fn windows_users(prefix: &Path) -> Vec<PathBuf> {
    let pfx = prefix.join("pfx");
    let root = if pfx.is_dir() { pfx } else { prefix.to_owned() };
    let mut users: Vec<PathBuf> = fs::read_dir(root.join("drive_c/users"))
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_dir() && !path.is_symlink())
        .filter(|path| path.file_name().is_some_and(|name| name != "Public"))
        .collect();
    users.sort();
    users
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cover {
    pub path: PathBuf,
    /// True for the 2:3 library capsule, false for a wide header image.
    pub portrait: bool,
}

/// The fields of an `appmanifest_*.acf` this app cares about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppManifest {
    pub appid: u32,
    pub name: String,
    pub installdir: String,
    pub size_bytes: u64,
    pub last_played: u64,
}

pub fn parse_manifest(text: &str, path: &Path) -> Result<AppManifest, SteamError> {
    let doc = vdf::parse(text).map_err(|source| SteamError::Vdf {
        path: path.to_owned(),
        source,
    })?;
    let field = |key: &'static str| {
        doc.value.str_at(key).ok_or(SteamError::MissingKey {
            path: path.to_owned(),
            key,
        })
    };
    let appid = field("appid")?
        .parse()
        .map_err(|_| SteamError::MissingKey {
            path: path.to_owned(),
            key: "appid",
        })?;
    let number = |key| {
        doc.value
            .str_at(key)
            .and_then(|s| s.parse().ok())
            .unwrap_or(0)
    };
    Ok(AppManifest {
        appid,
        name: field("name")?.to_owned(),
        installdir: field("installdir")?.to_owned(),
        size_bytes: number("SizeOnDisk"),
        last_played: number("LastPlayed"),
    })
}

/// Appids that are never games: Proton builds, Linux runtimes and
/// redistributables. Names are checked too, since new Proton releases get
/// new appids.
const TOOL_APPIDS: &[u32] = &[
    228980,  // Steamworks Common Redistributables
    1070560, // Steam Linux Runtime 1.0 (scout)
    1391110, // Steam Linux Runtime 2.0 (soldier)
    1628350, // Steam Linux Runtime 3.0 (sniper)
    1493710, // Proton Experimental
    2180100, // Proton Hotfix
    1826330, // Proton EasyAntiCheat Runtime
    1161040, // Proton BattlEye Runtime
    250820,  // SteamVR
];

pub fn is_tool(appid: u32, name: &str) -> bool {
    if TOOL_APPIDS.contains(&appid) {
        return true;
    }
    let name = name.trim();
    name.starts_with("Steam Linux Runtime")
        || name.starts_with("Steamworks Common")
        || is_proton_name(name)
}

/// "Proton 9.0 (Beta)", "Proton Experimental", "Proton Hotfix", ... but not a
/// game that merely starts with the word, like "Proton Pulse".
pub fn is_proton_name(name: &str) -> bool {
    let Some(rest) = name.strip_prefix("Proton") else {
        return false;
    };
    let rest = rest.trim_start_matches([' ', '-']);
    rest.starts_with(|c: char| c.is_ascii_digit())
        || ["Experimental", "Hotfix", "EasyAntiCheat", "BattlEye", "Voice"]
            .iter()
            .any(|p| rest.starts_with(p))
}

/// The name Steam stores in its config for one of Valve's own Proton builds.
/// It is not kept in any local file, but follows a fixed pattern:
/// "Proton 9.0 (Beta)" -> "proton_9", "Proton Experimental" ->
/// "proton_experimental". Older releases included the minor version
/// ("Proton 5.13" -> "proton_513", "Proton 6.3" -> "proton_63").
pub fn valve_internal_name(display_name: &str) -> Option<String> {
    let rest = display_name.strip_prefix("Proton")?.trim_start_matches([' ', '-']);
    for (word, name) in [("Experimental", "proton_experimental"), ("Hotfix", "proton_hotfix")] {
        if rest.starts_with(word) {
            return Some(name.to_owned());
        }
    }
    let version = rest.split_whitespace().next()?;
    let (major, minor) = version.split_once('.').unwrap_or((version, "0"));
    let major: u32 = major.parse().ok()?;
    let minor: u32 = minor.split(['-', '.']).next()?.parse().ok()?;
    Some(match (major, minor) {
        (7.., _) | (_, 0) => format!("proton_{major}"),
        _ => format!("proton_{major}{minor}"),
    })
}

/// Everything found in one pass over the Steam installs.
#[derive(Debug, Default)]
pub struct Scan {
    pub roots: Vec<SteamRoot>,
    pub libraries: Vec<Library>,
    pub games: Vec<Game>,
    /// Valve Proton builds found among the app manifests.
    pub valve_proton: Vec<ProtonBuild>,
    /// Problems that did not stop the scan (unreadable manifest, ...).
    pub warnings: Vec<String>,
}

pub fn scan() -> Scan {
    let mut scan = scan_roots(find_roots());
    scan.games.extend(crate::heroic::games());
    scan.games.sort_by_cached_key(|g| (g.name.to_lowercase(), g.appid));
    scan
}

pub fn scan_roots(roots: Vec<SteamRoot>) -> Scan {
    let mut out = Scan::default();
    let mut seen_libraries = BTreeSet::new();
    for root in &roots {
        for lib in find_libraries(&root.path, &mut out.warnings) {
            // A library shared by two Steam installs is listed once.
            if seen_libraries.insert(lib.path.clone()) {
                out.libraries.push(lib);
            }
        }
    }
    out.roots = roots;

    let mut seen_apps = BTreeSet::new();
    for lib in &out.libraries {
        let steamapps = lib.path.join("steamapps");
        let entries = match fs::read_dir(&steamapps) {
            Ok(e) => e,
            Err(e) => {
                out.warnings
                    .push(format!("could not read {}: {e}", steamapps.display()));
                continue;
            }
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let is_manifest = path
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("appmanifest_") && n.ends_with(".acf"));
            if !is_manifest {
                continue;
            }
            let manifest = fs::read(&path)
                .map_err(|source| SteamError::Io {
                    path: path.clone(),
                    source,
                })
                .and_then(|bytes| parse_manifest(&String::from_utf8_lossy(&bytes), &path));
            let manifest = match manifest {
                Ok(m) => m,
                Err(e) => {
                    out.warnings.push(e.to_string());
                    continue;
                }
            };
            let install_dir = steamapps.join("common").join(&manifest.installdir);
            if is_proton_name(&manifest.name) && install_dir.join("proton").is_file() {
                out.valve_proton.push(ProtonBuild {
                    name: manifest.name.clone(),
                    internal_name: valve_internal_name(&manifest.name),
                    version: read_proton_version(&install_dir),
                    path: install_dir.clone(),
                    source: ProtonSource::Valve,
                });
            }
            if is_tool(manifest.appid, &manifest.name) || !seen_apps.insert(manifest.appid) {
                continue;
            }
            let compatdata = steamapps.join("compatdata").join(manifest.appid.to_string());
            out.games.push(Game {
                appid: manifest.appid,
                name: manifest.name,
                install_dir,
                size_bytes: manifest.size_bytes,
                library: lib.path.clone(),
                steam_root: lib.root.clone(),
                last_played: manifest.last_played,
                compatdata: compatdata.is_dir().then_some(compatdata),
                cover: find_cover(&lib.root, manifest.appid),
                heroic: None,
            });
        }
    }
    out.games
        .sort_by_cached_key(|g| (g.name.to_lowercase(), g.appid));
    out.valve_proton.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

/// The wide pictures Steam caches for a game: the banner behind the title
/// and the 460x215 capsule.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Artwork {
    pub hero: Option<PathBuf>,
    pub header: Option<PathBuf>,
}

pub fn find_artwork(steam_root: &Path, appid: u32) -> Artwork {
    let cache = steam_root.join("appcache/librarycache");
    let app_dir = cache.join(appid.to_string());
    let mut files = Vec::new();
    for entry in fs::read_dir(&app_dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            files.extend(fs::read_dir(&path).into_iter().flatten().flatten().map(|e| e.path()));
        } else {
            files.push(path);
        }
    }
    files.sort();
    let pick = |names: &[&str]| {
        names.iter().find_map(|wanted| {
            files
                .iter()
                .find(|f| f.file_name().and_then(|n| n.to_str()) == Some(*wanted))
                .cloned()
                .or_else(|| {
                    let flat = cache.join(format!("{appid}_{wanted}"));
                    flat.is_file().then_some(flat)
                })
        })
    };
    Artwork {
        hero: pick(&["library_hero.jpg"]),
        header: pick(&["header.jpg", "library_header.jpg"]),
    }
}

/// Locate cover art in Steam's local cache. Steam has used three layouts:
/// `librarycache/<appid>_library_600x900.jpg`, then
/// `librarycache/<appid>/library_600x900.jpg`, and now hashed subfolders
/// inside the appid folder.
pub fn find_cover(steam_root: &Path, appid: u32) -> Option<Cover> {
    const PORTRAIT: &[&str] = &["library_600x900.jpg", "library_capsule.jpg"];
    const WIDE: &[&str] = &["header.jpg", "library_header.jpg"];

    let cache = steam_root.join("appcache/librarycache");
    let app_dir = cache.join(appid.to_string());

    // Files in the appid folder and one level of hashed subfolders.
    let mut files = Vec::new();
    for entry in fs::read_dir(&app_dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            files.extend(
                fs::read_dir(&path)
                    .into_iter()
                    .flatten()
                    .flatten()
                    .map(|e| e.path()),
            );
        } else {
            files.push(path);
        }
    }
    files.sort();

    let pick = |names: &[&str]| {
        names.iter().find_map(|wanted| {
            files
                .iter()
                .find(|f| f.file_name().and_then(|n| n.to_str()) == Some(*wanted))
                .cloned()
        })
    };
    if let Some(path) = pick(PORTRAIT) {
        return Some(Cover {
            path,
            portrait: true,
        });
    }
    let flat = cache.join(format!("{appid}_library_600x900.jpg"));
    if flat.is_file() {
        return Some(Cover {
            path: flat,
            portrait: true,
        });
    }
    if let Some(path) = pick(WIDE) {
        return Some(Cover {
            path,
            portrait: false,
        });
    }
    let flat = cache.join(format!("{appid}_header.jpg"));
    flat.is_file().then_some(Cover {
        path: flat,
        portrait: false,
    })
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProtonBuild {
    /// Name shown in Steam's compatibility dropdown.
    pub name: String,
    /// Name Steam stores in its config; known for custom builds only.
    pub internal_name: Option<String>,
    /// Contents of the build's `version` file, e.g. "GE-Proton10-4".
    pub version: Option<String>,
    pub path: PathBuf,
    pub source: ProtonSource,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProtonSource {
    /// Installed through Steam.
    Valve,
    /// A build in `compatibilitytools.d` (GE, CachyOS, ...).
    Custom,
}

/// Proton's `version` file is "<timestamp> <name>".
fn read_proton_version(dir: &Path) -> Option<String> {
    let text = fs::read_to_string(dir.join("version")).ok()?;
    let line = text.lines().next()?.trim();
    let name = line.split_once(' ').map_or(line, |(_, name)| name).trim();
    (!name.is_empty()).then(|| name.to_owned())
}

/// Custom builds in each root's `compatibilitytools.d`, plus the system-wide
/// folders distro packages use.
pub fn find_custom_proton(roots: &[SteamRoot]) -> Vec<ProtonBuild> {
    let mut dirs: Vec<PathBuf> = roots
        .iter()
        .map(|r| r.path.join("compatibilitytools.d"))
        .collect();
    dirs.push("/usr/share/steam/compatibilitytools.d".into());
    dirs.push("/usr/local/share/steam/compatibilitytools.d".into());
    if let Some(extra) = std::env::var_os("STEAM_EXTRA_COMPAT_TOOLS_PATHS") {
        dirs.extend(std::env::split_paths(&extra));
    }

    let mut seen = BTreeSet::new();
    let mut builds = Vec::new();
    for dir in dirs {
        for entry in fs::read_dir(&dir).into_iter().flatten().flatten() {
            let Ok(path) = fs::canonicalize(entry.path()) else {
                continue;
            };
            let manifest = path.join("compatibilitytool.vdf");
            if !manifest.is_file() || !seen.insert(path.clone()) {
                continue;
            }
            let folder = entry.file_name().to_string_lossy().into_owned();
            let (internal_name, display_name) = read_vdf(&manifest)
                .ok()
                .and_then(|doc| compat_tool_names(&doc))
                .unwrap_or((folder.clone(), None));
            builds.push(ProtonBuild {
                name: display_name.unwrap_or(folder),
                internal_name: Some(internal_name),
                version: read_proton_version(&path),
                path,
                source: ProtonSource::Custom,
            });
        }
    }
    builds.sort_by(|a, b| a.name.cmp(&b.name));
    builds
}

/// Internal name and display name from a `compatibilitytool.vdf`.
pub fn compat_tool_names(doc: &vdf::Document) -> Option<(String, Option<String>)> {
    let (internal, tool) = doc.value.get("compat_tools")?.entries().first()?;
    Some((
        internal.clone(),
        tool.str_at("display_name").map(str::to_owned),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: &Path, text: &str) {
        fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        fs::write(path, text).expect("write");
    }

    fn manifest(appid: u32, name: &str, dir: &str) -> String {
        format!(
            "\"AppState\"\n{{\n\t\"appid\"\t\t\"{appid}\"\n\t\"name\"\t\t\"{name}\"\n\
             \t\"installdir\"\t\t\"{dir}\"\n\t\"SizeOnDisk\"\t\t\"1024\"\n\
             \t\"LastPlayed\"\t\t\"1700000000\"\n}}\n"
        )
    }

    #[test]
    fn parses_manifest_fields() {
        let m = parse_manifest(&manifest(730, "Counter-Strike 2", "csgo"), Path::new("x.acf"))
            .expect("parse");
        assert_eq!(
            m,
            AppManifest {
                appid: 730,
                name: "Counter-Strike 2".into(),
                installdir: "csgo".into(),
                size_bytes: 1024,
                last_played: 1_700_000_000,
            }
        );
    }

    #[test]
    fn manifest_without_name_is_an_error_not_a_panic() {
        let err = parse_manifest("\"AppState\" { \"appid\" \"5\" }", Path::new("x.acf"));
        assert!(matches!(err, Err(SteamError::MissingKey { key: "name", .. })));
        let err = parse_manifest("\"AppState\" { \"appid\" \"abc\" }", Path::new("x.acf"));
        assert!(matches!(err, Err(SteamError::MissingKey { key: "appid", .. })));
        assert!(matches!(
            parse_manifest("garbage {", Path::new("x.acf")),
            Err(SteamError::Vdf { .. })
        ));
    }

    #[test]
    fn library_paths_new_and_old_layouts() {
        let new = vdf::parse(
            r#""libraryfolders" {
                "0" { "path" "/home/u/.local/share/Steam" "apps" { "730" "1" } }
                "1" { "path" "/mnt/games/SteamLibrary" }
                "contentstatsid" "123"
            }"#,
        )
        .expect("parse");
        assert_eq!(
            library_paths(&new),
            [
                PathBuf::from("/home/u/.local/share/Steam"),
                PathBuf::from("/mnt/games/SteamLibrary")
            ]
        );

        let old = vdf::parse(
            r#""LibraryFolders" { "TimeNextStatsReport" "1" "ContentStatsID" "2" "1" "/mnt/old" }"#,
        )
        .expect("parse");
        assert_eq!(library_paths(&old), [PathBuf::from("/mnt/old")]);
    }

    #[test]
    fn filters_tools_but_keeps_games() {
        for (id, name) in [
            (1493710, "Proton Experimental"),
            (3658110, "Proton 11.0"),
            (2805730, "Proton 9.0 (Beta)"),
            (1, "Proton Hotfix"),
            (1, "Proton EasyAntiCheat Runtime"),
            (1628350, "Steam Linux Runtime 3.0 (sniper)"),
            (1, "Steam Linux Runtime 4.0"),
            (228980, "Steamworks Common Redistributables"),
        ] {
            assert!(is_tool(id, name), "{name} should be filtered");
        }
        for (id, name) in [
            (730, "Counter-Strike 2"),
            (1, "Proton Pulse"),
            (1, "Protonwar"),
            (431960, "Wallpaper Engine"),
        ] {
            assert!(!is_tool(id, name), "{name} should be kept");
        }
    }

    #[test]
    fn valve_proton_internal_names() {
        for (display, internal) in [
            ("Proton Experimental", Some("proton_experimental")),
            ("Proton Hotfix", Some("proton_hotfix")),
            ("Proton 11.0", Some("proton_11")),
            ("Proton 9.0 (Beta)", Some("proton_9")),
            ("Proton 8.0-5", Some("proton_8")),
            ("Proton 7.0", Some("proton_7")),
            ("Proton 6.3", Some("proton_63")),
            ("Proton 5.13", Some("proton_513")),
            ("Proton 5.0", Some("proton_5")),
            ("Proton 4.11", Some("proton_411")),
            ("Proton 3.16", Some("proton_316")),
            ("Proton EasyAntiCheat Runtime", None),
            ("Not Proton", None),
        ] {
            assert_eq!(valve_internal_name(display).as_deref(), internal, "{display}");
        }
    }

    #[test]
    fn scans_a_fake_steam_install() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let home = tmp.path().join("home");
        let root = home.join(".local/share/Steam");
        let extra = tmp.path().join("mnt/SteamLibrary");

        write(
            &root.join("steamapps/libraryfolders.vdf"),
            &format!(
                "\"libraryfolders\"\n{{\n\t\"0\"\n\t{{\n\t\t\"path\"\t\t\"{}\"\n\t}}\n\
                 \t\"1\"\n\t{{\n\t\t\"path\"\t\t\"{}\"\n\t}}\n\
                 \t\"2\"\n\t{{\n\t\t\"path\"\t\t\"/does/not/exist\"\n\t}}\n}}\n",
                root.display(),
                extra.display()
            ),
        );
        write(
            &root.join("steamapps/appmanifest_730.acf"),
            &manifest(730, "Counter-Strike 2", "csgo"),
        );
        write(
            &root.join("steamapps/appmanifest_1493710.acf"),
            &manifest(1493710, "Proton Experimental", "Proton - Experimental"),
        );
        write(
            &root.join("steamapps/common/Proton - Experimental/proton"),
            "#!/usr/bin/env python3",
        );
        write(
            &root.join("steamapps/common/Proton - Experimental/version"),
            "1700000000 experimental-10.0-20250101\n",
        );
        write(&root.join("steamapps/appmanifest_999.acf"), "not a manifest {");
        write(
            &extra.join("steamapps/appmanifest_10.acf"),
            &manifest(10, "another Game", "another"),
        );
        fs::create_dir_all(root.join("steamapps/compatdata/730")).expect("mkdir");
        write(
            &root.join("appcache/librarycache/730/abc123/library_600x900.jpg"),
            "jpg",
        );
        write(&root.join("appcache/librarycache/10/header.jpg"), "jpg");
        // ~/.steam/steam is a symlink to the same install.
        fs::create_dir_all(home.join(".steam")).expect("mkdir");
        std::os::unix::fs::symlink(&root, home.join(".steam/steam")).expect("symlink");
        write(
            &root.join("compatibilitytools.d/GE-Proton10-4/compatibilitytool.vdf"),
            r#""compatibilitytools" { "compat_tools" { "GE-Proton10-4" { "install_path" "." "display_name" "GE-Proton10-4 (custom)" } } }"#,
        );
        write(
            &root.join("compatibilitytools.d/GE-Proton10-4/version"),
            "1700000000 GE-Proton10-4\n",
        );

        let roots = find_roots_in(&home);
        assert_eq!(roots.len(), 1, "symlinked root must be de-duplicated");
        assert_eq!(roots[0].kind, RootKind::Native);

        let scan = scan_roots(roots);
        assert_eq!(scan.libraries.len(), 2);

        let names: Vec<&str> = scan.games.iter().map(|g| g.name.as_str()).collect();
        assert_eq!(names, ["another Game", "Counter-Strike 2"]);

        let cs = &scan.games[1];
        assert_eq!(cs.appid, 730);
        assert!(cs.install_dir.ends_with("steamapps/common/csgo"));
        assert!(cs.compatdata.is_some());
        assert_eq!(cs.cover.as_ref().map(|c| c.portrait), Some(true));

        let other = &scan.games[0];
        assert!(other.compatdata.is_none());
        assert_eq!(other.cover.as_ref().map(|c| c.portrait), Some(false));
        assert!(other.library.ends_with("mnt/SteamLibrary"));
        assert!(other.steam_root.ends_with(".local/share/Steam"));

        assert_eq!(scan.valve_proton.len(), 1);
        assert_eq!(
            scan.valve_proton[0].version.as_deref(),
            Some("experimental-10.0-20250101")
        );
        assert_eq!(scan.warnings.len(), 1, "{:?}", scan.warnings);
        assert!(scan.warnings[0].contains("appmanifest_999.acf"));

        let custom = find_custom_proton(&scan.roots);
        let ge = custom
            .iter()
            .find(|b| b.internal_name.as_deref() == Some("GE-Proton10-4"))
            .expect("GE build");
        assert_eq!(ge.name, "GE-Proton10-4 (custom)");
        assert_eq!(ge.version.as_deref(), Some("GE-Proton10-4"));
    }
}
