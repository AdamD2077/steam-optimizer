//! Applying config edits safely: validate the target, back up the original,
//! make the change, and record it so it can be undone.
//!
//! This is the only code in the app that writes to a game's files.
//!
//! Layout under the app's data folder:
//! ```text
//! changes.json                          journal of every applied change
//! backups/<appid>/<timestamp>/<id>-<file name>   original file contents
//! ```

mod diff;

use std::fs;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::agent::ConfigEdit;
use crate::fmt;

pub use diff::{diff, DiffKind, DiffLine};

/// Text config formats the app will edit and create.
const TEXT_EXTENSIONS: &[&str] = &[
    "ini", "cfg", "conf", "config", "json", "jsonc", "xml", "toml", "yaml", "yml", "txt", "lua",
    "vdf", "properties", "prefs", "settings", "ltx", "con", "sii",
];

/// Never edited, whatever they contain: programs, scripts, libraries,
/// archives, saves, databases, the Wine registry and media.
const DENIED_EXTENSIONS: &[&str] = &[
    "exe", "dll", "so", "dylib", "bin", "com", "scr", "sys", "drv", "msi", "appimage", "jar",
    "class", "wasm", "sh", "bash", "zsh", "fish", "py", "pl", "rb", "js", "bat", "cmd", "ps1",
    "desktop", "service", "dat", "sav", "save", "db", "sqlite", "reg", "pak", "vpk", "bsp", "pck",
    "arc", "bundle", "assets", "resource", "uasset", "umap", "zip", "7z", "rar", "tar", "gz",
    "xz", "zst", "png", "jpg", "jpeg", "dds", "tga", "bmp", "ttf", "otf", "bik", "mp4", "webm",
    "ogg", "wav", "mp3",
];

/// How far a file's extension is trusted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// A known text config format.
    Config,
    /// A game-specific extension such as `settings.celeste`. Editable only
    /// if the file already exists and its contents are plain text.
    Unknown,
}

/// A Proton prefix's `pfx/user.reg`: where Windows games keep the settings
/// they do not write to a file (Unity's PlayerPrefs, for one). It is the
/// one registry file that may be edited; `system.reg` and loose `.reg`
/// files never are.
pub fn is_user_registry(file: &Path) -> bool {
    file.file_name().is_some_and(|name| name == "user.reg")
        && file
            .parent()
            .and_then(Path::file_name)
            .is_some_and(|folder| folder == "pfx")
}

/// A registry edit may change values, but must leave the file's header and
/// its list of keys alone.
fn registry_edit_is_sane(before: &str, after: &str) -> bool {
    let keys = |text: &str| -> Vec<String> {
        text.lines().filter(|l| l.starts_with('[')).map(str::to_owned).collect()
    };
    before.starts_with("WINE REGISTRY")
        && before.lines().next() == after.lines().next()
        && keys(before) == keys(after)
}

/// Whether a file could be a settings file, by its name: a known text
/// config format or a game's own extension, never a program, library,
/// save or other game data.
pub fn may_be_config(file: &Path) -> bool {
    classify(file).is_some()
}

fn classify(file: &Path) -> Option<Kind> {
    if is_user_registry(file) {
        // Never created, and only edited as the text file it is.
        return Some(Kind::Unknown);
    }
    let extension = file.extension()?.to_str()?.to_ascii_lowercase();
    if TEXT_EXTENSIONS.contains(&extension.as_str()) {
        Some(Kind::Config)
    } else if DENIED_EXTENSIONS.contains(&extension.as_str()) {
        None
    } else {
        Some(Kind::Unknown)
    }
}

/// Config files are small; anything bigger is game data.
const MAX_FILE_BYTES: u64 = 5 * 1024 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum BackupError {
    #[error("{0} is not an absolute path")]
    NotAbsolute(PathBuf),
    #[error("{0} is outside this game's folders")]
    OutsideGame(PathBuf),
    #[error("{0} is not a config file the app will edit (programs, scripts, libraries, saves and game data are never touched)")]
    NotConfigFile(PathBuf),
    #[error("{0} is not a regular file")]
    NotAFile(PathBuf),
    #[error("{0} is too large to be a config file")]
    TooLarge(PathBuf),
    #[error("{0} is not a plain text (UTF-8) settings file")]
    NotText(PathBuf),
    #[error("this edit would change the structure of the Wine registry ({0}), not just a value")]
    BadRegistryEdit(PathBuf),
    #[error("{0} does not exist")]
    Missing(PathBuf),
    #[error("{0} already exists, so it will not be created")]
    AlreadyExists(PathBuf),
    #[error("the expected text was not found in {0}; the file has changed since the agent read it")]
    NoMatch(PathBuf),
    #[error("the text to replace appears {count} times in {file}, so the edit is ambiguous")]
    Ambiguous { file: PathBuf, count: usize },
    #[error("the edit would not change anything")]
    NoChange,
    #[error("change {0} is not in the journal")]
    UnknownChange(u64),
    #[error("this change has already been undone")]
    AlreadyUndone,
    #[error("{file} has changed since this edit was applied, so it cannot be undone on its own")]
    ChangedSince {
        file: PathBuf,
        /// The backup of the original, if there is one to restore instead.
        backup: Option<PathBuf>,
    },
    #[error("{0}")]
    Steam(String),
    #[error("{action} {path}: {source}")]
    Io {
        action: &'static str,
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("the change journal {path} is damaged: {source}")]
    Journal {
        path: PathBuf,
        #[source]
        source: serde_json::Error,
    },
}

fn io<'a>(action: &'static str, path: &'a Path) -> impl FnOnce(std::io::Error) -> BackupError + 'a {
    move |source| BackupError::Io {
        action,
        path: path.to_owned(),
        source,
    }
}

