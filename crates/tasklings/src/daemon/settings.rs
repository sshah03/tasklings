//! The user's preferences: only what people actually differ on (AGENTS.md
//! rule 12). Today that's appearance. Kept by the daemon, not the page: the
//! web origin's port changes every start, so browser storage is lost.

use std::fs;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::protocol::ErrorKind;
use super::state::State;
use crate::store;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Theme {
    #[default]
    System,
    Light,
    Dark,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Settings {
    pub theme: Theme,
    /// Off: a coloured dot stands in for each mascot.
    pub mascots: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            theme: Theme::System,
            mascots: true,
        }
    }
}

/// The saved settings; defaults when there's no file. A file that doesn't
/// parse is reported with its path, never replaced by defaults.
fn read(state: &State) -> Result<Settings, ErrorKind> {
    let path = store::settings_path(&state.base);
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Settings::default()),
        Err(e) => {
            return Err(ErrorKind::Failed(format!(
                "reading {}: {e}",
                path.display()
            )));
        }
    };
    toml::from_str(&text).map_err(|e| {
        ErrorKind::Failed(format!(
            "{} doesn't parse ({}); fix or delete it",
            path.display(),
            e.message()
        ))
    })
}

pub fn get(state: &State) -> Result<Value, ErrorKind> {
    Ok(json!({ "settings": read(state)? }))
}

/// Changes only the fields given, so two windows changing different ones
/// don't undo each other.
pub fn set(state: &mut State, changes: &Value) -> Result<Value, ErrorKind> {
    let current = read(state)?;
    let mut merged = serde_json::to_value(&current).expect("settings serialize");
    let Some(fields) = changes.as_object() else {
        return Err(ErrorKind::InvalidParams(
            "`settings` must be an object".into(),
        ));
    };
    for (key, value) in fields {
        merged[key] = value.clone();
    }
    let settings: Settings = serde_json::from_value(merged)
        .map_err(|e| ErrorKind::InvalidParams(format!("settings: {e}")))?;
    let text = toml::to_string_pretty(&settings).expect("settings serialize");
    store::write_atomic(&store::settings_path(&state.base), &text)
        .map_err(|e| ErrorKind::Failed(e.to_string()))?;
    Ok(json!({ "settings": settings }))
}
