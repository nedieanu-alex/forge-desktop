mod icons;
mod theme;

pub use icons::{IconTheme, parse_icon_theme};
pub use theme::{
    Appearance, Family, Rgb, ThemeTokens, ZedTheme, parse_family, slug, strip, tokens,
};

pub const MAX_THEME_BYTES: usize = 1024 * 1024;
pub const MAX_THEMES_PER_FILE: usize = 64;
pub const MAX_ICON_ENTRIES: usize = 20_000;
pub const MAX_PATH_LEN: usize = 260;

#[derive(Debug, thiserror::Error)]
pub enum ThemeError {
    #[error("the file is {size} bytes; the limit is {max}: use a smaller theme file")]
    TooLarge { size: usize, max: usize },
    #[error("the file is not valid JSON ({0}): check that it is a Zed theme file")]
    Json(String),
    #[error("the file is not a Zed theme family: it needs a \"name\" and a \"themes\" list")]
    NotAFamily,
    #[error("the file has no themes in it")]
    NoThemes,
    #[error("the file has {count} themes; the limit is {max}")]
    TooManyThemes { count: usize, max: usize },
    #[error("an icon path leaves the icon set or is not an .svg file: {0}")]
    PathEscapes(String),
    #[error("the icon set lists {count} entries; the limit is {max}")]
    TooManyIcons { count: usize, max: usize },
}
