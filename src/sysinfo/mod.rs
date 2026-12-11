//! System scan: hardware, drivers, desktop session and gaming tools.
//!
//! Everything is read from `/proc`, `/sys` and the environment where
//! possible, with optional helper programs as a second source. Nothing here
//! is specific to one GPU vendor or one compositor. A value that cannot be
//! detected is left empty rather than guessed.

mod display;
mod gpu;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::paths;
use crate::steam::{self, ProtonBuild};

pub use display::Display;
pub use gpu::Gpu;

#[derive(Debug, thiserror::Error)]
pub enum ScanError {
    #[error("could not find a data directory (is HOME set?)")]
    NoDataDir,
    #[error("could not write {path}: {source}")]
    Write {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("could not read {path}: {source}")]
    Read {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("{path} is not a valid scan: {source}")]
    Json {
        path: PathBuf,
        #[source]
        source: serde_json::Error,
    },
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SystemScan {
    /// Unix seconds.
    pub scanned_at: u64,
    pub cpu: Cpu,
    pub ram_mb: u64,
    pub swap_mb: u64,
    pub gpus: Vec<Gpu>,
    pub graphics: Graphics,
    pub kernel: Option<String>,
    pub distro: Option<String>,
    pub session: Session,
    pub displays: Vec<Display>,
    pub proton: Vec<ProtonBuild>,
    pub tools: Tools,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Cpu {
    pub model: Option<String>,
    pub cores: u32,
    pub threads: u32,
    pub max_mhz: Option<u32>,
}

/// What the userspace graphics stack reports.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Graphics {
    /// OpenGL renderer string, e.g. "AMD Radeon RX 9070 XT (radeonsi, ...)".
    pub gl_renderer: Option<String>,
    /// OpenGL version string, e.g. "4.6 (Core Profile) Mesa 25.2.3".
    pub gl_version: Option<String>,
    pub mesa_version: Option<String>,
}

/// OpenGL strings read from the app's own window, which avoids needing
/// `glxinfo` to be installed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GlInfo {
    pub renderer: Option<String>,
    pub version: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Session {
    /// "wayland", "x11" or "tty".
    pub session_type: Option<String>,
    /// `XDG_CURRENT_DESKTOP`.
    pub desktop: Option<String>,
    pub compositor: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tools {
    pub mangohud: Tool,
    pub gamescope: Tool,
    pub gamemode: Tool,
    /// Needed for the agent's sandbox.
    #[serde(default)]
    pub bubblewrap: Tool,
    /// Backs up save games.
    #[serde(default)]
    pub ludusavi: Tool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tool {
    pub installed: bool,
    pub path: Option<PathBuf>,
    pub version: Option<String>,
}

/// Run the whole scan. Takes a few hundred milliseconds because it starts
/// helper programs, so call it off the UI thread.
pub fn scan(gl: &GlInfo) -> SystemScan {
    let steam = steam::scan();
    let mut proton = steam.valve_proton;
    proton.extend(steam::find_custom_proton(&steam.roots));

    let meminfo = read("/proc/meminfo").unwrap_or_default();
    let gpus = gpu::detect();
    let mesa_version = gl
        .version
        .as_deref()
        .and_then(mesa_from_gl_version)
        .or_else(gpu::mesa_version_from_libs);

    SystemScan {
        scanned_at: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0),
        cpu: parse_cpuinfo(
            &read("/proc/cpuinfo").unwrap_or_default(),
            read("/sys/devices/system/cpu/cpu0/cpufreq/cpuinfo_max_freq")
                .and_then(|s| s.trim().parse::<u32>().ok())
                .map(|khz| khz / 1000),
        ),
        ram_mb: meminfo_mb(&meminfo, "MemTotal"),
        swap_mb: meminfo_mb(&meminfo, "SwapTotal"),
        gpus,
        graphics: Graphics {
            gl_renderer: gl.renderer.clone(),
            gl_version: gl.version.clone(),
            mesa_version,
        },
        kernel: read("/proc/sys/kernel/osrelease").map(|s| s.trim().to_owned()),
        distro: read("/etc/os-release")
            .or_else(|| read("/usr/lib/os-release"))
            .and_then(|s| parse_os_release(&s)),
        session: detect_session(),
        displays: display::detect(),
        proton,
        tools: Tools {
            mangohud: detect_tool("mangohud", &["--version"]),
            gamescope: detect_tool("gamescope", &["--version"]),
            gamemode: detect_tool("gamemoded", &["--version"]),
            bubblewrap: detect_tool("bwrap", &["--version"]),
            ludusavi: detect_tool("ludusavi", &["--version"]),
        },
    }
}

pub fn scan_file() -> Result<PathBuf, ScanError> {
    Ok(paths::data_dir().ok_or(ScanError::NoDataDir)?.join("scan.json"))
}

pub fn save(scan: &SystemScan) -> Result<PathBuf, ScanError> {
    let path = scan_file()?;
    save_to(scan, &path)?;
    Ok(path)
}

pub fn save_to(scan: &SystemScan, path: &Path) -> Result<(), ScanError> {
    let write_err = |source| ScanError::Write {
        path: path.to_owned(),
        source,
    };
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(write_err)?;
    }
    let json = to_json(scan);
    // Write then rename, so a crash never leaves a half-written file.
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, json).map_err(write_err)?;
    fs::rename(&tmp, path).map_err(write_err)
}

