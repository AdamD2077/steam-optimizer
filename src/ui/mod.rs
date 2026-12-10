//! The egui front end: a library grid, a page per game and the "My PC" page.

mod game;
mod library;
mod monitor;
mod my_pc;
mod optimize;
mod theme;

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui::{self, Key, Modifiers};

use crate::agent::{self, Backend, Mode};
use crate::backup::{self, Change};
use crate::install::{self, Package};
use crate::steam::{self, GamePaths};
use crate::paths;
use crate::settings::{self, Settings};
use crate::sysinfo::{self, GlInfo, SystemScan};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Page {
    Library,
    /// A game page, by appid.
    Game(u32),
    MyPc,
}

/// Result of a background system scan.
struct ScanDone {
    scan: SystemScan,
    /// Set if the scan ran but could not be saved.
    save_error: Option<String>,
}

/// What the window opens on. The default is the library.
#[derive(Debug, Default)]
pub struct Start {
    /// Open this game's page, optionally on a named tab.
    pub game: Option<(u32, Option<String>)>,
    /// Save a picture of the window to this file, then quit.
    pub screenshot: Option<PathBuf>,
}

/// A pending `--screenshot`.
struct Shot {
    path: PathBuf,
    opened: Instant,
    requested: bool,
    saved: Arc<AtomicBool>,
}

pub struct App {
    page: Page,
    /// The tab showing on a game page, and the game it belongs to.
    game_tab: (u32, game::GameTab),
    shot: Option<Shot>,
    library: steam::Scan,
    search: String,
    /// Position of the keyboard selection within the filtered game list.
    selected: usize,
    /// Scroll the selected card into view on the next frame.
    reveal_selected: bool,
    focus_search: bool,
    gl: GlInfo,
    scan: Option<SystemScan>,
    scan_rx: Option<Receiver<ScanDone>>,
    /// Problem loading or saving the scan, shown on the My PC page.
    scan_error: Option<String>,

    /// AI backends whose CLI is installed.
    backends: Vec<Arc<dyn Backend>>,
    backend_index: usize,
    mode: Mode,
    /// Frame rate target and model, remembered between runs.
    settings: Settings,
    /// The model box is open for typing a name that is not in the list.
    custom_model: bool,
    /// The current optimize run or proposal, if any.
    session: Option<optimize::Session>,
    /// Appid whose saved proposal has already been looked for.
    saved_checked: Option<u32>,
    pending_action: Option<optimize::Action>,
    /// Backups and the change journal; `None` without a data directory.
    store: Option<backup::Store>,
    /// The journal, cached; reloaded after every apply and undo.
    changes: Vec<Change>,
    journal_error: Option<String>,
    undo_errors: optimize::UndoErrors,
    /// Folders of the game last opened.
    game_paths: Option<(u32, GamePaths)>,
    /// Anti-cheat systems found for the game last looked at.
    anti_cheat: Option<(u32, Vec<String>)>,
    /// The game an Auto optimize run was asked for; a game with anti-cheat
    /// waits here for confirmation.
    wants_start: Option<u32>,
    /// Steam account picked for launch options, if not the most recent.
    account_choice: Option<String>,
    /// Waiting for Steam to exit before saving settings for this appid.
    steam_closing: Option<optimize::SteamClosing>,
    /// What the Monitor section shows for the game last looked at.
    monitor: Option<monitor::View>,
    /// Steam is running: ask before switching logging on (true) or off.
    monitor_prompt: Option<(u32, bool)>,
    monitor_error: Option<String>,
    steam_closed_by_app: bool,
    steam_error: Option<String>,

