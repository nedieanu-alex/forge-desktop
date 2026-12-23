//! The merged 44 px frameless title bar.

use std::sync::Arc;

use egui::{
    Color32, CornerRadius, CursorIcon, Frame, Galley, Margin, Panel, Rect, Sense, Stroke,
    StrokeKind, Ui, ViewportCommand, pos2, vec2,
};

use forge_core::ipc_seo::{SiteId, SiteRow};
use forge_core::ui_drive::UiRegion;

use crate::copy;
use crate::drive::{AgentControl, agent_region, view_only};
use crate::icons;
use crate::ide::LayoutMode;
use crate::ide::dev::DevButtonState;
use crate::project_menu;
use crate::settings::kit::{Tone, face, interaction, paint_face};
use crate::shell::AppKind;
use crate::theme::{Theme, font_medium, font_regular, font_semibold};

pub const SEARCH_PLACEHOLDER: &str = "Search files, run...";
const SEG_LABELS: [&str; 3] = ["Code", "SEO", "Automations"];
const MODE_LABELS: [&str; 2] = ["Agentic", "IDE"];
const LOGO: f32 = 20.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Fold {
    status: bool,
    dev: bool,
    new_task: bool,
    branch: bool,
    apps: bool,
}

const FOLD_STEPS: usize = 5;

impl Fold {
    fn at(step: usize) -> Self {
        Fold {
            status: step >= 1,
            dev: step >= 2,
            new_task: step >= 3,
            branch: step >= 4,
            apps: step >= 5,
        }
    }
}

pub fn agent_count_label(count: usize) -> String {
    if count == 1 {
        "1 agent running".to_owned()
    } else {
        format!("{count} agents running")
    }
}

pub struct TitleBarInput<'a> {
    pub app: &'a mut AppKind,
    pub project_name: Option<&'a str>,
    pub recent_projects: &'a [crate::project_menu::RecentProject],
    pub branch: Option<&'a str>,
    pub agents_running: usize,
    pub mode: &'a mut LayoutMode,
    pub dev_state: DevButtonState,
    pub browser_open: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct ArtifactsNav<'a> {
    pub title: &'a str,
    pub live: bool,
    pub playing: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct SeoNav<'a> {
    pub sites: &'a [SiteRow],
    pub open: Option<SiteId>,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct RightPanelNav {
    pub open: bool,
    pub off: Option<&'static str>,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct TitleNav<'a> {
    pub right_panel: RightPanelNav,
    pub planner_open: bool,
    pub artifacts: Option<ArtifactsNav<'a>>,
    pub seo: Option<SeoNav<'a>>,
}

#[derive(Clone, Copy, Debug)]
pub struct TitleBarOutput {
    pub rect: Rect,
    pub logo: Rect,
    pub logo_clicked: bool,
    pub tab_clicked: bool,
    pub app_rects: [Rect; 3],
    pub project_button: Rect,
    pub branch_chip: Rect,
    pub mode_rects: [Rect; 2],
    pub search: Rect,
    pub search_clicked: bool,
    pub agents_chip: Rect,
    pub browser: Rect,
    pub browser_clicked: bool,
    pub right_panel: Rect,
    pub right_panel_clicked: bool,
    pub branch_clicked: bool,
    pub dev_button: Rect,
    pub dev_clicked: bool,
    pub new_task: Rect,
    pub new_task_clicked: bool,
    pub artifact_play_clicked: bool,
    pub artifact_export_clicked: bool,
    pub seo_site: Rect,
    pub seo_pick: Option<SiteId>,
    pub seo_deep: Rect,
    pub seo_deep_clicked: bool,
    pub seo_run: Rect,
    pub seo_run_clicked: bool,
    pub window_buttons: [Rect; 3],
    /// Rects of enabled controls. Hit-test code treats every other part of the bar as drag space.
    pub control_rects: [Rect; 16],
}

fn app_icon(kind: AppKind) -> icons::Icon {
    match kind {
        AppKind::Code => icons::CODE,
        AppKind::Seo => icons::SEO,
        AppKind::Automations => icons::AUTOMATIONS,
    }
}

fn app_agent_id(kind: AppKind) -> &'static str {
    match kind {
        AppKind::Code => "title.app.code",
        AppKind::Seo => "title.app.seo",
        AppKind::Automations => "title.app.automations",
    }
}

/// Longest project and branch names, as a share of the bar; longer ones end in an ellipsis.
const PROJECT_SHARE: f32 = 0.14;
const BRANCH_SHARE: f32 = 0.09;

fn text(ui: &Ui, s: &str, font: egui::FontId, color: Color32) -> Arc<Galley> {
    ui.painter().layout_no_wrap(s.to_owned(), font, color)
}

fn fit_text(ui: &Ui, s: &str, font: egui::FontId, color: Color32, max_width: f32) -> Arc<Galley> {
    let full = text(ui, s, font.clone(), color);
    if full.size().x <= max_width {
        return full;
    }
    let ellipsis = text(ui, "…", font.clone(), color);
    if ellipsis.size().x > max_width {
        return text(ui, "", font, color);
    }
    let mut best = "";
    for (index, ch) in s.char_indices() {
        let end = index + ch.len_utf8();
        let candidate = &s[..end];
        let width = text(ui, candidate, font.clone(), color).size().x + ellipsis.size().x;
        if width <= max_width {
            best = candidate;
        } else {
            break;
        }
    }
    text(ui, &format!("{best}…"), font, color)
}

fn galley_at(ui: &Ui, rect: Rect, x: f32, g: Arc<Galley>, color: Color32) {
    let y = rect.center().y - g.size().y / 2.0;
    ui.painter().galley(pos2(x, y), g, color);
}

fn seg_item_widths(ui: &Ui, theme: &Theme, labels: &[String], icons_only: bool) -> Vec<f32> {
    labels
        .iter()
        .map(|label| {
            if icons_only {
                2.0 * theme.space.s10 + theme.sizes.icon_inline
            } else {
                text(ui, label, font_medium(theme.text.button), theme.colors.text)
                    .size()
                    .x
                    + 2.0 * (theme.space.s10 + 1.0)
            }
        })
        .collect()
}

