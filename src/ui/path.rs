//! Achievement help on the game page: the AI guide under a row, and the
//! path view that replaces the list with a graph of achievement cards.

use std::collections::BTreeMap;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::Instant;

use eframe::egui::{
    self,
};

use super::App;
use crate::agent::{self, AgentError, Answer, CancelToken, Route, Stop, Task};
use crate::guides::{self, Saved};
use crate::steam::achievements::Achievement;
use crate::steam::Game;
use crate::fmt;

/// What the AI is being asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Kind {
    /// The guide for the achievement with this id.
    Guide(String),
    Route,
    /// What the save shows for the achievement with this id.
    Check(String),
}

enum Message {
    Log(String),
    Done(Result<Answer, AgentError>),
}

/// One AI run; guides and the path are written one at a time.
struct Job {
    appid: u32,
    kind: Kind,
    backend: String,
    rx: Receiver<Message>,
    cancel: CancelToken,
    started: Instant,
    /// The newest line of progress.
    last: String,
}

#[derive(Default)]
pub struct State {
    /// What is saved for the game being shown.
    saved: Option<(u32, Saved)>,
    job: Option<Job>,
    /// The path view is shown instead of the list.
    pub on: bool,
    /// The achievement whose guide is open under its row.
    open: Option<String>,
    error: Option<(u32, Kind, String)>,
}

impl State {
    /// Start on a game's path view, or with its first saved guide open
    /// (for `--screenshot`).
    pub(super) fn opened(appid: u32, path: bool) -> Self {
        let saved = guides::load(appid);
        Self {
            on: path,
            open: saved.guides.keys().next().cloned(),
            saved: Some((appid, saved)),
            ..Self::default()
        }
    }

    /// A guide or a path is being written.
    pub(super) fn busy(&self) -> bool {
        self.job.is_some()
    }

    pub(super) fn is_open(&self, id: &str) -> bool {
        self.open.as_deref() == Some(id)
    }

}

impl App {
    /// The saved guides and path of a game, read from disk once per game.
    pub(super) fn saved(&mut self, appid: u32) -> &Saved {
        if self.path.saved.as_ref().is_none_or(|(cached, _)| *cached != appid) {
            self.path.saved = Some((appid, guides::load(appid)));
            self.path.on = false;
            self.path.open = None;
        }
        &self.path.saved.get_or_insert_with(|| (appid, Saved::default())).1
    }

    /// Estimated play time still needed for an achievement, when the AI
    /// has given one.
    pub(super) fn minutes(&self, appid: u32, id: &str) -> Option<u32> {
        let (cached, saved) = self.path.saved.as_ref()?;
        (*cached == appid).then(|| saved.minutes(id)).flatten()
    }

    /// True when the AI has said the achievement can be missed for good.
    pub(super) fn missable(&self, appid: u32, id: &str) -> bool {
        self.path.saved.as_ref().is_some_and(|(cached, saved)| *cached == appid && saved.missable(id))
    }

}

/// "20 min", "3 h".
pub(super) fn about(minutes: u32) -> String {
    match minutes {
        0..90 => format!("{minutes} min"),
        _ => format!("{} h", (f64::from(minutes) / 60.0).round()),
    }
}

