//! The Settings screen: which AI the app uses, its model, and how
//! monitoring behaves.

use eframe::egui::{self, RichText, Ui};

use std::sync::mpsc::{self, Receiver, TryRecvError};

use super::{open_folder, optimize, theme, App};
use crate::update::{self, Release};
use crate::{agent, paths, settings, shortcut};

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

const MAX_WIDTH: f32 = 760.0;

pub fn show(app: &mut App, ui: &mut Ui) {
    let before = app.settings.clone();
    egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
        let width = (ui.available_width() - 80.0).clamp(320.0, MAX_WIDTH);
        let side = ((ui.available_width() - width) / 2.0).max(0.0);
        ui.horizontal_top(|ui| {
            ui.add_space(side);
            ui.vertical(|ui| {
                ui.set_width(width);
                ui.spacing_mut().item_spacing.y = 0.0;
                ui.add_space(28.0);
                ui.label(RichText::new("Settings").font(theme::title_font(40.0)).color(theme::TEXT));
                theme::heading(ui, "AI");
                ai(app, ui);
                theme::heading(ui, "Play");
                play(app, ui);
                if !app.library.roots.is_empty() {
                    theme::heading(ui, "Steam");
                    steam(app, ui);
                }
                theme::heading(ui, "App");
                about(app, ui);
                ui.add_space(40.0);
            });
        });
    });
    if app.settings != before {
        settings::save(&app.settings);
    }
}

/// One AI to choose: a radio mark, its name, and whether it is there.
fn backend_row(ui: &mut Ui, known: &agent::Known, found: bool, picked: bool, usable: bool) -> bool {
    let background = ui.painter().add(egui::Shape::Noop);
    let inner = ui.horizontal(|ui| {
        ui.set_min_height(36.0);
        ui.spacing_mut().item_spacing.x = 14.0;
        let (dot, _) = ui.allocate_exact_size(egui::vec2(18.0, 18.0), egui::Sense::hover());
        let ring = if picked { theme::ACCENT } else { theme::LINE_STRONG };
        ui.painter().circle_stroke(dot.center(), 8.0, egui::Stroke::new(1.5, ring));
        if picked {
            ui.painter().circle_filled(dot.center(), 4.5, theme::ACCENT);
        }
        let color = if found { theme::TEXT } else { theme::MUTED };
        theme::row_text(ui, known.what, if found { known.note } else { known.missing }, color);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if !found {
                ui.label(RichText::new("Not installed").font(theme::body(13.5)).color(theme::MUTED));
            }
        });
    });
    let rect = inner.response.rect.expand2(egui::vec2(10.0, 8.0));
    let sense = if usable { egui::Sense::click() } else { egui::Sense::hover() };
    let response = ui.interact(rect, ui.scope_id().with(("backend", known.label)), sense);
    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::RadioButton, usable, picked, known.what));
    if usable && (response.hovered() || response.has_focus()) {
        let fill = egui::Shape::rect_filled(rect, egui::CornerRadius::same(10), theme::ROW_HOVER);
        ui.painter().set(background, fill);
    }
    let response = if usable {
        response.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else if found {
        response.on_hover_text("The AI is working; wait for it to finish")
    } else {
        response
    };
    response.clicked()
}