fn seg_width(theme: &Theme, widths: &[f32]) -> f32 {
    widths.iter().sum::<f32>()
        + theme.space.s2 * widths.len().saturating_sub(1) as f32
        + 2.0 * theme.sizes.seg_pad
}

fn seg_outer(theme: &Theme, x: f32, center_y: f32, width: f32) -> Rect {
    let height = theme.sizes.seg_item + 2.0 * theme.sizes.seg_pad;
    Rect::from_min_size(pos2(x, center_y - height / 2.0), vec2(width, height))
}

fn paint_seg_track(ui: &Ui, theme: &Theme, outer: Rect) {
    ui.painter().rect_filled(
        outer,
        CornerRadius::same(theme.radii.r10),
        theme.colors.panel,
    );
}

fn seg_cell(theme: &Theme, outer: Rect, x: f32, width: f32) -> Rect {
    Rect::from_min_size(
        pos2(x, outer.top() + theme.sizes.seg_pad),
        vec2(width, theme.sizes.seg_item),
    )
}

fn paint_seg_cell(ui: &Ui, theme: &Theme, cell: Rect, active: bool, hovered: bool) -> Color32 {
    let c = theme.colors;
    if active {
        ui.painter()
            .rect_filled(cell, CornerRadius::same(theme.radii.r7), c.selected);
        c.text
    } else if hovered {
        ui.painter()
            .rect_filled(cell, CornerRadius::same(theme.radii.r7), c.hover);
        c.text
    } else {
        c.text_muted
    }
}

fn app_labels() -> Vec<String> {
    SEG_LABELS.iter().map(|label| (*label).to_owned()).collect()
}

fn apps_width(ui: &Ui, theme: &Theme, labels: bool) -> f32 {
    seg_width(theme, &seg_item_widths(ui, theme, &app_labels(), !labels))
}

fn segmented_apps(
    ui: &mut Ui,
    x: f32,
    center_y: f32,
    theme: &Theme,
    app: &mut AppKind,
    labels: bool,
) -> ([Rect; 3], f32, bool) {
    let widths = seg_item_widths(ui, theme, &app_labels(), !labels);
    let outer_w = seg_width(theme, &widths);
    let outer = seg_outer(theme, x, center_y, outer_w);
    paint_seg_track(ui, theme, outer);
    let mut rects = [Rect::NOTHING; 3];
    let mut clicked = false;
    let mut x = outer.left() + theme.sizes.seg_pad;
    for (i, kind) in AppKind::ALL.into_iter().enumerate() {
        let rect = seg_cell(theme, outer, x, widths[i]);
        x += widths[i] + theme.space.s2;
        rects[i] = rect;
        let response = ui.interact(rect, ui.scope_id().with(("app_switch", i)), Sense::click());
        if response.clicked() {
            *app = kind;
            clicked = true;
        }
        if response.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
        let active = *app == kind;
        AgentControl::switch(app_agent_id(kind), kind.label())
            .selected(active)
            .attach(ui, &response);
        let fg = paint_seg_cell(ui, theme, rect, active, response.hovered());
        if labels {
            let g = text(ui, kind.label(), font_medium(theme.text.button), fg);
            galley_at(ui, rect, rect.center().x - g.size().x / 2.0, g, fg);
        } else {
            let side = theme.sizes.icon_inline;
            app_icon(kind).paint(
                ui,
                Rect::from_center_size(rect.center(), vec2(side, side)),
                fg,
            );
            response.on_hover_text(kind.label());
        }
    }
    (rects, outer_w, clicked)
}

struct ProjectMeasure {
    others: crate::project_activity::ProjectBadge,
    dot: Option<Color32>,
    dot_w: f32,
    galley: Arc<Galley>,
    width: f32,
}

fn project_measure(
    ui: &Ui,
    theme: &Theme,
    label: &str,
    recent: &[project_menu::RecentProject],
) -> ProjectMeasure {
    let c = theme.colors;
    let gap = theme.space.s6;
    let others = crate::project_activity::ProjectBadge::strongest(
        recent.iter().filter(|row| !row.active).map(|row| row.badge),
    );
    let dot = others.color(&c);
    let max = ui.ctx().content_rect().width() * PROJECT_SHARE;
    let galley = fit_text(ui, label, font_semibold(theme.text.card_title), c.text, max);
    let dot_w = dot.map_or(0.0, |_| theme.sizes.chip_dot + gap);
    let width = 2.0 * theme.space.s8 + dot_w + galley.size().x + gap + theme.sizes.icon_inline;
    ProjectMeasure {
        others,
        dot,
        dot_w,
        galley,
        width,
    }
}

fn project_button_ui(
    ui: &mut Ui,
    x: f32,
    center_y: f32,
    theme: &Theme,
    project: Option<&str>,
    recent: &[project_menu::RecentProject],
) -> (Rect, f32) {
    let c = theme.colors;
    let pad_x = theme.space.s8;
    let gap = theme.space.s6;
    let label = project.unwrap_or(copy::PROJECT_NONE);
    let ProjectMeasure {
        others,
        dot,
        dot_w,
        galley: g,
        width,
    } = project_measure(ui, theme, label, recent);
    let rect = Rect::from_min_size(
        pos2(x, center_y - item_height(theme) / 2.0),
        vec2(width, item_height(theme)),
    );
    let response = ui.interact(rect, ui.scope_id().with("project_button"), Sense::click());
    let described = if others.is_some() {
        format!("{label}, another project: {}", others.word())
    } else {
        label.to_owned()
    };
    AgentControl::button("title.project", &described).attach(ui, &response);
    if g.text() != label {
        response.clone().on_hover_text(label);
    }
    if response.hovered() || project_menu::is_open(&response) {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(theme.radii.r8), c.hover);
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    if let Some(color) = dot {
        ui.painter().circle_filled(
            pos2(
                rect.left() + pad_x + theme.sizes.chip_dot / 2.0,
                rect.center().y,
            ),
            theme.sizes.chip_dot / 2.0,
            color,
        );
    }
    let text_left = rect.left() + pad_x + dot_w;
    let text_right = text_left + g.size().x;
    galley_at(ui, rect, text_left, g, c.text);
    let chevron = Rect::from_center_size(
        pos2(
            text_right + gap + theme.sizes.icon_inline / 2.0,
            rect.center().y,
        ),
        vec2(theme.sizes.icon_inline, theme.sizes.icon_inline),
    );
    icons::CHEVRON_DOWN.paint(ui, chevron, c.text);
    project_menu::show(&response, theme, recent);
    (rect, width)
}

