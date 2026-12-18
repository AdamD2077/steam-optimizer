//! The app's look: every screen is a terminal screen, in the monospaced
//! font, with keys along the bottom. This is Home, the library as a list
//! of games with the selected game's facts beside it, and the parts the
//! other screens share.

use eframe::egui::{self, Align2, Color32, CursorIcon, Key, Pos2, Rect, Sense, Stroke, StrokeKind, Ui};

use super::{theme, App, Page};
use crate::{fmt, paths};

pub(super) const PAGE: Color32 = Color32::from_rgb(0x0A, 0x0A, 0x0A);
pub(super) const GREEN: Color32 = Color32::from_rgb(0x7C, 0xFF, 0x8A);
pub(super) const ORANGE: Color32 = Color32::from_rgb(0xFF, 0xB4, 0x54);
pub(super) const TEXT: Color32 = Color32::from_rgb(0xD7, 0xF5, 0xDA);
pub(super) const DIM: Color32 = Color32::from_rgb(0x7C, 0x91, 0x7F);
pub(super) const EDGE: Color32 = Color32::from_rgb(0x1F, 0x52, 0x2C);
pub(super) const TRACK: Color32 = Color32::from_rgb(0x15, 0x30, 0x1B);
pub(super) const ON_GREEN: Color32 = Color32::from_rgb(0x06, 0x14, 0x09);
/// Links and measured numbers.
pub(super) const CYAN: Color32 = Color32::from_rgb(0x7D, 0xE3, 0xF4);
/// Anything the AI says or does.
pub(super) const MAGENTA: Color32 = Color32::from_rgb(0xD8, 0x9C, 0xFF);
/// Errors, and what cannot be undone or may get you banned.
pub(super) const RED: Color32 = Color32::from_rgb(0xFF, 0x6B, 0x6B);
/// Gold: rare things and finished ones.
pub(super) const YELLOW: Color32 = Color32::from_rgb(0xF2, 0xE0, 0x5C);
pub(super) const BLUE: Color32 = Color32::from_rgb(0x6C, 0xB6, 0xFF);
/// The headings of boxes and lists.
pub(super) const LABEL: Color32 = BLUE;

pub(super) const MARGIN: f32 = 36.0;
const ROW: f32 = 46.0;
pub(super) const SIZE: f32 = 16.0;

fn selected_id() -> egui::Id {
    egui::Id::unique("terminal-selected")
}

/// What the user asked for.
enum Ask {
    Play,
    Optimize,
    Achievements,
    Search,
    Covers,
    Settings,
    MyPc,
}

/// Text at a point; returns the rectangle it took.
pub(super) fn text(ui: &Ui, pos: Pos2, anchor: Align2, text: &str, size: f32, color: Color32) -> Rect {
    ui.painter().text(pos, anchor, text, theme::mono(size), color)
}

/// The games in the order shown: played ones, newest first, then the rest
/// by name.
fn order(app: &App) -> Vec<usize> {
    let games = &app.library.games;
    let mut list: Vec<usize> = (0..games.len()).collect();
    list.sort_by(|a, b| {
        let played = |i: &usize| app.info(games[*i].appid).last_played;
        played(b).cmp(&played(a)).then_with(|| games[*a].name.to_lowercase().cmp(&games[*b].name.to_lowercase()))
    });
    list
}

/// The short note at the end of a game's row, and its colour.
fn note(app: &App, appid: u32) -> (String, Color32) {
    let info = app.info(appid);
    if let Some((fps, _)) = info.last_session {
        return (format!("{fps:.0} FPS"), CYAN);
    }
    if info.proposal_waiting {
        return ("Proposal".to_owned(), ORANGE);
    }
    if app.changes.iter().any(|c| c.appid == appid && c.is_active()) {
        return ("Optimized".to_owned(), GREEN);
    }
    match &info.achievements {
        Some(list) if list.unlocked() < list.total() => (format!("{} left", list.total() - list.unlocked()), DIM),
        Some(list) if list.total() > 0 => ("100%".to_owned(), YELLOW),
        _ => (String::new(), DIM),
    }
}

/// ProtonDB's medals, each in its own colour.
pub(super) fn tier_color(tier: &str) -> Color32 {
    match tier.to_lowercase().as_str() {
        "platinum" => CYAN,
        "gold" => YELLOW,
        "silver" => TEXT,
        "bronze" => ORANGE,
        "borked" => RED,
        "native" => GREEN,
        _ => DIM,
    }
}

/// How far along something is, as a colour: blue, then cyan, then green.
pub(super) fn progress_color(fraction: f32) -> Color32 {
    if fraction >= 0.75 {
        GREEN
    } else if fraction >= 0.4 {
        CYAN
    } else {
        BLUE
    }
}

