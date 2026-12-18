//! steam-optimizer: list installed Steam games and tune them for this PC.

mod agent;
mod backup;
mod diagnose;
mod fmt;
mod guides;
mod heroic;
mod heroic_settings;
mod launcher;
mod install;
mod monitor;
mod net;
mod overlay;
mod paths;
mod pinned;
mod proton_install;
mod sandbox;
mod savefile;
mod saves;
mod settings;
mod shortcut;
mod steam;
mod sysinfo;
mod ui;
mod update;

use std::process::ExitCode;

const HELP: &str = "\
steam-optimizer - optimize installed Steam games for this PC

USAGE:
    steam-optimizer              open the app
    steam-optimizer --list       print installed games and exit
    steam-optimizer --scan       run the system scan, print it as JSON and exit
    steam-optimizer --propose <appid> [backend]
                                 run the AI agent for one game and print its
                                 proposal as JSON; changes nothing
    steam-optimizer --analyze <appid> [backend]
                                 the same, but based on the game's newest
                                 recorded MangoHud session
    steam-optimizer --path <appid>
                                 ask the AI for the order to earn the locked
                                 achievements in, save it and print it
    steam-optimizer --guide <appid> <achievement id>
    steam-optimizer --check <appid> <achievement id>   what your save shows for it
                                 ask the AI how to earn one achievement
    steam-optimizer --session-report <appid>
                                 print what the AI is told about the newest
                                 session, including the game's history
    steam-optimizer --achievements <appid>
                                 print the game's achievements and play time
    steam-optimizer --log-stats <file.csv>
                                 summarise a MangoHud log as JSON
    steam-optimizer --screenshot <out.png> [library|pc|settings|setup|unlock]
    steam-optimizer --screenshot <out.png> <appid> [optimize|monitor|changes|details]
                                 open the window on that page, save a
                                 picture of it and quit
    steam-optimizer --fix <appid> [backend]
                                 ask the AI why a game does not start and
                                 print its proposed fix; nothing is applied
    steam-optimizer --diagnose <appid>
                                 print what the app can find out about why
                                 a game does not start (no AI involved)
    steam-optimizer --web-research <appid>
                                 print what the app finds on the web for a
                                 local model's run on that game
    steam-optimizer --steam-live <appid>
                                 ask the running Steam for a game's launch
                                 options and build (changes nothing; needs
                                 the Steam switch in Settings to be on)
    steam-optimizer --update     install the newest version from GitHub
    steam-optimizer --version    print the version
    steam-optimizer --help       show this text