/// Start an AI run for `kind`; the answer arrives through [`poll`].
fn start(app: &mut App, game: &Game, kind: Kind, ctx: &egui::Context) {
    if app.path.job.is_some() {
        return;
    }
    let appid = game.appid;
    app.path.error = None;
    let Some(backend) = app.backends.get(app.backend_index).cloned() else { return };
    let task = match (&kind, &app.info(appid).achievements) {
        (Kind::Guide(id), Some(list)) => list
            .items
            .iter()
            .find(|item| item.id == *id)
            .map(|item| Task::Guide { target: guides::brief(item) }),
        (Kind::Route, Some(list)) => Some(Task::Path { achievements: guides::locked(list) }),
        (Kind::Check(id), Some(list)) => list.items.iter().find(|item| item.id == *id).map(|item| Task::Check {
            target: guides::brief(item),
            guide: guides::load(appid).guides.remove(id),
            // Filled in by the worker: finding the saves reads files.
            saves: Vec::new(),
        }),
        (_, None) => None,
    };
    let Some(task) = task else { return };
    let model = app.settings.model_for(backend.label());
    let mut request = match guides::request(game, task, model) {
        Ok(request) => request,
        Err(error) => {
            app.path.error = Some((appid, kind, error));
            return;
        }
    };

    let (tx, rx) = mpsc::channel();
    let cancel = CancelToken::default();
    let worker_cancel = cancel.clone();
    let label = backend.label().to_owned();
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let mut log = |line: agent::LogLine| {
            // Send fails only if the job was dropped; nothing to do.
            let _ = tx.send(Message::Log(line.text));
            ctx.request_repaint();
        };
        let result = match guides::prepare(&mut request) {
            Ok(()) => backend.run(&request, &mut log, &worker_cancel),
            Err(error) => Err(AgentError::Setup(error)),
        };
        let _ = tx.send(Message::Done(result));
        ctx.request_repaint();
    });
    app.path.job = Some(Job {
        appid,
        kind,
        backend: label,
        rx,
        cancel,
        started: Instant::now(),
        last: String::new(),
    });
}

/// Take in what the AI has finished, and save it.
pub(super) fn poll(app: &mut App) {
    let Some(job) = &mut app.path.job else { return };
    let mut finished = None;
    loop {
        match job.rx.try_recv() {
            Ok(Message::Log(line)) => job.last = line,
            Ok(Message::Done(result)) => {
                finished = Some(result);
                break;
            }
            Err(TryRecvError::Empty) => break,
            Err(TryRecvError::Disconnected) => {
                finished = Some(Err(AgentError::NoProposal("the worker stopped unexpectedly".into())));
                break;
            }
        }
    }
    let Some(result) = finished else { return };
    let Some(job) = app.path.job.take() else { return };
    let appid = job.appid;
    let failed = match (result, &job.kind) {
        (Ok(Answer::Guide(guide)), Kind::Guide(id)) => store(app, appid, |saved| {
            saved.guides.insert(id.clone(), guide);
        }),
        (Ok(Answer::Route(route)), Kind::Route) => store(app, appid, |saved| saved.route = Some(route)),
        (Ok(Answer::Check(check)), Kind::Check(id)) => store(app, appid, |saved| {
            saved.checks.insert(id.clone(), check);
        }),
        (Ok(_), _) => Some("the answer does not match the question".to_owned()),
        (Err(AgentError::Cancelled), _) => None,
        (Err(error), _) => Some(error.to_string()),
    };
    if let Some(message) = failed {
        app.path.error = Some((appid, job.kind, message));
    }
}

/// Change what is saved for a game, on disk and in the cache. Returns the
/// error if it could not be written.
fn store(app: &mut App, appid: u32, change: impl FnOnce(&mut Saved)) -> Option<String> {
    // The answer may be for a game other than the one on screen.
    let mut saved = match &app.path.saved {
        Some((cached, saved)) if *cached == appid => saved.clone(),
        _ => guides::load(appid),
    };
    change(&mut saved);
    let result = guides::save(appid, &saved);
    if let Some((cached, shown)) = &mut app.path.saved {
        if *cached == appid {
            *shown = saved;
        }
    }
    result.err().map(|error| format!("could not save the answer: {error}"))
}

/// The Create path button: show the path, creating it first if needed;
/// pressed again, return to the list.
pub(super) fn path_clicked(app: &mut App, game: &Game, ctx: &egui::Context) {
    app.path.on = !app.path.on;
    app.path.open = None;
    if app.path.on && app.saved(game.appid).route.is_none() {
        start(app, game, Kind::Route, ctx);
    }
}

/// Why the AI cannot be asked right now, if it cannot.
pub(super) fn unavailable(app: &App) -> Option<&'static str> {
    if app.backends.is_empty() {
        Some("No AI tool found. Install Claude Code or Codex and log in to it once.")
    } else {
        None
    }
}


