use serde_json::{Value, json};

use super::catalogue::{cut, finish, int_param, unexpected_reply};
use super::error::{SurfaceError, SurfaceErrorCode};
use super::exposure::{Exposure, NotForAgents};
use super::schema::{Prop, Schema, Ty};
use super::spec::{
    ActOutcome, ActionSpec, BindCtx, Class, EventSpec, ReadOutcome, RenderCtx, ResourceSpec, Scope,
    Undo,
};
use crate::hydra::HeadId;
use crate::ipc::{Reply, Request};
use crate::ipc_view::{AppScreen, PanelCall, Side, ViewCall, ViewReply, ViewState};
use crate::{Event, SessionId};

pub const FEATURE_HEADS: &str = "heads";
pub const FEATURE_EDITOR: &str = "editor";
pub const FEATURE_SETTINGS: &str = "settings";
pub const FEATURE_BROWSER: &str = "browser";

pub const HEADS_FOCUS: &str = "heads.focus";
pub const PANEL_TOGGLE: &str = "panel.toggle";
pub const PANEL_SHOW: &str = "panel.show";
pub const SETTINGS_OPEN: &str = "settings.open";
pub const BROWSER_SHOW: &str = "browser.show";
pub const PANEL_STATE: &str = "panel.state";
pub const PANEL_CHANGED: &str = "panel.changed";
pub const CALL_EVENT_KIND: &str = "view.call";
pub const CHANGED_EVENT_KIND: &str = "view.changed";

pub const PANEL_ITEMS: &[&str] = &[
    "sessions",
    "files",
    "search",
    "git",
    "planner",
    "artifacts",
    "evidence",
    "brain",
    "usage",
    "settings",
];
pub const PANEL_CHOICES: &[&str] = &[
    "chat",
    "sessions",
    "files",
    "search",
    "git",
    "planner",
    "artifacts",
    "evidence",
    "brain",
    "seo",
    "automations",
    "usage",
    "settings",
    "assistant",
];
const PANEL_SIDES: &[&str] = &["left", "bottom", "right"];

pub const EXPOSE_FOCUS: Exposure = Exposure::Action(HEADS_FOCUS);
pub const EXPOSE_TOGGLE: Exposure = Exposure::Action(PANEL_TOGGLE);
pub const EXPOSE_SHOW: Exposure = Exposure::Action(PANEL_SHOW);
pub const EXPOSE_SETTINGS: Exposure = Exposure::Action(SETTINGS_OPEN);
pub const EXPOSE_BROWSER: Exposure = Exposure::Action(BROWSER_SHOW);
pub const EXPOSE_STATE: Exposure = Exposure::Resource(PANEL_STATE);

pub const LATER: &[&str] = &[];

const STATE_CAP: usize = 900;
const FIELD_CHARS: usize = 60;

const ERRORS: &[SurfaceErrorCode] = &[
    SurfaceErrorCode::BadInput,
    SurfaceErrorCode::NotFound,
    SurfaceErrorCode::Unavailable,
];

const FOCUS_SESSION: Prop = Prop {
    name: "session",
    ty: Ty::Int {
        min: 1,
        max: i64::MAX,
    },
    required: false,
    help: "lead session id; default your own",
};

const FOCUS_HEAD: Prop = Prop {
    name: "head",
    ty: Ty::Int {
        min: 1,
        max: i64::MAX,
    },
    required: false,
    help: "head id from team.list; leave out to go back to the lead",
};

const SIDE: Prop = Prop {
    name: "side",
    ty: Ty::Enum(PANEL_SIDES),
    required: true,
    help: "which panel to open or close",
};

const OPEN: Prop = Prop {
    name: "open",
    ty: Ty::Bool,
    required: false,
    help: "true opens it, false closes it; leave out to flip it",
};

const ITEM: Prop = Prop {
    name: "item",
    ty: Ty::Enum(PANEL_CHOICES),
    required: true,
    help: "what to bring into view",
};

const CHAT_SESSION: Prop = Prop {
    name: "session",
    ty: Ty::Int {
        min: 1,
        max: i64::MAX,
    },
    required: false,
    help: "with item chat: the session to show; default the one shown now",
};

