//! The few things that are not on disk: the share of players holding each
//! achievement, ProtonDB ratings and achievement pictures.
//!
//! Requests carry an appid and nothing else. Only the hosts below are
//! contacted, everything is cached under the data directory, and the app
//! works without any of it.

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, SystemTime};

use crate::paths;

const PERCENT_URL: &str =
    "https://api.steampowered.com/ISteamUserStats/GetGlobalAchievementPercentagesForApp/v2/?gameid=";
const PROTONDB_URL: &str = "https://www.protondb.com/api/v1/reports/summaries/";
/// Community list of how games with anti-cheat run on Linux.
const ANTICHEAT_URL: &str =
    "https://raw.githubusercontent.com/AreWeAntiCheatYet/AreWeAntiCheatYet/master/games.json";
const ICON_URL: &str = "https://shared.steamstatic.com/community_assets/images/apps/";

const MAX_JSON: u64 = 2 * 1024 * 1024;
const MAX_LIST: u64 = 8 * 1024 * 1024;
const MAX_IMAGE: u64 = 2 * 1024 * 1024;
/// Ratings and percentages are fetched again after this long.
const FRESH_FOR: Duration = Duration::from_secs(7 * 24 * 3600);
const WORKERS: usize = 3;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Job {
    Percentages(u32),
    ProtonDb(u32),
    AntiCheat(u32),
    /// An achievement picture, by its file name on Steam's servers.
    Icon { appid: u32, name: String },
    /// Work out a game's colours from one of its pictures on disk.
    Tint { appid: u32, image: PathBuf },
}

#[derive(Debug, Clone, PartialEq)]
pub enum Done {
    Percentages(u32, BTreeMap<String, f32>),
    /// ProtonDB tier such as "gold"; `None` when it has no rating.
    ProtonDb(u32, Option<String>),
    /// `None` when the game is not on the list.
    AntiCheat(u32, Option<AntiCheat>),
    Icon { appid: u32, name: String, path: PathBuf },
    Tint { appid: u32, tint: Tint },
}

/// What the community list says about a game's anti-cheat on Linux.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AntiCheat {
    /// "Supported", "Running", "Planned", "Broken" or "Denied".
    pub status: String,
    pub systems: Vec<String>,
}

impl AntiCheat {
    /// True when the game is known to start and play on Linux.
    pub fn works(&self) -> bool {
        matches!(self.status.as_str(), "Supported" | "Running")
    }
}

/// Colours taken from a game's artwork.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tint {
    /// A dark shade for backgrounds.
    pub dark: [u8; 3],
    /// A bright shade of the same hue.
    pub bright: [u8; 3],
}

/// Background workers. Each job is done once per run; results arrive
/// through `poll`.
pub struct Fetcher {
    jobs: Sender<Job>,
    done: Receiver<Done>,
    asked: HashSet<Job>,
}

impl Fetcher {
    /// `wake` is called from a worker whenever a result is ready.
    pub fn new(wake: impl Fn() + Send + Sync + 'static) -> Self {
        let (jobs, job_rx) = mpsc::channel::<Job>();
        let (done_tx, done) = mpsc::channel();
        let job_rx = Arc::new(Mutex::new(job_rx));
        let wake = Arc::new(wake);
        let cache = paths::data_dir().map(|d| d.join("cache"));
        for _ in 0..WORKERS {
            let job_rx = Arc::clone(&job_rx);
            let done_tx = done_tx.clone();
            let wake = Arc::clone(&wake);
            let cache = cache.clone();
            thread::spawn(move || loop {
                let job = match job_rx.lock() {
                    Ok(rx) => rx.recv(),
                    Err(_) => return,
                };
                let Ok(job) = job else { return };
                if let Some(result) = run(&job, cache.as_deref()) {
                    if done_tx.send(result).is_err() {
                        return;
                    }
                    wake();
                }
            });
        }
        Self {
            jobs,
            done,
            asked: HashSet::new(),
        }
    }

