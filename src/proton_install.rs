//! Download a community Proton build and unpack it where Steam looks
//! for custom builds.
//!
//! Only the listed projects' own GitHub releases are used. The download
//! is checked against the SHA-256 GitHub publishes for it, and the
//! archive may only hold one top-level folder, before anything is
//! unpacked.

use std::fs;
use std::io::{Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

/// Releases are 300 to 700 MB; anything far past that is not one.
const MAX_BYTES: u64 = 2 * 1024 * 1024 * 1024;

/// A project whose builds can be downloaded.
#[derive(Debug, PartialEq, Eq)]
pub struct Source {
    pub label: &'static str,
    pub what: &'static str,
    /// "owner/name" on GitHub.
    repo: &'static str,
    /// Endings of the archive to take, best first. `v3` ones are only
    /// for processors that support x86-64-v3.
    archives: &'static [(&'static str, bool)],
    /// How an installed build of this project starts its version or its
    /// folder name.
    markers: &'static [&'static str],
}

/// Every project, in display order.
pub const SOURCES: [Source; 7] = [
    Source {
        label: "GE-Proton",
        what: "Game fixes · video codecs",
        repo: "GloriousEggroll/proton-ge-custom",
        archives: &[("-x86_64.tar.gz", false), (".tar.gz", false)],
        markers: &["GE-Proton"],
    },
    Source {
        label: "Proton-CachyOS",
        what: "Tuned for speed",
        repo: "CachyOS/proton-cachyos",
        archives: &[("-x86_64_v3.tar.xz", true), ("-x86_64.tar.xz", false)],
        markers: &["cachyos", "proton-cachyos"],
    },
    Source {
        label: "DW-Proton",
        what: "Extra game fixes",
        repo: "dawn-winery/dwproton-mirror",
        archives: &[("-x86_64.tar.xz", false)],
        markers: &["dwproton"],
    },
    Source {
        label: "Proton-Wineland",
        what: "Native Wayland by default",
        repo: "nanomatters/proton-salkim",
        archives: &[("-x86_64_v3.tar.xz", true), ("-x86_64.tar.xz", false)],
        markers: &["wineland", "proton-wineland"],
    },
    Source {
        label: "Proton-EM",
        what: "FSR 4 · HDR · Wayland, early",
        repo: "BananaWorks07/Proton",
        archives: &[(".tar.xz", false)],
        markers: &["EM-", "proton-EM"],
    },
    Source {
        label: "Luxtorpeda",
        what: "Native Linux engines for old games",
        repo: "luxtorpeda-dev/luxtorpeda",
        archives: &[(".tar.xz", false)],
        markers: &["luxtorpeda"],
    },
    Source {
        label: "Proton-RTSP",
        what: "VRChat video playback",
        repo: "SpookySkeletons/proton-rtsp",
        archives: &[(".tar.gz", false)],
        markers: &["proton-rtsp"],
    },
];

/// Where a project stands on this PC.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Have {
    /// No build of the project is installed.
    None,
    /// An older build is installed.
    Older,
    /// The newest build is installed.
    Newest,
}

impl Source {
    /// A build with this version text and folder name is one of ours.
    fn owns(&self, version: Option<&str>, folder: &str) -> bool {
        let starts = |text: &str, marker: &str| {
            text.get(..marker.len()).is_some_and(|head| head.eq_ignore_ascii_case(marker))
        };
        self.markers.iter().any(|marker| version.is_some_and(|v| starts(v, marker)) || starts(folder, marker))
    }

    /// Compare the installed builds, as (version, folder name), with the
    /// newest release.
    pub fn have<'a>(&self, installed: impl Iterator<Item = (Option<&'a str>, &'a str)>, newest: &Release) -> Have {
        let mut have = Have::None;
        for (version, folder) in installed {
            if !self.owns(version, folder) {
                continue;
            }
            if version == Some(newest.tag.as_str()) || folder == newest.name {
                return Have::Newest;
            }
            have = Have::Older;
        }
        have
    }
}

/// A release that can be installed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    /// The release's tag, which is what a build's `version` file holds.
    pub tag: String,
    /// The archive's name without its ending, such as "GE-Proton11-17-x86_64".
    pub name: String,
    archive: String,
    /// SHA-256 of the archive, lowercase hex.
    sha256: String,
    pub bytes: u64,
}

