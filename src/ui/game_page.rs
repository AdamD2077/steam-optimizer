//! A game's page: the library down the left, then the banner, Play and
//! Optimize, and the game's achievements.

use eframe::egui::{
    self, text::LayoutJob, text::TextWrapping, Align, Align2, Color32, CornerRadius, CursorIcon,
    Key, Layout, Modifiers, Pos2, Rect, RichText, Sense, Shape, Stroke, StrokeKind, Ui,
};

use super::home::{big_button, crop, gradient};
use super::{game::GameTab, library, path, theme, App};
use crate::fmt;
use crate::net::Job;
use crate::paths;
use crate::settings;
use crate::steam::achievements::Achievement;
use crate::steam::Game;

const PAD: f32 = 40.0;
const ROW_HEIGHT: f32 = 76.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum Show {
    #[default]
    Locked,
    Unlocked,
    All,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum Sort {
    /// Furthest along first.
    #[default]
    Closest,
    /// Held by the most players first.
    Easiest,
    /// Held by the fewest players first.
    Rarest,
    /// A to Z.
    Name,
    /// Most recently unlocked first.
    Newest,
    /// Least play time still needed first, by the AI's estimate.
    Shortest,
    /// Most play time still needed first.
    Longest,
}

/// Order of the game list down the left.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum ListSort {
    #[default]
    Name,
    /// Most recently played first.
    Recent,
    /// Highest achievement completion first.
    Completion,
    /// Most hours first.
    PlayTime,
}

impl ListSort {
    const ALL: [ListSort; 4] =
        [ListSort::Name, ListSort::Recent, ListSort::Completion, ListSort::PlayTime];

    fn label(self) -> &'static str {
        match self {
            ListSort::Name => "Name",
            ListSort::Recent => "Recently played",
            ListSort::Completion => "Completion",
            ListSort::PlayTime => "Play time",
        }
    }
}

impl Sort {
    pub(super) const ALL: [Sort; 7] = [
        Sort::Closest,
        Sort::Easiest,
        Sort::Shortest,
        Sort::Longest,
        Sort::Rarest,
        Sort::Name,
        Sort::Newest,
    ];

    pub(super) fn label(self) -> &'static str {
        match self {
            Sort::Closest => "Closest to finish",
            Sort::Easiest => "Easiest first",
            Sort::Rarest => "Rarest first",
            Sort::Name => "Name",
            Sort::Newest => "Newest unlock",
            Sort::Shortest => "Shortest first",
            Sort::Longest => "Longest first",
        }
    }
}

#[derive(Default)]
pub struct State {
    pub(super) show: Show,
    pub(super) sort: Sort,
    list_sort: ListSort,
    search: String,
    focus_search: bool,
    /// Scroll the selected game into view in the list.
    reveal: bool,
}

/// Order for the list: pinned first, then by the chosen sort. `minutes` is
/// the AI's estimate of the play time an achievement still needs.
pub(super) fn order(
    sort: Sort,
    a: &Achievement,
    b: &Achievement,
    minutes: &dyn Fn(&Achievement) -> Option<u32>,
) -> std::cmp::Ordering {
    let percent = |x: &Achievement| x.global_percent.unwrap_or(-1.0);
    match sort {
        Sort::Closest => b
            .fraction()
            .total_cmp(&a.fraction())
            .then(percent(b).total_cmp(&percent(a))),
        Sort::Easiest => percent(b).total_cmp(&percent(a)),
        // Unknown figures go last here too.
        Sort::Rarest => match (a.global_percent, b.global_percent) {
            (Some(x), Some(y)) => x.total_cmp(&y),
            (x, y) => y.is_some().cmp(&x.is_some()),
        },
        Sort::Name => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
        // Locked ones have no time and follow, closest first.
        Sort::Newest => b
            .unlocked_at
            .cmp(&a.unlocked_at)
            .then(b.fraction().total_cmp(&a.fraction())),
        // Ones without an estimate go last either way, closest first.
        Sort::Shortest | Sort::Longest => match (minutes(a), minutes(b)) {
            (Some(x), Some(y)) if sort == Sort::Shortest => x.cmp(&y),
            (Some(x), Some(y)) => y.cmp(&x),
            (None, None) => b.fraction().total_cmp(&a.fraction()),
            (x, y) => y.is_some().cmp(&x.is_some()),
        },
    }
}

