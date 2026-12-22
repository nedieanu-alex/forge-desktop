use egui::{Area, Context, Id, InnerResponse, Order, Popup, Ui};

const NO_FADE: f32 = 0.0;

pub fn stack_fill(fill: egui::Color32) -> egui::UiStackInfo {
    egui::UiStackInfo::default().with_frame(egui::Frame::new().fill(fill))
}

pub fn popup_area(id: Id) -> Area {
    Area::new(id).order(Order::Foreground).fade_in(false)
}

pub fn panel_area(id: Id) -> Area {
    Area::new(id).order(Order::Middle).fade_in(false)
}

pub trait PopupSolid {
    fn show_solid<R>(
        self,
        ctx: &Context,
        content: impl FnOnce(&mut Ui) -> R,
    ) -> Option<InnerResponse<R>>;
}

impl PopupSolid for Popup<'_> {
    fn show_solid<R>(
        self,
        ctx: &Context,
        content: impl FnOnce(&mut Ui) -> R,
    ) -> Option<InnerResponse<R>> {
        without_fade(ctx, || self.show(content))
    }
}

pub fn without_fade<R>(ctx: &Context, show: impl FnOnce() -> R) -> R {
    let saved = ctx.global_style().animation_time;
    if saved == NO_FADE {
        return show();
    }
    ctx.global_style_mut(|style| style.animation_time = NO_FADE);
    let shown = show();
    ctx.global_style_mut(|style| style.animation_time = saved);
    shown
}
