//! Achievement help on the game page: the AI guide under a row, and the
//! path view that replaces the list with a graph of achievement cards.

use std::collections::BTreeMap;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{Duration, Instant};

use eframe::egui::{
    self, scroll_area::ScrollSource, Align, Align2, Color32, CornerRadius, CursorIcon, Layout, Pos2,
    Rect, RichText, Sense, Shape, Stroke, StrokeKind, Ui,
};

use super::game_page::{count, icon, one_line};
use super::{theme, App};
use crate::agent::{self, AgentError, Answer, CancelToken, Check, Guide, Route, Stop, Task};
use crate::guides::{self, Saved};
use crate::steam::achievements::{Achievement, Achievements};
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
    game_name: String,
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
    /// Frames left in which to scroll the open guide into view. More than
    /// one, because the first frame after a change is laid out again.
    reveal: u8,
    error: Option<(u32, Kind, String)>,
    /// The achievement whose "have" list is unfolded.
    have_open: Option<String>,
}

impl State {
    /// Start on a game's path view, or with its first saved guide open
    /// (for `--screenshot`).
    pub(super) fn opened(appid: u32, path: bool) -> Self {
        let saved = guides::load(appid);
        Self {
            on: path,
            reveal: 2,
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

    /// True once, for the row the path view sent the user to.
    pub(super) fn take_reveal(&mut self, id: &str) -> bool {
        let reveal = self.reveal > 0 && self.is_open(id);
        if reveal {
            self.reveal -= 1;
        }
        reveal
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

    fn ai_name(&self) -> Option<&'static str> {
        self.backends.get(self.backend_index).map(|backend| backend.label())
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
        game_name: game.name.clone(),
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

/// The AI guide button of a row: open or close the guide, and have it
/// written if there is none yet.
pub(super) fn guide_clicked(app: &mut App, game: &Game, id: &str, ctx: &egui::Context) {
    if app.path.is_open(id) {
        app.path.open = None;
        return;
    }
    app.path.open = Some(id.to_owned());
    if !app.saved(game.appid).guides.contains_key(id) {
        start(app, game, Kind::Guide(id.to_owned()), ctx);
    }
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

/// A running job's line: spinner, what it is doing, Cancel.
fn progress(ui: &mut Ui, job: &Job, what: &str) {
    ui.horizontal(|ui| {
        ui.spinner();
        ui.label(RichText::new(format!("{} {what}", job.backend)).font(theme::semibold(14.5)));
        ui.label(
            RichText::new(fmt::elapsed(job.started.elapsed().as_secs()))
                .font(theme::mono(12.0))
                .color(theme::MUTED),
        );
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if ui.button("Cancel").clicked() {
                job.cancel.cancel();
            }
        });
    });
    if !job.last.is_empty() {
        let width = ui.available_width();
        let line = one_line(ui, &job.last, theme::body(13.0), theme::MUTED, width);
        ui.label(line);
    }
    // Keep the timer ticking between log lines.
    ui.ctx().request_repaint_after(Duration::from_secs(1));
}

/// "≈ 40 MIN · HARD · CAN BE MISSED"
fn guide_facts(guide: &Guide) -> String {
    let mut facts = Vec::new();
    if let Some(minutes) = guide.minutes {
        facts.push(format!("≈ {}", about(minutes).to_uppercase()));
    }
    facts.push(guide.difficulty.label().to_uppercase());
    if guide.missable {
        facts.push("CAN BE MISSED".to_owned());
    }
    facts.join(" · ")
}

/// The guide under an achievement's row, or the run that is writing it.
pub(super) fn guide_panel(app: &mut App, ui: &mut Ui, game: &Game, item: &Achievement) {
    let appid = game.appid;
    let kind = Kind::Guide(item.id.clone());
    let mut again = false;
    egui::Frame::new()
        .fill(theme::PANEL)
        .stroke(Stroke::new(1.0, theme::LINE))
        .corner_radius(CornerRadius::ZERO)
        .inner_margin(egui::Margin::symmetric(20, 16))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 8.0;
            ui.label(RichText::new("AI GUIDE").font(theme::mono(12.0)).color(theme::MUTED));
            let job = app.path.job.as_ref().filter(|job| job.appid == appid && job.kind == kind);
            if let Some(job) = job {
                progress(ui, job, "is researching this achievement");
                return;
            }
            if let Some((_, _, message)) =
                app.path.error.as_ref().filter(|(failed, what, _)| *failed == appid && *what == kind)
            {
                ui.colored_label(theme::RED, message);
                again = ui.button("Try again").clicked();
                return;
            }
            let guide = app.path.saved.as_ref().and_then(|(_, saved)| saved.guides.get(&item.id));
            let Some(guide) = guide else {
                match (&app.path.job, unavailable(app)) {
                    (_, Some(reason)) => {
                        ui.colored_label(theme::AMBER, reason);
                    }
                    (Some(job), None) => {
                        ui.label(
                            RichText::new(format!(
                                "The AI is busy with {}. Try again when it is done.",
                                job.game_name
                            ))
                            .color(theme::MUTED),
                        );
                    }
                    (None, None) => again = ui.button("Write the guide").clicked(),
                }
                return;
            };
            if !guide.summary.is_empty() {
                ui.label(RichText::new(&guide.summary).font(theme::semibold(15.0)).color(theme::TEXT));
            }
            for (index, step) in guide.steps.iter().enumerate() {
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = 12.0;
                    ui.label(
                        RichText::new(format!("{:>2}", index + 1))
                            .font(theme::mono(13.0))
                            .color(theme::ACCENT_LIGHT),
                    );
                    ui.add(egui::Label::new(RichText::new(step).color(theme::TEXT)).wrap());
                });
            }
            if !guide.warning.is_empty() {
                ui.label(RichText::new(format!("⚠ {}", guide.warning)).color(theme::AMBER));
            }
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 14.0;
                ui.label(RichText::new(guide_facts(guide)).font(theme::mono(12.0)).color(theme::MUTED))
                    .on_hover_text("The AI's estimate, from what it read on the web");
                for source in guide.sources.iter().filter(|s| agent::is_web_link(&s.url)) {
                    let title = if source.title.is_empty() { &source.url } else { &source.title };
                    ui.hyperlink_to(RichText::new(title).size(12.5), &source.url)
                        .on_hover_text(&source.url);
                }
                if app.path.job.is_none() && ui.small_button("Write again").clicked() {
                    again = true;
                }
            });
        });
    if again {
        start(app, game, kind, ui.ctx());
    }
    ui.add_space(8.0);
    check_panel(app, ui, game, item);
}

