//! Finding a game's save files and turning them into text the AI can
//! search, for the achievement check.
//!
//! Nothing here changes a save: the files are read, and decoded copies are
//! written into the app's own scratch folder. Only regular files inside the
//! game's own folders are read; links are never followed.

use std::collections::BTreeSet;
use std::fs;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use aes::cipher::{generic_array::GenericArray, BlockDecrypt, KeyInit};
use base64::Engine as _;

use crate::steam::GamePaths;

/// Saves larger than this are game data, not something to hand to the AI.
const MAX_FILE_BYTES: u64 = 8 * 1024 * 1024;
const MAX_TEXT_BYTES: usize = 6 * 1024 * 1024;
const MAX_DEPTH: usize = 6;
const MAX_ENTRIES: usize = 20_000;
/// How many files the AI is given, newest first.
pub const MAX_FILES: usize = 6;

/// Folder names that never hold saves.
const SKIP_DIRS: [&str; 10] = [
    "microsoft", "temp", "cache", "gpucache", "code cache", "shadercache", "crashes", "crashreports",
    "logs", "webcache",
];
/// File endings that are never a save worth reading.
const SKIP_ENDINGS: [&str; 12] =
    [".log", ".bak", ".tmp", ".dmp", ".png", ".jpg", ".jpeg", ".dll", ".exe", ".so", ".vdf", ".lnk"];

/// One save file, decoded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub path: PathBuf,
    /// Seconds since 1970 when it was last written.
    pub modified: u64,
    pub text: String,
}

/// A decoded copy in the scratch folder, as the AI is told about it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Copy {
    /// Path relative to the scratch folder, e.g. `saves/1-user1.dat.txt`.
    pub name: String,
    /// The save's own file name.
    pub original: String,
    pub modified: u64,
    pub lines: usize,
}

/// Where a game may keep its saves.
fn roots(paths: &GamePaths) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(prefix) = &paths.compatdata {
        for user in crate::steam::windows_users(prefix) {
            for part in ["AppData/LocalLow", "AppData/Local", "AppData/Roaming", "Documents", "Saved Games"] {
                roots.push(user.join(part));
            }
        }
    }
    roots.extend(paths.userdata.iter().cloned());
    roots.extend(paths.native_config.iter().cloned());
    // Of the install folder only folders that say they hold saves.
    let is_save_dir = |path: &Path| {
        path.file_name().is_some_and(|name| name.to_string_lossy().to_lowercase().starts_with("save"))
    };
    for dir in subdirs(&paths.install_dir) {
        if is_save_dir(&dir) {
            roots.push(dir);
        } else {
            roots.extend(subdirs(&dir).into_iter().filter(|dir| is_save_dir(dir)));
        }
    }
    roots
}

fn subdirs(dir: &Path) -> Vec<PathBuf> {
    fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| fs::symlink_metadata(path).is_ok_and(|meta| meta.is_dir()))
        .collect()
}

fn skipped(path: &Path) -> bool {
    let name = path.file_name().map(|name| name.to_string_lossy().to_lowercase()).unwrap_or_default();
    SKIP_ENDINGS.iter().any(|ending| name.ends_with(ending)) || name.contains(".bak")
}

/// The game's readable save files, newest first, at most [`MAX_FILES`].
/// Files with the same content (a game's own spare copies) are listed once.
pub fn find(paths: &GamePaths) -> Vec<Found> {
    let mut files: Vec<(u64, PathBuf)> = Vec::new();
    let mut budget = MAX_ENTRIES;
    let mut stack: Vec<(PathBuf, usize)> = roots(paths).into_iter().map(|root| (root, 0)).collect();
    while let Some((dir, depth)) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else { continue };
        for entry in entries.flatten() {
            if budget == 0 {
                break;
            }
            budget -= 1;
            let path = entry.path();
            // `symlink_metadata` describes a link itself, not its target.
            let Ok(meta) = fs::symlink_metadata(&path) else { continue };
            if meta.is_dir() {
                let name = entry.file_name().to_string_lossy().to_lowercase();
                if depth < MAX_DEPTH && !SKIP_DIRS.contains(&name.as_str()) {
                    stack.push((path, depth + 1));
                }
            } else if meta.is_file() && (16..=MAX_FILE_BYTES).contains(&meta.len()) && !skipped(&path) {
                let modified = meta
                    .modified()
                    .ok()
                    .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
                    .map_or(0, |since| since.as_secs());
                files.push((modified, path));
            }
        }
    }
    // Newest first; among equals the shorter name is the game's main file.
    files.sort_by(|a, b| {
        b.0.cmp(&a.0).then(a.1.as_os_str().len().cmp(&b.1.as_os_str().len())).then(a.1.cmp(&b.1))
    });

    let mut found: Vec<Found> = Vec::new();
    let mut seen = BTreeSet::new();
    // Decoding is the slow part; stop looking once enough files are found.
    for (modified, path) in files.into_iter().take(200) {
        if found.len() == MAX_FILES {
            break;
        }
        let Ok(bytes) = fs::read(&path) else { continue };
        let Some(text) = decode(&bytes) else { continue };
        if text.trim().is_empty() || !seen.insert(text.clone()) {
            continue;
        }
        found.push(Found { path, modified, text });
    }
    found
}

