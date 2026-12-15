//! Home: the focused game as a hero, then side-scrolling shelves.

use eframe::egui::{
    self, epaint::Mesh, Align, Align2, Color32, CornerRadius, CursorIcon, Key, Layout, Modifiers,
    Pos2, Rect, RichText, Sense, Shape, Stroke, StrokeKind, Ui, UiBuilder,
};

use super::{game::GameTab, library, theme, App};
use crate::fmt;
use crate::net::Job;
use crate::paths;
use crate::steam::Game;

const SIDE: f32 = 48.0;
const SHELF_SIZE: usize = 14;

/// Which capsule the keyboard is on.
#[derive(Default)]
pub struct State {
    shelf: usize,
    index: usize,
    /// The game shown in the hero; the most recently played one at first.
    pub focus: Option<u32>,
    /// Scroll the focused capsule into view on the next frame.
    reveal: bool,
}

struct Shelf {
    title: &'static str,
    /// Wide capsules (Recent) or tall covers.
    wide: bool,
    games: Vec<usize>,
}

fn shelves(app: &App) -> Vec<Shelf> {
    let games = &app.library.games;
    let mut recent: Vec<usize> = (0..games.len())
        .filter(|i| app.info(games[*i].appid).last_played > 0)
        .collect();
    recent.sort_by_key(|i| std::cmp::Reverse(app.info(games[*i].appid).last_played));
    recent.truncate(SHELF_SIZE);

    let fraction = |i: &usize| {
        app.info(games[*i].appid)
            .achievements
            .as_ref()
            .map_or(0.0, |a| a.fraction())
    };
    let mut closest: Vec<usize> = (0..games.len())
        .filter(|i| {
            let f = fraction(i);
            f > 0.0 && f < 1.0
        })
        .collect();
    closest.sort_by(|a, b| fraction(b).total_cmp(&fraction(a)));
    closest.truncate(SHELF_SIZE);

    [
        Shelf { title: "Recent", wide: true, games: recent },
        Shelf { title: "Closest to 100%", wide: false, games: closest },
    ]
    .into_iter()
    .filter(|s| !s.games.is_empty())
    .collect()
}

/// The game the hero and the keyboard hints act on.
pub fn focused(app: &App) -> Option<&Game> {
    let games = &app.library.games;
    app.home
        .focus
        .and_then(|appid| games.iter().find(|g| g.appid == appid))
        .or_else(|| games.iter().max_by_key(|g| app.info(g.appid).last_played))
}

pub fn show(app: &mut App, ui: &mut Ui) {
    if app.library.games.is_empty() {
        ui.vertical_centered(|ui| {
            ui.add_space(ui.available_height() * 0.3);
            ui.heading("No installed games found");
            ui.weak("Install a game in Steam or Heroic, then press F5.");
        });
        return;
    }
    let shelves = shelves(app);
    keys(app, ui, &shelves);
    let Some(game) = focused(app).cloned() else { return };
    app.home.focus = Some(game.appid);
    if game.on_steam() && !game.is_native() {
        app.fetcher.request(Job::ProtonDb(game.appid));
    }

    let mut open: Option<u32> = None;
    let mut tools = None;
    let mut play = None;
    egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        match hero(app, ui, &game) {
            Some(HeroAction::Play) => play = Some(game.appid),
            Some(HeroAction::Optimize) => tools = Some(game.appid),
            None => {}
        }
        ui.add_space(32.0);
        for (shelf_no, shelf) in shelves.iter().enumerate() {
            if let Some(appid) = shelf_row(app, ui, shelf_no, shelf) {
                open = Some(appid);
            }
            ui.add_space(36.0);
        }
    });
    app.home.reveal = false;

    if let Some(appid) = play {
        app.play(appid);
    }
    if let Some(appid) = open {
        app.open_game(appid);
    }
    if let Some(appid) = tools {
        app.open_tools(appid, GameTab::Optimize);
    }
}

