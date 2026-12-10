//! The Monitor tab of a game page: switch MangoHud session logging
//! on or off, list the recorded sessions, and start an agent round from one.

use std::fs;
use std::path::PathBuf;

use eframe::egui::{self, RichText, Ui};

use super::game::GameTab;
use super::optimize::{self, ClosePurpose};
use super::{open_folder, theme, App};
use crate::agent::Task;
use crate::backup::{Change, ChangeKind};
use crate::monitor::{self, LogFile, Stats};
use crate::steam::config::{self, Setting};
use crate::steam::Game;
use crate::{fmt, paths};

/// Only the most recent sessions are listed.
const MAX_SHOWN: usize = 8;
/// A session shorter than this says little about how the game runs.
const SHORT_SESSION_SECONDS: f64 = 60.0;

/// What the section shows for one game, read from disk when it changes
/// rather than on every frame.
pub struct View {
    appid: u32,
    /// The game's launch options in Steam, or why they could not be read.
    launch: Result<Option<String>, String>,
    /// Where the logs go, or why there is no such place.
    dir: Result<PathBuf, String>,
    logs: Vec<(LogFile, Result<Stats, String>)>,
}

/// Something the user clicked in the section.
pub enum Action {
    /// Switch logging on or off.
    Set(bool),
    /// Close Steam first, then switch logging on or off.
    CloseSteamAndSet(bool),
    CancelPrompt,
    Refresh,
    /// Start an agent round from the session at this index.
    Analyze(usize),
}

impl App {
    /// Read the launch options and the log folder for `appid`. Statistics
    /// of logs that have not changed are kept.
    fn reload_monitor(&mut self, appid: u32) {
        let launch = match &self.steam_context(appid).files {
            None => Err("No Steam account with saved settings was found.".to_owned()),
            Some(files) => files
                .current(appid)
                .map(|(launch, _)| launch)
                .map_err(|e| e.to_string()),
        };
        let dir = monitor::log_dir(appid).map_err(|e| e.to_string());
        let mut known = self
            .monitor
            .take()
            .filter(|view| view.appid == appid)
            .map(|view| view.logs)
            .unwrap_or_default();
        let logs = dir
            .as_deref()
            .map(monitor::logs)
            .unwrap_or_default()
            .into_iter()
            .take(MAX_SHOWN)
            .map(|file| {
                let stats = match known.iter().position(|(old, _)| *old == file) {
                    Some(index) => known.swap_remove(index).1,
                    None => monitor::read_stats(&file).map_err(|e| e.to_string()),
                };
                (file, stats)
            })
            .collect();
        self.monitor = Some(View { appid, launch, dir, logs });
    }

    /// Write launch options with logging switched on or off. If Steam is
    /// running, ask first instead.
    pub(super) fn set_monitoring(&mut self, appid: u32, on: bool) {
        self.monitor_prompt = None;
        self.monitor_error = self.try_set_monitoring(appid, on).err();
        self.refresh_review(appid);
        self.reload_changes();
    }

    fn try_set_monitoring(&mut self, appid: u32, on: bool) -> Result<(), String> {
        let steam = self.steam_context(appid);
        let files = steam
            .files
            .as_ref()
            .ok_or("No Steam account with saved settings was found.")?;
        let store = self.store.as_ref().ok_or("could not find a data directory")?;
        let (current, _) = files.current(appid).map_err(|e| e.to_string())?;
        let old = current.as_deref().unwrap_or_default();
        let new = if on {
            let dir = monitor::log_dir(appid).map_err(|e| e.to_string())?;
            // MangoHud does not create the folder itself.
            fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
            monitor::enable(old, &dir).map_err(|e| e.to_string())?
        } else {
            monitor::disable(old)
        };
        if new == old {
            return Ok(());
        }
        if config::is_running() {
            // Steam would overwrite the change on exit; let the user choose.
            self.monitor_prompt = Some((appid, on));
            return Ok(());
        }
        let setting = Setting::LaunchOptions((!new.is_empty()).then(|| new.clone()));
        store
            .apply_steam(
                appid,
                ChangeKind::LaunchOptions,
                files.file_for(&setting),
                current,
                new,
                paths::now(),
                || files.apply(appid, &setting).map_err(|e| e.to_string()),
            )
            .map(|_| ())
            .map_err(|e| e.to_string())
    }

