//! The filled button the pages built from widgets share.

use eframe::egui::{
    self, Color32, CornerRadius, CursorIcon, Sense, Stroke, StrokeKind, Ui,
};

use super::theme;


/// A large rounded button, painted by hand to match the design.
pub fn big_button(
    ui: &mut Ui,
    text: &str,
    fill: Color32,
    text_color: Color32,
    height: f32,
    pad: f32,
    font_size: f32,
) -> egui::Response {
    // Two sizes only, so buttons line up from screen to screen.
    let height = if height >= 44.0 { 44.0 } else { 36.0 };
    let font_size = font_size.min(15.0);
    let pad = pad.min(28.0);
    let galley = ui.painter().layout_no_wrap(text.to_owned(), theme::semibold(font_size), text_color);
    let size = egui::vec2(galley.size().x + pad * 2.0, height);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    let response = response.on_hover_cursor(CursorIcon::PointingHand);
    // Hover brightens and press sinks in, both eased.
    let ctx = ui.ctx();
    let hover = ctx.animate_bool_with_time(response.id.with("hover"), response.hovered() || response.has_focus(), 0.12);
    let press = ctx.animate_bool_with_time(response.id.with("press"), response.is_pointer_button_down_on(), 0.08);
    let fill = theme::mix(theme::mix(fill, Color32::WHITE, 0.10 * hover), Color32::BLACK, 0.14 * press);
    let rect = rect.shrink2(rect.size() * 0.02 * press);
    let radius = CornerRadius::ZERO;
    ui.painter().rect_filled(rect, radius, fill);
    if response.has_focus() {
        ui.painter().rect_stroke(rect, radius, Stroke::new(2.0, theme::TEXT), StrokeKind::Outside);
    }
    ui.painter().galley(rect.center() - galley.size() / 2.0, galley, text_color);
    response
}
