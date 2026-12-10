//! Page for one game: a header, then one tab per thing you can do.

use eframe::egui::{self, Key, Modifiers, Rect, RichText, Sense, Ui};

use super::{key_value_grid, library, monitor, open_folder, optimize, row, theme, App};
use crate::fmt;
use crate::steam::Game;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GameTab {
    Optimize,
    Monitor,
    Changes,
    Details,
}

impl GameTab {
    const ALL: [(GameTab, Key); 4] = [
        (GameTab::Optimize, Key::Num1),
        (GameTab::Monitor, Key::Num2),
        (GameTab::Changes, Key::Num3),
        (GameTab::Details, Key::Num4),
    ];

    /// Used by `--screenshot` to open a tab by name.
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "optimize" => Some(GameTab::Optimize),
            "monitor" => Some(GameTab::Monitor),
            "changes" => Some(GameTab::Changes),
            "details" => Some(GameTab::Details),
            _ => None,
        }
    }
}

pub fn show(app: &mut App, ui: &mut Ui, appid: u32) {
    let escape = ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape));
    let back = ui.button("⬅ Library").on_hover_text("Escape").clicked();
    if escape || back {
        app.go_back();
        return;
    }

    // Cloned so the tabs below can borrow the app mutably.
    let Some(game) = app.library.games.iter().find(|g| g.appid == appid).cloned() else {
        // The library was reloaded and the game is gone.
        ui.label("This game is no longer installed.");
        return;
    };
    let game = &game;
    optimize::prepare(app, game);
    // A newly opened game starts on its first tab.
    if app.game_tab.0 != appid {
        app.game_tab = (appid, GameTab::Optimize);
    }
    for (tab, key) in GameTab::ALL {
        if ui.input_mut(|i| i.consume_key(Modifiers::ALT, key)) {
            app.game_tab.1 = tab;
        }
    }

    egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
        // One readable column, centred on a wide window.
        let side = ((ui.available_width() - theme::CONTENT_WIDTH) / 2.0).max(0.0);
        egui::Frame::new()
            .inner_margin(egui::Margin { left: side.min(120.0) as i8, ..Default::default() })
            .show(ui, |ui| {
                ui.set_max_width(theme::CONTENT_WIDTH);
                header(app, ui, game);
                tab_bar(app, ui, game);
                optimize::steam_status(app, ui);
                match app.game_tab.1 {
                    GameTab::Optimize => optimize::optimize_tab(app, ui, game),
                    GameTab::Monitor => monitor::show(app, ui, game),
                    GameTab::Changes => optimize::changes_tab(app, ui, game),
                    GameTab::Details => details(ui, game),
                }
                ui.add_space(16.0);
            });
    });
    optimize::handle_action(app, game, ui.ctx());
}

/// Cover, name, the facts worth a glance, and the goal for this game.
fn header(app: &mut App, ui: &mut Ui, game: &Game) {
    ui.horizontal(|ui| {
        let (cover, _) = ui.allocate_exact_size(egui::vec2(84.0, 126.0), Sense::hover());
        library::paint_cover(ui, game, Rect::from_min_size(cover.min, cover.size()), 6);
        ui.add_space(6.0);
        ui.vertical(|ui| {
            ui.heading(&game.name);
            let played = if game.last_played == 0 {
                "never played".to_owned()
            } else {
                format!("last played {}", fmt::date(game.last_played))
            };
            let runs = if game.compatdata.is_some() { "Proton" } else { "native Linux" };
            ui.weak(format!("{} · {played} · {runs}", fmt::size(game.size_bytes)));
            ui.add_space(6.0);
            optimize::goal_bar(app, ui, game);
        });
    });
    ui.add_space(4.0);
}

fn tab_bar(app: &mut App, ui: &mut Ui, game: &Game) {
    let changes = optimize::active_changes(app, game.appid);
    ui.horizontal(|ui| {
        ui.spacing_mut().button_padding = egui::vec2(14.0, 7.0);
        for (index, (tab, _)) in GameTab::ALL.into_iter().enumerate() {
            let label = match tab {
                GameTab::Optimize => "Optimize".to_owned(),
                GameTab::Monitor => "Monitor".to_owned(),
                GameTab::Changes if changes > 0 => format!("Changes ({changes})"),
                GameTab::Changes => "Changes".to_owned(),
                GameTab::Details => "Details".to_owned(),
            };
            let selected = app.game_tab.1 == tab;
            if ui
                .selectable_label(selected, RichText::new(label).size(16.0))
                .on_hover_text(format!("Alt+{}", index + 1))
                .clicked()
            {
                app.game_tab.1 = tab;
            }
        }
    });
    ui.separator();
}

fn details(ui: &mut Ui, game: &Game) {
    theme::card(ui, |ui| {
        theme::title(ui, "Where this game lives");
        key_value_grid(ui, "game_details", |ui| {
            row(ui, "App ID", game.appid.to_string());
            row(ui, "Size on disk", fmt::size(game.size_bytes));
            row(ui, "Install folder", game.install_dir.display().to_string());
            row(
                ui,
                "Proton prefix",
                match &game.compatdata {
                    Some(path) => path.display().to_string(),
                    None => "none (native Linux game, or not run through Proton yet)".to_owned(),
                },
            );
            row(ui, "Steam library", game.library.display().to_string());
        });
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            if ui.button("Open install folder").clicked() {
                open_folder(&game.install_dir);
            }
            if let Some(prefix) = &game.compatdata {
                if ui.button("Open Proton prefix").clicked() {
                    open_folder(prefix);
                }
            }
        });
        if !game.install_dir.is_dir() {
            ui.colored_label(
                theme::AMBER,
                "The install folder is missing. Steam may still be downloading this game.",
            );
        }
    });
}