const PAGE: Prop = Prop {
    name: "page",
    ty: Ty::Str { max_len: 40 },
    required: false,
    help: "settings page slug from settings.search, like engines",
};

const QUERY: Prop = Prop {
    name: "query",
    ty: Ty::Str { max_len: 80 },
    required: false,
    help: "filter the settings list by this word",
};

const SHOW: Prop = Prop {
    name: "show",
    ty: Ty::Bool,
    required: false,
    help: "true (default) shows the browser, false hides it",
};

pub static RESOURCES: [ResourceSpec; 1] = [ResourceSpec {
    id: PANEL_STATE,
    feature: FEATURE_EDITOR,
    help: "what the Forge window shows: layout, open panels, browser, page, head",
    label: "Show window state",
    scope: Scope::App,
    params: Schema::EMPTY,
    fields: &[
        "layout",
        "side_item",
        "bottom_tab",
        "right_tab",
        "bottom_open",
        "right_open",
        "browser_open",
        "session",
        "project",
        "route",
        "settings_page",
        "focused_head",
        "confirmed",
    ],
    bind: bind_state,
    render: render_state,
}];

pub static ACTIONS: [ActionSpec; 5] = [
    ActionSpec {
        id: HEADS_FOCUS,
        feature: FEATURE_HEADS,
        help: "show one head in the user's window, or go back to the lead",
        label: "Focus a head",
        class: Class::Read,
        scope: Scope::Session,
        input: Schema {
            props: &[FOCUS_HEAD, FOCUS_SESSION],
        },
        output: "asked",
        example: r#"{"head": 5}"#,
        errors: ERRORS,
        undo: Undo::None,
        bind: bind_focus,
        render: render_focus,
        self_service: false,
        person: None,
    },
    ActionSpec {
        id: PANEL_TOGGLE,
        feature: FEATURE_EDITOR,
        help: "open or close the left, bottom or right panel of the window",
        label: "Toggle a panel",
        class: Class::Read,
        scope: Scope::App,
        input: Schema {
            props: &[SIDE, OPEN],
        },
        output: "asked",
        example: r#"{"side": "bottom", "open": true}"#,
        errors: ERRORS,
        undo: Undo::None,
        bind: bind_toggle,
        render: render_toggle,
        self_service: false,
        person: None,
    },
    ActionSpec {
        id: PANEL_SHOW,
        feature: FEATURE_EDITOR,
        help: "show a screen or side panel: chat, planner, artifacts, seo, automations, git…",
        label: "Show a screen or panel",
        class: Class::Read,
        scope: Scope::App,
        input: Schema {
            props: &[ITEM, CHAT_SESSION],
        },
        output: "asked",
        example: r#"{"item": "git"}"#,
        errors: ERRORS,
        undo: Undo::None,
        bind: bind_show,
        render: render_show,
        self_service: false,
        person: None,
    },
    ActionSpec {
        id: SETTINGS_OPEN,
        feature: FEATURE_SETTINGS,
        help: "open Settings in the window, on a page or filtered by a word",
        label: "Open settings",
        class: Class::Read,
        scope: Scope::App,
        input: Schema {
            props: &[PAGE, QUERY],
        },
        output: "asked",
        example: r#"{"page": "engines"}"#,
        errors: ERRORS,
        undo: Undo::None,
        bind: bind_settings,
        render: render_settings,
        self_service: false,
        person: None,
    },
    ActionSpec {
        id: BROWSER_SHOW,
        feature: FEATURE_BROWSER,
        help: "show or hide the agent browser in the window, like its button",
        label: "Show the browser",
        class: Class::Read,
        scope: Scope::App,
        input: Schema { props: &[SHOW] },
        output: "asked",
        example: r#"{"show": true}"#,
        errors: ERRORS,
        undo: Undo::None,
        bind: bind_browser,
        render: render_browser,
        self_service: false,
        person: None,
    },
];

pub static EVENTS: [EventSpec; 1] = [EventSpec {
    topic: PANEL_CHANGED,
    feature: FEATURE_EDITOR,
    help: "the window changed its layout, panel, page or focused head",
    hub_kind: CHANGED_EVENT_KIND,
    render: render_changed,
}];

