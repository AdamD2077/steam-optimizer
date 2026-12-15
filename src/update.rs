//! Updating the app from its GitHub releases.
//!
//! Nothing is downloaded until the user asks. A new version replaces the
//! running program only after three checks: the download matches the
//! SHA-256 GitHub lists for it, it comes from this project's own release
//! page, and it starts on this system and reports the expected version.
//! The previous program is kept next to it as `<name>.old`.

use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use sha2::{Digest, Sha256};

const LATEST: &str = "https://api.github.com/repos/AdamD2077/steam-optimizer/releases/latest";
/// Downloads are only taken from the project's own releases.
const DOWNLOADS: &str = "https://github.com/AdamD2077/steam-optimizer/releases/download/";
/// The file a release carries for this kind of PC.
const ASSET: &str = "steam-optimizer-linux-x86_64";
const MAX_JSON: u64 = 1024 * 1024;
const MAX_PROGRAM: u64 = 200 * 1024 * 1024;

pub fn current() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// A version newer than the running one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    pub version: String,
    url: String,
    /// SHA-256 of the program, in hex, as GitHub lists it.
    sha256: String,
}

fn agent(timeout: Duration) -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout(timeout)
        .redirects(4)
        .user_agent("steam-optimizer")
        .build()
}

/// `1.2.3` or `v1.2.3` as numbers; anything else is not a version.
fn numbers(version: &str) -> Option<Vec<u64>> {
    let parts: Option<Vec<u64>> =
        version.trim().trim_start_matches('v').split('.').map(|part| part.parse().ok()).collect();
    parts.filter(|parts| !parts.is_empty() && parts.len() <= 4)
}

fn is_newer(candidate: &str, than: &str) -> bool {
    match (numbers(candidate), numbers(than)) {
        (Some(a), Some(b)) => a > b,
        _ => false,
    }
}

/// The newer version in GitHub's answer, if it has one for this PC.
fn parse(json: &[u8], running: &str) -> Result<Option<Release>, String> {
    let value: serde_json::Value =
        serde_json::from_slice(json).map_err(|_| "GitHub's answer could not be read.".to_owned())?;
    let tag = value.get("tag_name").and_then(|t| t.as_str()).ok_or("No release has been published yet.")?;
    let version = tag.trim_start_matches('v').to_owned();
    if numbers(&version).is_none() || !is_newer(&version, running) {
        return Ok(None);
    }
    let asset = value
        .get("assets")
        .and_then(|a| a.as_array())
        .into_iter()
        .flatten()
        .find(|asset| asset.get("name").and_then(|n| n.as_str()) == Some(ASSET))
        .ok_or_else(|| format!("Version {version} has no download for this kind of PC."))?;
    let text = |key: &str| asset.get(key).and_then(|v| v.as_str()).unwrap_or_default();
    let url = text("browser_download_url").to_owned();
    if !url.starts_with(DOWNLOADS) {
        return Err("The release points at a download outside the project's page.".to_owned());
    }
    let sha256 = text("digest").strip_prefix("sha256:").unwrap_or_default().to_ascii_lowercase();
    if sha256.len() != 64 || !sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("GitHub lists no checksum for the download, so it cannot be verified.".to_owned());
    }
    Ok(Some(Release { version, url, sha256 }))
}

/// Ask GitHub for the latest release. `None` means this is the latest.
pub fn check() -> Result<Option<Release>, String> {
    let response = agent(Duration::from_secs(15))
        .get(LATEST)
        .set("Accept", "application/vnd.github+json")
        .call()
        .map_err(|e| match e {
            ureq::Error::Status(404, _) => "No release has been published yet.".to_owned(),
            ureq::Error::Status(code, _) => format!("GitHub answered with error {code}."),
            ureq::Error::Transport(_) => "Could not reach GitHub.".to_owned(),
        })?;
    let mut json = Vec::new();
    response
        .into_reader()
        .take(MAX_JSON)
        .read_to_end(&mut json)
        .map_err(|_| "Could not reach GitHub.".to_owned())?;
    parse(&json, current())
}

