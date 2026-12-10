//! steam-optimizer: list installed Steam games and tune them for this PC.

mod agent;
mod backup;
mod fmt;
mod install;
mod monitor;
mod paths;
mod sandbox;
mod settings;
mod steam;
mod sysinfo;
mod ui;

use std::process::ExitCode;

const HELP: &str = "\
steam-optimizer - optimize installed Steam games for this PC

USAGE:
    steam-optimizer              open the app
    steam-optimizer --list       print installed games and exit
    steam-optimizer --scan       run the system scan, print it as JSON and exit
    steam-optimizer --propose <appid> [fidelity|performance] [backend]
                                 run the AI agent for one game and print its
                                 proposal as JSON; changes nothing
    steam-optimizer --analyze <appid> [fidelity|performance] [backend]
                                 the same, but based on the game's newest
                                 recorded MangoHud session
    steam-optimizer --session-report <appid>
                                 print what the AI is told about the newest
                                 session, including the game's history
    steam-optimizer --log-stats <file.csv>
                                 summarise a MangoHud log as JSON
    steam-optimizer --screenshot <out.png> [appid] [optimize|monitor|changes|details]
                                 open the window on that page, save a
                                 picture of it and quit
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
                screenshot: Some(file.into()),
            }),
            None => {
                eprintln!("usage: steam-optimizer --screenshot <out.png> [appid] [tab]");
                ExitCode::from(2)
            }
        },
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
        Some("--propose") => propose(&args[1..], false),
        Some("--analyze") => propose(&args[1..], true),
        Some("--log-stats") => log_stats(args.get(1)),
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

/// Run the agent without the window. Progress goes to stderr, the proposal
/// to stdout. Nothing is applied. With `from_session` the proposal is based
/// on the newest recorded MangoHud session.
fn propose(args: &[String], from_session: bool) -> ExitCode {
    use agent::{CancelToken, LogKind, Mode, Request, Task};

    let Some(appid) = args.first().and_then(|a| a.parse::<u32>().ok()) else {
        eprintln!("usage: steam-optimizer --propose|--analyze <appid> [fidelity|performance] [backend]");
        return ExitCode::from(2);
    };
    let mode = match args.get(1).map(String::as_str) {
        None | Some("fidelity") => Mode::Fidelity,
        Some("performance") => Mode::Performance,
        Some(other) => {
            eprintln!("unknown mode: {other} (use fidelity or performance)");
            return ExitCode::from(2);
        }
    };
    let backends = agent::available_backends();
    let backend = match args.get(2) {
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
    let task = if from_session {
        match session_report(game) {
            Ok(report) => Task::Monitor { mode, report },
            Err(e) => {
                eprintln!("{e}");
                return ExitCode::FAILURE;
            }
        }
    } else {
        Task::Optimize(mode)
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
        sandbox,
        fps_target: saved.fps_target_for(appid),
        model: saved.model_for(backend.label()),
    };
    eprintln!("{}: {} for {}", backend.label(), mode.label(), game.name);
    let mut log = |line: agent::LogLine| {
        let prefix = match line.kind {
            LogKind::Tool => "  -> ",
            LogKind::Error => "  !! ",
            LogKind::Info | LogKind::Text => "  ",
        };
        eprintln!("{prefix}{}", line.text);
    };
    match backend.run(&request, &mut log, &CancelToken::default()) {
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
            .with_inner_size([1180.0, 780.0])
            .with_min_inner_size([520.0, 400.0]),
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
