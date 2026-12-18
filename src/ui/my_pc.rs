//! "My PC": the saved system scan, with a rescan button.

use eframe::egui::{self, Align, Layout, RichText, Ui};

use super::home::big_button;
use super::{short_gpu, theme, App};
use crate::fmt;
use crate::install::Package;
use crate::steam::ProtonSource;
use crate::sysinfo::{self, SystemScan, Tool};

const UNKNOWN: &str = "not detected";
const MAX_WIDTH: f32 = 1180.0;
/// The least height of the System and Tools cards, so they end level.
const SIDE_BY_SIDE: f32 = 184.0;

fn caption(ui: &mut Ui, text: &str) {
    ui.label(RichText::new(text).font(theme::mono(12.0)).color(theme::MUTED));
}

pub fn show(app: &mut App, ui: &mut Ui) {
    let mut rescan = false;
    let mut install = None;
    let mut get_proton = false;
    egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
        let width = (ui.available_width() - 96.0).clamp(320.0, MAX_WIDTH);
        let side = ((ui.available_width() - width) / 2.0).max(0.0);
        ui.horizontal_top(|ui| {
            ui.add_space(side);
            ui.vertical(|ui| {
                ui.set_width(width);
                ui.add_space(28.0);
                rescan = header(app, ui);
                ui.add_space(16.0);
                if let Some(error) = &app.scan_error {
                    theme::notice(ui, theme::RED, |ui| ui.colored_label(theme::RED, error));
                }
                let installing = app.installing.as_ref().map(|(package, _)| *package);
                match &app.scan {
                    Some(scan) => {
                        let proton = match (app.proton_job("GE-Proton"), app.proton_results.get("GE-Proton")) {
                            (Some(job), _) => Proton::Working(job.status()),
                            (None, Some(Ok(name))) => Proton::Done(format!("{name} installed. Restart Steam to use it.")),
                            (None, Some(Err(error))) => Proton::Failed(error.clone()),
                            (None, None) => Proton::Idle,
                        };
                        (install, get_proton) = sections(ui, scan, installing, &proton);
                        if let Some((package, result)) = &app.install_result {
                            match result {
                                Ok(()) => theme::notice(ui, theme::GREEN, |ui| {
                                    ui.label(format!("{} was installed.", package.label()));
                                }),
                                Err(error) => theme::notice(ui, theme::RED, |ui| {
                                    ui.label(format!("{} was not installed. {error}", package.label()));
                                }),
                            }
                        }
                    }
                    None => theme::card(ui, |ui| {
                        let text = if app.scanning() { "Scanning this PC…" } else { "No scan yet. Press Rescan." };
                        ui.label(RichText::new(text).color(theme::MUTED));
                    }),
                }
                ui.add_space(32.0);
            });
        });
    });
    if rescan {
        app.start_scan(ui.ctx());
    }
    if let Some(package) = install {
        app.start_install(package, ui.ctx());
    }
    if get_proton {
        app.start_proton_install(&crate::proton_install::SOURCES[0], ui.ctx());
    }
}

/// Where a GE-Proton install stands.
enum Proton {
    Idle,
    Working(String),
    Done(String),
    Failed(String),
}

/// The title with when the scan was taken, and the two buttons. Returns
/// true if Rescan was clicked.
fn header(app: &mut App, ui: &mut Ui) -> bool {
    let mut rescan = false;
    ui.horizontal(|ui| {
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 8.0;
            let when = match &app.scan {
                Some(scan) => format!("SCANNED {}", fmt::date_time(scan.scanned_at).to_uppercase()),
                None => "NOT SCANNED YET".to_owned(),
            };
            caption(ui, &when);
            ui.label(RichText::new("My PC").font(theme::title_font(38.0)).color(theme::AMBER));
        });
        ui.with_layout(Layout::right_to_left(Align::Max), |ui| {
            ui.spacing_mut().item_spacing.x = 12.0;
            if app.scanning() {
                ui.spinner();
            } else if big_button(ui, "Rescan", theme::RAISED, theme::TEXT, 44.0, 22.0, 15.0)
                .on_hover_text("F5")
                .clicked()
            {
                rescan = true;
            }
            if let Some(scan) = &app.scan {
                let copy = big_button(ui, "Copy for sharing", theme::PANEL, theme::MUTED, 44.0, 18.0, 14.0)
                    .on_hover_text("Copies the scan as JSON, exactly as the AI receives it");
                if copy.clicked() {
                    ui.ctx().copy_text(sysinfo::to_json(scan));
                }
            }
        });
    });
    rescan
}