fn keys(app: &mut App, ui: &mut Ui, shelves: &[Shelf]) {
    if shelves.is_empty() || ui.memory(|m| m.focused().is_some()) {
        return;
    }
    let (dx, dy, enter, optimize, achievements) = ui.input_mut(|i| {
        let mut key = |k| i.consume_key(Modifiers::NONE, k);
        (
            i32::from(key(Key::ArrowRight)) - i32::from(key(Key::ArrowLeft)),
            i32::from(key(Key::ArrowDown)) - i32::from(key(Key::ArrowUp)),
            key(Key::Enter),
            key(Key::O),
            key(Key::A),
        )
    });
    let state = &mut app.home;
    if dx != 0 || dy != 0 {
        state.shelf = (state.shelf as i32 + dy).clamp(0, shelves.len() as i32 - 1) as usize;
        let last = shelves[state.shelf].games.len() as i32 - 1;
        state.index = (state.index as i32 + dx).clamp(0, last) as usize;
        state.focus = Some(app.library.games[shelves[state.shelf].games[state.index]].appid);
        state.reveal = true;
    }
    let Some(appid) = focused(app).map(|g| g.appid) else { return };
    if enter {
        app.play(appid);
    } else if optimize {
        app.open_tools(appid, GameTab::Optimize);
    } else if achievements {
        app.open_game(appid);
    }
}

/// The game's colour, deepened: a mood behind the hero, not a flat fill.
pub fn hero_tint(tint: Color32) -> Color32 {
    theme::mix(theme::BACKGROUND, tint, 0.42)
}

enum HeroAction {
    Play,
    Optimize,
}

