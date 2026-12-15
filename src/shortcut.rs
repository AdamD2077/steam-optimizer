//! The app's entry in the desktop's app menu: a `.desktop` file and an
//! icon under the user's own data folder. Nothing system-wide is touched.

use std::fs;
use std::path::{Path, PathBuf};

use crate::paths::{self, APP_NAME};

const ICON: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 256 256">
<rect width="256" height="256" rx="56" fill="#111116"/>
<rect x="8" y="8" width="240" height="240" rx="48" fill="none" stroke="#33333D" stroke-width="4"/>
<path d="M92 70v116l100-58z" fill="#A78BFA"/>
<path d="M60 96v64" stroke="#C4B5FD" stroke-width="14" stroke-linecap="round"/>
</svg>
"##;

/// `$XDG_DATA_HOME`, or `~/.local/share`.
fn data_home() -> Option<PathBuf> {
    std::env::var_os("XDG_DATA_HOME")
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute())
        .or_else(|| paths::home_dir().map(|home| home.join(".local/share")))
}

/// The menu entry and its icon. The file is named after the window's app
/// id, so the desktop ties the open window to the entry.
fn files(data: &Path) -> (PathBuf, PathBuf) {
    (
        data.join("applications").join(format!("{APP_NAME}.desktop")),
        data.join("icons/hicolor/scalable/apps").join(format!("{APP_NAME}.svg")),
    )
}

/// A path as one argument of an `Exec=` line.
fn quoted(program: &Path) -> Option<String> {
    let text = program.to_str()?;
    // Line breaks cannot be written in a desktop file at all.
    if text.chars().any(char::is_control) {
        return None;
    }
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '"' | '`' | '$' | '\\' => {
                out.push('\\');
                out.push(c);
            }
            // A literal percent sign is written twice.
            '%' => out.push_str("%%"),
            _ => out.push(c),
        }
    }
    out.push('"');
    Some(out)
}

fn entry(program: &Path) -> Option<String> {
    Some(format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Name=Steam Optimizer\n\
         Comment=Game launcher with an AI optimizer and achievement tools\n\
         Exec={}\n\
         Icon={APP_NAME}\n\
         Terminal=false\n\
         Categories=Game;\n\
         StartupWMClass={APP_NAME}\n",
        quoted(program)?
    ))
}

/// Is the app in the menu, and does the entry start this program?
pub fn is_installed() -> bool {
    let Some((desktop, _)) = data_home().map(|data| files(&data)) else {
        return false;
    };
    let wanted = crate::update::program_path().ok().and_then(|program| entry(&program));
    wanted.is_some() && fs::read_to_string(desktop).ok() == wanted
}

pub fn install() -> Result<(), String> {
    let program = crate::update::program_path()?;
    install_in(&data_home().ok_or("HOME is not set.")?, &program)
}

fn install_in(data: &Path, program: &Path) -> Result<(), String> {
    let (desktop, icon) = files(data);
    let text = entry(program).ok_or("The program's path cannot be written in a menu entry.")?;
    for (path, content) in [(&icon, ICON), (&desktop, text.as_str())] {
        let problem = |e: std::io::Error| format!("{}: {e}", path.display());
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir).map_err(problem)?;
        }
        fs::write(path, content).map_err(problem)?;
    }
    Ok(())
}

pub fn remove() -> Result<(), String> {
    remove_in(&data_home().ok_or("HOME is not set.")?)
}

fn remove_in(data: &Path) -> Result<(), String> {
    let (desktop, icon) = files(data);
    for path in [desktop, icon] {
        match fs::remove_file(&path) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("{}: {e}", path.display())),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_and_removes_the_menu_entry() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let program = Path::new("/home/u/My Games/steam-optimizer");
        install_in(tmp.path(), program).expect("install");
        let (desktop, icon) = files(tmp.path());
        let text = fs::read_to_string(&desktop).expect("read");
        assert!(text.starts_with("[Desktop Entry]\n"));
        assert!(text.contains("\nExec=\"/home/u/My Games/steam-optimizer\"\n"), "{text}");
        assert!(text.contains("\nIcon=steam-optimizer\n"));
        assert!(fs::read_to_string(&icon).expect("icon").starts_with("<svg"));

        remove_in(tmp.path()).expect("remove");
        assert!(!desktop.exists() && !icon.exists());
        // Removing what is not there is not an error.
        remove_in(tmp.path()).expect("remove again");
    }

    #[test]
    fn program_paths_are_quoted_for_the_exec_line() {
        assert_eq!(quoted(Path::new("/opt/a b")).as_deref(), Some("\"/opt/a b\""));
        assert_eq!(quoted(Path::new("/opt/100%/$x")).as_deref(), Some("\"/opt/100%%/\\$x\""));
        assert_eq!(quoted(Path::new("/opt/a\nExec=evil")), None);
    }
}
