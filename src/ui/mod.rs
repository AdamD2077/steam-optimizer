//! The egui front end: Home, the library grid, a page per game and the
//! "My PC" page, inside a shared top and bottom bar.

mod game;
mod game_page;
mod grid;
mod home;
mod library;
mod monitor;
mod my_pc;
mod optimize;
mod path;
mod settings_page;
mod setup;
mod term_game;
mod term_settings;
mod terminal;
mod theme;
mod unlock;

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui::{self, Key, Modifiers};

use crate::agent::{self, Backend};
use crate::backup::{self, Change};
use crate::install::{self, Package};
use crate::net::{Done, Fetcher, Job, Tint};
use crate::steam::achievements::{self, Achievements};
use crate::steam::{self, GamePaths};
use crate::paths;
use crate::settings::{self, Settings};
use crate::sysinfo::{self, GlInfo, SystemScan};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Page {
    Home,
    Library,
    /// A game's page, by appid: play, and its achievements.
    Game(u32),
    /// A game's Optimize, Monitor, Changes and Details tabs.
    Tools(u32),
    MyPc,
    Settings,
}

/// A GE-Proton download and install running on a worker thread.
struct ProtonJob {
    /// Which project's build it is.
    label: &'static str,
    /// Bytes downloaded so far, and the size of the whole download (0
    /// until GitHub has answered).
    done: Arc<AtomicU64>,
    total: Arc<AtomicU64>,
    rx: Receiver<Result<String, String>>,
}

impl ProtonJob {
    /// "Downloading 43%", or what it is doing otherwise.
    fn status(&self) -> String {
        let (done, total) = (self.done.load(Ordering::Relaxed), self.total.load(Ordering::Relaxed));
        match total {
            0 => "Looking for the newest build…".to_owned(),
            _ if done >= total => "Checking and unpacking…".to_owned(),
            _ => format!("Downloading {}%", done * 100 / total),
        }
    }
}

/// The newest release of each Proton project, by its label.
type ProtonNewest = BTreeMap<&'static str, Result<crate::proton_install::Release, String>>;

/// Result of a background system scan.
struct ScanDone {
    scan: SystemScan,
    /// Set if the scan ran but could not be saved.
    save_error: Option<String>,
}

/// What the app knows about a game beyond its install: read from Steam's
/// files at start, then filled in by the background workers.
#[derive(Debug, Default)]
pub(crate) struct GameInfo {
    minutes: u64,
    /// Unix seconds; 0 if never played.
    last_played: u64,
    achievements: Option<Achievements>,
    artwork: steam::Artwork,
    /// ProtonDB tier. `None` until asked; `Some(None)` when unrated.
    tier: Option<Option<String>>,
    /// Anti-cheat on Linux, from the community list; `None` if not listed.
    anticheat: Option<crate::net::AntiCheat>,
    tint: Option<Tint>,
    /// Average FPS and 1% low of the newest recorded session.
    last_session: Option<(f64, f64)>,
    /// What the AI's newest plan says holds the game back.
    finding: Option<String>,
    /// A session was recorded since the app started and is not analyzed.
    new_session: bool,
    /// The AI made a proposal and none of it has been applied.
    proposal_waiting: bool,
}

/// What the window opens on. The default is Home.
#[derive(Debug, Default)]
pub struct Start {
    /// Open this game's page, optionally on a named tab.
    pub game: Option<(u32, Option<String>)>,
    /// Open "library" or "pc" instead of Home.
    pub page: Option<String>,
    /// Save a picture of the window to this file, then quit.
    pub screenshot: Option<PathBuf>,
}

/// The index of the backend the user chose, or the first one.
fn preferred_backend(backends: &[Arc<dyn Backend>], wanted: Option<&str>) -> usize {
    wanted
        .and_then(|wanted| backends.iter().position(|backend| backend.label() == wanted))
        .unwrap_or(0)
}

/// How often the recordings folder is checked for a finished session.
const WATCH_EVERY: Duration = Duration::from_secs(5);
/// A recording untouched for this long is no longer being written.
const SETTLE_SECONDS: u64 = 5;

