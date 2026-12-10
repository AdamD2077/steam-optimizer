//! Display resolution and refresh rate.
//!
//! Wayland has no standard way to ask for this, so each compositor's own
//! tool is tried in turn, then `xrandr` (which also works through XWayland),
//! then the kernel's connector list as a last resort (resolution only).

use std::fs;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::run;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Display {
    /// Connector name, e.g. "DP-1".
    pub name: String,
    pub model: Option<String>,
    pub width: u32,
    pub height: u32,
    /// Current refresh rate in Hz; `None` if only the resolution is known.
    pub refresh_hz: Option<f64>,
    /// Highest refresh rate the display offers at the current resolution.
    pub max_refresh_hz: Option<f64>,
    pub scale: Option<f64>,
    /// Which tool the values came from.
    pub source: String,
}

type Parser = fn(&str) -> Vec<Display>;

/// (program, arguments, parser), most specific first.
const SOURCES: &[(&str, &[&str], Parser)] = &[
    ("niri", &["msg", "--json", "outputs"], parse_niri),
    ("hyprctl", &["monitors", "-j"], parse_hyprland),
    ("swaymsg", &["-t", "get_outputs", "-r"], parse_sway),
    ("wlr-randr", &["--json"], parse_wlr_randr),
    ("kscreen-doctor", &["-j"], parse_kscreen),
    ("xrandr", &["--current"], parse_xrandr),
];

pub fn detect() -> Vec<Display> {
    for (program, args, parser) in SOURCES {
        // A tool for a compositor that isn't running exits with an error,
        // so `run` returns None and the next one is tried.
        if let Some(out) = run(program, args) {
            let mut displays = parser(&out);
            if !displays.is_empty() {
                for d in &mut displays {
                    d.source = (*program).to_owned();
                    d.refresh_hz = d.refresh_hz.map(round_hz);
                    d.max_refresh_hz = d.max_refresh_hz.map(round_hz);
                }
                return displays;
            }
        }
    }
    from_sysfs()
}

fn round_hz(hz: f64) -> f64 {
    (hz * 100.0).round() / 100.0
}

fn json(text: &str) -> Option<Value> {
    serde_json::from_str(text).ok()
}

fn u32_at(v: &Value, key: &str) -> Option<u32> {
    v.get(key)?.as_u64()?.try_into().ok()
}