";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        None => run_gui(ui::Start::default()),
        Some("--screenshot") => match args.get(1) {
            Some(file) => run_gui(ui::Start {
                game: args
                    .get(2)
                    .and_then(|a| a.parse().ok())
                    .map(|appid| (appid, args.get(3).cloned())),
                page: args.get(2).filter(|a| a.parse::<u32>().is_err()).cloned(),
                screenshot: Some(file.into()),
            }),
            None => {
                eprintln!("usage: steam-optimizer --screenshot <out.png> [appid] [tab]");
                ExitCode::from(2)
            }
        },
        // Started by the app itself: play one achievement pop-up over
        // everything, then quit.
        Some("--unlock-overlay") => {
            let text = |index: usize| args.get(index).map_or("", String::as_str);
            match overlay::run(text(1), text(2), args.get(3).map(std::path::Path::new)) {
                Ok(()) => ExitCode::SUCCESS,
                Err(error) => {
                    eprintln!("{error}");
                    ExitCode::FAILURE
                }
            }
        }
        // Started by the app itself: show pinned achievements over a
        // running game until the app (given by process id) is gone, or
        // preview one game's pins for a few seconds.
        Some("--pin-overlay") => {
            let number = || args.get(2).and_then(|text| text.parse::<u32>().ok());
            let result = match args.get(1).map(String::as_str) {
                Some("preview") => pinned::run(None, number()),
                Some("for") => pinned::run(number(), None),
                _ => Err("usage: --pin-overlay for <pid> | preview <appid>".to_owned()),
            };
            match result {
                Ok(()) => ExitCode::SUCCESS,
                Err(error) => {
                    eprintln!("{error}");
                    ExitCode::FAILURE
                }
            }
        }
        Some("--list") => {
            list_games();
            ExitCode::SUCCESS
        }
        Some("--scan") => {
            // No window, so no OpenGL strings; Mesa is found from its libraries.
            let scan = sysinfo::scan(&sysinfo::GlInfo::default());
            println!("{}", sysinfo::to_json(&scan));
            ExitCode::SUCCESS
        }
        Some("--propose") => propose(&args[1..], Mode::Optimize),
        Some("--analyze") => propose(&args[1..], Mode::Session),
        Some("--fix") => propose(&args[1..], Mode::Fix),
        Some("--log-stats") => log_stats(args.get(1)),
        Some("--achievements") => achievements(args.get(1)),
        Some("--path") => achievement_help(&args[1..], false),
        Some("--guide") => achievement_help(&args[1..], false),
        Some("--check") => achievement_help(&args[1..], true),
        Some("--session-report") => {
            let appid = args.get(1).and_then(|a| a.parse::<u32>().ok());
            let library = steam::scan();
            let game = library.games.iter().find(|g| Some(g.appid) == appid);
            match game.map(session_report) {
                Some(Ok(report)) => {
                    println!("{report}");
                    ExitCode::SUCCESS
                }
                Some(Err(e)) => {
                    eprintln!("{e}");
                    ExitCode::FAILURE
                }
                None => {
                    eprintln!("usage: steam-optimizer --session-report <appid> (see --list)");
                    ExitCode::from(2)
                }
            }
        }
        Some("--help" | "-h") => {
            print!("{HELP}");
            ExitCode::SUCCESS
        }
        Some("--diagnose") => {
            let wanted = args.get(1).and_then(|a| a.parse::<u32>().ok());
            match steam::scan().games.into_iter().find(|game| Some(game.appid) == wanted) {
                Some(game) => {
                    let paths = steam::GamePaths::for_game(&game);
                    print!("{}", diagnose::evidence(&game, &paths, None, None));
                    ExitCode::SUCCESS
                }
                None => {
                    eprintln!("usage: steam-optimizer --diagnose <appid>  (see --list for the ids)");
                    ExitCode::from(2)
                }
            }
        }
        Some("--web-research") => {
            let wanted = args.get(1).and_then(|a| a.parse::<u32>().ok());
            let Some(game) = steam::scan().games.into_iter().find(|game| Some(game.appid) == wanted) else {
                eprintln!("usage: steam-optimizer --web-research <appid>");
                return ExitCode::from(2);
            };
            let pages = agent::web::research_for(&game.name, Some(game.appid), &mut |line| eprintln!("{line}"));
            print!("{}", agent::web::section(&pages));
            ExitCode::SUCCESS
        }
        Some("--steam-live") => {
            let appid = args.get(1).and_then(|a| a.parse::<u32>().ok()).unwrap_or(0);
            match steam::remote::read(appid) {
                Ok(text) => {
                    println!("{text}");
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    eprintln!("{e}");
                    ExitCode::FAILURE
                }
            }
        }
        Some("--update") => match update::check() {
            Ok(None) => {
                println!("steam-optimizer {} is the latest version", update::current());
                ExitCode::SUCCESS
            }
            Ok(Some(release)) => {
                println!("downloading version {}...", release.version);
                match update::install(&release) {
                    Ok(()) => {
                        println!("updated to version {}", release.version);
                        ExitCode::SUCCESS
                    }
                    Err(e) => {
                        eprintln!("{e}");
                        ExitCode::FAILURE
                    }
                }
            }
            Err(e) => {
                eprintln!("{e}");
                ExitCode::FAILURE
            }
        },
        Some("--version" | "-V") => {
            println!("steam-optimizer {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        Some(other) => {
            eprintln!("unknown argument: {other}\n\n{HELP}");
            ExitCode::from(2)
        }
    }
}