/// "USER1.DAT · CHECKED 3 MIN AGO"
fn check_facts(check: &Check, now: u64) -> String {
    let mut facts = Vec::new();
    if !check.save.is_empty() {
        facts.push(check.save.to_uppercase());
    }
    let age = now.saturating_sub(check.checked_at);
    facts.push(match age {
        0..60 => "CHECKED JUST NOW".to_owned(),
        _ => format!("CHECKED {} AGO", fmt::span(age).to_uppercase()),
    });
    facts.join(" · ")
}

/// What the player's own save shows for an achievement: what is done and
/// what is left, or the button that has the AI read the save.
fn check_panel(app: &mut App, ui: &mut Ui, game: &Game, item: &Achievement) {
    const WHAT: &str = "The AI reads your save file on this PC and lists what you have and what is left. \
                        The save is not changed.";
    let appid = game.appid;
    let kind = Kind::Check(item.id.clone());
    let mut again = false;
    let mut toggle = false;
    egui::Frame::new()
        .fill(theme::PANEL)
        .stroke(Stroke::new(1.0, theme::LINE))
        .corner_radius(CornerRadius::ZERO)
        .inner_margin(egui::Margin::symmetric(20, 16))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 8.0;
            ui.label(RichText::new("MY SAVE").font(theme::mono(12.0)).color(theme::MUTED));
            let job = app.path.job.as_ref().filter(|job| job.appid == appid && job.kind == kind);
            if let Some(job) = job {
                progress(ui, job, "is reading your save");
                return;
            }
            if let Some((_, _, message)) =
                app.path.error.as_ref().filter(|(failed, what, _)| *failed == appid && *what == kind)
            {
                ui.colored_label(theme::RED, message);
                again = ui.button("Try again").clicked();
                return;
            }
            let can = app.path.job.is_none() && unavailable(app).is_none();
            let check = app.path.saved.as_ref().and_then(|(_, saved)| saved.checks.get(&item.id));
            let Some(check) = check else {
                again = ui
                    .add_enabled(can, egui::Button::new("Check my save"))
                    .on_hover_text(WHAT)
                    .on_disabled_hover_text(unavailable(app).unwrap_or("The AI is busy. Try again when it is done."))
                    .clicked();
                return;
            };
            if !check.summary.is_empty() {
                ui.label(RichText::new(&check.summary).font(theme::semibold(15.0)).color(theme::TEXT));
            }
            if !check.left.is_empty() {
                ui.add_space(2.0);
                ui.label(
                    RichText::new(format!("LEFT · {}", check.left.len())).font(theme::mono(12.0)).color(theme::AMBER),
                );
                for missing in &check.left {
                    ui.horizontal_top(|ui| {
                        ui.spacing_mut().item_spacing.x = 12.0;
                        ui.label(RichText::new("○").font(theme::mono(13.0)).color(theme::AMBER));
                        ui.vertical(|ui| {
                            ui.spacing_mut().item_spacing.y = 2.0;
                            ui.add(
                                egui::Label::new(
                                    RichText::new(&missing.name).font(theme::semibold(14.5)).color(theme::TEXT),
                                )
                                .wrap(),
                            );
                            if !missing.hint.is_empty() {
                                ui.add(egui::Label::new(RichText::new(&missing.hint).color(theme::MUTED)).wrap());
                            }
                        });
                    });
                }
            }
            if !check.have.is_empty() {
                ui.add_space(2.0);
                let open = app.path.have_open.as_deref() == Some(item.id.as_str());
                let title = format!("{} HAVE · {}", if open { "⏷" } else { "⏵" }, check.have.len());
                let fold = ui
                    .add(
                        egui::Label::new(RichText::new(title).font(theme::mono(12.0)).color(theme::GREEN))
                            .sense(Sense::click()),
                    )
                    .on_hover_cursor(CursorIcon::PointingHand)
                    .on_hover_text(if open { "Hide the list" } else { "Show the list" });
                toggle = fold.clicked();
                if open {
                    ui.add(egui::Label::new(RichText::new(check.have.join("  ·  ")).color(theme::MUTED)).wrap());
                }
            }
            if !check.note.is_empty() {
                ui.label(RichText::new(format!("⚠ {}", check.note)).color(theme::AMBER));
            }
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 14.0;
                ui.label(
                    RichText::new(check_facts(check, crate::savefile::now()))
                        .font(theme::mono(12.0))
                        .color(theme::MUTED),
                )
                .on_hover_text("Read from your save by the AI; play on and check again to update it");
                if can && ui.small_button("Check again").on_hover_text(WHAT).clicked() {
                    again = true;
                }
            });
        });
    if toggle {
        let open = app.path.have_open.as_deref() == Some(item.id.as_str());
        app.path.have_open = (!open).then(|| item.id.clone());
    }
    if again {
        start(app, game, kind, ui.ctx());
    }
}