fn string_at(v: &Value, key: &str) -> Option<String> {
    v.get(key)?
        .as_str()
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

/// Highest refresh among `modes` (as (width, height, hz)) matching a size.
fn max_refresh(modes: impl Iterator<Item = (u32, u32, f64)>, width: u32, height: u32) -> Option<f64> {
    modes
        .filter(|&(w, h, _)| w == width && h == height)
        .map(|(_, _, hz)| hz)
        .fold(None, |best: Option<f64>, hz| {
            Some(best.map_or(hz, |b| b.max(hz)))
        })
}

/// `niri msg --json outputs`: a map of connector name to output. Refresh
/// rates are in millihertz. Disabled outputs have a null `current_mode`.
pub fn parse_niri(text: &str) -> Vec<Display> {
    let Some(Value::Object(outputs)) = json(text) else {
        return Vec::new();
    };
    let mut displays: Vec<Display> = outputs
        .iter()
        .filter_map(|(name, out)| {
            let modes = out.get("modes")?.as_array()?;
            let index = usize::try_from(out.get("current_mode")?.as_u64()?).ok()?;
            let mode = modes.get(index)?;
            let (width, height) = (u32_at(mode, "width")?, u32_at(mode, "height")?);
            let hz = |m: &Value| m.get("refresh_rate").and_then(Value::as_f64).map(|r| r / 1000.0);
            Some(Display {
                name: name.clone(),
                model: string_at(out, "model"),
                width,
                height,
                refresh_hz: hz(mode),
                max_refresh_hz: max_refresh(
                    modes.iter().filter_map(|m| {
                        Some((u32_at(m, "width")?, u32_at(m, "height")?, hz(m)?))
                    }),
                    width,
                    height,
                ),
                scale: out.get("logical").and_then(|l| l.get("scale")).and_then(Value::as_f64),
                source: String::new(),
            })
        })
        .collect();
    displays.sort_by(|a, b| a.name.cmp(&b.name));
    displays
}

/// `hyprctl monitors -j`: an array; refresh rate in Hz.
pub fn parse_hyprland(text: &str) -> Vec<Display> {
    let Some(Value::Array(monitors)) = json(text) else {
        return Vec::new();
    };
    monitors
        .iter()
        .filter_map(|m| {
            let (width, height) = (u32_at(m, "width")?, u32_at(m, "height")?);
            // availableModes entries look like "2560x1440@239.97Hz".
            let modes = m
                .get("availableModes")
                .and_then(Value::as_array)
                .map(|list| {
                    list.iter()
                        .filter_map(Value::as_str)
                        .filter_map(parse_mode_string)
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            Some(Display {
                name: string_at(m, "name")?,
                model: string_at(m, "model"),
                width,
                height,
                refresh_hz: m.get("refreshRate").and_then(Value::as_f64),
                max_refresh_hz: max_refresh(modes.into_iter(), width, height),
                scale: m.get("scale").and_then(Value::as_f64),
                source: String::new(),
            })
        })
        .collect()
}

/// "2560x1440@239.97Hz" -> (2560, 1440, 239.97)
fn parse_mode_string(mode: &str) -> Option<(u32, u32, f64)> {
    let (size, rate) = mode.split_once('@')?;
    let (w, h) = size.split_once('x')?;
    Some((
        w.trim().parse().ok()?,
        h.trim().parse().ok()?,
        rate.trim().trim_end_matches("Hz").parse().ok()?,
    ))
}

/// `swaymsg -t get_outputs -r`: an array; refresh in millihertz.
pub fn parse_sway(text: &str) -> Vec<Display> {
    let Some(Value::Array(outputs)) = json(text) else {
        return Vec::new();
    };
    outputs
        .iter()
        .filter(|o| o.get("active").and_then(Value::as_bool).unwrap_or(true))
        .filter_map(|o| {
            let mode = o.get("current_mode")?;
            let (width, height) = (u32_at(mode, "width")?, u32_at(mode, "height")?);
            let hz = |m: &Value| m.get("refresh").and_then(Value::as_f64).map(|r| r / 1000.0);
            let modes = o.get("modes").and_then(Value::as_array);
            Some(Display {
                name: string_at(o, "name")?,
                model: string_at(o, "model"),
                width,
                height,
                refresh_hz: hz(mode),
                max_refresh_hz: modes.and_then(|modes| {
                    max_refresh(
                        modes.iter().filter_map(|m| {
                            Some((u32_at(m, "width")?, u32_at(m, "height")?, hz(m)?))
                        }),
                        width,
                        height,
                    )
                }),
                scale: o.get("scale").and_then(Value::as_f64),
                source: String::new(),
            })
        })
        .collect()
}

/// `wlr-randr --json`: an array; each mode has `current` and refresh in Hz.
pub fn parse_wlr_randr(text: &str) -> Vec<Display> {
    let Some(Value::Array(outputs)) = json(text) else {
        return Vec::new();
    };
    outputs
        .iter()
        .filter(|o| o.get("enabled").and_then(Value::as_bool).unwrap_or(true))
        .filter_map(|o| {
            let modes = o.get("modes")?.as_array()?;
            let mode = modes
                .iter()
                .find(|m| m.get("current").and_then(Value::as_bool) == Some(true))?;
            let (width, height) = (u32_at(mode, "width")?, u32_at(mode, "height")?);
            let hz = |m: &Value| m.get("refresh").and_then(Value::as_f64);
            Some(Display {
                name: string_at(o, "name")?,
                model: string_at(o, "model"),
                width,
                height,
                refresh_hz: hz(mode),
                max_refresh_hz: max_refresh(
                    modes.iter().filter_map(|m| {
                        Some((u32_at(m, "width")?, u32_at(m, "height")?, hz(m)?))
                    }),
                    width,
                    height,
                ),
                scale: o.get("scale").and_then(Value::as_f64),
                source: String::new(),
            })
        })
        .collect()
}

/// `kscreen-doctor -j` (KDE): `outputs[]` with `currentModeId` and `modes[]`.
pub fn parse_kscreen(text: &str) -> Vec<Display> {
    let Some(root) = json(text) else {
        return Vec::new();
    };
    let Some(outputs) = root.get("outputs").and_then(Value::as_array) else {
        return Vec::new();
    };
    outputs
        .iter()
        .filter(|o| o.get("enabled").and_then(Value::as_bool).unwrap_or(true))
        .filter_map(|o| {
            let modes = o.get("modes")?.as_array()?;
            // The id is a string in some versions and a number in others.
            let id_of = |v: &Value| match v {
                Value::String(s) => Some(s.clone()),
                Value::Number(n) => Some(n.to_string()),
                _ => None,
            };
            let current = id_of(o.get("currentModeId")?)?;
            let size = |m: &Value| {
                let s = m.get("size")?;
                Some((u32_at(s, "width")?, u32_at(s, "height")?))
            };
            let hz = |m: &Value| m.get("refreshRate").and_then(Value::as_f64);
            let mode = modes
                .iter()
                .find(|m| m.get("id").and_then(id_of).as_deref() == Some(&current))?;
            let (width, height) = size(mode)?;
            Some(Display {
                name: string_at(o, "name")?,
                model: None,
                width,
                height,
                refresh_hz: hz(mode),
                max_refresh_hz: max_refresh(
                    modes.iter().filter_map(|m| {
                        let (w, h) = size(m)?;
                        Some((w, h, hz(m)?))
                    }),
                    width,
                    height,
                ),
                scale: o.get("scale").and_then(Value::as_f64),
                source: String::new(),
            })
        })
        .collect()
}

/// `xrandr --current` text output. The current mode is marked with `*`.
pub fn parse_xrandr(text: &str) -> Vec<Display> {
    let mut displays: Vec<Display> = Vec::new();
    let mut active = false;
    for line in text.lines() {
        if !line.starts_with(char::is_whitespace) {
            // "DP-1 connected primary 2560x1440+0+0 (normal ...) 590mm x 330mm"
            let mut words = line.split_whitespace();
            let (Some(name), Some("connected")) = (words.next(), words.next()) else {
                active = false;
                continue;
            };
            // Geometry is missing when the output is connected but off.
            let geometry = words.find_map(|w| {
                let (size, _) = w.split_once('+')?;
                let (width, height) = size.split_once('x')?;
                Some((width.parse().ok()?, height.parse().ok()?))
            });
            active = geometry.is_some();
            if let Some((width, height)) = geometry {
                displays.push(Display {
                    name: name.to_owned(),
                    width,
                    height,
                    ..Default::default()
                });
            }
        } else if active {
            // "   2560x1440    239.88*+   119.99    59.95"
            let Some(display) = displays.last_mut() else {
                continue;
            };
            // The first word is the mode's size; the rest are its rates.
            let rates: Vec<(f64, bool)> = line
                .split_whitespace()
                .skip(1)
                .filter_map(|w| {
                    let current = w.contains('*');
                    w.trim_end_matches(['*', '+'])
                        .parse()
                        .ok()
                        .map(|hz| (hz, current))
                })
                .collect();
            if let Some(&(hz, _)) = rates.iter().find(|(_, current)| *current) {
                display.refresh_hz = Some(hz);
                display.max_refresh_hz = rates.iter().map(|&(hz, _)| hz).reduce(f64::max);
            }
        }
    }
    displays
}

/// Last resort: connected connectors in sysfs. The first listed mode is the
/// preferred one, which is usually but not always what is in use.
fn from_sysfs() -> Vec<Display> {
    let mut displays = Vec::new();
    for entry in fs::read_dir("/sys/class/drm").into_iter().flatten().flatten() {
        let file_name = entry.file_name();
        let Some((_, connector)) = file_name.to_str().and_then(|n| n.split_once('-')) else {
            continue;
        };
        let path = entry.path();
        let connected = fs::read_to_string(path.join("status"))
            .is_ok_and(|s| s.trim() == "connected");
        if !connected {
            continue;
        }
        let Some((width, height)) = fs::read_to_string(path.join("modes"))
            .ok()
            .and_then(|modes| parse_sysfs_mode(modes.lines().next()?))
        else {
            continue;
        };
        displays.push(Display {
            name: connector.to_owned(),
            width,
            height,
            source: "sysfs (preferred mode)".to_owned(),
            ..Default::default()
        });
    }
    displays.sort_by(|a, b| a.name.cmp(&b.name));
    displays
}

/// "2560x1440" or "1920x1080i"
pub fn parse_sysfs_mode(mode: &str) -> Option<(u32, u32)> {
    let (w, h) = mode.trim().split_once('x')?;
    let h = h.trim_end_matches(|c: char| !c.is_ascii_digit());
    Some((w.parse().ok()?, h.parse().ok()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn niri_outputs() {
        let text = r#"{
          "DP-1": {"name":"DP-1","make":"GIGA-BYTE","model":"GO27Q24",
            "modes":[
              {"width":2560,"height":1440,"refresh_rate":59951,"is_preferred":true},
              {"width":2560,"height":1440,"refresh_rate":239970,"is_preferred":false},
              {"width":1920,"height":1080,"refresh_rate":360000,"is_preferred":false}],
            "current_mode":0,
            "logical":{"x":0,"y":0,"width":2048,"height":1152,"scale":1.25,"transform":"Normal"}},
          "HDMI-A-1": {"name":"HDMI-A-1","modes":[{"width":1920,"height":1080,"refresh_rate":60000}],
            "current_mode":null,"logical":null}
        }"#;
        let d = parse_niri(text);
        assert_eq!(d.len(), 1, "disabled output is skipped");
        assert_eq!(d[0].name, "DP-1");
        assert_eq!(d[0].model.as_deref(), Some("GO27Q24"));
        assert_eq!((d[0].width, d[0].height), (2560, 1440));
        assert_eq!(d[0].refresh_hz, Some(59.951));
        assert_eq!(d[0].max_refresh_hz, Some(239.97), "only same-resolution modes count");
        assert_eq!(d[0].scale, Some(1.25));
    }

    #[test]
    fn hyprland_monitors() {
        let text = r#"[{"id":0,"name":"DP-2","model":"LG","width":3440,"height":1440,
            "refreshRate":143.92,"scale":1.0,
            "availableModes":["3440x1440@143.92Hz","3440x1440@59.97Hz","1920x1080@165.00Hz"]}]"#;
        let d = parse_hyprland(text);
        assert_eq!((d[0].width, d[0].height), (3440, 1440));
        assert_eq!(d[0].refresh_hz, Some(143.92));
        assert_eq!(d[0].max_refresh_hz, Some(143.92));
    }

    #[test]
    fn sway_outputs() {
        let text = r#"[
          {"name":"eDP-1","model":"0x1234","active":true,"scale":2.0,
           "current_mode":{"width":2880,"height":1800,"refresh":90001},
           "modes":[{"width":2880,"height":1800,"refresh":60001},{"width":2880,"height":1800,"refresh":90001}]},
          {"name":"DP-3","active":false,"current_mode":{"width":0,"height":0,"refresh":0},"modes":[]}]"#;
        let d = parse_sway(text);
        assert_eq!(d.len(), 1);
        assert_eq!(d[0].refresh_hz, Some(90.001));
        assert_eq!(d[0].max_refresh_hz, Some(90.001));
        assert_eq!(d[0].scale, Some(2.0));
    }

    #[test]
    fn wlr_randr_outputs() {
        let text = r#"[{"name":"DP-1","enabled":true,"scale":1.0,"modes":[
            {"width":1920,"height":1080,"refresh":60.0,"preferred":true,"current":false},
            {"width":1920,"height":1080,"refresh":144.001,"preferred":false,"current":true}]},
          {"name":"DP-2","enabled":false,"modes":[]}]"#;
        let d = parse_wlr_randr(text);
        assert_eq!(d.len(), 1);
        assert_eq!((d[0].width, d[0].height), (1920, 1080));
        assert_eq!(d[0].refresh_hz, Some(144.001));
    }

    #[test]
    fn kscreen_outputs_with_string_or_numeric_mode_ids() {
        for id in [r#""2""#, "2"] {
            let text = format!(
                r#"{{"outputs":[{{"name":"DP-1","enabled":true,"currentModeId":{id},"scale":1.5,
                  "modes":[{{"id":"1","size":{{"width":3840,"height":2160}},"refreshRate":60.0}},
                           {{"id":"2","size":{{"width":3840,"height":2160}},"refreshRate":143.99}}]}}]}}"#
            );
            let d = parse_kscreen(&text);
            assert_eq!(d.len(), 1, "id form {id}");
            assert_eq!((d[0].width, d[0].height), (3840, 2160));
            assert_eq!(d[0].refresh_hz, Some(143.99));
        }
    }

    #[test]
    fn xrandr_text() {
        // Mode lines are indented; a raw string keeps that intact.
        let text = r"Screen 0: minimum 16 x 16, current 4480 x 1440, maximum 32767 x 32767
DP-1 connected primary 2560x1440+0+0 (normal left inverted right x axis y axis) 590mm x 330mm
   2560x1440    239.88*+ 119.99    59.95  
   1920x1080    239.84  
HDMI-A-1 connected 1920x1080+2560+0 (normal left inverted right x axis y axis) 530mm x 300mm
   1920x1080     60.00*+
DP-2 disconnected (normal left inverted right x axis y axis)
DP-3 connected (normal left inverted right x axis y axis)
   1280x720      60.00 +
";
        let d = parse_xrandr(text);
        assert_eq!(d.len(), 2, "off and disconnected outputs are skipped");
        assert_eq!(d[0].name, "DP-1");
        assert_eq!((d[0].width, d[0].height), (2560, 1440));
        assert_eq!(d[0].refresh_hz, Some(239.88));
        assert_eq!(d[0].max_refresh_hz, Some(239.88));
        assert_eq!(d[1].name, "HDMI-A-1");
        assert_eq!(d[1].refresh_hz, Some(60.0));
    }

    #[test]
    fn garbage_input_yields_nothing() {
        for parser in [parse_niri, parse_hyprland, parse_sway, parse_wlr_randr, parse_kscreen, parse_xrandr] {
            assert!(parser("").is_empty());
            assert!(parser("not json {").is_empty());
            assert!(parser("[1, 2, {\"x\": null}]").is_empty());
        }
    }

    #[test]
    fn sysfs_modes() {
        assert_eq!(parse_sysfs_mode("2560x1440\n"), Some((2560, 1440)));
        assert_eq!(parse_sysfs_mode("1920x1080i"), Some((1920, 1080)));
        assert_eq!(parse_sysfs_mode("garbage"), None);
    }
}