fn list_games() {
    let scan = steam::scan();
    if scan.roots.is_empty() {
        eprintln!("No Steam install found.");
    }
    for lib in &scan.libraries {
        eprintln!("library: {}", lib.path.display());
    }
    for game in &scan.games {
        println!(
            "{:>8}  {:>9}  {}  [{}]{}",
            game.appid,
            fmt::size(game.size_bytes),
            game.name,
            game.install_dir.display(),
            if game.cover.is_some() { "" } else { "  (no cover)" },
        );
    }
    for warning in &scan.warnings {
        eprintln!("warning: {warning}");
    }
    eprintln!("{} games", scan.games.len());
}

/// Print the statistics the app works out from one MangoHud log.
fn log_stats(file: Option<&String>) -> ExitCode {
    let Some(file) = file else {
        eprintln!("usage: steam-optimizer --log-stats <file.csv>");
        return ExitCode::from(2);
    };
    let stats = std::fs::metadata(file)
        .map_err(|e| format!("{file}: {e}"))
        .and_then(|meta| {
            let log = monitor::LogFile { path: file.into(), modified: 0, bytes: meta.len() };
            monitor::read_stats(&log).map_err(|e| e.to_string())
        });
    match stats.map(|stats| serde_json::to_string_pretty(&stats)) {
        Ok(Ok(json)) => {
            println!("{json}");
            ExitCode::SUCCESS
        }
        Ok(Err(e)) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}

/// The newest recorded session of a game and the settings it ran with, as
/// the text the agent is given.
fn session_report(game: &steam::Game) -> Result<String, String> {
    use steam::config::{self, Files};

    let dir = monitor::log_dir(game.appid).map_err(|e| e.to_string())?;
    let logs = monitor::logs(&dir);
    let log = logs
        .first()
        .ok_or_else(|| format!("no recorded sessions in {}", dir.display()))?;
    let stats = monitor::read_stats(log).map_err(|e| format!("{}: {e}", log.path.display()))?;
    eprintln!("session: {}", log.path.display());

    // Settings are context, not a requirement: report what can be read.
    let (launch, proton) = config::accounts(&game.steam_root)
        .first()
        .and_then(|account| Files::new(&game.steam_root, account).current(game.appid).ok())
        .unwrap_or_default();
    let changes = paths::data_dir()
        .and_then(|dir| backup::Store::at(dir).changes().ok())
        .unwrap_or_default();
    let for_game: Vec<&backup::Change> = changes
        .iter()
        .filter(|c| c.appid == game.appid)
        .filter(|c| !(c.kind == backup::ChangeKind::LaunchOptions && monitor::is_enabled(&c.new_value)))
        .collect();
    let earlier: Vec<(u64, monitor::Stats)> = logs[1..]
        .iter()
        .take(7)
        .filter_map(|log| Some((log.modified, monitor::read_stats(log).ok()?)))
        .collect();
    let others: Vec<monitor::Past> = earlier
        .iter()
        .map(|(recorded_at, stats)| monitor::Past { recorded_at: *recorded_at, stats })
        .collect();
    Ok(monitor::report(&monitor::Session {
        stats: &stats,
        recorded_at: log.modified,
        launch_options: launch.as_deref(),
        proton: proton.as_deref(),
        changes: &for_game,
        others: &others,
    }))
}

/// What `propose` asks the agent for.
#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Optimize,
    Session,
    Fix,
}