    /// Start an agent round from one recorded session.
    fn analyze_session(&mut self, game: &Game, index: usize, ctx: &egui::Context) {
        let Some(view) = self.monitor.as_ref().filter(|v| v.appid == game.appid) else {
            return;
        };
        let Some((file, Ok(stats))) = view.logs.get(index) else { return };
        // Steam stores a Proton build's internal name; the agent knows the
        // builds by the names in the system scan.
        let proton = self
            .steam_context(game.appid)
            .files
            .and_then(|files| files.current(game.appid).ok())
            .and_then(|(_, proton)| proton)
            .map(|internal| {
                self.scan
                    .iter()
                    .flat_map(|scan| &scan.proton)
                    .find(|build| build.internal_name.as_deref() == Some(&internal))
                    .map_or(internal.clone(), |build| build.name.clone())
            });
        let changes: Vec<&Change> = self
            .changes
            .iter()
            .filter(|c| c.appid == game.appid)
            // The app's own logging switch is not a tuning change.
            .filter(|c| !(c.kind == ChangeKind::LaunchOptions && monitor::is_enabled(&c.new_value)))
            .collect();
        // The game's other sessions, so the AI can see what each round did.
        let others: Vec<monitor::Past> = view
            .logs
            .iter()
            .enumerate()
            .filter(|(other, _)| *other != index)
            .filter_map(|(_, (file, stats))| {
                Some(monitor::Past { recorded_at: file.modified, stats: stats.as_ref().ok()? })
            })
            .collect();
        let report = monitor::report(&monitor::Session {
            stats,
            recorded_at: file.modified,
            launch_options: view.launch.as_ref().ok().and_then(|l| l.as_deref()),
            proton: proton.as_deref(),
            changes: &changes,
            others: &others,
        });
        let task = Task::Monitor { mode: self.mode, report };
        self.start_run(game, task, ctx);
    }

    pub(super) fn monitor_action(&mut self, game: &Game, action: Action, ctx: &egui::Context) {
        match action {
            Action::Set(on) => self.set_monitoring(game.appid, on),
            Action::CloseSteamAndSet(on) => {
                self.monitor_prompt = None;
                self.close_steam(game.appid, ClosePurpose::Monitor(on), ctx);
            }
            Action::CancelPrompt => self.monitor_prompt = None,
            Action::Refresh => self.reload_monitor(game.appid),
            Action::Analyze(index) => {
                self.analyze_session(game, index, ctx);
                // The run and its proposal are shown on the Optimize tab.
                self.game_tab = (game.appid, GameTab::Optimize);
            }
        }
    }
}

/// The Monitor tab: three steps, from switching recording on to analyzing
/// a session.
pub fn show(app: &mut App, ui: &mut Ui, game: &Game) {
    let mangohud = app.scan.as_ref().is_some_and(|scan| scan.tools.mangohud.installed);
    if app.scan.is_some() && !mangohud {
        theme::notice(ui, theme::AMBER, |ui| {
            ui.label(RichText::new("MangoHud is not installed").strong());
            ui.label(
                "Monitor uses MangoHud to record how the game runs. Install it from the \
                 My PC page (Ctrl+2), then come back.",
            );
        });
        return;
    }
    if app.monitor.as_ref().is_none_or(|view| view.appid != game.appid) {
        app.reload_monitor(game.appid);
    }
    let Some(view) = &app.monitor else { return };
    let mut action = None;
    let busy = app.steam_closing.is_some();
    let recording = matches!(&view.launch, Ok(options) if monitor::is_enabled(options.as_deref().unwrap_or_default()));
    let has_sessions = !view.logs.is_empty();

    ui.weak(
        "Auto optimize works from research. Monitor works from how the game really runs on \
         this PC: record a session, then let the AI read it and propose the next round.",
    );

    theme::card(ui, |ui| {
        theme::step(ui, 1, recording, "Turn on recording");
        match &view.launch {
            Err(error) => {
                ui.colored_label(theme::RED, error);
            }
            Ok(options) => {
                let options = options.as_deref().unwrap_or_default();
                ui.label(
                    "MangoHud logs every frame while you play. This adds a prefix to the \
                     game's Steam launch options and keeps the options you already have.",
                );
                ui.horizontal(|ui| {
                    if recording {
                        theme::badge(ui, "Recording is on", theme::GREEN);
                        if ui.add_enabled(!busy, egui::Button::new("Turn off")).clicked() {
                            action = Some(Action::Set(false));
                        }
                    } else if ui.add_enabled(!busy, theme::primary("Turn on recording")).clicked() {
                        action = Some(Action::Set(true));
                    }
                });
                if !recording {
                    let line = view
                        .dir
                        .as_ref()
                        .ok()
                        .and_then(|dir| monitor::enable(options, dir).ok());
                    if let Some(line) = line {
                        egui::CollapsingHeader::new(RichText::new("Or set it in Steam yourself").small())
                            .id_salt("monitor_manual")
                            .show(ui, |ui| manual_steps(ui, &line, view.dir.as_ref().ok()));
                    }
                }
            }
        }
        if let Some((_, on)) = app.monitor_prompt.filter(|(appid, _)| *appid == game.appid && !busy) {
            theme::notice(ui, theme::AMBER, |ui| {
                ui.label(RichText::new("Steam is running").strong());
                ui.label(
                    "Steam writes its launch options out when it exits, so a change made now \
                     would be lost. It can only be saved while Steam is closed.",
                );
                ui.horizontal(|ui| {
                    let label = if on { "Close Steam and turn on" } else { "Close Steam and turn off" };
                    if ui.add(theme::primary(label)).clicked() {
                        action = Some(Action::CloseSteamAndSet(on));
                    }
                    if ui.button("Cancel").clicked() {
                        action = Some(Action::CancelPrompt);
                    }
                });
            });
        }
        if let Some(error) = &app.monitor_error {
            ui.colored_label(theme::RED, error);
        }
    });

    theme::card(ui, |ui| {
        theme::step(ui, 2, has_sessions, "Play the game");
        ui.label(
            "Start it from Steam as usual and play for at least a few minutes, ideally in a \
             demanding area. Then quit the game.",
        );
        if recording && !has_sessions {
            ui.horizontal(|ui| {
                ui.weak("No session recorded yet.");
                if ui.button("Check again").clicked() {
                    action = Some(Action::Refresh);
                }
            });
        }
    });

    theme::card(ui, |ui| {
        ui.horizontal(|ui| {
            theme::step(ui, 3, false, "Analyze a session");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if let Ok(dir) = &view.dir {
                    if dir.is_dir() && ui.small_button("Open folder").clicked() {
                        open_folder(dir);
                    }
                }
                if ui.small_button("Refresh").clicked() {
                    action = Some(Action::Refresh);
                }
            });
        });
        if let Err(error) = &view.dir {
            ui.colored_label(theme::RED, error);
        }
        if !has_sessions {
            ui.weak("Your recorded sessions will appear here.");
            return;
        }
        ui.label(format!(
            "Pick a session. The AI reads its numbers and proposes the next changes for the \
             {} goal; you review them on the Optimize tab.",
            app.mode.label()
        ));
        let running = app.session.as_ref().is_some_and(optimize::Session::is_running);
        let can_analyze = !running && app.scan.is_some() && !app.backends.is_empty();
        for (index, (file, stats)) in view.logs.iter().enumerate() {
            ui.separator();
            if session_row(ui, file, stats, can_analyze, index == 0) {
                action = Some(Action::Analyze(index));
            }
        }
    });

    if let Some(action) = action {
        app.pending_action = Some(optimize::Action::Monitor(action));
    }
}

