//! Achievements, read from the files Steam keeps on disk.
//!
//! `appcache/stats/UserGameStatsSchema_<appid>.bin` lists every achievement
//! of a game; `UserGameStats_<account>_<appid>.bin` holds what this account
//! has unlocked. Both are Valve's binary key-value format. The share of
//! players holding each achievement is not in those files: Steam caches it
//! for some achievements in `userdata/<account>/config/librarycache`, and
//! the rest can be fetched (see `crate::net`).

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

/// Files larger than this are not Steam stats files.
const MAX_BYTES: u64 = 16 * 1024 * 1024;
const MAX_DEPTH: usize = 32;

/// A node of Valve's binary key-value format.
#[derive(Debug, Clone, PartialEq)]
pub enum Kv {
    Obj(Vec<(String, Kv)>),
    Str(String),
    Int(i32),
    Float(f32),
    Wide(u64),
}

impl Kv {
    pub fn get(&self, key: &str) -> Option<&Kv> {
        match self {
            Kv::Obj(entries) => entries
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(key))
                .map(|(_, v)| v),
            _ => None,
        }
    }

    pub fn entries(&self) -> &[(String, Kv)] {
        match self {
            Kv::Obj(entries) => entries,
            _ => &[],
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Kv::Str(s) => Some(s),
            _ => None,
        }
    }

    /// The value as a number; integers written as text count too.
    pub fn as_i64(&self) -> Option<i64> {
        match self {
            Kv::Int(n) => Some(i64::from(*n)),
            Kv::Wide(n) => i64::try_from(*n).ok(),
            Kv::Float(f) => Some(*f as i64),
            Kv::Str(s) => s.trim().parse().ok(),
            Kv::Obj(_) => None,
        }
    }
}

/// Parse a binary key-value file. Returns `None` for anything malformed
/// rather than guessing.
pub fn parse_kv(bytes: &[u8]) -> Option<Kv> {
    let mut at = 0;
    let entries = parse_obj(bytes, &mut at, 0)?;
    Some(Kv::Obj(entries))
}

fn parse_obj(bytes: &[u8], at: &mut usize, depth: usize) -> Option<Vec<(String, Kv)>> {
    if depth > MAX_DEPTH {
        return None;
    }
    let mut entries = Vec::new();
    loop {
        // The top level may simply end; nested objects end with 8 (or 11).
        let Some(&kind) = bytes.get(*at) else {
            return (depth == 0).then_some(entries);
        };
        *at += 1;
        if kind == 8 || kind == 11 {
            return Some(entries);
        }
        let key = read_cstr(bytes, at)?;
        let value = match kind {
            0 => Kv::Obj(parse_obj(bytes, at, depth + 1)?),
            1 => Kv::Str(read_cstr(bytes, at)?),
            2 => Kv::Int(i32::from_le_bytes(read_array(bytes, at)?)),
            3 => Kv::Float(f32::from_le_bytes(read_array(bytes, at)?)),
            7 | 10 => Kv::Wide(u64::from_le_bytes(read_array(bytes, at)?)),
            _ => return None,
        };
        entries.push((key, value));
    }
}

fn read_cstr(bytes: &[u8], at: &mut usize) -> Option<String> {
    let rest = bytes.get(*at..)?;
    let len = rest.iter().position(|b| *b == 0)?;
    let text = String::from_utf8_lossy(&rest[..len]).into_owned();
    *at += len + 1;
    Some(text)
}

fn read_array<const N: usize>(bytes: &[u8], at: &mut usize) -> Option<[u8; N]> {
    let slice = bytes.get(*at..at.checked_add(N)?)?;
    *at += N;
    slice.try_into().ok()
}

#[derive(Debug, Clone, PartialEq)]
pub struct Achievement {
    /// The game's own identifier, such as `CHARMED`.
    pub id: String,
    pub name: String,
    pub description: String,
    /// The game hides the description until it is unlocked.
    pub hidden: bool,
    /// File names of the colour and grey pictures on Steam's servers.
    pub icon: String,
    pub icon_gray: String,
    /// Unix seconds; `None` while locked.
    pub unlocked_at: Option<u64>,
    /// `(current, target)` for achievements the game counts towards.
    pub progress: Option<(f64, f64)>,
    /// Percent of all players who have it, when known.
    pub global_percent: Option<f32>,
}

