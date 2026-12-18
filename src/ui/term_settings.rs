//! Settings in the terminal look: every setting is one row; j/k move,
//! Enter changes, the left and right arrows step through choices.

use eframe::egui::{self, Align2, Color32, Key, Pos2, Rect, Ui};

use super::settings_page::{self as logic, Update};
use super::terminal::{self as term, DIM, GREEN, ON_GREEN, ORANGE, SIZE, TEXT};
use super::{open_folder, App, Page};
use crate::settings::Place;
use crate::{agent, paths, settings, shortcut, update};

const ROW: f32 = 40.0;

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Backend(usize),
    Model,
    LocalWeb,
    Rescan,
    Analyze,
    PinPlace,
    PinPreview,
    UnlockPreview,
    LiveSteam,
    HomeLook,
    Update,
    AppMenu,
    DataFolder,
    Setup,
}

struct Row {
    /// 0 is the left box, 1 the right one.
    pane: usize,
    group: &'static str,
    /// A radio mark in front of the name.
    mark: &'static str,
    label: &'static str,
    /// Quiet words before the value.
    note: String,
    value: String,
    color: Color32,
    kind: Kind,
    help: String,
    usable: bool,
}

const PLACES: [Place; 9] = [
    Place::Off,
    Place::TopLeft,
    Place::Top,
    Place::TopRight,
    Place::Left,
    Place::Right,
    Place::BottomLeft,
    Place::Bottom,
    Place::BottomRight,
];

fn switch(on: bool) -> (String, Color32) {
    if on {
        ("[x] on".to_owned(), GREEN)
    } else {
        ("[ ] off".to_owned(), DIM)
    }
}

fn look(app: &App) -> &'static str {
    if app.settings.terminal_look {
        "terminal"
    } else if app.settings.test_look {
        "icon grid"
    } else {
        "standard"
    }
}

/// The model in use and the ones to step through; the empty name is the
/// tool's own default.
fn models(app: &App) -> (String, Vec<String>) {
    let Some(backend) = app.backends.get(app.backend_index) else { return (String::new(), Vec::new()) };
    let current = app.settings.models.get(backend.label()).cloned().unwrap_or_default();
    let mut all = vec![String::new()];
    all.extend(backend.models().iter().map(|model| (*model).to_owned()));
    if !all.contains(&current) {
        all.push(current.clone());
    }
    (current, all)
}