fn manual_steps(ui: &mut Ui, line: &str, dir: Option<&PathBuf>) {
    ui.label("In Steam: right-click the game ➡ Properties ➡ General ➡ Launch options. Paste:");
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new(line).monospace().small());
        if ui.small_button("Copy").clicked() {
            ui.ctx().copy_text(line.to_owned());
            // MangoHud does not create the folder itself.
            if let Some(dir) = dir {
                let _ = fs::create_dir_all(dir);
            }
        }
    });
}

/// A big number with its unit underneath.
fn figure(ui: &mut Ui, value: &str, unit: &str) {
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        ui.label(RichText::new(value).size(22.0).strong());
        ui.label(RichText::new(unit).small().weak());
    });
    ui.add_space(14.0);
}

/// One recorded session. Returns true if Analyze was clicked.
fn session_row(
    ui: &mut Ui,
    file: &LogFile,
    stats: &Result<Stats, String>,
    can_analyze: bool,
    newest: bool,
) -> bool {
    let mut clicked = false;
    let when = fmt::date_time(file.modified);
    let stats = match stats {
        Ok(stats) => stats,
        Err(error) => {
            ui.label(RichText::new(when).strong());
            ui.colored_label(theme::AMBER, format!("This log could not be read: {error}"));
            return false;
        }
    };
    let short = stats.duration_s < SHORT_SESSION_SECONDS;
    ui.horizontal(|ui| {
        ui.vertical(|ui| {
            ui.set_width(170.0);
            ui.label(RichText::new(when).strong());
            ui.horizontal(|ui| {
                ui.weak(format!("{} played", fmt::elapsed(stats.duration_s as u64)));
                if newest {
                    theme::badge(ui, "newest", theme::ACCENT);
                }
            });
        });
        figure(ui, &format!("{:.0}", stats.fps_avg), "average fps");
        figure(ui, &format!("{:.0}", stats.fps_low_1), "1% low");
        figure(ui, &format!("{:.0}", stats.fps_low_01), "0.1% low");
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let button = if newest { theme::primary("Analyze") } else { egui::Button::new("Analyze") };
            clicked = ui
                .add_enabled(can_analyze, button)
                .on_hover_text("Let the AI read this session and propose the next round")
                .on_disabled_hover_text("An AI run is already in progress")
                .clicked();
        });
    });
    let percent = |value: Option<f64>| value.map_or("?".to_owned(), |v| format!("{v:.0}%"));
    let mut details = format!(
        "GPU {} · CPU {}",
        percent(stats.gpu_load_avg),
        percent(stats.cpu_load_avg)
    );
    if let Some(temp) = stats.gpu_temp_max {
        details.push_str(&format!(" · GPU up to {temp:.0} °C"));
    }
    if let Some(vram) = stats.vram_used_max_gb {
        details.push_str(&format!(" · {vram:.1} GB VRAM"));
    }
    ui.label(RichText::new(details).small().weak());
    if short {
        ui.label(
            RichText::new("Very short session: too little to judge the game by.")
                .small()
                .color(theme::AMBER),
        );
    }
    clicked
}
