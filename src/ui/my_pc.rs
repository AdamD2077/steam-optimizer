//! "My PC": the saved system scan, with a rescan button.

use eframe::egui::{self, Ui};

use super::{key_value_grid, row, App};
use crate::fmt;
use crate::install::Package;
use crate::steam::ProtonSource;
use crate::sysinfo::{self, SystemScan, Tool};

const UNKNOWN: &str = "not detected";

pub fn show(app: &mut App, ui: &mut Ui) {
    let mut rescan = false;
    ui.horizontal(|ui| {
        ui.heading("My PC");
        ui.add_space(8.0);
        rescan = ui
            .add_enabled(!app.scanning(), egui::Button::new("Rescan"))
            .on_hover_text("F5")
            .clicked();
        if let Some(scan) = &app.scan {
            if ui
                .button("Copy as JSON")
                .on_hover_text("Copy the scan, exactly as the AI agent will receive it")
                .clicked()
            {
                ui.ctx().copy_text(sysinfo::to_json(scan));
            }
            ui.weak(format!("Scanned {}", fmt::date_time(scan.scanned_at)));
        }
    });
    if rescan {
        app.start_scan(ui.ctx());
    }
    if let Some(error) = &app.scan_error {
        ui.colored_label(ui.visuals().error_fg_color, error);
    }

    let Some(scan) = &app.scan else {
        ui.add_space(12.0);
        if app.scanning() {
            ui.label("Scanning…");
        } else {
            ui.label("No scan yet. Press Rescan.");
        }
        return;
    };

    let installing = app.installing.as_ref().map(|(package, _)| *package);
    let mut install = None;
    egui::ScrollArea::vertical()
        .auto_shrink(false)
        .show(ui, |ui| {
            install = sections(ui, scan, installing);
            if let Some((package, result)) = &app.install_result {
                match result {
                    Ok(()) => {
                        ui.label(format!("{} was installed.", package.label()));
                    }
                    Err(error) => {
                        ui.colored_label(
                            ui.visuals().error_fg_color,
                            format!("{} was not installed. {error}", package.label()),
                        );
                    }
                }
            }
            if let Ok(path) = sysinfo::scan_file() {
                ui.add_space(12.0);
                ui.weak(format!("Saved to {}", path.display()));
            }
        });
    if let Some(package) = install {
        app.start_install(package, ui.ctx());
    }
}

fn section(ui: &mut Ui, title: &str) {
    ui.add_space(14.0);
    ui.strong(title);
    ui.separator();
}

fn or_unknown(value: &Option<String>) -> String {
    value.clone().unwrap_or_else(|| UNKNOWN.to_owned())
}

