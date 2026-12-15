//! First run: pick the AI the app will use, with the steps to get one
//! that is missing.
//!
//! The app never handles a login: the subscription tools are installed
//! and signed in to in a terminal, with commands shown here to copy. A
//! local model can be downloaded from here once Ollama is installed.

use std::io::{BufRead, BufReader};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::Arc;
use std::time::Duration;

use eframe::egui::{self, Align, Layout, RichText, Ui};

use super::home::big_button;
use super::{theme, App};
use crate::{agent, paths, settings};

const MAX_WIDTH: f32 = 760.0;

/// A model download through Ollama, running on a worker thread.
pub struct Pull {
    model: &'static str,
    done: Arc<AtomicU64>,
    total: Arc<AtomicU64>,
    rx: Receiver<Result<(), String>>,
}

#[derive(Default)]
pub struct State {
    /// The card whose steps are open, by backend label.
    open: Option<&'static str>,
    /// The first card's steps were opened once on an empty PC.
    opened_first: bool,
    pull: Option<Pull>,
    pull_error: Option<String>,
    /// Which step is showing, from 0.
    step: usize,
    /// The step drawn last frame, to see a change of step.
    drawn: Option<usize>,
}

impl State {
    pub fn at(step: usize) -> Self {
        Self { step, ..Self::default() }
    }
}

/// The local model to offer: the largest that fits the graphics card.
fn model_for(vram_mb: Option<u64>) -> &'static str {
    match vram_mb.unwrap_or(0) {
        14_000.. => "qwen3:14b",
        7_000.. => "qwen3:8b",
        _ => "qwen3:4b",
    }
}

/// One line of Ollama's download progress: bytes done and in all.
fn progress_of(line: &str) -> Result<Option<(u64, u64)>, String> {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(line) else {
        return Ok(None);
    };
    if let Some(error) = value.get("error").and_then(|e| e.as_str()) {
        return Err(error.to_owned());
    }
    let number = |key| value.get(key).and_then(serde_json::Value::as_u64);
    Ok(number("total").map(|total| (number("completed").unwrap_or(0), total)))
}

/// Ask the Ollama on this PC to download `model`.
fn pull(model: &str, done: &AtomicU64, total: &AtomicU64) -> Result<(), String> {
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(3))
        .timeout_read(Duration::from_secs(120))
        .build();
    let response = agent
        .post(&format!("{}/api/pull", agent::ollama::local_base()))
        .set("Content-Type", "application/json")
        .send_string(&serde_json::json!({ "model": model, "stream": true }).to_string())
        .map_err(|_| "Ollama is not running. Start it with `ollama serve`, then try again.".to_owned())?;
    for line in BufReader::new(response.into_reader()).lines() {
        let line = line.map_err(|e| format!("the download stopped: {e}"))?;
        if let Some((completed, size)) = progress_of(&line)? {
            // Each layer reports its own size; show the largest one.
            if size >= total.load(Ordering::Relaxed) {
                total.store(size, Ordering::Relaxed);
                done.store(completed, Ordering::Relaxed);
            }
        }
    }
    Ok(())
}

impl App {
    fn start_pull(&mut self, model: &'static str, ctx: &egui::Context) {
        if self.setup.pull.is_some() {
            return;
        }
        self.setup.pull_error = None;
        let done = Arc::new(AtomicU64::new(0));
        let total = Arc::new(AtomicU64::new(0));
        let (tx, rx) = mpsc::channel();
        let (ctx, done_bytes, total_bytes) = (ctx.clone(), Arc::clone(&done), Arc::clone(&total));
        std::thread::spawn(move || {
            let _ = tx.send(pull(model, &done_bytes, &total_bytes));
            ctx.request_repaint();
        });
        self.setup.pull = Some(Pull { model, done, total, rx });
    }