const NODE: egui::Vec2 = egui::vec2(250.0, 96.0);
/// From one card's left edge to the next one's, and top to top.
const STEP: egui::Vec2 = egui::vec2(320.0, 136.0);
/// Room above the first row, where arrows that skip a column run.
const TOP: f32 = 32.0;
const ARROW: Color32 = Color32::from_rgb(0x8A, 0x8A, 0x9A);

/// The path view: the AI's order for the locked achievements, as a graph.
pub(super) fn view(app: &mut App, ui: &mut Ui, game: &Game, list: &Achievements) {
    let appid = game.appid;
    app.saved(appid);
    let mut rebuild = false;
    if let Some(job) = app.path.job.as_ref().filter(|job| job.appid == appid && job.kind == Kind::Route) {
        theme::card(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 8.0;
            progress(ui, job, "is planning your path");
            ui.label(RichText::new("Takes a few minutes.").color(theme::MUTED));
        });
        return;
    }
    if let Some((_, _, message)) =
        app.path.error.as_ref().filter(|(failed, what, _)| *failed == appid && *what == Kind::Route)
    {
        let message = message.clone();
        theme::card(ui, |ui| {
            ui.label(RichText::new("The path was not created").font(theme::semibold(16.0)).color(theme::RED));
            ui.label(message);
            rebuild = ui.button("Try again").clicked();
        });
    }
    let route = app.path.saved.as_ref().and_then(|(_, saved)| saved.route.clone());
    match route {
        Some(route) => {
            let items: BTreeMap<&str, &Achievement> =
                list.items.iter().map(|item| (item.id.as_str(), item)).collect();
            rebuild |= header(app, ui, &route, &items);
            ui.add_space(12.0);
            if let Some(id) = graph(app, ui, appid, &route, &items) {
                // A click selects the card; a second click closes it again.
                if app.path.is_open(&id) {
                    app.path.open = None;
                } else {
                    app.path.open = Some(id);
                    app.path.reveal = 2;
                }
            }
            let selected = route
                .stops
                .iter()
                .enumerate()
                .find(|(_, stop)| app.path.is_open(&stop.id))
                .and_then(|(index, stop)| Some((index + 1, stop, *items.get(stop.id.as_str())?)));
            if let Some((number, stop, item)) = selected {
                ui.add_space(12.0);
                detail(app, ui, game, number, stop, item);
            }
        }
        None if app.path.error.is_none() => {
            theme::card(ui, |ui| match (&app.path.job, unavailable(app)) {
                (_, Some(reason)) => {
                    ui.colored_label(theme::AMBER, reason);
                }
                (Some(job), None) => {
                    ui.label(
                        RichText::new(format!(
                            "The AI is busy with {}. Create the path when it is done.",
                            job.game_name
                        ))
                        .color(theme::MUTED),
                    );
                }
                (None, None) => {
                    ui.label(RichText::new("No path yet.").color(theme::MUTED));
                    rebuild = ui.add(theme::primary("Create path")).clicked();
                }
            });
        }
        None => {}
    }
    if rebuild {
        start(app, game, Kind::Route, ui.ctx());
    }
}