pub fn show(app: &mut App, ui: &mut Ui, appid: u32) {
    let Some(game) = app.library.games.iter().find(|g| g.appid == appid).cloned() else {
        ui.label("This game is no longer installed.");
        return;
    };
    if game.on_steam() {
        app.fetcher.request(Job::Percentages(appid));
    }
    if game.on_steam() && !game.is_native() {
        app.fetcher.request(Job::ProtonDb(appid));
        app.fetcher.request(Job::AntiCheat(appid));
    }

    let mut next = keys(app, ui, &game);
    egui::Panel::left("game_list")
        .frame(egui::Frame::new().fill(theme::PANEL).inner_margin(egui::Margin::symmetric(12, 16)))
        .exact_size(272.0)
        .resizable(false)
        .show_separator_line(false)
        .show(ui, |ui| {
            if let Some(action) = side_list(app, ui, appid) {
                next = Some(action);
            }
        });

    egui::ScrollArea::vertical()
        .id_salt(("game_page", appid))
        .auto_shrink(false)
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            banner(app, ui, &game);
            if let Some(action) = action_bar(app, ui, &game) {
                next = Some(action);
            }
            achievements(app, ui, &game);
        });
    app.game_view.reveal = false;

    match next {
        Some(Action::Play) => app.play(appid),
        Some(Action::Optimize) => app.open_tools(appid, GameTab::Optimize),
        Some(Action::Saves) => app.start_save_backup(appid, ui.ctx()),
        Some(Action::Open(other)) => {
            app.open_game(other);
            app.game_view.reveal = true;
        }
        Some(Action::Back) => app.go_back(),
        Some(Action::Path) => {
            // The same rule as the Create path button.
            let any_locked = app
                .info(appid)
                .achievements
                .as_ref()
                .is_some_and(|list| list.unlocked() < list.total());
            if app.path.on || (any_locked && path::unavailable(app).is_none()) {
                app.saved(appid);
                path::path_clicked(app, &game, ui.ctx());
            }
        }
        None => {}
    }
}

enum Action {
    Play,
    Optimize,
    /// Back up the game's saves with Ludusavi.
    Saves,
    Open(u32),
    Back,
    /// Switch between the list and the path view.
    Path,
}

/// Indices of the games matching the list's search box.
fn listed(app: &App) -> Vec<usize> {
    let games = &app.library.games;
    let mut list = library::filter(games, &app.game_view.search);
    // The library is already in name order; the sorts below are stable,
    // so ties stay in name order.
    let info = |i: &usize| app.info(games[*i].appid);
    match app.game_view.list_sort {
        ListSort::Name => {}
        ListSort::Recent => list.sort_by_key(|i| std::cmp::Reverse(info(i).last_played)),
        ListSort::PlayTime => list.sort_by_key(|i| std::cmp::Reverse(info(i).minutes)),
        ListSort::Completion => list.sort_by(|a, b| {
            let done = |i: &usize| info(i).achievements.as_ref().map_or(-1.0, |x| x.fraction());
            done(b).total_cmp(&done(a))
        }),
    }
    list
}

fn keys(app: &mut App, ui: &mut Ui, game: &Game) -> Option<Action> {
    if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
        // Escape first leaves the search box, then the page.
        if ui.memory(|m| m.focused().is_some()) {
            ui.memory_mut(|m| {
                if let Some(id) = m.focused() {
                    m.surrender_focus(id);
                }
            });
            return None;
        }
        return Some(Action::Back);
    }
    if ui.memory(|m| m.focused().is_some()) {
        return None;
    }
    let (step, enter, optimize, slash, path) = ui.input_mut(|i| {
        let mut key = |k| i.consume_key(Modifiers::NONE, k);
        (
            i32::from(key(Key::ArrowDown)) - i32::from(key(Key::ArrowUp)),
            key(Key::Enter),
            key(Key::O),
            key(Key::Slash),
            key(Key::P),
        )
    });
    if path {
        return Some(Action::Path);
    }
    if slash {
        app.game_view.focus_search = true;
    }
    if enter {
        return Some(Action::Play);
    }
    if optimize {
        return Some(Action::Optimize);
    }
    if step != 0 {
        let list = listed(app);
        let games = &app.library.games;
        let here = list.iter().position(|i| games[*i].appid == game.appid);
        let target = match here {
            Some(at) => (at as i32 + step).clamp(0, list.len() as i32 - 1) as usize,
            None => 0,
        };
        return list.get(target).map(|i| Action::Open(games[*i].appid));
    }
    None
}