    fn poll_pull(&mut self, ctx: &egui::Context) {
        let Some(pull) = &self.setup.pull else { return };
        let result = match pull.rx.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => {
                ctx.request_repaint_after(Duration::from_millis(300));
                return;
            }
            Err(TryRecvError::Disconnected) => Err("the download stopped unexpectedly".to_owned()),
        };
        self.setup.pull = None;
        match result {
            Ok(()) => {
                self.detect_backends();
                // The model was asked for, so use it.
                if let Some(index) = self.backends.iter().position(|b| b.label() == agent::ollama::LABEL) {
                    self.choose_backend(index);
                }
            }
            Err(error) => self.setup.pull_error = Some(error),
        }
    }

    /// Leave the setup screen for good.
    fn finish_setup(&mut self) {
        self.show_setup = false;
        self.settings.setup_done = true;
        settings::save(&self.settings);
    }
}

/// A command to run in a terminal: click to copy.
fn command(ui: &mut Ui, number: usize, what: &str, line: &str) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 10.0;
        ui.label(RichText::new(format!("{number}")).font(theme::mono(12.0)).color(theme::MUTED));
        ui.label(RichText::new(what).color(theme::TEXT));
    });
    let frame = egui::Frame::new()
        .fill(theme::BACKGROUND)
        .corner_radius(egui::CornerRadius::same(8))
        .inner_margin(egui::Margin::symmetric(12, 8));
    let inner = frame.show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.add(egui::Label::new(RichText::new(line).font(theme::mono(13.0)).color(theme::ACCENT_LIGHT)).truncate());
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(RichText::new("COPY").font(theme::mono(12.0)).color(theme::MUTED));
            });
        });
    });
    let id = ui.scope_id().with(("copy", line));
    let response = ui
        .interact(inner.response.rect, id, egui::Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    if response.clicked() {
        ui.ctx().copy_text(line.to_owned());
    }
}

/// How to get a backend that was not found.
fn steps(app: &mut App, ui: &mut Ui, label: &'static str) {
    ui.add_space(6.0);
    ui.spacing_mut().item_spacing.y = 8.0;
    match label {
        "Claude Code" => {
            command(ui, 1, "Install it", "npm install -g @anthropic-ai/claude-code");
            command(ui, 2, "Sign in", "claude");
        }
        "Codex" => {
            command(ui, 1, "Install it", "npm install -g @openai/codex");
            command(ui, 2, "Sign in", "codex login");
        }
        _ => {
            if paths::which("ollama").is_none() {
                command(ui, 1, "Install Ollama", "curl -fsSL https://ollama.com/install.sh | sh");
                ui.label(RichText::new("Then press Check again.").color(theme::MUTED));
                return;
            }
            download(app, ui);
        }
    }
}

/// The button that downloads the model that fits this PC, or its progress.
fn download(app: &mut App, ui: &mut Ui) {
    let vram = app.scan.as_ref().and_then(|scan| scan.gpus.iter().filter_map(|gpu| gpu.vram_mb).max());
    let model = model_for(vram);
    match &app.setup.pull {
        Some(pull) => {
            let (done, total) = (pull.done.load(Ordering::Relaxed), pull.total.load(Ordering::Relaxed));
            let fraction = if total == 0 { 0.0 } else { done as f32 / total as f32 };
            ui.add(egui::ProgressBar::new(fraction).desired_height(6.0).fill(theme::ACCENT));
            let text = format!("Downloading {} · {:.0}%", pull.model, fraction * 100.0);
            ui.label(RichText::new(text).font(theme::mono(12.0)).color(theme::MUTED));
        }
        None => {
            let button = ui
                .add(theme::primary(format!("Download {model}")))
                .on_hover_text("Several gigabytes. Picked to fit your graphics card.");
            if button.clicked() {
                app.start_pull(model, ui.ctx());
            }
        }
    }
    if let Some(error) = &app.setup.pull_error {
        ui.add(egui::Label::new(RichText::new(error).color(theme::RED)).wrap());
    }
}