/// Everything about the selected card, in full, and its AI guide.
fn detail(app: &mut App, ui: &mut Ui, game: &Game, number: usize, stop: &Stop, item: &Achievement) {
    let frame = egui::Frame::new()
        .fill(theme::PANEL)
        .stroke(Stroke::new(1.0, theme::LINE_STRONG))
        .corner_radius(CornerRadius::ZERO)
        .inner_margin(egui::Margin::symmetric(20, 16))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 16.0;
                let (picture, _) = ui.allocate_exact_size(egui::vec2(56.0, 56.0), Sense::hover());
                icon(app, ui, game.appid, item, picture);
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 6.0;
                    let title = format!("{number} · {}", item.name);
                    ui.add(egui::Label::new(RichText::new(title).font(theme::title_font(22.0)).color(theme::TEXT)).wrap());
                    if !item.description.is_empty() {
                        ui.add(egui::Label::new(RichText::new(&item.description).color(theme::TEXT)).wrap());
                    }
                    let mut facts = vec![stop.group.to_uppercase()];
                    if item.unlocked() {
                        facts.push("UNLOCKED".to_owned());
                    } else {
                        if let Some((now, target)) = item.progress {
                            facts.push(format!("{} / {}", count(now), count(target)));
                        }
                        if let Some(minutes) = stop.minutes.filter(|minutes| *minutes > 0) {
                            facts.push(format!("≈ {}", about(minutes).to_uppercase()));
                        }
                        facts.push(stop.difficulty.label().to_uppercase());
                    }
                    if let Some(percent) = item.global_percent {
                        facts.push(format!("{percent:.1}% OF PLAYERS"));
                    }
                    facts.retain(|fact| !fact.is_empty());
                    ui.add(
                        egui::Label::new(
                            RichText::new(facts.join(" · ")).font(theme::mono(12.0)).color(theme::MUTED),
                        )
                        .wrap(),
                    );
                    if !stop.note.is_empty() {
                        ui.add(egui::Label::new(RichText::new(&stop.note).color(theme::TEXT)).wrap());
                    }
                });
            });
        });
    if app.path.take_reveal(&item.id) {
        ui.scroll_to_rect(frame.response.rect, None);
    }
    if !item.unlocked() {
        ui.add_space(8.0);
        guide_panel(app, ui, game, item);
    }
}

