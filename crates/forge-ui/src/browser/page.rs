use egui::{Rect, Stroke, Ui, pos2, vec2};

use super::{
    BrowserOutput, BrowserPane, control, devtools, native, show_waiting, side, sync_subscription,
    toolbar,
};
use crate::theme::Theme;

#[derive(Clone, Copy, Debug, Default)]
pub struct LayoutNeeds {
    pub notice: bool,
    pub tab: bool,
    pub devtools: bool,
    pub activity: bool,
    pub pill: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct BrowserLayout {
    pub bar: Rect,
    pub notice: Option<Rect>,
    pub page: Rect,
    pub native: Rect,
    pub activity: Option<Rect>,
    pub devtools: Option<Rect>,
    pub pill: Option<Rect>,
}

pub fn browser_layout(theme: &Theme, rect: Rect, needs: LayoutNeeds) -> BrowserLayout {
    let bar = Rect::from_min_size(rect.min, vec2(rect.width(), theme.sizes.browser_bar));
    let mut top = bar.bottom();
    let notice = needs.notice.then(|| {
        let strip = Rect::from_min_max(
            pos2(rect.left(), top),
            pos2(rect.right(), (top + theme.sizes.pill).min(rect.bottom())),
        );
        top = strip.bottom();
        strip
    });
    let page = Rect::from_min_max(
        pos2(rect.left(), top),
        pos2(rect.right(), rect.bottom().max(top)),
    );
    let mut main_right = page.right();
    let mut main_bottom = page.bottom();
    let activity = (needs.tab && needs.activity).then(|| {
        let width = theme.sizes.browser_drawer.min(page.width() * 0.5);
        main_right = page.right() - width;
        Rect::from_min_max(pos2(main_right, page.top()), page.max)
    });
    let devtools = (needs.tab && needs.devtools).then(|| {
        let height = theme.sizes.browser_drawer_bottom.min(page.height() / 3.0);
        main_bottom = page.bottom() - height;
        Rect::from_min_max(
            pos2(page.left(), main_bottom),
            pos2(main_right, page.bottom()),
        )
    });
    let pill = (needs.tab && needs.pill && activity.is_none()).then(|| {
        let height = (theme.sizes.browser_pill + theme.space.s8 * 2.0)
            .min((main_bottom - page.top()).max(0.0) / 2.0);
        let strip = Rect::from_min_max(
            pos2(page.left(), main_bottom - height),
            pos2(main_right, main_bottom),
        );
        main_bottom -= height;
        strip
    });
    let native = Rect::from_min_max(page.min, pos2(main_right, main_bottom.max(page.top())));
    BrowserLayout {
        bar,
        notice,
        page,
        native,
        activity,
        devtools,
        pill,
    }
}

pub fn show_browser(ui: &mut Ui, theme: &Theme, pane: &mut BrowserPane) -> BrowserOutput {
    let mut out = BrowserOutput::default();
    pane.native_page = None;
    if !pane.view_received || !pane.project_open {
        show_waiting(ui, theme, pane);
        return out;
    }
    let c = theme.colors;
    let rect = ui.max_rect();
    let tab = pane.selected_tab();
    let agent = control::agent_tab(tab.as_ref()).cloned();
    let mut layout = browser_layout(
        theme,
        rect,
        LayoutNeeds {
            notice: control::notice_shown(pane),
            tab: tab.is_some(),
            devtools: pane.drawers.devtools,
            activity: pane.drawers.activity,
            pill: agent.is_some(),
        },
    );
    if let Some(bottom) = pane.keep_above {
        let least = layout.native.top() + layout.native.height() / 2.0;
        layout.native.max.y = layout.native.max.y.min(bottom).max(least);
    }
    let size = layout.native.size() * ui.ctx().pixels_per_point();
    sync_subscription(pane, tab.as_ref().map(|tab| tab.id), size, &mut out);

    toolbar::show_toolbar(ui, theme, layout.bar, pane, &mut out);
    if let Some(strip) = layout.notice {
        control::show_notice(ui, theme, strip, pane);
    }

    let mut page_ui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(layout.native)
            .layout(egui::Layout::top_down(egui::Align::LEFT)),
    );
    page_ui.shrink_clip_rect(layout.native);
    if tab.is_some() {
        native::show_native_page(&mut page_ui, theme, pane, &mut out);
    } else if !pane.new_tab_pending() {
        super::empty::show_empty(&mut page_ui, theme, layout.native, pane, &mut out);
    }

    if let (Some(strip), Some(tab)) = (layout.pill, agent.as_ref()) {
        ui.painter().rect_filled(strip, 0.0, c.panel);
        control::show_pill(ui, theme, strip, pane, tab, &mut out);
    }
    if let Some(drawer) = layout.devtools {
        ui.painter().rect_filled(drawer, 0.0, c.panel);
        ui.painter()
            .hline(drawer.x_range(), drawer.top(), Stroke::new(1.0, c.border));
        devtools::show_devtools(ui, theme, drawer, pane);
    }
    if let (Some(drawer), Some(tab)) = (layout.activity, tab.as_ref()) {
        ui.painter().rect_filled(drawer, 0.0, c.panel);
        ui.painter()
            .vline(drawer.left(), drawer.y_range(), Stroke::new(1.0, c.border));
        side::show_side(ui, theme, drawer, pane, tab, &mut out);
    }
    out
}