#[deny(
    clippy::wildcard_enum_match_arm,
    clippy::match_wildcard_for_single_variants
)]
pub fn exposure(call: &ViewCall) -> Exposure {
    match call {
        ViewCall::FocusHead { .. } => EXPOSE_FOCUS,
        ViewCall::Panel(PanelCall::Toggle { .. }) => EXPOSE_TOGGLE,
        ViewCall::Panel(PanelCall::Show { .. } | PanelCall::Chat { .. }) => EXPOSE_SHOW,
        ViewCall::Settings { .. } => EXPOSE_SETTINGS,
        ViewCall::Browser { .. } => EXPOSE_BROWSER,
        ViewCall::Read => EXPOSE_STATE,
        ViewCall::Report(_) => Exposure::NotForAgents(NotForAgents::WindowHost),
    }
}

fn bad(message: String, example: &str, next: &str) -> SurfaceError {
    SurfaceError {
        code: SurfaceErrorCode::BadInput,
        message,
        valid: Vec::new(),
        example: Some(example.to_owned()),
        next: Some(next.to_owned()),
    }
}

fn text_of<'a>(input: &'a Value, name: &str) -> Option<&'a str> {
    input
        .get(name)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
}

fn bind_focus(input: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    let lead: SessionId = ctx
        .session
        .as_ref()
        .filter(|found| !found.is_head)
        .map(|found| found.row.session.id)
        .ok_or_else(|| {
            bad(
                "`heads.focus` shows one lead's head; name the lead session".to_owned(),
                r#"forge_do("heads.focus", {"session": 42, "head": 5})"#,
                "a head asks its lead; a person names the lead session",
            )
        })?;
    let head = int_param(input, "head").map(HeadId);
    Ok(Request::View {
        call: ViewCall::FocusHead { lead, head },
    })
}

fn bind_toggle(input: &Value, _ctx: &BindCtx) -> Result<Request, SurfaceError> {
    let side = text_of(input, "side")
        .and_then(Side::parse)
        .ok_or_else(|| {
            bad(
                "`side` is left, bottom or right".to_owned(),
                r#"forge_do("panel.toggle", {"side": "bottom"})"#,
                "read panel.state to see which panels are open",
            )
        })?;
    Ok(Request::View {
        call: ViewCall::Panel(PanelCall::Toggle {
            side,
            open: input.get("open").and_then(Value::as_bool),
        }),
    })
}

fn bind_show(input: &Value, _ctx: &BindCtx) -> Result<Request, SurfaceError> {
    let item = text_of(input, "item")
        .filter(|item| PANEL_CHOICES.contains(item))
        .ok_or_else(|| {
            bad(
                format!("`item` is one of {}", PANEL_CHOICES.join(", ")),
                r#"forge_do("panel.show", {"item": "git"})"#,
                "read panel.state to see what the side panel shows now",
            )
        })?;
    let call = match int_param(input, "session").map(SessionId) {
        None => PanelCall::Show {
            item: item.to_owned(),
        },
        Some(session) if AppScreen::from_slug(item) == Some(AppScreen::Chat) => {
            PanelCall::Chat { session }
        }
        Some(session) => {
            return Err(bad(
                format!("`session` goes with item chat, not {item}"),
                &format!(
                    "forge_do(\"panel.show\", {{\"item\": \"chat\", \"session\": {}}})",
                    session.0
                ),
                "leave `session` out, or show the chat",
            ));
        }
    };
    Ok(Request::View {
        call: ViewCall::Panel(call),
    })
}

