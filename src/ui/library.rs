//! Searchable cover grid of installed games.

use eframe::egui::{
    self, text::LayoutJob, Align, CornerRadius, CursorIcon, Event, Key, Modifiers, Rect,
    Sense, Stroke, StrokeKind, TextStyle, Ui,
};

use super::{App, Page};
use crate::fmt;
use crate::steam::Game;

const CARD_WIDTH: f32 = 160.0;
/// Steam's library capsules are 600x900.
const COVER_HEIGHT: f32 = CARD_WIDTH * 1.5;
const LABEL_HEIGHT: f32 = 44.0;
const GAP: f32 = 14.0;

/// Indices of the games matching the search box, in display order.
pub fn filter(games: &[Game], query: &str) -> Vec<usize> {
    let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    games
        .iter()
        .enumerate()
        .filter(|(_, game)| {
            let name = game.name.to_lowercase();
            let appid = game.appid.to_string();
            words.iter().all(|w| name.contains(w) || appid == *w)
        })
        .map(|(i, _)| i)
        .collect()
}

/// What the keyboard asked the grid to do this frame.
#[derive(Default)]
struct Keys {
    dx: i32,
    dy: i32,
    home: bool,
    end: bool,
    open: bool,
}

pub fn show(app: &mut App, ui: &mut Ui) {
    if app.library.roots.is_empty() {
        empty_state(
            ui,
            "No Steam install found",
            "Looked in ~/.steam/steam, ~/.local/share/Steam and the Flatpak and Snap folders.",
        );
        return;
    }

    let search_id = ui.make_persistent_id("library_search");
    let nothing_focused = ui.memory(|m| m.focused().is_none());

    // Typing anywhere starts a search; "/" or Ctrl+F just focuses the box.
    if nothing_focused {
        let typed: String = ui.input(|i| {
            i.events
                .iter()
                .filter_map(|e| match e {
                    Event::Text(t) => Some(t.as_str()),
                    _ => None,
                })
                .collect()
        });
        if !typed.is_empty() {
            if typed != "/" {
                app.search.push_str(&typed);
                app.selected = 0;
            }
            app.focus_search = true;
        }
    }
    if ui.input_mut(|i| i.consume_key(Modifiers::CTRL, Key::F)) {
        app.focus_search = true;
    }

    let search_focused = ui.memory(|m| m.has_focus(search_id));
    // Escape clears the search first, then leaves the box.
    if search_focused
        && !app.search.is_empty()
        && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape))
    {
        app.search.clear();
        app.selected = 0;
    }

    // Arrow keys drive the grid while the search box (or nothing) has focus.
    // Left/Right stay with the text cursor while typing.
    let mut keys = Keys::default();
    if search_focused || nothing_focused {
        ui.input_mut(|i| {
            let mut pressed = |key| i.consume_key(Modifiers::NONE, key);
            keys.dy = i32::from(pressed(Key::ArrowDown)) - i32::from(pressed(Key::ArrowUp));
            keys.open = pressed(Key::Enter);
            if nothing_focused {
                keys.dx =
                    i32::from(pressed(Key::ArrowRight)) - i32::from(pressed(Key::ArrowLeft));
                keys.home = pressed(Key::Home);
                keys.end = pressed(Key::End);
            }
        });
    }

    let mut reload = false;
    ui.horizontal(|ui| {
        let response = ui.add(
            egui::TextEdit::singleline(&mut app.search)
                .id(search_id)
                .hint_text("Search games   ( / )")
                .desired_width(320.0),
        );
        if response.changed() {
            app.selected = 0;
        }
        if app.focus_search {
            response.request_focus();
            app.focus_search = false;
        }
        if !app.search.is_empty() && ui.button("Clear").clicked() {
            app.search.clear();
            app.selected = 0;
        }
        ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
            reload = ui
                .button("Reload")
                .on_hover_text("Re-read the Steam libraries (F5)")
                .clicked();
            let total: u64 = app.library.games.iter().map(|g| g.size_bytes).sum();
            ui.weak(format!(
                "{} games · {}",
                app.library.games.len(),
                fmt::size(total)
            ));
        });
    });
    if reload {
        app.reload_library();
    }

    for warning in &app.library.warnings {
        ui.colored_label(ui.visuals().warn_fg_color, format!("Warning: {warning}"));
    }
    ui.add_space(4.0);

    let shown = filter(&app.library.games, &app.search);
    if shown.is_empty() {
        if app.library.games.is_empty() {
            empty_state(ui, "No installed games", "Steam was found, but no games are installed.");
        } else {
            empty_state(ui, "No games match", "Press Escape to clear the search.");
        }
        return;
    }
    app.selected = app.selected.min(shown.len() - 1);

    let mut open = None;
    egui::ScrollArea::vertical()
        .auto_shrink(false)
        .show(ui, |ui| {
            let columns = (((ui.available_width() + GAP) / (CARD_WIDTH + GAP)).floor() as usize).max(1);

            let before = app.selected;
            app.selected = move_selection(app.selected, shown.len(), columns, &keys);
            if app.selected != before {
                app.reveal_selected = true;
            }
            if keys.open {
                open = Some(app.library.games[shown[app.selected]].appid);
            }

            ui.spacing_mut().item_spacing = egui::vec2(GAP, GAP);
            for (row_index, row) in shown.chunks(columns).enumerate() {
                ui.horizontal(|ui| {
                    for (col, &game_index) in row.iter().enumerate() {
                        let position = row_index * columns + col;
                        let game = &app.library.games[game_index];
                        let response = card(ui, game, position == app.selected);
                        if response.gained_focus() {
                            // Tab navigation moves the selection with it.
                            app.selected = position;
                        }
                        if position == app.selected && app.reveal_selected {
                            response.scroll_to_me(None);
                            app.reveal_selected = false;
                        }
                        if response.clicked() {
                            app.selected = position;
                            open = Some(game.appid);
                        }
                    }
                });
            }
        });

    if let Some(appid) = open {
        // Leave the search box so Escape on the game page goes straight back.
        ui.memory_mut(|m| m.surrender_focus(search_id));
        app.page = Page::Game(appid);
    }
}