/// Under the selected card: which model it uses, and for a local model
/// the download of the one that fits this PC when it is missing.
fn chosen_extras(app: &mut App, ui: &mut Ui, label: &'static str) {
    ui.add_space(8.0);
    ui.spacing_mut().item_spacing.y = 8.0;
    ui.horizontal(|ui| {
        ui.add_space(32.0);
        ui.label(RichText::new("Model").color(theme::MUTED));
        super::optimize::model_picker(app, ui);
    });
    if label != agent::ollama::LABEL {
        return;
    }
    let vram = app.scan.as_ref().and_then(|scan| scan.gpus.iter().filter_map(|gpu| gpu.vram_mb).max());
    let wanted = model_for(vram);
    let have = app.backends.get(app.backend_index).is_some_and(|backend| backend.models().contains(&wanted));
    if !have || app.setup.pull.is_some() {
        ui.horizontal(|ui| {
            ui.add_space(32.0);
            ui.vertical(|ui| download(app, ui));
        });
    }
}

/// The steps, in order.
const STEPS: [&str; 4] = ["AI", "Your PC", "Proton", "Tools"];

/// "1 AI  2 Proton  3 Tools", with the current one lit.
fn stepper(ui: &mut Ui, step: usize) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        for (index, name) in STEPS.iter().enumerate() {
            let color = match index.cmp(&step) {
                std::cmp::Ordering::Less => theme::GREEN,
                std::cmp::Ordering::Equal => theme::ACCENT_LIGHT,
                std::cmp::Ordering::Greater => theme::MUTED,
            };
            let mark = if index < step { "✔".to_owned() } else { format!("{}", index + 1) };
            ui.label(RichText::new(format!("{mark} {}", name.to_uppercase())).font(theme::mono(12.0)).color(color));
            if index + 1 < STEPS.len() {
                let (line, _) = ui.allocate_exact_size(egui::vec2(28.0, 12.0), egui::Sense::hover());
                ui.painter().hline(line.x_range(), line.center().y, egui::Stroke::new(1.0, theme::LINE_STRONG));
            }
        }
    });
}

/// A row in a list card: a name, small print, and something on the right.
fn item(ui: &mut Ui, picked: bool, name: &str, detail: &str, right: impl FnOnce(&mut Ui)) -> egui::Response {
    let frame = egui::Frame::new()
        .fill(if picked { theme::mix(theme::PANEL, theme::ACCENT, 0.10) } else { theme::PANEL })
        .stroke(egui::Stroke::new(1.0, if picked { theme::ACCENT } else { theme::LINE }))
        .corner_radius(egui::CornerRadius::same(12))
        .inner_margin(egui::Margin::symmetric(18, 12));
    let inner = frame.show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.style_mut().interaction.selectable_labels = false;
        ui.horizontal(|ui| {
            ui.set_min_height(28.0);
            ui.spacing_mut().item_spacing.x = 12.0;
            ui.label(RichText::new(name).font(theme::semibold(15.5)).color(theme::TEXT));
            ui.label(RichText::new(detail).font(theme::mono(12.0)).color(theme::MUTED));
            ui.with_layout(Layout::right_to_left(Align::Center), right);
        });
    });
    ui.add_space(2.0);
    inner.response
}

