//! SVG icons (white strokes, tinted at paint time) and the logo.

use egui::emath::GuiRounding as _;
use egui::{Color32, Image, Rect, Ui};

#[derive(Clone, Copy, Debug)]
pub struct Icon {
    uri: &'static str,
    bytes: &'static [u8],
}

impl Icon {
    pub fn bytes(&self) -> &'static [u8] {
        self.bytes
    }

    pub fn uri(&self) -> &'static str {
        self.uri
    }

    pub fn paint(&self, ui: &Ui, rect: Rect, tint: Color32) {
        let scale = ui.pixels_per_point();
        let rect = Rect::from_min_size(
            rect.min.round_to_pixels(scale),
            rect.size().round_to_pixels(scale),
        );
        Image::from_bytes(self.uri, self.bytes)
            .tint(tint)
            .paint_at(ui, rect);
    }
}

pub const CODE: Icon = Icon {
    uri: "bytes://forge/icons/code.svg",
    bytes: include_bytes!("../assets/icons/code.svg"),
};
pub const SEO: Icon = Icon {
    uri: "bytes://forge/icons/seo.svg",
    bytes: include_bytes!("../assets/icons/seo.svg"),
};
pub const AUTOMATIONS: Icon = Icon {
    uri: "bytes://forge/icons/automations.svg",
    bytes: include_bytes!("../assets/icons/automations.svg"),
};
pub const CHEVRON_DOWN: Icon = Icon {
    uri: "bytes://forge/icons/chevron-down.svg",
    bytes: include_bytes!("../assets/icons/chevron-down.svg"),
};
/// The title-bar logo: the flat ember anvil with two sparks.
pub const LOGO: Icon = Icon {
    uri: "bytes://forge/logo-titlebar.svg",
    bytes: include_bytes!("../../../design/logo/forge-logo-titlebar.svg"),
};

macro_rules! activity_icon {
    ($($name:ident => $file:literal),* $(,)?) => {
        $(
            pub const $name: Icon = Icon {
                uri: concat!("bytes://forge/icons/", $file, ".svg"),
                bytes: include_bytes!(concat!("../assets/icons/", $file, ".svg")),
            };
        )*
    };
}

activity_icon! {
    MIC => "mic",
    MIC_OFF => "mic-off",
    TO_BAR => "to-bar",
    KEYBOARD => "keyboard",
    FULL_SCREEN => "full-screen",
    END => "end",
    SOUND => "sound",
    WAVE => "wave",
    PLAY => "play",
    SESSIONS => "sessions",
    FILES => "files",
    SEARCH => "search",
    GIT => "git",
    BROWSER => "browser",
    PLUS => "plus",
    CLOSE => "close",
    MINUS => "minus",
    MAXIMISE => "maximise",
    PAUSE => "pause",
    STOP => "stop",
    CHECK => "check",
    PENCIL => "pencil",
    STEPS => "steps",
    TERMINAL => "terminal",
    ARROW_UP => "arrow-up",
    ARROW_DOWN => "arrow-down",
    REFRESH => "refresh",
    OPEN_EXTERNAL => "open-external",
    CHEVRON_RIGHT => "chevron-right",
    FOLDER => "folder",
    SPECS => "specs",
    PLANNER => "planner",
    ARTIFACTS => "artifacts",
    TESTS => "tests",
    DOCS => "docs",
    EVIDENCE => "evidence",
    BRAIN => "brain",
    MOON => "moon",
    MORE => "more",
    SETTINGS => "settings",
    BACK => "back",
    FORWARD => "forward",
    RELOAD => "reload",
    FORK => "fork",
    ACTION => "action",
    PROJECT => "project",
    LOCK => "lock",
    PIN => "pin",
    PANEL_RIGHT => "panel-right",
    PANEL_RIGHT_OPEN => "panel-right-open",
    DEVTOOLS => "devtools",
    ACTIVITY => "activity",
    DEVICE => "device",
    HALT => "halt",
    MERGE => "merge",
    GENERAL => "general",
    APPEARANCE => "appearance",
    ENGINES => "engines",
    AGENTS => "agents",
    SKILLS => "skills",
    WARNING => "warning",
    TOOLS => "tools",
    SHIELD => "shield",
    STORAGE => "storage",
    BOLT => "bolt",
    MEGAPHONE => "megaphone",
    CLOCK => "clock",
}

pub const EXPLORER: Icon = FILES;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LabelGlyph {
    Pause,
    Play,
}

pub fn split_label_glyph(label: &str) -> (Option<LabelGlyph>, &str) {
    if let Some(words) = label.strip_prefix("\u{2016} ") {
        (Some(LabelGlyph::Pause), words)
    } else if let Some(words) = label.strip_prefix("\u{25B6} ") {
        (Some(LabelGlyph::Play), words)
    } else {
        (None, label)
    }
}

pub fn paint_label_glyph(painter: &egui::Painter, glyph: LabelGlyph, rect: Rect, color: Color32) {
    let side = rect.width().min(rect.height());
    let box_ = Rect::from_center_size(rect.center(), egui::vec2(side, side));
    match glyph {
        LabelGlyph::Pause => {
            let bar = side * 0.3;
            for left in [box_.left() + side * 0.1, box_.right() - side * 0.1 - bar] {
                let bar_rect = Rect::from_min_size(
                    egui::pos2(left, box_.top() + side * 0.05),
                    egui::vec2(bar, side * 0.9),
                );
                painter.rect_filled(bar_rect, 0.5, color);
            }
        }
        LabelGlyph::Play => {
            let points = vec![
                egui::pos2(box_.left() + side * 0.15, box_.top() + side * 0.05),
                egui::pos2(box_.right() - side * 0.05, box_.center().y),
                egui::pos2(box_.left() + side * 0.15, box_.bottom() - side * 0.05),
            ];
            painter.add(egui::Shape::convex_polygon(
                points,
                color,
                egui::Stroke::NONE,
            ));
        }
    }
}

pub struct GlyphButtonLook {
    pub font: egui::FontId,
    pub text: Color32,
    pub fill: Color32,
    pub stroke: egui::Stroke,
    pub radius: u8,
    pub min_height: f32,
    pub gap: f32,
    pub enabled: bool,
}

pub fn glyph_button(
    ui: &mut Ui,
    glyph: LabelGlyph,
    words: &str,
    look: &GlyphButtonLook,
) -> egui::Response {
    let galley = ui
        .painter()
        .layout_no_wrap(words.to_owned(), look.font.clone(), look.text);
    let padding = ui.spacing().button_padding;
    let side = (look.font.size * 0.75).round();
    let size = egui::vec2(
        padding.x * 2.0 + side + look.gap + galley.size().x,
        (galley.size().y + padding.y * 2.0).max(look.min_height),
    );
    let sense = if look.enabled {
        egui::Sense::click()
    } else {
        egui::Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(size, sense);
    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        painter.rect(
            rect,
            egui::CornerRadius::same(look.radius),
            look.fill,
            look.stroke,
            egui::StrokeKind::Inside,
        );
        let icon = Rect::from_center_size(
            egui::pos2(rect.left() + padding.x + side / 2.0, rect.center().y),
            egui::vec2(side, side),
        );
        paint_label_glyph(painter, glyph, icon, look.text);
        let top_left = egui::pos2(
            icon.right() + look.gap,
            rect.center().y - galley.size().y / 2.0,
        );
        painter.galley(top_left, galley, look.text);
    }
    response
}
