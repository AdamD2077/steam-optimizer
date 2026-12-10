//! Bubblewrap sandbox for the AI agent.
//!
//! The agent's CLI is started inside `bwrap` with:
//! - the whole filesystem mounted read-only;
//! - the home folder replaced by an empty one, so SSH keys, browser
//!   profiles and other projects are not even readable;
//! - only the listed folders mounted back in: the CLI's own install and
//!   login state, the scratch folder, and the game's folders.
//!
//! The network stays available, because the agent has to search the web.
//! This is enforced by the kernel, not by the prompt or the CLI's own
//! settings, so it holds even if the agent is talked into misbehaving.

use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::agent::Invocation;
use crate::paths;
use crate::steam::GamePaths;

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum SandboxError {
    #[error("bubblewrap (bwrap) is not installed. The agent only runs inside its sandbox; install bubblewrap from the My PC page.")]
    NotInstalled,
    #[error("HOME is not set, so the sandbox cannot be set up.")]
    NoHome,
    #[error("bubblewrap is installed but cannot create a sandbox on this system: {0}")]
    NotWorking(String),
}

/// What the sandbox needs to know about this machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Env {
    pub bwrap: PathBuf,
    pub home: PathBuf,
    /// `$XDG_RUNTIME_DIR`: holds the desktop's sockets (Wayland, D-Bus,
    /// keyring), none of which the agent needs.
    pub runtime_dir: Option<PathBuf>,
}

impl Env {
    /// Find bubblewrap and check that it can actually create a sandbox
    /// (some systems disable the unprivileged user namespaces it needs).
    pub fn detect() -> Result<Self, SandboxError> {
        let bwrap = paths::which("bwrap").ok_or(SandboxError::NotInstalled)?;
        let home = paths::home_dir().ok_or(SandboxError::NoHome)?;
        let home = fs::canonicalize(&home).unwrap_or(home);
        let probe = Command::new(&bwrap)
            .args(["--ro-bind", "/", "/", "--", "true"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .output()
            .map_err(|e| SandboxError::NotWorking(e.to_string()))?;
        if !probe.status.success() {
            return Err(SandboxError::NotWorking(
                String::from_utf8_lossy(&probe.stderr).trim().to_owned(),
            ));
        }
        Ok(Self {
            bwrap,
            home,
            runtime_dir: std::env::var_os("XDG_RUNTIME_DIR")
                .map(PathBuf::from)
                .filter(|p| p.is_absolute()),
        })
    }
}

/// What the agent may do with the game's folders.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GameAccess {
    /// Research: the agent reads the game's files and proposes changes; the
    /// app applies them after review, with backups.
    ReadOnly,
    /// For a backend that edits directly (the planned local LLM tools).
    #[allow(dead_code)]
    ReadWrite,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Mode {
    ReadOnly,
    ReadWrite,
}

/// The full list of what is mounted back into the sandbox.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Policy {
    env: Env,
    /// Path and mode, parents before children.
    mounts: Vec<(PathBuf, Mode)>,
}

impl Policy {
    /// `cli_read_only`: where the CLI is installed. `cli_writable`: where it
    /// keeps its login and state. `workdir`: the scratch folder.
    pub fn new(
        env: &Env,
        game: &GamePaths,
        access: GameAccess,
        cli_read_only: &[PathBuf],
        cli_writable: &[PathBuf],
        workdir: &Path,
    ) -> Self {
        let game_mode = match access {
            GameAccess::ReadOnly => Mode::ReadOnly,
            GameAccess::ReadWrite => Mode::ReadWrite,
        };
        let mut mounts: Vec<(PathBuf, Mode)> = Vec::new();
        mounts.extend(game.all().into_iter().map(|p| (p.to_owned(), game_mode)));
        mounts.extend(cli_read_only.iter().map(|p| (p.clone(), Mode::ReadOnly)));
        mounts.extend(cli_writable.iter().map(|p| (p.clone(), Mode::ReadWrite)));
        mounts.push((workdir.to_owned(), Mode::ReadWrite));

        // Only what exists can be mounted. Parents sort before their
        // children, so a writable folder inside a read-only one still ends
        // up writable; for the same path, writable wins.
        mounts.retain(|(path, _)| path.is_absolute() && path.exists());
        mounts.sort();
        mounts.dedup_by(|later, earlier| {
            let same = later.0 == earlier.0;
            if same {
                earlier.1 = earlier.1.max(later.1);
            }
            same
        });
        Self {
            env: env.clone(),
            mounts,
        }
    }

