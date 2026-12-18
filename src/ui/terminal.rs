//! A second test look for Home: the library as a terminal screen. A list
//! of games on the left, the selected game's facts on the right, keys
//! along the bottom, everything in the monospaced font. Switched on in
//! Settings; the other screens stay as they are.

use eframe::egui::{self, Align2, Color32, CursorIcon, Key, Pos2, Rect, Sense, Stroke, StrokeKind, Ui};

use super::{game::GameTab, theme, App, Page};
use crate::{fmt, paths};

pub const PAGE: Color32 = Color32::from_rgb(0x0A, 0x0A, 0x0A);
const GREEN: Color32 = Color32::from_rgb(0x7C, 0xFF, 0x8A);
const ORANGE: Color32 = Color32::from_rgb(0xFF, 0xB4, 0x54);
const TEXT: Color32 = Color32::from_rgb(0xD7, 0xF5, 0xDA);
const DIM: Color32 = Color32::from_rgb(0x7C, 0x91, 0x7F);
const EDGE: Color32 = Color32::from_rgb(0x1F, 0x52, 0x2C);
const TRACK: Color32 = Color32::from_rgb(0x15, 0x30, 0x1B);
const ON_GREEN: Color32 = Color32::from_rgb(0x06, 0x14, 0x09);

const MARGIN: f32 = 36.0;
const ROW: f32 = 46.0;
const SIZE: f32 = 16.0;

fn selected_id() -> egui::Id {
    egui::Id::unique("terminal-selected")
}

/// What the user asked for.
enum Ask {
    Play,
    Optimize,
    Achievements,
    Search,
    Settings,
}

