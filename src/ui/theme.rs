//! The app's look: one dark palette, and the few shared building blocks
//! (cards, primary buttons, badges, step headers) the pages are made of.

use std::sync::Arc;

use eframe::egui::{
    self, Button, Color32, CornerRadius, FontFamily, FontFamily::Proportional, FontId, Frame,
    Margin, RichText, Stroke, TextStyle, Ui,
};

// The palette of the design files.
pub const BACKGROUND: Color32 = Color32::from_rgb(0x08, 0x08, 0x0B);
pub const PANEL: Color32 = Color32::from_rgb(0x11, 0x11, 0x16);
pub const ROW_HOVER: Color32 = Color32::from_rgb(0x1A, 0x1A, 0x22);
pub const RAISED: Color32 = Color32::from_rgb(0x22, 0x22, 0x2B);
pub const LINE: Color32 = Color32::from_rgb(0x26, 0x26, 0x2E);
pub const LINE_STRONG: Color32 = Color32::from_rgb(0x33, 0x33, 0x3D);
pub const TEXT: Color32 = Color32::from_rgb(0xF4, 0xF4, 0xF7);
pub const MUTED: Color32 = Color32::from_rgb(0xA6, 0xA6, 0xB5);
pub const ACCENT: Color32 = Color32::from_rgb(0xA7, 0x8B, 0xFA);
/// Text on an accent-coloured control.
pub const ON_ACCENT: Color32 = Color32::from_rgb(0x15, 0x0B, 0x33);
/// Highlighted values.
pub const ACCENT_LIGHT: Color32 = Color32::from_rgb(0xC4, 0xB5, 0xFD);
/// Text on a near-white control such as Play.
pub const ON_LIGHT: Color32 = Color32::from_rgb(0x14, 0x10, 0x2E);
pub const GREEN: Color32 = Color32::from_rgb(0xB9, 0xF2, 0x7C);
pub const RED: Color32 = Color32::from_rgb(0xFF, 0x7A, 0x7A);
pub const AMBER: Color32 = Color32::from_rgb(0xFF, 0xC9, 0x8A);

const CARD: Color32 = PANEL;
const CARD_EDGE: Color32 = LINE;
const CONTROL: Color32 = RAISED;
const CONTROL_HOVER: Color32 = Color32::from_rgb(0x2D, 0x2D, 0x38);

const TITLE_FAMILY: &str = "title";
const SEMIBOLD_FAMILY: &str = "semibold";

/// Titles (the design's Space Grotesk).
pub fn title_font(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(TITLE_FAMILY.into()))
}

/// Emphasised text (Inter SemiBold).
pub fn semibold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(SEMIBOLD_FAMILY.into()))
}

/// Body text (Inter).
pub fn body(size: f32) -> FontId {
    FontId::new(size, Proportional)
}

/// Numbers and small labels (JetBrains Mono).
pub fn mono(size: f32) -> FontId {
    FontId::new(size, FontFamily::Monospace)
}

fn install_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    let bundled: [(&str, &'static [u8]); 4] = [
        ("inter", include_bytes!("../../assets/fonts/Inter-Regular.otf")),
        ("inter-semibold", include_bytes!("../../assets/fonts/Inter-SemiBold.otf")),
        ("display-bold", include_bytes!("../../assets/fonts/InterDisplay-Bold.otf")),
        ("jetbrains-mono", include_bytes!("../../assets/fonts/JetBrainsMono-Medium.ttf")),
    ];
    for (name, bytes) in bundled {
        fonts
            .font_data
            .insert(name.to_owned(), Arc::new(egui::FontData::from_static(bytes)));
    }
    // egui's own fonts stay as fallbacks: they carry the symbols and emoji.
    let fallback = fonts.families.get(&Proportional).cloned().unwrap_or_default();
    let with = |first: &str| -> Vec<String> {
        std::iter::once(first.to_owned()).chain(fallback.iter().cloned()).collect()
    };
    fonts.families.insert(Proportional, with("inter"));
    fonts.families.insert(FontFamily::Name(SEMIBOLD_FAMILY.into()), with("inter-semibold"));
    fonts.families.insert(FontFamily::Name(TITLE_FAMILY.into()), with("display-bold"));
    fonts.families.insert(FontFamily::Monospace, with("jetbrains-mono"));
    ctx.set_fonts(fonts);
}