/// The newest recorded session of a game, summarised off the UI thread.
struct SessionNote {
    appid: u32,
    fps: f64,
    low: f64,
    seconds: f64,
    /// It ended while the app was open.
    fresh: bool,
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
    /// Where Escape on a game page returns to.
    back_to: Page,
    /// A game's Optimize screen was opened from its own page, so Back
    /// returns there and not to Home or the Library.
    tools_from_game: bool,
    home: home::State,
    game_view: game_page::State,
    /// AI guides and the achievement path.
    path: path::State,
    /// Achievement pictures that have been downloaded, by game and file name.
    icons: HashMap<(u32, String), PathBuf>,
    info: HashMap<u32, GameInfo>,
    no_info: GameInfo,
    fetcher: Fetcher,
    sessions_rx: Option<Receiver<SessionNote>>,
    /// Dropped to stop the thread that watches for new sessions.
    sessions_alive: Arc<()>,
    /// Newly earned achievements from the stats watcher, and the pop-ups
    /// waiting to be shown.
    unlock_rx: Option<Receiver<unlock::Change>>,
    unlocks: std::collections::VecDeque<unlock::Unlock>,
    /// Previews playing over the screen; one that fails comes back to
    /// the window.
    unlock_tries: Vec<(Receiver<bool>, unlock::Unlock)>,
    /// The process that shows pinned achievements over a running game.
    pin_overlay: Option<std::process::Child>,
    /// The page drawn last frame, to see a change of page.
    last_page: Option<(Page, game::GameTab)>,
    /// `--screenshot <file> unlock`: show a sample pop-up.
    sample_unlock: bool,
    /// Show the test look for this run, whatever Settings says.
    force_grid: bool,
    force_terminal: bool,
    /// The game last asked to start, when, and how that went.
    launch: Option<(u32, Result<Instant, String>)>,
    focus_top_search: bool,
    reload_info: bool,
    running: Option<(u32, Instant, bool)>,
    /// The tab showing on a game page, and the game it belongs to.
    game_tab: (u32, game::GameTab),
    shot: Option<Shot>,
    library: steam::Scan,
    search: String,
    /// Position of the keyboard selection within the filtered game list.
    selected: usize,
    library_sort: library::Sort,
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
    /// The run waiting in `wants_start` is a repair, not a tuning run.
    wants_fix: bool,
    /// Steam account picked for launch options, if not the most recent.
    account_choice: Option<String>,
    /// Waiting for Steam to exit before saving settings for this appid.
    steam_closing: Option<optimize::SteamClosing>,
    /// What the Monitor section shows for the game last looked at.
    monitor: Option<monitor::View>,
    /// Steam is running: ask before switching logging on (true) or off.
    monitor_prompt: Option<(u32, monitor::Launch)>,
    monitor_error: Option<String>,
    steam_closed_by_app: bool,
    steam_error: Option<String>,
    /// Whether the app is in the desktop's app menu, and the last error
    /// from adding or removing it. Read from disk when Settings opens.
    shortcut: Option<bool>,
    shortcut_error: Option<String>,
    /// Why the "save while Steam runs" switch could not be changed.
    steam_switch_error: Option<String>,
    /// The Update card on the Settings page.
    update: settings_page::Update,
    /// "Steam" or "Heroic": the launcher last asked to close.
    launcher_name: &'static str,