/// Text at a point; returns the rectangle it took.
fn text(ui: &Ui, pos: Pos2, anchor: Align2, text: &str, size: f32, color: Color32) -> Rect {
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

/// The short note at the end of a game's row.
fn note(app: &App, appid: u32) -> String {
    let info = app.info(appid);
    if let Some((fps, _)) = info.last_session {
        return format!("{fps:.0} FPS");
    }
    if app.changes.iter().any(|c| c.appid == appid && c.is_active()) {
        return "Optimized".to_owned();
    }
    match &info.achievements {
        Some(list) if list.unlocked() < list.total() => format!("{} left", list.total() - list.unlocked()),
        _ => String::new(),
    }
}

pub fn show(app: &mut App, ui: &mut Ui) {
    let full = ui.max_rect().shrink(MARGIN);
    let list = order(app);
    let count = list.len();
    let mut ask = None;

    // The top line: where you are, and the machine.
    let top = full.top() + 10.0;
    let name = text(ui, Pos2::new(full.left(), top), Align2::LEFT_CENTER, "steam-optimizer", SIZE, ORANGE);
    text(ui, Pos2::new(name.right() + 10.0, top), Align2::LEFT_CENTER, "~/library", SIZE, TEXT);
    let ai = if app.ai_busy() {
        "AI working"
    } else if app.backends.is_empty() {
        "AI off"
    } else {
        "AI ready"
    };
    let machine = format!("{} · {ai}", app.hardware_summary());
    text(ui, Pos2::new(full.right(), top), Align2::RIGHT_CENTER, &machine, SIZE, DIM);

    // The bottom line: the keys. Each one can be clicked too.
    let bottom = full.bottom() - 10.0;
    let mut x = full.left();
    for (key, what, action) in [
        ("[Enter]", "play", Ask::Play),
        ("[O]", "optimize", Ask::Optimize),
        ("[A]", "achievements", Ask::Achievements),
        ("[/]", "search", Ask::Search),
        ("[S]", "settings", Ask::Settings),
    ] {
        let start = x;
        let drawn = text(ui, Pos2::new(x, bottom), Align2::LEFT_CENTER, key, SIZE, ORANGE);
        let id = ui.scope_id().with(("hint", what));
        let width = drawn.width() + 10.0 + what.len() as f32 * SIZE * 0.6;
        let hit = Rect::from_min_size(Pos2::new(start, bottom - 14.0), egui::vec2(width, 28.0));
        let response = ui.interact(hit, id, Sense::click()).on_hover_cursor(CursorIcon::PointingHand);
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, what));
        let color = if response.hovered() { GREEN } else { TEXT };
        let word = text(ui, Pos2::new(drawn.right() + 10.0, bottom), Align2::LEFT_CENTER, what, SIZE, color);
        if response.clicked() {
            ask = Some(action);
        }
        x = word.right() + 34.0;
    }
    text(ui, Pos2::new(full.right(), bottom), Align2::RIGHT_CENTER, "j/k move", SIZE, DIM);

    let body = Rect::from_min_max(Pos2::new(full.left(), top + 30.0), Pos2::new(full.right(), bottom - 30.0));
    if count == 0 {
        text(ui, body.center(), Align2::CENTER_CENTER, "no games found. install one, then press F5", SIZE, DIM);
        act(app, ask, None);
        return;
    }

    // Keys: only while nothing is being typed into.
    let mut selected = ui.ctx().data(|data| data.get_temp::<usize>(selected_id())).unwrap_or(0).min(count - 1);
    let before = selected;
    if ui.memory(|m| m.focused().is_none()) {
        ui.input_mut(|i| {
            let mut pressed = |key| i.consume_key(egui::Modifiers::NONE, key);
            let down = i32::from(pressed(Key::ArrowDown) | pressed(Key::J));
            let up = i32::from(pressed(Key::ArrowUp) | pressed(Key::K));
            selected = (selected as i32 + down - up).clamp(0, count as i32 - 1) as usize;
            if pressed(Key::Home) {
                selected = 0;
            }
            if pressed(Key::End) {
                selected = count - 1;
            }
            for (key, action) in [
                (Key::Enter, Ask::Play),
                (Key::O, Ask::Optimize),
                (Key::A, Ask::Achievements),
                (Key::Slash, Ask::Search),
                (Key::S, Ask::Settings),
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

    // Left: the list.
    text(ui, left.min + egui::vec2(22.0, 34.0), Align2::LEFT_CENTER, &format!("GAMES [{count}]"), SIZE, DIM);
    let rows = Rect::from_min_max(left.min + egui::vec2(10.0, 60.0), left.max - egui::vec2(10.0, 10.0));
    let mut list_ui = ui.new_child(egui::UiBuilder::new().max_rect(rows));
    egui::ScrollArea::vertical().id_salt("terminal_games").auto_shrink(false).show(&mut list_ui, |ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        for (position, game_no) in list.iter().enumerate() {
            let game = &app.library.games[*game_no];
            let (rect, response) = ui.allocate_exact_size(egui::vec2(ui.available_width(), ROW), Sense::click());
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
            let picked = position == selected;
            if picked {
                ui.painter().rect_filled(rect, 0.0, GREEN);
            } else if response.hovered() {
                ui.painter().rect_filled(rect, 0.0, TRACK);
            }
            let (number, name, dim) = if picked { (ON_GREEN, ON_GREEN, ON_GREEN) } else { (DIM, TEXT, DIM) };
            let y = rect.center().y;
            let mut x = rect.left() + 12.0;
            if picked {
                x = text(ui, Pos2::new(x, y), Align2::LEFT_CENTER, ">", SIZE, ON_GREEN).right() + 12.0;
            } else {
                x += 14.0;
            }
            let drawn = text(ui, Pos2::new(x, y), Align2::LEFT_CENTER, &format!("{:02}", position + 1), SIZE, number);
            let end = text(ui, Pos2::new(rect.right() - 12.0, y), Align2::RIGHT_CENTER, &note(app, game.appid), SIZE, dim);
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
    let info = app.info(game.appid);
    let inner = right.shrink2(egui::vec2(32.0, 28.0));
    let size = match game.name.chars().count() {
        0..=18 => 46.0,
        19..=28 => 34.0,
        _ => 26.0,
    };
    ui.painter().with_clip_rect(inner).text(inner.min + egui::vec2(0.0, 6.0), Align2::LEFT_TOP, &game.name, theme::mono(size), ORANGE);
    let optimized = app.changes.iter().any(|c| c.appid == game.appid && c.is_active());
    let status = if info.proposal_waiting {
        ("proposal ready", ORANGE)
    } else if optimized {
        ("optimized", GREEN)
    } else {
        ("not optimized", DIM)
    };
    let facts: [(&str, String, Color32); 6] = [
        ("last_played", if info.last_played == 0 { "never".to_owned() } else { fmt::ago(info.last_played, paths::now()) }, TEXT),
        ("playtime", if info.minutes == 0 { "none".to_owned() } else { format!("{} h", (info.minutes as f64 / 60.0).round()) }, TEXT),
        ("last_session", info.last_session.map_or("none".to_owned(), |(fps, _)| format!("{fps:.0} FPS")), TEXT),
        (
            "achievements",
            info.achievements.as_ref().map_or("none".to_owned(), |list| format!("{} / {}", list.unlocked(), list.total())),
            TEXT,
        ),
        (
            "protondb",
            if game.is_native() {
                "native".to_owned()
            } else {
                info.tier.clone().flatten().unwrap_or_else(|| "unknown".to_owned())
            },
            TEXT,
        ),
        ("status", status.0.to_owned(), status.1),
    ];
    let mut y = inner.top() + size + 44.0;
    for (key, value, color) in &facts {
        text(ui, Pos2::new(inner.left(), y), Align2::LEFT_CENTER, key, SIZE, DIM);
        text(ui, Pos2::new(inner.left() + 178.0, y), Align2::LEFT_CENTER, value, SIZE, *color);
        y += 34.0;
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
        text(ui, Pos2::new(inner.left(), y), Align2::LEFT_CENTER, "CLOSEST TO 100%", SIZE, DIM);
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
            ui.painter().rect_filled(done, 0.0, GREEN);
            y += 50.0;
        }
    }

    act(app, ask, Some(game.appid));
}

fn act(app: &mut App, ask: Option<Ask>, appid: Option<u32>) {
    match (ask, appid) {
        (Some(Ask::Settings), _) => app.page = Page::Settings,
        (Some(Ask::Search), _) => {
            app.page = Page::Library;
            app.focus_search = true;
        }
        (Some(Ask::Play), Some(appid)) => app.play(appid),
        (Some(Ask::Optimize), Some(appid)) => app.open_tools(appid, GameTab::Optimize),
        (Some(Ask::Achievements), Some(appid)) => app.open_game(appid),
        _ => {}
    }
}