/// The searchable list of installed games.
fn side_list(app: &mut App, ui: &mut Ui, current: u32) -> Option<Action> {
    let mut action = None;
    ui.spacing_mut().item_spacing.y = 12.0;
    let back = ui
        .add(
            egui::Button::new(RichText::new("⬅  Home").color(theme::MUTED))
                .frame(false)
                .min_size(egui::vec2(0.0, 36.0)),
        )
        .on_hover_text("Escape");
    if back.clicked() {
        action = Some(Action::Back);
    }
    let search = ui.add(
        egui::TextEdit::singleline(&mut app.game_view.search)
            .hint_text("Search library")
            .desired_width(f32::INFINITY)
            .margin(egui::Margin::symmetric(14, 12))
            .background_color(theme::ROW_HOVER),
    );
    if std::mem::take(&mut app.game_view.focus_search) {
        search.request_focus();
    }
    let list = listed(app);
    ui.horizontal(|ui| {
        ui.add_space(12.0);
        let caption = format!("INSTALLED · {}", list.len());
        ui.label(RichText::new(caption).font(theme::mono(12.0)).color(theme::MUTED));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let sort = &mut app.game_view.list_sort;
            egui::ComboBox::from_id_salt("game_list_sort")
                .selected_text(RichText::new(sort.label()).size(12.5))
                .width(118.0)
                .show_ui(ui, |ui| {
                    for option in ListSort::ALL {
                        if ui.selectable_value(sort, option, option.label()).changed() {
                            app.game_view.reveal = true;
                        }
                    }
                })
                .response
                .on_hover_text("Sort the list");
        });
    });

    egui::ScrollArea::vertical().id_salt("games").auto_shrink(false).show(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 2.0;
        for index in list {
            let game = &app.library.games[index];
            let selected = game.appid == current;
            let (rect, response) =
                ui.allocate_exact_size(egui::vec2(ui.available_width(), 52.0), Sense::click());
            let response = response.on_hover_cursor(CursorIcon::PointingHand);
            if selected && app.game_view.reveal {
                response.scroll_to_me(None);
            }
            if response.clicked() {
                action = Some(Action::Open(game.appid));
            }
            if !ui.is_rect_visible(rect) {
                continue;
            }
            let fill = if selected {
                Some(theme::RAISED)
            } else if response.hovered() {
                Some(theme::ROW_HOVER)
            } else {
                None
            };
            if let Some(fill) = fill {
                ui.painter().rect_filled(rect, CornerRadius::same(10), fill);
            }
            let thumb = Rect::from_min_size(rect.left_center() + egui::vec2(12.0, -16.0), egui::vec2(32.0, 32.0));
            ui.painter().rect_filled(thumb, CornerRadius::same(6), app.tint(game.appid));
            if let Some(cover) = game.cover.as_ref().filter(|c| c.portrait) {
                egui::Image::from_uri(format!("file://{}", cover.path.display()))
                    .uv(crop(2.0 / 3.0, 1.0))
                    .corner_radius(CornerRadius::same(6))
                    .show_loading_spinner(false)
                    .paint_at(ui, thumb);
            }
            let note = app
                .info(game.appid)
                .achievements
                .as_ref()
                .map_or(String::new(), |a| format!("{:.0}%", a.fraction() * 100.0));
            let note = ui.painter().text(
                rect.right_center() - egui::vec2(12.0, 0.0),
                Align2::RIGHT_CENTER,
                note,
                theme::mono(12.0),
                theme::MUTED,
            );
            let font = if selected { theme::semibold(14.5) } else { theme::body(14.5) };
            let left = thumb.right() + 12.0;
            let name = one_line(ui, &game.name, font, theme::TEXT, note.left() - 8.0 - left);
            let pos = Pos2::new(left, rect.center().y - name.size().y / 2.0);
            ui.painter().galley(pos, name, theme::TEXT);
        }
    });
    action
}

/// Text cut to one line of at most `width`, ending in "…" if cut.
pub(super) fn one_line(ui: &Ui, text: &str, font: egui::FontId, color: Color32, width: f32) -> std::sync::Arc<egui::Galley> {
    let mut job = LayoutJob::simple_singleline(text.to_owned(), font, color);
    job.wrap = TextWrapping::truncate_at_width(width.max(10.0));
    ui.painter().layout_job(job)
}

fn banner(app: &App, ui: &mut Ui, game: &Game) {
    let info = app.info(game.appid);
    // Deepened, so the title reads on any artwork.
    let tint = super::home::hero_tint(app.tint(game.appid));
    let width = ui.available_width();
    let height = (ui.ctx().content_rect().height() * 0.30).clamp(200.0, 300.0);
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, height), Sense::hover());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 0.0, tint);
    let picture = info
        .artwork
        .hero
        .as_ref()
        .map(|p| (p, 1920.0 / 620.0))
        .or(info.artwork.header.as_ref().map(|p| (p, 460.0 / 215.0)));
    if let Some((path, aspect)) = picture {
        egui::Image::from_uri(format!("file://{}", path.display()))
            .uv(crop(aspect, width / height))
            .show_loading_spinner(false)
            .paint_at(ui, rect);
        // The game's colour over the left and the bottom, so the title reads.
        let solid = Color32::from_rgba_unmultiplied(tint.r(), tint.g(), tint.b(), 235);
        let clear = Color32::from_rgba_unmultiplied(tint.r(), tint.g(), tint.b(), 0);
        let left = Rect::from_min_max(rect.min, Pos2::new(rect.left() + width * 0.6, rect.bottom()));
        gradient(&painter, left, [solid, clear, clear, solid]);
        let low = Rect::from_min_max(Pos2::new(rect.left(), rect.bottom() - height * 0.5), rect.max);
        gradient(&painter, low, [clear, clear, solid, solid]);
    }
    let size = match game.name.chars().count() {
        0..=16 => 64.0,
        17..=26 => 50.0,
        _ => 40.0,
    } * (width / 900.0).clamp(0.6, 1.0);
    let title = painter.layout(
        game.name.clone(),
        theme::title_font(size),
        theme::TEXT,
        width - PAD * 2.0,
    );
    let pos = Pos2::new(rect.left() + PAD, rect.bottom() - 28.0 - title.size().y);
    painter.galley(pos, title, theme::TEXT);
}

