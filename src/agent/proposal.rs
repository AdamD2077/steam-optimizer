//! The structured answer every backend must return, and its JSON Schema.

use serde::{Deserialize, Serialize};

use super::AgentError;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Proposal {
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

/// JSON Schema for [`Proposal`]. Every property is required and no extras
/// are allowed, which is what OpenAI's strict structured output demands and
/// is also accepted by Claude Code; optional values are nullable instead.
pub const SCHEMA: &str = r#"{
  "type": "object",
  "additionalProperties": false,
  "required": ["summary", "proton", "launch_options", "config_edits", "manual_settings", "sources", "warnings"],
  "properties": {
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

/// The schema on one line, for passing as a command-line argument.
pub fn schema_compact() -> String {
    serde_json::from_str::<serde_json::Value>(SCHEMA)
        .map(|v| v.to_string())
        .unwrap_or_else(|_| SCHEMA.to_owned())
}

pub fn from_value(value: serde_json::Value) -> Result<Proposal, AgentError> {
    serde_json::from_value(value).map_err(|e| AgentError::BadProposal(e.to_string()))
}

/// Parse a proposal from the agent's final message. Models sometimes wrap
/// JSON in a code fence or add a sentence around it, so fall back to the
/// outermost `{ ... }` in the text.
pub fn from_text(text: &str) -> Result<Proposal, AgentError> {
    let trimmed = text.trim();
    if let Ok(proposal) = serde_json::from_str(trimmed) {
        return Ok(proposal);
    }
    let (Some(start), Some(end)) = (trimmed.find('{'), trimmed.rfind('}')) else {
        return Err(AgentError::BadProposal("no JSON object in the answer".into()));
    };
    serde_json::from_str(&trimmed[start..=end]).map_err(|e| AgentError::BadProposal(e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"{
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
        let schema: serde_json::Value = serde_json::from_str(SCHEMA).expect("schema parses");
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
        assert!(!schema_compact().contains('\n'));
    }

    #[test]
    fn schema_and_struct_agree() {
        let schema: serde_json::Value = serde_json::from_str(SCHEMA).expect("schema");
        let sample: serde_json::Value = serde_json::from_str(SAMPLE).expect("sample");
        let proposal = from_value(sample).expect("deserialize");
        // Serializing the struct yields exactly the schema's top-level keys.
        let round = serde_json::to_value(&proposal).expect("serialize");
        let mut ours: Vec<&String> = round.as_object().expect("object").keys().collect();
        let mut theirs: Vec<&String> = schema["properties"].as_object().expect("props").keys().collect();
        ours.sort();
        theirs.sort();
        assert_eq!(ours, theirs);
        assert_eq!(proposal.config_edits[0].old_value.as_deref(), Some("1"));
    }

    #[test]
    fn nulls_and_missing_fields_are_tolerated() {
        let p = from_text(r#"{"summary":"Nothing to change.","proton":null,"launch_options":null}"#)
            .expect("parse");
        assert_eq!(p.proton, None);
        assert!(p.config_edits.is_empty());
    }

    #[test]
    fn extracts_json_from_a_fenced_answer() {
        let text = format!("Here is the proposal:\n```json\n{SAMPLE}\n```\nDone.");
        let p = from_text(&text).expect("parse");
        assert_eq!(p.launch_options.expect("launch").value, "gamemoderun %command%");
    }

    #[test]
    fn rejects_non_proposals() {
        assert!(matches!(from_text("I could not do it."), Err(AgentError::BadProposal(_))));
        assert!(matches!(
            from_text(r#"{"config_edits": "not a list"}"#),
            Err(AgentError::BadProposal(_))
        ));
    }
}