/// Write the decoded copies into `<workdir>/saves`, replacing what an
/// earlier check left there.
pub fn export(found: &[Found], workdir: &Path) -> Result<Vec<Copy>, String> {
    let dir = workdir.join("saves");
    match fs::remove_dir_all(&dir) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(format!("{}: {e}", dir.display())),
    }
    fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let mut copies = Vec::new();
    for (index, save) in found.iter().enumerate() {
        let original =
            save.path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
        // Only plain characters in the copy's name, whatever the save is called.
        let safe: String = original
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') { c } else { '_' })
            .collect();
        let file = format!("{}-{safe}.txt", index + 1);
        fs::write(dir.join(&file), &save.text).map_err(|e| format!("{file}: {e}"))?;
        copies.push(Copy {
            name: format!("saves/{file}"),
            original,
            modified: save.modified,
            lines: save.text.lines().count(),
        });
    }
    Ok(copies)
}

pub fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |since| since.as_secs())
}

/// The text of a save file, or `None` when it is a format this app cannot
/// read. Handles plain text, JSON on one line, gzip and zlib packing,
/// base64, and the scrambling Team Cherry's games use.
pub fn decode(bytes: &[u8]) -> Option<String> {
    decode_at(bytes, 0)
}

fn decode_at(bytes: &[u8], depth: usize) -> Option<String> {
    if depth > 4 || bytes.is_empty() {
        return None;
    }
    if bytes.starts_with(&[0x1F, 0x8B]) {
        let mut out = Vec::new();
        let read = flate2::read::GzDecoder::new(bytes).take(MAX_TEXT_BYTES as u64 + 1).read_to_end(&mut out);
        return read.ok().and_then(|_| decode_at(&out, depth + 1));
    }
    if bytes.len() > 2 && bytes[0] == 0x78 && matches!(bytes[1], 0x01 | 0x5E | 0x9C | 0xDA) {
        let mut out = Vec::new();
        let read = flate2::read::ZlibDecoder::new(bytes).take(MAX_TEXT_BYTES as u64 + 1).read_to_end(&mut out);
        if read.is_ok() {
            if let Some(text) = decode_at(&out, depth + 1) {
                return Some(text);
            }
        }
    }
    if let Some(text) = as_text(bytes) {
        let trimmed = text.trim();
        // A file that is nothing but base64 hides something else.
        if trimmed.len() >= 64 && trimmed.bytes().all(is_base64) {
            if let Some(inner) = unbase64(trimmed.as_bytes()).and_then(|raw| unwrap(&raw, depth)) {
                return Some(inner);
            }
        }
        return Some(pretty(text));
    }
    // Binary with one long base64 string inside (a .NET-serialized string).
    let run = bytes.split(|byte| !is_base64(*byte)).max_by_key(|run| run.len())?;
    if run.len() < 64 {
        return None;
    }
    unwrap(&unbase64(run)?, depth)
}

/// What decoded base64 holds: something readable, or Team Cherry's cipher.
fn unwrap(raw: &[u8], depth: usize) -> Option<String> {
    decode_at(raw, depth + 1).or_else(|| decode_at(&team_cherry(raw)?, depth + 1))
}

fn is_base64(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'/' | b'=')
}

fn unbase64(text: &[u8]) -> Option<Vec<u8>> {
    base64::engine::general_purpose::STANDARD.decode(text).ok()
}

/// UTF-8 or UTF-16 text; `None` for anything with control bytes in it.
fn as_text(bytes: &[u8]) -> Option<String> {
    if bytes.len() > MAX_TEXT_BYTES {
        return None;
    }
    let text = if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        let units: Vec<u16> = rest.chunks_exact(2).map(|pair| u16::from_le_bytes([pair[0], pair[1]])).collect();
        String::from_utf16(&units).ok()?
    } else {
        let bytes = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
        std::str::from_utf8(bytes).ok()?.to_owned()
    };
    let odd = text.chars().filter(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t')).count();
    (odd == 0).then_some(text)
}

/// JSON gets one value per line, so it can be searched line by line.
fn pretty(text: String) -> String {
    let start = text.trim_start();
    if !(start.starts_with('{') || start.starts_with('[')) {
        return text;
    }
    serde_json::from_str::<serde_json::Value>(&text)
        .ok()
        .and_then(|value| serde_json::to_string_pretty(&value).ok())
        .unwrap_or(text)
}

