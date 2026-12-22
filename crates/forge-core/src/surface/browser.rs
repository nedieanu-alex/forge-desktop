use serde_json::{Value, json};

use super::catalogue::{ReadFormat, cut, input_project, int_param, snake, unexpected_reply};
use super::error::{SurfaceError, SurfaceErrorCode};
use super::exposure::Exposure;
use super::schema::{Prop, Schema, Ty};
use super::spec::{
    ActOutcome, ActionSpec, BindCtx, Class, EventSpec, ReadOutcome, RenderCtx, ResourceSpec, Scope,
    Undo,
};
use crate::SessionId;
use crate::browser::{BrowserError, BrowserTabView, Control, TabId, TabOwner};
use crate::ipc::{Reply, Request};
use crate::ipc_browser::{BrowserAdmin, BrowserAdminReply, BrowserRequest, BrowserServiceReply};

pub const FEATURE: &str = "browser";
pub const BROWSER_TABS: &str = "browser.tabs";
pub const BROWSER_TAB_CLOSE: &str = "browser.tab.close";
pub const BROWSER_TAB_MOVE: &str = "browser.tab.move";
pub const BROWSER_OPEN_FILE: &str = "browser.open.file";

pub const EXPOSE_TABS: Exposure = Exposure::Resource(BROWSER_TABS);
pub const EXPOSE_TAB_CLOSE: Exposure = Exposure::Action(BROWSER_TAB_CLOSE);
pub const EXPOSE_TAB_MOVE: Exposure = Exposure::Action(BROWSER_TAB_MOVE);
pub const EXPOSE_OPEN_FILE: Exposure = Exposure::Action(BROWSER_OPEN_FILE);

pub const LATER: &[&str] = &[];

const MAX_TABS: usize = 30;
const MAX_TABS_I64: i64 = 1024;
const URL_CHARS: usize = 100;

pub static EVENTS: [EventSpec; 0] = [];

pub static RESOURCES: [ResourceSpec; 1] = [ResourceSpec {
    id: BROWSER_TABS,
    feature: FEATURE,
    help: "browser tabs here: yours, other sessions', the user's",
    label: "Browser tabs",
    scope: Scope::Project,
    params: Schema {
        props: &[Prop {
            name: "project",
            ty: Ty::Int {
                min: i64::MIN,
                max: i64::MAX,
            },
            required: false,
            help: "project id; default this project",
        }],
    },
    fields: &[
        "id", "owner", "session", "url", "title", "control", "device",
    ],
    bind: bind_tabs,
    render: render_tabs,
}];

pub static ACTIONS: [ActionSpec; 3] = [
    ActionSpec {
        id: BROWSER_TAB_CLOSE,
        feature: FEATURE,
        help: "close your own browser tab",
        label: "Close browser tab…",
        class: Class::Write,
        scope: Scope::Project,
        input: Schema {
            props: &[Prop {
                name: "tab",
                ty: Ty::Int {
                    min: 0,
                    max: i64::MAX,
                },
                required: true,
                help: "tab id from browser.tabs",
            }],
        },
        output: "closed",
        example: "{\"tab\": 4}",
        errors: &[
            SurfaceErrorCode::BadInput,
            SurfaceErrorCode::NotAllowed,
            SurfaceErrorCode::NotFound,
            SurfaceErrorCode::NoWindow,
        ],
        undo: Undo::None,
        bind: bind_tab_close,
        render: render_tab_close,
        self_service: false,
        person: None,
    },
    ActionSpec {
        id: BROWSER_TAB_MOVE,
        feature: FEATURE,
        help: "move your browser tab to a position (from 0); browser.tabs lists them in order",
        label: "Move browser tab",
        class: Class::Write,
        scope: Scope::Project,
        input: Schema {
            props: &[
                Prop {
                    name: "tab",
                    ty: Ty::Int {
                        min: 0,
                        max: i64::MAX,
                    },
                    required: true,
                    help: "tab id from browser.tabs",
                },
                Prop {
                    name: "to",
                    ty: Ty::Int {
                        min: 0,
                        max: MAX_TABS_I64,
                    },
                    required: true,
                    help: "new position, counted from 0 at the left; must be below the number of tabs",
                },
            ],
        },
        output: "moved",
        example: "{\"tab\": 4, \"to\": 0}",
        errors: &[
            SurfaceErrorCode::BadInput,
            SurfaceErrorCode::NotAllowed,
            SurfaceErrorCode::NotFound,
            SurfaceErrorCode::NoWindow,
        ],
        undo: Undo::None,
        bind: bind_tab_move,
        render: render_tab_move,
        self_service: false,
        person: None,
    },
    ActionSpec {
        id: BROWSER_OPEN_FILE,
        feature: FEATURE,
        help: "open a project file in your browser tab; Forge serves it on 127.0.0.1",
        label: "Open project file in browser",
        class: Class::Write,
        scope: Scope::Project,
        input: Schema {
            props: &[Prop {
                name: "path",
                ty: Ty::Str { max_len: 400 },
                required: true,
                help: "project-relative file, like design/canvases/home.html; nothing outside the project, no dotfolders (except .forge/canvases), no secrets files",
            }],
        },
        output: "opened",
        example: "{\"path\": \"design/canvases/home.html\"}",
        errors: &[
            SurfaceErrorCode::BadInput,
            SurfaceErrorCode::NotAllowed,
            SurfaceErrorCode::NoWindow,
            SurfaceErrorCode::Unavailable,
        ],
        undo: Undo::None,
        bind: bind_open_file,
        render: render_open_file,
        self_service: false,
        person: None,
    },
];

