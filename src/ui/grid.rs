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

const NAME: Color32 = Color32::from_rgb(0xE6, 0xEA, 0xF2);
const QUIET: Color32 = Color32::from_rgb(0x8A, 0x94, 0xA8);

const TILE: f32 = 136.0;
/// Room between a tile's edge and its picture.
const INSET: f32 = 6.0;
const GAP: f32 = 26.0;
const MAX_COLUMNS: usize = 7;
const TOP: f32 = 64.0;
/// How much the tile under the pointer grows, and the selected one.
const POP: f32 = 0.14;
const SELECTED: f32 = 0.05;

fn selected_id() -> egui::Id {
    egui::Id::unique("grid-selected")
}

/// What the user asked of a game.
enum Ask {
    Play,
    Page,
    Optimize,
    Monitor,
}

pub fn show(app: &mut App, ui: &mut Ui) {
    let full = ui.max_rect();
    let count = app.library.games.len();
    let room = full.width() - 2.0 * GAP;
    let columns = (((room + GAP) / (TILE + GAP)).floor() as usize).clamp(1, MAX_COLUMNS);
    let width = columns as f32 * TILE + (columns - 1) as f32 * GAP;
    let side = ((full.width() - width) / 2.0).max(0.0);

    // The gear: the one control on the page that is not a game. It sits on
    // the grid's left edge.
    let gear = Rect::from_min_size(Pos2::new(full.left() + side - 6.0, full.top() + 16.0), egui::vec2(36.0, 36.0));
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
        if hot { NAME } else { QUIET },
    );
    if response.clicked() {
        app.page = Page::Settings;
        return;
    }

    if count == 0 {
        ui.vertical_centered(|ui| {
            ui.add_space(ui.available_height() * 0.3);
            ui.heading("No installed games found");
            ui.weak("Install a game in Steam or Heroic, then press F5.");
        });
        return;
    }

    // Arrow keys move, Enter plays: the same hands as everywhere else.
    let mut selected = ui.ctx().data(|data| data.get_temp::<usize>(selected_id())).unwrap_or(0).min(count - 1);
    let before = selected;
    let (dx, dy, enter, details) = ui.input_mut(|i| {
        let mut pressed = |key| i32::from(i.consume_key(egui::Modifiers::NONE, key));
        (
            pressed(Key::ArrowRight) - pressed(Key::ArrowLeft),
            pressed(Key::ArrowDown) - pressed(Key::ArrowUp),
            pressed(Key::Enter) == 1,
            pressed(Key::Space) == 1,
        )
    });
    let moved = selected as i64 + i64::from(dx) + i64::from(dy) * columns as i64;
    if (0..count as i64).contains(&moved) {
        selected = moved as usize;
    }
    let mut ask = match (enter, details) {
        (true, _) => Some((selected, Ask::Play)),
        (_, true) => Some((selected, Ask::Page)),
        _ => None,
    };

    // A library that fits sits in the middle of the window.
    let rows = count.div_ceil(columns);
    let height = rows as f32 * TILE + (rows - 1) as f32 * GAP;
    let free = full.height() - TOP - height - GAP;
    // Room above the first row, inside the scrolling part, for a tile
    // that grows.
    const HEADROOM: f32 = 16.0;
    ui.add_space(TOP - HEADROOM + (free * 0.4).max(0.0));
    egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
        ui.add_space(HEADROOM);
        ui.spacing_mut().item_spacing = egui::vec2(GAP, GAP);
        // The tile that has popped up is painted last, over its neighbours.
        let mut front = Vec::new();
        let mut chosen_rect = None;
        for row in 0..rows {
            ui.horizontal(|ui| {
                ui.add_space(side);
                for index in row * columns..((row + 1) * columns).min(count) {
                    let game = app.library.games[index].clone();
                    let (rect, response) = ui.allocate_exact_size(egui::vec2(TILE, TILE), Sense::click());
                    let response = response.on_hover_cursor(CursorIcon::PointingHand);
                    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &game.name));
                    if index == selected && selected != before {
                        response.scroll_to_me(None);
                    }
                    if response.clicked() {
                        selected = index;
                        ask = Some((index, Ask::Play));
                    }
                    response.context_menu(|ui| {
                        ui.set_min_width(170.0);
                        ui.label(egui::RichText::new(&game.name).font(theme::semibold(14.0)).color(NAME));
                        ui.separator();
                        for (label, what) in [
                            ("Play", Ask::Play),
                            ("Open game page", Ask::Page),
                            ("Optimize", Ask::Optimize),
                            ("Monitor", Ask::Monitor),
                        ] {
                            if ui.button(label).clicked() {
                                ask = Some((index, what));
                                ui.close();
                            }
                        }
                    });
                    if !ui.is_rect_visible(rect) {
                        continue;
                    }
                    let ctx = ui.ctx();
                    let pop = ctx.animate_bool_with_time(response.id.with("pop"), response.hovered(), 0.14);
                    let chosen = ctx.animate_bool_with_time(response.id.with("chosen"), index == selected, 0.14);
                    let grow = (POP * theme::ease(pop)).max(SELECTED * chosen);
                    if index == selected {
                        chosen_rect = Some((rect.expand(rect.width() * grow / 2.0), game.name.clone()));
                    }
                    if pop > 0.0 {
                        front.push((rect, game, grow, pop, index == selected));
                    } else {
                        tile(app, ui, &game, rect, grow, 0.0, index == selected);
                    }
                }
            });
        }
        ui.add_space(GAP);
        // Tiles on their way up or down, the highest last.
        front.sort_by(|a, b| a.3.total_cmp(&b.3));
        for (rect, game, grow, pop, picked) in &front {
            tile(app, ui, game, *rect, *grow, *pop, *picked);
        }
        // One name on the page: the tile under the pointer, else the selected one.
        match front.last().filter(|top| top.3 > 0.5) {
            Some((rect, game, grow, ..)) => name_tag(ui, &game.name, rect.expand(rect.width() * grow / 2.0)),
            None => {
                if let Some((rect, name)) = &chosen_rect {
                    name_tag(ui, name, *rect);
                }
            }
        }
    });

    ui.ctx().data_mut(|data| data.insert_temp(selected_id(), selected));
    if let Some((index, what)) = ask {
        let appid = app.library.games[index].appid;
        match what {
            Ask::Play => app.play(appid),
            Ask::Page => app.open_game(appid),
            Ask::Optimize => app.open_tools(appid, super::game::GameTab::Optimize),
            Ask::Monitor => app.open_tools(appid, super::game::GameTab::Monitor),
        }
    }
}