    /// Queue a job unless it was already asked for.
    pub fn request(&mut self, job: Job) {
        if self.asked.insert(job.clone()) {
            let _ = self.jobs.send(job);
        }
    }

    pub fn poll(&mut self) -> Vec<Done> {
        self.done.try_iter().collect()
    }
}

fn run(job: &Job, cache: Option<&Path>) -> Option<Done> {
    match job {
        Job::Percentages(appid) => {
            let file = cache.map(|c| c.join(format!("percent/{appid}.json")));
            let body = cached_or_fetch(file.as_deref(), &format!("{PERCENT_URL}{appid}"), MAX_JSON)?;
            Some(Done::Percentages(*appid, parse_percentages(&body)))
        }
        Job::ProtonDb(appid) => {
            let file = cache.map(|c| c.join(format!("protondb/{appid}.json")));
            let body =
                cached_or_fetch(file.as_deref(), &format!("{PROTONDB_URL}{appid}.json"), MAX_JSON);
            // No body means no reports (404) or no network; both show as unrated.
            Some(Done::ProtonDb(*appid, body.and_then(|b| parse_tier(&b))))
        }
        Job::AntiCheat(appid) => {
            // One list for every game; the same cached file answers each.
            let file = cache.map(|c| c.join("anticheat/games.json"));
            let body = cached_or_fetch(file.as_deref(), ANTICHEAT_URL, MAX_LIST);
            Some(Done::AntiCheat(*appid, body.and_then(|b| parse_anticheat(&b, *appid))))
        }
        Job::Icon { appid, name } => Some(Done::Icon {
            appid: *appid,
            name: name.clone(),
            path: icon(cache?, *appid, name)?,
        }),
        Job::Tint { appid, image } => {
            let bytes = fs::read(image).ok()?;
            let picture = image::load_from_memory(&bytes).ok()?.thumbnail(48, 48).to_rgb8();
            Some(Done::Tint {
                appid: *appid,
                tint: tint_of(picture.pixels().map(|p| p.0)),
            })
        }
    }
}

/// An achievement's picture in the cache, downloaded if it is not there.
fn icon(cache: &Path, appid: u32, name: &str) -> Option<PathBuf> {
    if !safe_name(name) {
        return None;
    }
    let path = cache.join(format!("icons/{appid}/{name}"));
    if !path.is_file() {
        let bytes = fetch(&format!("{ICON_URL}{appid}/{name}"), MAX_IMAGE)?;
        // Only keep what really is a picture.
        image::guess_format(&bytes).ok()?;
        write_atomic(&path, &bytes)?;
    }
    Some(path)
}

/// The same, from a thread that may wait for the download.
pub fn icon_file(appid: u32, name: &str) -> Option<PathBuf> {
    icon(&paths::data_dir()?.join("cache"), appid, name)
}

fn safe_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 80
        && !name.starts_with('.')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

fn is_fresh(path: &Path) -> bool {
    fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| SystemTime::now().duration_since(t).ok())
        .is_some_and(|age| age < FRESH_FOR)
}

/// A fresh cached copy, else a download (saved for next time), else a
/// stale cached copy.
fn cached_or_fetch(file: Option<&Path>, url: &str, limit: u64) -> Option<Vec<u8>> {
    if let Some(file) = file {
        if is_fresh(file) {
            if let Ok(bytes) = fs::read(file) {
                return Some(bytes);
            }
        }
    }
    match fetch(url, limit) {
        Some(bytes) => {
            if let Some(file) = file {
                let _ = write_atomic(file, &bytes);
            }
            Some(bytes)
        }
        None => file.and_then(|f| fs::read(f).ok()),
    }
}

fn write_atomic(path: &Path, bytes: &[u8]) -> Option<()> {
    fs::create_dir_all(path.parent()?).ok()?;
    let tmp = path.with_extension("part");
    fs::write(&tmp, bytes).ok()?;
    fs::rename(&tmp, path).ok()
}