fn action_bar(app: &mut App, ui: &mut Ui, game: &Game) -> Option<Action> {
    let mut action = None;
    let running = app.is_running(game.appid);
    let info = app.info(game.appid);
    let failed = match &app.launch {
        Some((id, Err(error))) if *id == game.appid => Some(error.clone()),
        _ => None,
    };
    egui::Frame::new()
        .fill(theme::PANEL)
        .inner_margin(egui::Margin::symmetric(PAD as i8, 20))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = egui::vec2(12.0, 12.0);
                let label = if running { "Running" } else { "Play" };
                if big_button(ui, label, theme::ACCENT, theme::ON_ACCENT, 56.0, 56.0, 17.0)
                    .on_hover_text("Enter")
                    .clicked()
                {
                    action = Some(Action::Play);
                }
                let optimize = big_button(ui, "Optimize", theme::RAISED, theme::TEXT, 56.0, 30.0, 15.0)
                    .on_hover_text("O");
                if info.proposal_waiting {
                    // The AI has something to review.
                    let dot = optimize.rect.right_top() + egui::vec2(-12.0, 12.0);
                    ui.painter().circle_filled(dot, 4.0, theme::AMBER);
                }
                if optimize.clicked() {
                    action = Some(Action::Optimize);
                }
                // Ludusavi is asked by Steam id, which a Heroic game has not.
                if game.on_steam() && app.scan.as_ref().is_some_and(|scan| scan.tools.ludusavi.installed) {
                    if app.save_job.as_ref().is_some_and(|(id, _)| *id == game.appid) {
                        ui.spinner();
                    } else if big_button(ui, "Back up saves", theme::PANEL, theme::MUTED, 56.0, 22.0, 14.0)
                        .on_hover_text("Ludusavi copies this game's saves to its backup folder")
                        .clicked()
                    {
                        action = Some(Action::Saves);
                    }
                }
                ui.add_space(20.0);
                let played = if info.last_played == 0 {
                    "Never".to_owned()
                } else {
                    capitalize(&fmt::ago(info.last_played, paths::now()))
                };
                fact(ui, "Last played", &played, theme::TEXT);
                fact(ui, "Play time", &if info.minutes == 0 { "None".to_owned() } else { long_time(info.minutes) }, theme::TEXT);
                if let Some(entry) = &game.heroic {
                    fact(ui, "Store", &format!("{} · Heroic", entry.store.label()), theme::TEXT);
                }
                if game.is_native() {
                    fact(ui, "Runs", "Native Linux", theme::TEXT);
                } else if let Some(Some(tier)) = &info.tier {
                    fact(ui, "ProtonDB", &capitalize(tier), theme::TEXT);
                }
                if let Some(found) = &info.anticheat {
                    let color = match found.status.as_str() {
                        "Supported" | "Running" => theme::GREEN,
                        "Planned" => theme::AMBER,
                        _ => theme::RED,
                    };
                    let word = if found.works() { "Works on Linux" } else { found.status.as_str() };
                    let label = match found.systems.first() {
                        Some(system) => format!("Anti-cheat · {system}"),
                        None => "Anti-cheat".to_owned(),
                    };
                    fact(ui, &label, word, color);
                }
            });
            match app.save_result.as_ref().filter(|(id, _)| *id == game.appid) {
                Some((_, Ok(done))) => {
                    ui.add_space(10.0);
                    let text = format!("Saves backed up: {} files, {}", done.files, fmt::size(done.bytes));
                    ui.colored_label(theme::GREEN, text).on_hover_text(&done.title);
                }
                Some((_, Err(error))) => {
                    ui.add_space(10.0);
                    ui.colored_label(theme::RED, format!("Saves were not backed up. {error}"));
                }
                None => {}
            }
            if let Some(error) = failed {
                ui.add_space(10.0);
                ui.colored_label(theme::RED, format!("Could not start the game: {error}"));
            }
        });
    action
}

fn capitalize(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map_or(String::new(), |c| c.to_uppercase().chain(chars).collect())
}

/// "45 minutes", "31 hours".
pub(super) fn long_time(minutes: u64) -> String {
    match minutes {
        1 => "1 minute".to_owned(),
        0..60 => format!("{minutes} minutes"),
        60..90 => "1 hour".to_owned(),
        _ => format!("{} hours", (minutes + 30) / 60),
    }
}