/// The first stop that is still locked.
pub(super) fn next_stop<'a>(route: &'a Route, items: &BTreeMap<&str, &Achievement>) -> Option<&'a Stop> {
    route.stops.iter().find(|stop| items.get(stop.id.as_str()).is_some_and(|item| !item.unlocked()))
}

/// The AI's summary, the totals, and Rebuild. Returns true if Rebuild was
/// clicked.
fn header(app: &App, ui: &mut Ui, route: &Route, items: &BTreeMap<&str, &Achievement>) -> bool {
    let mut rebuild = false;
    let left: Vec<&Stop> = route
        .stops
        .iter()
        .filter(|stop| items.get(stop.id.as_str()).is_some_and(|item| !item.unlocked()))
        .collect();
    let minutes: u32 = left.iter().filter_map(|stop| stop.minutes).sum();
    let mut facts = vec![match left.len() {
        1 => "1 STEP LEFT".to_owned(),
        n => format!("{n} STEPS LEFT"),
    }];
    if minutes > 0 {
        facts.push(format!("≈ {}", about(minutes).to_uppercase()));
    }
    if let Some(item) = next_stop(route, items).and_then(|stop| items.get(stop.id.as_str())) {
        facts.push(format!("NEXT: {}", item.name.to_uppercase()));
    }
    // Locked achievements the AI left out, or that are newer than the path.
    let missing = items
        .values()
        .filter(|item| !item.unlocked() && !route.stops.iter().any(|stop| stop.id == item.id))
        .count();
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 14.0;
        ui.label(RichText::new(facts.join(" · ")).font(theme::mono(12.0)).color(theme::MUTED))
            .on_hover_text("Times are the AI's estimate");
        if missing > 0 {
            ui.label(RichText::new(format!("{missing} NOT ON THIS PATH")).font(theme::mono(12.0)).color(theme::AMBER))
                .on_hover_text("Locked achievements the path leaves out. Rebuild to add them.");
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let can = app.path.job.is_none() && unavailable(app).is_none();
            rebuild = ui
                .add_enabled(can, egui::Button::new("Rebuild"))
                .on_hover_text(match app.ai_name() {
                    Some(name) => format!("Ask {name} for a new path; this one is replaced"),
                    None => "No AI tool found".to_owned(),
                })
                .clicked();
        });
    });
    if !route.summary.is_empty() {
        // Two lines at most; the whole plan is a hover away.
        let mut job = egui::text::LayoutJob::simple(
            route.summary.clone(),
            theme::body(14.5),
            theme::MUTED,
            ui.available_width(),
        );
        job.wrap.max_rows = 2;
        ui.label(job).on_hover_ui(|ui| {
            ui.set_max_width(460.0);
            ui.label(&route.summary);
        });
    }
    rebuild
}

