use egui::{CornerRadius, Rect, RichText, TextureOptions, Ui};
use forge_core::browser::TabId;

use super::{BrowserAction, BrowserOutput, BrowserPane};
use crate::drive::AgentControl;
use crate::theme::{Theme, font_regular};

pub const WEBVIEW2_DOWNLOAD_URL: &str = "https://developer.microsoft.com/microsoft-edge/webview2/";

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NativePage {
    pub tab: TabId,
    pub rect: Rect,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct StillTimer {
    last_ms: Option<u64>,
}

impl StillTimer {
    pub const GAP_MS: u64 = 1_500;

    pub fn due(&mut self, now_ms: u64, pointer_moving_outside_page: bool) -> bool {
        if !pointer_moving_outside_page {
            return false;
        }
        if self
            .last_ms
            .is_some_and(|last| now_ms.saturating_sub(last) < Self::GAP_MS)
        {
            return false;
        }
        self.last_ms = Some(now_ms);
        true
    }
}

pub fn rect_covered(page: Rect, overlays: &[Rect]) -> bool {
    overlays
        .iter()
        .any(|overlay| overlay.intersect(page).is_positive())
}

pub fn overlay_rects(ctx: &egui::Context) -> Vec<Rect> {
    rects_above(ctx, |order| order != egui::Order::Background)
}

fn rects_above(ctx: &egui::Context, counts: impl Fn(egui::Order) -> bool) -> Vec<Rect> {
    ctx.memory(|memory| {
        memory
            .areas()
            .visible_layer_ids()
            .into_iter()
            .filter(|layer| counts(layer.order))
            .filter_map(|layer| memory.area_rect(layer.id))
            .collect()
    })
}

pub fn overlay_covers(ctx: &egui::Context, page: Rect) -> bool {
    rect_covered(page, &overlay_rects(ctx))
}

pub fn menu_covers(ctx: &egui::Context, page: Rect) -> bool {
    let menus = rects_above(ctx, |order| {
        !matches!(order, egui::Order::Background | egui::Order::Tooltip)
    });
    rect_covered(page, &menus)
}

pub fn pressed_at(input: &egui::InputState) -> Option<egui::Pos2> {
    input
        .pointer
        .any_pressed()
        .then(|| input.pointer.latest_pos())
        .flatten()
}

pub fn show_native_page(
    ui: &mut Ui,
    theme: &Theme,
    pane: &mut BrowserPane,
    out: &mut BrowserOutput,
) {
    let c = theme.colors;
    let rect = ui.max_rect();
    if let Some(problem) = pane.native_problem.clone() {
        show_problem(ui, theme, &problem);
        return;
    }
    let Some(tab) = pane.selected_tab() else {
        ui.centered_and_justified(|ui| {
            ui.label(
                RichText::new("No browser tab")
                    .font(font_regular(theme.text.page_title))
                    .color(c.text_muted),
            );
        });
        return;
    };
    pane.native_page = Some(NativePage { tab: tab.id, rect });
    if pane.native_covered {
        match pane.frames.get(tab.id) {
            Some(frame) => {
                let image = frame.image.clone();
                let texture = pane.textures.entry(tab.id).or_insert_with(|| {
                    ui.ctx().load_texture(
                        format!("browser-tab-{}", tab.id.0),
                        image.clone(),
                        TextureOptions::LINEAR,
                    )
                });
                texture.set(image, TextureOptions::LINEAR);
                ui.painter().image(
                    texture.id(),
                    rect,
                    Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0)),
                    c.text_strong,
                );
            }
            None => {
                ui.painter().rect_filled(rect, CornerRadius::ZERO, c.bone);
            }
        }
        return;
    }
    let (now_ms, moving_outside) = ui.input(|input| {
        let outside = input
            .pointer
            .hover_pos()
            .is_some_and(|pos| !rect.contains(pos));
        (
            (input.time * 1_000.0).max(0.0) as u64,
            outside
                && input
                    .events
                    .iter()
                    .any(|event| matches!(event, egui::Event::PointerMoved(_))),
        )
    });
    if pane.still_timer.due(now_ms, moving_outside) {
        out.actions.push(BrowserAction::Still { tab: tab.id });
    }
}

fn show_problem(ui: &mut Ui, theme: &Theme, problem: &str) {
    let c = theme.colors;
    ui.centered_and_justified(|ui| {
        ui.vertical_centered(|ui| {
            ui.label(
                RichText::new(problem)
                    .font(font_regular(theme.text.base))
                    .color(c.text_2),
            );
            if cfg!(windows) {
                ui.add_space(theme.space.s8);
                let download = ui.hyperlink_to(
                    "Get the WebView2 Runtime from Microsoft",
                    WEBVIEW2_DOWNLOAD_URL,
                );
                AgentControl::link(
                    "browser.webview2.download",
                    "Get the WebView2 Runtime from Microsoft",
                )
                .protected()
                .attach(ui, &download);
            }
        });
    });
}
