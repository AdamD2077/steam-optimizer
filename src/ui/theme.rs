//! The app's look: one dark palette, and the few shared building blocks
//! (cards, primary buttons, badges, step headers) the pages are made of.

use eframe::egui::{
    self, Button, Color32, CornerRadius, FontFamily::Proportional, FontId, Frame, Margin,
    RichText, Stroke, TextStyle, Ui,
};

pub const ACCENT: Color32 = Color32::from_rgb(84, 144, 255);
pub const GREEN: Color32 = Color32::from_rgb(96, 190, 120);
pub const RED: Color32 = Color32::from_rgb(232, 110, 110);
pub const AMBER: Color32 = Color32::from_rgb(232, 176, 84);

const BACKGROUND: Color32 = Color32::from_rgb(17, 19, 23);
const CARD: Color32 = Color32::from_rgb(26, 29, 36);
const CARD_EDGE: Color32 = Color32::from_rgb(43, 48, 59);
const CONTROL: Color32 = Color32::from_rgb(44, 49, 61);
const CONTROL_HOVER: Color32 = Color32::from_rgb(56, 63, 78);
const TEXT: Color32 = Color32::from_rgb(228, 231, 236);
const MUTED: Color32 = Color32::from_rgb(150, 159, 174);

/// Page content does not stretch wider than this on a large window.
pub const CONTENT_WIDTH: f32 = 940.0;

pub fn apply(ctx: &egui::Context) {
    // One look regardless of the desktop's light/dark setting.
    ctx.set_theme(egui::Theme::Dark);
    ctx.all_styles_mut(|style| {
        style.text_styles.extend([
            (TextStyle::Heading, FontId::new(24.0, Proportional)),
            (TextStyle::Body, FontId::new(15.0, Proportional)),
            (TextStyle::Button, FontId::new(15.0, Proportional)),
            (TextStyle::Small, FontId::new(12.5, Proportional)),
        ]);
        style.spacing.item_spacing = egui::vec2(10.0, 8.0);
        style.spacing.button_padding = egui::vec2(12.0, 6.0);

        let visuals = &mut style.visuals;
        *visuals = egui::Visuals::dark();
        visuals.panel_fill = BACKGROUND;
        visuals.window_fill = CARD;
        visuals.window_stroke = Stroke::new(1.0, CARD_EDGE);
        visuals.extreme_bg_color = Color32::from_rgb(11, 12, 15);
        visuals.faint_bg_color = Color32::from_rgb(31, 35, 43);
        visuals.weak_text_color = Some(MUTED);
        visuals.hyperlink_color = ACCENT;
        visuals.warn_fg_color = AMBER;
        visuals.error_fg_color = RED;
        visuals.selection.bg_fill = Color32::from_rgb(45, 88, 176);
        visuals.selection.stroke = Stroke::new(1.0, Color32::WHITE);

        let radius = CornerRadius::same(6);
        let widgets = &mut visuals.widgets;
        widgets.noninteractive.fg_stroke.color = TEXT;
        widgets.noninteractive.bg_stroke = Stroke::new(1.0, CARD_EDGE);
        widgets.inactive.fg_stroke.color = TEXT;
        widgets.inactive.weak_bg_fill = CONTROL;
        widgets.inactive.bg_fill = CONTROL;
        widgets.hovered.weak_bg_fill = CONTROL_HOVER;
        widgets.hovered.bg_fill = CONTROL_HOVER;
        widgets.hovered.bg_stroke = Stroke::new(1.0, ACCENT);
        widgets.active.weak_bg_fill = CONTROL_HOVER;
        widgets.active.bg_stroke = Stroke::new(1.0, ACCENT);
        for state in [
            &mut widgets.noninteractive,
            &mut widgets.inactive,
            &mut widgets.hovered,
            &mut widgets.active,
            &mut widgets.open,
        ] {
            state.corner_radius = radius;
        }
    });
}

fn frame(fill: Color32, edge: Color32) -> Frame {
    Frame::new()
        .fill(fill)
        .stroke(Stroke::new(1.0, edge))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::same(16))
}

/// A panel that groups one topic. Takes the full width on offer.
pub fn card<R>(ui: &mut Ui, add_contents: impl FnOnce(&mut Ui) -> R) -> R {
    frame(CARD, CARD_EDGE)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add_contents(ui)
        })
        .inner
}

/// A card that stands out: a warning, an error, or a question.
pub fn notice<R>(ui: &mut Ui, color: Color32, add_contents: impl FnOnce(&mut Ui) -> R) -> R {
    frame(color.gamma_multiply(0.10), color.gamma_multiply(0.7))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add_contents(ui)
        })
        .inner
}

/// The title of a card.
pub fn title(ui: &mut Ui, text: &str) {
    ui.label(RichText::new(text).size(17.0).strong());
}

/// The one button on a screen that moves things forward.
pub fn primary(text: impl Into<String>) -> Button<'static> {
    Button::new(RichText::new(text).color(Color32::WHITE).strong()).fill(ACCENT.gamma_multiply(0.85))
}

/// A small coloured label, such as "applied".
pub fn badge(ui: &mut Ui, text: &str, color: Color32) {
    Frame::new()
        .fill(color.gamma_multiply(0.14))
        .corner_radius(CornerRadius::same(9))
        .inner_margin(Margin::symmetric(8, 2))
        .show(ui, |ui| {
            ui.label(RichText::new(text).small().color(color));
        });
}

/// "1  Turn on recording": a numbered step, ticked when it is done.
pub fn step(ui: &mut Ui, number: usize, done: bool, text: &str) {
    ui.horizontal(|ui| {
        let (mark, color) = if done {
            ("✔".to_owned(), GREEN)
        } else {
            (number.to_string(), ACCENT)
        };
        Frame::new()
            .fill(color.gamma_multiply(0.18))
            .corner_radius(CornerRadius::same(12))
            .inner_margin(Margin::symmetric(9, 2))
            .show(ui, |ui| {
                ui.label(RichText::new(mark).strong().color(color));
            });
        title(ui, text);
    });
}

/// "old ➡ new" for a setting, the new value highlighted.
pub fn old_new(ui: &mut Ui, old: &str, new: &str) {
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        ui.label(RichText::new(old).monospace().color(MUTED));
        ui.label(RichText::new("➡").color(MUTED));
        ui.label(RichText::new(new).monospace().strong().color(GREEN));
    });
}
