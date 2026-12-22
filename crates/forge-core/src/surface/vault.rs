use serde_json::{Value, json};

use super::catalogue::{ReadFormat, age, cut, snake, unexpected_reply};
use super::error::{SurfaceError, SurfaceErrorCode};
use super::exposure::{Exposure, NotForAgents};
use super::schema::Schema;
use super::sessions::TEXT_CAP_BYTES;
use super::spec::{ActionSpec, BindCtx, EventSpec, ReadOutcome, RenderCtx, ResourceSpec, Scope};
use crate::Event;
use crate::ipc::{Reply, Request};
use crate::ipc_m8::{CallRefusal, VaultCall, VaultReply};

pub const FEATURE: &str = "vault";
pub const VAULT: &str = "vault";
pub const VAULT_CHANGED: &str = "vault.changed";
pub const HUB_CHANGED: &str = "vault.changed";

pub const EXPOSE_LIST: Exposure = Exposure::Resource(VAULT);

pub const PEOPLE_ONLY: &str = "the user changes the Vault in the Forge window under Settings › Vault; agents can only read the names with forge_read(\"vault\")";

pub const LATER: &[&str] = &[];

const NAME_CHARS: usize = 64;

pub static ACTIONS: [ActionSpec; 0] = [];

pub static RESOURCES: [ResourceSpec; 1] = [ResourceSpec {
    id: VAULT,
    feature: FEATURE,
    help: "names, kinds, consumers and last use of each secret; never a value",
    label: "Show secret names",
    scope: Scope::App,
    params: Schema::EMPTY,
    fields: &["name", "kind", "consumers", "set_ms", "last_used_ms"],
    bind: bind_list,
    render: render_list,
}];

pub static EVENTS: [EventSpec; 1] = [EventSpec {
    topic: VAULT_CHANGED,
    feature: FEATURE,
    help: "a Vault name was added, changed or removed; never carries a value",
    hub_kind: HUB_CHANGED,
    render: render_changed,
}];

fn bind_list(_params: &Value, _ctx: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(Request::Vault {
        call: VaultCall::List,
    })
}

fn render_list(reply: Reply, params: &Value, ctx: &RenderCtx) -> Result<ReadOutcome, SurfaceError> {
    let Reply::Vault { reply } = reply else {
        return Err(unexpected_reply(VAULT));
    };
    let rows = match reply {
        VaultReply::Names(rows) => rows,
        VaultReply::Refused(refusal) => return Err(refused(&refusal)),
        VaultReply::Saved { .. } | VaultReply::Removed { .. } => {
            return Err(unexpected_reply(VAULT));
        }
    };
    let mut text = format!("{VAULT} · {} names · rev {}", rows.len(), ctx.rev);
    let mut cut_rows = 0;
    for row in &rows {
        let used_by = if row.consumers.is_empty() {
            "no consumers".to_owned()
        } else {
            let names: Vec<String> = row.consumers.iter().cloned().map(String::from).collect();
            format!("used by {}", names.join(", "))
        };
        let last = match row.last_used_ms {
            Some(ms) => format!("last used {} ago", age(ctx.now_ms, ms)),
            None => "never used".to_owned(),
        };
        let line = format!(
            "{} · {} · {used_by} · {last}",
            cut(row.name.as_str(), NAME_CHARS),
            snake(&row.kind)
        );
        if text.len() + 1 + line.len() > TEXT_CAP_BYTES - 128 {
            cut_rows += 1;
            continue;
        }
        text.push('\n');
        text.push_str(&line);
    }
    if cut_rows > 0 {
        text.push_str(&format!(
            "\n… {cut_rows} more: forge_read(\"{VAULT}\", {{\"format\": \"json\"}})"
        ));
    }
    text.push_str("\nvalues never leave the Vault; people change it in Settings › Vault");
    let data = json!({ "rows": rows });
    let text = if ReadFormat::of(params) == ReadFormat::Json {
        data.to_string()
    } else {
        text
    };
    Ok(ReadOutcome {
        text,
        data,
        rev: ctx.rev,
        more: None,
    })
}

fn refused(refusal: &CallRefusal) -> SurfaceError {
    let code = match refusal {
        CallRefusal::PeopleOnly { .. } => SurfaceErrorCode::NotAllowed,
        CallRefusal::NotFound { .. } => SurfaceErrorCode::NotFound,
        CallRefusal::Exists { .. }
        | CallRefusal::Stale { .. }
        | CallRefusal::Invalid { .. }
        | CallRefusal::TooLarge { .. }
        | CallRefusal::Busy { .. }
        | CallRefusal::Failed { .. } => SurfaceErrorCode::BadInput,
    };
    SurfaceError {
        code,
        message: refusal.to_string(),
        valid: Vec::new(),
        example: None,
        next: None,
    }
}

fn render_changed(event: &Event) -> Option<String> {
    let name = event.payload.get("name")?.as_str()?;
    let kind = event.payload.get("kind")?.as_str()?;
    Some(format!(
        "vault: {} ({}) changed",
        cut(name, NAME_CHARS),
        cut(kind, 32)
    ))
}

#[deny(
    clippy::wildcard_enum_match_arm,
    clippy::match_wildcard_for_single_variants
)]
pub fn exposure(call: &VaultCall) -> Exposure {
    match call {
        VaultCall::List => EXPOSE_LIST,
        VaultCall::Put { .. }
        | VaultCall::Replace { .. }
        | VaultCall::SetConsumers { .. }
        | VaultCall::Remove { .. } => Exposure::NotForAgents(NotForAgents::PeopleOnly),
    }
}