/// A game that was just started, or why it did not start.
fn launch_note(app: &App) -> Option<(String, Color32)> {
    let (appid, result) = app.launch.as_ref()?;
    let recent = app.launched.is_some_and(|at| at.elapsed().as_secs() < 15);
    let name = app.library.games.iter().find(|g| g.appid == *appid).map_or("the game", |g| g.name.as_str());
    match result {
        Ok(_) if recent => Some((format!("starting {name}…"), GREEN)),
        Err(error) if recent => {
            let mut words = format!("{name} did not start: {error}");
            if words.chars().count() > 70 {
                words = words.chars().take(69).chain(['…']).collect();
            }
            Some((words, RED))
        }
        _ => None,
    }
}

/// The machine and the AI's state, ending at `right`. A game that was
/// just started takes the line over for a few seconds.
fn machine(app: &App, ui: &Ui, right: Pos2) {
    if let Some((words, color)) = launch_note(app) {
        text(ui, right, Align2::RIGHT_CENTER, &words, SIZE, color);
        ui.ctx().request_repaint_after(std::time::Duration::from_secs(1));
        return;
    }
    let (ai, color) = if app.ai_busy() {
        ("AI working", ORANGE)
    } else if app.backends.is_empty() {
        ("AI off", RED)
    } else {
        ("AI ready", MAGENTA)
    };
    let drawn = text(ui, right, Align2::RIGHT_CENTER, ai, SIZE, color);
    text(ui, Pos2::new(drawn.left(), right.y), Align2::RIGHT_CENTER, &format!("{} · ", app.hardware_summary()), SIZE, DIM);
}

/// What is typed into the library's search, and whether it is being
/// typed right now.
fn search_id() -> egui::Id {
    egui::Id::unique("terminal-search")
}