    /// A tool install in progress.
    installing: Option<(Package, Receiver<Result<(), String>>)>,
    /// How the last install ended, shown on the My PC page.
    install_result: Option<(Package, Result<(), String>)>,
    /// A GE-Proton download in progress.
    proton_jobs: Vec<ProtonJob>,
    /// The newest release of each project, once asked for, and the
    /// question while it is out.
    proton_newest: Option<ProtonNewest>,
    proton_check: Option<Receiver<ProtonNewest>>,
    /// How the last GE-Proton install ended: the build's name, or why not.
    proton_results: BTreeMap<&'static str, Result<String, String>>,
    /// A save backup in progress, by appid.
    save_job: Option<(u32, Receiver<Result<crate::saves::Summary, String>>)>,
    save_result: Option<(u32, Result<crate::saves::Summary, String>)>,
    /// The first-run setup screen is up instead of the app.
    show_setup: bool,
    setup: setup::State,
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
        let backends = agent::available_backends();
        let saved = settings::load();
        crate::steam::remote::set_enabled(saved.live_steam);
        agent::web::set_enabled(!saved.local_offline);
        // First run: nothing was ever chosen. People who already picked an
        // AI before this screen existed are not asked again.
        let setup_page = start.page.as_deref().and_then(|page| page.strip_prefix("setup"));
        let show_setup = setup_page.is_some() || (!saved.setup_done && saved.backend.is_none());
        let mut app = Self {
            page: match (&start.game, start.page.as_deref()) {
                (Some((appid, Some(tab))), _) if tab == "path" || tab == "guide" => Page::Game(*appid),
                (Some((appid, Some(_))), _) => Page::Tools(*appid),
                (Some((appid, None)), _) => Page::Game(*appid),
                (None, Some("library")) => Page::Library,
                (None, Some("pc")) => Page::MyPc,
                (None, Some("settings")) => Page::Settings,
                (None, Some(page)) if page.starts_with("setup") => Page::Home,
                _ => Page::Home,
            },
            back_to: Page::Home,
            tools_from_game: false,
            home: home::State::default(),
            game_view: game_page::State::default(),
            path: match &start.game {
                Some((appid, Some(tab))) if tab == "path" || tab == "guide" => {
                    path::State::opened(*appid, tab == "path")
                }
                _ => path::State::default(),
            },
            icons: HashMap::new(),
            info: HashMap::new(),
            no_info: GameInfo::default(),
            fetcher: {
                let ctx = cc.egui_ctx.clone();
                Fetcher::new(move || ctx.request_repaint())
            },
            sessions_rx: None,
            sessions_alive: Arc::new(()),
            unlock_rx: None,
            unlocks: std::collections::VecDeque::new(),
            unlock_tries: Vec::new(),
            last_page: None,
            // Not for a picture of the window: nothing should outlive it.
            pin_overlay: start
                .screenshot
                .is_none()
                .then(|| spawn_pin_overlay(&["for", &std::process::id().to_string()]))
                .flatten(),
            sample_unlock: start.page.as_deref() == Some("unlock"),
            force_grid: start.page.as_deref() == Some("grid"),
            force_terminal: start.page.as_deref() == Some("terminal")
                || std::env::var_os("STEAM_OPTIMIZER_LOOK").is_some_and(|look| look == "terminal"),
            launch: None,
            focus_top_search: false,
            reload_info: false,
            running: None,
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
            library_sort: library::Sort::default(),
            reveal_selected: false,
            focus_search: false,
            gl: read_gl_info(cc),
            scan,
            scan_rx: None,
            scan_error,
            backend_index: preferred_backend(&backends, saved.backend.as_deref()),
            backends,
            settings: saved,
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
            wants_fix: false,
            account_choice: None,
            steam_closing: None,
            monitor: None,
            monitor_prompt: None,
            monitor_error: None,
            steam_closed_by_app: false,
            steam_error: None,
            shortcut: None,
            shortcut_error: None,
            steam_switch_error: None,
            update: settings_page::Update::Idle,
            launcher_name: "Steam",
            installing: None,
            install_result: None,
            proton_jobs: Vec::new(),
            proton_newest: None,
            proton_check: None,
            proton_results: BTreeMap::new(),
            save_job: None,
            save_result: None,
            show_setup,
            // "setup2" and "setup3" open on the later steps, for pictures.
            setup: setup::State::at(setup_page.and_then(|step| step.parse::<usize>().ok()).map_or(0, |n| n.saturating_sub(1))),
        };
        app.reload_changes();
        app.load_info(&cc.egui_ctx);
        if app.scan.is_none() {
            app.start_scan(&cc.egui_ctx);
        }
        app
    }

    fn info(&self, appid: u32) -> &GameInfo {
        self.info.get(&appid).unwrap_or(&self.no_info)
    }

    /// The game's own dark colour, for backgrounds.
    fn tint(&self, appid: u32) -> egui::Color32 {
        self.info(appid)
            .tint
            .map_or(egui::Color32::from_rgb(0x1B, 0x16, 0x40), |t| theme::rgb(t.dark))
    }

    /// Read play time, achievements and artwork for every game from
    /// Steam's files, and start the background work for the rest.
    fn load_info(&mut self, ctx: &egui::Context) {
        self.info.clear();
        // Each Steam install's config is parsed once, not once per game.
        let mut roots: HashMap<PathBuf, (Option<String>, Option<steam::vdf::Document>)> =
            HashMap::new();
        for game in &self.library.games {
            let (account, local) = roots.entry(game.steam_root.clone()).or_insert_with(|| {
                let account = steam::config::accounts(&game.steam_root).into_iter().next();
                let local = account.as_ref().and_then(|a| steam::config::read(&a.localconfig).ok());
                (account.map(|a| a.id), local)
            });
            let (minutes, played) = match &game.heroic {
                Some(entry) => (entry.minutes, 0),
                None => local.as_ref().map_or((0, 0), |doc| steam::config::play_stats(doc, game.appid)),
            };
            let artwork = steam::find_artwork(&game.steam_root, game.appid);
            let picture = artwork
                .header
                .clone()
                .or_else(|| game.cover.as_ref().map(|c| c.path.clone()));
            if let Some(image) = picture {
                self.fetcher.request(Job::Tint { appid: game.appid, image });
            }
            let finding = optimize::saved_finding(game.appid);
            let waiting = finding.is_some() && !self.changes.iter().any(|c| c.appid == game.appid);
            self.info.insert(
                game.appid,
                GameInfo {
                    minutes,
                    last_played: played.max(game.last_played),
                    achievements: achievements::load(&game.steam_root, account.as_deref(), game.appid),
                    artwork,
                    proposal_waiting: waiting,
                    finding: finding.filter(|finding| !finding.is_empty()),
                    ..GameInfo::default()
                },
            );
        }

        let watched = self
            .library
            .games
            .iter()
            .map(|game| unlock::Watched {
                appid: game.appid,
                name: game.name.clone(),
                steam_root: game.steam_root.clone(),
                account: roots.get(&game.steam_root).and_then(|(account, _)| account.clone()),
            })
            .collect();

        // Recorded sessions can be large files: summarise them off the UI thread.
        let appids: Vec<u32> = self.library.games.iter().map(|g| g.appid).collect();
        let (tx, rx) = mpsc::channel();
        let unlock_ctx = ctx.clone();
        let ctx = ctx.clone();
        // A new watcher replaces the old one, which sees this and stops.
        self.sessions_alive = Arc::new(());
        let alive = Arc::downgrade(&self.sessions_alive);
        std::thread::spawn(move || {
            // The newest recording seen per game, by its modification time.
            let mut seen: HashMap<u32, u64> = HashMap::new();
            let mut first = true;
            while alive.upgrade().is_some() {
                for &appid in &appids {
                    let Ok(dir) = crate::monitor::log_dir(appid) else { continue };
                    let Some(newest) = crate::monitor::logs(&dir).into_iter().next() else { continue };
                    if seen.get(&appid) == Some(&newest.modified) {
                        continue;
                    }
                    // A recording is finished once the game has quit; until
                    // then the file is still being written.
                    let settled = paths::now().saturating_sub(newest.modified) >= SETTLE_SECONDS;
                    if !first && (!settled || steam::config::is_game_running(appid)) {
                        continue;
                    }
                    seen.insert(appid, newest.modified);
                    if let Ok(stats) = crate::monitor::read_stats(&newest) {
                        let note = SessionNote {
                            appid,
                            fps: stats.fps_avg,
                            low: stats.fps_low_1,
                            seconds: stats.duration_s,
                            fresh: !first,
                        };
                        if tx.send(note).is_err() {
                            return;
                        }
                        ctx.request_repaint();
                    }
                }
                first = false;
                std::thread::sleep(WATCH_EVERY);
            }
        });
        self.sessions_rx = Some(rx);
        // The same lifetime as the session watcher: a reload replaces both.
        self.unlock_rx = Some(unlock::watch(watched, Arc::downgrade(&self.sessions_alive), unlock_ctx));
    }

    /// Take in what the background workers have finished.
    fn poll_background(&mut self, ctx: &egui::Context) {
        path::poll(self);
        for done in self.fetcher.poll() {
            match done {
                Done::Percentages(appid, percentages) => {
                    if let Some(list) = self.info.get_mut(&appid).and_then(|i| i.achievements.as_mut()) {
                        achievements::apply_percentages(list, &percentages);
                    }
                }
                Done::ProtonDb(appid, tier) => {
                    if let Some(info) = self.info.get_mut(&appid) {
                        info.tier = Some(tier);
                    }
                }
                Done::AntiCheat(appid, found) => {
                    if let Some(info) = self.info.get_mut(&appid) {
                        info.anticheat = found;
                    }
                }
                Done::Tint { appid, tint } => {
                    if let Some(info) = self.info.get_mut(&appid) {
                        info.tint = Some(tint);
                    }
                }
                Done::Icon { appid, name, path } => {
                    self.icons.insert((appid, name), path);
                }
            }
        }
        let changes: Vec<unlock::Change> =
            self.unlock_rx.as_ref().map(|rx| rx.try_iter().collect()).unwrap_or_default();
        for change in changes {
            unlock::take(self, change);
        }
        let notes: Vec<SessionNote> =
            self.sessions_rx.as_ref().map(|rx| rx.try_iter().collect()).unwrap_or_default();
        for note in notes {
            if let Some(info) = self.info.get_mut(&note.appid) {
                info.last_session = Some((note.fps, note.low));
            }
            if note.fresh {
                self.session_ended(note.appid, note.seconds, ctx);
            }
        }
    }

    /// Whether the game is running, checked at most every two seconds:
    /// the answer comes from reading every process's environment.
    fn is_running(&mut self, appid: u32) -> bool {
        match self.running {
            Some((id, at, running)) if id == appid && at.elapsed() < Duration::from_secs(2) => running,
            _ => {
                let running = self.library.games.iter().find(|g| g.appid == appid).is_some_and(steam::Game::is_running);
                self.running = Some((appid, Instant::now(), running));
                running
            }
        }
    }

    /// Ask Steam, or Heroic, to start a game.
    fn play(&mut self, appid: u32) {
        let Some(game) = self.library.games.iter().find(|g| g.appid == appid) else { return };
        let result = match &game.heroic {
            Some(entry) => crate::heroic::launch(entry),
            None => {
                let Some(root) = self.library.roots.iter().find(|r| r.path == game.steam_root) else { return };
                steam::config::launch_game(root, appid)
            }
        };
        let result = result
            .map(|()| Instant::now())
            .map_err(|e| e.to_string());
        self.launch = Some((appid, result));
    }

    fn open_game(&mut self, appid: u32) {
        if matches!(self.page, Page::Home | Page::Library) {
            self.back_to = self.page;
        }
        self.page = Page::Game(appid);
        self.home.focus = Some(appid);
    }

    /// Open a game's Optimize, Monitor, Changes or Details tab.
    fn open_tools(&mut self, appid: u32, tab: game::GameTab) {
        if matches!(self.page, Page::Home | Page::Library) {
            self.back_to = self.page;
        }
        self.tools_from_game = matches!(self.page, Page::Game(_));
        self.page = Page::Tools(appid);
        self.home.focus = Some(appid);
        self.game_tab = (appid, tab);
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

    /// Download and unpack the newest GE-Proton on a worker thread.
    /// The download of one project's build that is running, if any.
    fn proton_job(&self, label: &str) -> Option<&ProtonJob> {
        self.proton_jobs.iter().find(|job| job.label == label)
    }

    /// Ask GitHub, once per run or when `again`, for every project's
    /// newest release.
    fn check_proton(&mut self, again: bool, ctx: &egui::Context) {
        if self.proton_check.is_some() || (self.proton_newest.is_some() && !again) {
            return;
        }
        let (tx, rx) = mpsc::channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let newest: ProtonNewest = std::thread::scope(|scope| {
                let asked: Vec<_> = crate::proton_install::SOURCES
                    .iter()
                    .map(|source| (source.label, scope.spawn(|| crate::proton_install::latest(source))))
                    .collect();
                asked
                    .into_iter()
                    .map(|(label, handle)| {
                        (label, handle.join().unwrap_or_else(|_| Err("the check stopped unexpectedly".to_owned())))
                    })
                    .collect()
            });
            let _ = tx.send(newest);
            ctx.request_repaint();
        });
        self.proton_check = Some(rx);
    }

    /// Download one project's newest build. Several can run at once.
    fn start_proton_install(&mut self, source: &'static crate::proton_install::Source, ctx: &egui::Context) {
        if self.proton_job(source.label).is_some() {
            return;
        }
        self.proton_results.remove(source.label);
        let (Some(root), Some(data)) = (self.library.roots.first(), paths::data_dir()) else {
            self.proton_results.insert(source.label, Err("No Steam install was found.".to_owned()));
            return;
        };
        let tools_dir = root.path.join("compatibilitytools.d");
        let work_dir = data.join("cache").join("proton");
        // The release that was shown is the one to install.
        let known = self.proton_newest.as_ref().and_then(|newest| newest.get(source.label)?.clone().ok());
        let done = Arc::new(AtomicU64::new(0));
        let total = Arc::new(AtomicU64::new(0));
        let (tx, rx) = mpsc::channel();
        let (ctx, done_bytes, total_bytes) = (ctx.clone(), Arc::clone(&done), Arc::clone(&total));
        std::thread::spawn(move || {
            let release = known.map_or_else(|| crate::proton_install::latest(source), Ok);
            let result = release.and_then(|release| {
                total_bytes.store(release.bytes, Ordering::Relaxed);
                crate::proton_install::install(&release, &tools_dir, &work_dir, &done_bytes)
            });
            let _ = tx.send(result);
            ctx.request_repaint();
        });
        self.proton_jobs.push(ProtonJob { label: source.label, done, total, rx });
    }

    /// Back up one game's saves with Ludusavi on a worker thread.
    fn start_save_backup(&mut self, appid: u32, ctx: &egui::Context) {
        if self.save_job.is_some() {
            return;
        }
        self.save_result = None;
        let prefix = self.find_game(appid).and_then(|game| game.compatdata.map(|dir| dir.join("pfx")));
        let (tx, rx) = mpsc::channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(crate::saves::backup(appid, prefix.as_deref()));
            ctx.request_repaint();
        });
        self.save_job = Some((appid, rx));
    }

    fn poll_tools(&mut self, ctx: &egui::Context) {
        if let Some(rx) = &self.proton_check {
            match rx.try_recv() {
                Ok(newest) => {
                    self.proton_newest = Some(newest);
                    self.proton_check = None;
                }
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => self.proton_check = None,
            }
        }
        let mut installed = false;
        let mut running = Vec::new();
        for job in std::mem::take(&mut self.proton_jobs) {
            match job.rx.try_recv() {
                Ok(result) => {
                    installed |= result.is_ok();
                    self.proton_results.insert(job.label, result);
                }
                Err(TryRecvError::Empty) => running.push(job),
                Err(TryRecvError::Disconnected) => {
                    self.proton_results.insert(job.label, Err("The download stopped unexpectedly.".to_owned()));
                }
            }
        }
        self.proton_jobs = running;
        if !self.proton_jobs.is_empty() {
            ctx.request_repaint_after(std::time::Duration::from_millis(300));
        }
        if installed {
            // Or the new build would not be listed until the next rescan.
            self.start_scan(ctx);
        }
        if let Some((appid, rx)) = &self.save_job {
            let result = match rx.try_recv() {
                Ok(result) => result,
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => Err("The backup stopped unexpectedly.".to_owned()),
            };
            self.save_result = Some((*appid, result));
            self.save_job = None;
        }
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
        } else if !shot.requested && shot.opened.elapsed() > shot_delay() {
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
        self.reload_info = true;
        self.selected = 0;
        self.game_paths = None;
        self.anti_cheat = None;
    }

    fn go_back(&mut self) {
        match self.page {
            Page::Tools(appid) if self.tools_from_game => self.page = Page::Game(appid),
            Page::Tools(_) => {
                self.page = self.back_to;
                self.reveal_selected = true;
            }
            Page::Game(_) => {
                self.page = self.back_to;
                self.reveal_selected = true;
            }
            _ => {}
        }
    }

    fn global_shortcuts(&mut self, ctx: &egui::Context) {
        let (home, library, my_pc, settings, rescan, back) = ctx.input_mut(|i| {
            (
                i.consume_key(Modifiers::CTRL, Key::Num1),
                i.consume_key(Modifiers::CTRL, Key::Num2),
                i.consume_key(Modifiers::CTRL, Key::Num3),
                i.consume_key(Modifiers::CTRL, Key::Num4),
                i.consume_key(Modifiers::NONE, Key::F5),
                i.pointer.button_pressed(egui::PointerButton::Extra1),
            )
        });
        if home {
            self.page = Page::Home;
        }
        if library {
            self.page = Page::Library;
        }
        if my_pc {
            self.page = Page::MyPc;
        }
        if settings {
            self.page = Page::Settings;
        }
        if back {
            self.go_back();
        }
        if rescan {
            match self.page {
                Page::MyPc => self.start_scan(ctx),
                Page::Home | Page::Library => self.reload_library(),
                Page::Settings => self.detect_backends(),
                Page::Game(_) | Page::Tools(_) => {}
            }
        }
    }

    /// Use the backend at `index` from now on, and remember it.
    fn choose_backend(&mut self, index: usize) {
        if let Some(backend) = self.backends.get(index) {
            self.backend_index = index;
            self.settings.backend = Some(backend.label().to_owned());
            settings::save(&self.settings);
        }
    }

    /// Look for the AI tools again, keeping the chosen one if it is still there.
    fn detect_backends(&mut self) {
        if self.ai_busy() {
            return;
        }
        self.backends = agent::available_backends();
        self.backend_index = preferred_backend(&self.backends, self.settings.backend.as_deref());
    }

    /// An AI run of any kind is in progress.
    fn ai_busy(&self) -> bool {
        self.session.as_ref().is_some_and(|s| s.is_running()) || self.path.busy()
    }
}

