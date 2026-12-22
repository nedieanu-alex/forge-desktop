use serde_json::{Value, json};

use super::catalogue::{ReadFormat, age, cut, unexpected_reply};
use super::error::{SurfaceError, SurfaceErrorCode, refusal as teaching};
use super::exposure::{Exposure, NotForAgents};
use super::fence::fence_untrusted;
use super::schema::{Prop, Schema, SchemaViolation, Ty};
use super::spec::{
    ActOutcome, ActionSpec, BindCtx, Class, EventSpec, ReadOutcome, RenderCtx, ResourceSpec, Scope,
    Undo,
};
use crate::ipc::{Reply, Request};
use crate::ipc_remote::{
    Ability, AbilitySet, DeviceId, DeviceRow, FileAccess, HOSTS_MAX, Listening, PairingView,
    RemoteCall, RemoteMode, RemoteRefusal, RemoteReply, RemoteStatus, TOKEN_DAYS_MAX,
    TOKEN_DAYS_MIN,
};
use crate::{Event, UnixMs};

pub const FEATURE: &str = "remote";

pub const REMOTE_STATUS: &str = "remote.status";
pub const REMOTE_MODE_SET: &str = "remote.mode.set";
pub const REMOTE_ABILITIES_SET: &str = "remote.abilities.set";
pub const REMOTE_PAIR: &str = "remote.pair";
pub const REMOTE_DEVICE_REVOKE: &str = "remote.device.revoke";
pub const REMOTE_CHANGED: &str = "remote.changed";

pub const EXPOSE_STATUS: Exposure = Exposure::Resource(REMOTE_STATUS);
pub const EXPOSE_MODE_SET: Exposure = Exposure::Action(REMOTE_MODE_SET);
pub const EXPOSE_ABILITIES_SET: Exposure = Exposure::Action(REMOTE_ABILITIES_SET);
pub const EXPOSE_PAIR: Exposure = Exposure::Action(REMOTE_PAIR);
pub const EXPOSE_DEVICE_REVOKE: Exposure = Exposure::Action(REMOTE_DEVICE_REVOKE);

pub const LATER: &[&str] = &[];

pub const PEOPLE_ONLY: &[&str] = &[
    REMOTE_MODE_SET,
    REMOTE_ABILITIES_SET,
    REMOTE_PAIR,
    REMOTE_DEVICE_REVOKE,
];

pub const APP_WIDE_EVENTS: &[&str] = &[REMOTE_CHANGED];

pub const REMOTE_PERSON: &str = "Settings › Remote access";

pub const STATUS_CAP_BYTES: usize = 600;
pub const PHONE_NAMES: &str = "paired phone names";
const NAME_CHARS: usize = 24;
const AGENT_CHARS: usize = 16;
const HOST_CHARS: usize = 253;
const ID_CHARS: usize = 64;
const MODES: &[&str] = &["off", "lan", "tailscale"];
const FILES: &[&str] = &["none", "read", "write"];

const MODE: Prop = Prop {
    name: "mode",
    ty: Ty::Enum(MODES),
    required: true,
    help: "off, lan (Same Wi-Fi) or tailscale",
};

const INTERFACE: Prop = Prop {
    name: "interface",
    ty: Ty::Str { max_len: 64 },
    required: false,
    help: "the network interface to listen on, when several match",
};

const HOSTS: Prop = Prop {
    name: "hosts",
    ty: Ty::StrList {
        max_items: HOSTS_MAX as u32,
        max_len: HOST_CHARS as u32,
    },
    required: false,
    help: "host names a phone may use besides the address; a-z, 0-9, '.' and '-', no wildcards",
};

const PORT: Prop = Prop {
    name: "port",
    ty: Ty::Int {
        min: 1024,
        max: 65535,
    },
    required: false,
    help: "the port to listen on; 47630 by default",
};

const ABILITIES: Prop = Prop {
    name: "abilities",
    ty: Ty::StrList {
        max_items: 6,
        max_len: 16,
    },
    required: true,
    help: "what a paired phone may do: watch, send, stop, seo, approve, terminal",
};

const FILES_PROP: Prop = Prop {
    name: "files",
    ty: Ty::Enum(FILES),
    required: true,
    help: "file access from a phone; only none in this Forge",
};