fn move_selection(selected: usize, count: usize, columns: usize, keys: &Keys) -> usize {
    if count == 0 {
        return 0;
    }
    let last = count - 1;
    if keys.home {
        return 0;
    }
    if keys.end {
        return last;
    }
    let mut pos = selected.min(last);
    match keys.dx {
        1 => pos = (pos + 1).min(last),
        -1 => pos = pos.saturating_sub(1),
        _ => {}
    }
    match keys.dy {
        // Moving down from the second-to-last row onto a short last row
        // lands on its final card.
        1 if pos / columns < last / columns => pos = (pos + columns).min(last),
        -1 if pos >= columns => pos -= columns,
        _ => {}
    }
    pos
}

fn card(ui: &mut Ui, game: &Game, selected: bool) -> egui::Response {
    let size = egui::vec2(CARD_WIDTH, COVER_HEIGHT + LABEL_HEIGHT);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    let response = response
        .on_hover_cursor(CursorIcon::PointingHand)
        .on_hover_text(format!(
            "{}\n{} · app {}",
            game.name,
            fmt::size(game.size_bytes),
            game.appid
        ));
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::Role::Button, true, game.name.as_str())
    });
    if !ui.is_rect_visible(rect) {
        return response;
    }

    let cover_rect = Rect::from_min_size(rect.min, egui::vec2(CARD_WIDTH, COVER_HEIGHT));
    paint_cover(ui, game, cover_rect, 6);

    let visuals = ui.visuals();
    let stroke = if selected || response.has_focus() {
        Stroke::new(2.5, visuals.selection.bg_fill)
    } else if response.hovered() {
        Stroke::new(1.5, visuals.widgets.hovered.fg_stroke.color)
    } else {
        Stroke::NONE
    };
    ui.painter()
        .rect_stroke(cover_rect, CornerRadius::same(6), stroke, StrokeKind::Outside);

    // Name: up to two lines, elided.
    let color = if selected {
        visuals.strong_text_color()
    } else {
        visuals.text_color()
    };
    let mut job = LayoutJob::simple(
        game.name.clone(),
        TextStyle::Small.resolve(ui.style()),
        color,
        CARD_WIDTH,
    );
    job.wrap.max_rows = 2;
    job.wrap.overflow_character = Some('…');
    let galley = ui.painter().layout_job(job);
    let pos = egui::pos2(rect.min.x, cover_rect.max.y + 6.0);
    ui.painter().galley(pos, galley, color);

    response
}