pub fn show(app: &mut App, ui: &mut Ui) {
    let full = ui.max_rect().shrink(MARGIN);
    let mut ask = None;

    // The top line: where you are, and the machine.
    let top = full.top() + 10.0;
    let name = text(ui, Pos2::new(full.left(), top), Align2::LEFT_CENTER, "steam-optimizer", SIZE, ORANGE);
    let tilde = text(ui, Pos2::new(name.right() + 10.0, top), Align2::LEFT_CENTER, "~", SIZE, CYAN);
    let slash = text(ui, Pos2::new(tilde.right(), top), Align2::LEFT_CENTER, "/", SIZE, DIM);
    text(ui, Pos2::new(slash.right(), top), Align2::LEFT_CENTER, "library", SIZE, TEXT);
    machine(app, ui, Pos2::new(full.right(), top));

    // The bottom line: the keys. Each one can be clicked too.
    let bottom = full.bottom() - 10.0;
    let mut x = full.left();
    for (key, what, action) in [
        ("[Enter]", "play", Ask::Play),
        ("[O]", "optimize", Ask::Optimize),
        ("[A]", "achievements", Ask::Achievements),
        ("[/]", "search", Ask::Search),
        ("[C]", "covers", Ask::Covers),
        ("[M]", "my pc", Ask::MyPc),
        ("[S]", "settings", Ask::Settings),
    ] {
        let start = x;
        let drawn = text(ui, Pos2::new(x, bottom), Align2::LEFT_CENTER, key, SIZE, ORANGE);
        let id = ui.scope_id().with(("hint", what));
        let width = drawn.width() + 10.0 + what.len() as f32 * SIZE * 0.6;
        let hit = Rect::from_min_size(Pos2::new(start, bottom - 14.0), egui::vec2(width, 28.0));
        let response = ui.interact(hit, id, Sense::CLICK).on_hover_cursor(CursorIcon::PointingHand);
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, what));
        let color = if response.hovered() { GREEN } else { TEXT };
        let word = text(ui, Pos2::new(drawn.right() + 10.0, bottom), Align2::LEFT_CENTER, what, SIZE, color);
        if response.clicked() {
            ask = Some(action);
        }
        x = word.right() + 30.0;
    }
    if x < full.right() - 90.0 {
        text(ui, Pos2::new(full.right(), bottom), Align2::RIGHT_CENTER, "j/k move", SIZE, DIM);
    }

    let body = Rect::from_min_max(Pos2::new(full.left(), top + 30.0), Pos2::new(full.right(), bottom - 30.0));
    let total = app.library.games.len();
    if total == 0 {
        text(ui, body.center(), Align2::CENTER_CENTER, "no games found. install one, then press F5", SIZE, DIM);
        act(app, ask, None);
        return;
    }

    // The search: typed straight into the list's heading.
    let free = keys_free(ui);
    let (mut query, mut typing) = ui.ctx().data(|data| data.get_temp::<(String, bool)>(search_id())).unwrap_or_default();
    let asked = query.clone();
    if matches!(ask, Some(Ask::Search)) {
        typing = true;
    } else if free && typing {
        ui.input_mut(|i| {
            i.events.retain(|event| match event {
                egui::Event::Text(typed) | egui::Event::Paste(typed) => {
                    query.push_str(typed);
                    false
                }
                egui::Event::Key { key: Key::Backspace, pressed: true, .. } => {
                    query.pop();
                    false
                }
                egui::Event::Key { key: Key::Escape, pressed: true, .. } => {
                    query.clear();
                    typing = false;
                    false
                }
                egui::Event::Key { key: Key::Enter, pressed: true, .. } => {
                    typing = false;
                    false
                }
                _ => true,
            });
        });
    } else if free && pressed(ui, Key::Slash) {
        typing = true;
        // The slash itself is not part of the search.
        ui.input_mut(|i| i.events.retain(|event| !matches!(event, egui::Event::Text(_))));
    } else if free && !query.is_empty() && pressed(ui, Key::Escape) {
        query.clear();
    }
    if matches!(ask, Some(Ask::Search)) {
        ask = None;
    }
    ui.ctx().data_mut(|data| data.insert_temp(search_id(), (query.clone(), typing)));

    let wanted = query.trim().to_lowercase();
    let list: Vec<usize> = order(app).into_iter().filter(|i| wanted.is_empty() || app.library.games[*i].name.to_lowercase().contains(&wanted)).collect();
    let count = list.len();

    // Keys: only while nothing is being typed into.
    let mut selected = ui.ctx().data(|data| data.get_temp::<usize>(selected_id())).unwrap_or(0);
    if query != asked {
        selected = 0;
    }
    selected = selected.min(count.saturating_sub(1));
    let before = selected;
    if free && count > 0 {
        ui.input_mut(|i| {
            let mut pressed = |key| i.consume_key(egui::Modifiers::NONE, key);
            let down = i32::from(pressed(Key::ArrowDown)) | i32::from(!typing && pressed(Key::J));
            let up = i32::from(pressed(Key::ArrowUp)) | i32::from(!typing && pressed(Key::K));
            selected = (selected as i32 + down - up).clamp(0, count as i32 - 1) as usize;
            if pressed(Key::Home) {
                selected = 0;
            }
            if pressed(Key::End) {
                selected = count - 1;
            }
            if typing {
                return;
            }
            for (key, action) in [
                (Key::Enter, Ask::Play),
                (Key::O, Ask::Optimize),
                (Key::A, Ask::Achievements),
                (Key::C, Ask::Covers),
                (Key::S, Ask::Settings),
                (Key::M, Ask::MyPc),
            ] {
                if pressed(key) {
                    ask = Some(action);
                }
            }
        });
    }

    let gap = 22.0;
    let left = Rect::from_min_max(body.min, Pos2::new(body.left() + (body.width() - gap) * 0.445, body.bottom()));
    let right = Rect::from_min_max(Pos2::new(left.right() + gap, body.top()), body.max);
    for panel in [left, right] {
        ui.painter().rect_stroke(panel, 0.0, Stroke::new(1.0, EDGE), StrokeKind::Inside);
    }

    // Left: the list, with the search in its heading.
    let head = left.min + egui::vec2(22.0, 34.0);
    let shown = if wanted.is_empty() { format!("[{count}]") } else { format!("[{count}/{total}]") };
    let games = text(ui, head, Align2::LEFT_CENTER, "GAMES", SIZE, LABEL);
    let mut x = text(ui, Pos2::new(games.right() + 10.0, head.y), Align2::LEFT_CENTER, &shown, SIZE, DIM).right() + 20.0;
    if typing || !query.is_empty() {
        x = text(ui, Pos2::new(x, head.y), Align2::LEFT_CENTER, "/", SIZE, ORANGE).right();
        x = text(ui, Pos2::new(x, head.y), Align2::LEFT_CENTER, &query, SIZE, TEXT).right();
        if typing {
            // The cursor blinks while the search is being typed.
            if ui.input(|i| i.time) % 1.0 < 0.55 {
                ui.painter().rect_filled(Rect::from_min_size(Pos2::new(x + 1.0, head.y - 10.0), egui::vec2(9.0, 20.0)), 0.0, GREEN);
            }
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(250));
            text(ui, Pos2::new(left.right() - 22.0, head.y), Align2::RIGHT_CENTER, "[Esc] clear", SIZE, DIM);
        }
    }
    if count == 0 {
        text(ui, left.center(), Align2::CENTER_CENTER, "no game matches", SIZE, DIM);
        ui.ctx().data_mut(|data| data.insert_temp(selected_id(), 0_usize));
        act(app, ask, None);
        return;
    }
    let rows = Rect::from_min_max(left.min + egui::vec2(10.0, 60.0), left.max - egui::vec2(10.0, 10.0));
    let mut list_ui = ui.new_child(egui::UiBuilder::new().max_rect(rows));
    // The green bar glides to the chosen row instead of jumping.
    let glide = ui.ctx().animate_value_with_time(egui::Id::unique("terminal-games-glide"), selected as f32, 0.10);
    egui::ScrollArea::vertical().id_salt("terminal_games").auto_shrink(false).show(&mut list_ui, |ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        let first = ui.cursor().min;
        let bar = Rect::from_min_size(Pos2::new(first.x, first.y + glide * ROW), egui::vec2(ui.available_width(), ROW));
        ui.painter().rect_filled(bar, 0.0, GREEN);
        for (position, game_no) in list.iter().enumerate() {
            let game = &app.library.games[*game_no];
            let (rect, response) = ui.allocate_exact_size(egui::vec2(ui.available_width(), ROW), Sense::CLICK);
            let response = response.on_hover_cursor(CursorIcon::PointingHand);
            response.widget_info(|| egui::WidgetInfo::selected(egui::Role::RadioButton, true, position == selected, &game.name));
            if response.clicked() {
                selected = position;
            }
            if response.double_clicked() {
                ask = Some(Ask::Play);
            }
            if position == selected && selected != before {
                response.scroll_to_me(None);
            }
            if !ui.is_rect_visible(rect) {
                continue;
            }
            // Dark letters on whichever row the bar is over right now.
            let picked = (glide - position as f32).abs() < 0.5;
            if !picked && response.hovered() {
                ui.painter().rect_filled(rect, 0.0, TRACK);
            }
            let (words, tone) = note(app, game.appid);
            let (number, name, tone) = if picked { (ON_GREEN, ON_GREEN, ON_GREEN) } else { (DIM, TEXT, tone) };
            let y = rect.center().y;
            let mut x = rect.left() + 12.0;
            if picked {
                x = text(ui, Pos2::new(x, y), Align2::LEFT_CENTER, ">", SIZE, ON_GREEN).right() + 12.0;
            } else {
                x += 14.0;
            }
            let drawn = text(ui, Pos2::new(x, y), Align2::LEFT_CENTER, &format!("{:02}", position + 1), SIZE, number);
            let end = text(ui, Pos2::new(rect.right() - 12.0, y), Align2::RIGHT_CENTER, &words, SIZE, tone);
            // The name takes what is left between the number and the note.
            let room = Rect::from_min_max(Pos2::new(drawn.right() + 14.0, rect.top()), Pos2::new(end.left() - 14.0, rect.bottom()));
            ui.painter().with_clip_rect(room.intersect(ui.clip_rect())).text(
                Pos2::new(room.left(), y),
                Align2::LEFT_CENTER,
                &game.name,
                theme::mono(SIZE),
                name,
            );
        }
    });
    ui.ctx().data_mut(|data| data.insert_temp(selected_id(), selected));

    // Right: the selected game.
    let game = app.library.games[list[selected]].clone();
    if game.on_steam() && !game.is_native() {
        app.fetcher.request(crate::net::Job::ProtonDb(game.appid));
    }
    // Its facts fade and settle in when the selection changes.
    let shown_id = egui::Id::unique("terminal-games-shown");
    let now = ui.input(|i| i.time);
    let (shown, since) = ui.ctx().data(|data| data.get_temp::<(u32, f64)>(shown_id)).unwrap_or((game.appid, now - 1.0));
    let since = if shown == game.appid { since } else { now };
    ui.ctx().data_mut(|data| data.insert_temp(shown_id, (game.appid, since)));
    let arrived = (((now - since) / 0.18).clamp(0.0, 1.0)) as f32;
    let arrived = 1.0 - (1.0 - arrived) * (1.0 - arrived);
    if arrived < 1.0 {
        ui.ctx().request_repaint();
    }
    ui.multiply_opacity(0.2 + 0.8 * arrived);
    let info = app.info(game.appid);
    let inner = right.shrink2(egui::vec2(32.0, 28.0)).translate(egui::vec2((1.0 - arrived) * 12.0, 0.0));
    let size = match game.name.chars().count() {
        0..=18 => 46.0,
        19..=28 => 34.0,
        _ => 26.0,
    };
    ui.painter().with_clip_rect(inner).text(inner.min + egui::vec2(0.0, 6.0), Align2::LEFT_TOP, &game.name, theme::mono(size), ORANGE);
    // The game's own colour, from its artwork, as a tag beside its name.
    if let Some(color) = app.accent(game.appid) {
        let tag = Rect::from_min_size(Pos2::new(inner.left() - 16.0, inner.top() + 10.0), egui::vec2(5.0, size * 0.9));
        ui.painter().rect_filled(tag, 0.0, color);
    }
    let optimized = app.changes.iter().any(|c| c.appid == game.appid && c.is_active());
    let status = if info.proposal_waiting {
        ("proposal ready", ORANGE)
    } else if optimized {
        ("optimized", GREEN)
    } else {
        ("not optimized", DIM)
    };
    let tier = if game.is_native() { "native".to_owned() } else { info.tier.clone().flatten().unwrap_or_else(|| "unknown".to_owned()) };
    let none = |empty: bool, color: Color32| if empty { DIM } else { color };
    let facts: [(&str, String, Color32); 6] = [
        (
            "last_played",
            if info.last_played == 0 { "never".to_owned() } else { fmt::ago(info.last_played, paths::now()) },
            none(info.last_played == 0, TEXT),
        ),
        (
            "playtime",
            if info.minutes == 0 { "none".to_owned() } else { format!("{} h", (info.minutes as f64 / 60.0).round()) },
            none(info.minutes == 0, TEXT),
        ),
        (
            "last_session",
            info.last_session.map_or("none".to_owned(), |(fps, _)| format!("{fps:.0} FPS")),
            none(info.last_session.is_none(), CYAN),
        ),
        (
            "achievements",
            info.achievements.as_ref().map_or("none".to_owned(), |list| format!("{} / {}", list.unlocked(), list.total())),
            info.achievements.as_ref().map_or(DIM, |list| progress_color(list.fraction())),
        ),
        ("protondb", tier.clone(), tier_color(&tier)),
        ("status", status.0.to_owned(), status.1),
    ];
    let mut y = inner.top() + size + 44.0;
    for (key, value, color) in &facts {
        text(ui, Pos2::new(inner.left(), y), Align2::LEFT_CENTER, key, SIZE, DIM);
        text(ui, Pos2::new(inner.left() + 178.0, y), Align2::LEFT_CENTER, value, SIZE, *color);
        y += 34.0;
    }
    // What the AI made of the last recorded session.
    if info.new_session || info.finding.is_some() {
        let words = match &info.finding {
            Some(finding) => finding.clone(),
            None => "new session recorded. [O] opens it.".to_owned(),
        };
        y += 6.0;
        y += wrapped(ui, Pos2::new(inner.left(), y - 10.0), inner.width(), &words, SIZE, MAGENTA);
    }

    // The games nearest to all achievements, with how far each has come.
    let games = &app.library.games;
    let mut closest: Vec<(&str, f32, u32)> = games
        .iter()
        .filter_map(|game| {
            let list = app.info(game.appid).achievements.as_ref()?;
            let fraction = list.fraction();
            (fraction > 0.0 && fraction < 1.0).then(|| (game.name.as_str(), fraction, (list.total() - list.unlocked()) as u32))
        })
        .collect();
    closest.sort_by(|a, b| b.1.total_cmp(&a.1));
    closest.truncate(8);
    if !closest.is_empty() {
        y += 28.0;
        text(ui, Pos2::new(inner.left(), y), Align2::LEFT_CENTER, "CLOSEST TO 100%", SIZE, LABEL);
        y += 50.0;
        let fill = theme::fill_in(ui);
        let names = (inner.width() * 0.40).min(330.0);
        for (name, fraction, left) in closest {
            if y + 14.0 > inner.bottom() {
                break;
            }
            let room = Rect::from_min_max(Pos2::new(inner.left(), y - 14.0), Pos2::new(inner.left() + names - 16.0, y + 14.0));
            ui.painter().with_clip_rect(room).text(Pos2::new(inner.left(), y), Align2::LEFT_CENTER, name, theme::mono(SIZE), TEXT);
            let end = text(ui, Pos2::new(inner.right(), y), Align2::RIGHT_CENTER, &format!("{left} left"), SIZE, DIM);
            let bar = Rect::from_min_max(Pos2::new(inner.left() + names, y - 7.0), Pos2::new(end.left().min(inner.right() - 96.0) - 18.0, y + 7.0));
            ui.painter().rect_filled(bar, 0.0, TRACK);
            let done = Rect::from_min_size(bar.min, egui::vec2(bar.width() * fraction * fill, bar.height()));
            ui.painter().rect_filled(done, 0.0, progress_color(fraction));
            y += 50.0;
        }
    }

    act(app, ask, Some(game.appid));
}