/// Which AI is used, and its model.
fn ai(app: &mut App, ui: &mut Ui) {
    let running = app.ai_busy();
    theme::list(ui, |ui, rows| {
        let chosen = app.backends.get(app.backend_index).map(|backend| backend.label());
        let mut choose = None;
        for known in &agent::KNOWN {
            let found = app.backends.iter().position(|backend| backend.label() == known.label);
            let picked = chosen == Some(known.label);
            rows.begin(ui);
            if backend_row(ui, known, found.is_some(), picked, found.is_some() && !running) {
                choose = found;
            }
            rows.end(ui);
        }
        if let Some(index) = choose {
            app.choose_backend(index);
        }
        if !app.backends.is_empty() {
            rows.add(ui, "Model", "", |ui| {
                ui.add_enabled_ui(!running, |ui| optimize::model_picker(app, ui));
            });
        }
        if app.backends.iter().any(|backend| backend.label() == agent::ollama::LABEL) {
            let mut web = !app.settings.local_offline;
            let changed = rows.add(ui, "Web for the local model", "The app searches and reads for it", |ui| {
                theme::switch(ui, &mut web, "Web for the local model")
                    .on_hover_text(
                        "A local model cannot search by itself, so the app does it: it reads the game's \
                         PCGamingWiki page, searches DuckDuckGo, and hands a few pages to the model. Only \
                         the game's name and Steam id (and an achievement's name) leave this PC. Off keeps \
                         local runs fully offline.",
                    )
                    .changed()
            });
            if changed {
                app.settings.local_offline = !web;
                agent::web::set_enabled(web);
                settings::save(&app.settings);
            }
        }
        let note = if app.backends.is_empty() { "None found, so the AI features are off" } else { "" };
        let scan = rows.add(ui, "Installed AI tools", note, |ui| {
            ui.add_enabled(!running, egui::Button::new("Look again"))
                .on_hover_text("Check again which AI tools are installed, for example after starting Ollama")
                .clicked()
        });
        if scan {
            app.detect_backends();
        }
    });
}

/// Sessions and achievements while a game runs.
fn play(app: &mut App, ui: &mut Ui) {
    use settings::Place;
    theme::list(ui, |ui, rows| {
        let mut auto = !app.settings.manual_analysis;
        rows.add(ui, "Analyze each session", "The AI reads a recording when the game closes", |ui| {
            theme::switch(ui, &mut auto, "Analyze each session").on_hover_text(
                "After a recorded session of a minute or more, the AI reads it and proposes fixes. \
                 Recording is switched on per game, on its Optimize page.",
            );
        });
        app.settings.manual_analysis = !auto;

        let place = app.settings.pin_place;
        let where_ = if place == Place::Off { "Off" } else { place.label() };
        rows.add(ui, "Pinned achievements", &format!("Position: {where_}"), |ui| {
            ui.spacing_mut().item_spacing.x = 14.0;
            // A small picture of the screen: click a spot to put them there.
            let (cell, gap) = (egui::vec2(30.0, 18.0), 4.0);
            let size = egui::vec2(cell.x * 3.0 + gap * 4.0, cell.y * 3.0 + gap * 4.0);
            let (screen, _) = ui.allocate_exact_size(size, egui::Sense::hover());
            ui.painter().rect_filled(screen, egui::CornerRadius::same(7), theme::BACKGROUND);
            ui.painter().rect_stroke(screen, egui::CornerRadius::same(7), egui::Stroke::new(1.0, theme::LINE_STRONG), egui::StrokeKind::Inside);
            for (row, places) in Place::GRID.iter().enumerate() {
                for (column, place) in places.iter().enumerate() {
                    let Some(place) = *place else { continue };
                    let min = screen.min + egui::vec2(gap + column as f32 * (cell.x + gap), gap + row as f32 * (cell.y + gap));
                    let rect = egui::Rect::from_min_size(min, cell);
                    let response = ui
                        .interact(rect, ui.scope_id().with(("place", row, column)), egui::Sense::click())
                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                        .on_hover_text(place.label());
                    let selected = app.settings.pin_place == place;
                    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::RadioButton, true, selected, place.label()));
                    let fill = if selected {
                        theme::ACCENT
                    } else if response.hovered() || response.has_focus() {
                        theme::LINE_STRONG
                    } else {
                        theme::RAISED
                    };
                    ui.painter().rect_filled(rect, egui::CornerRadius::same(4), fill);
                    if response.clicked() {
                        // A second click on the chosen spot switches it off.
                        app.settings.pin_place = if selected { Place::Off } else { place };
                    }
                }
            }
            let with_pins = app.settings.pins.keys().next().copied();
            let preview = ui
                .add_enabled(with_pins.is_some(), egui::Button::new("Preview"))
                .on_hover_text("Shows them for 10 seconds. Up to 3, pinned from a game's achievement list.")
                .on_disabled_hover_text("Pin an achievement first, on a game's achievement list");
            if let (true, Some(appid)) = (preview.clicked(), with_pins) {
                // Saved first: the preview reads the place from the file.
                settings::save(&app.settings);
                super::spawn_pin_overlay(&["preview", &appid.to_string()]);
            }
        });

        let preview = rows.add(ui, "Unlock pop-up", "", |ui| ui.button("Preview").clicked());
        if preview {
            if let Some(sample) = super::unlock::Unlock::sample(app) {
                sample.play(app);
            }
        }
    });
}