impl Achievement {
    pub fn unlocked(&self) -> bool {
        self.unlocked_at.is_some()
    }

    /// 0..=1: how far along this achievement is.
    pub fn fraction(&self) -> f32 {
        if self.unlocked() {
            return 1.0;
        }
        match self.progress {
            Some((now, target)) if target > 0.0 => (now / target).clamp(0.0, 1.0) as f32,
            _ => 0.0,
        }
    }
}

/// A game's achievements with this account's progress.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Achievements {
    pub items: Vec<Achievement>,
}

impl Achievements {
    pub fn total(&self) -> usize {
        self.items.len()
    }

    pub fn unlocked(&self) -> usize {
        self.items.iter().filter(|a| a.unlocked()).count()
    }

    /// 0..=1; 0 for a game without achievements.
    pub fn fraction(&self) -> f32 {
        if self.items.is_empty() {
            0.0
        } else {
            self.unlocked() as f32 / self.total() as f32
        }
    }
}

fn read_limited(path: &Path) -> Option<Vec<u8>> {
    let meta = fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > MAX_BYTES {
        return None;
    }
    fs::read(path).ok()
}

/// Read a game's achievements. `None` when Steam has no schema for the game
/// on disk (never run, or the game has no achievements).
pub fn load(steam_root: &Path, account_id: Option<&str>, appid: u32) -> Option<Achievements> {
    let stats = steam_root.join("appcache/stats");
    let schema = parse_kv(&read_limited(
        &stats.join(format!("UserGameStatsSchema_{appid}.bin")),
    )?)?;
    let user = account_id
        .and_then(|id| read_limited(&stats.join(format!("UserGameStats_{id}_{appid}.bin"))))
        .and_then(|bytes| parse_kv(&bytes));
    let mut out = build(&schema, user.as_ref(), appid);
    if out.items.is_empty() {
        return None;
    }
    if let Some(id) = account_id {
        let cache = steam_root
            .join("userdata")
            .join(id)
            .join("config/librarycache")
            .join(format!("{appid}.json"));
        if let Some(bytes) = read_limited(&cache) {
            apply_percentages(&mut out, &cached_percentages(&bytes));
        }
    }
    Some(out)
}

/// Combine a schema with a user's stats file.
pub fn build(schema: &Kv, user: Option<&Kv>, appid: u32) -> Achievements {
    let Some(stats) = schema
        .get(&appid.to_string())
        .or_else(|| schema.entries().first().map(|(_, v)| v))
        .and_then(|app| app.get("stats"))
    else {
        return Achievements::default();
    };
    let cache = user.and_then(|u| u.get("cache"));

    // Stat name -> (stat id, is a float), for progress counters.
    let mut stat_ids: BTreeMap<&str, (&str, bool)> = BTreeMap::new();
    for (id, stat) in stats.entries() {
        if let Some(name) = stat.get("name").and_then(Kv::as_str) {
            let float = stat
                .get("type")
                .and_then(Kv::as_str)
                .is_some_and(|t| t.eq_ignore_ascii_case("FLOAT") || t.eq_ignore_ascii_case("AVGRATE"));
            stat_ids.insert(name, (id, float));
        }
    }
    let stat_value = |name: &str| -> Option<f64> {
        let (id, float) = stat_ids.get(name)?;
        match cache?.get(id)?.get("data")? {
            Kv::Int(n) if *float => Some(f64::from(f32::from_bits(*n as u32))),
            Kv::Int(n) => Some(f64::from(*n)),
            Kv::Float(f) => Some(f64::from(*f)),
            _ => None,
        }
    };

    let mut items = Vec::new();
    for (stat_id, stat) in stats.entries() {
        let Some(bits) = stat.get("bits") else {
            continue;
        };
        let mine = cache.and_then(|c| c.get(stat_id));
        let mask = mine
            .and_then(|m| m.get("data"))
            .and_then(Kv::as_i64)
            .unwrap_or(0) as u32;
        let times = mine.and_then(|m| m.get("AchievementTimes"));
        for (bit, def) in bits.entries() {
            let Ok(bit_no) = bit.parse::<u32>() else {
                continue;
            };
            let Some(id) = def.get("name").and_then(Kv::as_str) else {
                continue;
            };
            let display = def.get("display");
            let text = |key: &str| -> String {
                let Some(node) = display.and_then(|d| d.get(key)) else {
                    return String::new();
                };
                node.as_str()
                    .or_else(|| node.get("english").and_then(Kv::as_str))
                    .or_else(|| node.entries().first().and_then(|(_, v)| v.as_str()))
                    .unwrap_or("")
                    .to_owned()
            };
            let achieved = bit_no < 32 && mask & (1 << bit_no) != 0;
            let time = times
                .and_then(|t| t.get(bit))
                .and_then(Kv::as_i64)
                .and_then(|t| u64::try_from(t).ok());
            let progress = def.get("progress").and_then(|p| {
                let max = p.get("max_val")?.as_i64()? as f64;
                let name = p.get("value")?.get("operand1")?.as_str()?;
                (max > 0.0).then(|| (stat_value(name).unwrap_or(0.0).clamp(0.0, max), max))
            });
            let name = text("name");
            items.push(Achievement {
                name: if name.is_empty() { id.to_owned() } else { name },
                id: id.to_owned(),
                description: text("desc"),
                hidden: display
                    .and_then(|d| d.get("hidden"))
                    .and_then(Kv::as_i64)
                    .is_some_and(|h| h != 0),
                icon: file_name(&text("icon")),
                icon_gray: file_name(&text("icon_gray")),
                unlocked_at: achieved.then(|| time.unwrap_or(0)),
                progress,
                global_percent: None,
            });
        }
    }
    Achievements { items }
}