fn act(app: &mut App, ask: Option<Ask>, appid: Option<u32>) {
    match (ask, appid) {
        (Some(Ask::Settings), _) => app.page = Page::Settings,
        (Some(Ask::MyPc), _) => app.page = Page::MyPc,
        (Some(Ask::Covers), _) => app.page = Page::Library,
        (Some(Ask::Search), _) => {}
        (Some(Ask::Play), Some(appid)) => app.play(appid),
        (Some(Ask::Optimize), Some(appid)) => app.open_tools(appid),
        (Some(Ask::Achievements), Some(appid)) => app.open_game(appid),
        _ => {}
    }
}

/// The parts every terminal screen shares: the line along the top, the
/// keys along the bottom, and the room between them.
pub(super) struct Screen {
    pub body: Rect,
    /// The part of the path along the top that was clicked: 0 and 1 are
    /// the library, 2 is the game.
    pub crumb: Option<usize>,
    /// A game's own colour, shown as a tag beside the title.
    pub accent: Option<Color32>,
    full: Rect,
    bottom: f32,
}

/// Start a screen: `path` after the app's name on the left, `right` on
/// the right (the machine and the AI when none is given).
pub(super) fn screen(app: &App, ui: &Ui, path: &str, right: Option<&str>) -> Screen {
    let full = ui.max_rect().shrink(MARGIN);
    let top = full.top() + 10.0;
    // The path is a way back: every part before the last can be clicked.
    let mut crumb = None;
    let glyph = SIZE * 0.6;
    let link = |ui: &Ui, x: f32, words: &str, index: usize, color: Color32| {
        let hit = Rect::from_min_size(Pos2::new(x, top - 13.0), egui::vec2(words.chars().count() as f32 * glyph, 26.0));
        let response = ui.interact(hit, ui.scope_id().with(("crumb", index, words.len())), Sense::CLICK).on_hover_cursor(CursorIcon::PointingHand);
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Link, true, words));
        let drawn = text(ui, Pos2::new(x, top), Align2::LEFT_CENTER, words, SIZE, if response.hovered() { GREEN } else { color });
        if response.hovered() {
            ui.painter().hline(drawn.x_range(), drawn.bottom() + 1.0, Stroke::new(1.0, GREEN));
        }
        (drawn.right(), response.clicked())
    };
    let (mut x, home) = link(ui, full.left(), "steam-optimizer", 0, ORANGE);
    if home {
        crumb = Some(0);
    }
    x += 10.0;
    let parts: Vec<&str> = path.split('/').collect();
    for (index, part) in parts.iter().enumerate() {
        if index > 0 {
            x = text(ui, Pos2::new(x, top), Align2::LEFT_CENTER, "/", SIZE, DIM).right();
        }
        if index + 1 == parts.len() {
            x = text(ui, Pos2::new(x, top), Align2::LEFT_CENTER, part, SIZE, TEXT).right();
        } else {
            let (end, clicked) = link(ui, x, part, index + 1, CYAN);
            x = end;
            if clicked {
                crumb = Some(index);
            }
        }
    }
    match right {
        Some(_) if launch_note(app).is_some() => machine(app, ui, Pos2::new(full.right(), top)),
        Some(right) => {
            // Cut short rather than run into the path.
            let room = (((full.right() - x - 28.0) / glyph).max(0.0)) as usize;
            let cut: String;
            let right = if right.chars().count() > room {
                cut = right.chars().take(room.saturating_sub(1)).chain(['…']).collect();
                if room < 4 { "" } else { cut.as_str() }
            } else {
                right
            };
            text(ui, Pos2::new(full.right(), top), Align2::RIGHT_CENTER, right, SIZE, DIM);
        }
        None => machine(app, ui, Pos2::new(full.right(), top)),
    }
    let bottom = full.bottom() - 22.0;
    let body = Rect::from_min_max(Pos2::new(full.left(), top + 30.0), Pos2::new(full.right(), bottom - 38.0));
    Screen { body, full, bottom, crumb, accent: None }
}