fn hero(app: &mut App, ui: &mut Ui, game: &Game) -> Option<HeroAction> {
    let running = app.is_running(game.appid);
    let info = app.info(game.appid);
    let tint = hero_tint(app.tint(game.appid));
    let width = ui.available_width();
    let height = (ui.ctx().content_rect().height() * 0.50).clamp(300.0, 420.0);
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, height), Sense::hover());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 0.0, tint);

    // Artwork on the right, fading into the game's colour on the left.
    let art = Rect::from_min_max(Pos2::new(rect.left() + width * 0.42, rect.top()), rect.max);
    let picture = info
        .artwork
        .hero
        .as_ref()
        .map(|p| (p, 1920.0 / 620.0))
        .or(info.artwork.header.as_ref().map(|p| (p, 460.0 / 215.0)));
    if let Some((path, aspect)) = picture {
        egui::Image::from_uri(format!("file://{}", path.display()))
            .uv(crop(aspect, art.width() / art.height()))
            .show_loading_spinner(false)
            .paint_at(ui, art);
        // An eased fade, in strips: a straight ramp shows its start as an edge.
        const STRIPS: usize = 16;
        let fade = art.width() * 0.6;
        let alpha = |step: usize| {
            let t = step as f32 / STRIPS as f32;
            let eased = t * t * (3.0 - 2.0 * t);
            Color32::from_rgba_unmultiplied(tint.r(), tint.g(), tint.b(), ((1.0 - eased) * 255.0) as u8)
        };
        for step in 0..STRIPS {
            let x = |n: usize| art.left() + fade * n as f32 / STRIPS as f32;
            let strip = Rect::from_min_max(Pos2::new(x(step), art.top()), Pos2::new(x(step + 1), art.bottom()));
            let (a, b) = (alpha(step), alpha(step + 1));
            gradient(&painter, strip, [a, b, b, a]);
        }
        let low = Rect::from_min_max(Pos2::new(art.left(), art.bottom() - 90.0), art.max);
        let shade = Color32::from_rgba_unmultiplied(8, 8, 11, 150);
        gradient(&painter, low, [Color32::TRANSPARENT, Color32::TRANSPARENT, shade, shade]);
    }

    // The hero melts into the page instead of ending on an edge.
    let foot = Rect::from_min_max(Pos2::new(rect.left(), rect.bottom() - 120.0), rect.max);
    gradient(&painter, foot, [Color32::TRANSPARENT, Color32::TRANSPARENT, theme::BACKGROUND, theme::BACKGROUND]);

    let text_rect = Rect::from_min_max(
        Pos2::new(rect.left() + SIDE, rect.top() + 16.0),
        Pos2::new(rect.left() + (width * 0.56).max(420.0).min(width - SIDE), rect.bottom() - 40.0),
    );
    let mut action = None;
    let soft = theme::mix(tint, Color32::WHITE, 0.78);
    // Laid out from the bottom up, so it sits on the hero's lower edge.
    // A child that does not move the page's own cursor.
    let mut child =
        ui.new_child(UiBuilder::new().max_rect(text_rect).layout(Layout::bottom_up(Align::LEFT)));
    {
        let ui = &mut child;
        {
            ui.spacing_mut().item_spacing.y = 20.0;
            let waiting = info.proposal_waiting;
            if let Some((_, Err(error))) = app.launch.as_ref().filter(|(id, _)| *id == game.appid) {
                ui.colored_label(theme::RED, format!("Could not start the game: {error}"));
            } else if app.optimizing(game.appid) {
                ui.colored_label(theme::ACCENT_LIGHT, "The AI is reading the last session…");
            } else if waiting {
                // What the last look at this game found, in one line.
                let line = match &info.finding {
                    Some(finding) => format!("{finding}."),
                    None => "Proposal waiting in Optimize.".to_owned(),
                };
                ui.colored_label(theme::AMBER, line.replace("..", "."));
            } else if info.new_session {
                ui.colored_label(theme::ACCENT_LIGHT, "New session recorded.");
            }
            // Rows get their height up front: in a bottom-up layout a row
            // that grows would grow over the one below it.
            let row = |ui: &mut Ui, height: f32, add: &mut dyn FnMut(&mut Ui)| {
                ui.allocate_ui_with_layout(
                    egui::vec2(ui.available_width(), height),
                    Layout::left_to_right(Align::Min),
                    |ui| add(ui),
                );
            };
            row(ui, 44.0, &mut |ui| {
                ui.spacing_mut().item_spacing.x = 12.0;
                let label = if running { "Running" } else { "Play" };
                if big_button(ui, label, theme::ACCENT, theme::ON_ACCENT, 60.0, 56.0, 18.0)
                    .on_hover_text("Enter")
                    .clicked()
                {
                    action = Some(HeroAction::Play);
                }
                let fill = theme::mix(tint, Color32::WHITE, 0.12);
                if big_button(ui, "Optimize", fill, theme::TEXT, 60.0, 28.0, 16.0)
                    .on_hover_text("O")
                    .clicked()
                {
                    action = Some(HeroAction::Optimize);
                }
            });
            row(ui, 48.0, &mut |ui| {
                ui.spacing_mut().item_spacing.x = 32.0;
                if let Some((fps, _)) = info.last_session {
                    figure(ui, &format!("{fps:.0} FPS"), "last session", soft);
                }
                if let Some(list) = &info.achievements {
                    figure(ui, &format!("{} / {}", list.unlocked(), list.total()), "achievements", soft);
                }
                let rating = if let Some(entry) = &game.heroic {
                    Some((entry.store.label().to_owned(), "Heroic"))
                } else if game.is_native() {
                    Some(("Native".to_owned(), "Linux"))
                } else {
                    info.tier.clone().flatten().map(|t| (capitalize(&t), "ProtonDB"))
                };
                if let Some((value, label)) = rating {
                    figure(ui, &value, label, soft);
                }
            });
            let size = title_size(&game.name, text_rect.width());
            ui.add(
                egui::Label::new(RichText::new(&game.name).font(theme::title_font(size)).color(theme::TEXT))
                    .wrap(),
            );
            let mut caption = vec!["CONTINUE".to_owned()];
            if info.last_played > 0 {
                caption.push(format!("PLAYED {}", fmt::ago(info.last_played, paths::now()).to_uppercase()));
            }
            if info.minutes > 0 {
                caption.push(fmt::play_time(info.minutes).to_uppercase());
            }
            ui.label(RichText::new(caption.join(" · ")).font(theme::mono(12.0)).color(soft));
        }
    }
    action
}