pub fn apply(ctx: &egui::Context) {
    install_fonts(ctx);
    // One look regardless of the desktop's light/dark setting.
    ctx.set_theme(egui::Theme::Dark);
    ctx.all_styles_mut(|style| {
        style.text_styles.extend([
            (TextStyle::Heading, title_font(26.0)),
            (TextStyle::Body, FontId::new(14.5, Proportional)),
            (TextStyle::Button, FontId::new(14.5, Proportional)),
            (TextStyle::Small, FontId::new(12.5, Proportional)),
            (TextStyle::Monospace, mono(13.0)),
        ]);
        style.spacing.item_spacing = egui::vec2(10.0, 8.0);
        style.spacing.button_padding = egui::vec2(14.0, 7.0);
        style.spacing.interact_size.y = 32.0;

        let visuals = &mut style.visuals;
        *visuals = egui::Visuals::dark();
        visuals.panel_fill = BACKGROUND;
        visuals.window_fill = PANEL;
        visuals.window_stroke = Stroke::new(1.0, LINE_STRONG);
        visuals.extreme_bg_color = ROW_HOVER;
        visuals.faint_bg_color = PANEL;
        visuals.weak_text_color = Some(MUTED);
        visuals.hyperlink_color = ACCENT_LIGHT;
        visuals.warn_fg_color = AMBER;
        visuals.error_fg_color = RED;
        visuals.selection.bg_fill = Color32::from_rgb(0x4A, 0x3B, 0x8F);
        visuals.selection.stroke = Stroke::new(1.0, TEXT);

        let radius = CornerRadius::same(8);
        let widgets = &mut visuals.widgets;
        widgets.noninteractive.fg_stroke.color = TEXT;
        widgets.noninteractive.bg_stroke = Stroke::new(1.0, LINE);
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

/// `color` as an egui colour.
pub fn rgb(color: [u8; 3]) -> Color32 {
    Color32::from_rgb(color[0], color[1], color[2])
}

/// Blend `a` towards `b`; `t` is 0..=1.
pub fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let lerp = |x: u8, y: u8| (f32::from(x) + (f32::from(y) - f32::from(x)) * t).round() as u8;
    Color32::from_rgb(lerp(a.r(), b.r()), lerp(a.g(), b.g()), lerp(a.b(), b.b()))
}

fn frame(fill: Color32, edge: Color32) -> Frame {
    Frame::new()
        .fill(fill)
        .stroke(Stroke::new(1.0, edge))
        .corner_radius(CornerRadius::same(14))
        .inner_margin(Margin::same(20))
}

/// What lifts a panel off the page: a soft shadow under it.
fn lift() -> egui::Shadow {
    egui::Shadow { offset: [0, 8], blur: 24, spread: 0, color: Color32::from_black_alpha(110) }
}

/// A faint light along a panel's top edge, as if lit from above.
fn top_light(ui: &Ui, rect: egui::Rect) {
    let y = rect.top() + 1.0;
    ui.painter().hline((rect.left() + 14.0)..=(rect.right() - 14.0), y, Stroke::new(1.0, LINE_STRONG));
}

/// A panel that groups one topic. Takes the full width on offer.
pub fn card<R>(ui: &mut Ui, add_contents: impl FnOnce(&mut Ui) -> R) -> R {
    let shown = frame(CARD, CARD_EDGE).shadow(lift()).show(ui, |ui| {
        ui.set_width(ui.available_width());
        add_contents(ui)
    });
    top_light(ui, shown.response.rect);
    shown.inner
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
    ui.label(RichText::new(text).font(semibold(17.0)).color(TEXT));
}

/// The one button on a screen that moves things forward.
pub fn primary(text: impl Into<String>) -> Button<'static> {
    Button::new(RichText::new(text).font(semibold(14.5)).color(ON_ACCENT)).fill(ACCENT)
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
        ui.label(RichText::new(new).monospace().color(ACCENT_LIGHT));
    });
}