/// Step 1: which AI.
fn ai_step(app: &mut App, ui: &mut Ui, choose: &mut Option<usize>) {
    let chosen = app.backends.get(app.backend_index).map(|backend| backend.label());
    // With no AI at all, start with the first one's steps showing.
    if app.backends.is_empty() && !app.setup.opened_first {
        app.setup.opened_first = true;
        app.setup.open = agent::KNOWN.first().map(|known| known.label);
    }
        for known in &agent::KNOWN {
            let found = app.backends.iter().position(|backend| backend.label() == known.label);
            let picked = found.is_some() && chosen == Some(known.label);
            let open = found.is_none() && app.setup.open == Some(known.label);
            let frame = egui::Frame::new()
                .fill(if picked { theme::mix(theme::PANEL, theme::ACCENT, 0.10) } else { theme::PANEL })
                .stroke(egui::Stroke::new(1.0, if picked { theme::ACCENT } else { theme::LINE }))
                .corner_radius(egui::CornerRadius::same(14))
                .inner_margin(egui::Margin::symmetric(20, 16));
            let mut head = egui::Rect::NOTHING;
            let inner = frame.show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.style_mut().interaction.selectable_labels = false;
                let row = ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 14.0;
                    let (dot, _) = ui.allocate_exact_size(egui::vec2(18.0, 18.0), egui::Sense::hover());
                    let ring = if picked { theme::ACCENT } else { theme::LINE_STRONG };
                    ui.painter().circle_stroke(dot.center(), 8.0, egui::Stroke::new(1.5, ring));
                    if picked {
                        ui.painter().circle_filled(dot.center(), 4.5, theme::ACCENT);
                    }
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 4.0;
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(known.what).font(theme::semibold(17.0)).color(theme::TEXT));
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if picked {
                                    theme::badge(ui, "selected", theme::ACCENT_LIGHT);
                                } else if found.is_some() {
                                    theme::badge(ui, "ready", theme::GREEN);
                                } else {
                                    theme::badge(ui, if open { "set up" } else { "not installed" }, theme::MUTED);
                                }
                            });
                        });
                        ui.label(RichText::new(known.note).color(theme::MUTED));
                    });
                });
                head = row.response.rect;
                // Text in a card is not for selecting: a click picks the card.
                ui.style_mut().interaction.selectable_labels = false;
                if open {
                    steps(app, ui, known.label);
                } else if picked {
                    chosen_extras(app, ui, known.label);
                }
            });
            // The header picks the card, or opens its steps.
            let header = egui::Rect::from_min_max(inner.response.rect.min, egui::pos2(inner.response.rect.max.x, head.max.y + 16.0));
            let response = ui
                .interact(header, ui.scope_id().with(("ai", known.label)), egui::Sense::click())
                .on_hover_cursor(egui::CursorIcon::PointingHand);
            response.widget_info(|| egui::WidgetInfo::selected(egui::Role::RadioButton, true, picked, known.what));
            if response.has_focus() || (response.hovered() && !picked) {
                ui.painter().rect_stroke(
                    inner.response.rect,
                    egui::CornerRadius::same(14),
                    egui::Stroke::new(1.0, theme::ACCENT_LIGHT),
                    egui::StrokeKind::Inside,
                );
            }
            if response.clicked() {
                match found {
                    Some(index) => *choose = Some(index),
                    None => app.setup.open = if open { None } else { Some(known.label) },
                }
            }
            ui.add_space(4.0);
        }

}