/// The cards and arrows. Returns the id of a card that was clicked.
fn graph(
    app: &mut App,
    ui: &mut Ui,
    appid: u32,
    route: &Route,
    items: &BTreeMap<&str, &Achievement>,
) -> Option<String> {
    let cells = route.layout();
    let columns = cells.iter().map(|(column, _)| column + 1).max().unwrap_or(1);
    let rows = cells.iter().map(|(_, row)| row + 1).max().unwrap_or(1);
    let size = egui::vec2(
        (columns - 1) as f32 * STEP.x + NODE.x + 4.0,
        TOP + (rows - 1) as f32 * STEP.y + NODE.y + 16.0,
    );
    let next = next_stop(route, items).map(|stop| stop.id.as_str());
    let mut clicked = None;
    let scrolled = egui::ScrollArea::horizontal()
        .id_salt(("path_graph", appid))
        .scroll_source(ScrollSource::ALL)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            let (canvas, _) = ui.allocate_exact_size(size, Sense::hover());
            let origin = canvas.min + egui::vec2(2.0, TOP);
            let rect_of = |(column, row): (usize, usize)| {
                Rect::from_min_size(origin + egui::vec2(column as f32 * STEP.x, row as f32 * STEP.y), NODE)
            };
            let place: BTreeMap<&str, (usize, usize)> =
                route.stops.iter().map(|stop| stop.id.as_str()).zip(cells.iter().copied()).collect();

            // Arrows first, so the cards sit on top of them.
            for (stop, cell) in route.stops.iter().zip(&cells) {
                for parent in stop.after.iter().filter_map(|id| place.get(id.as_str())) {
                    arrow(ui, rect_of(*parent), rect_of(*cell), cell.0 - parent.0);
                }
            }
            for (index, (stop, cell)) in route.stops.iter().zip(&cells).enumerate() {
                let Some(item) = items.get(stop.id.as_str()) else { continue };
                let rect = rect_of(*cell);
                if !ui.is_rect_visible(rect) {
                    continue;
                }
                let is_next = next == Some(stop.id.as_str());
                if app.path.is_open(&stop.id) {
                    // The selected card: a white ring, so it is not taken
                    // for the violet "next" card.
                    ui.painter().rect_stroke(
                        rect.expand(4.0),
                        CornerRadius::ZERO,
                        Stroke::new(2.0, theme::TEXT),
                        StrokeKind::Inside,
                    );
                }
                if card(app, ui, appid, rect, index + 1, stop, item, is_next) {
                    clicked = Some(stop.id.clone());
                }
            }
        });
    // More to the right: the edge fades out instead of cutting cards off.
    let view = scrolled.inner_rect;
    if scrolled.state.clamped_offset().x + view.width() < scrolled.content_size.x - 1.0 {
        let edge = Rect::from_min_max(egui::pos2(view.right() - 56.0, view.top()), view.max);
        let clear = Color32::from_rgba_unmultiplied(8, 8, 11, 0);
        super::home::gradient(&ui.painter_at(view), edge, [clear, theme::BACKGROUND, theme::BACKGROUND, clear]);
    }
    clicked
}

/// An arrow from the right of one card to the left of a later one, along
/// right angles. One that skips a column runs in the gap above the target's
/// row, so it does not cross the cards in between.
fn arrow(ui: &Ui, from: Rect, to: Rect, columns: usize) {
    let start = from.right_center();
    let tip = to.left_center();
    let end = tip - egui::vec2(7.0, 0.0);
    let gap = (STEP.x - NODE.x) / 2.0;
    let points = if columns <= 1 && (start.y - end.y).abs() < 0.5 {
        vec![start, end]
    } else if columns <= 1 {
        let x = start.x + gap;
        vec![start, Pos2::new(x, start.y), Pos2::new(x, end.y), end]
    } else {
        let out = start.x + gap;
        let lane = to.top() - 14.0;
        let back = to.left() - gap;
        vec![
            start,
            Pos2::new(out, start.y),
            Pos2::new(out, lane),
            Pos2::new(back, lane),
            Pos2::new(back, end.y),
            end,
        ]
    };
    let painter = ui.painter();
    painter.add(Shape::line(points, Stroke::new(2.0, ARROW)));
    painter.add(Shape::convex_polygon(
        vec![tip, tip + egui::vec2(-9.0, -5.0), tip + egui::vec2(-9.0, 5.0)],
        ARROW,
        Stroke::NONE,
    ));
}