/// Go where a clicked part of the path leads: the library, or the game's
/// own screen. Returns true if it led anywhere.
pub(super) fn follow(app: &mut App, crumb: Option<usize>, appid: Option<u32>) -> bool {
    match (crumb, appid) {
        (Some(0 | 1), _) => {
            app.path.on = false;
            app.page = Page::Home;
            true
        }
        (Some(2), Some(appid)) => {
            app.path.on = false;
            app.open_tools(appid);
            true
        }
        _ => false,
    }
}

impl Screen {
    /// The screen's big orange title, with a quiet note after it. Returns
    /// where the note ended, for anything else that belongs on that line.
    pub fn title(&mut self, ui: &Ui, title: &str, note: &str) -> Rect {
        let y = self.body.top() + 26.0;
        // A long name gets smaller letters rather than running off the screen.
        let size = match title.chars().count() {
            0..=26 => 38.0,
            27..=38 => 28.0,
            _ => 21.0,
        };
        let drawn = text(ui, Pos2::new(self.body.left(), y), Align2::LEFT_CENTER, title, size, ORANGE);
        let note = text(ui, Pos2::new(drawn.right() + 24.0, y + 8.0), Align2::LEFT_CENTER, note, SIZE, DIM);
        if let Some(color) = self.accent {
            ui.painter().rect_filled(Rect::from_min_size(Pos2::new(self.body.left() - 16.0, y - 17.0), egui::vec2(5.0, 34.0)), 0.0, color);
        }
        self.body.min.y += 66.0;
        Rect::from_min_max(Pos2::new(note.right(), y - 20.0), Pos2::new(self.body.right(), y + 28.0))
    }

