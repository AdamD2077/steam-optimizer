//! Installing the helper tools (Gamescope, MangoHud, GameMode, Bubblewrap)
//! through the distro's package manager.
//!
//! The command runs under `pkexec`, so the desktop's own password dialog
//! asks for permission; this app never sees the password and never runs as
//! root itself.

use std::path::Path;
use std::process::{Command, Stdio};

use crate::agent::tail;
use crate::paths;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Package {
    Gamescope,
    MangoHud,
    GameMode,
    Bubblewrap,
}

impl Package {
    pub fn label(self) -> &'static str {
        match self {
            Package::Gamescope => "Gamescope",
            Package::MangoHud => "MangoHud",
            Package::GameMode => "GameMode",
            Package::Bubblewrap => "Bubblewrap (agent sandbox)",
        }
    }

    /// The package is named the same on Debian/Ubuntu, Fedora, Arch and openSUSE.
    fn package_name(self) -> &'static str {
        match self {
            Package::Gamescope => "gamescope",
            Package::MangoHud => "mangohud",
            Package::GameMode => "gamemode",
            Package::Bubblewrap => "bubblewrap",
        }
    }
}

/// A command that installs one package.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    /// The package manager command, without `pkexec`.
    command: Vec<String>,
}

impl Plan {
    /// What the user would type in a terminal to do the same thing.
    pub fn as_shell(&self) -> String {
        format!("sudo {}", self.command.join(" "))
    }
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum InstallError {
    #[error("NixOS installs packages through its configuration. Add `pkgs.{0}` to environment.systemPackages (or enable its `programs.{0}` module) in configuration.nix and rebuild.")]
    NixOs(&'static str),
    #[error("No supported package manager found (looked for apt-get, dnf, pacman and zypper).")]
    NoPackageManager,
    #[error("pkexec is not installed, so the app cannot ask for permission. Run this in a terminal instead:\n{0}")]
    NoPkexec(String),
    #[error("The password prompt was dismissed, so nothing was installed.")]
    Dismissed,
    #[error("No password prompt could be shown (no polkit agent is running in this session). Run this in a terminal instead:\n{0}")]
    NoAgent(String),
    #[error("The install failed ({status}):\n{output}")]
    Failed { status: String, output: String },
    #[error("could not start pkexec: {0}")]
    Spawn(String),
}

/// Work out the install command. `has` reports whether a program is on PATH.
pub fn plan(
    package: Package,
    has: &dyn Fn(&str) -> bool,
    is_nixos: bool,
) -> Result<Plan, InstallError> {
    let name = package.package_name();
    if is_nixos {
        return Err(InstallError::NixOs(name));
    }
    let command: &[&str] = if has("apt-get") {
        &["apt-get", "install", "-y"]
    } else if has("dnf") {
        &["dnf", "install", "-y"]
    } else if has("pacman") {
        &["pacman", "-S", "--needed", "--noconfirm"]
    } else if has("zypper") {
        &["zypper", "--non-interactive", "install"]
    } else {
        return Err(InstallError::NoPackageManager);
    };
    let plan = Plan {
        command: command
            .iter()
            .copied()
            .chain([name])
            .map(str::to_owned)
            .collect(),
    };
    if has("pkexec") {
        Ok(plan)
    } else {
        Err(InstallError::NoPkexec(plan.as_shell()))
    }
}

pub fn plan_for_this_system(package: Package) -> Result<Plan, InstallError> {
    plan(
        package,
        &|program| paths::which(program).is_some(),
        Path::new("/etc/NIXOS").exists(),
    )
}

/// Run the install. Blocks until the package manager finishes, so call it
/// from a worker thread.
pub fn run(plan: &Plan) -> Result<(), InstallError> {
    let output = Command::new("pkexec")
        // pkexec starts with an empty environment; without this apt may stop
        // to ask a configuration question nobody can answer.
        .args(["env", "DEBIAN_FRONTEND=noninteractive"])
        .args(&plan.command)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| InstallError::Spawn(e.to_string()))?;
    if output.status.success() {
        return Ok(());
    }
    let text = [output.stdout, output.stderr].concat();
    Err(classify_failure(
        output.status.code(),
        &String::from_utf8_lossy(&text),
        plan,
    ))
}

/// pkexec exits 126 when the dialog is dismissed and 127 when it could not
/// authorize at all (including "no agent to show a dialog").
fn classify_failure(code: Option<i32>, output: &str, plan: &Plan) -> InstallError {
    match code {
        Some(126) => InstallError::Dismissed,
        Some(127) => InstallError::NoAgent(plan.as_shell()),
        _ => InstallError::Failed {
            status: code.map_or_else(|| "stopped by a signal".to_owned(), |c| format!("exit code {c}")),
            output: tail(output.trim(), 1500).to_owned(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn has<'a>(programs: &'a [&'a str]) -> impl Fn(&str) -> bool + 'a {
        move |p| programs.contains(&p)
    }

    #[test]
    fn picks_the_package_manager() {
        let cases = [
            ("apt-get", "sudo apt-get install -y gamescope"),
            ("dnf", "sudo dnf install -y gamescope"),
            ("pacman", "sudo pacman -S --needed --noconfirm gamescope"),
            ("zypper", "sudo zypper --non-interactive install gamescope"),
        ];
        for (manager, expected) in cases {
            let plan = plan(Package::Gamescope, &has(&[manager, "pkexec"]), false).expect(manager);
            assert_eq!(plan.as_shell(), expected);
        }
        let plan = plan(Package::GameMode, &has(&["apt-get", "pkexec"]), false).expect("plan");
        assert_eq!(plan.as_shell(), "sudo apt-get install -y gamemode");
    }

    #[test]
    fn explains_when_it_cannot_install() {
        assert_eq!(
            plan(Package::Gamescope, &has(&["pkexec"]), false),
            Err(InstallError::NoPackageManager)
        );
        assert_eq!(
            plan(Package::MangoHud, &has(&["apt-get"]), false),
            Err(InstallError::NoPkexec("sudo apt-get install -y mangohud".into()))
        );
        // NixOS wins even though a package manager binary may exist.
        assert_eq!(
            plan(Package::Gamescope, &has(&["apt-get", "pkexec"]), true),
            Err(InstallError::NixOs("gamescope"))
        );
    }

    #[test]
    fn classifies_pkexec_failures() {
        let plan = plan(Package::Gamescope, &has(&["apt-get", "pkexec"]), false).expect("plan");
        assert_eq!(classify_failure(Some(126), "", &plan), InstallError::Dismissed);
        assert_eq!(
            classify_failure(Some(127), "", &plan),
            InstallError::NoAgent("sudo apt-get install -y gamescope".into())
        );
        assert_eq!(
            classify_failure(Some(100), "  E: Unable to locate package gamescope\n", &plan),
            InstallError::Failed {
                status: "exit code 100".into(),
                output: "E: Unable to locate package gamescope".into()
            }
        );
        assert!(matches!(
            classify_failure(None, "", &plan),
            InstallError::Failed { status, .. } if status.contains("signal")
        ));
    }
}