fn bind_settings(input: &Value, _ctx: &BindCtx) -> Result<Request, SurfaceError> {
    let page = text_of(input, "page").map(str::to_owned);
    if let Some(slug) = &page
        && crate::settings_pages::page(slug).is_none()
    {
        let known: Vec<&str> = crate::settings_pages::SETTINGS_PAGES
            .iter()
            .map(|info| info.slug)
            .collect();
        return Err(SurfaceError {
            code: SurfaceErrorCode::NotFound,
            message: format!("no settings page `{}`", cut(slug, FIELD_CHARS)),
            valid: known.iter().map(|slug| (*slug).to_owned()).collect(),
            example: Some(r#"forge_do("settings.open", {"page": "engines"})"#.to_owned()),
            next: Some(
                "forge_read(\"settings.search\", {\"query\": \"theme\"}) finds pages".to_owned(),
            ),
        });
    }
    Ok(Request::View {
        call: ViewCall::Settings {
            page,
            query: text_of(input, "query").map(str::to_owned),
        },
    })
}

fn bind_browser(input: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    let show = input.get("show").and_then(Value::as_bool).unwrap_or(true);
    Ok(Request::View {
        call: ViewCall::Browser {
            show,
            session: ctx.caller,
        },
    })
}

fn bind_state(_params: &Value, _ctx: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(Request::View {
        call: ViewCall::Read,
    })
}

fn unavailable(why: &str) -> SurfaceError {
    SurfaceError {
        code: SurfaceErrorCode::Unavailable,
        message: cut(why, 160),
        valid: Vec::new(),
        example: None,
        next: Some("ask the user to open the Forge window, then try again".to_owned()),
    }
}

fn view_reply(reply: Reply, id: &str) -> Result<ViewReply, SurfaceError> {
    match reply {
        Reply::View {
            reply: ViewReply::Unavailable { why },
        } => Err(unavailable(&why)),
        Reply::View { reply } => Ok(reply),
        _ => Err(unexpected_reply(id)),
    }
}

fn asked(reply: Reply, id: &str, text: String, data: Value) -> Result<ActOutcome, SurfaceError> {
    match view_reply(reply, id)? {
        ViewReply::Asked => Ok(ActOutcome {
            text: format!("{text}; read panel.state to see the result"),
            data,
            undo: None,
        }),
        ViewReply::State(_) | ViewReply::Unavailable { .. } => Err(unexpected_reply(id)),
    }
}

fn render_focus(reply: Reply, input: &Value, _ctx: &RenderCtx) -> Result<ActOutcome, SurfaceError> {
    let head = int_param(input, "head");
    let text = match head {
        Some(id) => format!("asked the window to show head {id}"),
        None => "asked the window to go back to the lead".to_owned(),
    };
    asked(
        reply,
        HEADS_FOCUS,
        text,
        json!({"asked": true, "head": head}),
    )
}

fn render_toggle(
    reply: Reply,
    input: &Value,
    _ctx: &RenderCtx,
) -> Result<ActOutcome, SurfaceError> {
    let side = text_of(input, "side").unwrap_or_default();
    let open = input.get("open").and_then(Value::as_bool);
    let verb = match open {
        Some(true) => "open",
        Some(false) => "close",
        None => "toggle",
    };
    asked(
        reply,
        PANEL_TOGGLE,
        format!("asked the window to {verb} the {} panel", cut(side, 12)),
        json!({"asked": true, "side": side, "open": open}),
    )
}

fn render_show(reply: Reply, input: &Value, _ctx: &RenderCtx) -> Result<ActOutcome, SurfaceError> {
    let item = text_of(input, "item").unwrap_or_default();
    let session = int_param(input, "session");
    let what = match session {
        Some(id) => format!("chat #{id}"),
        None => cut(item, 12),
    };
    asked(
        reply,
        PANEL_SHOW,
        format!("asked the window to show {what}"),
        json!({"asked": true, "item": item, "session": session}),
    )
}

fn render_settings(
    reply: Reply,
    input: &Value,
    _ctx: &RenderCtx,
) -> Result<ActOutcome, SurfaceError> {
    let page = text_of(input, "page");
    let text = match page {
        Some(page) => format!(
            "asked the window to open settings on {}",
            cut(page, FIELD_CHARS)
        ),
        None => "asked the window to open settings".to_owned(),
    };
    asked(
        reply,
        SETTINGS_OPEN,
        text,
        json!({"asked": true, "page": page}),
    )
}

fn render_browser(
    reply: Reply,
    input: &Value,
    _ctx: &RenderCtx,
) -> Result<ActOutcome, SurfaceError> {
    let show = input.get("show").and_then(Value::as_bool).unwrap_or(true);
    let text = if show {
        "asked the window to show the browser"
    } else {
        "asked the window to hide the browser"
    };
    asked(
        reply,
        BROWSER_SHOW,
        text.to_owned(),
        json!({"asked": true, "show": show}),
    )
}

fn describe(state: &ViewState) -> String {
    let mut parts = vec![
        format!("layout {}", or_dash(&state.layout)),
        format!("side {}", or_dash(&state.side_item)),
        format!("bottom {}", tab(&state.bottom_tab, state.bottom_open)),
        format!("right {}", tab(&state.right_tab, state.right_open)),
    ];
    if let Some(open) = state.browser_open {
        parts.push(format!("browser {}", open_word(open)));
    }
    if let Some(project) = state.project {
        parts.push(format!("project #{}", project.0));
    }
    if let Some(session) = state.session {
        parts.push(format!("chat #{}", session.0));
    }
    parts.push(format!("route {}", or_dash(&state.route)));
    if let Some(page) = &state.settings_page {
        parts.push(format!("settings page {}", cut(page, FIELD_CHARS)));
    }
    match state.focused_head {
        Some(head) => parts.push(format!("head {} in view", head.0)),
        None => parts.push("lead in view".to_owned()),
    }
    parts.join(" · ")
}

fn open_word(open: bool) -> &'static str {
    if open { "open" } else { "closed" }
}

