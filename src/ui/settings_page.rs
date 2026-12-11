//! The Settings screen: which AI the app uses, its model, and how
//! monitoring behaves.

use eframe::egui::{self, RichText, Ui};

use super::{open_folder, optimize, theme, App};
use crate::{agent, paths, settings};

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
                data(ui);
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