/// Run the agent without the window. Progress goes to stderr, the proposal
/// to stdout. Nothing is applied. With `from_session` the proposal is based
/// on the newest recorded MangoHud session.
fn propose(args: &[String], mode: Mode) -> ExitCode {
    use agent::{CancelToken, LogKind, Request, Task};

    let Some(appid) = args.first().and_then(|a| a.parse::<u32>().ok()) else {
        eprintln!("usage: steam-optimizer --propose|--analyze <appid> [backend]");
        return ExitCode::from(2);
    };
    let backends = agent::available_backends();
    let backend = match args.get(1) {
        None => backends.first(),
        Some(wanted) => backends
            .iter()
            .find(|b| b.label().to_lowercase().contains(&wanted.to_lowercase())),
    };
    let Some(backend) = backend else {
        eprintln!("No matching AI command-line tool found (looked for claude and codex).");
        return ExitCode::FAILURE;
    };
    let library = steam::scan();
    let Some(game) = library.games.iter().find(|g| g.appid == appid) else {
        eprintln!("No installed game with appid {appid}. Try --list.");
        return ExitCode::FAILURE;
    };
    let task = match mode {
        Mode::Session => match session_report(game) {
            Ok(report) => Task::Monitor { report },
            Err(e) => {
                eprintln!("{e}");
                return ExitCode::FAILURE;
            }
        },
        Mode::Fix => {
            let paths = steam::GamePaths::for_game(game);
            Task::Fix { evidence: diagnose::evidence(game, &paths, None, None) }
        }
        Mode::Optimize => Task::Optimize,
    };
    let Some(workdir) = paths::data_dir().map(|d| d.join("work").join(appid.to_string())) else {
        eprintln!("could not find a data directory (is HOME set?)");
        return ExitCode::FAILURE;
    };
    if let Err(e) = std::fs::create_dir_all(&workdir) {
        eprintln!("could not create {}: {e}", workdir.display());
        return ExitCode::FAILURE;
    }

    let sandbox = match sandbox::Env::detect() {
        Ok(env) => env,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::FAILURE;
        }
    };
    let anti_cheat = steam::anticheat::detect(&game.install_dir, appid);
    if !anti_cheat.is_empty() {
        eprintln!("warning: this game uses anti-cheat ({})", anti_cheat.join(", "));
    }
    // The same target and model as chosen in the window.
    let saved = settings::load();
    let request = Request {
        appid,
        game_name: game.name.clone(),
        task,
        scan_json: sysinfo::to_json(&sysinfo::scan(&sysinfo::GlInfo::default())),
        paths: steam::GamePaths::for_game(game),
        workdir,
        anti_cheat,
        heroic: game.heroic.is_some(),
        sandbox,
        fps_target: saved.fps_target_for(appid),
        proton: saved.proton.clone(),
        model: saved.model_for(backend.label()),
    };
    eprintln!("{}: five levels for {}", backend.label(), game.name);
    let mut log = |line: agent::LogLine| {
        let prefix = match line.kind {
            LogKind::Tool => "  -> ",
            LogKind::Error => "  !! ",
            LogKind::Info | LogKind::Text => "  ",
        };
        eprintln!("{prefix}{}", line.text);
    };
    match backend
        .run(&request, &mut log, &CancelToken::default())
        .and_then(agent::Answer::into_plan)
    {
        Ok(proposal) => {
            match serde_json::to_string_pretty(&proposal) {
                Ok(json) => println!("{json}"),
                Err(e) => eprintln!("could not print the proposal: {e}"),
            }
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}

fn run_gui(start: ui::Start) -> ExitCode {
    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_title("Steam Optimizer")
            .with_app_id(paths::APP_NAME)
            .with_inner_size([1360.0, 900.0])
            .with_min_inner_size([1120.0, 700.0]),
        ..Default::default()
    };
    let result = eframe::run_native(
        "Steam Optimizer",
        options,
        Box::new(move |cc| Ok(Box::new(ui::App::new(cc, start)))),
    );
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("could not start the window: {e}");
            ExitCode::FAILURE
        }
    }
}