/// A big fact about the machine: what it is, its name, and one line more.
pub(super) fn tile(ui: &mut Ui, width: f32, label: &str, value: &str, detail: &str) {
    ui.allocate_ui_with_layout(egui::vec2(width, 0.0), Layout::top_down(Align::LEFT), |ui| {
        theme::card(ui, |ui| {
            ui.set_min_height(80.0);
            ui.spacing_mut().item_spacing.y = 8.0;
            caption(ui, label);
            ui.add(
                egui::Label::new(RichText::new(value).font(theme::title_font(24.0)).color(theme::TEXT)).truncate(),
            );
            ui.add(egui::Label::new(RichText::new(detail).color(theme::MUTED)).wrap());
        });
    });
}

/// "Intel(R) Core(TM) i7-14700F" -> "Core i7-14700F".
fn short_cpu(model: &str) -> String {
    let cleaned = model.replace("(R)", "").replace("(TM)", "");
    let cleaned = cleaned.split(" CPU").next().unwrap_or(&cleaned);
    let words: Vec<&str> = cleaned
        .split_whitespace()
        .filter(|word| !matches!(*word, "Intel" | "AMD" | "Processor"))
        .collect();
    if words.is_empty() { model.to_owned() } else { words.join(" ") }
}

/// Whole gigabytes as sold: reported memory is a little under that.
fn installed_gb(mb: u64) -> u64 {
    (mb as f64 / 1024.0 / 4.0).ceil() as u64 * 4
}

/// One line of a card: a muted name, then its value.
pub(super) fn fact(ui: &mut Ui, label: &str, value: &str) {
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        ui.allocate_ui_with_layout(egui::vec2(140.0, 0.0), Layout::top_down(Align::LEFT), |ui| {
            ui.set_min_width(140.0);
            ui.label(RichText::new(label).color(theme::MUTED));
        });
        ui.add(egui::Label::new(RichText::new(value).color(theme::TEXT)).wrap());
    });
}

/// A tool: its name and what it is for; on the right its version with a
/// green dot when it is installed, or `missing` (an Install button).
fn listed(ui: &mut Ui, name: &str, what: &str, version: Option<&str>, missing: impl FnOnce(&mut Ui)) {
    ui.horizontal(|ui| {
        ui.set_min_height(32.0);
        ui.spacing_mut().item_spacing.x = 10.0;
        let color = if version.is_some() { theme::TEXT } else { theme::MUTED };
        ui.label(RichText::new(name).font(theme::semibold(14.5)).color(color));
        ui.label(RichText::new(what).font(theme::body(13.0)).color(theme::MUTED));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| match version {
            Some(version) => {
                let text = if version.is_empty() { "Installed" } else { version };
                theme::status(ui, text, theme::GREEN);
            }
            None => missing(ui),
        });
    });
}