fn seo_site_label(seo: SeoNav<'_>) -> String {
    seo.open
        .and_then(|open| seo.sites.iter().find(|row| row.id == open))
        .map_or(copy::SEO_NO_SITE.to_owned(), |row| {
            crate::seo::clean(&row.name, crate::seo::NAME_CAP)
        })
}

fn seo_site_width(ui: &Ui, theme: &Theme, label: &str) -> f32 {
    let g = text(
        ui,
        label,
        font_semibold(theme.text.card_title),
        theme.colors.text,
    );
    2.0 * theme.space.s8 + g.size().x + theme.space.s6 + theme.sizes.icon_inline
}

fn seo_site_button(
    ui: &mut Ui,
    x: f32,
    center_y: f32,
    theme: &Theme,
    seo: SeoNav<'_>,
) -> (Rect, f32, Option<SiteId>) {
    let c = theme.colors;
    let pad_x = theme.space.s8;
    let gap = theme.space.s6;
    let label = seo_site_label(seo);
    let g = text(ui, &label, font_semibold(theme.text.card_title), c.text);
    let width = seo_site_width(ui, theme, &label);
    let rect = Rect::from_min_size(
        pos2(x, center_y - item_height(theme) / 2.0),
        vec2(width, item_height(theme)),
    );
    let response = ui.interact(rect, ui.scope_id().with("seo_site_button"), Sense::click());
    AgentControl::button("title.seo.site", label.as_str()).attach(ui, &response);
    if response.hovered() || project_menu::is_open(&response) {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(theme.radii.r8), c.hover);
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    let text_right = rect.left() + pad_x + g.size().x;
    galley_at(ui, rect, rect.left() + pad_x, g, c.text);
    let chevron = Rect::from_center_size(
        pos2(
            text_right + gap + theme.sizes.icon_inline / 2.0,
            rect.center().y,
        ),
        vec2(theme.sizes.icon_inline, theme.sizes.icon_inline),
    );
    icons::CHEVRON_DOWN.paint(ui, chevron, c.text);
    let pick = crate::seo::sites::picker_menu(&response, theme, seo.sites, seo.open);
    (rect, width, pick)
}

fn seo_chip_width(ui: &Ui, theme: &Theme) -> f32 {
    text(
        ui,
        copy::SEO_WORKSPACE,
        font_regular(theme.text.dense),
        theme.colors.text_2,
    )
    .size()
    .x + theme.space.s16
}

fn seo_chip(ui: &mut Ui, theme: &Theme, right: f32, center_y: f32) -> f32 {
    let c = theme.colors;
    let g = text(
        ui,
        copy::SEO_WORKSPACE,
        font_regular(theme.text.dense),
        c.text_2,
    );
    let width = g.size().x + theme.space.s16;
    let rect = Rect::from_min_size(
        pos2(right - width, center_y - item_height(theme) / 2.0),
        vec2(width, item_height(theme)),
    );
    ui.painter().rect(
        rect,
        CornerRadius::same(theme.radii.r6),
        c.surface,
        Stroke::new(1.0, c.border_strong),
        StrokeKind::Inside,
    );
    galley_at(ui, rect, rect.left() + theme.space.s8, g, c.text_2);
    width
}

fn branch_galley(ui: &Ui, theme: &Theme, label: &str) -> Arc<Galley> {
    let max = ui.ctx().content_rect().width() * BRANCH_SHARE;
    fit_text(
        ui,
        label,
        font_regular(theme.text.button),
        theme.colors.text_2,
        max,
    )
}

fn branch_width(ui: &Ui, theme: &Theme, label: &str, folded: bool) -> f32 {
    let name = if folded {
        0.0
    } else {
        theme.space.s6 + branch_galley(ui, theme, label).size().x
    };
    2.0 * theme.space.s8 + theme.sizes.icon_inline + name
}

fn branch_chip(
    ui: &mut Ui,
    x: f32,
    center_y: f32,
    theme: &Theme,
    label: &str,
    folded: bool,
) -> (Rect, f32, bool) {
    let c = theme.colors;
    let pad = theme.space.s8;
    let g = branch_galley(ui, theme, label);
    let width = branch_width(ui, theme, label, folded);
    let rect = Rect::from_min_size(
        pos2(x, center_y - item_height(theme) / 2.0),
        vec2(width, item_height(theme)),
    );
    let response = ui.interact(rect, ui.scope_id().with("branch_chip"), Sense::click());
    AgentControl::button("title.branch", label.trim()).attach(ui, &response);
    if folded || g.text() != label {
        response.clone().on_hover_text(label.trim());
    }
    if response.hovered() {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(theme.radii.r8), c.hover);
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    let side = theme.sizes.icon_inline;
    let icon_rect = Rect::from_min_size(
        pos2(rect.left() + pad, rect.center().y - side / 2.0),
        vec2(side, side),
    );
    icons::GIT.paint(ui, icon_rect, c.text_2);
    if !folded {
        galley_at(ui, rect, icon_rect.right() + theme.space.s6, g, c.text_2);
    }
    (rect, width, response.clicked())
}

fn mode_labels() -> Vec<String> {
    MODE_LABELS
        .iter()
        .map(|label| (*label).to_owned())
        .collect()
}

fn mode_width(ui: &Ui, theme: &Theme) -> f32 {
    seg_width(theme, &seg_item_widths(ui, theme, &mode_labels(), false))
}