/// A tag, file or folder name made only of plain characters.
fn safe_name(name: &str) -> bool {
    let plain = |c: char| c.is_ascii_alphanumeric() || "._-".contains(c);
    !name.is_empty() && name.len() <= 80 && !name.starts_with(['.', '-']) && name.chars().all(plain)
}

/// This processor runs x86-64-v3 code.
pub fn cpu_v3() -> bool {
    let info = fs::read_to_string("/proc/cpuinfo").unwrap_or_default();
    let flags: Vec<&str> = info
        .lines()
        .find(|line| line.starts_with("flags"))
        .map(|line| line.split_whitespace().collect())
        .unwrap_or_default();
    ["avx2", "bmi2", "fma", "movbe"].iter().all(|flag| flags.contains(flag))
}

/// Pick the archive for this PC out of GitHub's answer.
pub fn parse_release(source: &Source, v3: bool, json: &[u8]) -> Option<Release> {
    let value = serde_json::from_slice::<serde_json::Value>(json).ok()?;
    let tag = value.get("tag_name")?.as_str()?;
    if !safe_name(tag) {
        return None;
    }
    let downloads = format!("https://github.com/{}/releases/download/{tag}/", source.repo);
    let assets = value.get("assets")?.as_array()?;
    let find = |ending: &str| {
        assets.iter().find_map(|asset| {
            let file = asset.get("name")?.as_str()?;
            file.strip_suffix(ending)?;
            // The folder inside is named like the archive.
            let name = file.strip_suffix(".tar.gz").or_else(|| file.strip_suffix(".tar.xz"))?;
            let url = asset.get("browser_download_url")?.as_str()?;
            let bytes = asset.get("size")?.as_u64()?;
            let sha256 = asset.get("digest")?.as_str()?.strip_prefix("sha256:")?.to_lowercase();
            // Only this release's own files on the project's download path,
            // for this kind of processor, with a checksum to hold them to.
            let ok = safe_name(name)
                && !name.contains("aarch64")
                && !name.contains("arm64")
                && !name.contains("beta")
                && url == format!("{downloads}{file}")
                && bytes <= MAX_BYTES
                && sha256.len() == 64
                && sha256.chars().all(|c| c.is_ascii_hexdigit());
            ok.then(|| Release { tag: tag.to_owned(), name: name.to_owned(), archive: url.to_owned(), sha256, bytes })
        })
    };
    source.archives.iter().filter(|(_, needs_v3)| v3 || !needs_v3).find_map(|(ending, _)| find(ending))
}

fn agent(seconds: u64) -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(15))
        .timeout_read(Duration::from_secs(seconds))
        .redirects(4)
        .user_agent("steam-optimizer")
        .build()
}

/// Ask GitHub for the project's newest release.
pub fn latest(source: &Source) -> Result<Release, String> {
    let url = format!("https://api.github.com/repos/{}/releases/latest", source.repo);
    let response = agent(20).get(&url).call().map_err(|e| format!("GitHub did not answer: {e}"))?;
    let mut body = Vec::new();
    response
        .into_reader()
        .take(4 * 1024 * 1024)
        .read_to_end(&mut body)
        .map_err(|e| e.to_string())?;
    parse_release(source, cpu_v3(), &body).ok_or_else(|| format!("No {} download was found", source.label))
}

/// The one top-level folder every path in the archive sits under, if
/// there is exactly one and nothing climbs out of it.
fn top_folder(listing: &str) -> Option<&str> {
    let mut top = None;
    for line in listing.lines() {
        let path = line.strip_prefix("./").unwrap_or(line);
        let first = path.split('/').next()?;
        if !safe_name(first) || path.split('/').any(|part| part == "..") || *top.get_or_insert(first) != first {
            return None;
        }
    }
    top
}