/// The four parts that decide how games run: label, name, one line more.
pub(super) fn headline(scan: &SystemScan) -> [(&'static str, String, String); 4] {
    let gpu = scan.gpus.iter().find(|g| !g.boot_gpu || scan.gpus.len() == 1).or(scan.gpus.first());
    let gpu_name = scan
        .graphics
        .gl_renderer
        .as_deref()
        .or(gpu.and_then(|g| g.name.as_deref()))
        .map_or_else(|| UNKNOWN.to_owned(), short_gpu);
    let gpu_detail = match gpu {
        Some(gpu) => {
            let vram = match gpu.vram_mb {
                Some(mb) => format!("{:.0} GB video memory", (mb as f64 / 1024.0).round()),
                None => "shared video memory".to_owned(),
            };
            format!("{} · {vram}", gpu.vendor)
        }
        None => String::new(),
    };
    let cpu = &scan.cpu;
    let mut cpu_detail = format!("{} cores · {} threads", cpu.cores, cpu.threads);
    if let Some(mhz) = cpu.max_mhz {
        cpu_detail.push_str(&format!(" · {:.1} GHz", f64::from(mhz) / 1000.0));
    }
    let display = scan.displays.first();
    let (display_value, display_detail) = match display {
        Some(display) => {
            let mut detail = match display.refresh_hz {
                Some(hz) => fmt::refresh(hz),
                None => "refresh rate not detected".to_owned(),
            };
            if let (Some(now), Some(max)) = (display.refresh_hz, display.max_refresh_hz) {
                if max - now > 1.0 {
                    detail.push_str(&format!(" (supports {})", fmt::refresh(max)));
                }
            }
            detail.push_str(&format!(" · {}", display.name));
            if let Some(model) = &display.model {
                detail.push_str(&format!(" · {model}"));
            }
            (format!("{} × {}", display.width, display.height), detail)
        }
        None => (UNKNOWN.to_owned(), String::new()),
    };
    [
        ("GRAPHICS CARD", gpu_name, gpu_detail),
        ("PROCESSOR", cpu.model.as_deref().map_or_else(|| UNKNOWN.to_owned(), short_cpu), cpu_detail),
        (
            "MEMORY",
            format!("{} GB", installed_gb(scan.ram_mb)),
            format!("{:.1} GB usable · {:.0} GB swap", scan.ram_mb as f64 / 1024.0, scan.swap_mb as f64 / 1024.0),
        ),
        ("DISPLAY", display_value, display_detail),
    ]
}

/// Draw the scan. Returns a tool the user asked to install, if any, and
/// whether the newest GE-Proton was asked for.
fn sections(ui: &mut Ui, scan: &SystemScan, installing: Option<Package>, proton: &Proton) -> (Option<Package>, bool) {
    let or_unknown = |value: &Option<String>| value.clone().unwrap_or_else(|| UNKNOWN.to_owned());
    let total = ui.available_width();
    let wide = total >= 900.0;

    let tiles = headline(scan);
    let per_row = if wide { 4 } else { 2 };
    let gap = 16.0;
    let width = (total - gap * (per_row - 1) as f32) / per_row as f32;
    for chunk in tiles.chunks(per_row) {
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            for (label, value, detail) in chunk {
                tile(ui, width, label, value, detail);
            }
        });
        ui.add_space(4.0);
    }

    let mut install = None;
    let mut get_proton = false;
    let system = |ui: &mut Ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        theme::heading(ui, "System");
        theme::card(ui, |ui| {
            // As tall as the Tools card beside it.
            ui.set_min_height(SIDE_BY_SIDE);
            ui.spacing_mut().item_spacing.y = 11.0;
            fact(ui, "Distro", &or_unknown(&scan.distro));
            fact(ui, "Kernel", &or_unknown(&scan.kernel));
            let mut session = or_unknown(&scan.session.desktop);
            if let Some(kind) = &scan.session.session_type {
                session.push_str(&format!(" · {kind}"));
            }
            fact(ui, "Desktop", &session);
            for (i, gpu) in scan.gpus.iter().enumerate() {
                let label = if scan.gpus.len() > 1 { format!("Driver, GPU {}", i + 1) } else { "Driver".to_owned() };
                let mut text = or_unknown(&gpu.driver);
                if let Some(version) = &gpu.driver_version {
                    text.push_str(&format!(" {version}"));
                }
                fact(ui, &label, &text);
            }
            fact(ui, "Mesa", &or_unknown(&scan.graphics.mesa_version));
            fact(ui, "OpenGL", &or_unknown(&scan.graphics.gl_version));
            for other in scan.displays.iter().skip(1) {
                let mut text = format!("{} × {}", other.width, other.height);
                if let Some(hz) = other.refresh_hz {
                    text.push_str(&format!(" · {}", fmt::refresh(hz)));
                }
                fact(ui, &other.name, &text);
            }
        });
    };
    let mut tools = |ui: &mut Ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        theme::heading(ui, "Tools");
        theme::card(ui, |ui| {
            ui.set_min_height(SIDE_BY_SIDE);
            ui.spacing_mut().item_spacing.y = 5.0;
            for (package, tool, what) in [
                (Package::MangoHud, &scan.tools.mangohud, "Records sessions"),
                (Package::GameMode, &scan.tools.gamemode, "Keeps the processor fast"),
                (Package::Gamescope, &scan.tools.gamescope, "Upscaling and frame caps"),
                (Package::Bubblewrap, &scan.tools.bubblewrap, "Fences the AI in"),
            ] {
                if tool_row(ui, package, tool, what, installing) {
                    install = Some(package);
                }
            }
            let saves = &scan.tools.ludusavi;
            listed(ui, "Ludusavi", "Backs up saves", saves.installed.then(|| saves.version.as_deref().unwrap_or_default()), |ui| {
                ui.label(RichText::new("Not installed").font(theme::body(13.5)).color(theme::MUTED));
            });
        });
    };
    if wide {
        let left = (total - gap) * 0.5;
        let column = Layout::top_down(Align::LEFT);
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            ui.allocate_ui_with_layout(egui::vec2(left, 0.0), column, system);
            ui.allocate_ui_with_layout(egui::vec2(total - gap - left, 0.0), column, tools);
        });
    } else {
        system(ui);
        tools(ui);
    }

    ui.spacing_mut().item_spacing.y = 0.0;
    theme::heading(ui, &format!("Proton · {}", scan.proton.len()));
    theme::card(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 4.0;
        if scan.proton.is_empty() {
            ui.label(RichText::new("No Proton builds found.").color(theme::MUTED));
        }
        // Names only, side by side; the exact version is one hover away.
        let columns = if wide { 3 } else { 1 };
        let inner = ui.available_width();
        let cell = (inner - gap * (columns - 1) as f32) / columns as f32;
        for row in scan.proton.chunks(columns) {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = gap;
                for build in row {
                    let (rect, response) = ui.allocate_exact_size(egui::vec2(cell, 30.0), egui::Sense::hover());
                    let valve = build.source == ProtonSource::Valve;
                    let color = if valve { theme::MUTED } else { theme::ACCENT };
                    ui.painter().circle_filled(egui::pos2(rect.left() + 4.0, rect.center().y), 3.0, color);
                    let galley = ui.painter().layout_no_wrap(build.name.clone(), theme::body(14.0), theme::TEXT);
                    let text = rect.with_min_x(rect.left() + 18.0);
                    ui.painter().with_clip_rect(text).galley(
                        egui::pos2(text.left(), rect.center().y - galley.size().y / 2.0),
                        galley,
                        theme::TEXT,
                    );
                    let from = if valve { "From Steam" } else { "Added by you" };
                    response.on_hover_text(format!("{}\n{}\n{from}", build.name, build.version.as_deref().unwrap_or_default()));
                }
            });
        }
        ui.add_space(8.0);
        ui.horizontal(|ui| match proton {
            Proton::Working(status) => {
                ui.spinner();
                ui.label(RichText::new(status).color(theme::MUTED));
            }
            other => {
                get_proton = ui
                    .button("Get the newest GE-Proton")
                    .on_hover_text("Downloads about 600 MB from the GE-Proton project on GitHub and checks it before unpacking")
                    .clicked();
                match other {
                    Proton::Done(text) => {
                        ui.colored_label(theme::GREEN, text);
                    }
                    Proton::Failed(text) => {
                        ui.add(egui::Label::new(RichText::new(text).color(theme::RED)).wrap());
                    }
                    _ => {}
                }
            }
        });
    });
    (install, get_proton)
}

/// One tool. Returns true if its Install button was clicked.
fn tool_row(ui: &mut Ui, package: Package, tool: &Tool, what: &str, installing: Option<Package>) -> bool {
    let mut clicked = false;
    let version = tool.installed.then(|| tool.version.as_deref().unwrap_or_default());
    listed(ui, package.label(), what, version, |ui| {
        if installing == Some(package) {
            ui.spinner().on_hover_text("Installing… answer the password prompt if one appears.");
        } else {
            clicked = ui
                .add_enabled(installing.is_none(), theme::primary("Install"))
                .on_hover_text(
                    "Installs it with your system's package manager. \
                     Your desktop will ask for your password.",
                )
                .clicked();
        }
    });
    clicked
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shortens_processor_names() {
        assert_eq!(short_cpu("Intel(R) Core(TM) i7-14700F"), "Core i7-14700F");
        assert_eq!(short_cpu("AMD Ryzen 7 7800X3D 8-Core Processor"), "Ryzen 7 7800X3D 8-Core");
        assert_eq!(short_cpu("Intel(R) Core(TM) i5-9400F CPU @ 2.90GHz"), "Core i5-9400F");
        assert_eq!(installed_gb(31_948), 32);
    }
}