    /// The keys along the bottom. A key whose text starts with `!` is the
    /// screen's main action, drawn as a filled button. Returns the one
    /// that was clicked.
    pub fn hints(&self, ui: &Ui, keys: &[(&str, &str)], right: &str) -> Option<usize> {
        let mut clicked = None;
        let mut x = self.full.left();
        let y = self.bottom;
        let glyph = SIZE * 0.6;
        // Something a key could not do just now is said above the keys.
        if let Some((words, at)) = ui.ctx().data(|data| data.get_temp::<(String, f64)>(said_id())) {
            if ui.input(|i| i.time) - at < 4.0 {
                text(ui, Pos2::new(self.full.left(), y - 40.0), Align2::LEFT_CENTER, &words, SIZE, ORANGE);
                ui.ctx().request_repaint_after(std::time::Duration::from_secs(1));
            }
        }
        // The keys share the line with the text on the right: when they
        // would meet, the gaps close up, and then the last keys give way.
        let width = |key: &str, what: &str| match key.strip_prefix('!') {
            Some(key) => (key.chars().count() + what.chars().count() + 1) as f32 * glyph + 36.0,
            None => (key.chars().count() + what.chars().count()) as f32 * glyph + 10.0,
        };
        let end = self.full.right() - right.chars().count() as f32 * glyph - 24.0;
        let wide: f32 = keys.iter().map(|(key, what)| width(key, what)).sum();
        let gap = if keys.len() > 1 { ((end - x - wide) / (keys.len() - 1) as f32).clamp(12.0, 28.0) } else { 28.0 };
        for (index, (key, what)) in keys.iter().enumerate() {
            if x + width(key, what) > end && index > 0 {
                break;
            }
            let id = ui.scope_id().with(("hint", index));
            if let Some(key) = key.strip_prefix('!') {
                let label = format!("{key} {what}");
                let rect = Rect::from_min_size(Pos2::new(x, y - 22.0), egui::vec2(label.chars().count() as f32 * glyph + 36.0, 44.0));
                let response = ui.interact(rect, id, Sense::CLICK).on_hover_cursor(CursorIcon::PointingHand);
                response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &label));
                let fill = if response.hovered() { theme::mix(ORANGE, Color32::WHITE, 0.2) } else { ORANGE };
                ui.painter().rect_filled(rect, 0.0, fill);
                text(ui, rect.center(), Align2::CENTER_CENTER, &label, SIZE, PAGE);
                if response.clicked() {
                    clicked = Some(index);
                }
                x = rect.right() + gap;
                continue;
            }
            let hit = Rect::from_min_size(Pos2::new(x, y - 14.0), egui::vec2(width(key, what), 28.0));
            let response = ui.interact(hit, id, Sense::CLICK).on_hover_cursor(CursorIcon::PointingHand);
            response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, *what));
            let drawn = text(ui, Pos2::new(x, y), Align2::LEFT_CENTER, key, SIZE, ORANGE);
            let color = if response.hovered() { GREEN } else { TEXT };
            let word = text(ui, Pos2::new(drawn.right() + 10.0, y), Align2::LEFT_CENTER, what, SIZE, color);
            if response.clicked() {
                clicked = Some(index);
            }
            x = word.right() + gap;
        }
        // "[Esc] back" on the right can be clicked: it presses Escape.
        let escape = right.contains("[Esc]");
        let size = egui::vec2(right.chars().count() as f32 * glyph, 28.0);
        let hit = Rect::from_min_size(Pos2::new(self.full.right() - size.x, y - 14.0), size);
        let hovered = escape && {
            let response = ui.interact(hit, ui.scope_id().with("hint-escape"), Sense::CLICK).on_hover_cursor(CursorIcon::PointingHand);
            response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "back"));
            if response.clicked() {
                ui.ctx().data_mut(|data| data.insert_temp(escape_id(), true));
                ui.ctx().request_repaint();
            }
            response.hovered()
        };
        text(ui, Pos2::new(self.full.right(), y), Align2::RIGHT_CENTER, right, SIZE, if hovered { GREEN } else { DIM });
        clicked
    }
}