fn mode_switch(
    ui: &mut Ui,
    x: f32,
    center_y: f32,
    theme: &Theme,
    mode: &mut LayoutMode,
) -> ([Rect; 2], f32, bool) {
    let widths = seg_item_widths(ui, theme, &mode_labels(), false);
    let outer_w = seg_width(theme, &widths);
    let outer = seg_outer(theme, x, center_y, outer_w);
    paint_seg_track(ui, theme, outer);
    let mut rects = [Rect::NOTHING; 2];
    let mut clicked = false;
    let mut x = outer.left() + theme.sizes.seg_pad;
    for i in 0..2 {
        let rect = seg_cell(theme, outer, x, widths[i]);
        x += widths[i] + theme.space.s2;
        rects[i] = rect;
        let item_mode = if i == 0 {
            LayoutMode::Agentic
        } else {
            LayoutMode::Ide
        };
        let active = item_mode == *mode;
        let response = ui.interact(rect, ui.scope_id().with(("layout-mode", i)), Sense::click());
        AgentControl::tab(
            if i == 0 {
                "title.mode.agentic"
            } else {
                "title.mode.ide"
            },
            MODE_LABELS[i],
        )
        .selected(active)
        .attach(ui, &response);
        let fg = paint_seg_cell(ui, theme, rect, active, response.hovered());
        if response.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
        if response.clicked() {
            *mode = item_mode;
            clicked = true;
        }
        let g = text(ui, MODE_LABELS[i], font_medium(theme.text.button), fg);
        galley_at(ui, rect, rect.center().x - g.size().x / 2.0, g, fg);
    }
    (rects, outer_w, clicked)
}

struct BarButton<'a> {
    id: &'a str,
    label: &'a str,
    primary: bool,
    off: Option<&'a str>,
    protected: bool,
    action: Option<&'static str>,
}

