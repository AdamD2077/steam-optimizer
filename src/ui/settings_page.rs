//! The Settings screen: which AI the app uses, its model, and how
//! monitoring behaves.

use eframe::egui::{self};

use std::sync::mpsc::{self, Receiver, TryRecvError};

use super::App;
use crate::update::{self, Release};
use crate::settings;

/// Where the Update card stands.
pub enum Update {
    Idle,
    Checking(Receiver<Result<Option<Release>, String>>),
    UpToDate,
    Available(Release),
    Installing(String, Receiver<Result<(), String>>),
    /// Installed; the running program is still the old one.
    Installed(String),
    Failed(String),
}

/// Take in what the update's worker threads have finished.
pub(super) fn poll_update(app: &mut App) {
    let next = match &app.update {
        Update::Checking(rx) => match rx.try_recv() {
            Ok(Ok(Some(release))) => Some(Update::Available(release)),
            Ok(Ok(None)) => Some(Update::UpToDate),
            Ok(Err(e)) => Some(Update::Failed(e)),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(Update::Failed("The check stopped unexpectedly.".to_owned())),
        },
        Update::Installing(version, rx) => match rx.try_recv() {
            Ok(Ok(())) => Some(Update::Installed(version.clone())),
            Ok(Err(e)) => Some(Update::Failed(e)),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(Update::Failed("The update stopped unexpectedly.".to_owned())),
        },
        _ => None,
    };
    if let Some(next) = next {
        app.update = next;
    }
}

/// Where the update stands, in a few words.
pub(super) fn update_note(app: &App) -> String {
    match &app.update {
        Update::Idle | Update::Failed(_) if update::replaced() => "Restart needed".to_owned(),
        Update::UpToDate => "Up to date".to_owned(),
        Update::Checking(_) => "Checking…".to_owned(),
        Update::Available(release) => format!("{} is out", release.version),
        Update::Installing(version, _) => format!("Installing {version}…"),
        Update::Installed(version) => format!("{version} installed"),
        Update::Idle | Update::Failed(_) => String::new(),
    }
}

/// Ask GitHub for the newest release. Nothing is downloaded yet.
pub(super) fn start_check(ctx: &egui::Context) -> Update {
    let (tx, rx) = mpsc::channel();
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let _ = tx.send(update::check());
        ctx.request_repaint();
    });
    Update::Checking(rx)
}

/// Download, check and install a release.
pub(super) fn start_install(ctx: &egui::Context, release: &Release) -> Update {
    let (tx, rx) = mpsc::channel();
    let ctx = ctx.clone();
    let release = release.clone();
    let version = release.version.clone();
    std::thread::spawn(move || {
        let _ = tx.send(update::install(&release));
        ctx.request_repaint();
    });
    Update::Installing(version, rx)
}

/// Switch saving through the running Steam on or off, in every Steam folder.
pub(super) fn set_live_steam(app: &mut App, on: bool) {
    use crate::steam::remote;
    let mut error = None;
    for root in &app.library.roots {
        let result = if on {
            remote::switch_on(&root.path).map(|created| {
                if created {
                    app.settings.live_steam_markers.insert(root.path.clone());
                }
            })
        } else if app.settings.live_steam_markers.remove(&root.path) {
            remote::switch_off(&root.path)
        } else {
            // The file was there before; another tool may need it.
            Ok(())
        };
        error = error.or(result.err());
    }
    app.settings.live_steam = on && error.is_none();
    remote::set_enabled(app.settings.live_steam);
    settings::save(&app.settings);
    app.steam_switch_error = error;
}