/// One game's tile, grown by `grow` of its size; `raised` (0 to 1) is how
/// far it has lifted off the page.
fn tile(app: &App, ui: &Ui, game: &crate::steam::Game, rect: Rect, grow: f32, raised: f32, picked: bool) {
    let rect = rect.expand(rect.width() * grow / 2.0);
    let radius = CornerRadius::same(14);
    let painter = ui.painter();
    if raised > 0.0 {
        let shadow = egui::Shadow {
            offset: [0, (10.0 * raised) as i8],
            blur: (28.0 * raised) as u8,
            spread: 0,
            color: Color32::from_black_alpha((150.0 * raised) as u8),
        };
        painter.add(shadow.as_shape(rect, radius));
    }
    painter.rect_filled(rect, radius, theme::mix(TILE_FILL, Color32::WHITE, 0.06 * raised));
    picture_of(app, ui, game, rect.shrink(INSET));
    let edge = if picked {
        Stroke::new(2.0, theme::ACCENT)
    } else {
        Stroke::new(1.0, theme::mix(TILE_EDGE, Color32::WHITE, 0.25 * raised))
    };
    painter.rect_stroke(rect, radius, edge, StrokeKind::Inside);
}

/// The game's name on a small tag under the tile that has popped up.
fn name_tag(ui: &Ui, name: &str, tile: Rect) {
    let galley = ui.painter().layout_no_wrap(name.to_owned(), theme::semibold(13.0), NAME);
    let size = galley.size() + egui::vec2(20.0, 10.0);
    let clip = ui.clip_rect();
    let x = (tile.center().x - size.x / 2.0).clamp(clip.left() + 6.0, (clip.right() - size.x - 6.0).max(clip.left() + 6.0));
    let tag = Rect::from_min_size(Pos2::new(x, tile.bottom() + 6.0), size);
    let painter = ui.painter();
    painter.rect_filled(tag, CornerRadius::same(8), Color32::from_rgb(0x0B, 0x0F, 0x1A));
    painter.rect_stroke(tag, CornerRadius::same(8), Stroke::new(1.0, TILE_EDGE), StrokeKind::Inside);
    painter.galley(tag.min + egui::vec2(10.0, 5.0), galley, NAME);
}

fn picture_of(app: &App, ui: &Ui, game: &crate::steam::Game, rect: Rect) {
    let radius = CornerRadius::same(10);
    ui.painter().rect_filled(rect, radius, app.tint(game.appid));
    match &game.cover {
        Some(cover) => {
            // A square from near the top of a tall cover, where the art is;
            // the middle of a wide one.
            let uv = if cover.portrait {
                Rect::from_min_max(Pos2::new(0.0, 0.07), Pos2::new(1.0, 0.07 + 2.0 / 3.0))
            } else {
                crop(460.0 / 215.0, 1.0)
            };
            egui::Image::from_uri(format!("file://{}", cover.path.display()))
                .uv(uv)
                .corner_radius(radius)
                .show_loading_spinner(false)
                .paint_at(ui, rect);
        }
        None => {
            let letter: String = game.name.chars().find(|c| c.is_alphanumeric()).into_iter().collect();
            ui.painter().text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                letter.to_uppercase(),
                theme::title_font(rect.width() * 0.45),
                theme::TEXT,
            );
        }
    }
}
