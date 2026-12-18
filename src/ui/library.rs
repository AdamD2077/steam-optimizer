//! Searchable cover grid of installed games.

use eframe::egui::{
    self, text::LayoutJob, Align, CornerRadius, CursorIcon, Event, Key, Modifiers, Rect,
    Sense, Stroke, StrokeKind, Ui,
};

use super::{theme, App};
use crate::fmt;
use crate::steam::Game;

/// Order of the grid.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum Sort {
    #[default]
    Name,
    /// Most recently played first.
    Recent,
    /// Most hours first.
    PlayTime,
    /// Highest achievement completion first.
    Completion,
    /// Largest on disk first.
    Size,
}

impl Sort {
    const ALL: [Sort; 5] = [Sort::Name, Sort::Recent, Sort::PlayTime, Sort::Completion, Sort::Size];

    fn label(self) -> &'static str {
        match self {
            Sort::Name => "A to Z",
            Sort::Recent => "Recent",
            Sort::PlayTime => "Most played",
            Sort::Completion => "Completion",
            Sort::Size => "Size",
        }
    }
}

const CARD_WIDTH: f32 = 172.0;
const LABEL_HEIGHT: f32 = 62.0;
const GAP: f32 = 20.0;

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
    if app.library.roots.is_empty() && app.library.games.is_empty() {
        empty_state(
            ui,
            "No Steam or Heroic games found",
            "Looked in ~/.steam/steam, ~/.local/share/Steam, the Flatpak and Snap folders, and Heroic's config.",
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
    ui.add_space(20.0);
    ui.horizontal(|ui| {
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 8.0;
            let total: u64 = app.library.games.iter().map(|g| g.size_bytes).sum();
            let count = format!("{} GAMES · {}", app.library.games.len(), fmt::size(total).to_uppercase());
            ui.label(egui::RichText::new(count).font(theme::mono(12.0)).color(theme::MUTED));
            ui.label(egui::RichText::new("Library").font(theme::title_font(38.0)).color(theme::AMBER));
        });
        ui.with_layout(egui::Layout::right_to_left(Align::Max), |ui| {
            ui.spacing_mut().item_spacing.x = 12.0;
            // The same right edge as the grid below.
            ui.add_space(24.0);
            reload = super::home::big_button(ui, "Reload", theme::RAISED, theme::TEXT, 44.0, 20.0, 14.0)
                .on_hover_text("Read the Steam and Heroic libraries again (F5)")
                .clicked();
            ui.scope(|ui| {
                let visuals = ui.visuals_mut();
                for state in
                    [&mut visuals.widgets.inactive, &mut visuals.widgets.hovered, &mut visuals.widgets.active]
                {
                    state.corner_radius = CornerRadius::ZERO;
                    state.bg_stroke = Stroke::NONE;
                }
                visuals.selection.stroke = Stroke::new(1.0, theme::ACCENT);
                let response = ui.add(
                    egui::TextEdit::singleline(&mut app.search)
                        .id(search_id)
                        .hint_text("Search games   /")
                        .desired_width(280.0)
                        .margin(egui::Margin::symmetric(16, 12))
                        .background_color(theme::PANEL),
                );
                if response.changed() {
                    app.selected = 0;
                }
                if app.focus_search {
                    response.request_focus();
                    app.focus_search = false;
                }
            });
        });
    });
    if reload {
        app.reload_library();
    }
    ui.add_space(16.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        for sort in Sort::ALL {
            if theme::chip(ui, sort.label(), app.library_sort == sort).clicked() && app.library_sort != sort {
                app.library_sort = sort;
                app.selected = 0;
                app.reveal_selected = true;
            }
        }
    });

    for warning in &app.library.warnings {
        ui.colored_label(theme::AMBER, format!("Warning: {warning}"));
    }
    ui.add_space(12.0);

    let mut shown = filter(&app.library.games, &app.search);
    {
        let games = &app.library.games;
        let info = |i: &usize| app.info(games[*i].appid);
        match app.library_sort {
            Sort::Name => {}
            Sort::Recent => shown.sort_by_key(|i| std::cmp::Reverse(info(i).last_played)),
            Sort::PlayTime => shown.sort_by_key(|i| std::cmp::Reverse(info(i).minutes)),
            Sort::Size => shown.sort_by_key(|i| std::cmp::Reverse(games[*i].size_bytes)),
            Sort::Completion => shown.sort_by(|a, b| {
                let done = |i: &usize| info(i).achievements.as_ref().map_or(-1.0, |x| x.fraction());
                done(b).total_cmp(&done(a))
            }),
        }
    }
    if shown.is_empty() {
        if app.library.games.is_empty() {
            empty_state(ui, "No installed games", "Install a game in Steam or Heroic, then press F5.");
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
            // Cards stretch a little so each row fills the width.
            let room = ui.available_width() - 24.0;
            let columns = (((room + GAP) / (CARD_WIDTH + GAP)).floor() as usize).max(1);
            let width = ((room - GAP * (columns - 1) as f32) / columns as f32).clamp(CARD_WIDTH, CARD_WIDTH * 1.35).floor();

            let before = app.selected;
            app.selected = move_selection(app.selected, shown.len(), columns, &keys);
            if app.selected != before {
                app.reveal_selected = true;
            }
            if keys.open {
                open = Some(app.library.games[shown[app.selected]].appid);
            }

            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_secs());
            ui.spacing_mut().item_spacing = egui::vec2(GAP, GAP);
            for (row_index, row) in shown.chunks(columns).enumerate() {
                ui.horizontal(|ui| {
                    for (col, &game_index) in row.iter().enumerate() {
                        let position = row_index * columns + col;
                        let game = &app.library.games[game_index];
                        let info = app.info(game.appid);
                        let done = info.achievements.as_ref().filter(|a| a.total() > 0);
                        let mut meta = match app.library_sort {
                            Sort::Size => fmt::size(game.size_bytes),
                            Sort::Recent if info.last_played > 0 => fmt::ago(info.last_played, now),
                            _ if info.minutes > 0 => fmt::play_time(info.minutes),
                            _ => "Not played".to_owned(),
                        };
                        if let Some(done) = done {
                            meta.push_str(&format!(" · {:.0}%", done.fraction() * 100.0));
                        }
                        if let Some(entry) = &game.heroic {
                            meta = format!("{} · {meta}", entry.store.label());
                        }
                        let fraction = done.map(|a| a.fraction());
                        let response = theme::entering(ui, row_index * 2 + col, |ui| {
                            card(ui, game, position == app.selected, width, &meta, fraction)
                        });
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
        app.open_game(appid);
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

fn card(ui: &mut Ui, game: &Game, selected: bool, width: f32, meta: &str, fraction: Option<f32>) -> egui::Response {
    let size = egui::vec2(width, (width * 1.5) + LABEL_HEIGHT);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    let response = response
        .on_hover_cursor(CursorIcon::PointingHand)
        .on_hover_text(match &game.heroic {
            Some(entry) => format!("{}\n{} · {} (Heroic)", game.name, fmt::size(game.size_bytes), entry.store.label()),
            None => format!("{}\n{} · app {}", game.name, fmt::size(game.size_bytes), game.appid),
        });
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, game.name.as_str()));
    if !ui.is_rect_visible(rect) {
        return response;
    }

    let active = selected || response.has_focus();
    // The cover grows a little under the pointer or the selection.
    let lift = ui.ctx().animate_bool_with_time(response.id, active || response.hovered(), 0.12);
    let cover_rect = Rect::from_min_size(rect.min, egui::vec2(width, width * 1.5)).expand(3.0 * lift);
    paint_cover(ui, game, cover_rect);
    if !active && !response.hovered() {
        // Rest state sits back so the selected cover stands out.
        ui.painter().rect_filled(cover_rect, CornerRadius::ZERO, egui::Color32::from_black_alpha(36));
    }
    if active {
        ui.painter().rect_stroke(
            cover_rect.expand(3.0),
            CornerRadius::ZERO,
            Stroke::new(2.0, theme::ACCENT),
            StrokeKind::Outside,
        );
    }

    // How far through the achievements, as a thin line under the cover.
    let top = rect.min.y + (width * 1.5) + 10.0;
    if let Some(fraction) = fraction {
        let track = Rect::from_min_size(egui::pos2(rect.min.x, top), egui::vec2(width, 3.0));
        ui.painter().rect_filled(track, CornerRadius::ZERO, theme::RAISED);
        let mut filled = track;
        filled.set_width(width * fraction.clamp(0.0, 1.0) * theme::fill_in(ui));
        let color = if fraction >= 1.0 { theme::GREEN } else { theme::ACCENT };
        ui.painter().rect_filled(filled, CornerRadius::ZERO, color);
    }

    let color = if active { theme::TEXT } else { egui::Color32::from_rgb(0xDD, 0xDD, 0xE4) };
    let mut job = LayoutJob::simple(game.name.clone(), theme::semibold(14.0), color, width);
    job.wrap.max_rows = 1;
    job.wrap.break_anywhere = true;
    job.wrap.overflow_character = Some('…');
    let galley = ui.painter().layout_job(job);
    ui.painter().galley(egui::pos2(rect.min.x, top + 10.0), galley, color);
    ui.painter().text(
        egui::pos2(rect.min.x, top + 32.0),
        egui::Align2::LEFT_TOP,
        meta.to_uppercase(),
        theme::mono(12.0),
        theme::MUTED,
    );

    response
}

/// Paint a game's cover into `rect`, or a placeholder if it has none.
pub fn paint_cover(ui: &Ui, game: &Game, rect: Rect) {
    // Square corners, like everything else on a terminal screen.
    let radius = CornerRadius::ZERO;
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
            heroic: None,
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
