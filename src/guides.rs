//! The AI's achievement guides and path for each game, kept on disk so they
//! are written once, and the request that asks the AI for them.

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::agent::{Brief, Check, Guide, Request, Route, Task};
use crate::steam::achievements::{Achievement, Achievements};
use crate::steam::{Game, GamePaths};
use crate::{paths, sandbox};

/// Everything the AI has written about one game's achievements.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Saved {
    /// Guides by achievement id.
    #[serde(default)]
    pub guides: BTreeMap<String, Guide>,
    #[serde(default)]
    pub route: Option<Route>,
    /// What the player's save showed, by achievement id.
    #[serde(default)]
    pub checks: BTreeMap<String, Check>,
}

impl Saved {
    /// Play time still needed for an achievement, from its guide or else
    /// from the path.
    pub fn minutes(&self, id: &str) -> Option<u32> {
        let guide = self.guides.get(id).and_then(|guide| guide.minutes);
        let stop = || self.route.as_ref()?.stops.iter().find(|stop| stop.id == id)?.minutes;
        // Zero means "comes with another one", not an estimate to show.
        guide.or_else(stop).filter(|minutes| *minutes > 0)
    }
}

impl Saved {
    /// True when the guide or the path says the achievement can be lost
    /// for good in a save.
    pub fn missable(&self, id: &str) -> bool {
        self.guides.get(id).is_some_and(|guide| guide.missable)
            || self.route.as_ref().is_some_and(|route| route.stops.iter().any(|stop| stop.id == id && stop.missable))
    }
}

fn file(appid: u32) -> Option<PathBuf> {
    Some(paths::data_dir()?.join("achievements").join(format!("{appid}.json")))
}

/// What is saved for a game; nothing if the file is missing or unreadable.
pub fn load(appid: u32) -> Saved {
    file(appid)
        .and_then(|path| fs::read_to_string(path).ok())
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

pub fn save(appid: u32, saved: &Saved) -> Result<(), String> {
    let path = file(appid).ok_or("could not find a data directory (is HOME set?)")?;
    let json = serde_json::to_string_pretty(saved).map_err(|e| e.to_string())?;
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    fs::write(&path, json).map_err(|e| format!("{}: {e}", path.display()))
}

pub fn brief(item: &Achievement) -> Brief {
    Brief {
        id: item.id.clone(),
        name: item.name.clone(),
        description: item.description.clone(),
        progress: item.progress,
        percent: item.global_percent,
    }
}

/// A path through more stops than this is too large to plan or to read.
pub const MAX_STOPS: usize = 60;

/// The locked achievements to plan a path through: all of them, or the
/// most reachable [`MAX_STOPS`] when a game has more.
pub fn locked(list: &Achievements) -> Vec<Brief> {
    let mut locked: Vec<&Achievement> = list.items.iter().filter(|a| !a.unlocked()).collect();
    if locked.len() > MAX_STOPS {
        locked.sort_by(|a, b| {
            b.fraction()
                .total_cmp(&a.fraction())
                .then(b.global_percent.unwrap_or(-1.0).total_cmp(&a.global_percent.unwrap_or(-1.0)))
        });
        locked.truncate(MAX_STOPS);
    }
    locked.into_iter().map(brief).collect()
}

/// The request for an achievement task. These tasks are web research: the
/// agent still runs in the sandbox, with no file tools.
pub fn request(game: &Game, task: Task, model: Option<String>) -> Result<Request, String> {
    let workdir = paths::data_dir()
        .ok_or("could not find a data directory (is HOME set?)")?
        .join("work")
        .join(format!("{}-achievements", game.appid));
    fs::create_dir_all(&workdir).map_err(|e| format!("{}: {e}", workdir.display()))?;
    // No sandbox, no run: the agent is never started unconfined.
    let sandbox = sandbox::Env::detect().map_err(|e| e.to_string())?;
    Ok(Request {
        appid: game.appid,
        game_name: game.name.clone(),
        task,
        scan_json: String::new(),
        paths: GamePaths::for_game(game),
        workdir,
        anti_cheat: Vec::new(),
        heroic: game.heroic.is_some(),
        sandbox,
        fps_target: None,
        proton: None,
        model,
    })
}

/// For a save check: find the game's saves and put readable copies in the
/// request's scratch folder. Reads files, so call it off the UI thread.
pub fn prepare(request: &mut Request) -> Result<(), String> {
    let Task::Check { saves, .. } = &mut request.task else { return Ok(()) };
    let found = crate::savefile::find(&request.paths);
    if found.is_empty() {
        return Err("No save file this app can read was found for this game.".to_owned());
    }
    *saves = crate::savefile::export(&found, &request.workdir)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(id: &str, unlocked: bool, progress: Option<(f64, f64)>) -> Achievement {
        Achievement {
            id: id.to_owned(),
            name: id.to_owned(),
            description: String::new(),
            hidden: false,
            icon: String::new(),
            icon_gray: String::new(),
            unlocked_at: unlocked.then_some(1),
            progress,
            global_percent: None,
        }
    }

    #[test]
    fn only_locked_achievements_are_planned() {
        let mut items = vec![item("DONE", true, None), item("OPEN", false, None)];
        assert_eq!(locked(&Achievements { items: items.clone() }).len(), 1);
        // A long list is cut to the ones furthest along.
        items.extend((0..MAX_STOPS).map(|i| item(&format!("N{i}"), false, None)));
        items.push(item("NEAR", false, Some((9.0, 10.0))));
        let planned = locked(&Achievements { items });
        assert_eq!(planned.len(), MAX_STOPS);
        assert_eq!(planned[0].id, "NEAR");
    }

    #[test]
    fn minutes_prefer_the_guide() {
        let saved: Saved = serde_json::from_str(
            r#"{
              "guides": { "A": { "summary": "s", "steps": [], "minutes": 5, "difficulty": "easy",
                                 "missable": false, "warning": "", "sources": [] } },
              "route": { "summary": "", "stops": [
                { "id": "A", "group": "g", "minutes": 50, "difficulty": "easy", "note": "", "after": [] },
                { "id": "B", "group": "g", "minutes": 20, "difficulty": "hard", "note": "", "after": ["A"] }
              ] }
            }"#,
        )
        .expect("parses");
        assert_eq!(saved.minutes("A"), Some(5));
        assert_eq!(saved.minutes("B"), Some(20));
        assert_eq!(saved.minutes("C"), None);
    }
}