/// Step 3: which Proton build to prefer, and getting more of them.
fn proton_step(app: &mut App, ui: &mut Ui) {
    let builds: Vec<(String, String, bool)> = app
        .scan
        .iter()
        .flat_map(|scan| &scan.proton)
        .map(|build| {
            let custom = build.source == crate::steam::ProtonSource::Custom;
            (build.name.clone(), build.version.clone().unwrap_or_default(), custom)
        })
        .collect();
    if app.scan.is_none() {
        ui.label(RichText::new("Scanning this PC…").color(theme::MUTED));
    } else if builds.is_empty() {
        ui.label(RichText::new("No Proton build found. Install one in Steam, or get one below.").color(theme::MUTED));
    }
    // GE-Proton carries the FSR 4 upgrade and the newest fixes.
    let suggested = builds.iter().find(|(name, ..)| name.contains("GE")).map(|(name, ..)| name.clone());
    let mut pick = None;
    for (name, version, custom) in &builds {
        let picked = app.settings.proton.as_deref() == Some(name.as_str());
        let response = item(ui, picked, name, version, |ui| {
            if picked {
                theme::badge(ui, "your usual", theme::ACCENT_LIGHT);
            } else if suggested.as_deref() == Some(name.as_str()) {
                theme::badge(ui, "suggested", theme::GREEN);
            } else {
                theme::badge(ui, if *custom { "custom" } else { "Steam" }, theme::MUTED);
            }
        });
        let response = ui
            .interact(response.rect, ui.scope_id().with(("proton", name)), egui::Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        response.widget_info(|| egui::WidgetInfo::selected(egui::Role::RadioButton, true, picked, name.as_str()));
        if response.clicked() {
            // A second click takes the preference away again.
            pick = Some((!picked).then(|| name.clone()));
        }
    }
    if let Some(choice) = pick {
        app.settings.proton = choice;
        settings::save(&app.settings);
    }
    ui.add_space(14.0);
    ui.label(RichText::new("DOWNLOAD").font(theme::mono(12.0)).color(theme::MUTED));
    ui.add_space(6.0);
    use crate::proton_install::{Have, SOURCES};
    app.check_proton(false, ui.ctx());
    let installed: Vec<(Option<String>, String)> = app
        .scan
        .iter()
        .flat_map(|scan| &scan.proton)
        .map(|build| {
            let folder = build.path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
            (build.version.clone(), folder)
        })
        .collect();
    let mut get = None;
    for source in &SOURCES {
        let status = app.proton_job(source.label).map(super::ProtonJob::status);
        let newest = app.proton_newest.as_ref().and_then(|newest| newest.get(source.label));
        item(ui, false, source.label, source.what, |ui| {
            if let Some(status) = &status {
                ui.label(RichText::new(status).font(theme::mono(12.0)).color(theme::ACCENT_LIGHT));
                ui.spinner();
                return;
            }
            let hint = "From the project's GitHub releases, checked before unpacking";
            match newest {
                None => {
                    ui.label(RichText::new("checking…").font(theme::mono(12.0)).color(theme::MUTED));
                }
                Some(Err(error)) => {
                    ui.label(RichText::new("not available").font(theme::mono(12.0)).color(theme::MUTED)).on_hover_text(error);
                }
                Some(Ok(release)) => {
                    let builds = installed.iter().map(|(version, folder)| (version.as_deref(), folder.as_str()));
                    match source.have(builds, release) {
                        Have::Newest => {
                            theme::badge(ui, "up to date", theme::GREEN);
                        }
                        Have::Older => {
                            let button = theme::primary(format!("Update to {}", release.tag));
                            if ui.add(button).on_hover_text("Installs next to the old build, which stays").clicked() {
                                get = Some(source);
                            }
                        }
                        Have::None => {
                            if ui.button("Download").on_hover_text(format!("{} · {hint}", release.tag)).clicked() {
                                get = Some(source);
                            }
                        }
                    }
                }
            }
        });
        if let (None, Some(Err(error))) = (&status, app.proton_results.get(source.label)) {
            ui.add(egui::Label::new(RichText::new(format!("{}: {error}", source.label)).color(theme::RED)).wrap());
        }
    }
    if let Some(source) = get {
        app.start_proton_install(source, ui.ctx());
    }
}

/// Step 2: what the AI is told about this PC.
fn pc_step(app: &mut App, ui: &mut Ui) {
    let Some(scan) = &app.scan else {
        ui.horizontal(|ui| {
            ui.spinner();
            ui.label(RichText::new("Checking hardware and software…").color(theme::MUTED));
        });
        if let Some(error) = &app.scan_error {
            ui.add(egui::Label::new(RichText::new(error).color(theme::RED)).wrap());
        }
        if !app.scanning() {
            app.start_scan(ui.ctx());
        }
        return;
    };
    let gap = 12.0;
    let width = (ui.available_width() - gap) / 2.0;
    for pair in super::my_pc::headline(scan).chunks(2) {
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            for (label, value, detail) in pair {
                super::my_pc::tile(ui, width, label, value, detail);
            }
        });
    }
    ui.add_space(4.0);
    let or_unknown = |value: &Option<String>| value.clone().unwrap_or_else(|| "not detected".to_owned());
    theme::card(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.spacing_mut().item_spacing.y = 8.0;
        let fact = super::my_pc::fact;
        fact(ui, "System", &or_unknown(&scan.distro));
        fact(ui, "Kernel", &or_unknown(&scan.kernel));
        let mut desktop = or_unknown(&scan.session.desktop);
        if let Some(kind) = &scan.session.session_type {
            desktop.push_str(&format!(" · {kind}"));
        }
        fact(ui, "Desktop", &desktop);
        if let Some(gpu) = scan.gpus.first() {
            let mut driver = or_unknown(&gpu.driver);
            if let Some(version) = &gpu.driver_version {
                driver.push_str(&format!(" {version}"));
            }
            fact(ui, "Driver", &driver);
        }
        fact(ui, "Mesa", &or_unknown(&scan.graphics.mesa_version));
        let tools = &scan.tools;
        let have: Vec<&str> = [
            ("MangoHud", tools.mangohud.installed),
            ("GameMode", tools.gamemode.installed),
            ("Gamescope", tools.gamescope.installed),
            ("Bubblewrap", tools.bubblewrap.installed),
        ]
        .iter()
        .filter_map(|(name, installed)| installed.then_some(*name))
        .collect();
        fact(ui, "Tools", &if have.is_empty() { "none".to_owned() } else { have.join(" · ") });
        fact(ui, "Proton", &format!("{} builds", scan.proton.len()));
    });
}

