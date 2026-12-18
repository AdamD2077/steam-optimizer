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
use crate::steam::config::Setting;
use crate::steam::launch::{self, Tweak};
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

/// One change to a game's launch options.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Launch {
    /// Session logging on or off.
    Recording(bool),
    /// One launch switch on or off.
    Tweak(Tweak, bool),
    /// MangoHud's overlay shown or hidden while recording.
    Hud(bool),
}

/// Something the user clicked in the section.
pub enum Action {
    /// Change the launch options.
    Set(Launch),
    /// Close Steam first, then change them.
    CloseSteamAndSet(Launch),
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
    pub(super) fn set_monitoring(&mut self, appid: u32, change: Launch) {
        self.monitor_prompt = None;
        self.monitor_error = self.try_set_monitoring(appid, change).err();
        self.reload_monitor(appid);
        self.refresh_review(appid);
        self.reload_changes();
    }

    fn try_set_monitoring(&mut self, appid: u32, change: Launch) -> Result<(), String> {
        let steam = self.steam_context(appid);
        let files = steam
            .files
            .as_ref()
            .ok_or("No Steam account with saved settings was found.")?;
        let store = self.store.as_ref().ok_or("could not find a data directory")?;
        let (current, _) = files.current(appid).map_err(|e| e.to_string())?;
        let old = current.as_deref().unwrap_or_default();
        let new = match change {
            Launch::Recording(true) => {
                let dir = monitor::log_dir(appid).map_err(|e| e.to_string())?;
                // MangoHud does not create the folder itself.
                fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
                monitor::enable(old, &dir).map_err(|e| e.to_string())?
            }
            Launch::Recording(false) => monitor::disable(old),
            Launch::Hud(show) => monitor::set_hud(old, show),
            // HDR only works through the Wayland driver.
            Launch::Tweak(Tweak::Hdr, true) => launch::set(&launch::set(old, Tweak::Hdr, true), Tweak::Wayland, true),
            Launch::Tweak(Tweak::Wayland, false) => launch::set(&launch::set(old, Tweak::Hdr, false), Tweak::Wayland, false),
            Launch::Tweak(tweak, on) => launch::set(old, tweak, on),
        };
        if new == old {
            return Ok(());
        }
        if files.is_running() {
            // The launcher would overwrite the change; let the user choose.
            self.monitor_prompt = Some((appid, change));
            return Ok(());
        }
        files.prepare()?;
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
        let task = Task::Monitor { report };
        self.start_run(game, task, ctx);
    }

    /// A recorded session has just ended: show it, and have the AI read it
    /// unless the user switched that off or it cannot run right now.
    pub(super) fn session_ended(&mut self, appid: u32, seconds: f64, ctx: &egui::Context) {
        let shown = self.monitor.as_ref().is_some_and(|view| view.appid == appid);
        let busy = self.session.as_ref().is_some_and(|session| session.is_running());
        let can_analyze = !self.settings.manual_analysis
            && seconds >= SHORT_SESSION_SECONDS
            && !busy
            && self.scan.is_some()
            && !self.backends.is_empty();
        if can_analyze {
            if let Some(game) = self.find_game(appid) {
                self.reload_monitor(appid);
                self.analyze_session(&game, 0, ctx);
                return;
            }
        }
        if shown {
            self.reload_monitor(appid);
        }
        if let Some(info) = self.info.get_mut(&appid) {
            info.new_session = true;
        }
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
                if let Some(info) = self.info.get_mut(&game.appid) {
                    info.new_session = false;
                }
                // The run and its proposal are shown on the Optimize tab.
                self.game_tab = (game.appid, GameTab::Optimize);
            }
        }
    }
}

/// The Monitor panel of the Optimize page: the newest recorded session at
/// a glance, the AI's finding, and the switch that records every session.
/// Heroic's Flatpak runs games in its own sandbox: MangoHud would have to
/// be installed inside it, and it cannot write into this app's log folder.
fn can_record(game: &Game) -> bool {
    !game.heroic.as_ref().is_some_and(|entry| entry.flatpak)
}