const TOKEN_DAYS: Prop = Prop {
    name: "token_days",
    ty: Ty::Int {
        min: TOKEN_DAYS_MIN as i64,
        max: TOKEN_DAYS_MAX as i64,
    },
    required: false,
    help: "days a phone stays paired before it pairs again",
};

const DEVICE: Prop = Prop {
    name: "device",
    ty: Ty::Int {
        min: 1,
        max: i64::MAX,
    },
    required: true,
    help: "the paired phone's id from remote.status",
};

const ADMIN_ERRORS: &[SurfaceErrorCode] = &[
    SurfaceErrorCode::BadInput,
    SurfaceErrorCode::NotAllowed,
    SurfaceErrorCode::Unavailable,
];

pub static RESOURCES: [ResourceSpec; 1] = [ResourceSpec {
    id: REMOTE_STATUS,
    feature: FEATURE,
    help: "whether remote access is on and which phones are paired; no addresses or codes",
    label: "Show remote access",
    scope: Scope::App,
    params: Schema::EMPTY,
    fields: &[
        "mode",
        "listening",
        "abilities",
        "files",
        "token_days",
        "devices",
    ],
    bind: bind_status,
    render: render_status,
}];

pub static ACTIONS: [ActionSpec; 4] = [
    ActionSpec {
        id: REMOTE_MODE_SET,
        feature: FEATURE,
        help: "turn remote access off, or on over Same Wi-Fi or Tailscale; people only",
        label: "Switch remote access",
        class: Class::Admin,
        scope: Scope::App,
        input: Schema {
            props: &[MODE, INTERFACE, HOSTS, PORT],
        },
        output: "mode, listening, devices",
        example: r#"{"mode": "tailscale"}"#,
        errors: ADMIN_ERRORS,
        undo: Undo::None,
        bind: bind_mode,
        render: render_changed_reply,
        self_service: false,
        person: Some(REMOTE_PERSON),
    },
    ActionSpec {
        id: REMOTE_ABILITIES_SET,
        feature: FEATURE,
        help: "choose what a paired phone can do; people only",
        label: "Choose what phones can do",
        class: Class::Admin,
        scope: Scope::App,
        input: Schema {
            props: &[ABILITIES, FILES_PROP, TOKEN_DAYS],
        },
        output: "abilities, files, token_days",
        example: r#"{"abilities": ["watch", "send", "stop", "seo"], "files": "none"}"#,
        errors: ADMIN_ERRORS,
        undo: Undo::None,
        bind: bind_abilities,
        render: render_changed_reply,
        self_service: false,
        person: Some(REMOTE_PERSON),
    },
    ActionSpec {
        id: REMOTE_PAIR,
        feature: FEATURE,
        help: "show a one-time pairing code that lives two minutes; people only",
        label: "Show a one-time pairing code",
        class: Class::Admin,
        scope: Scope::App,
        input: Schema::EMPTY,
        output: "expires_ms (the link is for the window only)",
        example: "{}",
        errors: &[
            SurfaceErrorCode::NotAllowed,
            SurfaceErrorCode::Busy,
            SurfaceErrorCode::Unavailable,
        ],
        undo: Undo::None,
        bind: bind_pair,
        render: render_pair,
        self_service: false,
        person: Some(REMOTE_PERSON),
    },
    ActionSpec {
        id: REMOTE_DEVICE_REVOKE,
        feature: FEATURE,
        help: "revoke a paired phone; it is signed out on its next call; people only",
        label: "Revoke a paired phone",
        class: Class::Admin,
        scope: Scope::App,
        input: Schema { props: &[DEVICE] },
        output: "device",
        example: r#"{"device": 3}"#,
        errors: &[SurfaceErrorCode::NotAllowed, SurfaceErrorCode::NotFound],
        undo: Undo::None,
        bind: bind_revoke,
        render: render_revoke,
        self_service: false,
        person: Some(REMOTE_PERSON),
    },
];

pub static EVENTS: [EventSpec; 1] = [EventSpec {
    topic: REMOTE_CHANGED,
    feature: FEATURE,
    help: "remote access mode, a paired phone or what phones may do changed",
    hub_kind: REMOTE_CHANGED,
    render: render_event,
}];

pub fn mode_word(mode: RemoteMode) -> &'static str {
    match mode {
        RemoteMode::Off => "off",
        RemoteMode::Lan => "Same Wi-Fi",
        RemoteMode::Tailscale => "Tailscale",
    }
}

