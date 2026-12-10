//! GPU detection from `/sys/class/drm`, which works the same way for AMD,
//! Intel and Nvidia. Vendor tools are only used for values sysfs lacks.

use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};

use super::run;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Gpu {
    /// "AMD", "Nvidia", "Intel" or the raw PCI vendor id.
    pub vendor: String,
    pub name: Option<String>,
    /// "vendor:device" in hex, e.g. "1002:7550".
    pub pci_id: String,
    /// Kernel driver: "amdgpu", "nvidia", "i915", "xe", "nouveau", ...
    pub driver: Option<String>,
    /// Version of a proprietary driver (Nvidia). Mesa drivers are versioned
    /// with Mesa itself; see `graphics.mesa_version`.
    pub driver_version: Option<String>,
    /// Dedicated video memory. `None` for integrated GPUs that share RAM.
    pub vram_mb: Option<u64>,
    /// The GPU the firmware booted on; on a laptop this is the integrated one.
    pub boot_gpu: bool,
}

pub fn vendor_name(vendor_id: &str) -> String {
    match vendor_id {
        "1002" | "1022" => "AMD".to_owned(),
        "10de" => "Nvidia".to_owned(),
        "8086" => "Intel".to_owned(),
        other => other.to_owned(),
    }
}

fn read_trimmed(path: &Path) -> Option<String> {
    fs::read_to_string(path).ok().map(|s| s.trim().to_owned())
}

fn read_hex_id(path: &Path) -> Option<String> {
    read_trimmed(path).map(|s| s.trim_start_matches("0x").to_lowercase())
}

pub fn detect() -> Vec<Gpu> {
    let mut cards: Vec<_> = fs::read_dir("/sys/class/drm")
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| {
            // "card0", "card1" - not connectors like "card1-DP-1".
            e.file_name()
                .to_str()
                .and_then(|n| n.strip_prefix("card"))
                .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
        })
        .map(|e| e.path())
        .collect();
    cards.sort();

    let nvidia = nvidia_smi();
    let mut gpus = Vec::new();
    for card in cards {
        let dev = card.join("device");
        let (Some(vendor_id), Some(device_id)) = (
            read_hex_id(&dev.join("vendor")),
            read_hex_id(&dev.join("device")),
        ) else {
            // Not a PCI device (e.g. a virtual or platform display driver).
            continue;
        };
        let driver = fs::read_link(dev.join("driver"))
            .ok()
            .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()));
        let slot = fs::canonicalize(&dev)
            .ok()
            .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()));

        let mut gpu = Gpu {
            vendor: vendor_name(&vendor_id),
            name: slot.as_deref().and_then(lspci_name),
            pci_id: format!("{vendor_id}:{device_id}"),
            driver,
            driver_version: None,
            // amdgpu exposes this; other drivers are handled below.
            vram_mb: read_trimmed(&dev.join("mem_info_vram_total"))
                .and_then(|s| s.parse::<u64>().ok())
                .map(|bytes| bytes / (1024 * 1024)),
            boot_gpu: read_trimmed(&dev.join("boot_vga")).as_deref() == Some("1"),
        };

        if vendor_id == "10de" {
            // Match by PCI slot where possible, else take the only entry.
            let entry = nvidia
                .iter()
                .find(|n| slot.as_deref().is_some_and(|s| s.eq_ignore_ascii_case(&n.slot)))
                .or(if nvidia.len() == 1 { nvidia.first() } else { None });
            if let Some(entry) = entry {
                gpu.name = gpu.name.or_else(|| Some(entry.name.clone()));
                gpu.vram_mb = gpu.vram_mb.or(entry.vram_mb);
                gpu.driver_version = entry.driver_version.clone();
            }
            if gpu.driver_version.is_none() {
                gpu.driver_version = read_trimmed(Path::new("/sys/module/nvidia/version"));
            }
        }
        gpus.push(gpu);
    }
    gpus
}

/// Human-readable device name from `lspci`, if it is installed.
fn lspci_name(slot: &str) -> Option<String> {
    let out = run("lspci", &["-vmm", "-s", slot])?;
    parse_lspci_device(&out)
}

pub fn parse_lspci_device(out: &str) -> Option<String> {
    out.lines()
        .find_map(|line| line.strip_prefix("Device:"))
        .map(|name| name.trim().to_owned())
        .filter(|name| !name.is_empty())
}