fn command(program: &str, args: &[&std::ffi::OsStr], dir: &Path) -> Result<String, String> {
    let output = Command::new(program)
        .args(args)
        .current_dir(dir)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("could not run {program}: {e}"))?;
    if !output.status.success() {
        let said = String::from_utf8_lossy(&output.stderr);
        return Err(format!("{program} failed: {}", said.lines().next().unwrap_or("no message")));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// Download `release`, check it, and unpack it into `tools_dir`
/// (`<steam>/compatibilitytools.d`). `progress` is set to the bytes
/// downloaded so far. Returns the name of the new build's folder.
pub fn install(release: &Release, tools_dir: &Path, work_dir: &Path, progress: &AtomicU64) -> Result<String, String> {
    if tools_dir.join(&release.name).exists() {
        return Err(format!("{} is already installed", release.name));
    }
    fs::create_dir_all(work_dir).map_err(|e| format!("{}: {e}", work_dir.display()))?;
    let archive = work_dir.join(format!("{}.download", release.name));
    let result = download_and_unpack(release, tools_dir, work_dir, &archive, progress);
    // The archive is only a means; never leave half a gigabyte behind.
    let _ = fs::remove_file(&archive);
    result
}

fn download_and_unpack(
    release: &Release,
    tools_dir: &Path,
    work_dir: &Path,
    archive: &Path,
    progress: &AtomicU64,
) -> Result<String, String> {
    let response = agent(60).get(&release.archive).call().map_err(|e| format!("download failed: {e}"))?;
    let mut reader = response.into_reader().take(MAX_BYTES + 1);
    let mut file = fs::File::create(archive).map_err(|e| format!("{}: {e}", archive.display()))?;
    let mut buffer = vec![0u8; 256 * 1024];
    let mut total = 0u64;
    loop {
        let read = reader.read(&mut buffer).map_err(|e| format!("download failed: {e}"))?;
        if read == 0 {
            break;
        }
        file.write_all(&buffer[..read]).map_err(|e| format!("{}: {e}", archive.display()))?;
        total += read as u64;
        progress.store(total, Ordering::Relaxed);
    }
    drop(file);
    if total != release.bytes {
        return Err("the download is incomplete".to_owned());
    }

    let sum = command("sha256sum", &[archive.as_os_str()], work_dir)?;
    if sum.split_whitespace().next().map(str::to_lowercase).as_deref() != Some(release.sha256.as_str()) {
        return Err("the download does not match its checksum; nothing was installed".to_owned());
    }
    let listing = command("tar", &["-tf".as_ref(), archive.as_os_str()], work_dir)?;
    let folder = top_folder(&listing).ok_or("the archive holds unexpected paths; nothing was installed")?.to_owned();
    if tools_dir.join(&folder).exists() {
        return Err(format!("A folder named {folder} is already there. Remove it to install this build."));
    }
    fs::create_dir_all(tools_dir).map_err(|e| format!("{}: {e}", tools_dir.display()))?;
    command(
        "tar",
        &["-xf".as_ref(), archive.as_os_str(), "--no-same-owner".as_ref(), "-C".as_ref(), tools_dir.as_os_str()],
        work_dir,
    )
    .map(|_| folder.clone())
    .inspect_err(|_| {
        // Do not leave a half-unpacked build for Steam to find.
        let _ = fs::remove_dir_all(tools_dir.join(&folder));
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const SUM: &str = "sha256:35e16eab636724e3ed7aa8e2dbc33eb8e102e0c63bbc28b5a39af544c75d5bd3";

    fn asset(repo: &str, tag: &str, file: &str, size: u64) -> serde_json::Value {
        serde_json::json!({"name": file, "size": size, "digest": SUM,
            "browser_download_url": format!("https://github.com/{repo}/releases/download/{tag}/{file}")})
    }

    #[test]
    fn picks_the_x86_archive() {
        let (ge, tag) = (&SOURCES[0], "GE-Proton11-17");
        let json = serde_json::json!({"tag_name": tag, "assets": [
            asset(ge.repo, tag, "GE-Proton11-17-aarch64.tar.gz", 5),
            asset(ge.repo, tag, "GE-Proton11-17-x86_64.sha512sum", 159),
            asset(ge.repo, tag, "GE-Proton11-17-x86_64.tar.gz", 598_770_705),
        ]});
        let release = parse_release(ge, true, json.to_string().as_bytes()).expect("release");
        assert_eq!(release.name, "GE-Proton11-17-x86_64");
        assert_eq!(release.bytes, 598_770_705);
        assert!(release.archive.ends_with("/GE-Proton11-17/GE-Proton11-17-x86_64.tar.gz"));
        assert_eq!(release.sha256.len(), 64);
    }

    #[test]
    fn picks_the_build_for_the_processor() {
        let (cachy, tag) = (&SOURCES[1], "cachyos-11.0-20261015-slr");
        let json = serde_json::json!({"tag_name": tag, "assets": [
            asset(cachy.repo, tag, "proton-cachyos-11.0-20261015-slr-arm64.tar.xz", 5),
            asset(cachy.repo, tag, "proton-cachyos-11.0-20261015-slr-x86_64.tar.xz", 6),
            asset(cachy.repo, tag, "proton-cachyos-11.0-20261015-slr-x86_64_v3.tar.xz", 7),
        ]})
        .to_string();
        let name = |v3| parse_release(cachy, v3, json.as_bytes()).map(|release| release.name);
        assert_eq!(name(true).as_deref(), Some("proton-cachyos-11.0-20261015-slr-x86_64_v3"));
        assert_eq!(name(false).as_deref(), Some("proton-cachyos-11.0-20261015-slr-x86_64"));
    }

    #[test]
    fn knows_what_is_installed() {
        let (ge, cachy) = (&SOURCES[0], &SOURCES[1]);
        let newest = |tag: &str, name: &str| Release {
            tag: tag.into(),
            name: name.into(),
            archive: String::new(),
            sha256: String::new(),
            bytes: 0,
        };
        let installed = [
            (Some("GE-Proton11-11"), "Proton-GE Latest"),
            (Some("cachyos-11.0-20261015-slr"), "Proton-CachyOS Latest"),
            (Some("wineland-11.0-20261022"), "Proton-Wineland Latest"),
        ];
        let ge_new = newest("GE-Proton11-17", "GE-Proton11-17-x86_64");
        assert_eq!(ge.have(installed.iter().copied(), &ge_new), Have::Older);
        let with_new = installed.iter().copied().chain([(None, "GE-Proton11-17-x86_64")]);
        assert_eq!(ge.have(with_new, &ge_new), Have::Newest);
        let cachy_new = newest("cachyos-11.0-20261015-slr", "proton-cachyos-11.0-20261015-slr-x86_64_v3");
        assert_eq!(cachy.have(installed.iter().copied(), &cachy_new), Have::Newest);
        assert_eq!(SOURCES[2].have(installed.iter().copied(), &newest("dwproton-11.0-18", "x")), Have::None);
        // "wineland" is not CachyOS, even though its files are named alike.
        assert_eq!(cachy.have([(Some("wineland-11.0-20261022"), "Proton-Wineland Latest")].into_iter(), &cachy_new), Have::None);
    }

    #[test]
    fn refuses_odd_releases() {
        let ge = &SOURCES[0];
        let other = serde_json::json!({"tag_name": "GE-Proton11-17", "assets": [
            {"name": "GE-Proton11-17-x86_64.tar.gz", "size": 5, "digest": SUM,
             "browser_download_url": "https://example.com/GE-Proton11-17-x86_64.tar.gz"},
        ]});
        assert_eq!(parse_release(ge, true, other.to_string().as_bytes()), None, "download from another host");
        let unsigned = serde_json::json!({"tag_name": "GE-Proton11-17", "assets": [
            {"name": "GE-Proton11-17-x86_64.tar.gz", "size": 5, "browser_download_url":
             "https://github.com/GloriousEggroll/proton-ge-custom/releases/download/GE-Proton11-17/GE-Proton11-17-x86_64.tar.gz"},
        ]});
        assert_eq!(parse_release(ge, true, unsigned.to_string().as_bytes()), None, "no checksum");
        let name = serde_json::json!({"tag_name": "../evil", "assets": []});
        assert_eq!(parse_release(ge, true, name.to_string().as_bytes()), None);
        assert!(!safe_name(".."));
        assert!(safe_name("GE-Proton10-4"));
    }

    #[test]
    fn archive_must_hold_one_folder() {
        assert_eq!(top_folder("GE-Proton11-17-x86_64/\nGE-Proton11-17-x86_64/proton\n"), Some("GE-Proton11-17-x86_64"));
        assert_eq!(top_folder("./GE-Proton11-17/files/bin/wine\n"), Some("GE-Proton11-17"));
        assert_eq!(top_folder("GE-Proton11-17/../../.bashrc\n"), None);
        assert_eq!(top_folder("GE-Proton11-17/x\n/etc/passwd\n"), None);
        assert_eq!(top_folder("one/x\ntwo/y\n"), None);
        assert_eq!(top_folder("../x\n"), None);
        assert_eq!(top_folder(""), None);
    }
}