/// The key Hollow Knight and Silksong scramble their saves with. It is the
/// same on every PC and is what every save viewer for these games uses.
const TEAM_CHERRY_KEY: &[u8; 32] = b"UKu52ePUBwetZ9wNX88o54dnfKRu0T1l";

/// AES-256 in ECB mode with PKCS#7 padding.
fn team_cherry(raw: &[u8]) -> Option<Vec<u8>> {
    if raw.is_empty() || !raw.len().is_multiple_of(16) {
        return None;
    }
    let cipher = aes::Aes256::new(GenericArray::from_slice(TEAM_CHERRY_KEY));
    let mut out = raw.to_vec();
    for block in out.chunks_exact_mut(16) {
        cipher.decrypt_block(GenericArray::from_mut_slice(block));
    }
    let pad = usize::from(*out.last()?);
    if pad == 0 || pad > 16 || !out[out.len() - pad..].iter().all(|byte| usize::from(*byte) == pad) {
        return None;
    }
    out.truncate(out.len() - pad);
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use aes::cipher::BlockEncrypt;
    use std::io::Write as _;

    fn scramble(text: &str) -> Vec<u8> {
        let cipher = aes::Aes256::new(GenericArray::from_slice(TEAM_CHERRY_KEY));
        let mut raw = text.as_bytes().to_vec();
        let pad = 16 - raw.len() % 16;
        raw.extend(std::iter::repeat_n(pad as u8, pad));
        for block in raw.chunks_exact_mut(16) {
            cipher.encrypt_block(GenericArray::from_mut_slice(block));
        }
        let encoded = base64::engine::general_purpose::STANDARD.encode(raw);
        // The .NET wrapper: a binary header, the string, an end mark.
        let mut file = vec![0, 1, 0, 0, 0, 0xFF, 0xFF, 0xFF, 0xFF, 1, 0, 0, 0, 0, 0, 0, 0, 6, 1, 0, 0, 0, 0x98, 0xF9];
        file.extend(encoded.bytes());
        file.push(0x0B);
        file
    }

    #[test]
    fn reads_text_and_spreads_json_over_lines() {
        assert_eq!(decode(b"[Video]\nwidth=1920\n").as_deref(), Some("[Video]\nwidth=1920\n"));
        let json = decode(br#"{"playerData":{"killedCrawler":true,"geo":12}}"#).expect("text");
        assert!(json.lines().any(|line| line.trim().trim_end_matches(',') == r#""killedCrawler": true"#), "{json}");
        // Not a save this app can read.
        assert_eq!(decode(&[0, 159, 146, 150, 0, 1, 2, 3]), None);
        assert_eq!(decode(b""), None);
    }

    #[test]
    fn unpacks_gzip_and_base64() {
        let mut packer = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        packer.write_all(br#"{"level": 7}"#).expect("write");
        let packed = packer.finish().expect("finish");
        assert!(decode(&packed).expect("gzip").contains("\"level\": 7"));

        let text = r#"{"deaths": 3, "area": "Forgotten Crossroads", "charms": [1, 2, 3, 4, 5]}"#;
        let encoded = base64::engine::general_purpose::STANDARD.encode(text);
        assert!(decode(encoded.as_bytes()).expect("base64").contains("\"deaths\": 3"));
    }

    #[test]
    fn reads_a_team_cherry_save() {
        let save = scramble(r#"{"playerData":{"killedZote":false,"killedCrawler":true,"journalEntriesCompleted":159}}"#);
        let text = decode(&save).expect("decoded");
        assert!(text.contains("\"killedZote\": false"), "{text}");
        // A damaged file is refused rather than shown as rubbish.
        let mut broken = save.clone();
        let middle = broken.len() / 2;
        broken.truncate(middle);
        assert_eq!(decode(&broken), None);
    }

    #[test]
    fn finds_the_newest_saves_once_each() {
        let dir = tempfile::tempdir().expect("tempdir");
        let saves = dir.path().join("config");
        fs::create_dir_all(saves.join("Logs")).expect("mkdir");
        let body = r#"{"slot": 1, "note": "a save long enough to count as one"}"#;
        fs::write(saves.join("user1.dat"), body).expect("write");
        fs::write(saves.join("user1_copy.dat"), body).expect("write");
        fs::write(saves.join("Player.log"), "a log file that is long enough").expect("write");
        fs::write(saves.join("Logs/run.txt"), "inside a folder that is skipped").expect("write");
        fs::write(saves.join("tiny"), "x").expect("write");
        let paths = GamePaths { native_config: vec![saves.clone()], ..GamePaths::default() };
        let found = find(&paths);
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].path, saves.join("user1.dat"));

        let copies = export(&found, dir.path()).expect("export");
        assert_eq!(copies[0].name, "saves/1-user1.dat.txt");
        assert_eq!(copies[0].original, "user1.dat");
        assert!(dir.path().join(&copies[0].name).is_file());
        assert!(copies[0].lines > 1);
    }
}