pub fn host_ok(host: &str) -> bool {
    !host.is_empty()
        && host.len() <= HOST_CHARS
        && !host.starts_with(['.', '-'])
        && !host.ends_with(['.', '-'])
        && !host.contains("..")
        && host
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'.' || b == b'-')
}

pub fn check_hosts(hosts: &[String]) -> Result<(), RemoteRefusal> {
    if hosts.len() > HOSTS_MAX {
        return Err(RemoteRefusal::BadHost {
            host: format!("{} names (at most {HOSTS_MAX})", hosts.len()),
        });
    }
    match hosts.iter().find(|host| !host_ok(host)) {
        Some(host) => Err(RemoteRefusal::BadHost {
            host: cut(host, ID_CHARS),
        }),
        None => Ok(()),
    }
}

pub fn changed_payload(change: &str, mode: RemoteMode, devices: usize) -> Value {
    json!({ "change": change, "mode": mode, "devices": devices })
}

fn bad(id: &str, message: String) -> SurfaceError {
    SurfaceError {
        code: SurfaceErrorCode::BadInput,
        message: format!("`{id}`: {message}"),
        valid: Vec::new(),
        example: None,
        next: None,
    }
}

fn text_of<'a>(input: &'a Value, key: &str) -> &'a str {
    input.get(key).and_then(Value::as_str).unwrap_or_default()
}

fn bind_status(_params: &Value, _ctx: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(Request::Remote {
        call: RemoteCall::Status,
    })
}

fn bind_mode(input: &Value, _ctx: &BindCtx) -> Result<Request, SurfaceError> {
    let mode = text_of(input, "mode")
        .parse::<RemoteMode>()
        .map_err(|why| bad(REMOTE_MODE_SET, why))?;
    let hosts: Option<Vec<String>> = input.get("hosts").and_then(Value::as_array).map(|list| {
        list.iter()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect()
    });
    let port = match input.get("port").and_then(Value::as_i64) {
        None => None,
        Some(port) => Some(u16::try_from(port).map_err(|_| {
            SurfaceError::bad_input(
                REMOTE_MODE_SET,
                &SchemaViolation::OutOfRange {
                    field: "port".to_owned(),
                    min: "1024".to_owned(),
                    max: "65535".to_owned(),
                },
                &ACTIONS[0].input,
                ACTIONS[0].example,
            )
        })?),
    };
    Ok(Request::Remote {
        call: RemoteCall::SetMode {
            mode,
            interface: input
                .get("interface")
                .and_then(Value::as_str)
                .map(str::to_owned),
            hosts,
            port,
        },
    })
}

fn bind_abilities(input: &Value, _ctx: &BindCtx) -> Result<Request, SurfaceError> {
    let mut abilities = AbilitySet::none();
    for name in input
        .get("abilities")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
    {
        let ability = name.parse::<Ability>().map_err(|why| SurfaceError {
            valid: Ability::ALL
                .iter()
                .map(|ability| ability.as_str().to_owned())
                .collect(),
            ..bad(REMOTE_ABILITIES_SET, why)
        })?;
        abilities.insert(ability);
    }
    let files = text_of(input, "files")
        .parse::<FileAccess>()
        .map_err(|why| bad(REMOTE_ABILITIES_SET, why))?;
    let token_days = input
        .get("token_days")
        .and_then(Value::as_i64)
        .and_then(|days| u16::try_from(days).ok());
    Ok(Request::Remote {
        call: RemoteCall::SetAbilities {
            abilities,
            files,
            token_days,
        },
    })
}

fn bind_pair(_input: &Value, _ctx: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(Request::Remote {
        call: RemoteCall::Pair,
    })
}

fn bind_revoke(input: &Value, _ctx: &BindCtx) -> Result<Request, SurfaceError> {
    let device = input.get("device").and_then(Value::as_i64).ok_or_else(|| {
        bad(
            REMOTE_DEVICE_REVOKE,
            "field `device` must be an integer".into(),
        )
    })?;
    Ok(Request::Remote {
        call: RemoteCall::Revoke {
            device: DeviceId(device),
        },
    })
}

fn plural(n: usize, one: &str) -> String {
    if n == 1 {
        format!("1 {one}")
    } else {
        format!("{n} {one}s")
    }
}

