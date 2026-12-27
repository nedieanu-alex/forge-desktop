//! Forge Dark design tokens and their mapping onto egui.
//!
//! This is the only file allowed to build a `Color32` from numbers.

use crate::settings::kit::{Interaction, Tone, face};
use egui::{
    Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Stroke, TextStyle,
};

const fn hex(rgb: u32) -> Color32 {
    Color32::from_rgb((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Colors {
    pub bg: Color32,
    pub panel: Color32,
    pub surface: Color32,
    pub surface_2: Color32,
    pub hover: Color32,
    pub selected: Color32,
    pub border: Color32,
    pub border_strong: Color32,
    pub border_focus: Color32,
    pub edge: Color32,
    pub text: Color32,
    pub text_2: Color32,
    pub text_muted: Color32,
    pub unsaid: Color32,
    pub ok: Color32,
    pub warn: Color32,
    pub error: Color32,
    pub review: Color32,
    pub primary_bg: Color32,
    pub primary_text: Color32,
    pub ember: Color32,
    pub ember_light: Color32,
    pub bone: Color32,
    pub seg_bg: Color32,
    pub text_strong: Color32,
    pub hover_strong: Color32,
    pub text_disabled: Color32,
    pub shadow: Color32,
    pub dot_idle: Color32,
    pub engine_claude: Color32,
    pub thinking: Color32,
    pub line_highlight: Color32,
    pub line_number: Color32,
    pub live_bg: Color32,
    pub live_text: Color32,
    pub step_info: Color32,
    pub needs_bg: Color32,
    pub needs_border: Color32,
    pub needs_text: Color32,
    pub ask_bg: Color32,
    pub accent: Color32,
    pub accent_soft: Color32,
    pub accent_ink: Color32,
    pub diff_add: Color32,
    pub diff_del: Color32,
}

impl Colors {
    /// User-message bubble fill. Uses the strong hover token for it.
    pub fn user_bubble(&self) -> Color32 {
        self.hover_strong
    }

    /// Transcript card fill. Uses the raised token for it.
    pub fn card_bg(&self) -> Color32 {
        self.surface
    }

    pub fn on_panel(&self, tint: Color32) -> Color32 {
        self.panel.blend(tint)
    }
}

pub fn accent_soft_of(accent: Color32, dark: bool) -> Color32 {
    let alpha = if dark { 36 } else { 33 };
    Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), alpha)
}

/// ANSI terminal palette. The terminal renderer uses these instead of literal colours.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AnsiColors {
    pub black: Color32,
    pub red: Color32,
    pub green: Color32,
    pub yellow: Color32,
    pub blue: Color32,
    pub magenta: Color32,
    pub cyan: Color32,
    pub white: Color32,
    pub bright_black: Color32,
    pub bright_red: Color32,
    pub bright_green: Color32,
    pub bright_yellow: Color32,
    pub bright_blue: Color32,
    pub bright_magenta: Color32,
    pub bright_cyan: Color32,
    pub bright_white: Color32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SyntaxColors {
    pub keyword: Color32,
    pub string: Color32,
    pub function: Color32,
    pub text: Color32,
    pub comment: Color32,
    pub number: Color32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Radii {
    pub r6: u8,
    pub r7: u8,
    pub r8: u8,
    pub r9: u8,
    pub r10: u8,
    pub r12: u8,
    pub r14: u8,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Spacing {
    pub s2: f32,
    pub s4: f32,
    pub s6: f32,
    pub s8: f32,
    pub s10: f32,
    pub s12: f32,
    pub s14: f32,
    pub s16: f32,
    pub s18: f32,
    pub s22: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sizes {
    pub title_bar: f32,
    pub activity_bar: f32,
    pub status_bar: f32,
    pub button: f32,
    pub icon_button: f32,
    pub icon_small: f32,
    pub sidebar_action: f32,
    pub tree_expander: f32,
    pub sidebar: f32,
    pub right_panel: f32,
    pub composer_max_width: f32,
    pub transcript_max_width: f32,
    pub bubble_max_width: f32,
    pub title_btn_w: f32,
    pub ring: f32,
    pub send_btn: f32,
    pub small_btn: f32,
    pub chip_dot_small: f32,
    pub chip_dot: f32,
    pub chip_dot_large: f32,
    pub explorer: f32,
    pub ide_right_panel: f32,
    pub tab_bar: f32,
    pub breadcrumb: f32,
    pub bottom_panel: f32,
    pub gutter: f32,
    pub line_number_col: f32,
    pub browser_panel: f32,
    pub planner_panel: f32,
    pub centre_min: f32,
    pub browser_devtools: f32,
    pub browser_steer: f32,
    pub browser_badge: f32,
    pub browser_address: f32,
    pub browser_address_min: f32,
    pub browser_address_floor: f32,
    pub browser_bar: f32,
    pub browser_control: f32,
    pub browser_drawer: f32,
    pub browser_drawer_bottom: f32,
    pub browser_pill: f32,
    pub palette_width: f32,
    pub palette_row: f32,
    pub palette_list_max: f32,
    pub content_max_width: f32,
    pub toast_width: f32,
    pub theme_row: f32,
    pub theme_list: f32,
    pub theme_cell_w: f32,
    pub theme_cell_h: f32,
    pub radio: f32,
    pub radio_dot: f32,
    pub preview_height: f32,
    pub preview_activity: f32,
    pub preview_sidebar: f32,
    pub icon_swatch: f32,
    pub icon_card: f32,
    pub check_box: f32,
    /// Side of an attached image thumbnail in the composer and the transcript.
    pub attach_thumb: f32,
    pub rail_item: f32,
    pub rail_icon: f32,
    pub rail_pill_w: f32,
    pub rail_pill_h: f32,
    pub panel_gap: f32,
    pub panel_pad: f32,
    pub input: f32,
    pub row: f32,
    pub seg_item: f32,
    pub seg_pad: f32,
    pub pill: f32,
    pub search_w: f32,
    pub search_h: f32,
    pub sessions_panel: f32,
    pub team_panel: f32,
    pub switch_w: f32,
    pub switch_h: f32,
    pub switch_knob: f32,
    pub icon_inline: f32,
    pub icon_button_glyph: f32,
    pub settings_nav: f32,
    pub settings_item: f32,
    pub settings_tile: f32,
    pub settings_glyph: f32,
    pub pack_tile: f32,
    pub skill_row: f32,
    pub settings_back: f32,
    pub settings_search: f32,
    pub settings_page_pad_x: f32,
    pub editor_strip: f32,
    pub editor_tab: f32,
    pub bottom_strip: f32,
    pub bottom_tab: f32,
    pub tree_row: f32,
    pub tree_folder: f32,
    pub scm_message: f32,
    pub hunk_bar: f32,
    pub graph_row: f32,
    pub graph_lane: f32,
    pub graph_dot: f32,
    pub talk_ball: f32,
    pub talk_bar: f32,
    pub talk_pill: f32,
    pub talk_menu: f32,
    pub brain_nav: f32,
    pub brain_changes: f32,
    /// Agents and pairs: the panel beside the team, the pair picker, a team card (and the
    /// width under which its engine moves to a line of its own), the tree, the steppers and
    /// the skills window.
    pub agent_panel: f32,
    pub pair_picker: f32,
    pub agent_card: f32,
    pub agent_card_wide: f32,
    pub tree_indent: f32,
    pub tree_trunk: f32,
    pub stepper: f32,
    pub skills_window: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TextSizes {
    pub base: f32,
    pub dense: f32,
    pub small: f32,
    pub meta: f32,
    pub session_title: f32,
    pub page_title: f32,
    pub heading: f32,
    pub title: f32,
    pub mono: f32,
    pub micro: f32,
    pub line: f32,
    pub chip: f32,
    pub chip_small: f32,
    pub editor: f32,
    pub editor_line: f32,
    pub terminal: f32,
    pub terminal_line: f32,
    pub card_title: f32,
    pub panel_title: f32,
    pub rail_label: f32,
    pub button: f32,
}

pub const FONT_UI: &str = "Geist";
pub const FONT_MONO: &str = "GeistMono";
pub const FONT_MEDIUM: &str = "Geist-Medium";
pub const FONT_SEMIBOLD: &str = "Geist-SemiBold";
pub const FONT_FALLBACK: &str = "Inter";
pub const FONT_MONO_FALLBACK: &str = "JetBrainsMono";
pub const EDITOR_FONT_NAME: &str = "Geist Mono";
pub const DEFAULT_FONT_SIZE: f32 = 14.0;
const TEXT_GAMMA: f32 = 0.5;
pub const DEFAULT_EDITOR_FONT_SIZE: f32 = 13.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Theme {
    pub dark: bool,
    pub colors: Colors,
    pub syntax: SyntaxColors,
    pub ansi: AnsiColors,
    pub radii: Radii,
    pub space: Spacing,
    pub sizes: Sizes,
    pub text: TextSizes,
}

fn load_symbol_fonts(fonts: &mut FontDefinitions) -> Vec<String> {
    let mut names = Vec::new();
    for (index, path) in Theme::symbol_font_files().into_iter().enumerate() {
        if let Ok(bytes) = std::fs::read(&path) {
            let name = format!("Symbols{index}");
            fonts.font_data.insert(
                name.clone(),
                std::sync::Arc::new(FontData::from_owned(bytes)),
            );
            names.push(name);
        }
    }
    names
}
pub const IMAGE_UNTINTED: Color32 = Color32::WHITE;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Density {
    Compact,
    #[default]
    Comfortable,
}

impl Density {
    pub fn from_setting(value: &str) -> Self {
        match value {
            "compact" => Density::Compact,
            _ => Density::Comfortable,
        }
    }

    pub fn setting(self) -> &'static str {
        match self {
            Density::Compact => "compact",
            Density::Comfortable => "comfortable",
        }
    }
}

pub fn color_of(rgb: forge_core::views_m8::Rgb) -> Color32 {
    Color32::from_rgba_unmultiplied(rgb.r, rgb.g, rgb.b, rgb.a)
}

pub fn text_width(painter: &egui::Painter, text: &str, font: FontId) -> f32 {
    painter
        .layout_no_wrap(text.to_owned(), font, Color32::PLACEHOLDER)
        .size()
        .x
}

pub fn font_regular(size: f32) -> FontId {
    FontId::proportional(size)
}

pub fn premultiplied(r: u8, g: u8, b: u8, a: u8) -> Color32 {
    Color32::from_rgba_premultiplied(r, g, b, a)
}

pub fn font_medium(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(FONT_MEDIUM.into()))
}

pub fn font_semibold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(FONT_SEMIBOLD.into()))
}

impl Theme {
    /// Resolve a terminal cell colour. Indexed and true-colour escape sequences are dynamic
    /// terminal data, so their numeric conversion belongs with the theme's colour constructors.
    pub fn terminal_color(
        &self,
        color: Option<forge_term::TermColor>,
        foreground: bool,
        dim: bool,
    ) -> Color32 {
        let color = match color.unwrap_or(if foreground {
            forge_term::TermColor::DefaultForeground
        } else {
            forge_term::TermColor::DefaultBackground
        }) {
            forge_term::TermColor::DefaultForeground => self.colors.text_2,
            forge_term::TermColor::DefaultBackground => self.colors.bg,
            forge_term::TermColor::Ansi(index) => self.terminal_ansi(index),
            forge_term::TermColor::Indexed(index) => self.terminal_indexed(index),
            forge_term::TermColor::Rgb([r, g, b]) => Color32::from_rgb(r, g, b),
        };
        if dim {
            Color32::from_rgb(
                (f32::from(color.r()) * 0.65) as u8,
                (f32::from(color.g()) * 0.65) as u8,
                (f32::from(color.b()) * 0.65) as u8,
            )
        } else {
            color
        }
    }

    pub fn terminal_ansi(&self, index: u8) -> Color32 {
        let ansi = self.ansi;
        match index {
            0 => ansi.black,
            1 => ansi.red,
            2 => ansi.green,
            3 => ansi.yellow,
            4 => ansi.blue,
            5 => ansi.magenta,
            6 => ansi.cyan,
            7 => ansi.white,
            8 => ansi.bright_black,
            9 => ansi.bright_red,
            10 => ansi.bright_green,
            11 => ansi.bright_yellow,
            12 => ansi.bright_blue,
            13 => ansi.bright_magenta,
            14 => ansi.bright_cyan,
            _ => ansi.bright_white,
        }
    }

    pub fn terminal_indexed(&self, index: u8) -> Color32 {
        if index < 16 {
            return self.terminal_ansi(index);
        }
        if index >= 232 {
            let level = 8u8.saturating_add((index - 232).saturating_mul(10));
            return Color32::from_rgb(level, level, level);
        }
        let index = index - 16;
        let levels = [0, 95, 135, 175, 215, 255];
        let r = levels[(index / 36) as usize % 6];
        let g = levels[((index / 6) % 6) as usize];
        let b = levels[(index % 6) as usize];
        Color32::from_rgb(r, g, b)
    }

    pub fn forge_dark() -> Self {
        Self {
            dark: true,
            colors: Colors {
                bg: hex(0x100F0E),
                panel: hex(0x1A1917),
                surface: hex(0x242220),
                surface_2: hex(0x242220),
                hover: hex(0x2C2A27),
                selected: hex(0x35322E),
                border: hex(0x2F2D29),
                border_strong: hex(0x2F2D29),
                border_focus: hex(0xFF6A2B),
                edge: hex(0x45413B),
                text: hex(0xF3F0EA),
                text_2: hex(0xCFCAC2),
                text_muted: hex(0xA39D94),
                unsaid: hex(0x857F76),
                ok: hex(0x5FD38A),
                warn: hex(0xF5B942),
                error: hex(0xF47C6E),
                review: hex(0xB49CFF),
                primary_bg: hex(0xFF6A2B),
                primary_text: hex(0x1A0F08),
                ember: hex(0xFF5A1F),
                ember_light: hex(0xFF8A3D),
                bone: hex(0xF5F2EC),
                seg_bg: hex(0x100F0E),
                text_strong: hex(0xF3F0EA),
                hover_strong: hex(0x35322E),
                text_disabled: hex(0x7D776F),
                shadow: Color32::from_black_alpha(115),
                dot_idle: hex(0x7D776F),
                engine_claude: hex(0xE8875B),
                thinking: hex(0xA39D94),
                line_highlight: Color32::from_white_alpha(13),
                line_number: hex(0x7D776F),
                live_bg: hex(0x412B27),
                live_text: hex(0xFFB4AC),
                step_info: hex(0xCFCAC2),
                needs_bg: hex(0x342C1C),
                needs_border: hex(0x5C4A27),
                needs_text: hex(0xF6D29A),
                ask_bg: hex(0x3A2E1A),
                accent: hex(0xFF6A2B),
                accent_soft: Color32::from_rgba_unmultiplied(255, 106, 43, 36),
                accent_ink: hex(0xFF8A55),
                diff_add: Color32::from_rgba_unmultiplied(95, 211, 138, 33),
                diff_del: Color32::from_rgba_unmultiplied(244, 124, 110, 33),
            },
            ansi: AnsiColors {
                black: hex(0x100F0E),
                red: hex(0xF47C6E),
                green: hex(0x5FD38A),
                yellow: hex(0xF5B942),
                blue: hex(0x8CAAE8),
                magenta: hex(0xC4A7E7),
                cyan: hex(0x9CCFD8),
                white: hex(0xCFCAC2),
                bright_black: hex(0x7D776F),
                bright_red: hex(0xFCA5A5),
                bright_green: hex(0x86EFAC),
                bright_yellow: hex(0xFDE68A),
                bright_blue: hex(0xB4C7F8),
                bright_magenta: hex(0xD8B4FE),
                bright_cyan: hex(0xBAE6FD),
                bright_white: hex(0xF3F0EA),
            },
            syntax: SyntaxColors {
                keyword: hex(0xD7A8F0),
                string: hex(0x9BD3C5),
                function: hex(0xF0B79A),
                text: hex(0xF3F0EA),
                comment: hex(0x8B857C),
                number: hex(0xF2C879),
            },
            radii: Radii {
                r6: 6,
                r7: 7,
                r8: 8,
                r9: 9,
                r10: 10,
                r12: 12,
                r14: 14,
            },
            space: Spacing {
                s2: 2.0,
                s4: 4.0,
                s6: 6.0,
                s8: 8.0,
                s10: 10.0,
                s12: 12.0,
                s14: 14.0,
                s16: 16.0,
                s18: 18.0,
                s22: 22.0,
            },
            sizes: Sizes {
                title_bar: 44.0,
                activity_bar: 60.0,
                status_bar: 26.0,
                button: 32.0,
                icon_button: 32.0,
                icon_small: 12.0,
                sidebar_action: 18.0,
                tree_expander: 7.0,
                sidebar: 250.0,
                right_panel: 430.0,
                composer_max_width: 700.0,
                transcript_max_width: 700.0,
                bubble_max_width: 470.0,
                title_btn_w: 46.0,
                ring: 20.0,
                send_btn: 28.0,
                small_btn: 26.0,
                chip_dot_small: 6.0,
                chip_dot: 7.0,
                chip_dot_large: 8.0,
                explorer: 230.0,
                ide_right_panel: 360.0,
                tab_bar: 34.0,
                breadcrumb: 26.0,
                bottom_panel: 206.0,
                gutter: 3.0,
                line_number_col: 48.0,
                browser_panel: 330.0,
                planner_panel: 348.0,
                centre_min: 520.0,
                browser_devtools: 120.0,
                browser_steer: 154.0,
                browser_badge: 22.0,
                browser_address: 32.0,
                browser_address_min: 240.0,
                browser_address_floor: 160.0,
                browser_bar: 40.0,
                browser_control: 28.0,
                browser_drawer: 250.0,
                browser_drawer_bottom: 128.0,
                browser_pill: 38.0,
                palette_width: 640.0,
                palette_row: 31.0,
                palette_list_max: 560.0,
                content_max_width: 780.0,
                toast_width: 360.0,
                theme_row: 32.0,
                theme_list: 258.0,
                theme_cell_w: 11.0,
                theme_cell_h: 14.0,
                radio: 14.0,
                radio_dot: 6.0,
                preview_height: 250.0,
                preview_activity: 24.0,
                preview_sidebar: 120.0,
                icon_swatch: 30.0,
                icon_card: 84.0,
                check_box: 14.0,
                attach_thumb: 56.0,
                rail_item: 50.0,
                rail_icon: 19.0,
                rail_pill_w: 36.0,
                rail_pill_h: 26.0,
                panel_gap: 8.0,
                panel_pad: 10.0,
                input: 34.0,
                row: 34.0,
                seg_item: 26.0,
                seg_pad: 3.0,
                pill: 28.0,
                search_w: 264.0,
                search_h: 30.0,
                sessions_panel: 228.0,
                team_panel: 296.0,
                switch_w: 40.0,
                switch_h: 24.0,
                switch_knob: 18.0,
                icon_inline: 15.0,
                icon_button_glyph: 15.0,
                settings_nav: 284.0,
                settings_item: 50.0,
                settings_tile: 34.0,
                settings_glyph: 18.0,
                pack_tile: 38.0,
                skill_row: 54.0,
                settings_back: 34.0,
                settings_search: 34.0,
                settings_page_pad_x: 40.0,
                editor_strip: 40.0,
                editor_tab: 28.0,
                bottom_strip: 38.0,
                bottom_tab: 26.0,
                tree_row: 28.0,
                tree_folder: 26.0,
                scm_message: 54.0,
                hunk_bar: 34.0,
                graph_row: 32.0,
                graph_lane: 16.0,
                graph_dot: 4.0,
                talk_ball: 97.0,
                talk_bar: 58.0,
                talk_pill: 44.0,
                talk_menu: 340.0,
                brain_nav: 212.0,
                brain_changes: 288.0,
                agent_panel: 452.0,
                pair_picker: 250.0,
                agent_card: 66.0,
                agent_card_wide: 440.0,
                tree_indent: 34.0,
                tree_trunk: 16.0,
                stepper: 30.0,
                skills_window: 640.0,
            },
            text: TextSizes {
                base: 14.0,
                dense: 12.5,
                small: 12.0,
                meta: 11.5,
                session_title: 15.0,
                page_title: 22.0,
                heading: 20.0,
                title: 24.0,
                mono: 12.5,
                micro: 11.0,
                line: 1.45,
                chip: 11.5,
                chip_small: 10.5,
                editor: 12.5,
                editor_line: 21.0,
                terminal: 12.0,
                terminal_line: 19.0,
                card_title: 13.5,
                panel_title: 17.0,
                rail_label: 10.5,
                button: 13.0,
            },
        }
    }

    pub fn forge_light() -> Self {
        Self {
            dark: false,
            colors: Colors {
                bg: hex(0xE9E5DD),
                panel: hex(0xFBFAF7),
                surface: hex(0xFFFFFF),
                surface_2: hex(0xFFFFFF),
                hover: hex(0xF1EEE8),
                selected: hex(0xE7E2D9),
                border: hex(0xE2DDD4),
                border_strong: hex(0xE2DDD4),
                border_focus: hex(0xFF6A2B),
                edge: hex(0xCFC8BC),
                text: hex(0x1D1B18),
                text_2: hex(0x45413B),
                text_muted: hex(0x6B655D),
                unsaid: hex(0x78726A),
                ok: hex(0x1E8E4E),
                warn: hex(0xA45F08),
                error: hex(0xC93A2B),
                review: hex(0x6B46D9),
                primary_bg: hex(0xFF6A2B),
                primary_text: hex(0x1A0F08),
                ember: hex(0xFF5A1F),
                ember_light: hex(0xFF8A3D),
                bone: hex(0xF5F2EC),
                seg_bg: hex(0xE9E5DD),
                text_strong: hex(0x1D1B18),
                hover_strong: hex(0xE7E2D9),
                text_disabled: hex(0x9A948B),
                shadow: Color32::from_rgba_unmultiplied(60, 45, 30, 41),
                dot_idle: hex(0x9A948B),
                engine_claude: hex(0xC2410C),
                thinking: hex(0x6B655D),
                line_highlight: Color32::from_black_alpha(10),
                line_number: hex(0x9A948B),
                live_bg: hex(0xF5E3DF),
                live_text: hex(0x9A2D20),
                step_info: hex(0x45413B),
                needs_bg: hex(0xF0E7DA),
                needs_border: hex(0xE0C28E),
                needs_text: hex(0x7A4A06),
                ask_bg: hex(0xF3DFB8),
                accent: hex(0xFF6A2B),
                accent_soft: Color32::from_rgba_unmultiplied(232, 80, 26, 33),
                accent_ink: hex(0xB93F0D),
                diff_add: Color32::from_rgba_unmultiplied(30, 142, 78, 28),
                diff_del: Color32::from_rgba_unmultiplied(201, 58, 43, 23),
            },
            ansi: AnsiColors {
                black: hex(0x1D1B18),
                red: hex(0xC93A2B),
                green: hex(0x1E8E4E),
                yellow: hex(0xA45F08),
                blue: hex(0x2563EB),
                magenta: hex(0x9333EA),
                cyan: hex(0x0891B2),
                white: hex(0xE2DDD4),
                bright_black: hex(0x6B655D),
                bright_red: hex(0xEF4444),
                bright_green: hex(0x22C55E),
                bright_yellow: hex(0xEAB308),
                bright_blue: hex(0x3B82F6),
                bright_magenta: hex(0xA855F7),
                bright_cyan: hex(0x06B6D4),
                bright_white: hex(0xFBFAF7),
            },
            syntax: SyntaxColors {
                keyword: hex(0x7A3EC2),
                string: hex(0x0F766E),
                function: hex(0xB4553A),
                text: hex(0x1D1B18),
                comment: hex(0x857E75),
                number: hex(0xA45F08),
            },
            ..Self::forge_dark()
        }
    }

    pub fn segment_fill(&self, track: Color32) -> Color32 {
        let c = &self.colors;
        let sunken = track == c.seg_bg || track == c.bg;
        if !self.dark && sunken && track != c.surface {
            c.surface
        } else {
            c.selected
        }
    }

    pub fn send_ink(&self, can_send: bool) -> Color32 {
        if can_send {
            self.colors.primary_text
        } else {
            self.colors.text_disabled
        }
    }

    pub fn accent_tint(&self, ground: Color32) -> Color32 {
        if self.dark {
            self.colors.accent_soft
        } else {
            ground.blend(self.colors.accent_soft)
        }
    }

    pub fn title_row(&self) -> f32 {
        self.sizes.button - self.space.s2
    }

    pub fn title_line(&self) -> f32 {
        self.space.s10 + self.title_row() / 2.0
    }

    pub fn with_density(mut self, density: Density) -> Self {
        let factor = match density {
            Density::Comfortable => return self,
            Density::Compact => 0.875,
        };
        let scale = |value: f32| (value * factor).round();
        let s = self.space;
        self.space = Spacing {
            s2: s.s2,
            s4: scale(s.s4),
            s6: scale(s.s6),
            s8: scale(s.s8),
            s10: scale(s.s10),
            s12: scale(s.s12),
            s14: scale(s.s14),
            s16: scale(s.s16),
            s18: scale(s.s18),
            s22: scale(s.s22),
        };
        let z = &mut self.sizes;
        for size in [
            &mut z.button,
            &mut z.icon_button,
            &mut z.small_btn,
            &mut z.tab_bar,
            &mut z.breadcrumb,
            &mut z.palette_row,
            &mut z.theme_row,
            &mut z.browser_address,
            &mut z.input,
            &mut z.row,
            &mut z.seg_item,
        ] {
            *size = scale(*size);
        }
        self
    }

    pub fn with_ui_font_size(mut self, size: f32) -> Self {
        let factor = size / DEFAULT_FONT_SIZE;
        let scale = |value: f32| (value * factor * 2.0).round() / 2.0;
        let t = &mut self.text;
        for value in [
            &mut t.base,
            &mut t.dense,
            &mut t.small,
            &mut t.meta,
            &mut t.session_title,
            &mut t.page_title,
            &mut t.heading,
            &mut t.title,
            &mut t.mono,
            &mut t.micro,
            &mut t.chip,
            &mut t.chip_small,
            &mut t.card_title,
            &mut t.panel_title,
            &mut t.rail_label,
            &mut t.button,
        ] {
            *value = scale(*value);
        }
        self
    }

    pub fn with_editor_font_size(mut self, size: f32) -> Self {
        let factor = size / DEFAULT_EDITOR_FONT_SIZE;
        self.text.editor = (self.text.editor * factor * 2.0).round() / 2.0;
        self.text.editor_line = (self.text.editor_line * factor).round();
        self
    }

    pub fn install_fonts(ctx: &egui::Context) {
        ctx.set_fonts(Self::font_definitions(&crate::lazy_fonts::applied_faces(
            ctx,
        )));
        crate::lazy_fonts::install(ctx);
    }

    pub fn font_definitions(
        lazy: &[(crate::lazy_fonts::Script, crate::lazy_fonts::Face)],
    ) -> FontDefinitions {
        use crate::lazy_fonts::{Script, face_data};

        let mut fonts = FontDefinitions::empty();
        let faces: [(&str, &'static [u8]); 6] = [
            (FONT_UI, include_bytes!("../assets/fonts/Geist-Regular.ttf")),
            (
                FONT_MEDIUM,
                include_bytes!("../assets/fonts/Geist-Medium.ttf"),
            ),
            (
                FONT_SEMIBOLD,
                include_bytes!("../assets/fonts/Geist-SemiBold.ttf"),
            ),
            (
                FONT_MONO,
                include_bytes!("../assets/fonts/GeistMono-Regular.ttf"),
            ),
            (
                FONT_FALLBACK,
                include_bytes!("../assets/fonts/Inter-Regular.ttf"),
            ),
            (
                FONT_MONO_FALLBACK,
                include_bytes!("../assets/fonts/JetBrainsMono-Regular.ttf"),
            ),
        ];
        for (name, bytes) in faces {
            fonts.font_data.insert(
                name.to_owned(),
                std::sync::Arc::new(FontData::from_static(bytes)),
            );
        }
        let mut before_symbols = Vec::new();
        let mut after_symbols = Vec::new();
        for (script, face) in lazy {
            let name = script.name();
            fonts
                .font_data
                .insert(name.to_owned(), std::sync::Arc::new(face_data(face)));
            if *script == Script::Emoji {
                before_symbols.push(name.to_owned());
            } else {
                after_symbols.push(name.to_owned());
            }
        }
        let symbols = load_symbol_fonts(&mut fonts);
        let chain = |first: &[&str]| -> Vec<String> {
            first
                .iter()
                .map(|name| (*name).to_owned())
                .chain(before_symbols.iter().cloned())
                .chain(symbols.iter().cloned())
                .chain(after_symbols.iter().cloned())
                .collect()
        };
        fonts.families.insert(
            FontFamily::Proportional,
            chain(&[FONT_UI, FONT_FALLBACK, FONT_MONO_FALLBACK]),
        );
        fonts.families.insert(
            FontFamily::Monospace,
            chain(&[FONT_MONO, FONT_MONO_FALLBACK, FONT_FALLBACK]),
        );
        fonts.families.insert(
            FontFamily::Name(FONT_MEDIUM.into()),
            chain(&[FONT_MEDIUM, FONT_UI, FONT_FALLBACK, FONT_MONO_FALLBACK]),
        );
        fonts.families.insert(
            FontFamily::Name(FONT_SEMIBOLD.into()),
            chain(&[FONT_SEMIBOLD, FONT_UI, FONT_FALLBACK, FONT_MONO_FALLBACK]),
        );
        fonts
    }

    pub fn script_font_files(script: crate::lazy_fonts::Script) -> Vec<(std::path::PathBuf, u32)> {
        use crate::lazy_fonts::Script;

        #[cfg(windows)]
        let (root, names): (std::path::PathBuf, &[&str]) = {
            let windir = std::env::var_os("WINDIR").unwrap_or_default();
            let names: &[&str] = match script {
                Script::Han => &["msyh.ttc", "YuGothR.ttc", "msjh.ttc", "simsun.ttc"],
                Script::Kana => &["YuGothR.ttc", "meiryo.ttc", "msgothic.ttc", "msyh.ttc"],
                Script::Hangul => &["malgun.ttf", "gulim.ttc"],
                Script::Emoji => &["seguiemj.ttf"],
            };
            (std::path::Path::new(&windir).join("Fonts"), names)
        };
        #[cfg(target_os = "macos")]
        let (root, names): (std::path::PathBuf, &[&str]) = {
            let names: &[&str] = match script {
                Script::Han => &["PingFang.ttc", "Hiragino Sans GB.ttc", "STHeiti Light.ttc"],
                Script::Kana => &["PingFang.ttc", "ヒラギノ角ゴシック W3.ttc"],
                Script::Hangul => &["AppleSDGothicNeo.ttc"],
                Script::Emoji => &["Apple Color Emoji.ttc"],
            };
            ("/System/Library/Fonts".into(), names)
        };
        #[cfg(not(any(windows, target_os = "macos")))]
        let (root, names): (std::path::PathBuf, &[&str]) = {
            let names: &[&str] = match script {
                Script::Han | Script::Kana | Script::Hangul => &[
                    "opentype/noto/NotoSansCJK-Regular.ttc",
                    "google-noto-sans-cjk-fonts/NotoSansCJK-Regular.ttc",
                    "google-noto-cjk/NotoSansCJK-Regular.ttc",
                    "noto-cjk/NotoSansCJK-Regular.ttc",
                    "truetype/droid/DroidSansFallbackFull.ttf",
                ],
                Script::Emoji => &[
                    "truetype/noto/NotoColorEmoji.ttf",
                    "google-noto-color-emoji-fonts/NotoColorEmoji.ttf",
                    "noto/NotoColorEmoji.ttf",
                ],
            };
            ("/usr/share/fonts".into(), names)
        };
        names.iter().map(|name| (root.join(name), 0)).collect()
    }

    pub fn symbol_font_files() -> Vec<std::path::PathBuf> {
        let mut files = Vec::new();
        #[cfg(windows)]
        if let Some(root) = std::env::var_os("WINDIR") {
            files.push(
                std::path::Path::new(&root)
                    .join("Fonts")
                    .join("seguisym.ttf"),
            );
        }
        #[cfg(target_os = "macos")]
        files.push("/System/Library/Fonts/Apple Symbols.ttf".into());
        #[cfg(not(any(windows, target_os = "macos")))]
        for file in [
            "truetype/dejavu/DejaVuSans.ttf",
            "dejavu-sans-fonts/DejaVuSans.ttf",
            "TTF/DejaVuSans.ttf",
        ] {
            files.push(std::path::Path::new("/usr/share/fonts").join(file));
        }
        files
    }

    pub fn clear_color(&self, srgb_target: bool) -> [f32; 4] {
        if srgb_target {
            egui::Rgba::from(self.colors.bg).to_array()
        } else {
            self.colors.bg.to_normalized_gamma_f32()
        }
    }

    pub fn apply_changed(&self, ctx: &egui::Context, previous: &Theme) -> bool {
        if self == previous {
            return false;
        }
        self.apply(ctx);
        true
    }

    pub fn control_rings(&self, ctx: &egui::Context) {
        let focused = ctx
            .memory(|memory| memory.focused())
            .filter(|_| !ctx.text_edit_focused());
        let pressed = ctx.input(|input| input.pointer.primary_down());
        let held = if pressed {
            ctx.interaction_snapshot(|snapshot| {
                snapshot.hovered.iter().copied().collect::<Vec<_>>()
            })
        } else {
            Vec::new()
        };
        let held = held.into_iter().filter(|id| {
            ctx.read_response(*id).is_some_and(|response| {
                response.is_pointer_button_down_on() && !response.sense.senses_drag()
            })
        });
        for id in focused.into_iter().chain(held) {
            let widget = ctx.viewport(|viewport| {
                let this = viewport.this_pass.widgets.get(id);
                this.or_else(|| viewport.prev_pass.widgets.get(id)).copied()
            });
            let Some(widget) = widget else {
                continue;
            };
            let rect = widget.interact_rect;
            if !widget.sense.senses_click() || !rect.is_positive() {
                continue;
            }
            let height = rect.height();
            let small = height <= 2.0 * self.sizes.button;
            if !small && height > 8.0 * self.sizes.button {
                continue;
            }
            let face = face_of(ctx, widget.layer_id, rect);
            let framed = face.is_some_and(|face| face.bordered);
            if !small && !framed {
                continue;
            }
            let filled = face.filter(|face| self.is_accent(face.fill));
            let round = face.map_or(CornerRadius::same(self.radii.r7), |face| face.round);
            let painter = ctx.layer_painter(widget.layer_id);
            painter.rect_stroke(
                rect,
                round,
                Stroke::new(1.0, self.colors.border_focus),
                egui::StrokeKind::Inside,
            );
            if filled.is_some() {
                painter.rect_stroke(
                    rect.shrink(1.0),
                    round,
                    Stroke::new(1.0, self.colors.primary_text),
                    egui::StrokeKind::Inside,
                );
            }
        }
    }

    fn is_accent(&self, fill: Color32) -> bool {
        let accent = self.colors.primary_bg;
        fill.a() == u8::MAX
            && fill.r().abs_diff(accent.r()) < 48
            && fill.g().abs_diff(accent.g()) < 48
            && fill.b().abs_diff(accent.b()) < 48
    }

    pub fn apply(&self, ctx: &egui::Context) {
        let c = &self.colors;
        let (mode, mut v) = if self.dark {
            (egui::Theme::Dark, egui::Visuals::dark())
        } else {
            (egui::Theme::Light, egui::Visuals::light())
        };
        v.panel_fill = c.bg;
        v.window_fill = c.surface_2;
        if !self.dark {
            v.weak_text_color = Some(c.text_muted);
        }
        let shadow = egui::Shadow {
            offset: [0, 12],
            blur: 32,
            spread: 0,
            color: c.shadow,
        };
        v.popup_shadow = shadow;
        v.window_shadow = shadow;
        v.window_stroke = Stroke::new(1.0, c.border_strong);
        v.window_corner_radius = CornerRadius::same(self.radii.r12);
        v.menu_corner_radius = CornerRadius::same(self.radii.r10);
        v.extreme_bg_color = c.surface;
        v.faint_bg_color = c.surface;
        v.hyperlink_color = c.accent_ink;
        v.selection.bg_fill = c.accent_soft;
        v.selection.stroke = Stroke::new(2.0, c.accent);
        let r = CornerRadius::same(self.radii.r8);
        v.widgets.noninteractive.bg_fill = c.panel;
        v.widgets.noninteractive.weak_bg_fill = c.panel;
        v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, c.border);
        v.widgets.noninteractive.fg_stroke = Stroke::new(1.0, c.text);
        v.widgets.inactive.bg_fill = c.surface_2;
        let plain = |state| face(self, Tone::Plain, Some(state));
        let rest = plain(Interaction::Rest);
        let hovered = plain(Interaction::Hovered);
        v.widgets.inactive.weak_bg_fill = rest.fill;
        v.widgets.inactive.bg_stroke = Stroke::new(1.0, rest.stroke);
        v.widgets.inactive.fg_stroke = Stroke::new(1.0, c.text);
        v.widgets.hovered.bg_fill = c.hover;
        v.widgets.hovered.weak_bg_fill = hovered.fill;
        v.widgets.hovered.bg_stroke = Stroke::new(1.0, hovered.stroke);
        v.widgets.hovered.fg_stroke = Stroke::new(1.0, c.text);
        v.widgets.active.bg_fill = c.selected;
        v.widgets.active.weak_bg_fill = c.selected;
        v.widgets.active.bg_stroke = Stroke::new(1.0, c.border_focus);
        v.widgets.active.fg_stroke = Stroke::new(1.0, c.text);
        v.widgets.open = v.widgets.active;
        for w in [
            &mut v.widgets.noninteractive,
            &mut v.widgets.inactive,
            &mut v.widgets.hovered,
            &mut v.widgets.active,
            &mut v.widgets.open,
        ] {
            w.corner_radius = r;
        }
        ctx.set_theme(mode);
        v.text_options.subpixel_binning = true;
        v.text_options.color_transfer_function =
            epaint::FontColorTransferFunction::Gamma(TEXT_GAMMA);
        ctx.set_visuals_of(mode, v);

        let t = self.text;
        ctx.global_style_mut(|s| {
            s.text_styles = [
                (TextStyle::Small, FontId::proportional(t.meta)),
                (TextStyle::Body, FontId::proportional(t.base)),
                (TextStyle::Button, FontId::proportional(t.base)),
                (TextStyle::Heading, FontId::proportional(t.page_title)),
                (TextStyle::Monospace, FontId::monospace(t.mono)),
            ]
            .into();
            s.spacing.scroll.active_handle_opacity = 0.3;
            s.spacing.scroll.interact_handle_opacity = 0.55;
        });
    }
}

#[derive(Clone, Copy)]
struct Face {
    fill: Color32,
    round: CornerRadius,
    bordered: bool,
}

fn face_of(ctx: &egui::Context, layer: egui::LayerId, rect: egui::Rect) -> Option<Face> {
    fn find(shape: &egui::Shape, rect: egui::Rect) -> Option<Face> {
        match shape {
            egui::Shape::Rect(shape)
                if (shape.rect.min - rect.min).abs().max_elem() <= 1.5
                    && (shape.rect.max - rect.max).abs().max_elem() <= 1.5
                    && shape.fill.a() > 0 =>
            {
                Some(Face {
                    fill: shape.fill,
                    round: shape.corner_radius,
                    bordered: shape.stroke.width > 0.0 && shape.stroke.color.a() > 0,
                })
            }
            egui::Shape::Vec(shapes) => shapes.iter().rev().find_map(|shape| find(shape, rect)),
            _ => None,
        }
    }
    ctx.graphics(|graphics| {
        let list = graphics.get(layer)?;
        let mut face: Option<Face> = None;
        for clipped in list.all_entries() {
            if let Some(found) = find(&clipped.shape, rect) {
                let bordered = found.bordered || face.is_some_and(|face| face.bordered);
                face = Some(Face { bordered, ..found });
            }
        }
        face
    })
}