/// A small label over its value, as one block.
fn fact(ui: &mut Ui, label: &str, value: &str, color: Color32) {
    let painter = ui.painter();
    let label = painter.layout_no_wrap(label.to_owned(), theme::body(12.0), theme::MUTED);
    let value = painter.layout_no_wrap(value.to_owned(), theme::semibold(14.5), color);
    let size = egui::vec2(label.size().x.max(value.size().x) + 20.0, 56.0);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let top = rect.center().y - (label.size().y + 4.0 + value.size().y) / 2.0;
    let value_pos = Pos2::new(rect.left(), top + label.size().y + 4.0);
    ui.painter().galley(Pos2::new(rect.left(), top), label, theme::MUTED);
    ui.painter().galley(value_pos, value, color);
}

fn achievements(app: &mut App, ui: &mut Ui, game: &Game) {
    let appid = game.appid;
    egui::Frame::new()
        .inner_margin(egui::Margin { left: PAD as i8, right: PAD as i8, top: 32, bottom: 40 })
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            let Some(list) = app.info(appid).achievements.clone() else {
                ui.label(RichText::new("Achievements").font(theme::title_font(32.0)).color(theme::TEXT));
                ui.add_space(8.0);
                ui.label(
                    RichText::new(if game.on_steam() {
                        "No achievement data yet. Start the game once."
                    } else {
                        "Achievements are read from Steam. Heroic games have none here."
                    })
                    .color(theme::MUTED),
                );
                return;
            };

            app.saved(appid);
            summary(app, ui, list.unlocked(), list.total());
            ui.add_space(20.0);
            if tools(app, ui, list.unlocked() < list.total()) {
                path::path_clicked(app, game, ui.ctx());
            }
            ui.add_space(20.0);
            if app.path.on {
                path::view(app, ui, game, &list);
                return;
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
            if rows.is_empty() {
                let text = match show {
                    Show::Locked => "Every achievement is unlocked.",
                    Show::Unlocked => "Nothing unlocked yet.",
                    Show::All => "No achievements.",
                };
                ui.label(RichText::new(text).color(theme::MUTED));
            }
            for (index, item) in rows.into_iter().enumerate() {
                match theme::entering(ui, index, |ui| row(app, ui, appid, item)) {
                    Click::Pin => {
                        app.settings.toggle_pin(appid, &item.id);
                        settings::save(&app.settings);
                    }
                    Click::Guide => path::guide_clicked(app, game, &item.id, ui.ctx()),
                    Click::None => {}
                }
                if app.path.is_open(&item.id) {
                    ui.add_space(4.0);
                    path::guide_panel(app, ui, game, item);
                }
                ui.add_space(10.0);
            }
        });
}

/// The ring, "Achievements · X of Y" and the Locked / Unlocked / All switch.
fn summary(app: &mut App, ui: &mut Ui, unlocked: usize, total: usize) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 24.0;
        let fraction = if total == 0 { 0.0 } else { unlocked as f32 / total as f32 };
        ring(ui, fraction * theme::fill_in(ui));
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 6.0;
            ui.add_space(14.0);
            let title = format!("Achievements · {unlocked} of {total}");
            ui.label(RichText::new(title).font(theme::title_font(30.0)).color(theme::TEXT));
            let left = total - unlocked;
            let rest = match left {
                0 => "All done".to_owned(),
                _ => format!("{left} to go"),
            };
            ui.label(RichText::new(rest).color(theme::MUTED));
        });
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            switch(ui, &mut app.game_view.show);
        });
    });
}

/// The Locked / Unlocked / All switch, as one block.
fn switch(ui: &mut Ui, show: &mut Show) {
    let options = [(Show::Locked, "Locked"), (Show::Unlocked, "Unlocked"), (Show::All, "All")];
    let widths: Vec<f32> = options
        .iter()
        .map(|(_, label)| {
            let galley = ui.painter().layout_no_wrap((*label).to_owned(), theme::semibold(14.5), theme::TEXT);
            galley.size().x + 36.0
        })
        .collect();
    let size = egui::vec2(widths.iter().sum::<f32>() + 8.0, 48.0);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    ui.painter().rect_filled(rect, CornerRadius::same(12), theme::PANEL);
    let mut left = rect.left() + 4.0;
    for ((value, label), width) in options.into_iter().zip(widths) {
        let part = Rect::from_min_size(Pos2::new(left, rect.top() + 4.0), egui::vec2(width, 40.0));
        left += width;
        let selected = *show == value;
        let response = ui
            .interact(part, ui.scope_id().with(("show", label)), Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand);
        if selected {
            ui.painter().rect_filled(part, CornerRadius::same(9), theme::LINE);
        } else if response.hovered() {
            ui.painter().rect_filled(part, CornerRadius::same(9), theme::ROW_HOVER);
        }
        let (font, color) = if selected {
            (theme::semibold(14.5), theme::TEXT)
        } else {
            (theme::body(14.5), theme::MUTED)
        };
        ui.painter().text(part.center(), Align2::CENTER_CENTER, label, font, color);
        if response.clicked() {
            *show = value;
        }
    }
}

