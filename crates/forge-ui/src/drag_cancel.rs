use egui::{Context, Id, Key, Modifiers};

#[derive(Clone, Copy, Default)]
struct DragState {
    active: Option<(Id, f32)>,
    cancel: Option<(Id, f32)>,
    suppressed: Option<Id>,
}

fn key() -> Id {
    Id::NULL.with("forge-layout-drag")
}

fn read(ctx: &Context) -> DragState {
    ctx.data(|data| data.get_temp::<DragState>(key()))
        .unwrap_or_default()
}

fn write(ctx: &Context, state: DragState) {
    ctx.data_mut(|data| data.insert_temp(key(), state));
}

pub fn begin(ctx: &Context, id: Id, start: f32) {
    let mut state = read(ctx);
    state.active = Some((id, start));
    state.suppressed = None;
    write(ctx, state);
}

pub fn end(ctx: &Context, id: Id) {
    let mut state = read(ctx);
    if state.active.is_some_and(|(active, _)| active == id) {
        state.active = None;
    }
    if state.suppressed == Some(id) {
        state.suppressed = None;
    }
    write(ctx, state);
}

pub fn is_active(ctx: &Context) -> bool {
    read(ctx).active.is_some()
}

pub fn intercept_escape(ctx: &Context) {
    let mut state = read(ctx);
    state.cancel = None;
    if state.active.is_some() && !ctx.input(|input| input.pointer.any_down()) {
        state.active = None;
    }
    if let Some(active) = state.active
        && ctx.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Escape))
    {
        state.cancel = Some(active);
        state.suppressed = Some(active.0);
        state.active = None;
    }
    write(ctx, state);
}

pub fn take_cancel(ctx: &Context, id: Id) -> Option<f32> {
    let mut state = read(ctx);
    let (cancelled, start) = state.cancel?;
    if cancelled != id {
        return None;
    }
    state.cancel = None;
    write(ctx, state);
    Some(start)
}

pub fn suppressed(ctx: &Context, id: Id) -> bool {
    let mut state = read(ctx);
    if state.suppressed != Some(id) {
        return false;
    }
    if ctx.input(|input| input.pointer.any_down()) {
        return true;
    }
    state.suppressed = None;
    write(ctx, state);
    false
}

pub fn editor_tabs() -> Id {
    Id::NULL.with("editor-tab-drag")
}

pub fn browser_tabs() -> Id {
    Id::NULL.with("browser-tab-drag")
}