/// Step 4: the helper programs.
fn tools_step(app: &mut App, ui: &mut Ui) {
    use crate::install::Package;
    let Some(scan) = &app.scan else {
        ui.label(RichText::new("Scanning this PC…").color(theme::MUTED));
        return;
    };
    let installing = app.installing.as_ref().map(|(package, _)| *package);
    let mut install = None;
    for (package, tool, name, what) in [
        (Package::Bubblewrap, &scan.tools.bubblewrap, "Bubblewrap", "Needed: fences the AI in"),
        (Package::MangoHud, &scan.tools.mangohud, "MangoHud", "Records how games run"),
        (Package::GameMode, &scan.tools.gamemode, "GameMode", "Keeps the processor fast"),
        (Package::Gamescope, &scan.tools.gamescope, "Gamescope", "Upscaling and frame caps"),
    ] {
        item(ui, false, name, what, |ui| {
            if tool.installed {
                theme::badge(ui, "installed", theme::GREEN);
            } else if installing == Some(package) {
                ui.spinner();
            } else if ui
                .add_enabled(installing.is_none(), theme::primary("Install"))
                .on_hover_text("Uses your system's package manager; your desktop asks for your password")
                .clicked()
            {
                install = Some(package);
            }
        });
    }
    match &app.install_result {
        Some((package, Err(error))) => {
            ui.add(egui::Label::new(RichText::new(format!("{} was not installed. {error}", package.label())).color(theme::RED)).wrap());
        }
        Some((package, Ok(()))) => {
            ui.colored_label(theme::GREEN, format!("{} installed.", package.label()));
        }
        None => {}
    }
    if let Some(package) = install {
        app.start_install(package, ui.ctx());
    }
}

