//! Every piece of UI copy shipped so far, in one place.
//!
//! Inter is the only text font (egui's default fonts are off), so the copy may only use glyphs
//! Inter has. The test `ui_copy_has_no_glyphs_missing_from_inter` checks [`ALL`].

pub fn plural(count: usize, one: &str, many: &str) -> String {
    format!("{count} {}", if count == 1 { one } else { many })
}

pub const APP_CODE: &str = "Code";
pub const APP_SEO: &str = "SEO";
pub const APP_AUTOMATIONS: &str = "Automations";

pub const PROJECT_NONE: &str = "No project";
pub const PROJECT_NONE_HINT: &str = "plain chats";
pub const MENU_HEADER: &str = "Switch project";
pub const MENU_OPEN_FOLDER: &str = "Open folder\u{2026}";
pub const MENU_CLONE: &str = "Clone repository\u{2026}";
pub const MENU_NEW_PROJECT: &str = "New project\u{2026}";
pub const MENU_NEW_PROJECT_HINT: &str = "website \u{b7} app \u{b7} game";
pub const MENU_LINK_SEO: &str = "Link an SEO site to this project\u{2026}";

pub const EMPTY_CODE: &str = "Open a folder to start.";
pub const KNOWN_PROJECTS: &str = "Or go back to a project";
pub const EMPTY_SEO: &str = "Add a site to start";
pub const EMPTY_AUTOMATIONS: &str = "No workflows yet";

pub const SEO_ADD_WEBSITE: &str = "+ Add website";
pub const SEO_QUICK_AUDIT: &str = "Quick audit";
pub const SEO_DEEP_AUDIT: &str = "Deep audit";
pub const SEO_NO_SITE: &str = "No website";
pub const SEO_WORKSPACE: &str = "SEO workspace";
pub const PANEL_NEEDS_WIDTH: &str = "Widen the window to show this panel";
pub const RIGHT_PANEL_LABEL: &str = "Right panel";
pub const RIGHT_PANEL_HIDE: &str = "Hide right panel (Ctrl+Alt+B)";
pub const RIGHT_PANEL_SHOW: &str = "Show right panel (Ctrl+Alt+B)";
pub const RIGHT_PANEL_NONE: &str = "This screen has no right panel";

pub const PALETTE_HINT: &str =
    "Type a command or file \u{b7} > actions \u{b7} # sessions \u{b7} @ symbols";
pub const PALETTE_LABEL: &str = "Search commands, files, symbols, sessions and projects";
pub const PALETTE_KEYS: &str = "\u{2191}\u{2193} move \u{b7} Enter run \u{b7} Esc close";
pub const PALETTE_NONE_HINT: &str = "Use > for actions only, # for sessions, @ for symbols.";
pub const PALETTE_ASK_NOTE: &str = "session.send \u{b7} write";
pub const PALETTE_CHIP_EXTERNAL: &str = "external \u{b7} asks first";
pub const PALETTE_CHIP_DESTRUCTIVE: &str = "destructive \u{b7} asks first";
pub const PALETTE_CHIP_ADMIN: &str = "admin \u{b7} asks first";
pub const PALETTE_QUOTES: &str = "\u{201c}\u{201d}";

pub const ALL: &[&str] = &[
    PALETTE_HINT,
    PALETTE_LABEL,
    PALETTE_KEYS,
    PALETTE_NONE_HINT,
    PALETTE_ASK_NOTE,
    PALETTE_CHIP_EXTERNAL,
    PALETTE_CHIP_DESTRUCTIVE,
    PALETTE_CHIP_ADMIN,
    PALETTE_QUOTES,
    APP_CODE,
    APP_SEO,
    APP_AUTOMATIONS,
    PROJECT_NONE,
    PROJECT_NONE_HINT,
    MENU_HEADER,
    MENU_OPEN_FOLDER,
    MENU_CLONE,
    MENU_NEW_PROJECT,
    MENU_NEW_PROJECT_HINT,
    MENU_LINK_SEO,
    EMPTY_CODE,
    KNOWN_PROJECTS,
    EMPTY_SEO,
    EMPTY_AUTOMATIONS,
    SEO_ADD_WEBSITE,
    SEO_QUICK_AUDIT,
    SEO_DEEP_AUDIT,
    SEO_NO_SITE,
    SEO_WORKSPACE,
    PANEL_NEEDS_WIDTH,
    RIGHT_PANEL_LABEL,
    RIGHT_PANEL_HIDE,
    RIGHT_PANEL_SHOW,
    RIGHT_PANEL_NONE,
];