impl App {
    fn top_bar(&mut self, ui: &mut egui::Ui, fill: egui::Color32) {
        let focused = home::focused(self).map(|g| g.appid);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            ui.label(
                egui::RichText::new("Steam Optimizer")
                    .font(theme::title_font(18.0))
                    .color(theme::TEXT),
            );
            ui.add_space(16.0);
            let on_tools = matches!(self.page, Page::Tools(_));
            // The white pill behind the chosen page slides between them.
            let slot = ui.painter().add(egui::Shape::Noop);
            let chosen_id = egui::Id::unique("nav-chosen");
            ui.ctx().data_mut(|data| data.remove::<egui::Rect>(chosen_id));
            if pill(ui, "Home", self.page == Page::Home).on_hover_text("Ctrl+1").clicked() {
                self.page = Page::Home;
            }
            if pill(ui, "Library", self.page == Page::Library).on_hover_text("Ctrl+2").clicked() {
                self.page = Page::Library;
            }
            // Achievements and Monitor belong to a game: they open the
            // focused one.
            let tab = self.game_tab.1;
            let on_monitor = on_tools && tab == game::GameTab::Monitor;
            if pill(ui, "Achievements", matches!(self.page, Page::Game(_))).clicked() {
                if let Some(appid) = focused {
                    self.open_game(appid);
                }
            }
            if pill(ui, "Monitor", on_monitor).clicked() {
                if let Some(appid) = focused {
                    self.open_tools(appid, game::GameTab::Monitor);
                }
            }
            if pill(ui, "My PC", self.page == Page::MyPc).on_hover_text("Ctrl+3").clicked() {
                self.page = Page::MyPc;
            }
            if pill(ui, "Settings", self.page == Page::Settings).on_hover_text("Ctrl+4").clicked() {
                self.page = Page::Settings;
            }
            if let Some(chosen) = ui.ctx().data(|data| data.get_temp::<egui::Rect>(chosen_id)) {
                let ctx = ui.ctx();
                let left = ctx.animate_value_with_time(chosen_id.with("left"), chosen.left(), 0.20);
                let right = ctx.animate_value_with_time(chosen_id.with("right"), chosen.right(), 0.20);
                let rect = egui::Rect::from_x_y_ranges(left..=right, chosen.y_range());
                ui.painter().set(slot, egui::Shape::rect_filled(rect, egui::CornerRadius::same(20), theme::TEXT));
            }

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                let running = self.ai_busy();
                let (text, color) = if running {
                    ("AI WORKING", theme::ACCENT_LIGHT)
                } else if self.backends.is_empty() {
                    ("AI OFF", theme::MUTED)
                } else {
                    ("AI READY", theme::GREEN)
                };
                let soft = theme::mix(fill, egui::Color32::WHITE, 0.78);
                let status = ui
                    .label(egui::RichText::new(text).font(theme::mono(12.0)).color(soft))
                    .on_hover_text(match self.backends.get(self.backend_index) {
                        Some(backend) => format!("Using {}. Change it in Settings.", backend.label()),
                        None => "No AI tool was found. See Settings.".to_owned(),
                    });
                let dot = egui::pos2(status.rect.left() - 10.0, status.rect.center().y);
                ui.painter().circle_filled(dot, 4.0, color);
                ui.add_space(20.0);
                if self.scanning() {
                    ui.spinner();
                }

                // On the library page the grid has its own search box.
                if !matches!(self.page, Page::Library | Page::Game(_)) {
                    let id = ui.make_persistent_id("top_search");
                    let slash = ui.memory(|m| m.focused().is_none())
                        && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Slash));
                    ui.scope(|ui| {
                        let visuals = ui.visuals_mut();
                        for state in [
                            &mut visuals.widgets.inactive,
                            &mut visuals.widgets.hovered,
                            &mut visuals.widgets.active,
                        ] {
                            state.corner_radius = egui::CornerRadius::same(22);
                            state.bg_stroke = egui::Stroke::NONE;
                        }
                        visuals.selection.stroke = egui::Stroke::new(1.0, theme::ACCENT);
                        let response = ui.add(
                            egui::TextEdit::singleline(&mut self.search)
                                .id(id)
                                .hint_text("Search")
                                .desired_width(190.0)
                                .margin(egui::Margin::symmetric(16, 12))
                                .background_color(theme::mix(fill, egui::Color32::WHITE, 0.10)),
                        );
                        if slash || std::mem::take(&mut self.focus_top_search) {
                            response.request_focus();
                        }
                        // Typing a name carries on in the library grid.
                        if response.changed() && !self.search.trim().is_empty() {
                            self.page = Page::Library;
                            self.selected = 0;
                            self.focus_search = true;
                        }
                    });
                }
            });
        });
    }

    fn bottom_bar(&mut self, ui: &mut egui::Ui) {
        let hints: &[(&str, &str)] = match self.page {
            Page::Home => &[("Enter", "Play"), ("O", "Optimize"), ("A", "Achievements"), ("/", "Search")],
            Page::Library => &[("Enter", "Open"), ("/", "Search"), ("F5", "Rescan")],
            Page::Game(_) => &[
                ("Enter", "Play"),
                ("O", "Optimize"),
                ("P", "Path"),
                ("↑↓", "Games"),
                ("/", "Search"),
                ("Esc", "Back"),
            ],
            Page::Tools(_) => &[("←→", "Level"), ("Esc", "Back")],
            Page::MyPc => &[("F5", "Rescan")],
            Page::Settings => &[("F5", "Look for AI tools again")],
        };
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            for (key, action) in hints {
                egui::Frame::new()
                    .fill(theme::RAISED)
                    .corner_radius(egui::CornerRadius::same(6))
                    .inner_margin(egui::Margin::symmetric(8, 3))
                    .show(ui, |ui| {
                        ui.label(egui::RichText::new(*key).font(theme::mono(12.0)).color(theme::TEXT));
                    });
                ui.label(egui::RichText::new(*action).color(theme::MUTED));
                ui.add_space(16.0);
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let summary = self.hardware_summary();
                let label = egui::Label::new(
                    egui::RichText::new(summary).font(theme::mono(12.0)).color(theme::MUTED),
                )
                .sense(egui::Sense::click());
                if ui.add(label).on_hover_text("Open My PC").clicked() {
                    self.page = Page::MyPc;
                }
            });
        });
    }

    /// "RX 9070 XT · 32 GB".
    fn hardware_summary(&self) -> String {
        let Some(scan) = &self.scan else {
            return "SCANNING THIS PC".to_owned();
        };
        let mut parts = Vec::new();
        let renderer = scan.graphics.gl_renderer.as_deref().or_else(|| {
            scan.gpus.iter().find(|g| !g.boot_gpu || scan.gpus.len() == 1)?.name.as_deref()
        });
        if let Some(name) = renderer {
            parts.push(short_gpu(name));
        }
        if scan.ram_mb > 0 {
            // Reported memory is a little under the installed amount.
            parts.push(format!("{} GB", (scan.ram_mb as f64 / 1024.0 / 4.0).ceil() as u64 * 4));
        }
        parts.join(" · ").to_uppercase()
    }
}