    fn args(&self, cwd: &Path) -> Vec<OsString> {
        let mut args: Vec<OsString> = Vec::new();
        let mut push = |items: &[&std::ffi::OsStr]| args.extend(items.iter().map(|s| (*s).to_owned()));
        let s = std::ffi::OsStr::new;

        // The agent dies with the app, cannot inject keystrokes into a
        // terminal, and cannot see or signal other processes.
        push(&[s("--die-with-parent"), s("--new-session"), s("--unshare-pid"), s("--unshare-ipc")]);
        push(&[s("--ro-bind"), s("/"), s("/")]);
        push(&[s("--dev"), s("/dev"), s("--proc"), s("/proc"), s("--tmpfs"), s("/tmp")]);
        if let Some(runtime) = &self.env.runtime_dir {
            push(&[s("--tmpfs"), runtime.as_os_str()]);
        }
        // An empty home; everything below is mounted back on top of it.
        push(&[s("--tmpfs"), self.env.home.as_os_str()]);
        for (path, mode) in &self.mounts {
            let flag = match mode {
                Mode::ReadOnly => "--ro-bind",
                Mode::ReadWrite => "--bind",
            };
            push(&[s(flag), path.as_os_str(), path.as_os_str()]);
        }
        push(&[s("--chdir"), cwd.as_os_str(), s("--")]);
        args
    }
}

/// Wrap a command so that it runs inside the sandbox.
pub fn wrap(invocation: &Invocation, policy: &Policy) -> Invocation {
    let mut args = policy.args(&invocation.cwd);
    args.push(invocation.program.clone().into());
    args.extend(invocation.args.iter().cloned());
    Invocation {
        program: policy.env.bwrap.clone(),
        args,
        cwd: invocation.cwd.clone(),
        stdin: invocation.stdin.clone(),
    }
}

/// Folders a CLI needs to see in order to start: the command itself, and
/// what it resolves to after following symlinks (`~/.local/bin/claude` is a
/// link into `~/.local/share/claude/versions/`).
pub fn program_paths(program: &Path) -> Vec<PathBuf> {
    let mut paths = vec![program.to_owned()];
    if let Ok(real) = fs::canonicalize(program) {
        if let Some(dir) = real.parent() {
            paths.push(dir.to_owned());
        }
        // An npm-installed CLI lives in <prefix>/lib/node_modules/<package>,
        // next to the `node` binary in <prefix>/bin (the nvm layout).
        let mut ancestors = real.ancestors();
        if ancestors.any(|a| a.file_name().is_some_and(|n| n == "node_modules")) {
            if let Some(prefix) = ancestors.nth(1) {
                // Never the whole home folder or the filesystem root.
                if prefix.components().count() > 3 {
                    paths.push(prefix.to_owned());
                }
            }
        }
    }
    paths
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::{run_cli, CancelToken};

    fn strings(args: &[OsString]) -> Vec<String> {
        args.iter().map(|a| a.to_string_lossy().into_owned()).collect()
    }

    struct Fixture {
        _tmp: tempfile::TempDir,
        home: PathBuf,
        game: GamePaths,
        workdir: PathBuf,
        cli_state: PathBuf,
    }

    fn fixture() -> Fixture {
        let tmp = tempfile::tempdir().expect("tempdir");
        let base = fs::canonicalize(tmp.path()).expect("canonicalize");
        let home = base.join("home");
        let install = home.join("Steam/steamapps/common/Game");
        let prefix = home.join("Steam/steamapps/compatdata/1");
        let workdir = home.join(".local/share/steam-optimizer/work/1");
        let cli_state = home.join(".cli");
        for dir in [&install, &prefix, &workdir, &cli_state, &home.join(".ssh")] {
            fs::create_dir_all(dir).expect("mkdir");
        }
        fs::write(install.join("settings.ini"), "Shadows=1\n").expect("write");
        fs::write(home.join(".ssh/id_ed25519"), "PRIVATE KEY\n").expect("write");
        fs::write(home.join("notes.txt"), "personal\n").expect("write");
        Fixture {
            _tmp: tmp,
            game: GamePaths {
                install_dir: install,
                compatdata: Some(prefix),
                userdata: vec![home.join("Steam/userdata/9/1")], // does not exist
                native_config: Vec::new(),
            },
            home,
            workdir,
            cli_state,
        }
    }

    fn env(f: &Fixture, bwrap: &str) -> Env {
        Env {
            bwrap: bwrap.into(),
            home: f.home.clone(),
            runtime_dir: Some("/run/user/1000".into()),
        }
    }

    #[test]
    fn builds_the_expected_command() {
        let f = fixture();
        let policy = Policy::new(
            &env(&f, "/usr/bin/bwrap"),
            &f.game,
            GameAccess::ReadOnly,
            &[],
            std::slice::from_ref(&f.cli_state),
            &f.workdir,
        );
        let inner = Invocation {
            program: "/usr/bin/agent".into(),
            args: vec!["--flag".into(), "value".into()],
            cwd: f.workdir.clone(),
            stdin: "prompt".into(),
        };
        let wrapped = wrap(&inner, &policy);
        assert_eq!(wrapped.program, PathBuf::from("/usr/bin/bwrap"));
        assert_eq!(wrapped.stdin, "prompt");
        let args = strings(&wrapped.args);
        let joined = args.join(" ");

        assert!(joined.starts_with("--die-with-parent --new-session --unshare-pid --unshare-ipc --ro-bind / / "));
        assert!(!joined.contains("--unshare-net"), "the agent needs the network");
        assert!(!joined.contains("--bind / /"), "root must never be writable");
        // The original command comes last, unchanged, after "--".
        assert_eq!(args[args.len() - 4..], ["--", "/usr/bin/agent", "--flag", "value"]);

        let home = f.home.display().to_string();
        let position = |needle: &str| joined.find(needle).unwrap_or_else(|| panic!("missing: {needle}"));
        let hide_home = position(&format!("--tmpfs {home} "));
        let install = f.game.install_dir.display().to_string();
        let game = position(&format!("--ro-bind {install} {install}"));
        let work = f.workdir.display().to_string();
        let scratch = position(&format!("--bind {work} {work}"));
        let state = f.cli_state.display().to_string();
        position(&format!("--bind {state} {state}"));
        position("--tmpfs /run/user/1000");
        assert!(hide_home < game && hide_home < scratch, "home is hidden before anything is mounted back");
        assert!(!joined.contains("userdata/9/1"), "missing folders are not mounted");
        assert!(!joined.contains(".ssh"));
    }

    #[test]
    fn game_folders_are_writable_only_when_asked() {
        let f = fixture();
        let install = f.game.install_dir.display().to_string();
        for (access, flag) in [(GameAccess::ReadOnly, "--ro-bind"), (GameAccess::ReadWrite, "--bind")] {
            let policy = Policy::new(&env(&f, "bwrap"), &f.game, access, &[], &[], &f.workdir);
            let joined = strings(&policy.args(&f.workdir)).join(" ");
            assert!(joined.contains(&format!("{flag} {install} {install}")), "{access:?}: {joined}");
        }
    }

    #[test]
    fn writable_wins_for_duplicates_and_nested_paths_keep_their_order() {
        let f = fixture();
        // The scratch folder is also listed read-only, and sits inside a
        // read-only parent.
        let parent = f.home.join(".local/share");
        let policy = Policy::new(
            &env(&f, "bwrap"),
            &GamePaths::default(),
            GameAccess::ReadOnly,
            &[f.workdir.clone(), parent.clone()],
            &[],
            &f.workdir,
        );
        assert_eq!(
            policy.mounts,
            [(parent, Mode::ReadOnly), (f.workdir.clone(), Mode::ReadWrite)]
        );
    }

    #[test]
    fn program_paths_follow_symlinks() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let base = fs::canonicalize(tmp.path()).expect("canonicalize");
        let real = base.join("share/tool/versions/1.0");
        fs::create_dir_all(real.parent().expect("parent")).expect("mkdir");
        fs::create_dir_all(base.join("bin")).expect("mkdir");
        fs::write(&real, "binary").expect("write");
        let link = base.join("bin/tool");
        std::os::unix::fs::symlink(&real, &link).expect("symlink");
        assert_eq!(
            program_paths(&link),
            [link.clone(), base.join("share/tool/versions")]
        );

        // npm layout: <prefix>/bin/codex -> <prefix>/lib/node_modules/pkg/bin/codex.js
        let prefix = base.join("nvm/versions/node/v22");
        let script = prefix.join("lib/node_modules/pkg/bin/codex.js");
        fs::create_dir_all(script.parent().expect("parent")).expect("mkdir");
        fs::create_dir_all(prefix.join("bin")).expect("mkdir");
        fs::write(&script, "#!/usr/bin/env node").expect("write");
        let link = prefix.join("bin/codex");
        std::os::unix::fs::symlink(&script, &link).expect("symlink");
        let paths = program_paths(&link);
        assert!(paths.contains(&prefix), "{paths:?}");
    }