fn no_recording(ui: &mut Ui) {
    ui.label(RichText::new("Recording is not available for Heroic's Flatpak yet.").color(theme::MUTED))
        .on_hover_text("MangoHud would have to run inside the Flatpak's sandbox.");
}

/// "Steam" or "Heroic", for messages.
fn launcher_name(game: &Game) -> &'static str {
    if game.on_steam() {
        "Steam"
    } else {
        "Heroic"
    }
}

pub fn panel(app: &mut App, ui: &mut Ui, game: &Game, finding: Option<&str>, running: bool) {
    if app.monitor.as_ref().is_none_or(|view| view.appid != game.appid) {
        app.reload_monitor(game.appid);
    }
    let mut action = None;
    theme::card(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 14.0;
        ui.label(
            RichText::new("MONITOR · LAST SESSION")
                .font(theme::mono(12.0))
                .color(theme::MUTED),
        );
        let mangohud = app.scan.as_ref().is_some_and(|scan| scan.tools.mangohud.installed);
        if app.scan.is_some() && !mangohud {
            ui.colored_label(
                theme::AMBER,
                "MangoHud is missing. Install it in My PC.",
            );
            return;
        }
        let Some(view) = &app.monitor else { return };
        match view.logs.first() {
            Some((file, Ok(stats))) => {
                // The session before this one, to show what changed.
                let before = view.logs.get(1).and_then(|(file, stats)| Some((file, stats.as_ref().ok()?)));
                let old = before.map(|(_, stats)| stats);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 28.0;
                    // A 1% low far under the average is felt as stutter.
                    let uneven = stats.fps_low_1 < stats.fps_avg * 0.6;
                    panel_figure(ui, stats.fps_avg, old.map(|s| s.fps_avg), "avg FPS", theme::TEXT);
                    // Figures stay white; the finding below says what is wrong.
                    let low_color = theme::TEXT;
                    let _ = uneven;
                    panel_figure(ui, stats.fps_low_1, old.map(|s| s.fps_low_1), "1% low", low_color);
                });
                frame_time_graph(ui, stats, old);
                if let Some((file, _)) = before {
                    let text = format!("vs {}", fmt::when(file.modified));
                    ui.label(RichText::new(text).font(theme::mono(12.0)).color(theme::MUTED))
                        .on_hover_text("The grey line and the percentages compare with the session before this one");
                }
                ui.scope(|ui| {
                    ui.spacing_mut().item_spacing.y = 6.0;
                    if let Some(load) = stats.gpu_load_avg {
                        meter(ui, "GPU", load, "Average graphics card load");
                    }
                    if let Some(load) = stats.cpu_load_avg {
                        meter(ui, "CPU", load, "Average processor load");
                    }
                });
                if let Some(finding) = finding {
                    ui.label(RichText::new(finding).font(theme::semibold(14.5)).color(theme::AMBER));
                }
                let mut facts = vec![fmt::when(file.modified), fmt::elapsed(stats.duration_s as u64)];
                if let Some(vram) = stats.vram_used_max_gb {
                    facts.push(format!("{vram:.1} GB VRAM"));
                }
                ui.label(RichText::new(facts.join(" · ")).font(theme::mono(12.0)).color(theme::MUTED))
                    .on_hover_text("When it was recorded, how long you played, and the most video memory used");
                let can_analyze = !running && app.scan.is_some() && !app.backends.is_empty();
                let analyze = ui
                    .add_enabled(can_analyze, egui::Button::new("Analyze this session"))
                    .on_hover_text("The AI reads the recording and proposes fixes for you to review");
                if analyze.clicked() {
                    action = Some(Action::Analyze(0));
                }
            }
            Some((_, Err(error))) => {
                ui.colored_label(theme::RED, error);
            }
            None => {
                if let Some(finding) = finding {
                    ui.label(RichText::new(finding).font(theme::semibold(14.5)).color(theme::AMBER));
                }
                no_session(ui);
            }
        }
    });
    if let Some(action) = action {
        app.pending_action = Some(optimize::Action::Monitor(action));
    }
}