/// What a journal entry changed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChangeKind {
    /// A text replacement in one of the game's config files.
    #[default]
    File,
    /// The game's launch options in Steam's `localconfig.vdf`.
    LaunchOptions,
    /// The game's Proton build in Steam's `config.vdf`.
    Proton,
}

/// One applied edit, as stored in the journal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Change {
    pub id: u64,
    #[serde(default)]
    pub kind: ChangeKind,
    pub appid: u32,
    /// Unix seconds.
    pub applied_at: u64,
    pub file: PathBuf,
    pub key: String,
    pub old_value: Option<String>,
    pub new_value: String,
    pub match_text: String,
    pub replace_text: String,
    /// Copy of the file before the edit; `None` if the edit created the file.
    pub backup: Option<PathBuf>,
    #[serde(default)]
    pub undone_at: Option<u64>,
}

impl Change {
    pub fn is_active(&self) -> bool {
        self.undone_at.is_none()
    }
}

/// Resolve `file` and check that the app may edit it: inside one of the
/// game's folders (after following symlinks), a known text extension.
/// Returns the canonical path.
pub fn check_target(file: &Path, allowed_roots: &[&Path]) -> Result<PathBuf, BackupError> {
    if !file.is_absolute() {
        return Err(BackupError::NotAbsolute(file.to_owned()));
    }
    if file.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err(BackupError::OutsideGame(file.to_owned()));
    }
    let Some(kind) = classify(file) else {
        return Err(BackupError::NotConfigFile(file.to_owned()));
    };

    // Resolve symlinks before comparing, so a link inside the game folder
    // cannot point the edit at a file outside it.
    let resolved = match fs::canonicalize(file) {
        Ok(path) => path,
        Err(_) => {
            // New file: its folder must exist and be inside the game.
            let (Some(parent), Some(name)) = (file.parent(), file.file_name()) else {
                return Err(BackupError::OutsideGame(file.to_owned()));
            };
            if file.is_symlink() {
                // A dangling link: creating it would write wherever it points.
                return Err(BackupError::NotAFile(file.to_owned()));
            }
            if kind == Kind::Unknown {
                // Only known config formats may be created from nothing.
                return Err(BackupError::NotConfigFile(file.to_owned()));
            }
            fs::canonicalize(parent)
                .map_err(|_| BackupError::Missing(parent.to_owned()))?
                .join(name)
        }
    };
    let inside = allowed_roots
        .iter()
        .filter_map(|root| fs::canonicalize(root).ok())
        .any(|root| resolved.starts_with(&root) && resolved != root);
    if !inside {
        return Err(BackupError::OutsideGame(file.to_owned()));
    }
    Ok(resolved)
}

/// The text of a settings file the app may edit, or `None` if it may not
/// be touched or cannot be read.
pub fn read_target(file: &Path, allowed_roots: &[&Path]) -> Option<String> {
    let file = check_target(file, allowed_roots).ok()?;
    read_text(&file).ok()
}

/// Whether `text` holds `wanted` exactly once, allowing for different
/// whitespace at the ends of its lines.
pub fn holds(text: &str, wanted: &str) -> bool {
    match text.matches(wanted).count() {
        1 => true,
        0 => loosen(text, wanted, wanted).is_some(),
        _ => false,
    }
}

/// Read a config file, refusing anything that is not small UTF-8 text.
fn read_text(path: &Path) -> Result<String, BackupError> {
    let meta = fs::metadata(path).map_err(io("reading", path))?;
    if !meta.is_file() {
        return Err(BackupError::NotAFile(path.to_owned()));
    }
    if meta.len() > MAX_FILE_BYTES {
        return Err(BackupError::TooLarge(path.to_owned()));
    }
    let bytes = fs::read(path).map_err(io("reading", path))?;
    // A NUL byte means binary data; "#!" means a script, which is a program
    // even though it is text.
    if bytes.contains(&0) || bytes.starts_with(b"#!") {
        return Err(BackupError::NotText(path.to_owned()));
    }
    String::from_utf8(bytes).map_err(|_| BackupError::NotText(path.to_owned()))
}

/// Replace the single occurrence of `from` in `text`.
fn replace_once(text: &str, from: &str, to: &str, file: &Path) -> Result<String, BackupError> {
    match text.matches(from).count() {
        0 => Err(BackupError::NoMatch(file.to_owned())),
        1 => Ok(text.replacen(from, to, 1)),
        count => Err(BackupError::Ambiguous {
            file: file.to_owned(),
            count,
        }),
    }
}

/// What applying an edit would do, without touching anything.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Preview {
    /// Canonical path of the file.
    pub file: PathBuf,
    /// Current contents; `None` if the file will be created.
    pub before: Option<String>,
    pub after: String,
}

/// The same edit with its text corrected to what the file really contains.
///
/// Models often copy a line with the wrong indentation or line endings, so
/// an exact search fails although the lines are plainly there. If the
/// edit's lines match exactly one run of lines in the file once leading and
/// trailing whitespace is ignored, the file's own text is used instead.
/// Anything else is returned unchanged and reported by `preview`.
pub fn resolve(edit: &ConfigEdit, allowed_roots: &[&Path]) -> ConfigEdit {
    let fixed = || {
        if edit.match_text.is_empty() {
            return None;
        }
        let file = check_target(Path::new(&edit.file), allowed_roots).ok()?;
        let text = read_text(&file).ok()?;
        if text.contains(&edit.match_text) {
            return None;
        }
        loosen(&text, &edit.match_text, &edit.replace_text)
    };
    match fixed() {
        Some((match_text, replace_text)) => ConfigEdit {
            match_text,
            replace_text,
            ..edit.clone()
        },
        None => edit.clone(),
    }
}