/// Icon names are used to build paths and URLs: keep only plain file names.
fn file_name(name: &str) -> String {
    let ok = !name.is_empty()
        && name.len() <= 80
        && !name.starts_with('.')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'));
    if ok { name.to_owned() } else { String::new() }
}

/// Achievement id -> percent of players, from Steam's library cache file.
pub fn cached_percentages(json: &[u8]) -> BTreeMap<String, f32> {
    let mut out = BTreeMap::new();
    let Ok(serde_json::Value::Array(sections)) = serde_json::from_slice(json) else {
        return out;
    };
    for section in sections {
        if section.get(0).and_then(|k| k.as_str()) != Some("achievements") {
            continue;
        }
        let Some(data) = section.get(1).and_then(|v| v.get("data")).and_then(|d| d.as_object())
        else {
            continue;
        };
        for list in data.values().filter_map(|v| v.as_array()) {
            for item in list {
                let id = item.get("strID").and_then(|v| v.as_str());
                let percent = item.get("flAchieved").and_then(|v| v.as_f64());
                // Steam writes 0 where it did not load the figure.
                if let (Some(id), Some(p)) = (id, percent) {
                    if p > 0.0 && p <= 100.0 {
                        out.insert(id.to_owned(), p as f32);
                    }
                }
            }
        }
    }
    out
}