/// How the game is started: recording, the in-game HUD, and the launch
/// switches this PC can use. A card of its own under the plan.
pub fn launch_card(app: &mut App, ui: &mut Ui, game: &Game) {
    let mut action = None;
    theme::card(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 14.0;
        let Some(view) = &app.monitor else { return };
        let busy = app.steam_closing.is_some();
        match &view.launch {
            Err(error) => {
                ui.colored_label(theme::RED, error);
            }
            Ok(options) => {
                ui.label(RichText::new("RECORDING").font(theme::mono(12.0)).color(theme::MUTED));
                if can_record(game) {
                    ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 28.0;
                    let mut on = monitor::is_enabled(options.as_deref().unwrap_or_default());
                    let switch = ui
                        .add_enabled_ui(!busy, |ui| theme::toggle(ui, &mut on, "Record sessions"))
                        .inner
                        .on_hover_text(
                            "MangoHud logs every frame while you play. This adds a prefix to the \
                             game's launch options and keeps the options you already have.",
                        );
                    if switch.changed() {
                        action = Some(Action::Set(Launch::Recording(on)));
                    }
                    if on {
                        let mut show = !monitor::hud_hidden(options.as_deref().unwrap_or_default());
                        let hud = ui
                            .add_enabled_ui(!busy, |ui| theme::toggle(ui, &mut show, "Show HUD in game"))
                            .inner
                            .on_hover_text(
                                "MangoHud's overlay with frame rate and load. Off hides it; the \
                                 session is still recorded. Right Shift + F12 toggles it in game.",
                            );
                        if hud.changed() {
                            action = Some(Action::Set(Launch::Hud(show)));
                        }
                    }
                    });
                } else {
                    no_recording(ui);
                }
                // Switches for how the launcher starts the game.
                let current = options.as_deref().unwrap_or_default();
                let gamemode = app.scan.as_ref().is_some_and(|scan| scan.tools.gamemode.installed);
                divider(ui);
                let caption = ui.add(
                    egui::Label::new(RichText::new("LAUNCH").font(theme::mono(12.0)).color(theme::MUTED))
                        .sense(egui::Sense::click()),
                );
                if !current.is_empty() {
                    // The full line is one hover away; a click copies it.
                    let caption = caption
                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                        .on_hover_text(format!("{current}\n\nClick to copy"));
                    if caption.clicked() {
                        ui.ctx().copy_text(current.to_owned());
                    }
                }
                // Only what this PC can use. Until the scan is in, nothing is
                // ruled out; a switch that is on always shows, so it can be
                // turned off.
                let vendors: Option<Vec<&str>> =
                    app.scan.as_ref().map(|scan| scan.gpus.iter().map(|gpu| gpu.vendor.as_str()).collect());
                let wayland = app.scan.as_ref().is_none_or(|scan| scan.session.session_type.as_deref() == Some("wayland"));
                ui.horizontal_wrapped(|ui| {
                    // Disabled here, not per chip: a chip in a scope of its
                    // own would not wrap onto the next line.
                    if busy {
                        ui.disable();
                    }
                    ui.spacing_mut().item_spacing = egui::vec2(8.0, 8.0);
                    for tweak in Tweak::ALL {
                        if (tweak.needs_proton() && game.is_native()) || (tweak == Tweak::GameMode && !gamemode) {
                            continue;
                        }
                        let mut on = launch::is_on(current, tweak);
                        if !on && vendors.as_ref().is_some_and(|vendors| !tweak.fits(vendors, wayland)) {
                            continue;
                        }
                        let switch = theme::toggle_chip(ui, &mut on, tweak.label()).on_hover_text(tweak.hint());
                        if switch.changed() {
                            action = Some(Action::Set(Launch::Tweak(tweak, on)));
                        }
                    }
                });
            }
        }
    });
    if let Some(action) = action {
        app.pending_action = Some(optimize::Action::Monitor(action));
    }
}

