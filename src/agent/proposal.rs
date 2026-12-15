//! The structured answer every backend must return, and its JSON Schema.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::AgentError;

/// Names of the five stops between performance and quality, in order.
pub const LEVELS: [&str; 5] =
    ["Max performance", "Performance", "Balanced", "Quality", "Max quality"];

/// The stop a game starts on.
pub const DEFAULT_LEVEL: usize = 2;

/// A frame rate: the average and the slowest 1% of frames.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Fps {
    pub avg: u32,
    pub low_1: u32,
}

/// What a backend returns: one proposal per stop in [`LEVELS`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Plan {
    /// One plain sentence on what holds the game back most.
    #[serde(default)]
    pub finding: String,
    /// The frame rate with the settings as they are now: measured if a
    /// session was recorded, otherwise the AI's estimate.
    #[serde(default)]
    pub current_fps: Option<Fps>,
    /// The game's graphics menu as stored in its settings files, with the
    /// value each level uses.
    #[serde(default)]
    pub settings: Vec<GameSetting>,
    pub levels: Vec<Proposal>,
    /// Values the user picked by hand on top of the chosen level, by
    /// setting name. Never part of the AI's answer.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub custom: BTreeMap<String, String>,
}

/// One entry of the game's graphics menu.
///
/// Every option carries the exact text the settings file holds when that
/// value is set. Going from one value to another is then an ordinary
/// [`ConfigEdit`]: the current option's text is replaced by the chosen one's.
#[derive(Default, Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GameSetting {
    /// As the game's own menu shows it.
    pub name: String,
    /// The menu section it belongs to.
    #[serde(default)]
    pub group: String,
    /// Absolute path of the file that stores it.
    pub file: String,
    /// How much frame rate it costs: "low", "medium" or "high".
    #[serde(default)]
    pub cost: String,
    /// One short sentence on what it does.
    #[serde(default)]
    pub note: String,
    /// Every value the game accepts, fastest first.
    pub options: Vec<Choice>,
    /// The `value` of the option the file held when the AI read it.
    #[serde(default)]
    pub current: String,
    /// The `value` to use at each stop of [`LEVELS`]; empty to leave the
    /// setting as it is.
    #[serde(default)]
    pub levels: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Choice {
    /// The label, as the game's menu shows it.
    pub value: String,
    /// The text in the file when this value is set.
    pub text: String,
}

impl GameSetting {
    /// The option called `value`, ignoring case and outer spaces.
    pub fn index_of(&self, value: &str) -> Option<usize> {
        let value = value.trim();
        if value.is_empty() {
            return None;
        }
        self.options.iter().position(|option| option.value.trim().eq_ignore_ascii_case(value))
    }

    /// Drop what cannot be used and spell every value the way its option
    /// does. Returns false if nothing usable is left.
    fn tidy(&mut self) -> bool {
        let mut seen: Vec<String> = Vec::new();
        self.options.retain(|option| {
            let key = option.value.trim().to_lowercase();
            let keep = !key.is_empty() && !option.text.trim().is_empty() && !seen.contains(&key);
            seen.push(key);
            keep
        });
        if self.name.trim().is_empty() || self.options.len() < 2 {
            return false;
        }
        let spelled = |this: &Self, value: &str| {
            this.index_of(value).map(|index| this.options[index].value.clone())
        };
        if let Some(current) = spelled(self, &self.current) {
            self.current = current;
        }
        self.levels.resize(LEVELS.len(), String::new());
        for index in 0..self.levels.len() {
            self.levels[index] = spelled(self, &self.levels[index]).unwrap_or_default();
        }
        true
    }
}