fn rows(app: &App) -> Vec<Row> {
    let busy = app.ai_busy();
    let mut rows = Vec::new();
    let mut add = |pane, group, mark, label, note: &str, (value, color): (String, Color32), kind, help: &str, usable| {
        rows.push(Row { pane, group, mark, label, note: note.to_owned(), value, color, kind, help: help.to_owned(), usable });
    };
    let action = |word: &str| (word.to_owned(), ORANGE);

    let chosen = app.backends.get(app.backend_index).map(|backend| backend.label());
    for (index, known) in agent::KNOWN.iter().enumerate() {
        let found = app.backends.iter().any(|backend| backend.label() == known.label);
        let value = if found { (known.note.trim_start_matches("Runs on this PC · ").to_lowercase(), DIM) } else { ("not installed".to_owned(), ORANGE) };
        let mark = if chosen == Some(known.label) { "(•)" } else { "( )" };
        let help = if !found {
            known.missing
        } else if busy {
            "The AI is working; wait for it to finish."
        } else {
            "The AI that proposes settings, fixes and achievement paths."
        };
        add(0, "AI", mark, known.what, "", value, Kind::Backend(index), help, found && !busy);
    }
    if !app.backends.is_empty() {
        let (current, _) = models(app);
        let name = if current.is_empty() { "default".to_owned() } else { current };
        add(
            0,
            "AI",
            "",
            "model",
            "",
            (format!("< {name} >"), TEXT),
            Kind::Model,
            "The model the chosen AI runs. To type another model's name, use the standard look.",
            !busy,
        );
    }
    if app.backends.iter().any(|backend| backend.label() == agent::ollama::LABEL) {
        add(
            0,
            "AI",
            "",
            "web for the local model",
            "",
            switch(!app.settings.local_offline),
            Kind::LocalWeb,
            "A local model cannot search by itself, so the app does it: it reads the game's PCGamingWiki page, \
             searches DuckDuckGo, and hands a few pages to the model. Only the game's name and Steam id (and an \
             achievement's name) leave this PC. Off keeps local runs fully offline.",
            true,
        );
    }
    add(
        0,
        "AI",
        "",
        "installed AI tools",
        if app.backends.is_empty() { "none found" } else { "" },
        action("look again"),
        Kind::Rescan,
        "Check again which AI tools are installed, for example after starting Ollama.",
        !busy,
    );

    add(
        0,
        "PLAY",
        "",
        "analyze each session",
        "",
        switch(!app.settings.manual_analysis),
        Kind::Analyze,
        "After a recorded session of a minute or more, the AI reads it and proposes fixes. Recording is \
         switched on per game, on its Optimize screen.",
        true,
    );
    add(
        0,
        "PLAY",
        "",
        "pinned achievements",
        "",
        (format!("< {} >", app.settings.pin_place.label().to_lowercase()), TEXT),
        Kind::PinPlace,
        "Where up to 3 pinned achievements are shown over a running game. Pin them from a game's achievement list.",
        true,
    );
    if app.settings.pin_place != Place::Off && !app.settings.pins.is_empty() {
        add(0, "PLAY", "", "pinned preview", "", action("show"), Kind::PinPreview, "Shows the pinned achievements for 10 seconds.", true);
    }
    add(0, "PLAY", "", "unlock pop-up", "", action("preview"), Kind::UnlockPreview, "Shows a sample of the pop-up for a new achievement.", true);

    if !app.library.roots.is_empty() {
        use crate::steam::{config, remote};
        let note = if !app.settings.live_steam {
            ""
        } else if remote::ready() {
            "connected"
        } else if config::is_running() {
            "restart Steam once"
        } else {
            "starts with Steam"
        };
        add(
            1,
            "STEAM",
            "",
            "save while Steam runs",
            note,
            switch(app.settings.live_steam),
            Kind::LiveSteam,
            "Launch options and the Proton build are saved through Steam itself, so it does not have to be closed. \
             This opens Steam's remote control on a local port: while it is on, any program on this PC can control \
             Steam's interface through it. It is not reachable from the internet. Unofficial; a Steam update can \
             break it, and the app then asks to close Steam as before.",
            true,
        );
    }

    add(
        1,
        "APP",
        "",
        "home look",
        "",
        (format!("< {} >", look(app)), TEXT),
        Kind::HomeLook,
        "How the app looks: standard, icon grid or terminal. The icon grid changes Home only.",
        true,
    );
    let (word, usable) = match &app.update {
        Update::Idle | Update::Failed(_) if update::replaced() => ("restart", true),
        Update::Idle => ("check", true),
        Update::UpToDate => ("check again", true),
        Update::Failed(_) => ("try again", true),
        Update::Available(_) => ("update", true),
        Update::Installed(_) => ("restart", true),
        Update::Checking(_) | Update::Installing(..) => ("…", false),
    };
    let note = logic::update_note(app);
    let note = if note.is_empty() { update::current().to_owned() } else { note.to_lowercase() };
    let help = match &app.update {
        Update::Available(_) => {
            "Downloads the new version from the project's GitHub releases, checks it, and replaces this program. \
             The old one is kept next to it as a .old file."
        }
        _ => "Asks GitHub for the newest release. Nothing is downloaded until you choose to update.",
    };
    add(1, "APP", "", "updates", &note, action(word), Kind::Update, help, usable);
    let installed = app.shortcut.unwrap_or(false);
    add(
        1,
        "APP",
        "",
        "app menu entry",
        if installed { "added" } else { "not added" },
        action(if installed { "remove" } else { "add" }),
        Kind::AppMenu,
        if installed {
            "Deletes the menu entry and its icon. The app itself stays."
        } else {
            "Adds Steam Optimizer to your desktop's app menu, starting it from where it is now. If you move the \
             program, add it again."
        },
        true,
    );
    if let Some(dir) = paths::data_dir() {
        let shown = match std::env::var_os("HOME").and_then(|home| dir.strip_prefix(home).ok().map(|rest| rest.to_owned())) {
            Some(rest) => format!("~/{}", rest.display()),
            None => dir.display().to_string(),
        };
        add(1, "APP", "", "data folder", &shown, action("open"), Kind::DataFolder, "Backups, recordings, settings and the cache live here.", true);
    }
    add(1, "APP", "", "first-run setup", "", action("run again"), Kind::Setup, "Goes through the first-run questions again.", !busy);
    rows
}