/// An on/off switch with its label. Space or Enter flips it when focused.
fn enter_id() -> egui::Id {
    egui::Id::unique("page-enter")
}

/// A new page or step is showing: what is on it comes in again.
pub fn restart_enter(ctx: &egui::Context) {
    let now = ctx.input(|i| i.time);
    ctx.data_mut(|data| data.insert_temp(enter_id(), now));
}

/// Ease out: fast, then settling.
pub fn ease(t: f32) -> f32 {
    1.0 - (1.0 - t.clamp(0.0, 1.0)).powi(3)
}

/// 0 to 1 over `duration` seconds, starting `delay` seconds after the
/// page came up. Keeps the window repainting until it is done.
fn since_enter(ui: &Ui, delay: f64, duration: f64) -> f32 {
    let start = ui.ctx().data(|data| data.get_temp::<f64>(enter_id())).unwrap_or(f64::NEG_INFINITY);
    let t = ((ui.ctx().input(|i| i.time) - start - delay) / duration).clamp(0.0, 1.0);
    if t < 1.0 {
        ui.ctx().request_repaint();
    }
    ease(t as f32)
}

/// How far the `index`th thing on a page has come in: each one starts a
/// moment after the one before. Use it as opacity.
pub fn enter(ui: &Ui, index: usize) -> f32 {
    since_enter(ui, index.min(20) as f64 * 0.028, 0.30)
}

/// How far a bar or ring has filled since the page came up; multiply
/// its value by this.
pub fn fill_in(ui: &Ui) -> f32 {
    since_enter(ui, 0.12, 0.75)
}

/// Run `add` faded in as the `index`th thing on the page.
pub fn entering<R>(ui: &mut Ui, index: usize, add: impl FnOnce(&mut Ui) -> R) -> R {
    let t = enter(ui, index);
    if t >= 1.0 {
        return add(ui);
    }
    ui.scope(|ui| {
        ui.multiply_opacity(t);
        add(ui)
    })
    .inner
}

pub fn toggle(ui: &mut Ui, on: &mut bool, label: &str) -> egui::Response {
    let color = if ui.is_enabled() { TEXT } else { MUTED };
    let galley = ui.painter().layout_no_wrap(label.to_owned(), body(14.5), color);
    let size = egui::vec2(40.0 + 12.0 + galley.size().x, 30.0);
    let (rect, mut response) = ui.allocate_exact_size(size, egui::Sense::click());
    if response.clicked() {
        *on = !*on;
        response.mark_changed();
    }
    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, true, *on, label));
    let t = ui.ctx().animate_bool(response.id, *on);
    let track = egui::Rect::from_min_size(
        egui::pos2(rect.left(), rect.center().y - 11.0),
        egui::vec2(40.0, 22.0),
    );
    let painter = ui.painter();
    painter.rect_filled(track, CornerRadius::same(11), mix(LINE_STRONG, ACCENT, t));
    if response.has_focus() || response.hovered() {
        painter.rect_stroke(track, CornerRadius::same(11), Stroke::new(1.0, ACCENT_LIGHT), egui::StrokeKind::Outside);
    }
    let knob = egui::pos2(track.left() + 11.0 + 18.0 * t, track.center().y);
    painter.circle_filled(knob, 8.0, mix(MUTED, ON_ACCENT, t));
    painter.galley(egui::pos2(track.right() + 12.0, rect.center().y - galley.size().y / 2.0), galley, color);
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// A small rounded choice in a row of them: filled when it is the one picked.
pub fn chip(ui: &mut Ui, text: &str, selected: bool) -> egui::Response {
    let color = if selected { ON_LIGHT } else { MUTED };
    let font = if selected { semibold(13.5) } else { body(13.5) };
    let galley = ui.painter().layout_no_wrap(text.to_owned(), font, color);
    let size = egui::vec2(galley.size().x + 28.0, 34.0);
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click());
    let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::RadioButton, true, selected, text));
    let radius = egui::CornerRadius::same(17);
    let fill = if selected {
        TEXT
    } else if response.hovered() || response.has_focus() {
        RAISED
    } else {
        PANEL
    };
    ui.painter().rect_filled(rect, radius, fill);
    if response.has_focus() {
        ui.painter().rect_stroke(rect, radius, egui::Stroke::new(2.0, ACCENT), egui::StrokeKind::Outside);
    }
    ui.painter().galley(rect.center() - galley.size() / 2.0, galley, color);
    response
}

