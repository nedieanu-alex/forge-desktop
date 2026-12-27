use forge_core::Event;
use forge_core::settings::{
    APPEARANCE_FOLLOW_SYSTEM, APPEARANCE_ICONS, APPEARANCE_THEME, APPEARANCE_THEME_LIGHT,
    EDITOR_FONT_SIZE, ICONS_FORGE, ICONS_NONE, SettingDefault, UI_DENSITY, UI_FONT_SIZE, setting,
};
use serde_json::{Value, json};

use crate::shell::{Toast, ToastTone, ToastUndo};

pub const AGENT_KEYS: [&str; 7] = [
    APPEARANCE_THEME,
    APPEARANCE_THEME_LIGHT,
    APPEARANCE_FOLLOW_SYSTEM,
    APPEARANCE_ICONS,
    UI_DENSITY,
    UI_FONT_SIZE,
    EDITOR_FONT_SIZE,
];

pub const SWITCH_NAME: &str = "Agents may change appearance when I ask";

#[derive(Clone, Debug, PartialEq)]
pub struct Change {
    pub key: String,
    pub value: Option<Value>,
    pub previous: Option<Value>,
    pub by: Option<i64>,
}

pub fn label(key: &str) -> Option<&'static str> {
    match key {
        APPEARANCE_THEME => Some("Theme"),
        APPEARANCE_THEME_LIGHT => Some("Light theme"),
        APPEARANCE_FOLLOW_SYSTEM => Some("Follow system"),
        APPEARANCE_ICONS => Some("File icons"),
        UI_DENSITY => Some("Density"),
        UI_FONT_SIZE => Some("UI font size"),
        EDITOR_FONT_SIZE => Some("Editor font size"),
        _ => None,
    }
}

pub fn default_value(key: &str) -> Value {
    match setting(key).map(|spec| spec.default) {
        Some(SettingDefault::Text(text) | SettingDefault::Choice(text)) => json!(text),
        Some(SettingDefault::Number(number)) => json!(number),
        Some(SettingDefault::Flag(flag)) => json!(flag),
        Some(SettingDefault::Unset | SettingDefault::EmptyList) | None => Value::Null,
    }
}

pub fn show_value(key: &str, value: Option<&Value>) -> String {
    let fallback = default_value(key);
    let value = value.filter(|value| !value.is_null()).unwrap_or(&fallback);
    match (key, value) {
        (UI_DENSITY, Value::String(text)) => {
            let mut chars = text.chars();
            chars
                .next()
                .map(|first| first.to_uppercase().chain(chars).collect())
                .unwrap_or_default()
        }
        (UI_FONT_SIZE | EDITOR_FONT_SIZE, Value::Number(number)) => format!("{number} px"),
        (APPEARANCE_ICONS, Value::String(text)) if text == ICONS_FORGE => "Forge".to_owned(),
        (APPEARANCE_ICONS, Value::String(text)) if text == ICONS_NONE => "None".to_owned(),
        (_, Value::String(text)) => text.clone(),
        (_, Value::Bool(true)) => "on".to_owned(),
        (_, Value::Bool(false)) => "off".to_owned(),
        (_, other) => other.to_string(),
    }
}

pub fn from_event(event: &Event) -> Option<Change> {
    if event.kind != forge_core::surface::settings::SETTINGS_CHANGED {
        return None;
    }
    let key = event.payload.get("key")?.as_str()?;
    label(key)?;
    let by = event
        .payload
        .get("by")
        .and_then(Value::as_str)
        .and_then(|by| by.strip_prefix("session:"))
        .and_then(|id| id.parse::<i64>().ok());
    Some(Change {
        key: key.to_owned(),
        value: event.payload.get("value").cloned(),
        previous: event.payload.get("previous").cloned(),
        by,
    })
}

pub fn restore_input(key: &str, previous: Option<&Value>) -> Value {
    let mut input = json!({"key": key, "layer": "app"});
    match previous.filter(|value| !value.is_null()) {
        Some(Value::String(text)) => input["text"] = json!(text),
        Some(Value::Bool(flag)) => input["flag"] = json!(flag),
        Some(Value::Number(number)) => input["number"] = Value::Number(number.clone()),
        Some(_) | None => input["clear"] = json!(true),
    }
    input
}

pub fn changed(change: &Change) -> Option<Toast> {
    let session = change.by?;
    let label = label(&change.key)?;
    Some(Toast {
        tone: ToastTone::Changed,
        title: format!("{label} changed by session #{session}"),
        sub: format!(
            "{} → {}",
            show_value(&change.key, change.previous.as_ref()),
            show_value(&change.key, change.value.as_ref())
        ),
        undo: Some(ToastUndo {
            action: "settings.set".to_owned(),
            input: restore_input(&change.key, change.previous.as_ref()),
        }),
    })
}

pub fn undone(key: &str, restored: Option<&Value>, session: i64) -> Option<Toast> {
    let label = label(key)?;
    Some(Toast {
        tone: ToastTone::Undone,
        title: format!("{label} back to {}", show_value(key, restored)),
        sub: format!("Undone. Session #{session} sees the change in its next read."),
        undo: None,
    })
}

pub fn refused(session: i64, key: &str) -> Option<Toast> {
    let label = label(key)?;
    Some(Toast {
        tone: ToastTone::Refused,
        title: format!(
            "Session #{session} asked to change {}",
            label.to_lowercase()
        ),
        sub: format!(
            "Nothing changed. Turn on \"{SWITCH_NAME}\" in Settings › Permissions to allow it."
        ),
        undo: None,
    })
}
