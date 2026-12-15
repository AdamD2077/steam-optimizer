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

const MAX_WIDTH: f32 = 860.0;

fn caption(ui: &mut Ui, text: &str) {
    ui.label(RichText::new(text).font(theme::mono(12.0)).color(theme::MUTED));
}

pub fn show(app: &mut App, ui: &mut Ui) {
    let before = app.settings.clone();
    egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
        let width = (ui.available_width() - 80.0).clamp(320.0, MAX_WIDTH);
        let side = ((ui.available_width() - width) / 2.0).max(0.0);
        ui.horizontal_top(|ui| {
            ui.add_space(side);
            ui.vertical(|ui| {
                ui.set_width(width);
                ui.add_space(28.0);
                ui.label(RichText::new("Settings").font(theme::title_font(48.0)).color(theme::TEXT));
                ui.add_space(16.0);
                ai(app, ui);
                monitoring(app, ui);
                pinned(app, ui);
                steam(app, ui);
                data(ui);
                app_menu(app, ui);
                version(app, ui);
                ui.add_space(32.0);
            });
        });
    });
    if app.settings != before {
        settings::save(&app.settings);
    }
}

/// Which AI is used, and its model.
fn ai(app: &mut App, ui: &mut Ui) {
    let running = app.ai_busy();
    theme::card(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 12.0;
        caption(ui, "AI");
        let chosen = app.backends.get(app.backend_index).map(|backend| backend.label());
        let mut choose = None;
        for known in &agent::KNOWN {
            let found = app.backends.iter().position(|backend| backend.label() == known.label);
            let picked = chosen == Some(known.label);
            let usable = found.is_some() && !running;
            let frame = egui::Frame::new()
                .fill(if picked { theme::mix(theme::PANEL, theme::ACCENT, 0.10) } else { theme::BACKGROUND })
                .stroke(egui::Stroke::new(1.0, if picked { theme::ACCENT } else { theme::LINE }))
                .corner_radius(egui::CornerRadius::same(12))
                .inner_margin(egui::Margin::symmetric(16, 14));
            let inner = frame.show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 14.0;
                    // The mark: a filled dot for the one in use.
                    let (dot, _) = ui.allocate_exact_size(egui::vec2(18.0, 18.0), egui::Sense::hover());
                    let ring = if picked { theme::ACCENT } else { theme::LINE_STRONG };
                    ui.painter().circle_stroke(dot.center(), 8.0, egui::Stroke::new(1.5, ring));
                    if picked {
                        ui.painter().circle_filled(dot.center(), 4.5, theme::ACCENT);
                    }
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 4.0;
                        ui.horizontal(|ui| {
                            let color = if found.is_some() { theme::TEXT } else { theme::MUTED };
                            ui.label(RichText::new(known.what).font(theme::semibold(16.0)).color(color));
                            ui.label(RichText::new(known.label).font(theme::mono(12.0)).color(theme::MUTED));
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if picked {
                                    theme::badge(ui, "in use", theme::ACCENT_LIGHT);
                                } else if found.is_some() {
                                    theme::badge(ui, "ready", theme::GREEN);
                                } else {
                                    theme::badge(ui, "not found", theme::MUTED);
                                }
                            });
                        });
                        let text = if found.is_some() { known.note } else { known.missing };
                        ui.add(egui::Label::new(RichText::new(text).color(theme::MUTED)).wrap());
                    });
                });
            });
            let id = ui.scope_id().with(("backend", known.label));
            let sense = if usable { egui::Sense::click() } else { egui::Sense::hover() };
            let response = ui.interact(inner.response.rect, id, sense);
            response.widget_info(|| {
                egui::WidgetInfo::selected(egui::Role::RadioButton, usable, picked, known.what)
            });
            if response.has_focus() || (usable && response.hovered() && !picked) {
                ui.painter().rect_stroke(
                    inner.response.rect,
                    egui::CornerRadius::same(12),
                    egui::Stroke::new(1.0, theme::ACCENT_LIGHT),
                    egui::StrokeKind::Inside,
                );
            }
            let response = if usable {
                response.on_hover_cursor(egui::CursorIcon::PointingHand)
            } else if found.is_some() {
                response.on_hover_text("The AI is working; wait for it to finish")
            } else {
                response
            };
            if response.clicked() {
                choose = found;
            }
        }
        if let Some(index) = choose {
            app.choose_backend(index);
        }
        if app.backends.is_empty() {
            ui.colored_label(theme::AMBER, "No AI was found, so the AI features are off.");
        } else {
            ui.add_enabled_ui(!running, |ui| {
                ui.horizontal(|ui| {
                    ui.label("Model");
                    optimize::model_picker(app, ui);
                })
                .response
                .on_hover_text("\"Default\" lets the tool choose. For a local model it is the largest one that fits a common graphics card.");
            });
        }
        if app.backends.iter().any(|backend| backend.label() == agent::ollama::LABEL) {
            let mut web = !app.settings.local_offline;
            let changed = theme::toggle(ui, &mut web, "Local model: search the web")
                .on_hover_text(
                    "A local model cannot search by itself, so the app does it: it reads the game's \
                     PCGamingWiki page, searches DuckDuckGo, and hands a few pages to the model. Only \
                     the game's name and Steam id (and an achievement's name) leave this PC. Off keeps local \
                     runs fully offline.",
                )
                .changed();
            if changed {
                app.settings.local_offline = !web;
                agent::web::set_enabled(web);
                settings::save(&app.settings);
            }
        }
        if ui
            .add_enabled(!running, egui::Button::new("Look for AI tools again"))
            .on_hover_text("Check again which AI tools are installed, for example after starting Ollama")
            .clicked()
        {
            app.detect_backends();
        }
        if ui.add_enabled(!running, egui::Button::new("Run setup again")).clicked() {
            app.show_setup = true;
        }
        if ui.button("Preview achievement pop-up").clicked() {
            if let Some(sample) = super::unlock::Unlock::sample(app) {
                sample.play(app);
            }
        }
    });
}