/// One achievement card. Returns true when it was clicked.
#[allow(clippy::too_many_arguments)]
fn card(
    app: &mut App,
    ui: &mut Ui,
    appid: u32,
    rect: Rect,
    number: usize,
    stop: &Stop,
    item: &Achievement,
    is_next: bool,
) -> bool {
    let done = item.unlocked();
    let missable = !done && app.missable(appid, &stop.id);
    let response = ui
        .interact(rect, ui.scope_id().with(("stop", &stop.id)), Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand);
    let fill = if response.hovered() { theme::ROW_HOVER } else { theme::PANEL };
    let line = if missable {
        theme::RED
    } else if is_next {
        theme::ACCENT
    } else {
        theme::LINE_STRONG
    };
    let radius = CornerRadius::ZERO;
    ui.painter().rect_filled(rect, radius, fill);
    ui.painter().rect_stroke(rect, radius, Stroke::new(if is_next { 1.5 } else { 1.0 }, line), StrokeKind::Inside);

    let picture = Rect::from_min_size(rect.left_center() + egui::vec2(12.0, -24.0), egui::vec2(48.0, 48.0));
    icon(app, ui, appid, item, picture);

    let left = picture.right() + 12.0;
    let width = rect.right() - 12.0 - left;
    let color = if done {
        theme::MUTED
    } else if missable {
        theme::RED
    } else {
        theme::TEXT
    };
    let title = one_line(ui, &format!("{number} · {}", item.name), theme::semibold(14.0), color, width);
    let figures = if done {
        "Unlocked".to_owned()
    } else {
        let progress = item.progress.map(|(now, target)| format!("{} / {}", count(now), count(target)));
        let time = stop.minutes.filter(|minutes| *minutes > 0).map(about);
        match (progress, time) {
            (Some(progress), Some(time)) => format!("{progress} · {time}"),
            (Some(progress), None) => progress,
            (None, Some(time)) => format!("{time} · {}", stop.difficulty.label()),
            (None, None) => format!("Not started · {}", stop.difficulty.label()),
        }
    };
    let figures_color = if done { theme::GREEN } else { theme::MUTED };
    let figures = one_line(ui, &figures, theme::body(13.0), figures_color, width);
    let group_text = if missable { format!("MISSABLE · {}", stop.group) } else { stop.group.clone() };
    let group_color = if missable { theme::RED } else { theme::MUTED };
    let group = one_line(ui, &group_text.to_uppercase(), theme::mono(12.0), group_color, width);
    let painter = ui.painter();
    painter.galley(Pos2::new(left, rect.top() + 17.0), title, color);
    painter.galley(Pos2::new(left, rect.top() + 39.0), figures, figures_color);
    painter.galley(Pos2::new(left, rect.top() + 63.0), group, group_color);
    if is_next {
        painter.text(
            rect.left_top() + egui::vec2(12.0, -6.0),
            Align2::LEFT_BOTTOM,
            "NEXT",
            theme::mono(12.0),
            theme::ACCENT,
        );
    }

    let clicked = response.clicked();
    response.on_hover_ui(|ui| {
        ui.set_max_width(320.0);
        ui.label(RichText::new(&item.name).font(theme::semibold(14.5)));
        if !item.description.is_empty() && (!item.hidden || done) {
            ui.label(&item.description);
        }
        if !stop.note.is_empty() {
            ui.label(RichText::new(&stop.note).color(theme::ACCENT_LIGHT));
        }
        ui.label(RichText::new("Click for the full description and the AI guide").small().weak());
    });
    clicked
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