/// Draw the scan. Returns a tool the user asked to install, if any.
fn sections(ui: &mut Ui, scan: &SystemScan, installing: Option<Package>) -> Option<Package> {
    section(ui, "Hardware");
    key_value_grid(ui, "hardware", |ui| {
        let cpu = &scan.cpu;
        let mut cpu_text = or_unknown(&cpu.model);
        if cpu.threads > 0 {
            cpu_text.push_str(&format!("\n{} cores, {} threads", cpu.cores, cpu.threads));
            if let Some(mhz) = cpu.max_mhz {
                cpu_text.push_str(&format!(", up to {:.1} GHz", f64::from(mhz) / 1000.0));
            }
        }
        row(ui, "CPU", cpu_text);
        row(
            ui,
            "Memory",
            format!(
                "{:.1} GB RAM, {:.1} GB swap",
                scan.ram_mb as f64 / 1024.0,
                scan.swap_mb as f64 / 1024.0
            ),
        );
        if scan.gpus.is_empty() {
            row(ui, "GPU", UNKNOWN);
        }
        for (i, gpu) in scan.gpus.iter().enumerate() {
            let label = if scan.gpus.len() > 1 {
                format!("GPU {}", i + 1)
            } else {
                "GPU".to_owned()
            };
            let name = gpu.name.clone().unwrap_or_else(|| gpu.pci_id.clone());
            let vram = match gpu.vram_mb {
                Some(mb) => format!("{:.0} GB VRAM", (mb as f64 / 1024.0).round()),
                None => "shared or unknown VRAM".to_owned(),
            };
            let mut text = format!("{} {name}\n{vram} · PCI {}", gpu.vendor, gpu.pci_id);
            if scan.gpus.len() > 1 && gpu.boot_gpu {
                text.push_str(" · primary");
            }
            row(ui, &label, text);
        }
    });

    section(ui, "Graphics drivers");
    key_value_grid(ui, "graphics", |ui| {
        for (i, gpu) in scan.gpus.iter().enumerate() {
            let label = if scan.gpus.len() > 1 {
                format!("Kernel driver, GPU {}", i + 1)
            } else {
                "Kernel driver".to_owned()
            };
            let mut text = or_unknown(&gpu.driver);
            if let Some(version) = &gpu.driver_version {
                text.push_str(&format!(" {version}"));
            }
            row(ui, &label, text);
        }
        row(ui, "Mesa", or_unknown(&scan.graphics.mesa_version));
        row(ui, "OpenGL renderer", or_unknown(&scan.graphics.gl_renderer));
        row(ui, "OpenGL version", or_unknown(&scan.graphics.gl_version));
    });

    section(ui, "System");
    key_value_grid(ui, "system", |ui| {
        row(ui, "Distro", or_unknown(&scan.distro));
        row(ui, "Kernel", or_unknown(&scan.kernel));
        row(ui, "Session", or_unknown(&scan.session.session_type));
        row(ui, "Desktop", or_unknown(&scan.session.desktop));
        row(ui, "Compositor", or_unknown(&scan.session.compositor));
    });

    section(ui, "Displays");
    if scan.displays.is_empty() {
        ui.label(UNKNOWN);
    }
    key_value_grid(ui, "displays", |ui| {
        for display in &scan.displays {
            let mut text = format!("{} × {}", display.width, display.height);
            match display.refresh_hz {
                Some(hz) => text.push_str(&format!(" at {}", fmt::refresh(hz))),
                None => text.push_str(", refresh rate not detected"),
            }
            if let (Some(now), Some(max)) = (display.refresh_hz, display.max_refresh_hz) {
                if max - now > 1.0 {
                    text.push_str(&format!(" (supports {})", fmt::refresh(max)));
                }
            }
            if let Some(scale) = display.scale.filter(|s| (s - 1.0).abs() > 0.01) {
                text.push_str(&format!(" · scale {scale}"));
            }
            if let Some(model) = &display.model {
                text.push_str(&format!("\n{model}"));
            }
            row(ui, &display.name, text);
        }
    });

    section(ui, "Proton");
    if scan.proton.is_empty() {
        ui.label("No Proton builds found.");
    }
    key_value_grid(ui, "proton", |ui| {
        for build in &scan.proton {
            let source = match build.source {
                ProtonSource::Valve => "Steam",
                ProtonSource::Custom => "compatibilitytools.d",
            };
            let text = match &build.version {
                Some(version) => format!("{version} · {source}"),
                None => source.to_owned(),
            };
            row(ui, &build.name, text);
        }
    });

    section(ui, "Tools");
    let mut install = None;
    key_value_grid(ui, "tools", |ui| {
        for (package, tool) in [
            (Package::MangoHud, &scan.tools.mangohud),
            (Package::Gamescope, &scan.tools.gamescope),
            (Package::GameMode, &scan.tools.gamemode),
            (Package::Bubblewrap, &scan.tools.bubblewrap),
        ] {
            if tool_row(ui, package, tool, installing) {
                install = Some(package);
            }
        }
    });
    install
}

/// One tool. Returns true if its Install button was clicked.
fn tool_row(ui: &mut Ui, package: Package, tool: &Tool, installing: Option<Package>) -> bool {
    let mut clicked = false;
    ui.weak(package.label());
    if tool.installed {
        let text = match &tool.version {
            Some(version) => format!("installed, version {version}"),
            None => "installed".to_owned(),
        };
        ui.label(text);
    } else {
        ui.horizontal(|ui| {
            ui.colored_label(ui.visuals().warn_fg_color, "not installed");
            if installing == Some(package) {
                ui.spinner();
                ui.weak("Installing… answer the password prompt if one appears.");
            } else {
                clicked = ui
                    .add_enabled(installing.is_none(), egui::Button::new("Install"))
                    .on_hover_text(
                        "Installs it with your system's package manager. \
                         Your desktop will ask for your password.",
                    )
                    .clicked();
            }
        });
    }
    ui.end_row();
    clicked
}
