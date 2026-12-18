//! A test look for Home: nothing but the games, as a grid of square
//! tiles on a navy page, with a gear for Settings in the corner. Switched
//! on in Settings; the other screens stay as they are.

use eframe::egui::{self, Color32, CornerRadius, CursorIcon, Key, Pos2, Rect, Sense, Stroke, StrokeKind, Ui};

use super::home::crop;
use super::{theme, App, Page};

/// The page, the tiles, and the tiles' edges.
pub const PAGE: Color32 = Color32::from_rgb(0x12, 0x18, 0x27);
const TILE_FILL: Color32 = Color32::from_rgb(0x1E, 0x25, 0x36);
const TILE_EDGE: Color32 = Color32::from_rgb(0x33, 0x3D, 0x52);
const GEAR: Color32 = Color32::from_rgb(0x4B, 0x57, 0x6E);

const TILE: f32 = 96.0;
/// Room between a tile's edge and its picture.
const INSET: f32 = 10.0;
const GAP: f32 = 20.0;
const MAX_COLUMNS: usize = 8;
const TOP: f32 = 56.0;

fn selected_id() -> egui::Id {
    egui::Id::unique("grid-selected")
}

pub fn show(app: &mut App, ui: &mut Ui) {
    let full = ui.max_rect();
    // The gear: the one control on the page that is not a game.
    let gear = Rect::from_min_size(full.min + egui::vec2(14.0, 10.0), egui::vec2(36.0, 36.0));
    let response = ui
        .interact(gear, ui.scope_id().with("gear"), Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand)
        .on_hover_text("Settings (Ctrl+4)");
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Settings"));
    let hot = response.hovered() || response.has_focus();
    ui.painter().text(
        gear.center(),
        egui::Align2::CENTER_CENTER,
        "⚙",
        egui::FontId::proportional(30.0),
        if hot { theme::TEXT } else { GEAR },
    );
    if response.clicked() {
        app.page = Page::Settings;
        return;
    }

    let count = app.library.games.len();
    if count == 0 {
        ui.vertical_centered(|ui| {
            ui.add_space(ui.available_height() * 0.3);
            ui.heading("No installed games found");
            ui.weak("Install a game in Steam or Heroic, then press F5.");
        });
        return;
    }

    let room = full.width() - 2.0 * GAP;
    let columns = (((room + GAP) / (TILE + GAP)).floor() as usize).clamp(1, MAX_COLUMNS);
    let width = columns as f32 * TILE + (columns - 1) as f32 * GAP;
    let side = ((full.width() - width) / 2.0).max(0.0);

    // Arrow keys move, Enter opens: the same hands as everywhere else.
    let mut selected = ui.ctx().data(|data| data.get_temp::<usize>(selected_id())).unwrap_or(0).min(count - 1);
    let before = selected;
    let (dx, dy, enter) = ui.input_mut(|i| {
        let mut pressed = |key| i32::from(i.consume_key(egui::Modifiers::NONE, key));
        (
            pressed(Key::ArrowRight) - pressed(Key::ArrowLeft),
            pressed(Key::ArrowDown) - pressed(Key::ArrowUp),
            pressed(Key::Enter) == 1,
        )
    });
    let moved = selected as i64 + i64::from(dx) + i64::from(dy) * columns as i64;
    if (0..count as i64).contains(&moved) {
        selected = moved as usize;
    }
    let mut open = enter.then_some(selected);

    ui.add_space(TOP);
    egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
        ui.spacing_mut().item_spacing = egui::vec2(GAP, GAP);
        let rows = count.div_ceil(columns);
        for row in 0..rows {
            ui.horizontal(|ui| {
                ui.add_space(side);
                for index in row * columns..((row + 1) * columns).min(count) {
                    let game = app.library.games[index].clone();
                    let (rect, response) = ui.allocate_exact_size(egui::vec2(TILE, TILE), Sense::click());
                    let response = response.on_hover_cursor(CursorIcon::PointingHand).on_hover_text(&game.name);
                    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &game.name));
                    if index == selected && selected != before {
                        response.scroll_to_me(None);
                    }
                    if response.clicked() {
                        selected = index;
                        open = Some(index);
                    }
                    if !ui.is_rect_visible(rect) {
                        continue;
                    }
                    let picked = index == selected;
                    let lift = ui.ctx().animate_bool_with_time(response.id.with("lift"), response.hovered() || picked, 0.12);
                    let radius = CornerRadius::same(8);
                    let painter = ui.painter();
                    painter.rect_filled(rect, radius, theme::mix(TILE_FILL, Color32::WHITE, 0.05 * lift));
                    let edge = if picked { Stroke::new(2.0, theme::ACCENT) } else { Stroke::new(1.0, TILE_EDGE) };
                    painter.rect_stroke(rect, radius, edge, StrokeKind::Inside);
                    // A square cut from the middle of the game's cover.
                    let picture = rect.shrink(INSET - 2.0 * lift);
                    picture_of(app, ui, &game, picture);
                }
            });
        }
        ui.add_space(GAP);
    });

    ui.ctx().data_mut(|data| data.insert_temp(selected_id(), selected));
    if let Some(index) = open {
        let appid = app.library.games[index].appid;
        app.open_game(appid);
    }
}

fn picture_of(app: &App, ui: &Ui, game: &crate::steam::Game, rect: Rect) {
    let radius = CornerRadius::same(4);
    ui.painter().rect_filled(rect, radius, app.tint(game.appid));
    match &game.cover {
        Some(cover) => {
            let aspect = if cover.portrait { 2.0 / 3.0 } else { 460.0 / 215.0 };
            egui::Image::from_uri(format!("file://{}", cover.path.display()))
                .uv(crop(aspect, 1.0))
                .corner_radius(radius)
                .show_loading_spinner(false)
                .paint_at(ui, rect);
        }
        None => {
            let letter: String = game.name.chars().find(|c| c.is_alphanumeric()).into_iter().collect();
            ui.painter().text(
                Pos2::new(rect.center().x, rect.center().y),
                egui::Align2::CENTER_CENTER,
                letter.to_uppercase(),
                theme::title_font(rect.width() * 0.45),
                theme::TEXT,
            );
        }
    }
}