fn ring(ui: &mut Ui, fraction: f32) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(88.0, 88.0), Sense::hover());
    let (center, radius) = (rect.center(), 36.0);
    let painter = ui.painter();
    painter.circle_stroke(center, radius, Stroke::new(8.0, theme::LINE));
    if fraction > 0.0 {
        // An arc from twelve o'clock, clockwise.
        let steps = (fraction * 96.0).ceil().max(2.0) as usize;
        let points: Vec<Pos2> = (0..=steps)
            .map(|i| {
                let angle = std::f32::consts::TAU * fraction * i as f32 / steps as f32
                    - std::f32::consts::FRAC_PI_2;
                center + radius * egui::vec2(angle.cos(), angle.sin())
            })
            .collect();
        for end in [points[0], points[steps]] {
            painter.circle_filled(end, 4.0, theme::ACCENT);
        }
        painter.add(Shape::line(points, Stroke::new(8.0, theme::ACCENT)));
    }
    painter.text(
        center,
        Align2::CENTER_CENTER,
        format!("{:.0}%", fraction * 100.0),
        theme::mono(17.0),
        theme::TEXT,
    );
}

/// The small tools row under the summary.
fn tools(app: &mut App, ui: &mut Ui, any_locked: bool) -> bool {
    let mut path_clicked = false;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 12.0;
        let on = app.path.on;
        // A way back is not the main thing on the screen: no accent.
        let (fill, color) = (theme::RAISED, theme::TEXT);
        let label = if on { "Back to list" } else { "Create path" };
        let can = on || (any_locked && path::unavailable(app).is_none());
        let button = egui::Button::new(RichText::new(label).font(theme::semibold(14.0)).color(color))
            .fill(fill)
            .min_size(egui::vec2(0.0, 32.0));
        // With nothing left to earn there is no path to make.
        if on || any_locked {
            path_clicked = ui
                .add_enabled(can, button)
                .on_hover_text(
                    "The AI puts the locked achievements in the order to earn them: ones from \
                     the same area together, hard ones last. Press again to return to the list.",
                )
                .on_disabled_hover_text(path::unavailable(app).unwrap_or_default())
                .clicked();
        }
        if on {
            return;
        }
        let sort = &mut app.game_view.sort;
        egui::ComboBox::from_id_salt("achievement_sort")
            .selected_text(format!("Sort: {}", sort.label()))
            .width(210.0)
            .show_ui(ui, |ui| {
                for option in Sort::ALL {
                    ui.selectable_value(sort, option, option.label());
                }
            });
    });
    path_clicked
}

/// What was clicked on an achievement's row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Click {
    None,
    Pin,
    Guide,
}

/// An achievement's picture: Steam's grey version while locked.
pub(super) fn icon(app: &mut App, ui: &Ui, appid: u32, item: &Achievement, rect: Rect) {
    let unlocked = item.unlocked();
    ui.painter().rect_filled(rect, CornerRadius::same(8), theme::RAISED);
    let file = if unlocked || item.icon_gray.is_empty() { &item.icon } else { &item.icon_gray };
    if file.is_empty() {
        return;
    }
    let key = (appid, file.clone());
    match app.icons.get(&key) {
        Some(path) => {
            let tint = if unlocked || !item.icon_gray.is_empty() {
                Color32::WHITE
            } else {
                Color32::from_gray(110)
            };
            egui::Image::from_uri(format!("file://{}", path.display()))
                .corner_radius(CornerRadius::same(8))
                .tint(tint)
                .show_loading_spinner(false)
                .paint_at(ui, rect);
        }
        None => app.fetcher.request(Job::Icon { appid, name: key.1 }),
    }
}

/// A small button painted inside a row. Returns its rectangle and response.
fn chip(ui: &mut Ui, id: egui::Id, label: &str, right: f32, y: f32, fill: Color32, color: Color32) -> (Rect, egui::Response) {
    let galley = ui.painter().layout_no_wrap(label.to_owned(), theme::semibold(12.0), color);
    let size = egui::vec2(galley.size().x + 20.0, 28.0);
    let button = Rect::from_min_size(Pos2::new(right - size.x, y - 14.0), size);
    let response = ui.interact(button, id, Sense::click()).on_hover_cursor(CursorIcon::PointingHand);
    let fill = if response.hovered() { theme::mix(fill, Color32::WHITE, 0.12) } else { fill };
    ui.painter().rect_filled(button, CornerRadius::same(6), fill);
    ui.painter().galley(button.center() - galley.size() / 2.0, galley, color);
    (button, response)
}

