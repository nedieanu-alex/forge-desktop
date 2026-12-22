use std::collections::BTreeMap;

use serde::{Serialize, Serializer};
use serde_json::{Map, Value};

use crate::{MAX_THEME_BYTES, MAX_THEMES_PER_FILE, ThemeError};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Rgb {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Rgb {
    pub const fn opaque(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b, a: 255 }
    }

    pub fn parse(text: &str) -> Option<Self> {
        let hex = text.trim().strip_prefix('#')?;
        if !hex.is_ascii() {
            return None;
        }
        let digit = |i: usize| u8::from_str_radix(hex.get(i..i + 1)?, 16).ok();
        let pair = |i: usize| u8::from_str_radix(hex.get(i..i + 2)?, 16).ok();
        match hex.len() {
            3 | 4 => Some(Self {
                r: digit(0)? * 17,
                g: digit(1)? * 17,
                b: digit(2)? * 17,
                a: if hex.len() == 4 { digit(3)? * 17 } else { 255 },
            }),
            6 | 8 => Some(Self {
                r: pair(0)?,
                g: pair(2)?,
                b: pair(4)?,
                a: if hex.len() == 8 { pair(6)? } else { 255 },
            }),
            _ => None,
        }
    }

    pub fn hex(&self) -> String {
        if self.a == 255 {
            format!("#{:02x}{:02x}{:02x}", self.r, self.g, self.b)
        } else {
            format!("#{:02x}{:02x}{:02x}{:02x}", self.r, self.g, self.b, self.a)
        }
    }
}