    /// Runs a shell inside the real sandbox. Skipped where bubblewrap is
    /// missing or not permitted (for example inside a build sandbox).
    #[test]
    fn the_real_sandbox_hides_home_and_blocks_writes() {
        let Ok(real) = Env::detect() else {
            eprintln!("skipped: bubblewrap is not usable here");
            return;
        };
        let f = fixture();
        let env = Env {
            bwrap: real.bwrap,
            home: f.home.clone(),
            runtime_dir: None,
        };
        let script = r#"
            t() { if "$@" >/dev/null 2>&1; then echo yes; else echo no; fi; }
            echo "read_game=$(t cat "$GAME/settings.ini")"
            echo "write_game=$(t sh -c "echo x >> '$GAME/settings.ini'")"
            echo "create_in_game=$(t touch "$GAME/new.txt")"
            echo "write_prefix=$(t touch "$PREFIX/x")"
            echo "write_work=$(t touch "$WORK/scratch.txt")"
            echo "write_state=$(t touch "$STATE/token")"
            echo "see_ssh=$(t test -e "$HOME_DIR/.ssh/id_ed25519")"
            echo "see_notes=$(t test -e "$HOME_DIR/notes.txt")"
            echo "write_home=$(t touch "$HOME_DIR/evil.txt")"
            echo "write_etc=$(t touch /etc/steam-optimizer-test)"
            echo "write_usr=$(t touch /usr/steam-optimizer-test)"
        "#
        .replace("$GAME", &f.game.install_dir.display().to_string())
        .replace("$PREFIX", &f.game.compatdata.as_ref().expect("prefix").display().to_string())
        .replace("$WORK", &f.workdir.display().to_string())
        .replace("$STATE", &f.cli_state.display().to_string())
        .replace("$HOME_DIR", &f.home.display().to_string());

        let run = |access| {
            let policy = Policy::new(&env, &f.game, access, &[], std::slice::from_ref(&f.cli_state), &f.workdir);
            let inner = Invocation {
                program: "/bin/sh".into(),
                args: vec!["-c".into(), script.clone().into()],
                cwd: f.workdir.clone(),
                stdin: String::new(),
            };
            let mut lines = Vec::new();
            run_cli(&wrap(&inner, &policy), &CancelToken::default(), &mut |l| lines.push(l.to_owned()))
                .expect("sandboxed shell runs");
            lines
        };

        let read_only = run(GameAccess::ReadOnly);
        assert_eq!(
            read_only,
            [
                "read_game=yes",
                "write_game=no",
                "create_in_game=no",
                "write_prefix=no",
                "write_work=yes",
                "write_state=yes",
                "see_ssh=no",
                "see_notes=no",
                "write_home=yes", // lands in the throwaway tmpfs, checked below
                "write_etc=no",
                "write_usr=no",
            ]
        );
        // Nothing the sandboxed process did reached the real folders.
        assert!(!f.home.join("evil.txt").exists(), "writes to home go to a throwaway tmpfs");
        assert!(!f.game.install_dir.join("new.txt").exists());
        assert_eq!(
            fs::read_to_string(f.game.install_dir.join("settings.ini")).expect("read"),
            "Shadows=1\n"
        );
        assert!(f.workdir.join("scratch.txt").exists(), "the scratch folder is real");

        let read_write = run(GameAccess::ReadWrite);
        assert_eq!(read_write[1..4], ["write_game=yes", "create_in_game=yes", "write_prefix=yes"]);
        assert_eq!(read_write[6..8], ["see_ssh=no", "see_notes=no"]);
        assert!(f.game.install_dir.join("new.txt").exists());
    }
}