/// The part of a picture with aspect `image` that fills a box with aspect
/// `target`, centred.
pub(super) fn crop(image: f32, target: f32) -> Rect {
    if target < image {
        let w = target / image;
        Rect::from_min_max(Pos2::new(0.5 - w / 2.0, 0.0), Pos2::new(0.5 + w / 2.0, 1.0))
    } else {
        let h = image / target;
        Rect::from_min_max(Pos2::new(0.0, 0.5 - h / 2.0), Pos2::new(1.0, 0.5 + h / 2.0))
    }
}

/// Fill `rect` blending four corner colours: top left, top right, bottom
/// right, bottom left.
pub(super) fn gradient(painter: &egui::Painter, rect: Rect, colors: [Color32; 4]) {
    let mut mesh = Mesh::default();
    let corners = [rect.left_top(), rect.right_top(), rect.right_bottom(), rect.left_bottom()];
    for (pos, color) in corners.into_iter().zip(colors) {
        mesh.colored_vertex(pos, color);
    }
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(0, 2, 3);
    painter.add(Shape::mesh(mesh));
}

fn title_size(name: &str, width: f32) -> f32 {
    let base = match name.chars().count() {
        0..=14 => 72.0,
        15..=22 => 58.0,
        _ => 46.0,
    };
    base * (width / 560.0).clamp(0.62, 1.0)
}

fn capitalize(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map_or(String::new(), |c| c.to_uppercase().chain(chars).collect())
}

/// A number over its label. Painted as one block, so it keeps its shape
/// in the hero's bottom-up layout.
fn figure(ui: &mut Ui, value: &str, label: &str, label_color: Color32) {
    let painter = ui.painter();
    let value = painter.layout_no_wrap(value.to_owned(), theme::mono(22.0), theme::TEXT);
    let label = painter.layout_no_wrap(label.to_owned(), theme::body(12.0), label_color);
    let size = egui::vec2(value.size().x.max(label.size().x), value.size().y + 4.0 + label.size().y);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let label_pos = rect.left_top() + egui::vec2(0.0, value.size().y + 4.0);
    ui.painter().galley(rect.left_top(), value, theme::TEXT);
    ui.painter().galley(label_pos, label, label_color);
}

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
    let radius = CornerRadius::same(10);
    ui.painter().rect_filled(rect, radius, fill);
    if response.has_focus() {
        ui.painter().rect_stroke(rect, radius, Stroke::new(2.0, theme::TEXT), StrokeKind::Outside);
    }
    ui.painter().galley(rect.center() - galley.size() / 2.0, galley, text_color);
    response
}

/// One shelf. Returns the appid of a capsule that was opened.
fn shelf_row(app: &mut App, ui: &mut Ui, shelf_no: usize, shelf: &Shelf) -> Option<u32> {
    let (w, h) = if shelf.wide { (300.0, 168.0) } else { (168.0, 240.0) };
    ui.horizontal(|ui| {
        ui.add_space(SIDE);
        ui.label(RichText::new(shelf.title).font(theme::title_font(22.0)).color(theme::TEXT));
    });
    ui.add_space(6.0);
    let mut opened = None;
    egui::ScrollArea::horizontal()
        .id_salt(("shelf", shelf_no))
        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.add_space(SIDE);
                ui.spacing_mut().item_spacing.x = 20.0;
                for (index, game_no) in shelf.games.iter().enumerate() {
                    let game = app.library.games[*game_no].clone();
                    let here = app.home.shelf == shelf_no && app.home.index == index;
                    let focused = here && app.home.focus == Some(game.appid);
                    let response = theme::entering(ui, shelf_no * 3 + index, |ui| {
                        capsule(app, ui, &game, shelf.wide, egui::vec2(w, h), focused)
                    });
                    if focused && app.home.reveal {
                        response.scroll_to_me(None);
                    }
                    if response.clicked() {
                        if focused {
                            opened = Some(game.appid);
                        }
                        app.home.shelf = shelf_no;
                        app.home.index = index;
                        app.home.focus = Some(game.appid);
                    }
                    if response.double_clicked() {
                        opened = Some(game.appid);
                    }
                }
                ui.add_space(SIDE);
            });
        });
    opened
}