/// The app itself: its version, its menu entry, its files.
fn about(app: &mut App, ui: &mut Ui) {
    let running = app.ai_busy();
    theme::list(ui, |ui, rows| {
        let mut grid = app.settings.test_look;
        rows.add(ui, "Test look: icon grid", "Home becomes a plain grid of games", |ui| {
            theme::switch(ui, &mut grid, "Test look: icon grid").on_hover_text(
                "An experiment. Home shows only your games as square tiles on a navy page, with a \
                 gear for Settings. Arrow keys move, Enter opens a game. Switch it off here to get \
                 the usual Home back.",
            );
        });
        let mut terminal = app.settings.terminal_look;
        rows.add(ui, "Test look: terminal", "Home becomes a text screen: list, facts, keys", |ui| {
            theme::switch(ui, &mut terminal, "Test look: terminal").on_hover_text(
                "An experiment. Home shows the library as a terminal screen: games on the left, the \
                 selected game's facts on the right. j/k or the arrows move, Enter plays, O optimizes, \
                 A opens achievements, S opens Settings. Switch it off here to get the usual Home back.",
            );
        });
        // One test look at a time: the one just switched on wins.
        if terminal && !app.settings.terminal_look {
            grid = false;
        } else if grid && !app.settings.test_look {
            terminal = false;
        }
        app.settings.test_look = grid;
        app.settings.terminal_look = terminal;
        version(app, ui, rows);
        app_menu(app, ui, rows);
        if let Some(dir) = paths::data_dir() {
            let open = rows.add(ui, "Data folder", &dir.display().to_string(), |ui| ui.button("Open").clicked());
            if open {
                open_folder(&dir);
            }
        }
        let setup = rows.add(ui, "First-run setup", "", |ui| {
            ui.add_enabled(!running, egui::Button::new("Run again")).clicked()
        });
        if setup {
            app.show_setup = true;
        }
    });
}

/// The running version, and updating to a newer one from GitHub.
fn version(app: &mut App, ui: &mut Ui, rows: &mut theme::Rows) {
    // Results of the worker threads.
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

    let mut next = None;
    let note = match &app.update {
        Update::Idle | Update::Failed(_) if update::replaced() => "Restart needed".to_owned(),
        Update::UpToDate => "Up to date".to_owned(),
        Update::Checking(_) => "Checking…".to_owned(),
        Update::Available(release) => format!("{} is out", release.version),
        Update::Installing(version, _) => format!("Installing {version}…"),
        Update::Installed(version) => format!("{version} installed"),
        Update::Idle | Update::Failed(_) => String::new(),
    };
    rows.add(ui, &format!("Version {}", update::current()), &note, |ui| {
        let check = |ui: &mut Ui, label: &str| {
            ui.button(label)
                .on_hover_text("Asks GitHub for the newest release. Nothing is downloaded yet.")
                .clicked()
        };
        let start_check = |ui: &Ui| {
            let (tx, rx) = mpsc::channel();
            let ctx = ui.ctx().clone();
            std::thread::spawn(move || {
                let _ = tx.send(update::check());
                ctx.request_repaint();
            });
            Update::Checking(rx)
        };
        let mut restart = |ui: &mut Ui, hint: &str| {
            let button = ui.add(theme::primary("Restart"));
            let button = if hint.is_empty() { button } else { button.on_hover_text(hint) };
            if button.clicked() {
                match update::restart() {
                    Ok(()) => ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close),
                    Err(e) => next = Some(Update::Failed(e)),
                }
            }
        };
        match &app.update {
            Update::Idle | Update::Failed(_) if update::replaced() => restart(
                ui,
                "The program's file changed while the app was open. Restarting starts the one that is there now.",
            ),
            Update::Idle => {
                if check(ui, "Check for updates") {
                    next = Some(start_check(ui));
                }
            }
            Update::Checking(_) | Update::Installing(..) => {
                ui.spinner();
            }
            Update::UpToDate => {
                if check(ui, "Check again") {
                    next = Some(start_check(ui));
                }
            }
            Update::Available(release) => {
                let clicked = ui
                    .add(theme::primary("Update"))
                    .on_hover_text(
                        "Downloads the new version from the project's GitHub releases, checks it, \
                         and replaces this program. The old one is kept next to it as a .old file.",
                    )
                    .clicked();
                if clicked {
                    let (tx, rx) = mpsc::channel();
                    let ctx = ui.ctx().clone();
                    let release = release.clone();
                    let version = release.version.clone();
                    std::thread::spawn(move || {
                        let _ = tx.send(update::install(&release));
                        ctx.request_repaint();
                    });
                    next = Some(Update::Installing(version, rx));
                }
            }
            Update::Installed(_) => restart(ui, ""),
            Update::Failed(_) => {
                if check(ui, "Try again") {
                    next = Some(start_check(ui));
                }
            }
        }
    });
    if let Update::Failed(error) = &app.update {
        ui.colored_label(theme::RED, error);
        ui.add_space(12.0);
    }
    if let Some(next) = next {
        app.update = next;
    }
}