fn bind_open_file(input: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    let path = input.get("path").and_then(Value::as_str).unwrap_or("");
    if path.trim().is_empty() {
        return Err(SurfaceError {
            code: SurfaceErrorCode::BadInput,
            message: "`browser.open.file`: missing field `path`".to_owned(),
            valid: Vec::new(),
            example: Some(
                "forge_do(\"browser.open.file\", {\"path\": \"design/canvases/home.html\"})"
                    .to_owned(),
            ),
            next: Some("give the project-relative path of the file you wrote".to_owned()),
        });
    }
    Ok(Request::Browser {
        cap: None,
        request: BrowserRequest::Admin(BrowserAdmin::OpenFile {
            project: ctx.project,
            path: path.to_owned(),
        }),
    })
}

fn render_open_file(
    reply: Reply,
    _input: &Value,
    _ctx: &RenderCtx,
) -> Result<ActOutcome, SurfaceError> {
    let Reply::Browser { reply } = reply else {
        return Err(unexpected_reply(BROWSER_OPEN_FILE));
    };
    match reply.result {
        Ok(BrowserServiceReply::Admin {
            reply: BrowserAdminReply::Opened { url, tab },
        }) => Ok(ActOutcome {
            text: match tab {
                Some(tab) => format!("opened {url} in your tab {}", tab.0),
                None => format!("opened {url}"),
            },
            data: json!({"opened": true, "url": url, "tab": tab.map(|tab| tab.0)}),
            undo: None,
        }),
        Ok(_) => Err(unexpected_reply(BROWSER_OPEN_FILE)),
        Err(err) => {
            let mut refusal = browser_error(err);
            if refusal.next.is_none() && refusal.code == SurfaceErrorCode::NotAllowed {
                refusal.next = Some(
                    "pass a project-relative path to an existing file, like design/canvases/home.html; write the file first"
                        .to_owned(),
                );
            }
            Err(refusal)
        }
    }
}

fn bind_tabs(params: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(Request::Browser {
        cap: None,
        request: BrowserRequest::View {
            project: input_project(params).unwrap_or(ctx.project),
        },
    })
}

fn bind_tab_close(input: &Value, _ctx: &BindCtx) -> Result<Request, SurfaceError> {
    let tab = int_param(input, "tab")
        .and_then(|n| u64::try_from(n).ok())
        .map(TabId)
        .ok_or_else(|| SurfaceError {
            code: SurfaceErrorCode::BadInput,
            message: "`browser.tab.close`: missing field `tab`".to_owned(),
            valid: Vec::new(),
            example: Some("forge_do(\"browser.tab.close\", {\"tab\": 4})".to_owned()),
            next: Some("list tabs with forge_read(\"browser.tabs\")".to_owned()),
        })?;
    Ok(Request::Browser {
        cap: None,
        request: BrowserRequest::Admin(BrowserAdmin::CloseTab { tab }),
    })
}