    /// A tool install in progress.
    installing: Option<(Package, Receiver<Result<(), String>>)>,
    /// How the last install ended, shown on the My PC page.
    install_result: Option<(Package, Result<(), String>)>,
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>, start: Start) -> Self {
        egui_extras::install_image_loaders(&cc.egui_ctx);
        theme::apply(&cc.egui_ctx);

        let (scan, scan_error) = match sysinfo::load() {
            Ok(scan) => (scan, None),
            Err(e) => (None, Some(e.to_string())),
        };
        let tab = start
            .game
            .as_ref()
            .and_then(|(_, tab)| game::GameTab::from_name(tab.as_deref()?))
            .unwrap_or(game::GameTab::Optimize);
        let mut app = Self {
            page: start.game.as_ref().map_or(Page::Library, |(appid, _)| Page::Game(*appid)),
            game_tab: (start.game.as_ref().map_or(0, |(appid, _)| *appid), tab),
            shot: start.screenshot.map(|path| Shot {
                path,
                opened: Instant::now(),
                requested: false,
                saved: Arc::new(AtomicBool::new(false)),
            }),
            library: steam::scan(),
            search: String::new(),
            selected: 0,
            reveal_selected: false,
            focus_search: false,
            gl: read_gl_info(cc),
            scan,
            scan_rx: None,
            scan_error,
            backends: agent::available_backends(),
            backend_index: 0,
            mode: Mode::Fidelity,
            settings: settings::load(),
            custom_model: false,
            session: None,
            saved_checked: None,
            pending_action: None,
            store: paths::data_dir().map(backup::Store::at),
            changes: Vec::new(),
            journal_error: None,
            undo_errors: optimize::UndoErrors::new(),
            game_paths: None,
            anti_cheat: None,
            wants_start: None,
            account_choice: None,
            steam_closing: None,
            monitor: None,
            monitor_prompt: None,
            monitor_error: None,
            steam_closed_by_app: false,
            steam_error: None,
            installing: None,
            install_result: None,
        };
        app.reload_changes();
        if app.scan.is_none() {
            app.start_scan(&cc.egui_ctx);
        }
        app
    }

    fn scanning(&self) -> bool {
        self.scan_rx.is_some()
    }

    fn start_scan(&mut self, ctx: &egui::Context) {
        if self.scanning() {
            return;
        }
        let (tx, rx) = mpsc::channel();
        let gl = self.gl.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let scan = sysinfo::scan(&gl);
            let save_error = sysinfo::save(&scan).err().map(|e| e.to_string());
            // The receiver is gone only if the app is closing.
            let _ = tx.send(ScanDone { scan, save_error });
            ctx.request_repaint();
        });
        self.scan_rx = Some(rx);
    }

    fn poll_scan(&mut self) {
        let Some(rx) = &self.scan_rx else { return };
        match rx.try_recv() {
            Ok(done) => {
                self.scan = Some(done.scan);
                self.scan_error = done.save_error;
                self.scan_rx = None;
            }
            Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) => {
                self.scan_error = Some("the system scan stopped unexpectedly".to_owned());
                self.scan_rx = None;
            }
        }
    }

    /// Install an optional tool with the system package manager. The
    /// desktop's password dialog (polkit) asks for permission.
    fn start_install(&mut self, package: Package, ctx: &egui::Context) {
        if self.installing.is_some() {
            return;
        }
        let plan = match install::plan_for_this_system(package) {
            Ok(plan) => plan,
            Err(e) => {
                self.install_result = Some((package, Err(e.to_string())));
                return;
            }
        };
        self.install_result = None;
        let (tx, rx) = mpsc::channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let result = install::run(&plan).map_err(|e| e.to_string());
            let _ = tx.send(result);
            ctx.request_repaint();
        });
        self.installing = Some((package, rx));
    }

    fn poll_install(&mut self, ctx: &egui::Context) {
        let Some((package, rx)) = &self.installing else { return };
        let result = match rx.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Err("the installer stopped unexpectedly".to_owned()),
        };
        let succeeded = result.is_ok();
        self.install_result = Some((*package, result));
        self.installing = None;
        if succeeded {
            // Pick up the newly installed tool and its version.
            self.start_scan(ctx);
        }
    }

    /// `--screenshot`: once the page has had time to load its images, save
    /// a picture of the window and quit.
    fn poll_screenshot(&mut self, ctx: &egui::Context) {
        let Some(shot) = &mut self.shot else { return };
        ctx.request_repaint();
        if shot.saved.load(Ordering::Relaxed) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        } else if !shot.requested && shot.opened.elapsed() > Duration::from_millis(1500) {
            shot.requested = true;
            let (path, saved) = (shot.path.clone(), Arc::clone(&shot.saved));
            ctx.request_screenshot(move |image| {
                let [width, height] = image.resolution();
                let result = image::save_buffer(
                    &path,
                    image.as_raw(),
                    width as u32,
                    height as u32,
                    image::ExtendedColorType::Rgba8,
                );
                if let Err(e) = result {
                    eprintln!("could not save {}: {e}", path.display());
                }
                saved.store(true, Ordering::Relaxed);
            });
        }
    }

    fn reload_library(&mut self) {
        self.library = steam::scan();
        self.selected = 0;
        self.game_paths = None;
        self.anti_cheat = None;
    }

    fn go_back(&mut self) {
        if matches!(self.page, Page::Game(_)) {
            self.page = Page::Library;
            self.reveal_selected = true;
        }
    }

    fn global_shortcuts(&mut self, ctx: &egui::Context) {
        let (library, my_pc, rescan, back) = ctx.input_mut(|i| {
            (
                i.consume_key(Modifiers::CTRL, Key::Num1),
                i.consume_key(Modifiers::CTRL, Key::Num2),
                i.consume_key(Modifiers::NONE, Key::F5),
                i.pointer.button_pressed(egui::PointerButton::Extra1),
            )
        });
        if library {
            self.page = Page::Library;
        }
        if my_pc {
            self.page = Page::MyPc;
        }
        if back {
            self.go_back();
        }
        if rescan {
            match self.page {
                Page::MyPc => self.start_scan(ctx),
                Page::Library => self.reload_library(),
                Page::Game(_) => {}
            }
        }
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.poll_scan();
        self.poll_optimize();
        self.poll_install(ui.ctx());
        self.poll_screenshot(ui.ctx());
        self.global_shortcuts(ui.ctx());

        egui::Panel::top("nav").show(ui, |ui| {
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().button_padding = egui::vec2(14.0, 7.0);
                ui.label(egui::RichText::new("Steam Optimizer").strong().color(theme::ACCENT));
                ui.add_space(10.0);
                let on_library = matches!(self.page, Page::Library | Page::Game(_));
                if ui
                    .selectable_label(on_library, "Library")
                    .on_hover_text("Ctrl+1")
                    .clicked()
                {
                    self.page = Page::Library;
                }
                if ui
                    .selectable_label(self.page == Page::MyPc, "My PC")
                    .on_hover_text("Ctrl+2")
                    .clicked()
                {
                    self.page = Page::MyPc;
                }
                if self.scanning() {
                    ui.add_space(8.0);
                    ui.spinner();
                    ui.weak("Scanning this PC…");
                }
            });
            ui.add_space(6.0);
        });

        egui::CentralPanel::default().show(ui, |ui| match self.page {
            Page::Library => library::show(self, ui),
            Page::Game(appid) => game::show(self, ui, appid),
            Page::MyPc => my_pc::show(self, ui),
        });
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        // Stop a running agent rather than leave it working with no window.
        if let Some(session) = &self.session {
            session.cancel();
        }
    }
}