/// The running program's own file. `replaced` is true when that file has
/// been swapped for another one since this program started (Linux then
/// reports the path with " (deleted)" at the end).
fn program() -> Result<(PathBuf, bool), String> {
    let exe = std::env::current_exe().map_err(|e| format!("Could not find the running program: {e}"))?;
    let (exe, replaced) = match exe.to_string_lossy().strip_suffix(" (deleted)") {
        Some(path) if !exe.exists() => (PathBuf::from(path), true),
        _ => (exe, false),
    };
    let real = fs::canonicalize(&exe)
        .map_err(|_| "The program's file is gone. Start the app again from where it is installed.".to_owned())?;
    Ok((real, replaced))
}

/// Has the program's file been swapped for another one while this one
/// was running? The window then shows the old version until a restart.
pub fn replaced() -> bool {
    matches!(program(), Ok((_, true)))
}

/// Where the program is on disk, for a menu entry that starts it.
pub fn program_path() -> Result<PathBuf, String> {
    program().map(|(path, _)| path)
}

/// Download `release` and put it in place of the running program.
pub fn install(release: &Release) -> Result<(), String> {
    let (exe, replaced) = program()?;
    if replaced {
        return Err("The program was replaced while it was running. Restart the app, then check again.".to_owned());
    }
    let fresh = exe.with_extension("new");
    let result = download(release, &fresh)
        .and_then(|()| starts(&fresh, &release.version))
        .and_then(|()| swap(&exe, &fresh));
    if result.is_err() {
        let _ = fs::remove_file(&fresh);
    }
    result
}

fn download(release: &Release, to: &Path) -> Result<(), String> {
    let problem = |e: std::io::Error| format!("{}: {e}", to.display());
    let response = agent(Duration::from_secs(600))
        .get(&release.url)
        .call()
        .map_err(|_| "The download failed.".to_owned())?;
    let mut reader = response.into_reader().take(MAX_PROGRAM + 1);
    let mut file = fs::File::create(to).map_err(|e| {
        format!("Cannot write next to the program ({e}). Update it the way you installed it.")
    })?;
    let mut hash = Sha256::new();
    let mut total: u64 = 0;
    let mut buffer = vec![0u8; 64 * 1024];
    loop {
        let read = reader.read(&mut buffer).map_err(|_| "The download was cut off.".to_owned())?;
        if read == 0 {
            break;
        }
        total += read as u64;
        if total > MAX_PROGRAM {
            return Err("The download is larger than a program should be.".to_owned());
        }
        hash.update(&buffer[..read]);
        file.write_all(&buffer[..read]).map_err(problem)?;
    }
    file.sync_all().map_err(problem)?;
    let found: String = hash.finalize().iter().map(|byte| format!("{byte:02x}")).collect();
    if found != release.sha256 {
        return Err("The download does not match its checksum, so it was not installed.".to_owned());
    }
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(to, fs::Permissions::from_mode(0o755)).map_err(problem)
}

/// Does the new program start here and say it is the expected version?
fn starts(program: &Path, version: &str) -> Result<(), String> {
    let cannot_run = || {
        format!(
            "Version {version} does not start on this system (it may need a newer Linux). \
             Nothing was changed; build it from the source instead."
        )
    };
    let output = Command::new(program)
        .arg("--version")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .map_err(|_| cannot_run())?;
    let said = String::from_utf8_lossy(&output.stdout);
    if output.status.success() && said.trim() == format!("steam-optimizer {version}") {
        Ok(())
    } else {
        Err(cannot_run())
    }
}

/// Keep the old program as `<name>.old` and move the new one into place.
fn swap(exe: &Path, fresh: &Path) -> Result<(), String> {
    let old = exe.with_extension("old");
    // A link, so there is no moment without a program at `exe`.
    let _ = fs::remove_file(&old);
    fs::hard_link(exe, &old)
        .or_else(|_| fs::copy(exe, &old).map(drop))
        .map_err(|e| format!("Could not keep the old version ({e}); nothing was changed."))?;
    fs::rename(fresh, exe).map_err(|e| format!("Could not replace the program: {e}"))
}

