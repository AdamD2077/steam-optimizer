//! A game's achievements in the terminal look: the list with the chosen
//! one's details beside it, and the AI's path through them as a chart.

use std::collections::BTreeMap;

use eframe::egui::{self, Align2, Key, Pos2, Rect, Sense, Stroke, StrokeKind, Ui};

use super::game_page::{count, long_time, order, percent, rarity_word, Show, Sort};
use super::path::{self, Status};
use super::terminal::{self as term, CYAN, DIM, EDGE, GREEN, LABEL, MAGENTA, ON_GREEN, ORANGE, PAGE, RED, SIZE, TEXT, YELLOW};
use super::{theme, App};
use crate::agent::{Difficulty, Route};
use crate::net::Job;
use crate::steam::achievements::{Achievement, Achievements};
use crate::steam::Game;
use crate::{fmt, paths, settings};

const ROW: f32 = 44.0;
const NODE: egui::Vec2 = egui::vec2(300.0, 66.0);
const STEP: egui::Vec2 = egui::vec2(408.0, 88.0);
const LINE: egui::Color32 = egui::Color32::from_rgb(0x3E, 0x7A, 0x48);

/// "cyberpunk-2077" for the line along the top.
pub(super) fn slug(name: &str) -> String {
    let mut out = String::new();
    for c in name.chars() {
        if c.is_alphanumeric() {
            out.extend(c.to_lowercase());
        } else if !out.is_empty() && !out.ends_with('-') {
            out.push('-');
        }
    }
    out.trim_end_matches('-').to_owned()
}

pub fn show(app: &mut App, ui: &mut Ui, appid: u32) {
    let Some(game) = app.library.games.iter().find(|g| g.appid == appid).cloned() else {
        term::text(ui, ui.max_rect().center(), Align2::CENTER_CENTER, "this game is no longer installed", SIZE, DIM);
        if term::pressed(ui, Key::Escape) {
            app.go_back();
        }
        return;
    };
    if game.on_steam() {
        app.fetcher.request(Job::Percentages(appid));
    }
    if game.on_steam() && !game.is_native() {
        app.fetcher.request(Job::ProtonDb(appid));
        app.fetcher.request(Job::AntiCheat(appid));
    }
    app.saved(appid);
    let list = app.info(appid).achievements.clone();
    match &list {
        Some(list) if app.path.on => route(app, ui, &game, list),
        _ => {
            app.path.on = false;
            achievements(app, ui, &game, list.as_ref());
        }
    }
}

/// Switch between the list and the path, by the same rule as the standard
/// look's Create path button.
fn toggle_path(app: &mut App, ui: &Ui, game: &Game) {
    let any_locked = app.info(game.appid).achievements.as_ref().is_some_and(|list| list.unlocked() < list.total());
    if app.path.on || (any_locked && path::unavailable(app).is_none()) {
        path::path_clicked(app, game, ui.ctx());
    }
}