fn said_id() -> egui::Id {
    egui::Id::unique("terminal-said")
}

fn escape_id() -> egui::Id {
    egui::Id::unique("terminal-escape-clicked")
}

/// Tell the user why a key did nothing; shown above the keys for a moment.
pub(super) fn say(ui: &Ui, words: &str) {
    let now = ui.input(|i| i.time);
    ui.ctx().data_mut(|data| data.insert_temp(said_id(), (words.to_owned(), now)));
}

/// A key and what it does, inside a screen; can be clicked. Returns where
/// it ended and whether it was clicked.
pub(super) fn key(ui: &Ui, pos: Pos2, key: &str, what: &str, color: Color32) -> (f32, bool) {
    let glyph = SIZE * 0.6;
    let size = egui::vec2((key.chars().count() + what.chars().count()) as f32 * glyph + 10.0, 26.0);
    let hit = Rect::from_min_size(Pos2::new(pos.x, pos.y - 13.0), size);
    let response = ui.interact(hit, ui.scope_id().with(("key", key)), Sense::CLICK).on_hover_cursor(CursorIcon::PointingHand);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, what));
    let drawn = text(ui, pos, Align2::LEFT_CENTER, key, SIZE, ORANGE);
    let end = text(ui, Pos2::new(drawn.right() + 10.0, pos.y), Align2::LEFT_CENTER, what, SIZE, if response.hovered() { GREEN } else { color });
    (end.right(), response.clicked())
}

/// A bordered box, and the room inside it.
pub(super) fn panel(ui: &Ui, rect: Rect) -> Rect {
    ui.painter().rect_stroke(rect, 0.0, Stroke::new(1.0, EDGE), StrokeKind::Inside);
    rect.shrink2(egui::vec2(22.0, 18.0))
}