/// The question about closing the launcher to save a switch, and why the
/// last change did not work. Drawn at the top of the page.
pub fn notices(app: &mut App, ui: &mut Ui, game: &Game) {
    let busy = app.steam_closing.is_some();
    if let Some((_, on)) = app.monitor_prompt.filter(|(appid, _)| *appid == game.appid && !busy) {
        theme::notice(ui, theme::AMBER, |ui| {
            let name = launcher_name(game);
            ui.label(RichText::new(format!("{name} is running")).strong());
            ui.label(format!("This can only be changed while {name} is closed."))
                .on_hover_text(format!(
                    "{name} keeps launch options in memory and writes them out again. \
                     Closing it stops any download it is doing."
                ));
            ui.horizontal_wrapped(|ui| {
                if ui.add(theme::primary(format!("Close {name} and save"))).clicked() {
                    app.pending_action = Some(optimize::Action::Monitor(Action::CloseSteamAndSet(on)));
                }
                if ui.button("Cancel").clicked() {
                    app.pending_action = Some(optimize::Action::Monitor(Action::CancelPrompt));
                }
            });
        });
    }
    if let Some(error) = &app.monitor_error {
        theme::notice(ui, theme::RED, |ui| ui.colored_label(theme::RED, error));
    }
}

/// A thin line between the parts of the panel.
fn divider(ui: &mut Ui) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 1.0), egui::Sense::hover());
    ui.painter().hline(rect.x_range(), rect.center().y, egui::Stroke::new(1.0, theme::LINE));
}

/// A flat line where the frame-time graph will be.
fn no_session(ui: &mut Ui) {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 84.0), egui::Sense::hover());
    let painter = ui.painter();
    let y = rect.bottom() - 18.0;
    let line = [egui::pos2(rect.left(), y), egui::pos2(rect.right(), y)];
    painter.extend(egui::Shape::dashed_line(&line, egui::Stroke::new(1.5, theme::LINE_STRONG), 6.0, 6.0));
    painter.text(
        egui::pos2(rect.center().x, rect.top() + 26.0),
        egui::Align2::CENTER_CENTER,
        "No session yet",
        theme::semibold(14.5),
        theme::MUTED,
    );
    response.on_hover_text("Turn on Record sessions, play for a few minutes, then quit the game.");
}

/// "GPU ▬▬▬▬▬▬── 78%": a load as a bar.
fn meter(ui: &mut Ui, label: &str, percent: f64, hover: &str) {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 16.0), egui::Sense::hover());
    let painter = ui.painter();
    let font = theme::mono(12.0);
    painter.text(rect.left_center(), egui::Align2::LEFT_CENTER, label, font.clone(), theme::MUTED);
    painter.text(rect.right_center(), egui::Align2::RIGHT_CENTER, format!("{percent:.0}%"), font, theme::TEXT);
    let track = egui::Rect::from_min_max(
        egui::pos2(rect.left() + 38.0, rect.center().y - 3.0),
        egui::pos2(rect.right() - 44.0, rect.center().y + 3.0),
    );
    let radius = egui::CornerRadius::same(3);
    painter.rect_filled(track, radius, theme::RAISED);
    let share = (percent / 100.0).clamp(0.0, 1.0) as f32;
    let mut filled = track;
    filled.set_width(track.width() * share);
    painter.rect_filled(filled, radius, theme::ACCENT);
    response.on_hover_text(hover);
}