/// The heading over a group of settings or facts.
pub fn heading(ui: &mut Ui, text: &str) {
    ui.add_space(24.0);
    ui.label(RichText::new(text.to_uppercase()).font(mono(12.0)).color(MUTED));
    ui.add_space(8.0);
}

/// A thin line across the space on offer.
pub fn hairline(ui: &mut Ui) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 1.0), egui::Sense::hover());
    ui.painter().hline(rect.x_range(), rect.center().y, Stroke::new(1.0, LINE));
}

/// A card holding a list of rows, one thing per row.
pub fn list<R>(ui: &mut Ui, add_contents: impl FnOnce(&mut Ui, &mut Rows) -> R) -> R {
    let shown = Frame::new()
        .fill(CARD)
        .stroke(Stroke::new(1.0, CARD_EDGE))
        .corner_radius(CornerRadius::same(14))
        .inner_margin(Margin::symmetric(20, 4))
        .shadow(lift())
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 0.0;
            add_contents(ui, &mut Rows(0))
        });
    top_light(ui, shown.response.rect);
    shown.inner
}

/// The rows of a `list`: a name and a short note on the left, the control
/// on the right, a thin line between one row and the next.
pub struct Rows(usize);

impl Rows {
    /// Start the next row: the line above it and its top padding.
    pub fn begin(&mut self, ui: &mut Ui) {
        if self.0 > 0 {
            hairline(ui);
        }
        self.0 += 1;
        ui.add_space(13.0);
    }

    pub fn end(&mut self, ui: &mut Ui) {
        ui.add_space(13.0);
    }

    pub fn add<R>(&mut self, ui: &mut Ui, name: &str, note: &str, control: impl FnOnce(&mut Ui) -> R) -> R {
        self.begin(ui);
        let inner = ui
            .horizontal(|ui| {
                ui.set_min_height(36.0);
                row_text(ui, name, note, TEXT);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), control).inner
            })
            .inner;
        self.end(ui);
        inner
    }
}

/// The left side of a row: its name, and a short muted note under it.
pub fn row_text(ui: &mut Ui, name: &str, note: &str, color: Color32) {
    if note.is_empty() {
        // Alone, the name sits in the middle of the row.
        ui.label(RichText::new(name).font(semibold(15.0)).color(color));
        return;
    }
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 3.0;
        ui.label(RichText::new(name).font(semibold(15.0)).color(color));
        if !note.is_empty() {
            ui.label(RichText::new(note).font(body(13.0)).color(MUTED));
        }
    });
}