fn bind_tab_move(input: &Value, _ctx: &BindCtx) -> Result<Request, SurfaceError> {
    let tab = int_param(input, "tab")
        .and_then(|n| u64::try_from(n).ok())
        .map(TabId)
        .ok_or_else(|| SurfaceError {
            code: SurfaceErrorCode::BadInput,
            message: "`browser.tab.move`: missing field `tab`".to_owned(),
            valid: Vec::new(),
            example: Some("forge_do(\"browser.tab.move\", {\"tab\": 4, \"to\": 0})".to_owned()),
            next: Some("list tabs with forge_read(\"browser.tabs\")".to_owned()),
        })?;
    let to = int_param(input, "to")
        .and_then(|n| u32::try_from(n).ok())
        .ok_or_else(|| SurfaceError {
            code: SurfaceErrorCode::BadInput,
            message: "`browser.tab.move`: `to` must be a position of 0 or more".to_owned(),
            valid: Vec::new(),
            example: Some("forge_do(\"browser.tab.move\", {\"tab\": 4, \"to\": 0})".to_owned()),
            next: Some(
                "positions count from 0 at the left; forge_read(\"browser.tabs\") lists the tabs in order"
                    .to_owned(),
            ),
        })?;
    Ok(Request::Browser {
        cap: None,
        request: BrowserRequest::Admin(BrowserAdmin::MoveTab { tab, to }),
    })
}

fn browser_error(err: BrowserError) -> SurfaceError {
    let (code, message, next) = match err {
        BrowserError::Refused(text) => (SurfaceErrorCode::NotAllowed, text, None),
        BrowserError::Paused => (
            SurfaceErrorCode::Busy,
            "browser control is paused or owned by the user".to_owned(),
            Some("wait, or ask the user to hand it back".to_owned()),
        ),
        BrowserError::Stopped => (
            SurfaceErrorCode::NotAllowed,
            "browser use was stopped by the user".to_owned(),
            Some("do not retry; ask the user".to_owned()),
        ),
        BrowserError::Backend(text) => (SurfaceErrorCode::Unavailable, cut(&text, 200), None),
        BrowserError::NoWindow => (
            SurfaceErrorCode::NoWindow,
            "no Forge window is open to host browser tabs".to_owned(),
            Some("ask the user to open Forge".to_owned()),
        ),
    };
    SurfaceError {
        code,
        message,
        valid: Vec::new(),
        example: None,
        next,
    }
}

fn owner_text(owner: TabOwner, me: Option<SessionId>) -> String {
    match owner {
        TabOwner::Agent { session } if Some(session) == me => "yours".to_owned(),
        TabOwner::User => "the user's".to_owned(),
        TabOwner::Agent { session } => format!("session #{}", session.0),
    }
}

fn control_text(control: Control) -> &'static str {
    match control {
        Control::Agent => "agent control",
        Control::Paused => "paused",
        Control::User => "user control",
        Control::Stopped => "stopped",
    }
}

fn tab_line(tab: &BrowserTabView, me: Option<SessionId>) -> String {
    let mut line = format!(
        "tab {} · {} · {}",
        tab.id.0,
        owner_text(tab.owner, me),
        control_text(tab.control)
    );
    if !tab.url.is_empty() {
        line.push_str(" · ");
        line.push_str(&cut(&tab.url, URL_CHARS));
    }
    line
}

fn tab_data(tab: &BrowserTabView, me: Option<SessionId>) -> Value {
    let (owner, session) = match tab.owner {
        TabOwner::User => ("user", None),
        TabOwner::Agent { session } if Some(session) == me => ("you", Some(session.0)),
        TabOwner::Agent { session } => ("session", Some(session.0)),
    };
    json!({
        "id": tab.id.0,
        "owner": owner,
        "session": session,
        "url": tab.url,
        "title": tab.title,
        "control": snake(&tab.control),
        "device": snake(&tab.device),
    })
}