/// One achievement. Returns which of its buttons was clicked.
fn row(app: &mut App, ui: &mut Ui, appid: u32, item: &Achievement) -> Click {
    let (rect, hover) = ui.allocate_exact_size(egui::vec2(ui.available_width(), ROW_HEIGHT), Sense::hover());
    if app.path.take_reveal(&item.id) {
        ui.scroll_to_rect(rect, Some(Align::TOP));
    }
    if !ui.is_rect_visible(rect) {
        return Click::None;
    }
    let pinned = app.settings.is_pinned(appid, &item.id);
    let unlocked = item.unlocked();
    let missable = !unlocked && app.missable(appid, &item.id);
    let radius = CornerRadius::same(14);
    let lit = hover.hovered() || ui.rect_contains_pointer(rect);
    ui.painter().rect_filled(rect, radius, if lit { theme::ROW_HOVER } else { theme::PANEL });
    if pinned {
        ui.painter().rect_stroke(rect, radius, Stroke::new(1.0, theme::ACCENT), StrokeKind::Inside);
    }

    let picture = Rect::from_min_size(rect.left_center() + egui::vec2(16.0, -24.0), egui::vec2(48.0, 48.0));
    icon(app, ui, appid, item, picture);

    // Right side: Pin and AI guide, then the figures.
    let mut right = rect.right() - 20.0;
    let mut clicked = Click::None;
    // The two buttons wait until the pointer is on the row: fourteen pairs
    // of them at once drown the list. Their room is kept either way, so
    // nothing moves when they appear.
    let quiet = !(lit || pinned || app.path.is_open(&item.id));
    ui.scope(|ui| {
        if quiet {
            ui.multiply_opacity(0.0);
        }
        if !unlocked {
            let label = if pinned { "Pinned" } else { "Pin" };
            let (fill, color) = if pinned { (theme::ACCENT, theme::ON_ACCENT) } else { (theme::RAISED, theme::TEXT) };
            let (button, response) =
                chip(ui, ui.scope_id().with(("pin", &item.id)), label, right, rect.center().y, fill, color);
            if response
                .on_hover_text(if pinned { "Unpin" } else { "Keep this one at the top of the list" })
                .clicked()
            {
                clicked = Click::Pin;
            }
            right = button.left() - 8.0;

            let open = app.path.is_open(&item.id);
            // Quiet until asked for: a page of bright buttons hides the list.
            let (fill, color) = if open {
                (theme::ACCENT, theme::ON_ACCENT)
            } else if lit {
                (theme::mix(theme::RAISED, theme::ACCENT, 0.28), theme::TEXT)
            } else {
                (theme::RAISED, theme::ACCENT_LIGHT)
            };
            let (button, response) =
                chip(ui, ui.scope_id().with(("guide", &item.id)), "AI guide", right, rect.center().y, fill, color);
            if response
                .on_hover_text(if open {
                    "Close the guide"
                } else {
                    "The AI looks up how this achievement is earned and writes the steps"
                })
                .clicked()
            {
                clicked = Click::Guide;
            }
            right = button.left() - 16.0;
        }
    });
    // Only what the picture does not already say: a locked achievement's
    // picture is grey, so "locked" is not repeated in words.
    let mut parts: Vec<String> = Vec::new();
    if missable {
        parts.push("MISSABLE".to_owned());
    }
    match (item.unlocked_at, item.progress) {
        (Some(0), _) => parts.push("UNLOCKED".to_owned()),
        (Some(at), _) => parts.push(fmt::date(at).to_uppercase()),
        (None, Some((now, target))) => parts.push(format!("{} / {}", count(now), count(target))),
        (None, None) => {}
    }
    // The AI's time estimate, once a guide or the path has given one.
    if let Some(minutes) = app.minutes(appid, &item.id).filter(|_| !unlocked) {
        parts.push(format!("≈ {}", path::about(minutes).to_uppercase()));
    }
    let rarity = item.global_percent.map(|p| (format!("{} · {}", rarity_word(p), percent(p)), rarity_color(p)));
    let progress = (!parts.is_empty()).then(|| (parts.join(" · "), if missable { theme::RED } else { theme::MUTED }));
    let figures = [progress, rarity];
    let lines = figures.iter().flatten().count() as f32;
    let mut y = rect.center().y - lines * 11.0;
    let mut figures_left = right;
    for (line, color) in figures.iter().flatten() {
        let drawn = ui.painter().text(Pos2::new(right, y), Align2::RIGHT_TOP, line, theme::mono(12.0), *color);
        figures_left = figures_left.min(drawn.left());
        y += 22.0;
    }

    // Name, description and the progress bar take what is left.
    let left = picture.right() + 16.0;
    let width = (figures_left - 20.0 - left).max(60.0);
    let description = if item.hidden && !unlocked {
        "Hidden"
    } else {
        item.description.as_str()
    };
    let description = one_line(ui, description, theme::body(14.0), theme::MUTED, width);
    // The bar only shows for achievements that count something.
    let counted = item.progress.is_some() && !unlocked;
    let top = rect.top() + if counted { 9.0 } else { 15.0 };
    let name_color = if missable {
        theme::RED
    } else if unlocked || lit {
        theme::TEXT
    } else {
        Color32::from_rgb(0xE4, 0xE4, 0xEA)
    };
    let name = one_line(ui, &item.name, theme::semibold(16.0), name_color, width);
    if missable {
        // A red edge, so missable ones stand out while scrolling.
        let edge = Rect::from_min_max(rect.left_top() + egui::vec2(0.0, 14.0), rect.left_bottom() + egui::vec2(3.0, -14.0));
        ui.painter().rect_filled(edge, CornerRadius::same(2), theme::RED);
    }
    let painter = ui.painter();
    painter.galley(Pos2::new(left, top), name, name_color);
    painter.galley(Pos2::new(left, top + 25.0), description, theme::MUTED);
    if item.hidden && !unlocked && !item.description.is_empty() {
        // The game hides this one; reading it is the player's choice.
        let hover = Rect::from_min_size(Pos2::new(left, top + 26.0), egui::vec2(width, 20.0));
        ui.interact(hover, ui.scope_id().with(("spoiler", &item.id)), Sense::hover())
            .on_hover_text(item.description.as_str());
    }
    if counted {
        let bar = Rect::from_min_size(Pos2::new(left, rect.top() + 62.0), egui::vec2(width.min(360.0), 4.0));
        ui.painter().rect_filled(bar, CornerRadius::same(2), theme::LINE_STRONG);
        let fraction = item.fraction();
        if fraction > 0.0 {
            let done = Rect::from_min_size(bar.min, egui::vec2(bar.width() * fraction * theme::fill_in(ui), 4.0));
            ui.painter().rect_filled(done, CornerRadius::same(2), theme::ACCENT);
        }
    }
    clicked
}