/// "AMD Radeon RX 9070 XT (radeonsi, ...)" -> "RX 9070 XT".
pub(super) fn short_gpu(name: &str) -> String {
    let name = name.split(" (").next().unwrap_or(name);
    let mut words: Vec<&str> = name.split_whitespace().collect();
    words.retain(|w| !matches!(*w, "AMD" | "Radeon" | "NVIDIA" | "GeForce" | "Intel(R)" | "Graphics"));
    if words.is_empty() { name.to_owned() } else { words.join(" ") }
}

/// A rounded tab in the top bar.
fn pill(ui: &mut egui::Ui, text: &str, selected: bool) -> egui::Response {
    let color = if selected { theme::ON_LIGHT } else { egui::Color32::from_rgb(0xD9, 0xD6, 0xF0) };
    let font = if selected { theme::semibold(14.5) } else { theme::body(14.5) };
    let galley = ui.painter().layout_no_wrap(text.to_owned(), font, color);
    let size = egui::vec2(galley.size().x + 36.0, 40.0);
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click());
    let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
    let radius = egui::CornerRadius::same(20);
    let hover = ui.ctx().animate_bool_with_time(response.id, response.hovered() || response.has_focus(), 0.12);
    if selected {
        // The bar paints the pill itself, so it can slide.
        ui.ctx().data_mut(|data| data.insert_temp(egui::Id::unique("nav-chosen"), rect));
    } else if hover > 0.0 {
        ui.painter().rect_filled(rect, radius, egui::Color32::from_white_alpha((22.0 * hover) as u8));
    }
    ui.painter().galley(rect.center() - galley.size() / 2.0, galley, color);
    response
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.poll_scan();
        self.poll_optimize();
        self.poll_install(ui.ctx());
        self.poll_tools(ui.ctx());
        if self.show_setup {
            egui::CentralPanel::default()
                .frame(egui::Frame::new().fill(theme::BACKGROUND))
                .show(ui, |ui| setup::show(self, ui));
            self.poll_screenshot(ui.ctx());
            return;
        }
        self.poll_screenshot(ui.ctx());
        self.global_shortcuts(ui.ctx());

        self.poll_background(ui.ctx());
        if std::mem::take(&mut self.reload_info) {
            self.load_info(ui.ctx());
        }
        if self.sample_unlock && !self.info.is_empty() {
            self.sample_unlock = false;
            self.unlocks.extend(unlock::Unlock::sample(self));
        }
        unlock::show(self, ui.ctx());

        // The terminal look: each of its screens is one page of text.
        let terminal = (self.settings.terminal_look || self.force_terminal) && !self.force_grid;
        // A game's Optimize screen has one too; its details stay in the
        // standard look, one key away.
        let details_id = egui::Id::unique("terminal-details");
        let optimize = match self.page {
            Page::Tools(appid) if self.game_tab == (appid, game::GameTab::Optimize) => {
                ui.ctx().data(|data| data.get_temp::<u32>(details_id)) != Some(appid)
            }
            _ => {
                ui.ctx().data_mut(|data| data.remove::<u32>(details_id));
                false
            }
        };
        if terminal && (optimize || matches!(self.page, Page::Home | Page::Settings | Page::Game(_))) {
            if self.last_page != Some((self.page, self.game_tab.1)) {
                self.last_page = Some((self.page, self.game_tab.1));
                theme::restart_enter(ui.ctx());
            }
            egui::CentralPanel::default().frame(egui::Frame::new().fill(terminal::PAGE)).show(ui, |ui| {
                ui.multiply_opacity(theme::enter(ui, 0));
                match self.page {
                    Page::Settings => term_settings::show(self, ui),
                    Page::Game(appid) => term_game::show(self, ui, appid),
                    Page::Tools(appid) => {
                        let Some(game) = self.library.games.iter().find(|g| g.appid == appid).cloned() else {
                            self.page = Page::Home;
                            return;
                        };
                        optimize::prepare(self, &game);
                        if optimize::terminal_page(self, ui, &game) {
                            ui.ctx().data_mut(|data| data.insert_temp(details_id, appid));
                        }
                        optimize::handle_action(self, &game, ui.ctx());
                    }
                    _ => terminal::show(self, ui),
                }
            });
            return;
        }

        // The test look: Home is only the grid, with no bars around it.
        if self.page == Page::Home && (self.settings.test_look || self.force_grid) {
            if self.last_page != Some((self.page, self.game_tab.1)) {
                self.last_page = Some((self.page, self.game_tab.1));
                theme::restart_enter(ui.ctx());
            }
            egui::CentralPanel::default().frame(egui::Frame::new().fill(grid::PAGE)).show(ui, |ui| {
                ui.multiply_opacity(theme::enter(ui, 0));
                grid::show(self, ui);
            });
            return;
        }

        // The top of Home takes the focused game's colour.
        let bar_fill = match self.page {
            Page::Home => home::focused(self).map_or(theme::BACKGROUND, |g| home::hero_tint(self.tint(g.appid))),
            _ => theme::BACKGROUND,
        };
        egui::Panel::top("nav")
            .frame(egui::Frame::new().fill(bar_fill).inner_margin(egui::Margin::symmetric(48, 14)))
            .show_separator_line(false)
            .show(ui, |ui| self.top_bar(ui, bar_fill));
        egui::Panel::bottom("hints")
            .frame(egui::Frame::new().fill(theme::PANEL).inner_margin(egui::Margin::symmetric(48, 12)))
            .show_separator_line(false)
            .show(ui, |ui| self.bottom_bar(ui));

        let frame = match self.page {
            Page::Home | Page::Game(_) => egui::Frame::new().fill(theme::BACKGROUND),
            Page::Library => egui::Frame::new()
                .fill(theme::BACKGROUND)
                .inner_margin(egui::Margin { left: 48, right: 24, top: 8, bottom: 0 }),
            _ => egui::Frame::new().fill(theme::BACKGROUND).inner_margin(egui::Margin::symmetric(24, 8)),
        };
        // A game's tabs count as pages of their own.
        let view = (self.page, self.game_tab.1);
        if self.last_page != Some(view) {
            self.last_page = Some(view);
            theme::restart_enter(ui.ctx());
        }
        egui::CentralPanel::default().frame(frame).show(ui, |ui| {
            // A new page fades in and settles upward.
            let arrived = theme::enter(ui, 0);
            ui.multiply_opacity(arrived);
            ui.add_space((1.0 - arrived) * 14.0);
            match self.page {
                Page::Home => home::show(self, ui),
                Page::Library => library::show(self, ui),
                Page::Game(appid) => game_page::show(self, ui, appid),
                Page::Tools(appid) => game::show(self, ui, appid),
                Page::MyPc => my_pc::show(self, ui),
                Page::Settings => settings_page::show(self, ui),
            }
        });
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        // Stop a running agent rather than leave it working with no window.
        if let Some(session) = &self.session {
            session.cancel();
        }
        if let Some(mut overlay) = self.pin_overlay.take() {
            let _ = overlay.kill();
            let _ = overlay.wait();
        }
    }
}

/// How long a `--screenshot` waits for the page to load. A test can
/// shorten it to catch an animation part-way.
fn shot_delay() -> Duration {
    let wanted = std::env::var("STEAM_OPTIMIZER_SHOT_MS").ok().and_then(|text| text.parse().ok());
    Duration::from_millis(wanted.unwrap_or(4000))
}

/// Start this program again as the pinned-achievements overlay.
fn spawn_pin_overlay(args: &[&str]) -> Option<std::process::Child> {
    use std::process::{Command, Stdio};
    Command::new(std::env::current_exe().ok()?)
        .arg("--pin-overlay")
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .ok()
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