fn monitoring(app: &mut App, ui: &mut Ui) {
    theme::card(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 12.0;
        caption(ui, "MONITORING");
        let mut auto = !app.settings.manual_analysis;
        theme::toggle(ui, &mut auto, "Analyze each session with AI").on_hover_text(
            "After a recorded session of a minute or more, the AI reads it and proposes fixes. \
             Recording is switched on per game, on its Optimize page.",
        );
        app.settings.manual_analysis = !auto;
    });
}

/// Where pinned achievements show over a running game.
fn pinned(app: &mut App, ui: &mut Ui) {
    use settings::Place;
    theme::card(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 12.0;
        caption(ui, "PINNED ACHIEVEMENTS ON SCREEN");
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 20.0;
            // A small picture of the screen: click a spot to put them there.
            let (cell, gap) = (egui::vec2(46.0, 28.0), 5.0);
            let size = egui::vec2(cell.x * 3.0 + gap * 4.0, cell.y * 3.0 + gap * 4.0);
            let (screen, _) = ui.allocate_exact_size(size, egui::Sense::hover());
            ui.painter().rect_filled(screen, egui::CornerRadius::same(8), theme::BACKGROUND);
            ui.painter().rect_stroke(screen, egui::CornerRadius::same(8), egui::Stroke::new(1.0, theme::LINE_STRONG), egui::StrokeKind::Inside);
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
                    ui.painter().rect_filled(rect, egui::CornerRadius::same(5), fill);
                    if response.clicked() {
                        // A second click on the chosen spot switches it off.
                        app.settings.pin_place = if selected { Place::Off } else { place };
                    }
                }
            }
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 10.0;
                let place = app.settings.pin_place;
                let (text, color) = if place == Place::Off { ("Off", theme::MUTED) } else { (place.label(), theme::TEXT) };
                ui.label(RichText::new(text).font(theme::semibold(17.0)).color(color));
                ui.label(RichText::new("Up to 3, while the game runs. Use Pin on a game's achievement list.").color(theme::MUTED));
                let with_pins = app.settings.pins.keys().next().copied();
                let preview = ui
                    .add_enabled(with_pins.is_some(), egui::Button::new("Preview for 10 s"))
                    .on_disabled_hover_text("Pin an achievement first");
                if let (true, Some(appid)) = (preview.clicked(), with_pins) {
                    // Saved first: the preview reads the place from the file.
                    settings::save(&app.settings);
                    super::spawn_pin_overlay(&["preview", &appid.to_string()]);
                }
            });
        });
    });
}

fn data(ui: &mut Ui) {
    let Some(dir) = paths::data_dir() else { return };
    theme::card(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 12.0;
        caption(ui, "DATA");
        ui.label(RichText::new(dir.display().to_string()).font(theme::mono(13.0)).color(theme::TEXT));
        if ui.button("Open folder").clicked() {
            open_folder(&dir);
        }
    });
}