/// A large number over its label.
fn panel_figure(ui: &mut Ui, value: f64, before: Option<f64>, label: &str, color: egui::Color32) {
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 4.0;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            ui.label(RichText::new(format!("{value:.0}")).font(theme::mono(32.0)).color(color));
            if let Some(percent) = before.and_then(|before| change(before, value)) {
                let (text, color) = match percent {
                    p if p > 0 => (format!("+{p}%"), theme::GREEN),
                    p if p < 0 => (format!("{p}%"), theme::AMBER),
                    _ => ("=".to_owned(), theme::MUTED),
                };
                theme::badge(ui, &text, color);
            }
        });
        ui.label(RichText::new(label).size(12.0).color(theme::MUTED));
    });
}

/// Whole percent from `before` to `now`; nothing when there is no base.
fn change(before: f64, now: f64) -> Option<i64> {
    (before > 0.0 && now.is_finite()).then(|| ((now - before) / before * 100.0).round() as i64)
}

/// The slowest frame time in each slice of a session.
fn frame_times(stats: &Stats) -> Vec<f64> {
    stats
        .timeline
        .iter()
        .filter(|bucket| bucket.fps_min > 0.0)
        .map(|bucket| 1000.0 / bucket.fps_min)
        .collect()
}

/// The slowest frame time in each slice of the session, as a line, over
/// the session before it in grey.
fn frame_time_graph(ui: &mut Ui, stats: &Stats, before: Option<&Stats>) {
    let size = egui::vec2(ui.available_width(), 100.0);
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::hover());
    let times = frame_times(stats);
    if times.len() < 2 {
        return;
    }
    let old = before.map(frame_times).filter(|old| old.len() >= 2).unwrap_or_default();
    let worst = times.iter().copied().fold(0.0, f64::max);
    // One scale for both lines, so higher always means slower.
    let top = old.iter().copied().fold(worst, f64::max) * 1.15;
    let line = |times: &[f64]| -> Vec<egui::Pos2> {
        times
            .iter()
            .enumerate()
            .map(|(i, time)| {
                let x = rect.left() + rect.width() * i as f32 / (times.len() - 1) as f32;
                egui::pos2(x, rect.bottom() - rect.height() * (time / top) as f32)
            })
            .collect()
    };
    if !old.is_empty() {
        ui.painter().add(egui::Shape::line(line(&old), egui::Stroke::new(1.5, theme::LINE_STRONG)));
    }
    ui.painter().add(egui::Shape::line(line(&times), egui::Stroke::new(2.0, theme::ACCENT)));
    response.on_hover_text(format!("Slowest frame in each part of the session. Worst: {worst:.1} ms."));
}