/// The first stop that is still locked.
pub(super) fn next_stop<'a>(route: &'a Route, items: &BTreeMap<&str, &Achievement>) -> Option<&'a Stop> {
    route.stops.iter().find(|stop| items.get(stop.id.as_str()).is_some_and(|item| !item.unlocked()))
}

/// How an AI run for a game stands, for the terminal look.
pub(super) enum Status {
    Idle,
    /// One line: who is working, for how long, and its newest progress.
    Working(String),
    Failed(String),
}

/// The run for a game's path, or for the guide of the achievement `guide`.
pub(super) fn status(app: &App, appid: u32, guide: Option<&str>) -> Status {
    let kind = guide.map_or(Kind::Route, |id| Kind::Guide(id.to_owned()));
    if let Some(job) = app.path.job.as_ref().filter(|job| job.appid == appid && job.kind == kind) {
        let mut line = format!("{} is working · {}", job.backend, fmt::elapsed(job.started.elapsed().as_secs()));
        if !job.last.is_empty() {
            line = format!("{line} · {}", job.last);
        }
        return Status::Working(line);
    }
    match app.path.error.as_ref().filter(|(failed, what, _)| *failed == appid && *what == kind) {
        Some((_, _, message)) => Status::Failed(message.clone()),
        None => Status::Idle,
    }
}

/// The run that reads the player's save for the achievement `id`.
pub(super) fn check_status(app: &App, appid: u32, id: &str) -> Status {
    let kind = Kind::Check(id.to_owned());
    if let Some(job) = app.path.job.as_ref().filter(|job| job.appid == appid && job.kind == kind) {
        return Status::Working(format!("{} is reading your save · {}", job.backend, fmt::elapsed(job.started.elapsed().as_secs())));
    }
    match app.path.error.as_ref().filter(|(failed, what, _)| *failed == appid && *what == kind) {
        Some((_, _, message)) => Status::Failed(message.clone()),
        None => Status::Idle,
    }
}

/// Have the AI read the player's save for an achievement. The save is
/// not changed.
pub(super) fn check_save(app: &mut App, game: &Game, id: &str, ctx: &egui::Context) {
    if unavailable(app).is_none() {
        start(app, game, Kind::Check(id.to_owned()), ctx);
    }
}

/// Stop the AI run in progress, if there is one.
pub(super) fn cancel(app: &App) {
    if let Some(job) = &app.path.job {
        job.cancel.cancel();
    }
}

/// Ask the AI for a path, replacing the one there is.
pub(super) fn rebuild(app: &mut App, game: &Game, ctx: &egui::Context) {
    if unavailable(app).is_none() {
        start(app, game, Kind::Route, ctx);
    }
}

/// Have the AI write an achievement's guide again.
pub(super) fn rewrite_guide(app: &mut App, game: &Game, id: &str, ctx: &egui::Context) {
    app.path.open = Some(id.to_owned());
    if unavailable(app).is_none() {
        start(app, game, Kind::Guide(id.to_owned()), ctx);
    }
}

/// Why a key that needs the AI cannot do anything right now.
pub(super) fn blocked(app: &App) -> Option<&'static str> {
    if let Some(reason) = unavailable(app) {
        Some(reason)
    } else if app.path.busy() {
        Some("the AI is busy with another guide or path. wait for it, or cancel it with [C] where it runs.")
    } else {
        None
    }
}

/// Open an achievement's guide, asking the AI for it when none is saved.
pub(super) fn open_guide(app: &mut App, game: &Game, id: &str, ctx: &egui::Context) {
    app.path.open = Some(id.to_owned());
    if !app.saved(game.appid).guides.contains_key(id) && unavailable(app).is_none() {
        start(app, game, Kind::Guide(id.to_owned()), ctx);
    }
}

impl State {
    /// The achievement that is selected on the path, or whose guide is open.
    pub(super) fn selected(&self) -> Option<&str> {
        self.open.as_deref()
    }

    pub(super) fn select(&mut self, id: Option<String>) {
        self.open = id;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_read_naturally() {
        assert_eq!(about(20), "20 min");
        assert_eq!(about(89), "89 min");
        assert_eq!(about(90), "2 h");
        assert_eq!(about(180), "3 h");
    }
}