/// `--path <appid>`, `--guide <appid> <id>` or `--check <appid> <id>`: ask
/// the AI, save the answer where the window looks for it, and print it.
fn achievement_help(args: &[String], check: bool) -> ExitCode {
    use agent::{Answer, CancelToken, Task};

    let library = steam::scan();
    let Some(game) = args
        .first()
        .and_then(|a| a.parse::<u32>().ok())
        .and_then(|appid| library.games.iter().find(|g| g.appid == appid))
    else {
        eprintln!("usage: steam-optimizer --path <appid> | --guide <appid> <achievement id>");
        return ExitCode::from(2);
    };
    let account = steam::config::accounts(&game.steam_root).into_iter().next();
    let id = account.as_ref().map(|a| a.id.as_str());
    let Some(list) = steam::achievements::load(&game.steam_root, id, game.appid) else {
        eprintln!("no achievement data for {} on this PC", game.name);
        return ExitCode::FAILURE;
    };
    let task = match args.get(1) {
        Some(wanted) => match list.items.iter().find(|a| a.id.eq_ignore_ascii_case(wanted)) {
            Some(item) if check => Task::Check {
                target: guides::brief(item),
                guide: guides::load(game.appid).guides.remove(&item.id),
                saves: Vec::new(),
            },
            Some(item) => Task::Guide { target: guides::brief(item) },
            None => {
                eprintln!("no achievement with id {wanted}; see --achievements {}", game.appid);
                return ExitCode::FAILURE;
            }
        },
        None => Task::Path { achievements: guides::locked(&list) },
    };
    let backends = agent::available_backends();
    let Some(backend) = backends.first() else {
        eprintln!("No AI command-line tool found (looked for claude and codex).");
        return ExitCode::FAILURE;
    };
    let model = settings::load().model_for(backend.label());
    let request = guides::request(game, task, model).and_then(|mut request| {
        guides::prepare(&mut request)?;
        Ok(request)
    });
    let request = match request {
        Ok(request) => request,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::FAILURE;
        }
    };
    let mut log = |line: agent::LogLine| eprintln!("  {}", line.text);
    let answer = match backend.run(&request, &mut log, &CancelToken::default()) {
        Ok(answer) => answer,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::FAILURE;
        }
    };
    let mut saved = guides::load(game.appid);
    let json = match (answer, &request.task) {
        (Answer::Guide(guide), Task::Guide { target }) => {
            let json = serde_json::to_string_pretty(&guide);
            saved.guides.insert(target.id.clone(), guide);
            json
        }
        (Answer::Check(found), Task::Check { target, .. }) => {
            let json = serde_json::to_string_pretty(&found);
            saved.checks.insert(target.id.clone(), found);
            json
        }
        (Answer::Route(route), _) => {
            let json = serde_json::to_string_pretty(&route);
            saved.route = Some(route);
            json
        }
        _ => {
            eprintln!("the answer does not match the question");
            return ExitCode::FAILURE;
        }
    };
    if let Err(e) = guides::save(game.appid, &saved) {
        eprintln!("could not save: {e}");
    }
    println!("{}", json.unwrap_or_default());
    ExitCode::SUCCESS
}

fn achievements(appid: Option<&String>) -> ExitCode {
    let library = steam::scan();
    let Some(game) = appid
        .and_then(|a| a.parse::<u32>().ok())
        .and_then(|appid| library.games.iter().find(|g| g.appid == appid))
    else {
        eprintln!("usage: steam-optimizer --achievements <appid> (see --list)");
        return ExitCode::from(2);
    };
    let account = steam::config::accounts(&game.steam_root).into_iter().next();
    if let Some(account) = &account {
        if let Ok(doc) = steam::config::read(&account.localconfig) {
            let (minutes, last) = steam::config::play_stats(&doc, game.appid);
            println!("{}: {} min played, last {}", game.name, minutes, fmt::date(last));
        }
    }
    let id = account.as_ref().map(|a| a.id.as_str());
    match steam::achievements::load(&game.steam_root, id, game.appid) {
        Some(list) => {
            println!("{} of {} unlocked", list.unlocked(), list.total());
            for a in &list.items {
                println!(
                    "  [{}] {:<28} {:>6}  {}  {}",
                    if a.unlocked() { "x" } else { " " },
                    a.name,
                    a.global_percent.map_or("-".to_owned(), |p| format!("{p:.1}%")),
                    a.progress.map_or(String::new(), |(n, t)| format!("{n}/{t}")),
                    a.description,
                );
            }
            ExitCode::SUCCESS
        }
        None => {
            println!("Steam has no achievement data on disk for this game.");
            ExitCode::SUCCESS
        }
    }
}