fn fetch(url: &str, limit: u64) -> Option<Vec<u8>> {
    let agent = ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(15))
        .redirects(2)
        .user_agent("steam-optimizer")
        .build();
    let response = agent.get(url).call().ok()?;
    let mut bytes = Vec::new();
    response
        .into_reader()
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    (bytes.len() as u64 <= limit).then_some(bytes)
}

/// Achievement id -> percent of players, from Steam's public answer.
pub fn parse_percentages(json: &[u8]) -> BTreeMap<String, f32> {
    let mut out = BTreeMap::new();
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(json) else {
        return out;
    };
    let list = value
        .get("achievementpercentages")
        .and_then(|v| v.get("achievements"))
        .and_then(|v| v.as_array());
    for item in list.into_iter().flatten() {
        let name = item.get("name").and_then(|v| v.as_str());
        // Steam has sent this both as a number and as text.
        let percent = item.get("percent").and_then(|v| {
            v.as_f64()
                .or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()))
        });
        if let (Some(name), Some(p)) = (name, percent) {
            if (0.0..=100.0).contains(&p) {
                out.insert(name.to_owned(), p as f32);
            }
        }
    }
    out
}

/// A game's entry in the anti-cheat list, found by its Steam appid.
pub fn parse_anticheat(json: &[u8], appid: u32) -> Option<AntiCheat> {
    let value = serde_json::from_slice::<serde_json::Value>(json).ok()?;
    let wanted = appid.to_string();
    let game = value.as_array()?.iter().find(|game| {
        game.get("storeIds").and_then(|ids| ids.get("steam")).and_then(|id| id.as_str()) == Some(wanted.as_str())
    })?;
    let status = game.get("status")?.as_str()?.trim();
    let known = ["Supported", "Running", "Planned", "Broken", "Denied"];
    let systems = game
        .get("anticheats")
        .and_then(|list| list.as_array())
        .into_iter()
        .flatten()
        .filter_map(|name| name.as_str())
        .filter(|name| !name.is_empty() && name.len() <= 40)
        .take(4)
        .map(str::to_owned)
        .collect();
    known.contains(&status).then(|| AntiCheat { status: status.to_owned(), systems })
}

/// The tier from a ProtonDB summary, lower case.
pub fn parse_tier(json: &[u8]) -> Option<String> {
    let value = serde_json::from_slice::<serde_json::Value>(json).ok()?;
    let tier = value.get("tier")?.as_str()?.trim().to_lowercase();
    let known = ["platinum", "gold", "silver", "bronze", "borked", "native"];
    known.contains(&tier.as_str()).then_some(tier)
}

/// Pick a game's colours: the average hue of its colourful pixels, as a
/// dark background shade and a bright accent.
pub fn tint_of(pixels: impl Iterator<Item = [u8; 3]>) -> Tint {
    // Hue is an angle, so it is averaged as a vector, weighted by how
    // colourful the pixel is.
    let (mut x, mut y, mut weight, mut count) = (0.0f32, 0.0f32, 0.0f32, 0u32);
    for [r, g, b] in pixels {
        let (h, s, v) = to_hsv(r, g, b);
        let w = s * v;
        x += h.to_radians().cos() * w;
        y += h.to_radians().sin() * w;
        weight += w;
        count += 1;
    }
    let colourful = count > 0 && weight / count as f32 > 0.04;
    if !colourful {
        return Tint {
            dark: [26, 26, 32],
            bright: [232, 232, 240],
        };
    }
    let hue = y.atan2(x).to_degrees().rem_euclid(360.0);
    Tint {
        dark: from_hsv(hue, 0.62, 0.25),
        bright: from_hsv(hue, 0.42, 0.97),
    }
}