/// Two boxes side by side; the right one `right` wide, or the given share
/// of the room when that is 1 or less.
pub(super) fn split(body: Rect, right: f32) -> (Rect, Rect) {
    let gap = 18.0;
    let right = if right <= 1.0 { (body.width() - gap) * right } else { right.min(body.width() * 0.5) };
    let cut = body.right() - right;
    (
        Rect::from_min_max(body.min, Pos2::new(cut - gap, body.bottom())),
        Rect::from_min_max(Pos2::new(cut, body.top()), body.max),
    )
}

/// One row of a list: filled green when it is the chosen one. Returns
/// whether it was clicked and the colours for its text and its quiet text.
pub(super) fn row(ui: &Ui, rect: Rect, id: impl std::hash::Hash + std::fmt::Debug, picked: bool, name: &str) -> (egui::Response, Color32, Color32) {
    let hit = rect.expand2(egui::vec2(10.0, 0.0));
    let response = ui.interact(hit, ui.scope_id().with(id), Sense::CLICK).on_hover_cursor(CursorIcon::PointingHand);
    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::RadioButton, true, picked, name));
    if picked {
        ui.painter().rect_filled(hit, 0.0, GREEN);
    } else if response.hovered() {
        ui.painter().rect_filled(hit, 0.0, TRACK);
    }
    let (main, quiet) = if picked { (ON_GREEN, ON_GREEN) } else { (TEXT, DIM) };
    (response, main, quiet)
}

/// Text cut to fit `room`.
pub(super) fn clipped(ui: &Ui, room: Rect, words: &str, size: f32, color: Color32) {
    ui.painter().with_clip_rect(room.intersect(ui.clip_rect())).text(
        Pos2::new(room.left(), room.center().y),
        Align2::LEFT_CENTER,
        words,
        theme::mono(size),
        color,
    );
}

/// Wrapped text from `pos` down, `width` wide. Returns its height.
pub(super) fn wrapped(ui: &Ui, pos: Pos2, width: f32, words: &str, size: f32, color: Color32) -> f32 {
    let galley = ui.painter().layout(words.to_owned(), theme::mono(size), color, width);
    let height = galley.size().y;
    ui.painter().galley(pos, galley, color);
    height
}

/// A bar filled to `fraction`.
pub(super) fn bar(ui: &Ui, rect: Rect, fraction: f32, on_green: bool) {
    let (track, fill) = if on_green { (Color32::from_rgb(0x3E, 0x9A, 0x4A), ON_GREEN) } else { (TRACK, GREEN) };
    ui.painter().rect_filled(rect, 0.0, track);
    let done = Rect::from_min_size(rect.min, egui::vec2(rect.width() * fraction.clamp(0.0, 1.0), rect.height()));
    ui.painter().rect_filled(done, 0.0, fill);
}

/// A bar filled to `fraction` in a colour of its own.
pub(super) fn bar_in(ui: &Ui, rect: Rect, fraction: f32, color: Color32) {
    ui.painter().rect_filled(rect, 0.0, TRACK);
    let done = Rect::from_min_size(rect.min, egui::vec2(rect.width() * fraction.clamp(0.0, 1.0), rect.height()));
    ui.painter().rect_filled(done, 0.0, color);
}

/// Keys belong to the screen only while nothing is being typed into.
pub(super) fn keys_free(ui: &Ui) -> bool {
    // Escape takes the focus off a text field before the screen is drawn,
    // so a field that had it when the last frame ended still counts.
    let had = ui.ctx().data(|data| data.get_temp::<bool>(typing_id())).unwrap_or(false);
    !had && ui.memory(|m| m.focused().is_none())
}

fn typing_id() -> egui::Id {
    egui::Id::unique("terminal-typing")
}

/// Called when a frame ends: remember whether something was being typed into.
pub(super) fn end_frame(ctx: &egui::Context) {
    let typing = ctx.memory(|m| m.focused().is_some());
    ctx.data_mut(|data| data.insert_temp(typing_id(), typing));
}

/// A key pressed with no modifier, taken so nothing else acts on it.
pub(super) fn pressed(ui: &Ui, key: Key) -> bool {
    // A click on "[Esc] back" counts as the key.
    if key == Key::Escape && ui.ctx().data_mut(|data| data.remove_temp::<bool>(escape_id())).unwrap_or(false) {
        return true;
    }
    ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, key))
}

/// Move a list's cursor with j/k, the arrows, Home and End.
pub(super) fn step(ui: &Ui, selected: usize, count: usize) -> usize {
    if count == 0 {
        return 0;
    }
    let down = i32::from(pressed(ui, Key::ArrowDown) | pressed(ui, Key::J));
    let up = i32::from(pressed(ui, Key::ArrowUp) | pressed(ui, Key::K));
    let mut selected = (selected as i32 + down - up).clamp(0, count as i32 - 1) as usize;
    if pressed(ui, Key::Home) {
        selected = 0;
    }
    if pressed(ui, Key::End) {
        selected = count - 1;
    }
    selected
}