fn bar_button(
    ui: &mut Ui,
    theme: &Theme,
    right: &mut f32,
    center_y: f32,
    spec: BarButton<'_>,
) -> egui::Response {
    let c = theme.colors;
    let measure = text(ui, spec.label, font_medium(theme.text.small), c.text);
    let width = measure.size().x + 2.0 * theme.space.s12;
    *right -= width;
    let rect = Rect::from_min_size(
        pos2(*right, center_y - item_height(theme) / 2.0),
        vec2(width, item_height(theme)),
    );
    let response = ui.interact(
        rect,
        ui.scope_id().with(spec.id),
        if spec.off.is_none() {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    let tone = if spec.primary {
        Tone::Primary
    } else {
        Tone::Plain
    };
    let state = spec.off.is_none().then(|| interaction(&response));
    let look = face(theme, tone, state);
    paint_face(ui.painter(), theme, rect, look);
    let ink = look.ink;
    let galley = text(ui, spec.label, font_medium(theme.text.small), ink);
    galley_at(ui, rect, rect.left() + theme.space.s12, galley, ink);
    let mut control = AgentControl::button(spec.id, spec.label);
    if let Some(reason) = spec.off {
        control = control.disabled(reason);
        response.clone().on_hover_text(reason);
    }
    if spec.protected {
        control = control.protected();
    }
    if let Some(action) = spec.action {
        control = control.action(action);
    }
    control.attach(ui, &response);
    if spec.off.is_none() && response.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    *right -= theme.space.s6;
    response
}

fn play_label(nav: ArtifactsNav<'_>) -> &'static str {
    if nav.playing {
        "\u{25a0} Stop prototype"
    } else {
        "\u{25b6} Play prototype"
    }
}

fn bar_button_width(ui: &Ui, theme: &Theme, label: &str) -> f32 {
    text(ui, label, font_medium(theme.text.small), theme.colors.text)
        .size()
        .x
        + 2.0 * theme.space.s12
        + theme.space.s6
}

fn artifacts_width(ui: &Ui, theme: &Theme, nav: ArtifactsNav<'_>, fold: Fold) -> f32 {
    let c = theme.colors;
    let mut width = bar_button_width(ui, theme, "Export")
        + bar_button_width(ui, theme, "Share")
        + bar_button_width(ui, theme, play_label(nav))
        + theme.space.s2;
    if fold.status {
        return width;
    }
    if nav.live {
        let live = text(
            ui,
            "\u{25cf} LIVE",
            font_semibold(theme.text.chip),
            c.live_text,
        );
        width += live.size().x + 2.0 * theme.space.s10 + theme.space.s8;
    }
    let label = format!("{} \u{b7} design canvas", nav.title);
    let chip = text(ui, &label, font_regular(theme.text.dense), c.text_2);
    width + chip.size().x + theme.space.s16 + theme.space.s8
}

fn artifacts_group(
    ui: &mut Ui,
    theme: &Theme,
    right: &mut f32,
    center_y: f32,
    nav: ArtifactsNav<'_>,
    fold: Fold,
    out: &mut TitleBarOutput,
) {
    let c = theme.colors;
    let export = bar_button(
        ui,
        theme,
        right,
        center_y,
        BarButton {
            id: "title.artifacts.export",
            label: "Export",
            primary: true,
            off: None,
            protected: false,
            action: None,
        },
    );
    out.artifact_export_clicked = export.clicked();
    bar_button(
        ui,
        theme,
        right,
        center_y,
        BarButton {
            id: "title.artifacts.share",
            label: "Share",
            primary: false,
            off: Some(crate::artifacts::SHARE_OFF),
            protected: false,
            action: None,
        },
    );
    let play_label = play_label(nav);
    let play = bar_button(
        ui,
        theme,
        right,
        center_y,
        BarButton {
            id: "title.artifacts.play",
            label: play_label,
            primary: false,
            off: None,
            protected: false,
            action: None,
        },
    );
    out.artifact_play_clicked = play.clicked();
    *right -= theme.space.s2;
    if fold.status {
        return;
    }
    if nav.live {
        let galley = text(
            ui,
            "\u{25cf} LIVE",
            font_semibold(theme.text.chip),
            c.live_text,
        );
        let width = galley.size().x + 2.0 * theme.space.s10;
        *right -= width;
        let rect = Rect::from_min_size(
            pos2(*right, center_y - item_height(theme) / 2.0),
            vec2(width, item_height(theme)),
        );
        ui.painter()
            .rect_filled(rect, CornerRadius::same(theme.radii.r6), c.live_bg);
        galley_at(ui, rect, rect.left() + theme.space.s10, galley, c.live_text);
        let response = ui.interact(rect, ui.scope_id().with("artifacts-live"), Sense::hover());
        AgentControl::button("title.artifacts.live", "LIVE")
            .disabled("status only, nothing to click")
            .attach(ui, &response);
        *right -= theme.space.s8;
    }
    let label = format!("{} \u{b7} design canvas", nav.title);
    let galley = text(ui, &label, font_regular(theme.text.dense), c.text_2);
    let width = galley.size().x + theme.space.s16;
    *right -= width;
    let rect = Rect::from_min_size(
        pos2(*right, center_y - item_height(theme) / 2.0),
        vec2(width, item_height(theme)),
    );
    ui.painter().rect(
        rect,
        CornerRadius::same(theme.radii.r6),
        c.surface,
        Stroke::new(1.0, c.border_strong),
        StrokeKind::Inside,
    );
    galley_at(ui, rect, rect.left() + theme.space.s8, galley, c.text_2);
    let response = ui.interact(rect, ui.scope_id().with("artifacts-chip"), Sense::hover());
    AgentControl::button("title.artifacts.canvas", label.as_str())
        .disabled("status only, nothing to click")
        .attach(ui, &response);
    *right -= theme.space.s8;
}

fn item_height(theme: &Theme) -> f32 {
    theme.sizes.seg_item + 2.0 * theme.sizes.seg_pad
}

fn bar_start(theme: &Theme) -> f32 {
    #[cfg(target_os = "macos")]
    {
        let _ = theme;
        78.0
    }
    #[cfg(not(target_os = "macos"))]
    {
        theme.space.s14
    }
}

fn dev_width(ui: &Ui, theme: &Theme, label: &str, folded: bool) -> f32 {
    if folded {
        return item_height(theme);
    }
    let words = text(
        ui,
        label,
        font_regular(theme.text.meta),
        theme.colors.text_2,
    );
    words.size().x + theme.sizes.chip_dot_small + theme.space.s6 + 2.0 * theme.space.s8
}

fn new_task_width(ui: &Ui, theme: &Theme, folded: bool) -> f32 {
    if folded {
        return item_height(theme);
    }
    text(
        ui,
        NEW_TASK,
        font_medium(theme.text.button),
        theme.colors.text,
    )
    .size()
    .x + 2.0 * theme.space.s12
}

const NEW_TASK: &str = "+ New task";

fn agents_pill_width(ui: &Ui, theme: &Theme, running: usize) -> f32 {
    crate::kit::Pill::new(&agent_count_label(running))
        .dot(crate::kit::StateDot::Running)
        .width(ui, theme)
}

fn browser_button_width(theme: &Theme) -> f32 {
    2.0 * theme.space.s10 + theme.sizes.icon_inline
}

fn left_end(
    ui: &Ui,
    theme: &Theme,
    input: &TitleBarInput<'_>,
    nav: &TitleNav<'_>,
    fold: Fold,
) -> f32 {
    let gap = theme.space.s10;
    let mut x = bar_start(theme) + LOGO + gap;
    x += apps_width(ui, theme, !fold.apps) + gap;
    if let (AppKind::Seo, Some(seo)) = (*input.app, nav.seo) {
        return x + seo_site_width(ui, theme, &seo_site_label(seo)) + gap;
    }
    let label = input.project_name.unwrap_or(copy::PROJECT_NONE);
    x += project_measure(ui, theme, label, input.recent_projects).width + gap;
    if *input.app == AppKind::Code {
        if let Some(branch) = input.branch {
            x += branch_width(ui, theme, branch, fold.branch) + gap;
        }
        x += mode_width(ui, theme) + gap;
    }
    x
}

fn right_width(
    ui: &Ui,
    theme: &Theme,
    input: &TitleBarInput<'_>,
    nav: &TitleNav<'_>,
    fold: Fold,
) -> f32 {
    let s = theme.space;
    let mut width = OWN_WINDOW_BUTTONS as f32 * theme.sizes.title_bar
        + 2.0 * (browser_button_width(theme) + s.s8);
    if input.agents_running > 0 && !fold.status {
        width += agents_pill_width(ui, theme, input.agents_running) + s.s8;
    }
    if *input.mode == LayoutMode::Ide && *input.app == AppKind::Code {
        width += dev_width(ui, theme, input.dev_state.label(), fold.dev) + s.s8;
    }
    if nav.planner_open {
        width += new_task_width(ui, theme, fold.new_task) + s.s8;
    }
    if let Some(artifacts) = nav.artifacts {
        width += artifacts_width(ui, theme, artifacts, fold);
    }
    if nav.seo.is_some() && *input.app == AppKind::Seo {
        width += bar_button_width(ui, theme, crate::seo::deep::DEEP_AUDIT)
            + bar_button_width(ui, theme, crate::seo::deep::QUICK_AUDIT);
        if !fold.status {
            width += seo_chip_width(ui, theme) + s.s8;
        }
    }
    width
}

fn fold_for(
    ui: &Ui,
    theme: &Theme,
    input: &TitleBarInput<'_>,
    nav: &TitleNav<'_>,
    bar_width: f32,
) -> Fold {
    (0..=FOLD_STEPS)
        .map(Fold::at)
        .find(|fold| {
            left_end(ui, theme, input, nav, *fold)
                + theme.space.s8
                + right_width(ui, theme, input, nav, *fold)
                <= bar_width
        })
        .unwrap_or_else(|| Fold::at(FOLD_STEPS))
}

pub fn title_bar(ui: &mut Ui, theme: &Theme, input: &mut TitleBarInput<'_>) -> TitleBarOutput {
    title_bar_nav(ui, theme, input, TitleNav::default())
}

const OWN_WINDOW_BUTTONS: usize = if cfg!(target_os = "macos") { 0 } else { 3 };

fn window_buttons(
    ui: &mut Ui,
    theme: &Theme,
    bar: Rect,
    maximized: bool,
    out: &mut TitleBarOutput,
) -> f32 {
    let c = theme.colors;
    let mut right = bar.right();
    for kind in (0..OWN_WINDOW_BUTTONS).rev() {
        right -= theme.sizes.title_bar;
        let rect = Rect::from_min_size(
            pos2(right, bar.top()),
            vec2(theme.sizes.title_bar, bar.height()),
        );
        out.window_buttons[kind] = rect;
        let response = ui.interact(
            rect,
            ui.scope_id().with(("window_button", kind)),
            Sense::click(),
        );
        let (window_id, window_label) = match kind {
            0 => ("title.window.min", "Minimise"),
            1 if maximized => ("title.window.max", "Restore"),
            1 => ("title.window.max", "Maximise"),
            _ => ("title.window.close", "Close"),
        };
        AgentControl::button(window_id, window_label)
            .protected()
            .attach(ui, &response);
        let glyph = match kind {
            0 => icons::MINUS,
            1 => icons::MAXIMISE,
            _ => icons::CLOSE,
        };
        let side = theme.sizes.icon_inline;
        let glyph_rect = Rect::from_center_size(rect.center(), vec2(side, side));
        if response.hovered() {
            let (fill, tint) = if kind == 2 {
                (c.error, c.primary_text)
            } else {
                (c.hover, c.text)
            };
            ui.painter().rect_filled(rect, CornerRadius::ZERO, fill);
            glyph.paint(ui, glyph_rect, tint);
        } else {
            glyph.paint(ui, glyph_rect, c.text_muted);
        }
        if response.clicked() {
            match kind {
                0 => ui.ctx().send_viewport_cmd(ViewportCommand::Minimized(true)),
                1 => ui
                    .ctx()
                    .send_viewport_cmd(ViewportCommand::Maximized(!maximized)),
                _ => ui.ctx().send_viewport_cmd(ViewportCommand::Close),
            }
        }
    }
    right
}

fn browser_button(
    ui: &mut Ui,
    theme: &Theme,
    right: &mut f32,
    center_y: f32,
    open: bool,
    out: &mut TitleBarOutput,
) {
    let c = theme.colors;
    let width = browser_button_width(theme);
    *right -= width;
    out.browser = Rect::from_min_size(
        pos2(*right, center_y - item_height(theme) / 2.0),
        vec2(width, item_height(theme)),
    );
    let response = ui.interact(
        out.browser,
        ui.scope_id().with("browser-button"),
        Sense::click(),
    );
    let fill = if open {
        c.selected
    } else if response.hovered() {
        c.hover
    } else {
        c.panel
    };
    let fill = if response.hovered() || response.is_pointer_button_down_on() {
        toggle_fill(theme, &response, open, true)
    } else {
        fill
    };
    ui.painter()
        .rect_filled(out.browser, CornerRadius::same(theme.radii.r14), fill);
    let side = theme.sizes.icon_inline;
    icons::BROWSER.paint(
        ui,
        Rect::from_center_size(out.browser.center(), vec2(side, side)),
        c.text_2,
    );
    if response.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    AgentControl::button("title.browser", "Browser")
        .selected(open)
        .attach(ui, &response);
    response.clone().on_hover_text("Browser");
    out.browser_clicked = response.clicked();
    *right -= theme.space.s8;
}

fn right_panel_button(
    ui: &mut Ui,
    theme: &Theme,
    right: &mut f32,
    center_y: f32,
    nav: RightPanelNav,
    out: &mut TitleBarOutput,
) {
    let c = theme.colors;
    let width = browser_button_width(theme);
    *right -= width;
    out.right_panel = Rect::from_min_size(
        pos2(*right, center_y - item_height(theme) / 2.0),
        vec2(width, item_height(theme)),
    );
    let enabled = nav.off.is_none();
    let response = ui.interact(
        out.right_panel,
        ui.scope_id().with("right-panel-button"),
        if enabled {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    let open = nav.open && enabled;
    let fill = toggle_fill(theme, &response, open, enabled);
    ui.painter()
        .rect_filled(out.right_panel, CornerRadius::same(theme.radii.r14), fill);
    let side = theme.sizes.icon_inline;
    let (icon, tint) = match (enabled, open) {
        (false, _) => (icons::PANEL_RIGHT, c.text_disabled),
        (true, true) => (icons::PANEL_RIGHT_OPEN, c.text),
        (true, false) => (icons::PANEL_RIGHT, c.text_2),
    };
    icon.paint(
        ui,
        Rect::from_center_size(out.right_panel.center(), vec2(side, side)),
        tint,
    );
    let tip = match (nav.off, open) {
        (Some(reason), _) => reason,
        (None, true) => copy::RIGHT_PANEL_HIDE,
        (None, false) => copy::RIGHT_PANEL_SHOW,
    };
    let mut control =
        AgentControl::button("title.right_panel", copy::RIGHT_PANEL_LABEL).selected(open);
    if let Some(reason) = nav.off {
        control = control.disabled(reason);
    }
    control.attach(ui, &response);
    response.clone().on_hover_text(tip);
    if enabled && response.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    out.right_panel_clicked = response.clicked();
    *right -= theme.space.s8;
}

fn toggle_fill(theme: &Theme, response: &egui::Response, open: bool, enabled: bool) -> Color32 {
    let c = theme.colors;
    let hot = enabled && response.hovered();
    match (open, hot) {
        _ if enabled && response.is_pointer_button_down_on() => {
            if open {
                c.hover
            } else {
                c.selected
            }
        }
        (true, true) => c.selected.lerp_to_gamma(c.text, 0.08),
        (true, false) => c.selected,
        (false, true) => c.hover,
        (false, false) => c.panel,
    }
}

fn agents_pill(
    ui: &mut Ui,
    theme: &Theme,
    right: &mut f32,
    center_y: f32,
    running: usize,
    out: &mut TitleBarOutput,
) {
    let label = agent_count_label(running);
    let pill = crate::kit::Pill::new(&label).dot(crate::kit::StateDot::Running);
    let width = pill.width(ui, theme);
    *right -= width;
    let rect = Rect::from_min_size(
        pos2(*right, center_y - item_height(theme) / 2.0),
        vec2(width, item_height(theme)),
    );
    out.agents_chip = rect;
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(rect));
    let mut sized = *theme;
    sized.sizes.pill = item_height(theme);
    let response = pill.show(&mut child, &sized);
    AgentControl::button("title.agents", label.as_str())
        .disabled("status only, nothing to click")
        .attach(ui, &response);
    *right -= theme.space.s8;
}

fn search_box(ui: &mut Ui, theme: &Theme, rect: Rect, out: &mut TitleBarOutput) {
    let c = theme.colors;
    out.search = rect;
    let response = ui.interact(rect, ui.scope_id().with("search-box"), Sense::click());
    AgentControl::button("title.search", "Search (Ctrl+K)").attach(ui, &response);
    out.search_clicked = response.clicked();
    ui.painter().rect_filled(
        rect,
        CornerRadius::same(theme.radii.r9),
        if response.hovered() { c.hover } else { c.panel },
    );
    if response.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    let side = theme.sizes.icon_inline;
    let icon_rect = Rect::from_min_size(
        pos2(rect.left() + theme.space.s10, rect.center().y - side / 2.0),
        vec2(side, side),
    );
    icons::SEARCH.paint(ui, icon_rect, c.text_muted);
    let key = text(
        ui,
        crate::palette::SHORTCUT_LABEL,
        egui::FontId::monospace(theme.text.meta),
        c.text_muted,
    );
    let show_key = rect.width() >= 200.0;
    let key_room = if show_key {
        key.size().x + 2.0 * theme.space.s10
    } else {
        theme.space.s10
    };
    let label_x = icon_rect.right() + theme.space.s8;
    let label_width = (rect.right() - key_room - label_x).max(0.0);
    let label = fit_text(
        ui,
        SEARCH_PLACEHOLDER,
        font_regular(theme.text.button),
        c.text_muted,
        label_width,
    );
    galley_at(ui, rect, label_x, label, c.text_muted);
    if show_key {
        galley_at(
            ui,
            rect,
            rect.right() - key.size().x - theme.space.s10,
            key,
            c.text_muted,
        );
    }
}

fn dev_button(
    ui: &mut Ui,
    theme: &Theme,
    right: &mut f32,
    center_y: f32,
    state: DevButtonState,
    fold: Fold,
    out: &mut TitleBarOutput,
) {
    let c = theme.colors;
    let label = state.label();
    let galley = text(ui, label, font_regular(theme.text.meta), c.text_2);
    let width = dev_width(ui, theme, label, fold.dev);
    *right -= width;
    let rect = Rect::from_min_size(
        pos2(*right, center_y - item_height(theme) / 2.0),
        vec2(width, item_height(theme)),
    );
    out.dev_button = rect;
    let response = ui.interact(
        rect,
        ui.scope_id().with("dev-server-button"),
        Sense::click(),
    );
    AgentControl::button("title.dev", label).attach(ui, &response);
    if fold.dev {
        response.clone().on_hover_text(label);
    }
    let fill = if response.hovered() { c.hover } else { c.panel };
    ui.painter()
        .rect_filled(rect, CornerRadius::same(theme.radii.r14), fill);
    let colour = match state {
        DevButtonState::Running => c.error,
        DevButtonState::Starting => c.warn,
        DevButtonState::Exited | DevButtonState::Failed => c.warn,
        DevButtonState::Idle => c.ok,
    };
    let dot_x = if fold.dev {
        rect.center().x
    } else {
        rect.left() + theme.space.s8 + theme.sizes.chip_dot_small / 2.0
    };
    ui.painter().circle_filled(
        pos2(dot_x, rect.center().y),
        theme.sizes.chip_dot_small / 2.0,
        colour,
    );
    if !fold.dev {
        galley_at(
            ui,
            rect,
            dot_x + theme.sizes.chip_dot_small / 2.0 + theme.space.s6,
            galley,
            c.text_2,
        );
    }
    if response.clicked() {
        out.dev_clicked = true;
    }
    *right -= theme.space.s8;
}

fn new_task_button(
    ui: &mut Ui,
    theme: &Theme,
    right: &mut f32,
    center_y: f32,
    fold: Fold,
    out: &mut TitleBarOutput,
) {
    let c = theme.colors;
    let font = font_medium(theme.text.button);
    let label = text(ui, if fold.new_task { "+" } else { NEW_TASK }, font, c.text);
    let width = new_task_width(ui, theme, fold.new_task);
    *right -= width;
    out.new_task = Rect::from_min_size(
        pos2(*right, center_y - item_height(theme) / 2.0),
        vec2(width, item_height(theme)),
    );
    let response = ui.interact(
        out.new_task,
        ui.scope_id().with("new-task-button"),
        Sense::click(),
    );
    let look = face(theme, Tone::Plain, Some(interaction(&response)));
    paint_face(ui.painter(), theme, out.new_task, look);
    let label_x = out.new_task.center().x - label.size().x / 2.0;
    galley_at(ui, out.new_task, label_x, label, c.text);
    if response.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    if fold.new_task {
        response.clone().on_hover_text(NEW_TASK);
    }
    out.new_task_clicked = response.clicked();
    AgentControl::button("planner.new_task", "New task").attach(ui, &response);
    *right -= theme.space.s8;
}

pub fn title_bar_nav(
    ui: &mut Ui,
    theme: &Theme,
    input: &mut TitleBarInput<'_>,
    nav: TitleNav<'_>,
) -> TitleBarOutput {
    let c = theme.colors;
    let frame = Frame::new().fill(c.bg).inner_margin(Margin::ZERO);
    let mut out = TitleBarOutput {
        rect: Rect::NOTHING,
        logo: Rect::NOTHING,
        logo_clicked: false,
        tab_clicked: false,
        app_rects: [Rect::NOTHING; 3],
        project_button: Rect::NOTHING,
        branch_chip: Rect::NOTHING,
        mode_rects: [Rect::NOTHING; 2],
        search: Rect::NOTHING,
        search_clicked: false,
        agents_chip: Rect::NOTHING,
        browser: Rect::NOTHING,
        browser_clicked: false,
        right_panel: Rect::NOTHING,
        right_panel_clicked: false,
        branch_clicked: false,
        dev_button: Rect::NOTHING,
        dev_clicked: false,
        new_task: Rect::NOTHING,
        new_task_clicked: false,
        artifact_play_clicked: false,
        artifact_export_clicked: false,
        seo_site: Rect::NOTHING,
        seo_pick: None,
        seo_deep: Rect::NOTHING,
        seo_deep_clicked: false,
        seo_run: Rect::NOTHING,
        seo_run_clicked: false,
        window_buttons: [Rect::NOTHING; 3],
        control_rects: [Rect::NOTHING; 16],
    };
    let maximized = ui.input(|i| i.viewport().maximized.unwrap_or(false));
    Panel::top("forge_title_bar")
        .exact_size(theme.sizes.title_bar)
        .show_separator_line(false)
        .frame(frame)
        .show(ui, |ui| {
            let bar = ui.max_rect();
            out.rect = bar;
            let drag = ui.interact(
                bar,
                ui.scope_id().with("title_bar_drag"),
                Sense::click_and_drag(),
            );
            agent_region(ui, UiRegion::TitleBar);
            view_only(ui, &drag, "Title bar drag area");

            let fold = fold_for(ui, theme, input, &nav, bar.width());
            let gap = theme.space.s10;
            let mut x = bar.left() + bar_start(theme);
            let center_y = bar.center().y;
            let logo_rect = Rect::from_min_size(pos2(x, center_y - LOGO / 2.0), vec2(LOGO, LOGO));
            icons::LOGO.paint(ui, logo_rect, c.text_strong);
            out.logo = logo_rect.expand(theme.space.s4);
            let logo = ui.interact(out.logo, ui.scope_id().with("title.logo"), Sense::CLICK);
            AgentControl::button("title.logo", "Forge").attach(ui, &logo);
            out.logo_clicked = logo.clicked();
            x += LOGO + gap;
            let (apps, used, clicked) =
                segmented_apps(ui, x, center_y, theme, input.app, !fold.apps);
            out.app_rects = apps;
            out.tab_clicked = clicked;
            x += used + gap;
            if let (AppKind::Seo, Some(seo)) = (*input.app, nav.seo) {
                let (rect, used, pick) = seo_site_button(ui, x, center_y, theme, seo);
                out.seo_site = rect;
                out.seo_pick = pick;
                x += used + gap;
            } else {
                let (project, used) = project_button_ui(
                    ui,
                    x,
                    center_y,
                    theme,
                    input.project_name,
                    input.recent_projects,
                );
                out.project_button = project;
                x += used + gap;
                if *input.app == AppKind::Code {
                    if let Some(branch) = input.branch {
                        let (rect, used, clicked) =
                            branch_chip(ui, x, center_y, theme, branch, fold.branch);
                        out.branch_chip = rect;
                        out.branch_clicked = clicked;
                        x += used + gap;
                    }
                    let (modes, used, clicked) = mode_switch(ui, x, center_y, theme, input.mode);
                    out.mode_rects = modes;
                    out.tab_clicked |= clicked;
                    x += used + gap;
                }
            }

            let mut right = window_buttons(ui, theme, bar, maximized, &mut out);
            right -= theme.space.s8;
            right_panel_button(ui, theme, &mut right, center_y, nav.right_panel, &mut out);
            if input.agents_running > 0 && !fold.status {
                agents_pill(
                    ui,
                    theme,
                    &mut right,
                    center_y,
                    input.agents_running,
                    &mut out,
                );
            }
            browser_button(
                ui,
                theme,
                &mut right,
                center_y,
                input.browser_open,
                &mut out,
            );

            if *input.mode == LayoutMode::Ide && *input.app == AppKind::Code {
                dev_button(
                    ui,
                    theme,
                    &mut right,
                    center_y,
                    input.dev_state,
                    fold,
                    &mut out,
                );
            }

            if nav.planner_open {
                new_task_button(ui, theme, &mut right, center_y, fold, &mut out);
            }

            if let Some(artifacts) = nav.artifacts {
                artifacts_group(ui, theme, &mut right, center_y, artifacts, fold, &mut out);
            }

            if nav.seo.is_some() && *input.app == AppKind::Seo {
                let deep = bar_button(
                    ui,
                    theme,
                    &mut right,
                    center_y,
                    BarButton {
                        id: "title.seo.deep",
                        label: crate::seo::deep::DEEP_AUDIT,
                        primary: true,
                        off: None,
                        protected: false,
                        action: None,
                    },
                );
                out.seo_deep = deep.rect;
                out.seo_deep_clicked = deep.clicked();
                let run = bar_button(
                    ui,
                    theme,
                    &mut right,
                    center_y,
                    BarButton {
                        id: "title.seo.audit_all",
                        label: crate::seo::deep::QUICK_AUDIT,
                        primary: false,
                        off: None,
                        protected: false,
                        action: None,
                    },
                );
                out.seo_run = run.rect;
                out.seo_run_clicked = run.clicked();
                if !fold.status {
                    right -= seo_chip(ui, theme, right, center_y) + theme.space.s8;
                }
            }

            let left_edge = x;
            let right_edge = right;
            let available = right_edge - left_edge - theme.space.s18;
            if available >= 120.0 {
                let width = theme.sizes.search_w.min(available);
                let center = (left_edge + right_edge) / 2.0;
                let rect =
                    Rect::from_center_size(pos2(center, center_y), vec2(width, item_height(theme)));
                search_box(ui, theme, rect, &mut out);
            }

            out.control_rects = [
                out.app_rects[0],
                out.app_rects[1],
                out.app_rects[2],
                out.project_button,
                out.branch_chip,
                out.mode_rects[0],
                out.mode_rects[1],
                out.search,
                out.dev_button,
                out.browser,
                out.new_task,
                out.seo_site,
                out.seo_deep,
                out.seo_run,
                out.agents_chip,
                out.right_panel,
            ];
            let on_control = |pos: Option<egui::Pos2>| {
                pos.is_some_and(|pos| {
                    out.control_rects
                        .iter()
                        .chain(out.window_buttons.iter())
                        .any(|rect| rect.contains(pos))
                })
            };
            if drag.drag_started() && !on_control(ui.input(|i| i.pointer.press_origin())) {
                ui.ctx().send_viewport_cmd(ViewportCommand::StartDrag);
            }
            let on_logo = |pos: Option<egui::Pos2>| pos.is_some_and(|pos| out.logo.contains(pos));
            let clicked_at = ui.input(|i| i.pointer.interact_pos());
            if drag.double_clicked() && !on_control(clicked_at) && !on_logo(clicked_at) {
                ui.ctx()
                    .send_viewport_cmd(ViewportCommand::Maximized(!maximized));
            }
        });
    out
}