fn listening_word(listening: &Listening) -> String {
    match listening {
        Listening::Off => "not listening".to_owned(),
        Listening::On { tls: true } => "listening (encrypted)".to_owned(),
        Listening::On { tls: false } => "listening".to_owned(),
        Listening::Waiting { why } => format!("waiting: {}", cut(why, 60)),
    }
}

fn headline(status: &RemoteStatus) -> String {
    let phones = plural(status.devices.len(), "phone");
    if status.mode == RemoteMode::Off {
        return format!(
            "remote: off · only a person turns it on ({REMOTE_PERSON}) · {phones} paired"
        );
    }
    let may: Vec<&str> = status
        .abilities
        .iter()
        .filter(|ability| *ability != Ability::Approve)
        .map(Ability::as_str)
        .collect();
    let may = if may.is_empty() {
        "nothing".to_owned()
    } else {
        may.join(", ")
    };
    let approve = if status.abilities.contains(Ability::Approve) {
        "on"
    } else {
        "off"
    };
    format!(
        "remote: {} · {} · {phones} · a phone may: {may} · approvals from the phone: {approve}",
        mode_word(status.mode),
        listening_word(&status.listening)
    )
}

fn device_line(row: &DeviceRow, now_ms: UnixMs) -> String {
    let state = if row.active { "active" } else { "idle" };
    let seen = match row.last_seen_ms {
        Some(ms) => format!("seen {} ago", age(now_ms, ms)),
        None => "never seen".to_owned(),
    };
    format!(
        "#{} \"{}\" ({}) · {state} · {seen} · expires in {}",
        row.id.0,
        cut(&row.name, NAME_CHARS),
        cut(&row.agent, AGENT_CHARS),
        age(row.expires_ms, now_ms)
    )
}

pub fn status_text(status: &RemoteStatus, now_ms: UnixMs) -> String {
    let mut text = headline(status);
    if status.devices.is_empty() {
        return text;
    }
    let fence_cost = fence_untrusted(PHONE_NAMES, "").len();
    let reserve = 40;
    let mut lines: Vec<String> = Vec::new();
    for row in &status.devices {
        let line = device_line(row, now_ms);
        let body: usize = lines.iter().map(|l| l.len() + 1).sum();
        if text.len() + 1 + fence_cost + body + line.len() + 3 + reserve > STATUS_CAP_BYTES {
            break;
        }
        lines.push(line);
    }
    let left = status.devices.len() - lines.len();
    if !lines.is_empty() {
        text.push('\n');
        text.push_str(&fence_untrusted(PHONE_NAMES, &lines.join("\n")));
        text.truncate(text.trim_end().len());
    }
    if left > 0 {
        text.push_str(&format!("\n… {} more", plural(left, "phone")));
    }
    text
}

pub fn status_data(status: &RemoteStatus) -> Value {
    let (listening, tls) = match &status.listening {
        Listening::Off => ("off", false),
        Listening::On { tls } => ("on", *tls),
        Listening::Waiting { .. } => ("waiting", false),
    };
    let devices: Vec<Value> = status
        .devices
        .iter()
        .map(|row| {
            json!({
                "id": row.id,
                "active": row.active,
                "paired_ms": row.paired_ms,
                "last_seen_ms": row.last_seen_ms,
                "expires_ms": row.expires_ms,
            })
        })
        .collect();
    json!({
        "mode": status.mode,
        "listening": listening,
        "tls": tls,
        "abilities": status.abilities,
        "files": status.files,
        "token_days": status.token_days,
        "devices": devices,
    })
}

fn render_status(
    reply: Reply,
    params: &Value,
    ctx: &RenderCtx,
) -> Result<ReadOutcome, SurfaceError> {
    let status = match reply {
        Reply::Remote {
            reply: RemoteReply::Status(status),
        } => status,
        Reply::Remote {
            reply: RemoteReply::Refused(refusal),
        } => return Err(teach(&refusal, ctx.now_ms)),
        _ => return Err(unexpected_reply(REMOTE_STATUS)),
    };
    let data = status_data(&status);
    let text = if ReadFormat::of(params) == ReadFormat::Json {
        data.to_string()
    } else {
        status_text(&status, ctx.now_ms)
    };
    Ok(ReadOutcome {
        text,
        data,
        rev: ctx.rev,
        more: None,
    })
}