fn render_tabs(reply: Reply, params: &Value, ctx: &RenderCtx) -> Result<ReadOutcome, SurfaceError> {
    let Reply::Browser { reply } = reply else {
        return Err(unexpected_reply(BROWSER_TABS));
    };
    let view = match reply.result.map_err(browser_error)? {
        BrowserServiceReply::View { view } => view,
        BrowserServiceReply::Admin { .. }
        | BrowserServiceReply::Call { .. }
        | BrowserServiceReply::Control { .. }
        | BrowserServiceReply::Tab { .. }
        | BrowserServiceReply::Subscribed { .. }
        | BrowserServiceReply::Still { .. }
        | BrowserServiceReply::Ok => return Err(unexpected_reply(BROWSER_TABS)),
    };
    let me = ctx.caller;
    let project = input_project(params).or(ctx.only_project);
    let tabs: Vec<&BrowserTabView> = view.tabs.iter().collect();
    let mut text = match project {
        Some(project) => format!("{BROWSER_TABS} · project {} · rev {}", project.0, ctx.rev),
        None => format!("{BROWSER_TABS} · rev {}", ctx.rev),
    };
    for tab in tabs.iter().take(MAX_TABS) {
        text.push('\n');
        text.push_str(&tab_line(tab, me));
    }
    if tabs.len() > MAX_TABS {
        text.push_str(&format!("\n… {} more tabs", tabs.len() - MAX_TABS));
    }
    if tabs.is_empty() {
        text.push_str("\nno tabs open; browser_navigate opens yours");
    }
    let data = json!({
        "project": project.map(|p| p.0),
        "total": tabs.len(),
        "rows": tabs.iter().take(MAX_TABS).map(|tab| tab_data(tab, me)).collect::<Vec<_>>(),
    });
    if ReadFormat::of(params) == ReadFormat::Json {
        text = data.to_string();
    }
    Ok(ReadOutcome {
        text,
        data,
        rev: ctx.rev,
        more: None,
    })
}

fn render_tab_close(
    reply: Reply,
    input: &Value,
    _ctx: &RenderCtx,
) -> Result<ActOutcome, SurfaceError> {
    let Reply::Browser { reply } = reply else {
        return Err(unexpected_reply(BROWSER_TAB_CLOSE));
    };
    match reply.result.map_err(browser_error)? {
        BrowserServiceReply::Admin {
            reply: BrowserAdminReply::Ok,
        } => Ok(ActOutcome {
            text: input.get("tab").and_then(Value::as_i64).map_or_else(
                || "closed your browser tab".to_owned(),
                |tab| format!("closed your browser tab {tab}"),
            ),
            data: json!({"closed": true}),
            undo: None,
        }),
        BrowserServiceReply::View { .. }
        | BrowserServiceReply::Call { .. }
        | BrowserServiceReply::Control { .. }
        | BrowserServiceReply::Tab { .. }
        | BrowserServiceReply::Subscribed { .. }
        | BrowserServiceReply::Still { .. }
        | BrowserServiceReply::Admin {
            reply: BrowserAdminReply::Opened { .. },
        }
        | BrowserServiceReply::Ok => Err(unexpected_reply(BROWSER_TAB_CLOSE)),
    }
}

fn render_tab_move(
    reply: Reply,
    input: &Value,
    _ctx: &RenderCtx,
) -> Result<ActOutcome, SurfaceError> {
    let Reply::Browser { reply } = reply else {
        return Err(unexpected_reply(BROWSER_TAB_MOVE));
    };
    match reply.result.map_err(browser_error)? {
        BrowserServiceReply::Admin {
            reply: BrowserAdminReply::Ok,
        } => {
            let tab = input.get("tab").and_then(Value::as_i64).unwrap_or(0);
            let to = input.get("to").and_then(Value::as_i64).unwrap_or(0);
            Ok(ActOutcome {
                text: format!("moved browser tab {tab} to position {to}"),
                data: json!({"moved": true, "tab": tab, "to": to}),
                undo: None,
            })
        }
        BrowserServiceReply::View { .. }
        | BrowserServiceReply::Call { .. }
        | BrowserServiceReply::Control { .. }
        | BrowserServiceReply::Tab { .. }
        | BrowserServiceReply::Subscribed { .. }
        | BrowserServiceReply::Still { .. }
        | BrowserServiceReply::Admin {
            reply: BrowserAdminReply::Opened { .. },
        }
        | BrowserServiceReply::Ok => Err(unexpected_reply(BROWSER_TAB_MOVE)),
    }
}