fn tab(name: &str, open: Option<bool>) -> String {
    match open {
        Some(open) => format!("{} ({})", or_dash(name), open_word(open)),
        None => or_dash(name),
    }
}

fn or_dash(text: &str) -> String {
    if text.is_empty() {
        "-".to_owned()
    } else {
        cut(text, FIELD_CHARS)
    }
}

fn render_state(
    reply: Reply,
    params: &Value,
    ctx: &RenderCtx,
) -> Result<ReadOutcome, SurfaceError> {
    let ViewReply::State(state) = view_reply(reply, PANEL_STATE)? else {
        return Err(unexpected_reply(PANEL_STATE));
    };
    let mut text = format!("{PANEL_STATE} · rev {}\n{}", ctx.rev, describe(&state));
    if state.unconfirmed {
        text.push_str(
            "\nnot confirmed yet: the window has not handled the last request (it may be minimized); read panel.state again",
        );
    }
    if text.len() > STATE_CAP {
        text = cut(&text, STATE_CAP);
    }
    let data = json!({
        "layout": state.layout,
        "side_item": state.side_item,
        "bottom_tab": state.bottom_tab,
        "right_tab": state.right_tab,
        "bottom_open": state.bottom_open,
        "right_open": state.right_open,
        "browser_open": state.browser_open,
        "session": state.session,
        "project": state.project,
        "confirmed": !state.unconfirmed,
        "route": state.route,
        "settings_page": state.settings_page,
        "focused_head": state.focused_head.map(|head| head.0),
    });
    Ok(finish(text, data, params, ctx))
}

fn render_changed(event: &Event) -> Option<String> {
    let field = |name: &str| {
        event
            .payload
            .get(name)
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty())
            .map(|text| cut(text, FIELD_CHARS))
    };
    let layout = field("layout")?;
    let mut text = format!("window: layout {layout}");
    for (name, label) in [
        ("side_item", "side"),
        ("route", "route"),
        ("settings_page", "settings page"),
    ] {
        if let Some(value) = field(name) {
            text.push_str(&format!(" · {label} {value}"));
        }
    }
    for (name, label) in [
        ("bottom_open", "bottom"),
        ("right_open", "right"),
        ("browser_open", "browser"),
    ] {
        if let Some(open) = event.payload.get(name).and_then(Value::as_bool) {
            text.push_str(&format!(" · {label} {}", open_word(open)));
        }
    }
    if let Some(session) = event.payload.get("session").and_then(Value::as_i64) {
        text.push_str(&format!(" · chat #{session}"));
    }
    if let Some(head) = event.payload.get("focused_head").and_then(Value::as_i64) {
        text.push_str(&format!(" · head {head}"));
    }
    Some(text)
}

pub fn changed_payload(state: &ViewState) -> Value {
    json!({
        "layout": state.layout,
        "side_item": state.side_item,
        "bottom_open": state.bottom_open,
        "right_open": state.right_open,
        "browser_open": state.browser_open,
        "session": state.session,
        "project": state.project,
        "route": state.route,
        "settings_page": state.settings_page,
        "focused_head": state.focused_head.map(|head| head.0),
    })
}