fn render_changed_reply(
    reply: Reply,
    _input: &Value,
    ctx: &RenderCtx,
) -> Result<ActOutcome, SurfaceError> {
    match reply {
        Reply::Remote {
            reply: RemoteReply::Changed(status),
        } => Ok(ActOutcome {
            text: format!("changed · {}", status_text(&status, ctx.now_ms)),
            data: status_data(&status),
            undo: None,
        }),
        Reply::Remote {
            reply: RemoteReply::Refused(refusal),
        } => Err(teach(&refusal, ctx.now_ms)),
        _ => Err(unexpected_reply(REMOTE_MODE_SET)),
    }
}

pub fn pairing_text(view: &PairingView, now_ms: UnixMs) -> String {
    let secs = (view.expires_ms.saturating_sub(now_ms).max(0) + 999) / 1000;
    format!(
        "pairing code ready · expires in {}:{:02}",
        secs / 60,
        secs % 60
    )
}

fn render_pair(reply: Reply, _input: &Value, ctx: &RenderCtx) -> Result<ActOutcome, SurfaceError> {
    match reply {
        Reply::Remote {
            reply: RemoteReply::Pairing(view),
        } => Ok(ActOutcome {
            text: pairing_text(&view, ctx.now_ms),
            data: json!({
                "link": view.link.expose(),
                "expires_ms": view.expires_ms,
                "fingerprint": view.fingerprint,
            }),
            undo: None,
        }),
        Reply::Remote {
            reply: RemoteReply::Refused(refusal),
        } => Err(teach(&refusal, ctx.now_ms)),
        _ => Err(unexpected_reply(REMOTE_PAIR)),
    }
}

fn render_revoke(
    reply: Reply,
    _input: &Value,
    ctx: &RenderCtx,
) -> Result<ActOutcome, SurfaceError> {
    match reply {
        Reply::Remote {
            reply: RemoteReply::Revoked { device },
        } => Ok(ActOutcome {
            text: format!(
                "revoked phone #{}; it is signed out on its next call",
                device.0
            ),
            data: json!({ "device": device }),
            undo: None,
        }),
        Reply::Remote {
            reply: RemoteReply::Refused(refusal),
        } => Err(teach(&refusal, ctx.now_ms)),
        _ => Err(unexpected_reply(REMOTE_DEVICE_REVOKE)),
    }
}

fn render_event(event: &Event) -> Option<String> {
    let change = event.payload.get("change")?.as_str()?;
    let mode = event
        .payload
        .get("mode")
        .and_then(Value::as_str)
        .and_then(|mode| mode.parse::<RemoteMode>().ok())?;
    let devices = event.payload.get("devices")?.as_u64()?;
    Some(format!(
        "remote: {} · {} · {} paired",
        cut(change, 24),
        mode_word(mode),
        plural(usize::try_from(devices).unwrap_or(usize::MAX), "phone")
    ))
}