/// Enter (`step` 0) or an arrow (`step` -1 or 1) on a row.
fn act(app: &mut App, ctx: &egui::Context, kind: Kind, step: i32) {
    let cycle = |len: usize, at: usize| (at as i32 + if step < 0 { -1 } else { 1 }).rem_euclid(len as i32) as usize;
    let press = step == 0;
    match kind {
        Kind::Backend(index) if press => {
            let label = agent::KNOWN[index].label;
            if let Some(found) = app.backends.iter().position(|backend| backend.label() == label) {
                app.choose_backend(found);
            }
        }
        Kind::Model => {
            let (current, all) = models(app);
            let at = all.iter().position(|model| *model == current).unwrap_or(0);
            let next = all[cycle(all.len(), at)].clone();
            if let Some(backend) = app.backends.get(app.backend_index) {
                let label = backend.label().to_owned();
                app.custom_model = false;
                if next.is_empty() {
                    app.settings.models.remove(&label);
                } else {
                    app.settings.models.insert(label, next);
                }
            }
        }
        Kind::LocalWeb => {
            app.settings.local_offline = !app.settings.local_offline;
            agent::web::set_enabled(!app.settings.local_offline);
        }
        Kind::Rescan if press => app.detect_backends(),
        Kind::Analyze => app.settings.manual_analysis = !app.settings.manual_analysis,
        Kind::PinPlace => {
            let at = PLACES.iter().position(|place| *place == app.settings.pin_place).unwrap_or(0);
            app.settings.pin_place = PLACES[cycle(PLACES.len(), at)];
        }
        Kind::PinPreview if press => {
            if let Some(appid) = app.settings.pins.keys().next().copied() {
                // Saved first: the preview reads the place from the file.
                settings::save(&app.settings);
                super::spawn_pin_overlay(&["preview", &appid.to_string()]);
            }
        }
        Kind::UnlockPreview if press => {
            if let Some(sample) = super::unlock::Unlock::sample(app) {
                sample.play(app);
            }
        }
        Kind::LiveSteam => logic::set_live_steam(app, !app.settings.live_steam),
        Kind::HomeLook => {
            let looks = ["standard", "icon grid", "terminal"];
            let at = looks.iter().position(|name| *name == look(app)).unwrap_or(0);
            let next = looks[cycle(looks.len(), at)];
            app.settings.test_look = next == "icon grid";
            app.settings.terminal_look = next == "terminal";
        }
        Kind::Update if press => {
            let next = match &app.update {
                Update::Idle | Update::Failed(_) if update::replaced() => None,
                Update::Idle | Update::UpToDate | Update::Failed(_) => Some(logic::start_check(ctx)),
                Update::Available(release) => Some(logic::start_install(ctx, release)),
                Update::Installed(_) => None,
                Update::Checking(_) | Update::Installing(..) => return,
            };
            match next {
                Some(next) => app.update = next,
                None => match update::restart() {
                    Ok(()) => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
                    Err(e) => app.update = Update::Failed(e),
                },
            }
        }
        Kind::AppMenu if press => {
            let result = if app.shortcut.unwrap_or(false) { shortcut::remove() } else { shortcut::install() };
            app.shortcut_error = result.err();
            // Read the state back from disk.
            app.shortcut = None;
        }
        Kind::DataFolder if press => {
            if let Some(dir) = paths::data_dir() {
                open_folder(&dir);
            }
        }
        Kind::Setup if press => app.show_setup = true,
        _ => {}
    }
}