fn achievements(app: &mut App, ui: &mut Ui, game: &Game, list: Option<&Achievements>) {
    let appid = game.appid;
    let info = app.info(appid);
    let mut facts = Vec::new();
    if info.last_played > 0 {
        facts.push(format!("last played {}", fmt::ago(info.last_played, paths::now())));
    }
    if info.minutes > 0 {
        facts.push(long_time(info.minutes));
    }
    if let Some(tier) = info.tier.clone().flatten() {
        facts.push(format!("protondb {tier}"));
    }
    if let Some(found) = &info.anticheat {
        facts.push(if found.works() { "anti-cheat works on linux".to_owned() } else { format!("anti-cheat: {}", found.status.to_lowercase()) });
    }
    let mut screen = term::screen(app, ui, &format!("~/library/{}/achievements", slug(&game.name)), Some(&facts.join(" · ")));
    screen.accent = app.accent(appid);
    let rest = screen.title(ui, &game.name, "");

    let free = term::keys_free(ui);
    let mut play = free && term::pressed(ui, Key::Enter);
    let mut optimize = free && term::pressed(ui, Key::O);
    let back = free && term::pressed(ui, Key::Escape);
    let mut to_path = free && term::pressed(ui, Key::P);
    let mut next_show = free && term::pressed(ui, Key::Tab);
    let mut next_sort = free && term::pressed(ui, Key::S);
    let mut guide = free && term::pressed(ui, Key::G);
    let mut pin = free && term::pressed(ui, Key::I);
    let cancel = free && term::pressed(ui, Key::C);
    let check = free && term::pressed(ui, Key::V);
    let rewrite = free && term::pressed(ui, Key::W);
    let reveal = free && term::pressed(ui, Key::H);
    // Ludusavi is asked by Steam id, which a Heroic game has not.
    let can_back_up = game.on_steam() && app.scan.as_ref().is_some_and(|scan| scan.tools.ludusavi.installed);
    let mut back_up = can_back_up && free && term::pressed(ui, Key::B);

    let Some(list) = list else {
        let words = if game.on_steam() {
            "no achievement data yet. start the game once."
        } else {
            "achievements are read from Steam. Heroic games have none here."
        };
        term::text(ui, term::panel(ui, screen.body).left_top() + egui::vec2(0.0, 12.0), Align2::LEFT_CENTER, words, SIZE, DIM);
        match screen.hints(ui, &[("![Enter]", "play"), ("[O]", "optimize")], "[Esc] back") {
            Some(0) => play = true,
            Some(1) => optimize = true,
            _ => {}
        }
        leave(app, appid, play, optimize, back);
        term::follow(app, screen.crumb, Some(appid));
        return;
    };

    // The bar and the count after the name.
    let (done, total) = (list.unlocked(), list.total());
    let words = if done == total { format!("{done} / {total} · all done") } else { format!("{done} / {total} · {} to go", total - done) };
    let drawn = term::text(ui, Pos2::new(rest.right(), rest.center().y), Align2::RIGHT_CENTER, &words, SIZE, TEXT);
    let bar = Rect::from_min_max(Pos2::new(rest.left() + 24.0, rest.center().y - 6.0), Pos2::new(drawn.left() - 24.0, rest.center().y + 6.0));
    if bar.width() > 40.0 {
        term::bar(ui, bar, list.fraction() * theme::fill_in(ui), false);
    }

    let (show, sort) = (app.game_view.show, app.game_view.sort);
    let mut rows: Vec<&Achievement> = list
        .items
        .iter()
        .filter(|a| match show {
            Show::Locked => !a.unlocked(),
            Show::Unlocked => a.unlocked(),
            Show::All => true,
        })
        .collect();
    rows.sort_by(|a, b| {
        let pinned = |x: &Achievement| app.settings.is_pinned(appid, &x.id);
        let minutes = |x: &Achievement| app.minutes(appid, &x.id);
        pinned(b).cmp(&pinned(a)).then(order(sort, a, b, &minutes))
    });

    // The cursor follows an achievement, not a row number, so it stays put
    // when the order changes.
    let id = egui::Id::unique(("terminal-achievement", appid));
    let chosen = ui.ctx().data(|data| data.get_temp::<String>(id));
    let wanted = app.path.selected().map(str::to_owned).or(chosen);
    let mut selected = wanted.and_then(|wanted| rows.iter().position(|item| item.id == wanted)).unwrap_or(0);
    let before = selected;
    if free {
        selected = term::step(ui, selected, rows.len());
    }

    let (left, right) = term::split(screen.body, 470.0);
    let inner = term::panel(ui, left);
    let heading = match show {
        Show::Locked => "LOCKED",
        Show::Unlocked => "UNLOCKED",
        Show::All => "ALL",
    };
    let head_y = inner.top() + 10.0;
    let drawn = term::text(ui, Pos2::new(inner.left(), head_y), Align2::LEFT_CENTER, heading, SIZE, LABEL);
    term::text(ui, Pos2::new(drawn.right() + 10.0, head_y), Align2::LEFT_CENTER, &format!("[{}] · {}", rows.len(), sort.label().to_lowercase()), SIZE, DIM);
    term::text(ui, Pos2::new(inner.right(), head_y), Align2::RIGHT_CENTER, "time · players", SIZE, DIM);
    if rows.is_empty() {
        let words = match show {
            Show::Locked => "every achievement is unlocked.",
            Show::Unlocked => "nothing unlocked yet.",
            Show::All => "no achievements.",
        };
        term::text(ui, Pos2::new(inner.left(), head_y + 44.0), Align2::LEFT_CENTER, words, SIZE, TEXT);
    }
    let area = Rect::from_min_max(Pos2::new(left.left() + 12.0, inner.top() + 32.0), Pos2::new(left.right() - 12.0, left.bottom() - 8.0));
    let mut list_ui = ui.new_child(egui::UiBuilder::new().max_rect(area));
    egui::ScrollArea::vertical().id_salt(("terminal_achievements", appid)).auto_shrink(false).show(&mut list_ui, |ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        for (index, item) in rows.iter().enumerate() {
            let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), ROW), Sense::hover());
            let rect = rect.shrink2(egui::vec2(10.0, 0.0));
            let picked = index == selected;
            let (response, main, quiet) = term::row(ui, rect, ("achievement", index), picked, &item.name);
            if response.clicked() {
                selected = index;
            }
            if picked && selected != before {
                ui.scroll_to_rect(rect, None);
            }
            if !ui.is_rect_visible(rect) {
                continue;
            }
            let y = rect.center().y;
            if picked {
                term::text(ui, Pos2::new(rect.left(), y), Align2::LEFT_CENTER, ">", SIZE, ON_GREEN);
            }
            let players = item.global_percent.map(percent).unwrap_or_default();
            let rarity = if picked { main } else { item.global_percent.map_or(quiet, rarity_color) };
            term::text(ui, Pos2::new(rect.right(), y), Align2::RIGHT_CENTER, &players, SIZE, rarity);
            let time = if item.unlocked() {
                "done".to_owned()
            } else {
                app.minutes(appid, &item.id).filter(|m| *m > 0).map(path::about).unwrap_or_default()
            };
            let tone = match (picked, item.unlocked()) {
                (true, _) => main,
                (false, true) => GREEN,
                (false, false) => TEXT,
            };
            term::text(ui, Pos2::new(rect.right() - 64.0, y), Align2::RIGHT_CENTER, &time, SIZE, tone);
            let name = if app.settings.is_pinned(appid, &item.id) { format!("* {}", item.name) } else { item.name.clone() };
            let room = Rect::from_min_max(Pos2::new(rect.left() + 22.0, rect.top()), Pos2::new(rect.right() - 150.0, rect.bottom()));
            term::clipped(ui, room, &name, SIZE, if item.unlocked() && !picked { quiet } else { main });
        }
    });

    // The chosen achievement, in full.
    let inner = term::panel(ui, right);
    let item = rows.get(selected).copied();
    if let Some(item) = item {
        ui.ctx().data_mut(|data| data.insert_temp(id, item.id.clone()));
        if selected != before {
            // Moving on closes the guide that was open.
            app.path.select(None);
        }
        let width = inner.width();
        let foot = inner.bottom() - 64.0;
        let mut y = inner.top();
        term::text(ui, Pos2::new(inner.left(), y + 10.0), Align2::LEFT_CENTER, "SELECTED", SIZE, LABEL);
        y += 34.0;
        y += term::wrapped(ui, Pos2::new(inner.left(), y), width, &item.name, 24.0, ORANGE) + 12.0;
        // A hidden one keeps its secret until it is unlocked or asked for.
        let reveal_id = egui::Id::unique(("terminal-reveal", appid, &item.id));
        let mut revealed = ui.ctx().data(|data| data.get_temp::<bool>(reveal_id)).unwrap_or(false);
        if reveal && item.hidden {
            revealed = !revealed;
            ui.ctx().data_mut(|data| data.insert_temp(reveal_id, revealed));
        }
        let secret = item.hidden && !item.unlocked() && !revealed;
        let description = if secret && !item.description.is_empty() {
            "Hidden. [H] reveals what it is."
        } else if !item.description.is_empty() {
            item.description.as_str()
        } else if item.hidden {
            "Hidden until it is unlocked."
        } else {
            ""
        };
        if !description.is_empty() {
            y += term::wrapped(ui, Pos2::new(inner.left(), y), width, description, SIZE, TEXT) + 16.0;
        }
        let mut fact = |ui: &Ui, key: &str, value: String, color| {
            term::text(ui, Pos2::new(inner.left(), y + 10.0), Align2::LEFT_CENTER, key, SIZE, DIM);
            term::text(ui, Pos2::new(inner.left() + 100.0, y + 10.0), Align2::LEFT_CENTER, &value, SIZE, color);
            y += 30.0;
        };
        if let Some(at) = item.unlocked_at {
            fact(ui, "unlocked", fmt::when(at), GREEN);
        } else if let Some(minutes) = app.minutes(appid, &item.id).filter(|m| *m > 0) {
            fact(ui, "time", format!("≈ {}", path::about(minutes)), CYAN);
        }
        if let Some(p) = item.global_percent {
            fact(ui, "players", format!("{} · {}", percent(p), rarity_word(p).to_lowercase()), rarity_color(p));
        }
        if let Some((now, target)) = item.progress.filter(|_| !item.unlocked()) {
            fact(ui, "progress", format!("{} / {}", count(now), count(target)), term::progress_color((now / target.max(1.0)) as f32));
        }
        if app.missable(appid, &item.id) && !item.unlocked() {
            fact(ui, "careful", "can be missed for good".to_owned(), ORANGE);
        }
        if app.settings.is_pinned(appid, &item.id) {
            fact(ui, "pinned", "shown over the game".to_owned(), CYAN);
        }

        // Its AI guide, when one is open.
        if app.path.is_open(&item.id) {
            y += 10.0;
            // The guide scrolls inside its pane: the wheel, or Page Up and Down.
            let view = Rect::from_min_max(Pos2::new(inner.left(), y), Pos2::new(inner.right(), foot - 8.0));
            let scroll_id = egui::Id::unique(("terminal-guide-scroll", appid, &item.id));
            let mut offset = ui.ctx().data(|data| data.get_temp::<f32>(scroll_id)).unwrap_or(0.0);
            if ui.rect_contains_pointer(right) {
                offset -= ui.input(|i| i.smooth_scroll_delta.y);
            }
            if free {
                offset += view.height() * 0.8 * (f32::from(u8::from(term::pressed(ui, Key::PageDown))) - f32::from(u8::from(term::pressed(ui, Key::PageUp))));
            }
            let top = y;
            y -= offset.max(0.0);
            let painter = ui.painter().with_clip_rect(view);
            let mut write = |words: &str, color| {
                let galley = painter.layout(words.to_owned(), theme::mono(SIZE), color, width);
                let height = galley.size().y;
                painter.galley(Pos2::new(inner.left(), y), galley, color);
                y += height + 10.0;
            };
            match path::status(app, appid, Some(&item.id)) {
                Status::Working(line) => {
                    write(&line, ORANGE);
                    write("[C] cancel", DIM);
                    ui.ctx().request_repaint_after(std::time::Duration::from_secs(1));
                }
                Status::Failed(message) => write(&message, RED),
                Status::Idle => {}
            }
            if let Some(guide) = app.saved(appid).guides.get(&item.id).cloned() {
                write("AI GUIDE", MAGENTA);
                if !guide.warning.is_empty() {
                    write(&guide.warning, ORANGE);
                }
                if !guide.summary.is_empty() {
                    write(&guide.summary, TEXT);
                }
                for (number, step) in guide.steps.iter().enumerate() {
                    write(&format!("{}. {step}", number + 1), TEXT);
                }
                let mut facts = vec![guide.difficulty.label().to_owned()];
                if let Some(minutes) = guide.minutes.filter(|m| *m > 0) {
                    facts.insert(0, format!("≈ {}", path::about(minutes)));
                }
                write(&format!("{} · [W] writes it again", facts.join(" · ")), DIM);
                for source in &guide.sources {
                    write(&source.url, CYAN);
                }
            } else if let Some(reason) = path::unavailable(app) {
                write(reason, ORANGE);
            }
            // What the player's own save shows for it.
            write("MY SAVE", LABEL);
            match path::check_status(app, appid, &item.id) {
                Status::Working(line) => {
                    write(&line, ORANGE);
                    ui.ctx().request_repaint_after(std::time::Duration::from_secs(1));
                }
                Status::Failed(message) => write(&message, RED),
                Status::Idle => {}
            }
            match app.saved(appid).checks.get(&item.id).cloned() {
                Some(found) => {
                    if !found.summary.is_empty() {
                        write(&found.summary, TEXT);
                    }
                    for missing in &found.left {
                        let line = if missing.hint.is_empty() { format!("[ ] {}", missing.name) } else { format!("[ ] {} · {}", missing.name, missing.hint) };
                        write(&line, ORANGE);
                    }
                    if !found.have.is_empty() {
                        write(&format!("[x] {}", found.have.join(" · ")), GREEN);
                    }
                    if !found.note.is_empty() {
                        write(&found.note, ORANGE);
                    }
                    let age = crate::savefile::now().saturating_sub(found.checked_at);
                    let when = if age < 60 { "just now".to_owned() } else { format!("{} ago", fmt::span(age)) };
                    write(&format!("{} · checked {when} · [V] checks again", found.save), DIM);
                }
                None => write("[V] has the AI read your save and list what is left. The save is not changed.", DIM),
            }
            // Keep the scroll inside what there is to read.
            let content = y + offset.max(0.0) - top;
            let most = (content - view.height()).max(0.0);
            let offset = offset.clamp(0.0, most);
            ui.ctx().data_mut(|data| data.insert_temp(scroll_id, offset));
            if offset < most {
                let fade = Rect::from_min_max(Pos2::new(view.left(), view.bottom() - 22.0), view.max);
                ui.painter().rect_filled(fade, 0.0, PAGE);
                term::text(ui, fade.left_center(), Align2::LEFT_CENTER, "scroll or [PgDn] for more", SIZE, DIM);
            }
        }

        ui.painter().hline(inner.x_range(), foot, Stroke::new(1.0, EDGE));
        let mut x = inner.left();
        if !item.unlocked() {
            let (end, clicked) = term::key(ui, Pos2::new(x, foot + 22.0), "[G]", "AI guide", DIM);
            guide |= clicked;
            x = end + 24.0;
        }
        let (end, clicked) = term::key(ui, Pos2::new(x, foot + 22.0), "[I]", "pin over the game", DIM);
        pin |= clicked;
        x = end + 24.0;
        if can_back_up {
            let words = match (&app.save_job, &app.save_result) {
                (Some((id, _)), _) if *id == appid => ("backing up saves…".to_owned(), ORANGE),
                (_, Some((id, Ok(done)))) if *id == appid => (format!("saves backed up: {} files, {}", done.files, fmt::size(done.bytes)), GREEN),
                (_, Some((id, Err(error)))) if *id == appid => (format!("saves were not backed up. {error}"), RED),
                _ => ("back up saves".to_owned(), DIM),
            };
            let (_, clicked) = term::key(ui, Pos2::new(x, foot + 22.0), "[B]", &words.0, words.1);
            back_up |= clicked;
        }
        if done < total {
            let offer = if app.saved(appid).route.is_some() { "shows the order to do them in." } else { "builds an order to do them in." };
            let (_, clicked) = term::key(ui, Pos2::new(inner.left(), foot + 50.0), "[P]", offer, DIM);
            to_path |= clicked;
        }
    }

    let filter = match show {
        Show::Locked => "locked / unlocked / all",
        Show::Unlocked => "unlocked / all / locked",
        Show::All => "all / locked / unlocked",
    };
    let has_path = app.saved(appid).route.is_some();
    let keys = [("![Enter]", "play"), ("[P]", if has_path { "path" } else { "create path" }), ("[Tab]", filter), ("[S]", "sort"), ("[O]", "optimize")];
    match screen.hints(ui, &keys, "[Esc] back") {
        Some(0) => play = true,
        Some(1) => to_path = true,
        Some(2) => next_show = true,
        Some(3) => next_sort = true,
        Some(4) => optimize = true,
        _ => {}
    }

    if next_show {
        app.game_view.show = match show {
            Show::Locked => Show::Unlocked,
            Show::Unlocked => Show::All,
            Show::All => Show::Locked,
        };
    }
    if next_sort {
        let at = Sort::ALL.iter().position(|s| *s == sort).unwrap_or(0);
        app.game_view.sort = Sort::ALL[(at + 1) % Sort::ALL.len()];
    }
    if let Some(item) = item {
        let saved = app.saved(appid).guides.contains_key(&item.id);
        if guide && !item.unlocked() {
            if app.path.is_open(&item.id) {
                app.path.select(None);
            } else if let Some(reason) = path::blocked(app).filter(|_| !saved) {
                term::say(ui, reason);
            } else {
                path::open_guide(app, game, &item.id, ui.ctx());
            }
        }
        if rewrite && saved && app.path.is_open(&item.id) {
            match path::blocked(app) {
                Some(reason) => term::say(ui, reason),
                None => path::rewrite_guide(app, game, &item.id, ui.ctx()),
            }
        }
        if pin {
            app.settings.toggle_pin(appid, &item.id);
            settings::save(&app.settings);
        }
    }
    if cancel {
        path::cancel(app);
    }
    if let Some(item) = item.filter(|item| check && app.path.is_open(&item.id)) {
        match path::blocked(app) {
            Some(reason) => term::say(ui, reason),
            None => path::check_save(app, game, &item.id, ui.ctx()),
        }
    }
    if back_up {
        app.start_save_backup(appid, ui.ctx());
    }
    if to_path {
        match path::blocked(app).filter(|_| app.saved(appid).route.is_none()) {
            Some(reason) => term::say(ui, reason),
            None => toggle_path(app, ui, game),
        }
    }
    leave(app, appid, play, optimize, back);
    term::follow(app, screen.crumb, Some(appid));
}