pub fn show(app: &mut App, ui: &mut Ui) {
    app.poll_pull(ui.ctx());
    let step = app.setup.step.min(STEPS.len() - 1);
    if app.setup.drawn != Some(step) {
        app.setup.drawn = Some(step);
        theme::restart_enter(ui.ctx());
    }
    let last = step + 1 == STEPS.len();
    let mut choose = None;
    let mut check = false;
    let mut next = false;
    let mut back = false;
    let mut skip = false;
    egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
        let width = (ui.available_width() - 48.0).clamp(320.0, MAX_WIDTH);
        let side = ((ui.available_width() - width) / 2.0).max(0.0);
        ui.horizontal_top(|ui| {
            ui.add_space(side);
            ui.vertical(|ui| {
                ui.set_width(width);
                // In the middle of the window, a little above centre. The
                // step's height is the one measured on the frame before.
                let height_id = egui::Id::unique(("setup_height", step));
                let known = ui.ctx().data(|data| data.get_temp::<f32>(height_id)).unwrap_or(560.0);
                let free = ui.ctx().content_rect().height() - known;
                ui.add_space((free * 0.42).max(28.0));
                let started = ui.cursor().top();
                stepper(ui, step);
                ui.add_space(14.0);
                let (title, about) = match step {
                    0 => ("Choose your AI", "It finds settings and writes achievement guides."),
                    1 => ("Your PC", "The AI gets this with every request."),
                    2 => ("Choose your Proton", "The AI picks the best one per game. Click one to set your usual."),
                    _ => ("Get the tools", "Optional, apart from the sandbox."),
                };
                ui.label(RichText::new(title).font(theme::title_font(48.0)).color(theme::TEXT));
                ui.add_space(6.0);
                ui.label(RichText::new(about).color(theme::MUTED));
                ui.add_space(20.0);
                // Each step fades in and settles upward.
                let arrived = theme::enter(ui, 0);
                ui.scope(|ui| {
                    ui.multiply_opacity(arrived);
                    ui.add_space((1.0 - arrived) * 14.0);
                    match step {
                        0 => ai_step(app, ui, &mut choose),
                        1 => pc_step(app, ui),
                        2 => proton_step(app, ui),
                        _ => tools_step(app, ui),
                    }
                });

                ui.add_space(16.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 12.0;
                    // The first step needs an AI; the others can be passed.
                    let ready = step > 0 || !app.backends.is_empty();
                    let (fill, text) = if ready { (theme::ACCENT, theme::ON_ACCENT) } else { (theme::RAISED, theme::MUTED) };
                    let go = big_button(ui, if last { "Finish" } else { "Continue" }, fill, text, 52.0, 30.0, 16.0);
                    let enter = ui.memory(|m| m.focused().is_none()) && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    if ready && (go.clicked() || enter) {
                        next = true;
                    }
                    if step > 0 && big_button(ui, "Back", theme::RAISED, theme::TEXT, 52.0, 22.0, 15.0).clicked() {
                        back = true;
                    }
                    if big_button(ui, "Check again", theme::RAISED, theme::TEXT, 52.0, 22.0, 15.0)
                        .on_hover_text("F5")
                        .clicked()
                        || ui.input(|i| i.key_pressed(egui::Key::F5))
                    {
                        check = true;
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if big_button(ui, "Skip setup", theme::BACKGROUND, theme::MUTED, 52.0, 12.0, 14.0)
                            .on_hover_text("Everything here is also in Settings and My PC")
                            .clicked()
                        {
                            skip = true;
                        }
                    });
                });
                let height = ui.cursor().top() - started;
                ui.ctx().data_mut(|data| data.insert_temp(height_id, height));
                ui.add_space(32.0);
            });
        });
    });
    if let Some(index) = choose {
        app.choose_backend(index);
    }
    if check {
        match step {
            0 => app.detect_backends(),
            _ => {
                app.start_scan(ui.ctx());
                app.check_proton(true, ui.ctx());
            }
        }
    }
    if back {
        app.setup.step = step - 1;
    }
    if next && step == 0 {
        // Remember the one shown as selected, even if it was never clicked.
        app.choose_backend(app.backend_index);
    }
    if skip || (next && last) {
        app.setup.step = 0;
        app.finish_setup();
    } else if next {
        app.setup.step = step + 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_a_model_that_fits() {
        assert_eq!(model_for(Some(16_304)), "qwen3:14b");
        assert_eq!(model_for(Some(8_192)), "qwen3:8b");
        assert_eq!(model_for(Some(4_096)), "qwen3:4b");
        assert_eq!(model_for(None), "qwen3:4b");
    }

    #[test]
    fn reads_download_progress() {
        assert_eq!(progress_of(r#"{"status":"pulling manifest"}"#), Ok(None));
        assert_eq!(progress_of(r#"{"status":"pulling abc","total":100,"completed":40}"#), Ok(Some((40, 100))));
        assert_eq!(progress_of(r#"{"status":"pulling abc","total":100}"#), Ok(Some((0, 100))));
        assert_eq!(progress_of(r#"{"error":"pull model manifest: file does not exist"}"#), Err("pull model manifest: file does not exist".to_owned()));
        assert_eq!(progress_of("not json"), Ok(None));
    }
}