/// Start the (new) program again, detached from this one.
pub fn restart() -> Result<(), String> {
    use std::os::unix::process::CommandExt;
    let (exe, _) = program()?;
    Command::new(&exe)
        .stdin(Stdio::null())
        .process_group(0)
        .spawn()
        .map(drop)
        .map_err(|e| format!("{}: {e}", exe.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_versions_by_number() {
        assert!(is_newer("0.2.0", "0.1.9"));
        assert!(is_newer("v0.10.0", "0.9.5"));
        assert!(is_newer("1.0", "0.9.9"));
        assert!(!is_newer("0.2.0", "0.2.0"));
        assert!(!is_newer("0.1.0", "0.2.0"));
        assert!(!is_newer("latest", "0.1.0"));
        assert!(!is_newer("0.2.0-beta", "0.1.0"));
    }

    fn answer(tag: &str, name: &str, url: &str, digest: &str) -> Vec<u8> {
        serde_json::json!({
            "tag_name": tag,
            "assets": [
                { "name": "notes.txt", "browser_download_url": "https://example.com/x", "digest": "" },
                { "name": name, "browser_download_url": url, "digest": digest },
            ]
        })
        .to_string()
        .into_bytes()
    }

    #[test]
    fn reads_a_release_and_refuses_what_it_cannot_trust() {
        let sum = "ab".repeat(32);
        let digest = format!("sha256:{sum}");
        let url = format!("{DOWNLOADS}v0.3.0/{ASSET}");

        let found = parse(&answer("v0.3.0", ASSET, &url, &digest), "0.2.0").expect("parse").expect("newer");
        assert_eq!(found, Release { version: "0.3.0".into(), url: url.clone(), sha256: sum });

        // The same or an older version is not offered.
        assert_eq!(parse(&answer("v0.3.0", ASSET, &url, &digest), "0.3.0"), Ok(None));
        assert_eq!(parse(&answer("v0.3.0", ASSET, &url, &digest), "1.0.0"), Ok(None));
        // No file for this PC, a download from elsewhere, or no checksum.
        assert!(parse(&answer("v0.3.0", "steam-optimizer.exe", &url, &digest), "0.2.0").is_err());
        assert!(parse(&answer("v0.3.0", ASSET, "https://evil.example/steam-optimizer", &digest), "0.2.0").is_err());
        assert!(parse(&answer("v0.3.0", ASSET, &url, ""), "0.2.0").is_err());
        assert!(parse(b"not json", "0.2.0").is_err());
    }

    #[test]
    fn a_program_that_does_not_report_the_version_is_refused() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().expect("tempdir");
        let script = |name: &str, body: &str| {
            let path = tmp.path().join(name);
            fs::write(&path, format!("#!/bin/sh\n{body}\n")).expect("write");
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).expect("chmod");
            path
        };
        assert_eq!(starts(&script("good", "echo steam-optimizer 0.3.0"), "0.3.0"), Ok(()));
        assert!(starts(&script("other", "echo steam-optimizer 0.2.0"), "0.3.0").is_err());
        assert!(starts(&script("broken", "exit 1"), "0.3.0").is_err());
        assert!(starts(&tmp.path().join("missing"), "0.3.0").is_err());
    }

    #[test]
    fn the_old_program_is_kept_when_swapping() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let exe = tmp.path().join("steam-optimizer");
        let fresh = tmp.path().join("steam-optimizer.new");
        fs::write(&exe, "old").expect("write");
        fs::write(&fresh, "new").expect("write");
        swap(&exe, &fresh).expect("swap");
        assert_eq!(fs::read_to_string(&exe).expect("read"), "new");
        assert_eq!(fs::read_to_string(tmp.path().join("steam-optimizer.old")).expect("read"), "old");
        assert!(!fresh.exists());
    }
}
