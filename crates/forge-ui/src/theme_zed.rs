use std::collections::BTreeMap;

use egui::Color32;
use forge_core::views_m8::{Appearance, Rgb, ThemeTokens, ThemeView};

use crate::theme::{Theme, accent_soft_of, color_of};

pub fn base_for(appearance: Appearance) -> Theme {
    match appearance {
        Appearance::Dark => Theme::forge_dark(),
        Appearance::Light => Theme::forge_light(),
    }
}

pub fn theme_from_view(view: &ThemeView) -> Theme {
    from_tokens(base_for(view.row.appearance), &view.tokens)
}

fn pick(map: &BTreeMap<String, Rgb>, key: &str, slot: &mut Color32) -> bool {
    match map.get(key) {
        Some(rgb) => {
            *slot = color_of(*rgb);
            true
        }
        None => false,
    }
}

pub fn from_tokens(mut theme: Theme, tokens: &ThemeTokens) -> Theme {
    let found = &tokens.colors;
    let c = &mut theme.colors;
    if pick(found, "bg", &mut c.bg) {
        c.seg_bg = c.bg;
    }
    pick(found, "panel", &mut c.panel);
    pick(found, "surface", &mut c.surface);
    pick(found, "surface_2", &mut c.surface_2);
    if pick(found, "hover", &mut c.hover) {
        c.hover_strong = c.hover;
    }
    pick(found, "selected", &mut c.selected);
    pick(found, "border", &mut c.border);
    pick(found, "border_strong", &mut c.border_strong);
    pick(found, "border_focus", &mut c.border_focus);
    if pick(found, "text", &mut c.text) {
        c.text_strong = c.text;
    }
    pick(found, "text_2", &mut c.text_2);
    pick(found, "text_muted", &mut c.text_muted);
    pick(found, "text_disabled", &mut c.text_disabled);
    pick(found, "ok", &mut c.ok);
    pick(found, "warn", &mut c.warn);
    pick(found, "error", &mut c.error);
    pick(found, "review", &mut c.review);
    if pick(found, "primary_bg", &mut c.primary_bg) {
        c.accent = c.primary_bg;
        c.accent_soft = accent_soft_of(c.accent, theme.dark);
        c.accent_ink = c.accent;
        if !found.contains_key("border_focus") {
            c.border_focus = c.accent;
        }
    }
    pick(found, "primary_text", &mut c.primary_text);
    pick(found, "line_highlight", &mut c.line_highlight);
    pick(found, "line_number", &mut c.line_number);

    let found = &tokens.syntax;
    let s = &mut theme.syntax;
    pick(found, "keyword", &mut s.keyword);
    pick(found, "string", &mut s.string);
    pick(found, "function", &mut s.function);
    pick(found, "text", &mut s.text);
    pick(found, "comment", &mut s.comment);
    pick(found, "number", &mut s.number);

    let found = &tokens.ansi;
    let a = &mut theme.ansi;
    pick(found, "black", &mut a.black);
    pick(found, "red", &mut a.red);
    pick(found, "green", &mut a.green);
    pick(found, "yellow", &mut a.yellow);
    pick(found, "blue", &mut a.blue);
    pick(found, "magenta", &mut a.magenta);
    pick(found, "cyan", &mut a.cyan);
    pick(found, "white", &mut a.white);
    pick(found, "bright_black", &mut a.bright_black);
    pick(found, "bright_red", &mut a.bright_red);
    pick(found, "bright_green", &mut a.bright_green);
    pick(found, "bright_yellow", &mut a.bright_yellow);
    pick(found, "bright_blue", &mut a.bright_blue);
    pick(found, "bright_magenta", &mut a.bright_magenta);
    pick(found, "bright_cyan", &mut a.bright_cyan);
    pick(found, "bright_white", &mut a.bright_white);
    theme
}