/// How rare an achievement is, as a colour: gold for the rarest.
fn rarity_color(percent: f32) -> egui::Color32 {
    match percent {
        p if p < 5.0 => YELLOW,
        p if p < 20.0 => CYAN,
        p if p < 50.0 => TEXT,
        _ => DIM,
    }
}

fn leave(app: &mut App, appid: u32, play: bool, optimize: bool, back: bool) {
    if play {
        app.play(appid);
    }
    if optimize {
        app.open_tools(appid);
    } else if back {
        app.path.on = false;
        app.go_back();
    }
}

/// The AI's path through the locked achievements, as boxes and lines.
fn route(app: &mut App, ui: &mut Ui, game: &Game, list: &Achievements) {
    let appid = game.appid;
    let route: Option<Route> = app.saved(appid).route.clone();
    let items: BTreeMap<&str, &Achievement> = list.items.iter().map(|item| (item.id.as_str(), item)).collect();
    let next = route.as_ref().and_then(|route| path::next_stop(route, &items)).map(|stop| stop.id.clone());

    let mut facts = Vec::new();
    if let Some(route) = &route {
        let left: Vec<_> = route.stops.iter().filter(|stop| items.get(stop.id.as_str()).is_some_and(|item| !item.unlocked())).collect();
        facts.push(if left.len() == 1 { "1 step left".to_owned() } else { format!("{} steps left", left.len()) });
        let minutes: u32 = left.iter().filter_map(|stop| stop.minutes).sum();
        if minutes > 0 {
            facts.push(format!("≈ {}", path::about(minutes)));
        }
        if let Some(item) = next.as_deref().and_then(|id| items.get(id)) {
            facts.push(format!("next: {}", item.name));
        }
    }
    let mut screen = term::screen(app, ui, &format!("~/library/{}/path", slug(&game.name)), Some(&facts.join(" · ")));
    screen.title(ui, "Achievement path", &format!("{} · {} / {}", game.name, list.unlocked(), list.total()));

    let free = term::keys_free(ui);
    let mut play = free && term::pressed(ui, Key::Enter);
    let mut rebuild = free && term::pressed(ui, Key::R);
    let mut to_list = free && term::pressed(ui, Key::L);
    let mut guide = free && term::pressed(ui, Key::G);
    let mut cancel = free && term::pressed(ui, Key::C);
    let back = free && term::pressed(ui, Key::Escape);
    let mut body = screen.body;
    let working = match path::status(app, appid, None) {
        Status::Working(line) => {
            term::wrapped(ui, body.min + egui::vec2(0.0, 8.0), body.width(), &line, SIZE, ORANGE);
            term::text(ui, body.min + egui::vec2(0.0, 80.0), Align2::LEFT_CENTER, "takes a few minutes.", SIZE, DIM);
            ui.ctx().request_repaint_after(std::time::Duration::from_secs(1));
            true
        }
        Status::Failed(message) => {
            let height = term::wrapped(ui, body.min + egui::vec2(0.0, 8.0), body.width(), &format!("the path was not created: {message}"), SIZE, RED);
            term::text(ui, body.min + egui::vec2(0.0, 30.0 + height), Align2::LEFT_CENTER, "[R] tries again.", SIZE, DIM);
            // The path that is still saved is drawn under the message, not through it.
            body.min.y += height + 56.0;
            false
        }
        Status::Idle => false,
    };
    let mut more = false;
    if let (Some(route), false) = (&route, working) {
        // The plan in two lines, and what the path leaves out.
        let missing = items.values().filter(|item| !item.unlocked() && !route.stops.iter().any(|stop| stop.id == item.id)).count();
        let plan = Rect::from_min_size(body.min, egui::vec2(body.width(), 37.0));
        let painter = ui.painter().with_clip_rect(plan);
        let summary = if missing > 0 { format!("{missing} locked not on this path; [R] rebuild adds them. {}", route.summary) } else { route.summary.clone() };
        let galley = painter.layout(summary, theme::mono(14.0), DIM, plan.width());
        painter.galley(plan.min, galley, DIM);

        let cells = route.layout();
        let place: BTreeMap<&str, (usize, usize)> = route.stops.iter().map(|stop| stop.id.as_str()).zip(cells.iter().copied()).collect();
        let columns = cells.iter().map(|(column, _)| column + 1).max().unwrap_or(1);
        let lines = cells.iter().map(|(_, row)| row + 1).max().unwrap_or(1);
        let size = egui::vec2((columns - 1) as f32 * STEP.x + NODE.x + 4.0, (lines - 1) as f32 * STEP.y + NODE.y + 4.0);

        // The cursor: the selected stop, else the next one to earn.
        let mut selected = app
            .path
            .selected()
            .and_then(|id| route.stops.iter().position(|stop| stop.id == id))
            .or_else(|| next.as_deref().and_then(|id| route.stops.iter().position(|stop| stop.id == id)))
            .unwrap_or(0)
            .min(route.stops.len().saturating_sub(1));
        let before = selected;
        if free && !cells.is_empty() {
            let dx = i32::from(term::pressed(ui, Key::ArrowRight)) - i32::from(term::pressed(ui, Key::ArrowLeft));
            let dy = i32::from(term::pressed(ui, Key::ArrowDown)) - i32::from(term::pressed(ui, Key::ArrowUp));
            let here = (cells[selected].0 as i32, cells[selected].1 as i32);
            let reach = cells
                .iter()
                .enumerate()
                .filter_map(|(index, cell)| {
                    let (x, y) = (cell.0 as i32 - here.0, cell.1 as i32 - here.1);
                    let cost = if dx != 0 && x * dx > 0 {
                        x.abs() + 2 * y.abs()
                    } else if dx == 0 && dy != 0 && y * dy > 0 {
                        y.abs() + 2 * x.abs()
                    } else {
                        return None;
                    };
                    Some((cost, index))
                })
                .min();
            if let Some((_, index)) = reach {
                selected = index;
            }
        }

        let detail = 56.0;
        let chart = Rect::from_min_max(Pos2::new(body.left(), plan.bottom() + 12.0), Pos2::new(body.right(), body.bottom() - detail));
        let mut chart_ui = ui.new_child(egui::UiBuilder::new().max_rect(chart));
        let scrolled = egui::ScrollArea::both().id_salt(("terminal_path", appid)).auto_shrink(false).show(&mut chart_ui, |ui| {
            let (canvas, _) = ui.allocate_exact_size(size, Sense::hover());
            let origin = canvas.min + egui::vec2(2.0, 2.0);
            let rect_of = |(column, row): (usize, usize)| Rect::from_min_size(origin + egui::vec2(column as f32 * STEP.x, row as f32 * STEP.y), NODE);
            let painter = ui.painter().clone();
            let line = |from: Pos2, to: Pos2| painter.line_segment([from, to], Stroke::new(2.0, LINE));
            for (stop, cell) in route.stops.iter().zip(&cells) {
                let to = rect_of(*cell);
                for parent in stop.after.iter().filter_map(|id| place.get(id.as_str())) {
                    let from = rect_of(*parent);
                    let (start, end) = (from.right_center(), to.left_center());
                    let bend = to.left() - 54.0;
                    if parent.1 == cell.1 && cell.0 == parent.0 + 1 {
                        line(start, end);
                    } else if cell.0 == parent.0 + 1 {
                        line(start, Pos2::new(bend, start.y));
                        line(Pos2::new(bend, start.y), Pos2::new(bend, end.y));
                        line(Pos2::new(bend, end.y), end);
                    } else {
                        // Past other boxes: along the gap above the target's row.
                        let out = from.right() + 54.0;
                        let gap = to.top() - (STEP.y - NODE.y) / 2.0;
                        line(start, Pos2::new(out, start.y));
                        line(Pos2::new(out, start.y), Pos2::new(out, gap));
                        line(Pos2::new(out, gap), Pos2::new(bend, gap));
                        line(Pos2::new(bend, gap), Pos2::new(bend, end.y));
                        line(Pos2::new(bend, end.y), end);
                    }
                    term::text(ui, end - egui::vec2(2.0, 0.0), Align2::RIGHT_CENTER, ">", SIZE, GREEN);
                }
            }
            for (index, (stop, cell)) in route.stops.iter().zip(&cells).enumerate() {
                let Some(item) = items.get(stop.id.as_str()) else { continue };
                let rect = rect_of(*cell);
                let response = ui.interact(rect, ui.scope_id().with(("stop", index)), Sense::CLICK).on_hover_cursor(egui::CursorIcon::PointingHand);
                response.widget_info(|| egui::WidgetInfo::selected(egui::Role::RadioButton, true, index == selected, &item.name));
                if response.clicked() {
                    selected = index;
                }
                if index == selected && selected != before {
                    ui.scroll_to_rect(rect.expand(24.0), None);
                }
                if !ui.is_rect_visible(rect) {
                    continue;
                }
                let is_next = next.as_deref() == Some(stop.id.as_str());
                let (fill, main, quiet) = if is_next {
                    (GREEN, PAGE, PAGE)
                } else if item.unlocked() {
                    (PAGE, DIM, DIM)
                } else {
                    (egui::Color32::from_rgb(0x0E, 0x14, 0x0E), TEXT, DIM)
                };
                ui.painter().rect_filled(rect, 0.0, fill);
                let edge = if index == selected { Stroke::new(2.0, ORANGE) } else { Stroke::new(1.0, if is_next { GREEN } else { EDGE }) };
                ui.painter().rect_stroke(rect, 0.0, edge, StrokeKind::Outside);
                let inner = rect.shrink2(egui::vec2(12.0, 5.0));
                let line_at = |n: f32, height: f32| Rect::from_min_size(Pos2::new(inner.left(), inner.top() + n), egui::vec2(inner.width(), height));
                term::clipped(ui, line_at(0.0, 20.0), &format!("{} · {}", index + 1, item.name), SIZE, main);
                let facts = if item.unlocked() {
                    "unlocked".to_owned()
                } else {
                    let mut facts = Vec::new();
                    if let Some(minutes) = stop.minutes.filter(|m| *m > 0) {
                        facts.push(path::about(minutes));
                    }
                    facts.push(stop.difficulty.label().to_owned());
                    if stop.missable {
                        facts.push("can be missed".to_owned());
                    }
                    facts.join(" · ")
                };
                // How hard a stop is shows as a colour; one that can be lost shows red.
                let tone = if is_next || item.unlocked() {
                    main
                } else if stop.missable {
                    RED
                } else {
                    match stop.difficulty {
                        Difficulty::Easy => GREEN,
                        Difficulty::Medium => YELLOW,
                        Difficulty::Hard => RED,
                    }
                };
                term::clipped(ui, line_at(20.0, 18.0), &facts, 13.0, tone);
                let group = if is_next { format!("NEXT · {}", stop.group.to_uppercase()) } else { stop.group.to_uppercase() };
                term::clipped(ui, line_at(38.0, 16.0), &group, 12.0, if is_next || item.unlocked() { quiet } else { LABEL });
            }
        });
        more = scrolled.state.clamped_offset().x + scrolled.inner_rect.width() < scrolled.content_size.x - 1.0;

        // The selected stop in words.
        if let Some((stop, item)) = route.stops.get(selected).and_then(|stop| Some((stop, *items.get(stop.id.as_str())?))) {
            app.path.select(Some(stop.id.clone()));
            let top = chart.bottom() + 10.0;
            let first = Rect::from_min_size(Pos2::new(body.left(), top), egui::vec2(body.width(), 22.0));
            // A hidden one keeps its secret here too.
            let secret = item.hidden && !item.unlocked();
            let words = if item.description.is_empty() || secret { item.name.clone() } else { format!("{} · {}", item.name, item.description) };
            term::clipped(ui, first, &words, SIZE, TEXT);
            term::clipped(ui, first.translate(egui::vec2(0.0, 24.0)), &stop.note, SIZE, DIM);
        }
    } else if route.is_none() && !working {
        let words = path::unavailable(app).unwrap_or("no path yet. [R] asks the AI for one.");
        term::text(ui, body.min + egui::vec2(0.0, 120.0), Align2::LEFT_CENTER, words, SIZE, DIM);
    }

    let keys: &[(&str, &str)] = if working {
        &[("[C]", "cancel"), ("[L]", "back to list")]
    } else {
        &[("![Enter]", "play"), ("[←↑↓→]", "move"), ("[G]", "guide"), ("[R]", "rebuild"), ("[L]", "back to list")]
    };
    let clicked = screen.hints(ui, keys, if more { "more to the right · [Esc] back" } else { "[Esc] back" });
    match (working, clicked) {
        (true, Some(0)) => cancel = true,
        (true, Some(1)) | (false, Some(4)) => to_list = true,
        (false, Some(0)) => play = true,
        (false, Some(2)) => guide = true,
        (false, Some(3)) => rebuild = true,
        _ => {}
    }

    if cancel && working {
        path::cancel(app);
    }
    if rebuild && !working {
        match path::blocked(app) {
            Some(reason) => term::say(ui, reason),
            None => path::rebuild(app, game, ui.ctx()),
        }
    }
    if guide && !working {
        if let Some(id) = app.path.selected().map(str::to_owned) {
            // The guide is read on the list, beside the achievement.
            app.path.on = false;
            app.game_view.show = Show::All;
            path::open_guide(app, game, &id, ui.ctx());
        }
    } else if to_list || back {
        // Escape goes back one step: to the list the path was opened from.
        app.path.on = false;
        app.path.select(None);
    }
    leave(app, appid, play && !working, false, false);
    term::follow(app, screen.crumb, Some(appid));
}