/// Paint a game's cover into `rect`, or a placeholder if it has none.
pub fn paint_cover(ui: &Ui, game: &Game, rect: Rect, radius: u8) {
    let radius = CornerRadius::same(radius);
    let background = ui.visuals().extreme_bg_color;
    ui.painter().rect_filled(rect, radius, background);

    let Some(cover) = &game.cover else {
        ui.painter().text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            initials(&game.name),
            egui::FontId::proportional(rect.width() * 0.26),
            ui.visuals().weak_text_color(),
        );
        return;
    };

    let image_rect = if cover.portrait {
        rect
    } else {
        // Steam's header images are 460x215; letterbox them in the card.
        let height = rect.width() * 215.0 / 460.0;
        Rect::from_center_size(rect.center(), egui::vec2(rect.width(), height))
    };
    egui::Image::from_uri(format!("file://{}", cover.path.display()))
        .corner_radius(if cover.portrait { radius } else { CornerRadius::ZERO })
        .show_loading_spinner(false)
        .paint_at(ui, image_rect);
}

/// Up to three initials for the no-cover placeholder: "Slay the Spire 2" -> "SS2".
pub fn initials(name: &str) -> String {
    const SKIP: [&str; 6] = ["the", "of", "a", "an", "and", "-"];
    name.split_whitespace()
        .filter(|w| !SKIP.contains(&w.to_lowercase().as_str()))
        .filter_map(|w| w.chars().find(|c| c.is_alphanumeric()))
        .flat_map(char::to_uppercase)
        .take(3)
        .collect()
}

fn empty_state(ui: &mut Ui, title: &str, detail: &str) {
    ui.vertical_centered(|ui| {
        ui.add_space(ui.available_height() * 0.3);
        ui.heading(title);
        ui.weak(detail);
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn game(appid: u32, name: &str) -> Game {
        Game {
            appid,
            name: name.to_owned(),
            install_dir: PathBuf::new(),
            size_bytes: 0,
            library: PathBuf::new(),
            steam_root: PathBuf::new(),
            last_played: 0,
            compatdata: None,
            cover: None,
        }
    }

    #[test]
    fn filter_matches_name_words_and_appid() {
        let games = [
            game(730, "Counter-Strike 2"),
            game(1091500, "Cyberpunk 2077"),
            game(440, "Team Fortress 2"),
        ];
        assert_eq!(filter(&games, ""), [0, 1, 2]);
        assert_eq!(filter(&games, "  "), [0, 1, 2]);
        assert_eq!(filter(&games, "CYBER"), [1]);
        assert_eq!(filter(&games, "2 team"), [2], "all words must match, any order");
        assert_eq!(filter(&games, "730"), [0]);
        assert_eq!(filter(&games, "73"), Vec::<usize>::new(), "appid must match exactly");
        assert_eq!(filter(&games, "zzz"), Vec::<usize>::new());
    }

    #[test]
    fn selection_moves_within_the_grid() {
        let key = |dx, dy| Keys {
            dx,
            dy,
            ..Default::default()
        };
        // 8 cards in 3 columns: rows [0 1 2] [3 4 5] [6 7].
        assert_eq!(move_selection(0, 8, 3, &key(1, 0)), 1);
        assert_eq!(move_selection(0, 8, 3, &key(-1, 0)), 0);
        assert_eq!(move_selection(7, 8, 3, &key(1, 0)), 7);
        assert_eq!(move_selection(1, 8, 3, &key(0, 1)), 4);
        assert_eq!(move_selection(4, 8, 3, &key(0, -1)), 1);
        assert_eq!(move_selection(1, 8, 3, &key(0, -1)), 1, "top row stays put");
        assert_eq!(move_selection(5, 8, 3, &key(0, 1)), 7, "short last row clamps");
        assert_eq!(move_selection(7, 8, 3, &key(0, 1)), 7, "bottom row stays put");
        assert_eq!(move_selection(99, 8, 3, &key(0, 0)), 7, "stale selection is clamped");
        assert_eq!(move_selection(0, 0, 3, &key(1, 1)), 0);
        let home = Keys { home: true, ..Default::default() };
        let end = Keys { end: true, ..Default::default() };
        assert_eq!(move_selection(5, 8, 3, &home), 0);
        assert_eq!(move_selection(2, 8, 3, &end), 7);
    }

    #[test]
    fn placeholder_initials() {
        assert_eq!(initials("Slay the Spire 2"), "SS2");
        assert_eq!(initials("THE FINALS"), "F");
        assert_eq!(initials("Warhammer 40,000: Space Marine - Master Crafted Edition"), "W4S");
        assert_eq!(initials(""), "");
    }
}