/// Put the app in the desktop's app menu, or take it out again.
fn app_menu(app: &mut App, ui: &mut Ui, rows: &mut theme::Rows) {
    let installed = *app.shortcut.get_or_insert_with(shortcut::is_installed);
    let note = if installed { "Added" } else { "Not added" };
    let result = rows.add(ui, "App menu", note, |ui| {
        if installed {
            ui.button("Remove")
                .on_hover_text("Deletes the menu entry and its icon. The app itself stays.")
                .clicked()
                .then(shortcut::remove)
        } else {
            ui.button("Add")
                .on_hover_text(
                    "Adds Steam Optimizer to your desktop's app menu, starting it from where \
                     it is now. If you move the program, add it again.",
                )
                .clicked()
                .then(shortcut::install)
        }
    });
    if let Some(result) = result {
        app.shortcut_error = result.err();
        // Read the state back from disk.
        app.shortcut = None;
    }
    if let Some(error) = &app.shortcut_error {
        ui.colored_label(theme::RED, error);
        ui.add_space(12.0);
    }
}

/// Saving launch options and the Proton build without closing Steam.
fn steam(app: &mut App, ui: &mut Ui) {
    use crate::steam::{config, remote};
    theme::list(ui, |ui, rows| {
        let mut on = app.settings.live_steam;
        let (note, color) = if !app.settings.live_steam {
            ("Launch options and Proton, without closing Steam", theme::MUTED)
        } else if remote::ready() {
            ("Connected", theme::GREEN)
        } else if config::is_running() {
            ("Restart Steam once to switch it on", theme::AMBER)
        } else {
            ("Switches on when Steam starts", theme::MUTED)
        };
        rows.begin(ui);
        let changed = ui
            .horizontal(|ui| {
                ui.set_min_height(36.0);
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 3.0;
                    ui.label(RichText::new("Save while Steam runs").font(theme::semibold(15.0)).color(theme::TEXT));
                    ui.label(RichText::new(note).font(theme::body(13.0)).color(color));
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    theme::switch(ui, &mut on, "Save while Steam runs")
                        .on_hover_text(
                            "Launch options and the Proton build are saved through Steam itself, so it does \
                             not have to be closed. This opens Steam's remote control on a local port: while \
                             it is on, any program on this PC can control Steam's interface through it. It is \
                             not reachable from the internet. Unofficial; a Steam update can break it, and the \
                             app then asks to close Steam as before.",
                        )
                        .changed()
                })
                .inner
            })
            .inner;
        rows.end(ui);
        if changed {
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
        if let Some(error) = &app.steam_switch_error {
            ui.colored_label(theme::RED, error);
            ui.add_space(12.0);
        }
    });
}