fn indent(line: &str) -> &str {
    &line[..line.len() - line.trim_start().len()]
}

/// Find `wanted` in `text` line by line, ignoring whitespace at the ends of
/// each line, and rewrite `replacement` with the file's own indentation.
fn loosen(text: &str, wanted: &str, replacement: &str) -> Option<(String, String)> {
    let file: Vec<&str> = text.split_inclusive('\n').collect();
    let wanted: Vec<&str> = wanted.lines().collect();
    if wanted.iter().all(|line| line.trim().is_empty()) {
        return None;
    }
    let matches_at = |start: usize| {
        wanted.iter().zip(&file[start..]).all(|(want, have)| want.trim() == have.trim())
    };
    let mut starts = (0..=file.len().checked_sub(wanted.len())?).filter(|i| matches_at(*i));
    let start = starts.next()?;
    if starts.next().is_some() {
        return None; // ambiguous: not safe to guess
    }
    let found = &file[start..start + wanted.len()];
    let ending = if found[0].ends_with("\r\n") { "\r\n" } else { "\n" };
    let strip = |line: &str| line.trim_end_matches(['\r', '\n']).to_owned();

    if replacement.trim().is_empty() {
        // The lines are being deleted: take their line endings with them.
        return Some((found.concat(), String::new()));
    }
    let lines: Vec<String> = replacement
        .lines()
        .map(|line| {
            // A line that is kept comes back exactly as the file has it.
            if let Some(kept) = wanted.iter().position(|w| w.trim() == line.trim()) {
                return strip(found[kept]);
            }
            // A new line gets the file's indentation for its level.
            let level = wanted
                .iter()
                .position(|w| indent(w) == indent(line))
                .unwrap_or(0);
            format!("{}{}", indent(found[level]), line.trim())
        })
        .collect();
    Some((strip(&found.concat()), lines.join(ending)))
}

pub fn preview(edit: &ConfigEdit, allowed_roots: &[&Path]) -> Result<Preview, BackupError> {
    let file = check_target(Path::new(&edit.file), allowed_roots)?;
    if edit.match_text.is_empty() {
        // Create a new file.
        if file.exists() {
            return Err(BackupError::AlreadyExists(file));
        }
        if edit.replace_text.is_empty() {
            return Err(BackupError::NoChange);
        }
        return Ok(Preview {
            file,
            before: None,
            after: edit.replace_text.clone(),
        });
    }
    if !file.exists() {
        return Err(BackupError::Missing(file));
    }
    if edit.match_text == edit.replace_text {
        return Err(BackupError::NoChange);
    }
    let before = read_text(&file)?;
    let after = replace_once(&before, &edit.match_text, &edit.replace_text, &file)?;
    if is_user_registry(&file) && !registry_edit_is_sane(&before, &after) {
        return Err(BackupError::BadRegistryEdit(file));
    }
    Ok(Preview {
        file,
        before: Some(before),
        after,
    })
}

/// The app's backup folder and change journal.
#[derive(Debug, Clone)]
pub struct Store {
    root: PathBuf,
}

impl Store {
    /// A store rooted at the app's data folder.
    pub fn at(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    fn journal_path(&self) -> PathBuf {
        self.root.join("changes.json")
    }

    /// Every recorded change, oldest first.
    pub fn changes(&self) -> Result<Vec<Change>, BackupError> {
        let path = self.journal_path();
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(io("reading", &path)(e)),
        };
        serde_json::from_str(&text).map_err(|source| BackupError::Journal { path, source })
    }

    fn write_journal(&self, changes: &[Change]) -> Result<(), BackupError> {
        let path = self.journal_path();
        fs::create_dir_all(&self.root).map_err(io("creating", &self.root))?;
        let json = serde_json::to_string_pretty(changes).map_err(|source| BackupError::Journal {
            path: path.clone(),
            source,
        })?;
        // Write then rename, so a crash cannot leave half a journal.
        let tmp = path.with_extension("json.tmp");
        fs::write(&tmp, json).map_err(io("writing", &tmp))?;
        fs::rename(&tmp, &path).map_err(io("writing", &path))
    }