#[derive(Debug, PartialEq, Eq)]
pub struct NvidiaEntry {
    /// PCI slot normalised to sysfs form, e.g. "0000:01:00.0".
    pub slot: String,
    pub name: String,
    pub vram_mb: Option<u64>,
    pub driver_version: Option<String>,
}

fn nvidia_smi() -> Vec<NvidiaEntry> {
    run(
        "nvidia-smi",
        &[
            "--query-gpu=pci.bus_id,name,memory.total,driver_version",
            "--format=csv,noheader,nounits",
        ],
    )
    .map(|out| parse_nvidia_smi(&out))
    .unwrap_or_default()
}

pub fn parse_nvidia_smi(out: &str) -> Vec<NvidiaEntry> {
    out.lines()
        .filter_map(|line| {
            let mut fields = line.split(',').map(str::trim);
            let bus = fields.next()?;
            let name = fields.next()?;
            let vram = fields.next()?;
            let driver = fields.next()?;
            // nvidia-smi prints an 8-digit PCI domain; sysfs uses 4.
            let slot = match bus.split_once(':') {
                Some((domain, rest)) if domain.len() == 8 => {
                    format!("{}:{rest}", &domain[4..])
                }
                _ => bus.to_owned(),
            };
            Some(NvidiaEntry {
                slot: slot.to_lowercase(),
                name: name.to_owned(),
                vram_mb: vram.parse().ok(),
                driver_version: (!driver.is_empty()).then(|| driver.to_owned()),
            })
        })
        .collect()
}

/// Mesa names its main driver library `libgallium-<version>.so`, which gives
/// the version without a GL context or `glxinfo`.
pub fn mesa_version_from_libs() -> Option<String> {
    const LIB_DIRS: &[&str] = &[
        "/usr/lib/x86_64-linux-gnu",
        "/usr/lib/aarch64-linux-gnu",
        "/usr/lib64",
        "/usr/lib",
        "/run/opengl-driver/lib", // NixOS
    ];
    LIB_DIRS.iter().find_map(|dir| {
        fs::read_dir(dir).ok()?.flatten().find_map(|entry| {
            mesa_from_lib_name(&entry.file_name().to_string_lossy())
        })
    })
}

pub fn mesa_from_lib_name(file_name: &str) -> Option<String> {
    let version = file_name
        .strip_prefix("libgallium-")?
        .strip_suffix(".so")?;
    version
        .starts_with(|c: char| c.is_ascii_digit())
        .then(|| version.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vendor_names() {
        assert_eq!(vendor_name("1002"), "AMD");
        assert_eq!(vendor_name("10de"), "Nvidia");
        assert_eq!(vendor_name("8086"), "Intel");
        assert_eq!(vendor_name("1af4"), "1af4");
    }

    #[test]
    fn lspci_device_line() {
        let out = "Slot:\t03:00.0\nClass:\tVGA compatible controller\n\
                   Vendor:\tAdvanced Micro Devices, Inc. [AMD/ATI]\n\
                   Device:\tNavi 48 [Radeon RX 9070/9070 XT/9070 GRE]\nSVendor:\tGigabyte\n";
        assert_eq!(
            parse_lspci_device(out).as_deref(),
            Some("Navi 48 [Radeon RX 9070/9070 XT/9070 GRE]")
        );
        assert_eq!(parse_lspci_device("Slot:\t03:00.0\n"), None);
    }

    #[test]
    fn nvidia_smi_csv() {
        let out = "00000000:01:00.0, NVIDIA GeForce RTX 4070, 12282, 570.86.16\n\
                   00000000:0A:00.0, NVIDIA GeForce GTX 1050, [N/A], 570.86.16\n";
        let gpus = parse_nvidia_smi(out);
        assert_eq!(
            gpus[0],
            NvidiaEntry {
                slot: "0000:01:00.0".into(),
                name: "NVIDIA GeForce RTX 4070".into(),
                vram_mb: Some(12282),
                driver_version: Some("570.86.16".into()),
            }
        );
        assert_eq!(gpus[1].slot, "0000:0a:00.0");
        assert_eq!(gpus[1].vram_mb, None);
        assert!(parse_nvidia_smi("garbage").is_empty());
    }

    #[test]
    fn mesa_library_name() {
        assert_eq!(
            mesa_from_lib_name("libgallium-26.2.4-1ubuntu1.so").as_deref(),
            Some("26.2.4-1ubuntu1")
        );
        assert_eq!(mesa_from_lib_name("libgallium-foo.so"), None);
        assert_eq!(mesa_from_lib_name("libGL.so.1"), None);
    }
}