impl Plan {
    fn checked(mut self) -> Result<Self, AgentError> {
        self.custom.clear();
        let mut names: Vec<String> = Vec::new();
        self.settings.retain_mut(|setting| {
            let name = setting.name.trim().to_lowercase();
            let keep = !names.contains(&name) && setting.tidy();
            names.push(name);
            keep
        });
        // One section per group, in the order the groups first appear.
        let mut groups: Vec<String> = Vec::new();
        for setting in &self.settings {
            let group = setting.group.trim().to_lowercase();
            if !groups.contains(&group) {
                groups.push(group);
            }
        }
        self.settings.sort_by_key(|setting| {
            groups.iter().position(|group| *group == setting.group.trim().to_lowercase())
        });
        if self.levels.len() == LEVELS.len() {
            Ok(self)
        } else {
            Err(AgentError::BadProposal(format!(
                "expected {} levels, got {}",
                LEVELS.len(),
                self.levels.len()
            )))
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Proposal {
    /// The AI's estimate of the frame rate with this proposal applied.
    #[serde(default)]
    pub expected_fps: Option<Fps>,
    /// One or two sentences on the overall approach.
    #[serde(default)]
    pub summary: String,
    /// Proton build to use; `None` to keep the current one (or for a native game).
    #[serde(default)]
    pub proton: Option<Recommendation>,
    /// Full Steam launch options string; `None` to leave them alone.
    #[serde(default)]
    pub launch_options: Option<Recommendation>,
    #[serde(default)]
    pub config_edits: Vec<ConfigEdit>,
    /// Settings that can only be changed inside the game.
    #[serde(default)]
    pub manual_settings: Vec<ManualSetting>,
    #[serde(default)]
    pub sources: Vec<Source>,
    /// Risks the user should know about (anti-cheat, unverified advice, ...).
    #[serde(default)]
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Recommendation {
    pub value: String,
    pub reason: String,
}

/// One change to a text config file.
///
/// `key`, `old_value` and `new_value` describe the change for the user.
/// `match_text` and `replace_text` are how it is applied: the file must
/// contain `match_text` exactly once, and that occurrence is replaced. This
/// works for any text format without a parser per format, and refuses to
/// apply if the file is not what the agent saw.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigEdit {
    /// Absolute path.
    pub file: String,
    pub key: String,
    /// `None` when the key is being added.
    #[serde(default)]
    pub old_value: Option<String>,
    pub new_value: String,
    /// Empty only when the file does not exist yet and is to be created.
    pub match_text: String,
    pub replace_text: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManualSetting {
    pub setting: String,
    pub value: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Source {
    pub title: String,
    pub url: String,
}

const FPS_SCHEMA: &str = r#"{
  "type": ["object", "null"],
  "additionalProperties": false,
  "required": ["avg", "low_1"],
  "properties": { "avg": { "type": "integer" }, "low_1": { "type": "integer" } }
}"#;

/// JSON Schema for [`Plan`]. Every property is required and no extras are
/// allowed, which is what OpenAI's strict structured output demands and is
/// also accepted by Claude Code; optional values are nullable instead.
pub fn schema() -> String {
    format!(
        r#"{{
  "type": "object",
  "additionalProperties": false,
  "required": ["finding", "current_fps", "settings", "levels"],
  "properties": {{
    "finding": {{ "type": "string" }},
    "current_fps": {FPS_SCHEMA},
    "settings": {{ "type": "array", "items": {SETTING_SCHEMA} }},
    "levels": {{ "type": "array", "items": {} }}
  }}
}}"#,
        PROPOSAL_SCHEMA.replace("\"FPS\"", FPS_SCHEMA)
    )
}

/// One entry of the graphics menu.
const SETTING_SCHEMA: &str = r#"{
  "type": "object",
  "additionalProperties": false,
  "required": ["name", "group", "file", "cost", "note", "options", "current", "levels"],
  "properties": {
    "name": { "type": "string" },
    "group": { "type": "string" },
    "file": { "type": "string" },
    "cost": { "type": "string", "enum": ["low", "medium", "high"] },
    "note": { "type": "string" },
    "options": {
      "type": "array",
      "items": {
        "type": "object",
        "additionalProperties": false,
        "required": ["value", "text"],
        "properties": { "value": { "type": "string" }, "text": { "type": "string" } }
      }
    },
    "current": { "type": "string" },
    "levels": { "type": "array", "items": { "type": "string" } }
  }
}"#;

/// One level. `"FPS"` stands for [`FPS_SCHEMA`].
const PROPOSAL_SCHEMA: &str = r#"{
  "type": "object",
  "additionalProperties": false,
  "required": ["expected_fps", "summary", "proton", "launch_options", "config_edits", "manual_settings", "sources", "warnings"],
  "properties": {
    "expected_fps": "FPS",
    "summary": { "type": "string" },
    "proton": {
      "type": ["object", "null"],
      "additionalProperties": false,
      "required": ["value", "reason"],
      "properties": { "value": { "type": "string" }, "reason": { "type": "string" } }
    },
    "launch_options": {
      "type": ["object", "null"],
      "additionalProperties": false,
      "required": ["value", "reason"],
      "properties": { "value": { "type": "string" }, "reason": { "type": "string" } }
    },
    "config_edits": {
      "type": "array",
      "items": {
        "type": "object",
        "additionalProperties": false,
        "required": ["file", "key", "old_value", "new_value", "match_text", "replace_text", "reason"],
        "properties": {
          "file": { "type": "string" },
          "key": { "type": "string" },
          "old_value": { "type": ["string", "null"] },
          "new_value": { "type": "string" },
          "match_text": { "type": "string" },
          "replace_text": { "type": "string" },
          "reason": { "type": "string" }
        }
      }
    },
    "manual_settings": {
      "type": "array",
      "items": {
        "type": "object",
        "additionalProperties": false,
        "required": ["setting", "value", "reason"],
        "properties": {
          "setting": { "type": "string" },
          "value": { "type": "string" },
          "reason": { "type": "string" }
        }
      }
    },
    "sources": {
      "type": "array",
      "items": {
        "type": "object",
        "additionalProperties": false,
        "required": ["title", "url"],
        "properties": { "title": { "type": "string" }, "url": { "type": "string" } }
      }
    },
    "warnings": { "type": "array", "items": { "type": "string" } }
  }
}"#;