/// Read the OpenGL renderer and version strings from the window's context.
fn read_gl_info(cc: &eframe::CreationContext<'_>) -> GlInfo {
    use eframe::glow::{self, HasContext as _};
    let Some(gl) = cc.gl.as_ref() else {
        return GlInfo::default();
    };
    let get = |name| {
        // SAFETY: eframe has made this context current on this thread before
        // calling the app creator, and both names are valid for glGetString.
        let value = unsafe { gl.get_parameter_string(name) };
        (!value.is_empty()).then_some(value)
    };
    GlInfo {
        renderer: get(glow::RENDERER),
        version: get(glow::VERSION),
    }
}

/// A two-column label/value table used by the detail pages.
fn key_value_grid(ui: &mut egui::Ui, id: &str, add_rows: impl FnOnce(&mut egui::Ui)) {
    egui::Grid::new(id)
        .num_columns(2)
        .spacing([24.0, 8.0])
        .show(ui, add_rows);
}

fn row(ui: &mut egui::Ui, label: &str, value: impl Into<egui::WidgetText>) {
    ui.weak(label);
    ui.add(egui::Label::new(value).wrap());
    ui.end_row();
}

/// Open a folder in the desktop's file manager.
fn open_folder(path: &std::path::Path) {
    // Failure (no xdg-open) is not worth interrupting the user for.
    let _ = std::process::Command::new("xdg-open")
        .arg(path)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
}