/// The running version, and updating to a newer one from GitHub.
fn version(app: &mut App, ui: &mut Ui) {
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
    theme::card(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 12.0;
        caption(ui, "VERSION");
        ui.label(RichText::new(update::current()).font(theme::mono(13.0)).color(theme::TEXT));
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
        match &app.update {
            Update::Idle | Update::Failed(_) if update::replaced() => {
                ui.horizontal(|ui| {
                    theme::badge(ui, "Restart needed", theme::AMBER);
                    let clicked = ui
                        .add(theme::primary("Restart"))
                        .on_hover_text(
                            "The program's file changed while the app was open. \
                             Restarting starts the one that is there now.",
                        )
                        .clicked();
                    if clicked {
                        match update::restart() {
                            Ok(()) => ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close),
                            Err(e) => next = Some(Update::Failed(e)),
                        }
                    }
                });
            }
            Update::Idle => {
                if check(ui, "Check for updates") {
                    next = Some(start_check(ui));
                }
            }
            Update::Checking(_) => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(RichText::new("Checking…").color(theme::MUTED));
                });
            }
            Update::UpToDate => {
                ui.horizontal(|ui| {
                    theme::badge(ui, "Up to date", theme::GREEN);
                    if check(ui, "Check again") {
                        next = Some(start_check(ui));
                    }
                });
            }
            Update::Available(release) => {
                let label = format!("Update to {}", release.version);
                let clicked = ui
                    .add(theme::primary(label))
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
            Update::Installing(version, _) => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(RichText::new(format!("Installing {version}…")).color(theme::MUTED));
                });
            }
            Update::Installed(version) => {
                ui.horizontal(|ui| {
                    theme::badge(ui, &format!("{version} installed"), theme::GREEN);
                    if ui.add(theme::primary("Restart")).clicked() {
                        match update::restart() {
                            Ok(()) => ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close),
                            Err(e) => next = Some(Update::Failed(e)),
                        }
                    }
                });
            }
            Update::Failed(error) => {
                ui.colored_label(theme::RED, error);
                if check(ui, "Try again") {
                    next = Some(start_check(ui));
                }
            }
        }
    });
    if let Some(next) = next {
        app.update = next;
    }
}

/// Put the app in the desktop's app menu, or take it out again.
fn app_menu(app: &mut App, ui: &mut Ui) {
    let installed = *app.shortcut.get_or_insert_with(shortcut::is_installed);
    theme::card(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 12.0;
        caption(ui, "APP MENU");
        let result = ui
            .horizontal(|ui| {
                if installed {
                    theme::badge(ui, "In the app menu", theme::GREEN);
                    ui.button("Remove")
                        .on_hover_text("Deletes the menu entry and its icon. The app itself stays.")
                        .clicked()
                        .then(shortcut::remove)
                } else {
                    ui.add(theme::primary("Add to app menu"))
                        .on_hover_text(
                            "Adds Steam Optimizer to your desktop's app menu, starting it from where \
                             it is now. If you move the program, add it again.",
                        )
                        .clicked()
                        .then(shortcut::install)
                }
            })
            .inner;
        if let Some(result) = result {
            app.shortcut_error = result.err();
            // Read the state back from disk.
            app.shortcut = None;
        }
        if let Some(error) = &app.shortcut_error {
            ui.colored_label(theme::RED, error);
        }
    });
}

/// Saving launch options and the Proton build without closing Steam.
fn steam(app: &mut App, ui: &mut Ui) {
    use crate::steam::{config, remote};
    if app.library.roots.is_empty() {
        return;
    }
    theme::card(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 12.0;
        caption(ui, "STEAM");
        let mut on = app.settings.live_steam;
        let changed = theme::toggle(ui, &mut on, "Save settings while Steam runs")
            .on_hover_text(
                "Launch options and the Proton build are saved through Steam itself, so it does \
                 not have to be closed. This opens Steam's remote control on a local port: while \
                 it is on, any program on this PC can control Steam's interface through it. It is \
                 not reachable from the internet. Unofficial; a Steam update can break it, and the \
                 app then asks to close Steam as before.",
            )
            .changed();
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
        } else if app.settings.live_steam {
            if remote::ready() {
                theme::badge(ui, "Connected", theme::GREEN);
            } else if config::is_running() {
                ui.label(RichText::new("Restart Steam once to switch it on").color(theme::AMBER));
            } else {
                ui.weak("Switches on when Steam starts");
            }
        }
    });
}
