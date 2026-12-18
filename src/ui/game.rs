//! The details behind a game's Optimize screen: page width, keys, and
//! where the game lives. The page itself is `optimize::page`.

use eframe::egui::{self, Key, Modifiers, Ui};

use super::{key_value_grid, open_folder, optimize, row, theme, App};
use crate::fmt;
use crate::steam::Game;

/// The design's page width.
const MAX_WIDTH: f32 = 1180.0;

pub fn show(app: &mut App, ui: &mut Ui, appid: u32) {
    // Cloned so the page below can borrow the app mutably.
    let Some(game) = app.library.games.iter().find(|g| g.appid == appid).cloned() else {
        // The library was reloaded and the game is gone.
        ui.label("This game is no longer installed.");
        return;
    };
    let game = &game;
    optimize::prepare(app, game);
    if ui.memory(|m| m.focused().is_none()) {
        let step = ui.input_mut(|i| {
            i32::from(i.consume_key(Modifiers::NONE, Key::ArrowRight))
                - i32::from(i.consume_key(Modifiers::NONE, Key::ArrowLeft))
        });
        if step != 0 {
            optimize::step_level(app, appid, step);
        }
    }

    egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
        let width = (ui.available_width() - 96.0).clamp(320.0, MAX_WIDTH);
        let side = ((ui.available_width() - width) / 2.0).max(0.0);
        ui.horizontal_top(|ui| {
            ui.add_space(side);
            ui.vertical(|ui| {
                ui.set_width(width);
                ui.add_space(8.0);
                optimize::page(app, ui, game);
                ui.add_space(32.0);
            });
        });
    });
    optimize::handle_action(app, game, ui.ctx());
}

pub(super) fn details(ui: &mut Ui, game: &Game) {
    theme::card(ui, |ui| {
        key_value_grid(ui, "game_details", |ui| {
            match &game.heroic {
                Some(entry) => row(ui, "Store", format!("{} (Heroic) · {}", entry.store.label(), entry.app_name)),
                None => row(ui, "App ID", game.appid.to_string()),
            }
            row(ui, "Size on disk", fmt::size(game.size_bytes));
            row(ui, "Install folder", game.install_dir.display().to_string());
            row(
                ui,
                "Proton prefix",
                match &game.compatdata {
                    Some(path) => path.display().to_string(),
                    None if game.heroic.is_some() => {
                        "none of its own (not run yet, a Linux build, or it shares a prefix with other games)".to_owned()
                    }
                    None => "none (native Linux game, or not run through Proton yet)".to_owned(),
                },
            );
            row(ui, if game.on_steam() { "Steam library" } else { "Library folder" }, game.library.display().to_string());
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
                "The install folder is missing. The game may still be downloading.",
            );
        }
    });
}