pub fn show(app: &mut App, ui: &mut Ui) {
    let before = app.settings.clone();
    logic::poll_update(app);
    app.shortcut.get_or_insert_with(shortcut::is_installed);

    let version = format!("version {}", update::current());
    let mut screen = term::screen(app, ui, "~/settings", Some(&version));
    screen.title(ui, "Settings", "");
    let rows = rows(app);
    let id = egui::Id::unique("terminal-settings-row");
    let mut selected = ui.ctx().data(|data| data.get_temp::<usize>(id)).unwrap_or(0).min(rows.len() - 1);
    let mut chosen: Option<(Kind, i32)> = None;
    let mut back = false;

    if term::keys_free(ui) {
        selected = term::step(ui, selected, rows.len());
        if term::pressed(ui, Key::Tab) {
            let other = 1 - rows[selected].pane;
            selected = rows.iter().position(|row| row.pane == other).unwrap_or(selected);
        }
        let step = i32::from(term::pressed(ui, Key::ArrowRight)) - i32::from(term::pressed(ui, Key::ArrowLeft));
        if term::pressed(ui, Key::Enter) || term::pressed(ui, Key::Space) {
            chosen = Some((rows[selected].kind, 0));
        } else if step != 0 {
            chosen = Some((rows[selected].kind, step));
        }
        back = term::pressed(ui, Key::Escape);
    }

    let (left, right) = term::split(screen.body, 0.5);
    for (pane, rect) in [left, right].into_iter().enumerate() {
        let inner = term::panel(ui, rect);
        let mut y = inner.top();
        let mut group = "";
        for (index, row) in rows.iter().enumerate().filter(|(_, row)| row.pane == pane) {
            if row.group != group {
                if !group.is_empty() {
                    y += 22.0;
                }
                group = row.group;
                term::text(ui, Pos2::new(inner.left(), y + 10.0), Align2::LEFT_CENTER, group, SIZE, DIM);
                y += 30.0;
            }
            let rect = Rect::from_min_max(Pos2::new(inner.left(), y), Pos2::new(inner.right(), y + ROW));
            y += ROW;
            let picked = index == selected;
            let (response, main, quiet) = term::row(ui, rect, ("setting", index), picked, row.label);
            if response.clicked() {
                selected = index;
                chosen = Some((row.kind, 0));
            }
            let middle = rect.center().y;
            let mut x = rect.left();
            if !row.mark.is_empty() {
                x = term::text(ui, Pos2::new(x, middle), Align2::LEFT_CENTER, row.mark, SIZE, quiet).right() + 12.0;
            }
            let value_color = if picked { ON_GREEN } else { row.color };
            let value = term::text(ui, Pos2::new(rect.right(), middle), Align2::RIGHT_CENTER, &row.value, SIZE, value_color);
            let mut end = value.left() - 14.0;
            if !row.note.is_empty() {
                end = term::text(ui, Pos2::new(end, middle), Align2::RIGHT_CENTER, &row.note, SIZE, quiet).left() - 14.0;
            }
            let name = if row.usable || picked { main } else { quiet };
            term::clipped(ui, Rect::from_min_max(Pos2::new(x, rect.top()), Pos2::new(end, rect.bottom())), row.label, SIZE, name);
        }
        if pane == 1 {
            // What the chosen row does, and anything that went wrong.
            let error = match (&app.update, &app.shortcut_error, &app.steam_switch_error) {
                (Update::Failed(error), ..) => Some(error.clone()),
                (_, Some(error), _) | (_, _, Some(error)) => Some(error.clone()),
                _ => None,
            };
            let mut top = y + 26.0;
            if let Some(error) = error {
                top += term::wrapped(ui, Pos2::new(inner.left(), top), inner.width(), &error, SIZE, ORANGE) + 14.0;
            }
            term::wrapped(ui, Pos2::new(inner.left(), top), inner.width(), &rows[selected].help, SIZE, DIM);
        }
    }

    let keys = [("[Enter]", "change"), ("[←/→]", "cycle"), ("[Tab]", "next pane"), ("[Esc]", "back")];
    match screen.hints(ui, &keys, "j/k move") {
        Some(0) => chosen = Some((rows[selected].kind, 0)),
        Some(1) => chosen = Some((rows[selected].kind, 1)),
        Some(2) => {
            let other = 1 - rows[selected].pane;
            selected = rows.iter().position(|row| row.pane == other).unwrap_or(selected);
        }
        Some(3) => back = true,
        _ => {}
    }

    ui.ctx().data_mut(|data| data.insert_temp(id, selected));
    if let Some((kind, step)) = chosen {
        if rows.iter().any(|row| row.kind == kind && row.usable) {
            act(app, ui.ctx(), kind, step);
        }
    }
    if app.settings != before {
        settings::save(&app.settings);
    }
    if back {
        app.page = Page::Home;
    }
    term::follow(app, screen.crumb, None);
}