pub fn from_value(value: serde_json::Value) -> Result<Plan, AgentError> {
    serde_json::from_value::<Plan>(value)
        .map_err(|e| AgentError::BadProposal(e.to_string()))?
        .checked()
}

/// The JSON object in the agent's final message. Models sometimes wrap
/// JSON in a code fence or add a sentence around it, so fall back to the
/// outermost `{ ... }` in the text.
pub fn value_from_text(text: &str) -> Result<serde_json::Value, AgentError> {
    let trimmed = text.trim();
    if let Ok(value) = serde_json::from_str::<serde_json::Value>(trimmed) {
        if value.is_object() {
            return Ok(value);
        }
    }
    let (Some(start), Some(end)) = (trimmed.find('{'), trimmed.rfind('}')) else {
        return Err(AgentError::BadProposal("no JSON object in the answer".into()));
    };
    serde_json::from_str(&trimmed[start..=end]).map_err(|e| AgentError::BadProposal(e.to_string()))
}

/// Parse a plan from the agent's final message.
#[cfg(test)]
pub fn from_text(text: &str) -> Result<Plan, AgentError> {
    value_from_text(text).and_then(from_value)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"{
      "expected_fps": { "avg": 104, "low_1": 82 },
      "summary": "Use GE-Proton and raise texture quality.",
      "proton": { "value": "Proton-GE Latest", "reason": "Fixes video playback." },
      "launch_options": { "value": "gamemoderun %command%", "reason": "CPU governor." },
      "config_edits": [{
        "file": "/games/x/settings.ini", "key": "TextureQuality",
        "old_value": "1", "new_value": "3",
        "match_text": "TextureQuality=1", "replace_text": "TextureQuality=3",
        "reason": "16 GB of VRAM is plenty."
      }],
      "manual_settings": [{ "setting": "V-Sync", "value": "Off", "reason": "Use the compositor's." }],
      "sources": [{ "title": "ProtonDB", "url": "https://www.protondb.com/app/1" }],
      "warnings": []
    }"#;

    #[test]
    fn schema_is_valid_json_and_strict() {
        let schema: serde_json::Value = serde_json::from_str(&schema()).expect("schema parses");
        // Every object level lists all of its properties as required.
        fn check(node: &serde_json::Value) {
            if let Some(props) = node.get("properties").and_then(|p| p.as_object()) {
                let required: Vec<&str> = node["required"]
                    .as_array()
                    .expect("required")
                    .iter()
                    .filter_map(|v| v.as_str())
                    .collect();
                for key in props.keys() {
                    assert!(required.contains(&key.as_str()), "{key} not required");
                }
                assert_eq!(node["additionalProperties"], false);
                props.values().for_each(check);
            }
            if let Some(items) = node.get("items") {
                check(items);
            }
        }
        check(&schema);
        assert!(!crate::agent::Task::Optimize.schema_compact().contains('\n'));
    }

    /// A plan whose five levels are all `level`.
    fn plan_json(level: &str) -> String {
        let levels = [level; 5].join(",");
        format!(
            r#"{{"finding":"GPU bound.","current_fps":{{"avg":94,"low_1":41}},"settings":[{SETTING}],"levels":[{levels}]}}"#
        )
    }

    const SETTING: &str = r#"{
      "name": "Shadows", "group": "Lighting", "file": "/games/x/settings.ini", "cost": "high",
      "note": "Shadow map resolution.",
      "options": [
        { "value": "Low", "text": "Shadows=0" },
        { "value": "High", "text": "Shadows=2" },
        { "value": "Ultra", "text": "Shadows=3" }
      ],
      "current": "ultra",
      "levels": ["low", "Low", "High", "nonsense"]
    }"#;

    #[test]
    fn settings_are_tidied() {
        let plan = from_text(&plan_json(SAMPLE)).expect("parse");
        let shadows = &plan.settings[0];
        // Values are spelled as their option spells them; an unknown value
        // and a missing level both mean "leave it as it is".
        assert_eq!(shadows.current, "Ultra");
        assert_eq!(shadows.levels, ["Low", "Low", "High", "", ""]);
        assert_eq!(shadows.index_of(" HIGH "), Some(1));

        // A setting with fewer than two usable options is dropped, and so is
        // a second one with the same name.
        let lone = r#"{"name":"Fog","file":"/f.ini","options":[{"value":"On","text":"Fog=1"},{"value":"on","text":"Fog=2"}]}"#;
        let text = plan_json(SAMPLE).replace(SETTING, &format!("{SETTING},{lone},{SETTING}"));
        assert_eq!(from_text(&text).expect("parse").settings.len(), 1);
    }

    #[test]
    fn schema_and_struct_agree() {
        let schema: serde_json::Value = serde_json::from_str(&schema()).expect("schema");
        let sample: serde_json::Value = serde_json::from_str(&plan_json(SAMPLE)).expect("sample");
        let plan = from_value(sample).expect("deserialize");
        // Serializing the structs yields exactly the schema's keys.
        let keys = |value: &serde_json::Value| {
            let mut keys: Vec<String> = value.as_object().expect("object").keys().cloned().collect();
            keys.sort();
            keys
        };
        let round = serde_json::to_value(&plan).expect("serialize");
        assert_eq!(keys(&round), keys(&schema["properties"]));
        assert_eq!(
            keys(&round["settings"][0]),
            keys(&schema["properties"]["settings"]["items"]["properties"])
        );
        assert_eq!(
            keys(&round["settings"][0]["options"][0]),
            keys(&schema["properties"]["settings"]["items"]["properties"]["options"]["items"]["properties"])
        );
        assert_eq!(
            keys(&round["levels"][0]),
            keys(&schema["properties"]["levels"]["items"]["properties"])
        );
        assert_eq!(plan.current_fps, Some(Fps { avg: 94, low_1: 41 }));
        assert_eq!(plan.levels[4].config_edits[0].old_value.as_deref(), Some("1"));
    }

    #[test]
    fn nulls_and_missing_fields_are_tolerated() {
        let level = r#"{"summary":"Nothing to change.","proton":null,"launch_options":null}"#;
        let plan = from_text(&format!(r#"{{"levels":[{}]}}"#, [level; 5].join(","))).expect("parse");
        assert_eq!(plan.levels[0].proton, None);
        assert_eq!(plan.levels[0].expected_fps, None);
        assert!(plan.levels[0].config_edits.is_empty());
        assert_eq!(plan.current_fps, None);
    }

    #[test]
    fn extracts_json_from_a_fenced_answer() {
        let text = format!("Here is the plan:\n```json\n{}\n```\nDone.", plan_json(SAMPLE));
        let plan = from_text(&text).expect("parse");
        let launch = plan.levels[2].launch_options.as_ref().expect("launch");
        assert_eq!(launch.value, "gamemoderun %command%");
    }

    #[test]
    fn rejects_non_plans() {
        assert!(matches!(from_text("I could not do it."), Err(AgentError::BadProposal(_))));
        assert!(matches!(
            from_text(r#"{"levels": "not a list"}"#),
            Err(AgentError::BadProposal(_))
        ));
        // One level is not a plan: the slider has five stops.
        let short = format!(r#"{{"levels":[{SAMPLE}]}}"#);
        assert!(matches!(from_text(&short), Err(AgentError::BadProposal(d)) if d.contains("5 levels")));
    }
}