fn capsule(app: &mut App, ui: &mut Ui, game: &Game, wide: bool, size: egui::Vec2, focused: bool) -> egui::Response {
    let info = app.info(game.appid);
    let text_height = 52.0;
    // Room around the picture for the focus outline and the hover zoom.
    let margin = 10.0;
    let (outer, response) = ui.allocate_exact_size(
        egui::vec2(size.x, size.y + text_height + margin * 2.0),
        Sense::click(),
    );
    let response = response.on_hover_cursor(CursorIcon::PointingHand);
    let mut picture = Rect::from_min_size(outer.min + egui::vec2(0.0, margin), size);
    if focused || response.hovered() {
        picture = picture.expand2(size * 0.02);
    }
    if !ui.is_rect_visible(outer) {
        return response;
    }
    let radius = CornerRadius::same(10);
    let painter = ui.painter();
    painter.rect_filled(picture, radius, app.tint(game.appid));
    let header = info.artwork.header.as_ref().filter(|_| wide);
    match header {
        Some(path) => {
            egui::Image::from_uri(format!("file://{}", path.display()))
                .uv(crop(460.0 / 215.0, picture.width() / picture.height()))
                .corner_radius(radius)
                .show_loading_spinner(false)
                .paint_at(ui, picture);
        }
        None => library::paint_cover(ui, game, picture, 10),
    }
    // Achievement progress along the bottom edge.
    let fraction = info.achievements.as_ref().map_or(0.0, |a| a.fraction()) * theme::fill_in(ui);
    let bar = Rect::from_min_max(Pos2::new(picture.left(), picture.bottom() - 5.0), picture.max);
    let low = CornerRadius { nw: 0, ne: 0, sw: 10, se: 10 };
    painter.rect_filled(bar, low, theme::BACKGROUND);
    if fraction > 0.0 {
        let done = Rect::from_min_max(bar.min, Pos2::new(bar.left() + bar.width() * fraction, bar.bottom()));
        let low = CornerRadius { se: if fraction >= 1.0 { 10 } else { 0 }, ..low };
        painter.rect_filled(done, low, theme::ACCENT);
    }
    if focused {
        painter.rect_stroke(picture.expand(3.0), CornerRadius::same(13), Stroke::new(2.0, theme::ACCENT), StrokeKind::Outside);
    }

    let name_pos = Pos2::new(outer.left(), outer.top() + margin + size.y + 12.0);
    let name = painter.layout(game.name.clone(), theme::semibold(15.0), theme::TEXT, f32::INFINITY);
    let clip = Rect::from_min_max(name_pos, Pos2::new(outer.right(), outer.bottom()));
    painter.with_clip_rect(clip.intersect(ui.clip_rect())).galley(name_pos, name, theme::TEXT);

    let (note, color) = if wide {
        let changes = app.changes.iter().filter(|c| c.appid == game.appid && c.is_active()).count();
        if info.proposal_waiting {
            ("PROPOSAL READY".to_owned(), theme::AMBER)
        } else if changes > 0 {
            let fps = info.last_session.map_or(String::new(), |(fps, _)| format!(" · {fps:.0} FPS"));
            (format!("OPTIMIZED{fps}"), theme::MUTED)
        } else {
            ("NOT OPTIMIZED".to_owned(), theme::MUTED)
        }
    } else {
        let note = info
            .achievements
            .as_ref()
            .map_or(String::new(), |a| format!("{} LEFT", a.total() - a.unlocked()));
        (note, theme::MUTED)
    };
    painter.with_clip_rect(clip.intersect(ui.clip_rect())).text(
        name_pos + egui::vec2(0.0, 24.0),
        Align2::LEFT_TOP,
        note,
        theme::mono(12.0),
        color,
    );
    response
}
