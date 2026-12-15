//! The per-game settings a launcher keeps: launch options and the Proton
//! build. Steam and Heroic store them differently; the rest of the app
//! talks to this.

use std::path::Path;
use std::time::Duration;

use crate::heroic_settings;
use crate::steam::config::{self, Setting};
use crate::steam::remote;
use crate::steam::SteamRoot;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Files {
    Steam(config::Files),
    Heroic(heroic_settings::Files),
}

impl Files {
    /// The launcher's name, for messages.
    pub fn launcher(&self) -> &'static str {
        match self {
            Files::Steam(_) => "Steam",
            Files::Heroic(_) => "Heroic",
        }
    }

    /// Current (launch options, build) for a game.
    pub fn current(&self, appid: u32) -> Result<(Option<String>, Option<String>), String> {
        match self {
            Files::Steam(files) => {
                let mut current = files.current(appid).map_err(|e| e.to_string())?;
                // What was saved through the running Steam is newer than its file.
                remote::overlay(appid, config::is_running(), &mut current);
                Ok(current)
            }
            Files::Heroic(files) => files.current(),
        }
    }

    /// Write one setting. A running launcher would overwrite the file with
    /// its in-memory copy, so this refuses then, unless Steam can be told
    /// to make the change itself.
    pub fn apply(&self, appid: u32, setting: &Setting) -> Result<(), String> {
        match self {
            Files::Steam(_) if config::is_running() && remote::ready() => remote::apply(appid, setting),
            Files::Steam(files) => files.apply(appid, setting).map_err(|e| e.to_string()),
            Files::Heroic(files) => files.apply(setting),
        }
    }

    pub fn file_for(&self, setting: &Setting) -> &Path {
        match self {
            Files::Steam(files) => files.file_for(setting),
            Files::Heroic(files) => &files.path,
        }
    }

    /// Make sure the file to change exists, so it can be backed up first.
    pub fn prepare(&self) -> Result<(), String> {
        match self {
            Files::Steam(_) => Ok(()),
            Files::Heroic(files) => files.prepare(),
        }
    }

    /// A launch options line as it will read back once saved.
    pub fn normalize(&self, launch: &str) -> String {
        match self {
            Files::Steam(_) => launch.to_owned(),
            Files::Heroic(_) => heroic_settings::Files::normalize(launch),
        }
    }

    /// Is the launcher running in a way that stops settings being saved?
    pub fn is_running(&self) -> bool {
        match self {
            Files::Steam(_) => config::is_running() && !remote::ready(),
            Files::Heroic(_) => heroic_settings::is_running(),
        }
    }
}

/// How to close and start a game's launcher.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Launcher {
    Steam(SteamRoot),
    Heroic { flatpak: bool },
}

impl Launcher {
    pub fn name(&self) -> &'static str {
        match self {
            Launcher::Steam(_) => "Steam",
            Launcher::Heroic { .. } => "Heroic",
        }
    }

    /// Ask it to exit and wait until it has.
    pub fn close(&self, timeout: Duration) -> Result<(), String> {
        let name = self.name();
        let asked = match self {
            Launcher::Steam(root) => config::request_shutdown(root),
            Launcher::Heroic { .. } => heroic_settings::request_shutdown(),
        };
        asked.map_err(|e| format!("Could not ask {name} to close: {e}"))?;
        let closed = match self {
            Launcher::Steam(_) => config::wait_until_closed(timeout),
            Launcher::Heroic { .. } => heroic_settings::wait_until_closed(timeout),
        };
        if closed {
            Ok(())
        } else {
            Err(format!("{name} did not close in time. Close it yourself, then click Apply again."))
        }
    }

    pub fn start(&self) -> std::io::Result<()> {
        match self {
            Launcher::Steam(root) => config::start(root),
            Launcher::Heroic { flatpak } => heroic_settings::start(*flatpak),
        }
    }
}