/// How rare an achievement is, from the share of players who have it.
pub(super) fn rarity_word(percent: f32) -> &'static str {
    match percent {
        p if p < 5.0 => "VERY RARE",
        p if p < 20.0 => "RARE",
        p if p < 50.0 => "UNCOMMON",
        _ => "COMMON",
    }
}

fn rarity_color(percent: f32) -> Color32 {
    match percent {
        p if p < 5.0 => theme::AMBER,
        p if p < 20.0 => theme::ACCENT_LIGHT,
        _ => theme::MUTED,
    }
}

/// "3,900" for a progress counter.
pub(super) fn count(value: f64) -> String {
    if value.fract() != 0.0 {
        return format!("{value:.1}");
    }
    let digits = format!("{}", value as i64);
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// "38%", or one decimal for rare achievements.
pub(super) fn percent(p: f32) -> String {
    if p < 10.0 { format!("{p:.1}%") } else { format!("{p:.0}%") }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(id: &str, unlocked: bool, progress: Option<(f64, f64)>, percent: Option<f32>) -> Achievement {
        Achievement {
            id: id.to_owned(),
            name: id.to_owned(),
            description: String::new(),
            hidden: false,
            icon: String::new(),
            icon_gray: String::new(),
            unlocked_at: unlocked.then_some(1),
            progress,
            global_percent: percent,
        }
    }

    fn sorted(sort: Sort, mut list: Vec<Achievement>) -> Vec<String> {
        // The AI's estimate: "near" needs 30 minutes, "rare" 600, the rest none.
        let minutes = |a: &Achievement| match a.id.as_str() {
            "near" => Some(30),
            "rare" => Some(600),
            _ => None,
        };
        list.sort_by(|a, b| order(sort, a, b, &minutes));
        list.into_iter().map(|a| a.id).collect()
    }

    #[test]
    fn sorts() {
        let list = || {
            vec![
                item("rare", false, None, Some(2.0)),
                item("near", false, Some((9.0, 10.0)), Some(20.0)),
                item("common", false, None, Some(80.0)),
                item("unknown", false, None, None),
            ]
        };
        assert_eq!(sorted(Sort::Closest, list()), ["near", "common", "rare", "unknown"]);
        assert_eq!(sorted(Sort::Easiest, list()), ["common", "near", "rare", "unknown"]);
        assert_eq!(sorted(Sort::Rarest, list()), ["rare", "near", "common", "unknown"]);
        assert_eq!(sorted(Sort::Name, list()), ["common", "near", "rare", "unknown"]);
        assert_eq!(sorted(Sort::Shortest, list()), ["near", "rare", "common", "unknown"]);
        assert_eq!(sorted(Sort::Longest, list()), ["rare", "near", "common", "unknown"]);
        let mut unlocks = list();
        unlocks[0].unlocked_at = Some(50);
        unlocks[2].unlocked_at = Some(90);
        assert_eq!(sorted(Sort::Newest, unlocks), ["common", "rare", "near", "unknown"]);
    }

    #[test]
    fn figures() {
        assert_eq!(count(3900.0), "3,900");
        assert_eq!(count(12.0), "12");
        assert_eq!(count(1_000_000.0), "1,000,000");
        assert_eq!(count(2.5), "2.5");
        assert_eq!(percent(38.4), "38%");
        assert_eq!(percent(7.9), "7.9%");
        assert_eq!(long_time(45), "45 minutes");
        assert_eq!(long_time(1860), "31 hours");
    }
}