/// Every recorded session: three steps, from switching recording on to
/// analyzing a session.
pub fn show(app: &mut App, ui: &mut Ui, game: &Game) {
    if !can_record(game) {
        theme::card(ui, no_recording);
        return;
    }
    let mangohud = app.scan.as_ref().is_some_and(|scan| scan.tools.mangohud.installed);
    if app.scan.is_some() && !mangohud {
        theme::notice(ui, theme::AMBER, |ui| {
            ui.label(RichText::new("MangoHud is missing. Install it in My PC.").strong());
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

    theme::card(ui, |ui| {
        theme::step(ui, 1, recording, "Turn on recording");
        match &view.launch {
            Err(error) => {
                ui.colored_label(theme::RED, error);
            }
            Ok(options) => {
                let options = options.as_deref().unwrap_or_default();
                ui.horizontal(|ui| {
                    if recording {
                        theme::badge(ui, "Recording is on", theme::GREEN);
                        if ui.add_enabled(!busy, egui::Button::new("Turn off")).clicked() {
                            action = Some(Action::Set(Launch::Recording(false)));
                        }
                    } else if ui.add_enabled(!busy, theme::primary("Turn on recording")).clicked() {
                        action = Some(Action::Set(Launch::Recording(true)));
                    }
                });
                if !recording {
                    let line = view
                        .dir
                        .as_ref()
                        .ok()
                        .and_then(|dir| monitor::enable(options, dir).ok());
                    if let Some(line) = line.filter(|_| game.on_steam()) {
                        egui::CollapsingHeader::new(RichText::new("Or set it in Steam yourself").small())
                            .id_salt("monitor_manual")
                            .show(ui, |ui| manual_steps(ui, &line, view.dir.as_ref().ok()));
                    }
                }
            }
        }
    });

    theme::card(ui, |ui| {
        theme::step(ui, 2, has_sessions, "Play the game");
        ui.label(RichText::new("A few minutes in a demanding area, then quit.").color(theme::MUTED));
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
            ui.weak("No sessions yet.");
            return;
        }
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

/// One launch switch, for the terminal look.
pub(super) struct Switch {
    pub label: &'static str,
    pub hint: &'static str,
    pub on: bool,
    pub change: Launch,
}

/// The switches for how a game is started, as `launch_card` offers them.
pub(super) fn switches(app: &mut App, game: &Game) -> Result<Vec<Switch>, String> {
    if app.monitor.as_ref().is_none_or(|view| view.appid != game.appid) {
        app.reload_monitor(game.appid);
    }
    let Some(view) = &app.monitor else { return Ok(Vec::new()) };
    let options = view.launch.clone()?;
    let current = options.as_deref().unwrap_or_default();
    let gamemode = app.scan.as_ref().is_some_and(|scan| scan.tools.gamemode.installed);
    let vendors: Option<Vec<&str>> = app.scan.as_ref().map(|scan| scan.gpus.iter().map(|gpu| gpu.vendor.as_str()).collect());
    let wayland = app.scan.as_ref().is_none_or(|scan| scan.session.session_type.as_deref() == Some("wayland"));
    let mut list = Vec::new();
    for tweak in Tweak::ALL {
        if (tweak.needs_proton() && game.is_native()) || (tweak == Tweak::GameMode && !gamemode) {
            continue;
        }
        let on = launch::is_on(current, tweak);
        if !on && vendors.as_ref().is_some_and(|vendors| !tweak.fits(vendors, wayland)) {
            continue;
        }
        list.push(Switch { label: tweak.label(), hint: tweak.hint(), on, change: Launch::Tweak(tweak, !on) });
    }
    if can_record(game) {
        let on = monitor::is_enabled(current);
        list.push(Switch {
            label: "Record sessions",
            hint: "MangoHud logs every frame while you play. This adds a prefix to the game's launch options and \
                   keeps the options you already have.",
            on,
            change: Launch::Recording(!on),
        });
        if on {
            let show = !monitor::hud_hidden(current);
            list.push(Switch {
                label: "Show HUD in game",
                hint: "MangoHud's overlay with frame rate and load. Off hides it; the session is still recorded. \
                       Right Shift + F12 toggles it in game.",
                on: show,
                change: Launch::Hud(!show),
            });
        }
    }
    Ok(list)
}

/// The newest recorded session, for the terminal look.
pub(super) enum Last {
    NoMangoHud,
    Nothing,
    Unreadable(String),
    Session { when: String, length: String, avg: f64, low: f64, gpu: Option<f64>, cpu: Option<f64>, vram: Option<f64> },
}

pub(super) fn last_session(app: &App) -> Last {
    if app.scan.as_ref().is_some_and(|scan| !scan.tools.mangohud.installed) {
        return Last::NoMangoHud;
    }
    match app.monitor.as_ref().and_then(|view| view.logs.first()) {
        Some((file, Ok(stats))) => Last::Session {
            when: fmt::when(file.modified),
            length: fmt::elapsed(stats.duration_s as u64),
            avg: stats.fps_avg,
            low: stats.fps_low_1,
            gpu: stats.gpu_load_avg,
            cpu: stats.cpu_load_avg,
            vram: stats.vram_used_max_gb,
        },
        Some((_, Err(error))) => Last::Unreadable(error.clone()),
        None => Last::Nothing,
    }
}