impl Serialize for Rgb {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.hex())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Appearance {
    Dark,
    Light,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ZedTheme {
    pub name: String,
    pub appearance: Appearance,
    pub colors: BTreeMap<String, Rgb>,
    pub syntax: BTreeMap<String, Rgb>,
    pub players: Vec<Rgb>,
    pub extra: BTreeMap<String, Value>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Family {
    pub name: String,
    pub author: String,
    themes: Vec<ZedTheme>,
}

impl Family {
    pub fn themes(&self) -> &[ZedTheme] {
        &self.themes
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct ThemeTokens {
    pub colors: BTreeMap<String, Rgb>,
    pub syntax: BTreeMap<String, Rgb>,
    pub ansi: BTreeMap<String, Rgb>,
}

pub(crate) fn text_of(map: &Map<String, Value>, key: &str) -> Option<String> {
    map.get(key)?
        .as_str()
        .map(|s| s.chars().take(200).collect())
}

pub(crate) fn appearance_of(map: &Map<String, Value>) -> Appearance {
    match map.get("appearance").and_then(Value::as_str) {
        Some("light") => Appearance::Light,
        _ => Appearance::Dark,
    }
}

pub fn parse_family(bytes: &[u8]) -> Result<Family, ThemeError> {
    if bytes.len() > MAX_THEME_BYTES {
        return Err(ThemeError::TooLarge {
            size: bytes.len(),
            max: MAX_THEME_BYTES,
        });
    }
    let root: Value = serde_json::from_slice(bytes).map_err(|e| ThemeError::Json(e.to_string()))?;
    let root = root.as_object().ok_or(ThemeError::NotAFamily)?;
    let name = text_of(root, "name").ok_or(ThemeError::NotAFamily)?;
    let list = root
        .get("themes")
        .and_then(Value::as_array)
        .ok_or(ThemeError::NotAFamily)?;
    if list.is_empty() {
        return Err(ThemeError::NoThemes);
    }
    if list.len() > MAX_THEMES_PER_FILE {
        return Err(ThemeError::TooManyThemes {
            count: list.len(),
            max: MAX_THEMES_PER_FILE,
        });
    }
    let themes = list.iter().map(theme_from).collect::<Result<Vec<_>, _>>()?;
    Ok(Family {
        name,
        author: text_of(root, "author").unwrap_or_default(),
        themes,
    })
}

fn color_at(value: &Value, key: &str) -> Option<Rgb> {
    value.get(key).and_then(Value::as_str).and_then(Rgb::parse)
}

fn theme_from(value: &Value) -> Result<ZedTheme, ThemeError> {
    let obj = value.as_object().ok_or(ThemeError::NotAFamily)?;
    let name = text_of(obj, "name").ok_or(ThemeError::NotAFamily)?;
    let empty = Map::new();
    let style = obj
        .get("style")
        .and_then(Value::as_object)
        .unwrap_or(&empty);
    let mut colors = BTreeMap::new();
    let mut syntax = BTreeMap::new();
    let mut players = Vec::new();
    let mut extra = BTreeMap::new();
    for (key, val) in style {
        match key.as_str() {
            "syntax" => {
                for (scope, entry) in val.as_object().unwrap_or(&empty) {
                    if let Some(color) = color_at(entry, "color") {
                        syntax.insert(scope.clone(), color);
                    }
                }
            }
            "players" => {
                players.extend(
                    val.as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|p| color_at(p, "cursor")),
                );
            }
            _ => match val.as_str().and_then(Rgb::parse) {
                Some(color) => {
                    colors.insert(key.clone(), color);
                }
                None => {
                    extra.insert(key.clone(), val.clone());
                }
            },
        }
    }
    for (key, val) in obj {
        if !matches!(key.as_str(), "name" | "appearance" | "style") {
            extra.insert(key.clone(), val.clone());
        }
    }
    Ok(ZedTheme {
        name,
        appearance: appearance_of(obj),
        colors,
        syntax,
        players,
        extra,
    })
}

fn first(theme: &ZedTheme, keys: &[&str]) -> Option<Rgb> {
    keys.iter().find_map(|k| theme.colors.get(*k).copied())
}

const FALLBACK_STRIP: [Rgb; 6] = [
    Rgb::opaque(0x0B, 0x0B, 0x0C),
    Rgb::opaque(0x14, 0x14, 0x15),
    Rgb::opaque(0xED, 0xED, 0xED),
    Rgb::opaque(0xFF, 0x5A, 0x1F),
    Rgb::opaque(0x4A, 0xDE, 0x80),
    Rgb::opaque(0xF8, 0x71, 0x71),
];

pub fn strip(theme: &ZedTheme) -> [Rgb; 6] {
    let accent = theme
        .players
        .first()
        .copied()
        .or_else(|| first(theme, &["text.accent"]));
    [
        first(theme, &["editor.background", "background"]).unwrap_or(FALLBACK_STRIP[0]),
        first(
            theme,
            &["surface.background", "elevated_surface.background"],
        )
        .unwrap_or(FALLBACK_STRIP[1]),
        first(theme, &["text", "editor.foreground"]).unwrap_or(FALLBACK_STRIP[2]),
        accent.unwrap_or(FALLBACK_STRIP[3]),
        first(theme, &["terminal.ansi.green", "created"]).unwrap_or(FALLBACK_STRIP[4]),
        first(theme, &["error", "terminal.ansi.red"]).unwrap_or(FALLBACK_STRIP[5]),
    ]
}

const TOKEN_SOURCES: &[(&str, &[&str])] = &[
    ("bg", &["editor.background", "background"]),
    (
        "panel",
        &["title_bar.background", "panel.background", "background"],
    ),
    (
        "surface",
        &["surface.background", "elevated_surface.background"],
    ),
    ("surface_2", &["element.background"]),
    ("hover", &["element.hover", "ghost_element.hover"]),
    ("selected", &["element.selected", "ghost_element.selected"]),
    ("border", &["border.variant", "border"]),
    ("border_strong", &["border"]),
    ("border_focus", &["border.focused"]),
    ("text", &["text", "editor.foreground"]),
    ("text_2", &["editor.foreground", "text"]),
    ("text_muted", &["text.muted"]),
    ("text_disabled", &["text.disabled"]),
    ("ok", &["terminal.ansi.green", "created"]),
    ("warn", &["warning", "terminal.ansi.yellow"]),
    ("error", &["error", "terminal.ansi.red"]),
    ("review", &["terminal.ansi.magenta", "info"]),
    ("primary_bg", &["text", "editor.foreground"]),
    ("primary_text", &["editor.background", "background"]),
    ("line_highlight", &["editor.active_line.background"]),
    ("line_number", &["editor.line_number"]),
];

const SYNTAX_TOKENS: &[&str] = &["keyword", "string", "function", "comment", "number"];

const ANSI_NAMES: &[&str] = &[
    "black", "red", "green", "yellow", "blue", "magenta", "cyan", "white",
];

pub fn tokens(theme: &ZedTheme) -> ThemeTokens {
    let mut out = ThemeTokens::default();
    for (token, sources) in TOKEN_SOURCES {
        if let Some(color) = first(theme, sources) {
            out.colors.insert((*token).to_string(), color);
        }
    }
    for token in SYNTAX_TOKENS {
        if let Some(color) = theme.syntax.get(*token) {
            out.syntax.insert((*token).to_string(), *color);
        }
    }
    if let Some(color) = first(theme, &["editor.foreground", "text"]) {
        out.syntax.insert("text".to_string(), color);
    }
    for name in ANSI_NAMES {
        for (zed, ours) in [("terminal.ansi.", ""), ("terminal.ansi.bright_", "bright_")] {
            if let Some(color) = theme.colors.get(&format!("{zed}{name}")) {
                out.ansi.insert(format!("{ours}{name}"), *color);
            }
        }
    }
    out
}

fn is_device_name(s: &str) -> bool {
    matches!(s, "con" | "prn" | "aux" | "nul")
        || ((s.starts_with("com") || s.starts_with("lpt"))
            && s.len() == 4
            && s[3..].chars().all(|c| ('1'..='9').contains(&c)))
}

pub fn slug(name: &str) -> String {
    let mut out = String::new();
    for ch in name.chars().flat_map(char::to_lowercase) {
        if ch.is_ascii_alphanumeric() {
            out.push(ch);
        } else if !out.is_empty() && !out.ends_with('-') {
            out.push('-');
        }
    }
    let trimmed: String = out.chars().take(64).collect();
    let mut out = trimmed.trim_end_matches('-').to_string();
    if out.is_empty() {
        return "theme".to_string();
    }
    if is_device_name(&out) {
        out.push_str("-theme");
    }
    out
}