/// Fill in the share of players for the achievements named in `percentages`.
pub fn apply_percentages(list: &mut Achievements, percentages: &BTreeMap<String, f32>) {
    for item in &mut list.items {
        if let Some(p) = percentages
            .iter()
            .find(|(id, _)| id.eq_ignore_ascii_case(&item.id))
            .map(|(_, p)| *p)
        {
            item.global_percent = Some(p);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn obj(key: &str, body: &[u8]) -> Vec<u8> {
        let mut out = vec![0];
        out.extend(key.as_bytes());
        out.push(0);
        out.extend(body);
        out.push(8);
        out
    }

    fn string(key: &str, value: &str) -> Vec<u8> {
        let mut out = vec![1];
        out.extend(key.as_bytes());
        out.push(0);
        out.extend(value.as_bytes());
        out.push(0);
        out
    }

    fn int(key: &str, value: i32) -> Vec<u8> {
        let mut out = vec![2];
        out.extend(key.as_bytes());
        out.push(0);
        out.extend(value.to_le_bytes());
        out
    }

    fn schema() -> Vec<u8> {
        let display = |name: &str, hidden: i32| {
            [
                obj("name", &string("english", name)),
                obj("desc", &string("english", "Do the thing")),
                int("hidden", hidden),
                string("icon", "aa.jpg"),
                string("icon_gray", "../../etc/passwd"),
            ]
            .concat()
        };
        let first = obj(
            "0",
            &[string("name", "FIRST"), obj("display", &display("First", 0))].concat(),
        );
        let progress = obj(
            "progress",
            &[
                int("min_val", 0),
                int("max_val", 12),
                obj(
                    "value",
                    &[string("operation", "statvalue"), string("operand1", "maps")].concat(),
                ),
            ]
            .concat(),
        );
        let second = obj(
            "3",
            &[
                string("name", "SECOND"),
                obj("display", &display("Second", 1)),
                progress,
            ]
            .concat(),
        );
        let achievements = obj(
            "5",
            &[
                string("type", "ACHIEVEMENTS"),
                obj("bits", &[first, second].concat()),
            ]
            .concat(),
        );
        let counter = obj("6", &[string("type", "INT"), string("name", "maps")].concat());
        let mut out = obj("42", &obj("stats", &[achievements, counter].concat()));
        out.push(8);
        out
    }

    fn user(mask: i32) -> Vec<u8> {
        let mut out = obj(
            "cache",
            &[
                int("crc", 1),
                obj(
                    "5",
                    &[int("data", mask), obj("AchievementTimes", &int("0", 1_700_000_000))]
                        .concat(),
                ),
                obj("6", &int("data", 10)),
            ]
            .concat(),
        );
        out.push(8);
        out
    }

    #[test]
    fn reads_unlocks_and_progress() {
        let schema = parse_kv(&schema()).expect("schema parses");
        let user = parse_kv(&user(0b0001)).expect("user parses");
        let list = build(&schema, Some(&user), 42);
        assert_eq!(list.total(), 2);
        assert_eq!(list.unlocked(), 1);
        let first = &list.items[0];
        assert_eq!((first.id.as_str(), first.name.as_str()), ("FIRST", "First"));
        assert_eq!(first.unlocked_at, Some(1_700_000_000));
        assert_eq!(first.icon, "aa.jpg");
        assert_eq!(first.icon_gray, "", "a path is not an icon name");
        let second = &list.items[1];
        assert!(second.hidden && !second.unlocked());
        assert_eq!(second.progress, Some((10.0, 12.0)));
        assert!((second.fraction() - 10.0 / 12.0).abs() < 1e-6);
    }

    #[test]
    fn everything_is_locked_without_a_user_file() {
        let schema = parse_kv(&schema()).expect("schema parses");
        let list = build(&schema, None, 42);
        assert_eq!((list.total(), list.unlocked()), (2, 0));
        assert_eq!(list.items[1].progress, Some((0.0, 12.0)));
    }

    #[test]
    fn broken_files_are_refused() {
        let good = schema();
        assert!(parse_kv(&good[..good.len() / 2]).is_none(), "truncated");
        assert!(parse_kv(&[9, b'a', 0]).is_none(), "unknown type");
        assert!(parse_kv(&[2, b'a', 0, 1]).is_none(), "short integer");
        let deep: Vec<u8> = [0u8, b'a', 0].repeat(100);
        assert!(parse_kv(&deep).is_none(), "nested too deeply");
    }

    #[test]
    fn percentages_come_from_the_library_cache() {
        let json = br#"[["badge",{}],["achievements",{"version":2,"data":{
            "vecHighlight":[{"strID":"first","flAchieved":16.5}],
            "vecAchievedHidden":[{"strID":"SECOND","flAchieved":0}],"nTotal":2}}]]"#;
        let map = cached_percentages(json);
        assert_eq!(map.len(), 1);
        let schema = parse_kv(&schema()).expect("schema parses");
        let mut list = build(&schema, None, 42);
        apply_percentages(&mut list, &map);
        assert_eq!(list.items[0].global_percent, Some(16.5));
        assert_eq!(list.items[1].global_percent, None);
        assert!(cached_percentages(b"not json").is_empty());
    }
}