pub fn teach(refusal: &RemoteRefusal, now_ms: UnixMs) -> SurfaceError {
    match refusal {
        RemoteRefusal::NoInterface {
            mode: RemoteMode::Tailscale,
            valid,
        } => SurfaceError {
            valid: valid.clone(),
            ..teaching(
                SurfaceErrorCode::Unavailable,
                "no Tailscale interface on this computer; install Tailscale and sign in yourself, then choose Tailscale again".to_owned(),
                None,
            )
        },
        RemoteRefusal::NoInterface { valid, .. } => SurfaceError {
            valid: valid.clone(),
            ..teaching(
                SurfaceErrorCode::Unavailable,
                "no interface has a private address; join a Wi-Fi or wired network, then choose Same Wi-Fi again".to_owned(),
                None,
            )
        },
        RemoteRefusal::Several { valid } => SurfaceError {
            valid: valid.clone(),
            ..teaching(
                SurfaceErrorCode::BadInput,
                format!("{} interfaces have private addresses; choose one", valid.len()),
                Some("name it in `interface`".to_owned()),
            )
        },
        RemoteRefusal::PublicAddress { interface } => teaching(
            SurfaceErrorCode::BadInput,
            format!(
                "interface \"{}\" has a public address; Same Wi-Fi listens only on private addresses",
                cut(interface, ID_CHARS)
            ),
            None,
        ),
        RemoteRefusal::BadHost { host } => teaching(
            SurfaceErrorCode::BadInput,
            format!(
                "host name \"{}\" is not allowed; use up to {HOSTS_MAX} names of a-z, 0-9, '.' and '-', no wildcards",
                cut(host, ID_CHARS)
            ),
            None,
        ),
        RemoteRefusal::PortBusy { port } => teaching(
            SurfaceErrorCode::Unavailable,
            format!("port {port} is in use; choose another port"),
            None,
        ),
        RemoteRefusal::TooManyDevices { max } => teaching(
            SurfaceErrorCode::BadInput,
            format!("{max} phones are paired; revoke one first"),
            None,
        ),
        RemoteRefusal::PairingLocked { until_ms } => {
            let minutes = (until_ms.saturating_sub(now_ms).max(0) + 59_999) / 60_000;
            teaching(
                SurfaceErrorCode::Busy,
                format!(
                    "pairing is locked for {minutes} more {} after wrong codes",
                    if minutes == 1 { "minute" } else { "minutes" }
                ),
                None,
            )
        }
        RemoteRefusal::Off => teaching(
            SurfaceErrorCode::NotAllowed,
            "remote access is off; turn it on first".to_owned(),
            Some(format!("a person turns it on in {REMOTE_PERSON}")),
        ),
        RemoteRefusal::NotFound { device, valid } => SurfaceError {
            valid: valid.iter().map(|id| format!("#{}", id.0)).collect(),
            ..teaching(
                SurfaceErrorCode::NotFound,
                format!("no paired phone #{}", device.0),
                Some(format!("forge_read(\"{REMOTE_STATUS}\") lists the paired phones")),
            )
        },
        RemoteRefusal::NotYet { what } => teaching(
            SurfaceErrorCode::Unavailable,
            format!("{} is not in this Forge yet", cut(what, ID_CHARS)),
            None,
        ),
        RemoteRefusal::Unavailable { reason } => teaching(
            SurfaceErrorCode::Unavailable,
            cut(reason, 200),
            None,
        ),
    }
}

pub fn phone_never(id: &str) -> SurfaceError {
    teaching(
        SurfaceErrorCode::NotAllowed,
        format!("\"{}\" is never reachable from a phone", cut(id, ID_CHARS)),
        Some("do it on the desktop".to_owned()),
    )
}

pub fn phone_ability_off(id: &str, ability: Ability) -> SurfaceError {
    if ability == Ability::Approve {
        return phone_approve_off();
    }
    teaching(
        SurfaceErrorCode::NotAllowed,
        format!(
            "\"{}\" is turned off for phones ({REMOTE_PERSON} › What a paired phone can do)",
            cut(id, ID_CHARS)
        ),
        Some(format!("a person ticks \"{ability}\" on the desktop")),
    )
}

pub fn phone_approve_off() -> SurfaceError {
    teaching(
        SurfaceErrorCode::NotAllowed,
        "deciding approvals from a phone is off; decide on the desktop".to_owned(),
        Some(format!(
            "a person can tick \"approve\" in {REMOTE_PERSON} › What a paired phone can do"
        )),
    )
}

pub fn phone_class(id: &str, class: Class) -> SurfaceError {
    let word = match class {
        Class::Read => "read",
        Class::Write => "write",
        Class::External => "external",
        Class::Destructive => "destructive",
        Class::Admin => "admin",
    };
    teaching(
        SurfaceErrorCode::NotAllowed,
        format!(
            "\"{}\" is {word} here; a phone never runs external, destructive or admin entries",
            cut(id, ID_CHARS)
        ),
        Some("do it on the desktop".to_owned()),
    )
}

pub fn exposure(call: &RemoteCall) -> Exposure {
    match call {
        RemoteCall::Status => EXPOSE_STATUS,
        RemoteCall::Settings | RemoteCall::Confirm { .. } => {
            Exposure::NotForAgents(NotForAgents::Admin)
        }
        RemoteCall::SetMode { .. } => EXPOSE_MODE_SET,
        RemoteCall::SetAbilities { .. } => EXPOSE_ABILITIES_SET,
        RemoteCall::Pair => EXPOSE_PAIR,
        RemoteCall::Revoke { .. } => EXPOSE_DEVICE_REVOKE,
    }
}