/// An on/off switch on its own; `name` is what a screen reader calls it.
pub fn switch(ui: &mut Ui, on: &mut bool, name: &str) -> egui::Response {
    let (rect, mut response) = ui.allocate_exact_size(egui::vec2(40.0, 30.0), egui::Sense::click());
    if response.clicked() {
        *on = !*on;
        response.mark_changed();
    }
    let enabled = ui.is_enabled();
    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, enabled, *on, name));
    let t = ui.ctx().animate_bool(response.id, *on);
    let track = egui::Rect::from_center_size(rect.center(), egui::vec2(40.0, 22.0));
    let painter = ui.painter();
    painter.rect_filled(track, CornerRadius::same(11), mix(LINE_STRONG, ACCENT, t));
    if response.has_focus() || response.hovered() {
        painter.rect_stroke(track, CornerRadius::same(11), Stroke::new(1.0, ACCENT_LIGHT), egui::StrokeKind::Outside);
    }
    let knob = egui::pos2(track.left() + 11.0 + 18.0 * t, track.center().y);
    painter.circle_filled(knob, 8.0, mix(MUTED, ON_ACCENT, t));
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// A small dot and a word: a quiet status, such as "Connected".
pub fn status(ui: &mut Ui, text: &str, color: Color32) {
    // One piece, so it reads the same in a right-aligned row.
    let galley = ui.painter().layout_no_wrap(text.to_owned(), body(13.5), color);
    let size = egui::vec2(15.0 + galley.size().x, galley.size().y.max(16.0));
    let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
    ui.painter().circle_filled(egui::pos2(rect.left() + 4.0, rect.center().y), 3.5, color);
    ui.painter().galley(egui::pos2(rect.left() + 15.0, rect.center().y - galley.size().y / 2.0), galley, color);
}

/// A rounded on/off choice for a row of them: tinted when it is on.
pub fn toggle_chip(ui: &mut Ui, on: &mut bool, text: &str) -> egui::Response {
    let enabled = ui.is_enabled();
    let color = if *on { ACCENT_LIGHT } else { MUTED };
    let galley = ui.painter().layout_no_wrap(text.to_owned(), body(13.5), color);
    let size = egui::vec2(galley.size().x + 26.0 + if *on { 14.0 } else { 0.0 }, 32.0);
    let (rect, mut response) = ui.allocate_exact_size(size, egui::Sense::click());
    if response.clicked() {
        *on = !*on;
        response.mark_changed();
    }
    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, enabled, *on, text));
    let radius = CornerRadius::same(16);
    let hot = response.hovered() || response.has_focus();
    let fill = if *on { mix(PANEL, ACCENT, 0.18) } else if hot { RAISED } else { BACKGROUND };
    let edge = if *on { mix(PANEL, ACCENT, 0.55) } else if hot { LINE_STRONG } else { LINE };
    let painter = ui.painter();
    painter.rect_filled(rect, radius, fill);
    painter.rect_stroke(rect, radius, Stroke::new(if response.has_focus() { 2.0 } else { 1.0 }, edge), egui::StrokeKind::Inside);
    let mut left = rect.left() + 13.0;
    if *on {
        painter.circle_filled(egui::pos2(left + 3.0, rect.center().y), 3.0, ACCENT);
        left += 14.0;
    }
    painter.galley(egui::pos2(left, rect.center().y - galley.size().y / 2.0), galley, color);
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// One slim line that stands out: a warning that needs no answer. The
/// details go in `hint`, shown when the pointer rests on it.
pub fn banner(ui: &mut Ui, color: Color32, strong: &str, rest: &str, hint: &str) {
    let response = Frame::new()
        .fill(color.gamma_multiply(0.08))
        .stroke(Stroke::new(1.0, color.gamma_multiply(0.35)))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::symmetric(14, 9))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                let (dot, _) = ui.allocate_exact_size(egui::vec2(8.0, 8.0), egui::Sense::hover());
                ui.painter().circle_filled(dot.center(), 4.0, color);
                ui.label(RichText::new(strong).font(semibold(14.0)).color(color));
                ui.add(egui::Label::new(RichText::new(rest).font(body(14.0)).color(MUTED)).truncate());
            });
        })
        .response;
    if !hint.is_empty() {
        response.on_hover_text(hint);
    }
}