fn to_hsv(r: u8, g: u8, b: u8) -> (f32, f32, f32) {
    let (r, g, b) = (f32::from(r) / 255.0, f32::from(g) / 255.0, f32::from(b) / 255.0);
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let delta = max - min;
    let hue = if delta == 0.0 {
        0.0
    } else if max == r {
        60.0 * ((g - b) / delta).rem_euclid(6.0)
    } else if max == g {
        60.0 * ((b - r) / delta + 2.0)
    } else {
        60.0 * ((r - g) / delta + 4.0)
    };
    (hue, if max == 0.0 { 0.0 } else { delta / max }, max)
}

fn from_hsv(h: f32, s: f32, v: f32) -> [u8; 3] {
    let c = v * s;
    let x = c * (1.0 - ((h / 60.0).rem_euclid(2.0) - 1.0).abs());
    let m = v - c;
    let (r, g, b) = match (h / 60.0) as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let byte = |f: f32| ((f + m) * 255.0).round().clamp(0.0, 255.0) as u8;
    [byte(r), byte(g), byte(b)]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percentages_as_text_or_numbers() {
        let json = br#"{"achievementpercentages":{"achievements":[
            {"name":"A","percent":"76.7"},{"name":"B","percent":12.5},
            {"name":"C","percent":"oops"},{"name":"D","percent":250}]}}"#;
        let map = parse_percentages(json);
        assert_eq!(map.get("A"), Some(&76.7));
        assert_eq!(map.get("B"), Some(&12.5));
        assert_eq!(map.len(), 2);
        assert!(parse_percentages(b"<html>").is_empty());
    }

    #[test]
    fn protondb_tier() {
        assert_eq!(parse_tier(br#"{"tier":"Gold","score":0.8}"#).as_deref(), Some("gold"));
        assert_eq!(parse_tier(br#"{"tier":"<b>x</b>"}"#), None);
        assert_eq!(parse_tier(b"{}"), None);
    }

    #[test]
    fn tint_keeps_the_hue() {
        let tint = tint_of(std::iter::repeat_n([200, 30, 30], 50));
        assert!(tint.dark[0] > tint.dark[1] && tint.dark[0] > tint.dark[2]);
        assert!(tint.dark[0] < 80, "dark enough for white text");
        assert!(tint.bright[0] > 200);
        let grey = tint_of(std::iter::repeat_n([120, 120, 120], 50));
        assert_eq!(grey.dark, [26, 26, 32]);
        assert_eq!(tint_of(std::iter::empty()).dark, [26, 26, 32]);
    }

    #[test]
    fn icon_names_cannot_leave_the_cache() {
        assert!(safe_name("6d15e62c48ba.jpg"));
        assert!(!safe_name("../x.jpg"));
        assert!(!safe_name("a/b.jpg"));
        assert!(!safe_name(""));
    }

    #[test]
    fn finds_a_game_in_the_anticheat_list() {
        let json = br#"[
            {"name": "A", "status": "Broken", "anticheats": ["BattlEye"], "storeIds": {"steam": "10"}},
            {"name": "B", "status": "Supported", "anticheats": ["VAC", "Easy Anti-Cheat"], "storeIds": {"steam": "730"}},
            {"name": "C", "status": "Weird", "anticheats": [], "storeIds": {"steam": "5"}},
            {"name": "D", "status": "Running", "anticheats": [], "storeIds": {}}
        ]"#;
        let found = parse_anticheat(json, 730).expect("listed");
        assert_eq!(found.status, "Supported");
        assert_eq!(found.systems, ["VAC", "Easy Anti-Cheat"]);
        assert!(found.works());
        assert!(!parse_anticheat(json, 10).expect("listed").works());
        assert_eq!(parse_anticheat(json, 5), None, "unknown status is ignored");
        assert_eq!(parse_anticheat(json, 99), None);
        assert_eq!(parse_anticheat(b"not json", 730), None);
    }
}