    /// Copy `file` into a new timestamped backup folder.
    fn back_up(&self, appid: u32, id: u64, file: &Path, now: u64) -> Result<PathBuf, BackupError> {
        let dir = self
            .root
            .join("backups")
            .join(appid.to_string())
            .join(fmt::stamp(now));
        fs::create_dir_all(&dir).map_err(io("creating", &dir))?;
        let name = file
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "file".to_owned());
        let backup = dir.join(format!("{id}-{name}"));
        fs::copy(file, &backup).map_err(io("backing up", file))?;
        Ok(backup)
    }

    /// Apply one edit: validate, back up, write, record. Nothing is written
    /// to the game's file unless the backup has succeeded first.
    pub fn apply(
        &self,
        appid: u32,
        edit: &ConfigEdit,
        allowed_roots: &[&Path],
        now: u64,
    ) -> Result<Change, BackupError> {
        // Read the journal first: if it is damaged, stop before changing a
        // file we could then not record.
        let mut changes = self.changes()?;
        let preview = preview(edit, allowed_roots)?;
        let id = changes.iter().map(|c| c.id).max().unwrap_or(0) + 1;

        let backup = match &preview.before {
            Some(_) => Some(self.back_up(appid, id, &preview.file, now)?),
            None => None,
        };
        match &preview.before {
            // Overwrite in place: keeps the file's permissions and owner.
            Some(_) => fs::write(&preview.file, &preview.after),
            // `create_new` fails rather than follow a link or clobber a file
            // that appeared since the check.
            None => fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&preview.file)
                .and_then(|mut f| std::io::Write::write_all(&mut f, preview.after.as_bytes())),
        }
        .map_err(io("writing", &preview.file))?;

        let change = Change {
            id,
            kind: ChangeKind::File,
            appid,
            applied_at: now,
            file: preview.file,
            key: edit.key.clone(),
            old_value: edit.old_value.clone(),
            new_value: edit.new_value.clone(),
            match_text: edit.match_text.clone(),
            replace_text: edit.replace_text.clone(),
            backup,
            undone_at: None,
        };
        changes.push(change.clone());
        self.write_journal(&changes)?;
        Ok(change)
    }

    /// Change one of Steam's own settings: back up Steam's config file,
    /// run `write` to change it, and record the change. `file` is the Steam
    /// config file `write` is about to modify.
    #[allow(clippy::too_many_arguments)] // one call site; a struct would only rename them
    pub fn apply_steam(
        &self,
        appid: u32,
        kind: ChangeKind,
        file: &Path,
        old_value: Option<String>,
        new_value: String,
        now: u64,
        write: impl FnOnce() -> Result<(), String>,
    ) -> Result<Change, BackupError> {
        let mut changes = self.changes()?;
        let id = changes.iter().map(|c| c.id).max().unwrap_or(0) + 1;
        let backup = self.back_up(appid, id, file, now)?;
        write().map_err(BackupError::Steam)?;
        let change = Change {
            id,
            kind,
            appid,
            applied_at: now,
            file: file.to_owned(),
            key: match kind {
                ChangeKind::Proton => "Proton version",
                ChangeKind::LaunchOptions | ChangeKind::File => "Steam launch options",
            }
            .to_owned(),
            old_value,
            new_value,
            match_text: String::new(),
            replace_text: String::new(),
            backup: Some(backup),
            undone_at: None,
        };
        changes.push(change.clone());
        self.write_journal(&changes)?;
        Ok(change)
    }

    /// Undo a Steam setting change: `write` puts the old value back, then
    /// the change is marked undone.
    pub fn undo_steam(
        &self,
        id: u64,
        now: u64,
        write: impl FnOnce(&Change) -> Result<(), String>,
    ) -> Result<Change, BackupError> {
        let mut changes = self.changes()?;
        let index = Self::find(&changes, id)?;
        write(&changes[index]).map_err(BackupError::Steam)?;
        changes[index].undone_at = Some(now);
        let change = changes[index].clone();
        self.write_journal(&changes)?;
        Ok(change)
    }

    fn find(changes: &[Change], id: u64) -> Result<usize, BackupError> {
        let index = changes
            .iter()
            .position(|c| c.id == id)
            .ok_or(BackupError::UnknownChange(id))?;
        if changes[index].is_active() {
            Ok(index)
        } else {
            Err(BackupError::AlreadyUndone)
        }
    }

    /// Undo one change by reversing just that edit, so later edits to the
    /// same file (by this app, the game or the user) are kept. Fails with
    /// [`BackupError::ChangedSince`] if the edited text is no longer there.
    pub fn undo(&self, id: u64, allowed_roots: &[&Path], now: u64) -> Result<Change, BackupError> {
        let mut changes = self.changes()?;
        let index = Self::find(&changes, id)?;
        let change = &changes[index];
        let file = check_target(&change.file, allowed_roots)?;
        let changed_since = || BackupError::ChangedSince {
            file: file.clone(),
            backup: change.backup.clone(),
        };

        if change.backup.is_none() {
            // The edit created the file; remove it if it is still as written.
            match read_text(&file) {
                Ok(text) if text == change.replace_text => {
                    fs::remove_file(&file).map_err(io("removing", &file))?;
                }
                Ok(_) | Err(BackupError::NotText(_)) => return Err(changed_since()),
                // Already gone: nothing left to undo.
                Err(BackupError::Io { source, .. })
                    if source.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e),
            }
        } else {
            let text = read_text(&file).map_err(|e| match e {
                BackupError::NotText(_) => changed_since(),
                other => other,
            })?;
            if change.replace_text.is_empty() {
                // The edit deleted text; there is nothing to search for.
                return Err(changed_since());
            }
            let restored = replace_once(&text, &change.replace_text, &change.match_text, &file)
                .map_err(|_| changed_since())?;
            fs::write(&file, restored).map_err(io("writing", &file))?;
        }

        changes[index].undone_at = Some(now);
        let change = changes[index].clone();
        self.write_journal(&changes)?;
        Ok(change)
    }

    /// Put the backed-up original back, replacing the whole file. The
    /// current contents are backed up first. Later edits to the same file
    /// are lost, so this is only offered when [`Store::undo`] cannot work.
    pub fn restore_backup(
        &self,
        id: u64,
        allowed_roots: &[&Path],
        now: u64,
    ) -> Result<Change, BackupError> {
        let mut changes = self.changes()?;
        let index = Self::find(&changes, id)?;
        let change = &changes[index];
        let file = check_target(&change.file, allowed_roots)?;
        let Some(backup) = &change.backup else {
            return Err(BackupError::Missing(file));
        };
        let original = fs::read(backup).map_err(io("reading", backup))?;
        if file.exists() {
            self.back_up(change.appid, id, &file, now)?;
        }
        fs::write(&file, original).map_err(io("writing", &file))?;

        changes[index].undone_at = Some(now);
        let change = changes[index].clone();
        self.write_journal(&changes)?;
        Ok(change)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixture {
        _tmp: tempfile::TempDir,
        game: PathBuf,
        outside: PathBuf,
        store: Store,
    }

    fn fixture() -> Fixture {
        let tmp = tempfile::tempdir().expect("tempdir");
        // Canonical, so paths compare equal on systems where /tmp is a link.
        let base = fs::canonicalize(tmp.path()).expect("canonicalize");
        let game = base.join("game");
        let outside = base.join("outside");
        fs::create_dir_all(game.join("cfg")).expect("mkdir");
        fs::create_dir_all(&outside).expect("mkdir");
        Fixture {
            store: Store::at(base.join("data")),
            _tmp: tmp,
            game,
            outside,
        }
    }

    fn edit(file: &Path, from: &str, to: &str) -> ConfigEdit {
        ConfigEdit {
            file: file.display().to_string(),
            key: "Key".into(),
            old_value: Some("old".into()),
            new_value: "new".into(),
            match_text: from.into(),
            replace_text: to.into(),
            reason: "because".into(),
        }
    }

    const INI: &str = "[Graphics]\nShadows=1\nTextures=2\n[Audio]\nVolume=1\n";

    #[test]
    fn apply_backs_up_then_edits_and_undo_reverses_it() {
        let f = fixture();
        let file = f.game.join("cfg/settings.ini");
        fs::write(&file, INI).expect("write");
        let roots = [f.game.as_path()];

        let change = f
            .store
            .apply(730, &edit(&file, "Shadows=1", "Shadows=3"), &roots, 1_796_000_000)
            .expect("apply");
        assert_eq!(fs::read_to_string(&file).expect("read"), INI.replace("Shadows=1", "Shadows=3"));

        let backup = change.backup.clone().expect("backup path");
        assert_eq!(fs::read_to_string(&backup).expect("read backup"), INI);
        assert!(backup.starts_with(f.store.root.join("backups/730")), "{backup:?}");
        assert!(backup.to_string_lossy().contains("20261130-"), "timestamped: {backup:?}");
        assert_eq!(f.store.changes().expect("journal"), std::slice::from_ref(&change));

        let undone = f.store.undo(change.id, &roots, 1_796_000_100).expect("undo");
        assert_eq!(undone.undone_at, Some(1_796_000_100));
        assert_eq!(fs::read_to_string(&file).expect("read"), INI);
        assert!(matches!(
            f.store.undo(change.id, &roots, 0),
            Err(BackupError::AlreadyUndone)
        ));
        assert!(matches!(f.store.undo(99, &roots, 0), Err(BackupError::UnknownChange(99))));
    }

    #[test]
    fn undo_keeps_later_edits_to_the_same_file() {
        let f = fixture();
        let file = f.game.join("cfg/settings.ini");
        fs::write(&file, INI).expect("write");
        let roots = [f.game.as_path()];

        let first = f.store.apply(1, &edit(&file, "Shadows=1", "Shadows=3"), &roots, 10).expect("first");
        let second = f.store.apply(1, &edit(&file, "Textures=2", "Textures=4"), &roots, 20).expect("second");
        assert_ne!(first.id, second.id);
        assert_ne!(first.backup, second.backup);
        // The game rewrites another part of the file in the meantime.
        let current = fs::read_to_string(&file).expect("read").replace("Volume=1", "Volume=0");
        fs::write(&file, current).expect("write");

        f.store.undo(first.id, &roots, 30).expect("undo first");
        assert_eq!(
            fs::read_to_string(&file).expect("read"),
            "[Graphics]\nShadows=1\nTextures=4\n[Audio]\nVolume=0\n"
        );
    }

    #[test]
    fn undo_refuses_when_the_edit_is_gone_and_restore_puts_the_original_back() {
        let f = fixture();
        let file = f.game.join("cfg/settings.ini");
        fs::write(&file, INI).expect("write");
        let roots = [f.game.as_path()];
        let change = f.store.apply(1, &edit(&file, "Shadows=1", "Shadows=3"), &roots, 10).expect("apply");

        // The game overwrote our value.
        fs::write(&file, INI.replace("Shadows=1", "Shadows=2")).expect("write");
        match f.store.undo(change.id, &roots, 20) {
            Err(BackupError::ChangedSince { backup, .. }) => assert_eq!(backup, change.backup),
            other => panic!("unexpected: {other:?}"),
        }
        assert!(f.store.changes().expect("journal")[0].is_active(), "failed undo records nothing");

        let restored = f.store.restore_backup(change.id, &roots, 86_400 + 20).expect("restore");
        assert!(!restored.is_active());
        assert_eq!(fs::read_to_string(&file).expect("read"), INI);
        // The overwritten contents were kept too.
        let safety = f.store.root.join("backups/1").join(fmt::stamp(86_400 + 20));
        let kept = fs::read_dir(&safety).expect("safety dir").flatten().next().expect("one file");
        assert!(fs::read_to_string(kept.path()).expect("read").contains("Shadows=2"));
    }

    #[test]
    fn creates_a_new_file_and_undo_removes_it() {
        let f = fixture();
        let file = f.game.join("dxvk.conf");
        let roots = [f.game.as_path()];
        let change = f
            .store
            .apply(1, &edit(&file, "", "dxvk.enableAsync = true\n"), &roots, 10)
            .expect("create");
        assert_eq!(change.backup, None);
        assert_eq!(fs::read_to_string(&file).expect("read"), "dxvk.enableAsync = true\n");

        // Creating over an existing file is refused.
        assert!(matches!(
            f.store.apply(1, &edit(&file, "", "x"), &roots, 11),
            Err(BackupError::AlreadyExists(_))
        ));

        f.store.undo(change.id, &roots, 20).expect("undo");
        assert!(!file.exists());
    }

    #[test]
    fn undo_of_a_created_file_refuses_if_it_was_edited() {
        let f = fixture();
        let file = f.game.join("dxvk.conf");
        let roots = [f.game.as_path()];
        let change = f.store.apply(1, &edit(&file, "", "a = 1\n"), &roots, 10).expect("create");
        fs::write(&file, "a = 1\nb = 2\n").expect("write");
        assert!(matches!(
            f.store.undo(change.id, &roots, 20),
            Err(BackupError::ChangedSince { backup: None, .. })
        ));
        assert!(file.exists());
    }

    #[test]
    fn refuses_files_outside_the_game() {
        let f = fixture();
        let roots = [f.game.as_path()];
        let secret = f.outside.join("secret.ini");
        fs::write(&secret, "token=1\n").expect("write");

        let cases = [
            secret.clone(),
            f.game.join("../outside/secret.ini"),
            f.game.join("cfg/../../outside/secret.ini"),
            PathBuf::from("relative/settings.ini"),
            f.outside.join("new.ini"),
        ];
        for path in cases {
            let result = f.store.apply(1, &edit(&path, "token=1", "token=2"), &roots, 10);
            assert!(
                matches!(result, Err(BackupError::OutsideGame(_) | BackupError::NotAbsolute(_))),
                "{path:?} -> {result:?}"
            );
        }
        assert_eq!(fs::read_to_string(&secret).expect("read"), "token=1\n");
        assert!(f.store.changes().expect("journal").is_empty());
    }

    #[test]
    fn refuses_symlinks_that_leave_the_game() {
        let f = fixture();
        let roots = [f.game.as_path()];
        let secret = f.outside.join("secret.ini");
        fs::write(&secret, "token=1\n").expect("write");

        // A file link, a folder link, and a dangling link for a "new" file.
        std::os::unix::fs::symlink(&secret, f.game.join("link.ini")).expect("symlink");
        std::os::unix::fs::symlink(&f.outside, f.game.join("linkdir")).expect("symlink");
        std::os::unix::fs::symlink(f.outside.join("created.ini"), f.game.join("dangling.ini"))
            .expect("symlink");

        for (path, from) in [
            (f.game.join("link.ini"), "token=1"),
            (f.game.join("linkdir/secret.ini"), "token=1"),
            (f.game.join("linkdir/new.ini"), ""),
            (f.game.join("dangling.ini"), ""),
        ] {
            let result = f.store.apply(1, &edit(&path, from, "token=2"), &roots, 10);
            assert!(
                matches!(result, Err(BackupError::OutsideGame(_) | BackupError::NotAFile(_))),
                "{path:?} -> {result:?}"
            );
        }
        assert_eq!(fs::read_to_string(&secret).expect("read"), "token=1\n");
        assert!(!f.outside.join("created.ini").exists());
        assert!(!f.outside.join("new.ini").exists());
    }

    #[test]
    fn a_symlink_that_stays_inside_the_game_is_fine() {
        let f = fixture();
        let roots = [f.game.as_path()];
        let real = f.game.join("cfg/settings.ini");
        fs::write(&real, INI).expect("write");
        std::os::unix::fs::symlink(&real, f.game.join("alias.ini")).expect("symlink");
        let change = f
            .store
            .apply(1, &edit(&f.game.join("alias.ini"), "Shadows=1", "Shadows=0"), &roots, 10)
            .expect("apply");
        assert_eq!(change.file, real, "journal records the real file");
    }

    #[test]
    fn the_prefix_registry_takes_value_edits_only() {
        let f = fixture();
        let pfx = f.game.join("pfx");
        fs::create_dir_all(&pfx).expect("mkdir");
        let roots = [f.game.as_path()];
        let registry = "WINE REGISTRY Version 2\n;; All keys relative to \\\\User\n\n\
            [Software\\\\Team\\\\Game] 1796745093\n#time=1dd\n\"VSync_h1\"=dword:00000000\n\n\
            [Software\\\\Wine] 1796745093\n\"Version\"=\"win10\"\n";
        let user = pfx.join("user.reg");
        fs::write(&user, registry).expect("write");

        // A value changes; undo puts it back.
        let change = f
            .store
            .apply(1, &edit(&user, "\"VSync_h1\"=dword:00000000", "\"VSync_h1\"=dword:00000001"), &roots, 10)
            .expect("apply");
        assert!(fs::read_to_string(&user).expect("read").contains("dword:00000001"));
        assert_eq!(fs::read_to_string(change.backup.as_ref().expect("backup")).expect("read"), registry);
        f.store.undo(change.id, &roots, 20).expect("undo");
        assert_eq!(fs::read_to_string(&user).expect("read"), registry);

        // Removing or renaming a key, or touching the header, is refused.
        for (from, to) in [
            ("[Software\\\\Wine] 1796745093\n", ""),
            ("[Software\\\\Team\\\\Game]", "[Software\\\\Team\\\\Other]"),
            ("WINE REGISTRY Version 2", "WINE REGISTRY Version 3"),
            ("\"Version\"=\"win10\"", "\"Version\"=\"win10\"\n[Software\\\\Evil] 1"),
        ] {
            let result = f.store.apply(1, &edit(&user, from, to), &roots, 30);
            assert!(matches!(result, Err(BackupError::BadRegistryEdit(_))), "{from:?} -> {result:?}");
        }
        assert_eq!(fs::read_to_string(&user).expect("read"), registry);

        // Other registry files, and a user.reg that is not a prefix's, stay off limits.
        for other in [pfx.join("system.reg"), pfx.join("userdef.reg"), f.game.join("user.reg")] {
            fs::write(&other, registry).expect("write");
            let result = f.store.apply(1, &edit(&other, "dword:00000000", "dword:00000001"), &roots, 40);
            assert!(matches!(result, Err(BackupError::NotConfigFile(_))), "{other:?} -> {result:?}");
        }
        // It cannot be created from nothing.
        fs::remove_file(&user).expect("remove");
        assert!(f.store.apply(1, &edit(&user, "", "WINE REGISTRY Version 2\n"), &roots, 50).is_err());
    }

    #[test]
    fn refuses_executables_libraries_and_binary_content() {
        let f = fixture();
        let roots = [f.game.as_path()];
        for name in ["game.exe", "libfoo.so", "data.pak", "run.sh", "noextension", "save.dat", "user.reg"] {
            let path = f.game.join(name);
            fs::write(&path, "Shadows=1\n").expect("write");
            let result = f.store.apply(1, &edit(&path, "Shadows=1", "Shadows=3"), &roots, 10);
            assert!(matches!(result, Err(BackupError::NotConfigFile(_))), "{name} -> {result:?}");
            assert_eq!(fs::read_to_string(&path).expect("read"), "Shadows=1\n");
        }

        let binary = f.game.join("binary.cfg");
        fs::write(&binary, b"Shadows=1\0\xff\xfe").expect("write");
        assert!(matches!(
            f.store.apply(1, &edit(&binary, "Shadows=1", "Shadows=3"), &roots, 10),
            Err(BackupError::NotText(_))
        ));

        let folder = f.game.join("folder.ini");
        fs::create_dir(&folder).expect("mkdir");
        assert!(matches!(
            f.store.apply(1, &edit(&folder, "a", "b"), &roots, 10),
            Err(BackupError::NotAFile(_))
        ));
        // A script is refused by its contents even with a harmless extension.
        let script = f.game.join("launch.celeste");
        fs::write(&script, "#!/bin/sh\nShadows=1\n").expect("write");
        assert!(matches!(
            f.store.apply(1, &edit(&script, "Shadows=1", "Shadows=3"), &roots, 10),
            Err(BackupError::NotText(_))
        ));
        // Upper-case extensions are still recognised.
        let upper = f.game.join("SETTINGS.INI");
        fs::write(&upper, "Shadows=1\n").expect("write");
        f.store.apply(1, &edit(&upper, "Shadows=1", "Shadows=3"), &roots, 10).expect("apply");
    }

    #[test]
    fn game_specific_extensions_are_editable_only_as_existing_text() {
        let f = fixture();
        let roots = [f.game.as_path()];
        // Celeste keeps its settings as XML in "settings.celeste".
        let file = f.game.join("settings.celeste");
        fs::write(&file, "<Settings>\n  <VSync>true</VSync>\n</Settings>\n").expect("write");
        let change = f
            .store
            .apply(1, &edit(&file, "  <VSync>true</VSync>", "  <VSync>false</VSync>"), &roots, 10)
            .expect("apply");
        assert!(fs::read_to_string(&file).expect("read").contains("<VSync>false</VSync>"));
        f.store.undo(change.id, &roots, 20).expect("undo");

        // Creating a file with an unknown extension is refused...
        assert!(matches!(
            f.store.apply(1, &edit(&f.game.join("new.celeste"), "", "x"), &roots, 10),
            Err(BackupError::NotConfigFile(_))
        ));
        assert!(!f.game.join("new.celeste").exists());
        // ...and so is a binary file hiding behind one.
        let blob = f.game.join("blob.celeste");
        fs::write(&blob, b"VSync=1\0\x01\x02").expect("write");
        assert!(matches!(
            f.store.apply(1, &edit(&blob, "VSync=1", "VSync=0"), &roots, 10),
            Err(BackupError::NotText(_))
        ));
    }

    #[test]
    fn refuses_missing_ambiguous_and_no_op_edits() {
        let f = fixture();
        let roots = [f.game.as_path()];
        let file = f.game.join("cfg/settings.ini");
        fs::write(&file, "Quality=1\nQuality=1\n").expect("write");

        let apply = |from: &str, to: &str| f.store.apply(1, &edit(&file, from, to), &roots, 10);
        assert!(matches!(apply("Missing=1", "Missing=2"), Err(BackupError::NoMatch(_))));
        assert!(matches!(
            apply("Quality=1", "Quality=2"),
            Err(BackupError::Ambiguous { count: 2, .. })
        ));
        assert!(matches!(apply("Quality=1", "Quality=1"), Err(BackupError::NoChange)));
        assert!(matches!(
            f.store.apply(1, &edit(&f.game.join("cfg/none.ini"), "a", "b"), &roots, 10),
            Err(BackupError::Missing(_))
        ));

        assert_eq!(fs::read_to_string(&file).expect("read"), "Quality=1\nQuality=1\n");
        assert!(f.store.changes().expect("journal").is_empty());
        assert!(!f.store.root.join("backups").exists(), "no backup for a refused edit");
    }

    #[test]
    fn steam_settings_are_backed_up_recorded_and_undone() {
        let f = fixture();
        let config = f.outside.join("localconfig.vdf");
        fs::write(&config, "old contents").expect("write");

        let change = f
            .store
            .apply_steam(730, ChangeKind::LaunchOptions, &config, None, "-novid".into(), 10, || {
                fs::write(&config, "new contents").map_err(|e| e.to_string())
            })
            .expect("apply");
        assert_eq!(change.kind, ChangeKind::LaunchOptions);
        assert_eq!(change.key, "Steam launch options");
        let backup = change.backup.clone().expect("backup");
        assert_eq!(fs::read_to_string(&backup).expect("read"), "old contents", "backed up before the write");

        // A failed write records nothing, but the backup was still taken first.
        let failed = f.store.apply_steam(730, ChangeKind::Proton, &config, None, "x".into(), 11, || {
            Err("Steam is running".to_owned())
        });
        assert!(matches!(failed, Err(BackupError::Steam(m)) if m == "Steam is running"));
        assert_eq!(f.store.changes().expect("journal").len(), 1);

        // A failed undo leaves the change active.
        assert!(f.store.undo_steam(change.id, 20, |_| Err("nope".to_owned())).is_err());
        assert!(f.store.changes().expect("journal")[0].is_active());

        let undone = f
            .store
            .undo_steam(change.id, 30, |c| {
                assert_eq!(c.old_value, None);
                Ok(())
            })
            .expect("undo");
        assert_eq!(undone.undone_at, Some(30));
        assert!(matches!(f.store.undo_steam(change.id, 40, |_| Ok(())), Err(BackupError::AlreadyUndone)));
    }

    #[test]
    fn old_journals_without_a_kind_still_load() {
        let f = fixture();
        fs::create_dir_all(&f.store.root).expect("mkdir");
        fs::write(
            f.store.journal_path(),
            r#"[{"id":1,"appid":5,"applied_at":1,"file":"/x.ini","key":"k","old_value":null,
                "new_value":"v","match_text":"a","replace_text":"b","backup":null}]"#,
        )
        .expect("write");
        let changes = f.store.changes().expect("journal");
        assert_eq!(changes[0].kind, ChangeKind::File);
        assert!(changes[0].is_active());
    }

    #[test]
    fn resolve_corrects_indentation_and_line_endings() {
        let f = fixture();
        let file = f.game.join("options.xml");
        // Tabs in the file; the edit was written with one tab too many.
        fs::write(
            &file,
            "<Root>\n\t<Graphics>\n\t\t<Level Name=\"light\" v=\"Max\"/>\n\t</Graphics>\n\t<Audio>\n\t</Audio>\n</Root>\n",
        )
        .expect("write");
        let roots = [f.game.as_path()];

        // Remove a line, keeping its neighbour.
        let wrong = edit(
            &file,
            "\t\t\t<Level Name=\"light\" v=\"Max\"/>\n\t\t</Graphics>",
            "\t\t</Graphics>",
        );
        assert!(preview(&wrong, &roots).is_err());
        let fixed = resolve(&wrong, &roots);
        assert_eq!(fixed.match_text, "\t\t<Level Name=\"light\" v=\"Max\"/>\n\t</Graphics>");
        assert_eq!(fixed.replace_text, "\t</Graphics>");
        let after = preview(&fixed, &roots).expect("preview").after;
        assert_eq!(after, "<Root>\n\t<Graphics>\n\t</Graphics>\n\t<Audio>\n\t</Audio>\n</Root>\n");

        // Change a value and add a line: both get the file's indentation.
        let wrong = edit(
            &file,
            "    <Level Name=\"light\" v=\"Max\"/>",
            "    <Level Name=\"light\" v=\"Low\"/>\n    <Level Name=\"fog\" v=\"Low\"/>",
        );
        let fixed = resolve(&wrong, &roots);
        assert_eq!(
            fixed.replace_text,
            "\t\t<Level Name=\"light\" v=\"Low\"/>\n\t\t<Level Name=\"fog\" v=\"Low\"/>"
        );
        assert!(preview(&fixed, &roots).is_ok());

        // Windows line endings in the file are kept.
        let crlf = f.game.join("crlf.ini");
        fs::write(&crlf, "[G]\r\nA=1\r\nB=2\r\n").expect("write");
        let fixed = resolve(&edit(&crlf, "[G]\nA=1", "[G]\nA=5\nC=3"), &roots);
        let after = preview(&fixed, &roots).expect("preview").after;
        assert_eq!(after, "[G]\r\nA=5\r\nC=3\r\nB=2\r\n");

        // Deleting whole lines takes their line endings too.
        let fixed = resolve(&edit(&file, "  <Audio>\n  </Audio>", ""), &roots);
        let after = preview(&fixed, &roots).expect("preview").after;
        assert!(!after.contains("Audio") && after.ends_with("</Graphics>\n</Root>\n"));

        // Exact, missing and ambiguous text is left for `preview` to judge.
        for (from, to) in [("\t<Graphics>", "\t<Gfx>"), ("<Nope/>", "<X/>")] {
            let original = edit(&file, from, to);
            assert_eq!(resolve(&original, &roots), original);
        }
        fs::write(&file, "\tA=1\n  A=1\n").expect("write");
        let ambiguous = edit(&file, "    A=1", "    A=2");
        assert_eq!(resolve(&ambiguous, &roots), ambiguous);
    }

    #[test]
    fn preview_shows_the_result_without_writing() {
        let f = fixture();
        let roots = [f.game.as_path()];
        let file = f.game.join("cfg/settings.ini");
        fs::write(&file, INI).expect("write");
        let p = preview(&edit(&file, "Shadows=1", "Shadows=3"), &roots).expect("preview");
        assert_eq!(p.before.as_deref(), Some(INI));
        assert_eq!(p.after, INI.replace("Shadows=1", "Shadows=3"));
        assert_eq!(fs::read_to_string(&file).expect("read"), INI);
        assert!(!f.store.root.exists());
    }

    #[test]
    fn a_damaged_journal_stops_apply_before_anything_is_written() {
        let f = fixture();
        let roots = [f.game.as_path()];
        let file = f.game.join("cfg/settings.ini");
        fs::write(&file, INI).expect("write");
        fs::create_dir_all(&f.store.root).expect("mkdir");
        fs::write(f.store.journal_path(), "{ not json").expect("write");

        assert!(matches!(
            f.store.apply(1, &edit(&file, "Shadows=1", "Shadows=3"), &roots, 10),
            Err(BackupError::Journal { .. })
        ));
        assert_eq!(fs::read_to_string(&file).expect("read"), INI);
    }
}