pub fn to_json(scan: &SystemScan) -> String {
    // Serializing plain structs of strings and numbers cannot fail.
    serde_json::to_string_pretty(scan).unwrap_or_else(|_| "{}".to_owned())
}

/// The last saved scan, or `None` if there isn't one yet.
pub fn load() -> Result<Option<SystemScan>, ScanError> {
    load_from(&scan_file()?)
}

pub fn load_from(path: &Path) -> Result<Option<SystemScan>, ScanError> {
    let text = match fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(source) => {
            return Err(ScanError::Read {
                path: path.to_owned(),
                source,
            })
        }
    };
    serde_json::from_str(&text)
        .map(Some)
        .map_err(|source| ScanError::Json {
            path: path.to_owned(),
            source,
        })
}

fn read(path: &str) -> Option<String> {
    fs::read_to_string(path).ok()
}

/// Run a helper program and return its stdout if it exits successfully.
/// stdin is closed so a tool can never sit waiting for input.
pub(crate) fn run(program: &str, args: &[&str]) -> Option<String> {
    let out = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

pub fn parse_cpuinfo(cpuinfo: &str, max_mhz: Option<u32>) -> Cpu {
    let mut model = None;
    let mut threads = 0;
    let mut physical = None;
    let mut cores = std::collections::BTreeSet::new();
    for line in cpuinfo.lines() {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let (key, value) = (key.trim(), value.trim());
        match key {
            "processor" => threads += 1,
            // x86 says "model name"; some ARM boards say "Model" or "Hardware".
            "model name" | "Model" | "Hardware" if model.is_none() && !value.is_empty() => {
                model = Some(value.to_owned());
            }
            "physical id" => physical = value.parse::<u32>().ok(),
            "core id" => {
                if let Ok(core) = value.parse::<u32>() {
                    cores.insert((physical.unwrap_or(0), core));
                }
            }
            _ => {}
        }
    }
    Cpu {
        model,
        // Without topology fields (ARM), assume one thread per core.
        cores: if cores.is_empty() {
            threads
        } else {
            cores.len() as u32
        },
        threads,
        max_mhz,
    }
}

fn meminfo_mb(meminfo: &str, key: &str) -> u64 {
    meminfo
        .lines()
        .find_map(|line| {
            let rest = line.strip_prefix(key)?.strip_prefix(':')?;
            rest.split_whitespace().next()?.parse::<u64>().ok()
        })
        .map(|kb| kb / 1024)
        .unwrap_or(0)
}

pub fn parse_os_release(text: &str) -> Option<String> {
    let field = |key: &str| {
        text.lines().find_map(|line| {
            let value = line.strip_prefix(key)?.strip_prefix('=')?;
            let value = value.trim().trim_matches(['"', '\'']);
            (!value.is_empty()).then(|| value.to_owned())
        })
    };
    field("PRETTY_NAME").or_else(|| field("NAME"))
}

/// "4.6 (Core Profile) Mesa 25.2.3-1ubuntu1" -> "25.2.3-1ubuntu1".
/// Returns `None` for non-Mesa drivers such as Nvidia's.
pub fn mesa_from_gl_version(gl_version: &str) -> Option<String> {
    let (_, rest) = gl_version.split_once("Mesa ")?;
    let version = rest.split_whitespace().next()?;
    version
        .starts_with(|c: char| c.is_ascii_digit())
        .then(|| version.to_owned())
}

fn env(key: &str) -> Option<String> {
    std::env::var(key).ok().filter(|v| !v.is_empty())
}

fn detect_session() -> Session {
    let session_type = env("XDG_SESSION_TYPE").or_else(|| {
        if env("WAYLAND_DISPLAY").is_some() {
            Some("wayland".to_owned())
        } else {
            env("DISPLAY").map(|_| "x11".to_owned())
        }
    });
    Session {
        session_type,
        desktop: env("XDG_CURRENT_DESKTOP"),
        compositor: running_compositor(),
    }
}

/// Process names of known compositors and window managers, and what to call
/// them. Checked against the processes owned by the current user.
const COMPOSITORS: &[(&str, &str)] = &[
    ("niri", "niri"),
    ("Hyprland", "Hyprland"),
    ("sway", "Sway"),
    ("kwin_wayland", "KWin (Wayland)"),
    ("kwin_x11", "KWin (X11)"),
    ("gnome-shell", "Mutter (GNOME Shell)"),
    ("cosmic-comp", "COSMIC"),
    ("labwc", "labwc"),
    ("river", "river"),
    ("wayfire", "Wayfire"),
    ("weston", "Weston"),
    ("gamescope-wl", "Gamescope"),
    ("cinnamon", "Muffin (Cinnamon)"),
    ("xfwm4", "Xfwm4"),
    ("marco", "Marco (MATE)"),
    ("openbox", "Openbox"),
    ("i3", "i3"),
    ("bspwm", "bspwm"),
    ("awesome", "awesome"),
    ("dwm", "dwm"),
];

fn running_compositor() -> Option<String> {
    use std::os::unix::fs::MetadataExt;
    let my_uid = fs::metadata("/proc/self").ok()?.uid();
    let mut running = Vec::new();
    for entry in fs::read_dir("/proc").ok()?.flatten() {
        let name = entry.file_name();
        let is_pid = name.to_string_lossy().bytes().all(|b| b.is_ascii_digit());
        if !is_pid || entry.metadata().map(|m| m.uid()).ok() != Some(my_uid) {
            continue;
        }
        if let Ok(comm) = fs::read_to_string(entry.path().join("comm")) {
            running.push(comm.trim().to_owned());
        }
    }
    COMPOSITORS
        .iter()
        .find(|(process, _)| running.iter().any(|r| r == process))
        .map(|(_, label)| (*label).to_owned())
}

fn detect_tool(program: &str, version_args: &[&str]) -> Tool {
    let Some(path) = paths::which(program) else {
        return Tool::default();
    };
    let version = Command::new(&path)
        .args(version_args)
        .stdin(Stdio::null())
        .output()
        .ok()
        .and_then(|out| {
            // Some tools print their version on stderr.
            let text = [out.stdout, out.stderr].concat();
            parse_version(&String::from_utf8_lossy(&text))
        });
    Tool {
        installed: true,
        path: Some(path),
        version,
    }
}

/// Pull the first version-looking word ("v0.8.4", "3.16.4") out of a tool's
/// `--version` output.
pub fn parse_version(output: &str) -> Option<String> {
    output
        .split(|c: char| c.is_whitespace() || c == ',' || c == '(' || c == ')')
        .map(|word| word.trim_start_matches('v'))
        .find(|word| {
            word.starts_with(|c: char| c.is_ascii_digit()) && word.contains('.')
        })
        .map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cpuinfo_counts_cores_and_threads() {
        let block = |cpu: u32, core: u32| {
            format!(
                "processor\t: {cpu}\nmodel name\t: Intel(R) Core(TM) i7-14700F\n\
                 physical id\t: 0\ncore id\t\t: {core}\n\n"
            )
        };
        // Two hyperthreaded cores and one single-threaded core.
        let text = [block(0, 0), block(1, 0), block(2, 4), block(3, 4), block(4, 8)].concat();
        let cpu = parse_cpuinfo(&text, Some(5400));
        assert_eq!(cpu.model.as_deref(), Some("Intel(R) Core(TM) i7-14700F"));
        assert_eq!((cpu.cores, cpu.threads), (3, 5));
        assert_eq!(cpu.max_mhz, Some(5400));
    }

    #[test]
    fn cpuinfo_without_topology_falls_back_to_thread_count() {
        let cpu = parse_cpuinfo("processor : 0\nprocessor : 1\nModel : Raspberry Pi 5\n", None);
        assert_eq!((cpu.cores, cpu.threads), (2, 2));
        assert_eq!(cpu.model.as_deref(), Some("Raspberry Pi 5"));
        assert_eq!(parse_cpuinfo("", None), Cpu::default());
    }

    #[test]
    fn meminfo_reads_totals() {
        let text = "MemTotal:       32786432 kB\nMemFree:  1 kB\nSwapTotal:       8388604 kB\n";
        assert_eq!(meminfo_mb(text, "MemTotal"), 32018);
        assert_eq!(meminfo_mb(text, "SwapTotal"), 8191);
        assert_eq!(meminfo_mb(text, "Missing"), 0);
    }

    #[test]
    fn os_release_prefers_pretty_name() {
        assert_eq!(
            parse_os_release("NAME=\"Ubuntu\"\nPRETTY_NAME=\"Ubuntu 26.10\"\nID=ubuntu\n").as_deref(),
            Some("Ubuntu 26.10")
        );
        assert_eq!(parse_os_release("NAME=NixOS\n").as_deref(), Some("NixOS"));
        assert_eq!(parse_os_release("ID=x\n"), None);
    }

    #[test]
    fn mesa_version_from_gl_string() {
        assert_eq!(
            mesa_from_gl_version("4.6 (Core Profile) Mesa 25.2.3-1ubuntu1").as_deref(),
            Some("25.2.3-1ubuntu1")
        );
        assert_eq!(
            mesa_from_gl_version("4.6 (Compatibility Profile) Mesa 24.0.9 (git-abc)").as_deref(),
            Some("24.0.9")
        );
        assert_eq!(mesa_from_gl_version("4.6.0 NVIDIA 570.86.16"), None);
    }

    #[test]
    fn tool_versions() {
        assert_eq!(parse_version("v0.8.4\n").as_deref(), Some("0.8.4"));
        assert_eq!(
            parse_version("gamemode version: v1.8.1\n").as_deref(),
            Some("1.8.1")
        );
        assert_eq!(
            parse_version("[gamescope] [Info]  console: gamescope version 3.16.4 (gcc 14.2.1)")
                .as_deref(),
            Some("3.16.4")
        );
        assert_eq!(parse_version("no version here"), None);
    }

    #[test]
    fn scan_round_trips_through_json_file() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let path = tmp.path().join("nested/scan.json");
        assert_eq!(load_from(&path).expect("missing file is fine"), None);

        let scan = SystemScan {
            scanned_at: 42,
            ram_mb: 32000,
            cpu: Cpu {
                model: Some("Test CPU".into()),
                cores: 8,
                threads: 16,
                max_mhz: None,
            },
            ..Default::default()
        };
        save_to(&scan, &path).expect("save");
        assert_eq!(load_from(&path).expect("load"), Some(scan));

        fs::write(&path, "{ not json").expect("write");
        assert!(matches!(load_from(&path), Err(ScanError::Json { .. })));
    }
}
