use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::brain;
use super::catalogue::{ReadFormat, catalogue, cut, input_project, snake, unexpected_reply};
use super::editor::{self, EDITOR_FILE_DELETE};
use super::engines::{self, ENGINE_AGENT_ADD, ENGINE_AGENT_REMOVE};
use super::error::{SurfaceError, SurfaceErrorCode, refusal};
use super::evidence::{self, EVIDENCE_INVESTIGATION_DELETE};
use super::exposure::{Exposure, NotForAgents};
use super::goal;
use super::grants::{
    APPROVAL_RULE_ADD, APPROVAL_RULE_REMOVE, APPROVAL_RULES, GRANT_LEADS_SET, GRANT_SET,
    PERSON_PAGE,
};
use super::health::UPDATES_CHECK;
use super::index::{self, INDEX_INSTALL};
use super::info::{INSTALL_MOVE, INSTALL_REMOVE, USAGE_LIMITS_REFRESH};
use super::library::{
    self, PACK_SET, PAIR_REMOVE, PAIR_RESTORE, PAIR_SAVE, ROLE_REMOVE, ROLE_RESTORE, ROLE_SAVE,
    SKILL_REMOVE, SKILL_RESTORE, SKILL_SAVE,
};
use super::mcp::{self, MCP_SERVER_ADD, MCP_SERVER_ENABLE, MCP_SERVER_INSTALL, MCP_SERVER_REMOVE};
use super::pc::{self, PC_USE};
use super::planner::{self, PLANNER_CARD_BRIEF};
use super::plugins::{
    self, DynamicAction, PLUGIN_ENABLE, PLUGIN_INSTALL, PLUGIN_REMOVE, PLUGIN_RESTART,
    PLUGIN_UPDATE, is_dynamic_id, redact_secrets,
};
use super::repo::{self, REPO_DISCARD, REPO_FETCH, REPO_PULL, REPO_PUSH};
use super::schema::{Prop, Schema, Ty};
use super::seo::deep::SEO_DEEP_RUN;
use super::sessions::{
    self, PROJECT, SESSION_CONFIGURE, SESSION_DELETE, SESSION_REWIND, TEXT_CAP_BYTES, TITLE_CHARS,
};
use super::settings::SETTINGS_SET;
use super::spec::{
    ActOutcome, ActionSpec, BindCtx, Class, EventSpec, ReadOutcome, RenderCtx, ResourceSpec, Scope,
    Undo,
};
use super::themes::{self, THEME_INSTALL, THEME_REMOVE};
use super::workflows::{self, WORKFLOW_DELETE, WORKFLOW_START};
use crate::agent::SessionRow;
use crate::hydra::{HeadId, HeadRecord, RoleId};
use crate::ipc::{Reply, Request, SubId};
use crate::ipc_m8::{CallRefusal, RuleCall, RuleDraft, RuleId, RuleReply, RuleScope};
use crate::settings::ASK_BY_SETTING;
use crate::views_m8::RuleRow;
use crate::{Event, ProjectId, SessionId, UnixMs};

pub const FEATURE: &str = "approvals";
pub const APPROVALS: &str = "approvals";
pub const APPROVAL_REQUESTED: &str = "approval.requested";
pub const APPROVAL_DECIDED: &str = "approval.decided";
pub const APPROVAL_EXPIRED: &str = "approval.expired";
pub const RULE_USED: &str = "rule.used";
pub const RULE_CHANGED: &str = "rule.changed";
pub const EVERYTHING: &str = "everything";
pub const AUTO: &str = "auto";
pub const FULL: &str = "full";
pub const FULL_WORDS: &str = "Full control";
pub const FULL_EVERYWHERE: RuleId = RuleId(0);
pub const HIS_PERMISSIONS: RuleId = RuleId(-1);

pub const EXPOSE_LIST: Exposure = Exposure::Resource(APPROVALS);
pub const EXPOSE_DECIDE: Exposure = Exposure::NotForAgents(NotForAgents::PeopleOnly);
pub const EXPOSE_WATCH: Exposure = Exposure::NotForAgents(NotForAgents::WindowHost);

pub const CANT_UNDO: &str = "Can't be undone";
const WHAT_CHARS: usize = 160;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ApprovalId(pub u64);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Intent {
    pub what: String,
    pub targets: Vec<String>,
    pub undo: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AskerHead {
    pub head: HeadId,
    pub lead: SessionId,
    pub slug: String,
    pub role: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Asker {
    pub session: SessionId,
    pub title: String,
    pub engine: String,
    pub model: Option<String>,
    pub head: Option<AskerHead>,
}

impl Asker {
    pub fn from_row(row: &SessionRow, head: Option<&HeadRecord>) -> Self {
        let (engine, _) = sessions::engine_and_model(row);
        Asker {
            session: row.session.id,
            title: row.session.title.clone(),
            engine,
            model: row.settings.model.as_ref().map(|m| m.as_str().to_owned()),
            head: head.map(|record| AskerHead {
                head: record.id,
                lead: record.lead,
                slug: record.slug.as_str().to_owned(),
                role: record.role.as_str().to_owned(),
            }),
        }
    }

    pub fn short(&self) -> String {
        match &self.head {
            Some(head) => format!("head {}", head.slug),
            None => format!("session #{}", self.session.0),
        }
    }

    pub fn label(&self) -> String {
        match &self.head {
            Some(head) => format!("head {} · {} · {}", head.slug, head.role, self.engine),
            None => format!("{} · {}", cut(&self.title, TITLE_CHARS), self.engine),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovalView {
    pub id: ApprovalId,
    pub project: ProjectId,
    pub asker: Asker,
    pub who: String,
    pub action: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exact: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub guarded: bool,
    pub class: Class,
    pub intent: Intent,
    pub waits: String,
    pub created_ms: UnixMs,
}

impl ApprovalView {
    pub fn new(
        id: ApprovalId,
        project: ProjectId,
        asker: Asker,
        spec: &ActionSpec,
        intent: Intent,
        created_ms: UnixMs,
    ) -> Self {
        Self::for_entry(id, project, asker, spec.id, spec.class, intent, created_ms)
    }

    pub fn for_entry(
        id: ApprovalId,
        project: ProjectId,
        asker: Asker,
        action: &str,
        class: Class,
        intent: Intent,
        created_ms: UnixMs,
    ) -> Self {
        ApprovalView {
            id,
            project,
            who: asker.label(),
            waits: format!("waits until {}'s turn ends", asker.short()),
            asker,
            action: action.to_owned(),
            exact: None,
            guarded: false,
            class,
            intent,
            created_ms,
        }
    }

    pub fn guarding(self, guarded: bool) -> Self {
        ApprovalView { guarded, ..self }
    }

    pub fn exactly(self, exact: Option<String>) -> Self {
        ApprovalView { exact, ..self }
    }

    pub fn rule_action(&self) -> &str {
        self.exact.as_deref().unwrap_or(&self.action)
    }

    fn undo_line(&self) -> &str {
        self.intent.undo.as_deref().unwrap_or(CANT_UNDO)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovalDecided {
    pub id: ApprovalId,
    pub allowed: bool,
    pub ok: bool,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
#[serde(tag = "approval_error", content = "detail", rename_all = "snake_case")]
pub enum ApprovalRefusal {
    #[error("approval #{} is not pending", .id.0)]
    NotFound { id: ApprovalId },
    #[error("approval #{} was already {}", .id.0, verdict(.allowed))]
    AlreadyDecided { id: ApprovalId, allowed: bool },
    #[error("approval #{} expired: its turn ended before you answered; nothing ran", .id.0)]
    Expired { id: ApprovalId },
    #[error("approval #{} is still pending: no rule can be saved for it, {why}", .id.0)]
    NoRule { id: ApprovalId, why: String },
}

fn verdict(allowed: &bool) -> &'static str {
    if *allowed { "allowed" } else { "denied" }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "approval_op", rename_all = "snake_case")]
pub enum ApprovalCall {
    List {
        project: Option<ProjectId>,
    },
    Decide {
        id: ApprovalId,
        allow: bool,
        #[serde(default)]
        rule: Option<RuleScope>,
    },
    Watch,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "approval_r", content = "value", rename_all = "snake_case")]
pub enum ApprovalReply {
    List(Vec<ApprovalView>),
    Decided(ApprovalDecided),
    Watching { sub: SubId },
    Refused(ApprovalRefusal),
}

pub fn exposure(call: &ApprovalCall) -> Exposure {
    match call {
        ApprovalCall::List { .. } => EXPOSE_LIST,
        ApprovalCall::Decide { .. } => EXPOSE_DECIDE,
        ApprovalCall::Watch => EXPOSE_WATCH,
    }
}

pub const RULE_DAYS_MAX: u16 = 365;
const DAY_MS: UnixMs = 86_400_000;
const NEVER_RULED: &[&str] = &[
    brain::BRAIN_KEEP,
    SETTINGS_SET,
    GRANT_SET,
    GRANT_LEADS_SET,
    APPROVAL_RULE_ADD,
    APPROVAL_RULE_REMOVE,
    SESSION_CONFIGURE,
    goal::SESSION_GOAL_SET,
    goal::SESSION_GOAL_RESUME,
    PACK_SET,
];

/// They run code, or install or move something on this PC, so no standing rule covers them.
pub const NEVER_RULED_SETUP: &[&str] = &[
    PLUGIN_ENABLE,
    PLUGIN_INSTALL,
    PLUGIN_UPDATE,
    MCP_SERVER_ENABLE,
    MCP_SERVER_INSTALL,
    ENGINE_AGENT_ADD,
    INDEX_INSTALL,
    INSTALL_MOVE,
    PC_USE,
];

const NEVER_RULED_RUNS: &[&str] = &[
    SESSION_CONFIGURE,
    PAIR_SAVE,
    PAIR_REMOVE,
    PAIR_RESTORE,
    goal::SESSION_GOAL_SET,
    goal::SESSION_GOAL_RESUME,
    SEO_DEEP_RUN,
];

/// Write actions that show the person a card every time an agent calls them: setting Forge
/// up for the person who asked. A workflow step never runs them and a phone never approves them.
pub const ASK_ALWAYS: &[&str] = &[
    PAIR_SAVE,
    PAIR_RESTORE,
    SESSION_CONFIGURE,
    goal::SESSION_GOAL_SET,
    goal::SESSION_GOAL_RESUME,
    MCP_SERVER_ENABLE,
    PLUGIN_INSTALL,
    PLUGIN_UPDATE,
    PLUGIN_ENABLE,
    PLUGIN_RESTART,
    PACK_SET,
    PLANNER_CARD_BRIEF,
];

/// Library writes that ask only for the app-wide folder (`at: "yours"`, which is also where
/// `role.save` writes when `at` is left out).
pub const ASKS_FOR_YOURS: &[&str] = &[
    SKILL_SAVE,
    SKILL_REMOVE,
    SKILL_RESTORE,
    ROLE_SAVE,
    ROLE_REMOVE,
    ROLE_RESTORE,
];

/// External and destructive actions that set Forge up. With the ask-always ones and the
/// app-wide library writes, a phone never approves them; a workflow step never runs these
/// or the ask-always ones.
pub const SETUP_ASKS: &[&str] = &[
    MCP_SERVER_REMOVE,
    MCP_SERVER_INSTALL,
    PLUGIN_REMOVE,
    THEME_REMOVE,
    INSTALL_REMOVE,
    INSTALL_MOVE,
    UPDATES_CHECK,
    INDEX_INSTALL,
    ENGINE_AGENT_ADD,
    ENGINE_AGENT_REMOVE,
    PC_USE,
];

pub fn asks_always(id: &str) -> bool {
    ASK_ALWAYS.contains(&id)
}

pub fn asks_for(id: &str, input: &Value) -> bool {
    asks_always(id)
        || (ASKS_FOR_YOURS.contains(&id) && writes_yours(id, input))
        || (id == SETTINGS_SET && super::settings::stores_commands(input))
}

fn writes_yours(id: &str, input: &Value) -> bool {
    let at = input.get("at").and_then(Value::as_str);
    if id == ROLE_SAVE {
        at != Some("project")
    } else {
        at == Some("yours")
    }
}

pub fn sets_forge_up(id: &str) -> bool {
    asks_always(id) || ASKS_FOR_YOURS.contains(&id) || SETUP_ASKS.contains(&id)
}
const NEVER_RULED_FAMILIES: &[&str] = &["approval", "vault", "grant"];
const NEVER_FULL_FAMILIES: &[&str] = &["approval", "vault", "grant", "remote"];

const RULE_ACTION: Prop = Prop {
    name: "action",
    ty: Ty::Str { max_len: 64 },
    required: true,
    help: "the action id the rule allows without asking, e.g. session.delete, everything, full, or auto for ordinary project work in one session",
};

const RULE_ROLE: Prop = Prop {
    name: "role",
    ty: Ty::Str { max_len: 24 },
    required: false,
    help: "only sessions in this role: a head role id, or lead for top-level sessions",
};

const RULE_SESSION: Prop = Prop {
    name: "session",
    ty: Ty::Int {
        min: 1,
        max: i64::MAX,
    },
    required: false,
    help: "only this session; the rule ends with it",
};

const RULE_DAYS: Prop = Prop {
    name: "days",
    ty: Ty::Int {
        min: 1,
        max: RULE_DAYS_MAX as i64,
    },
    required: false,
    help: "the rule ends after this many days; leave out to keep it until removed",
};

const RULE_ID: Prop = Prop {
    name: "id",
    ty: Ty::Int {
        min: 1,
        max: i64::MAX,
    },
    required: true,
    help: "the rule's id from approval.rules",
};

pub static RESOURCES: [ResourceSpec; 2] = [
    ResourceSpec {
        id: APPROVALS,
        feature: FEATURE,
        help: "actions in this project that wait for the user's Allow or Deny",
        label: "Pending approvals",
        scope: Scope::Project,
        params: Schema { props: &[PROJECT] },
        fields: &[
            "id", "class", "who", "action", "intent", "targets", "undo", "waits",
        ],
        bind: bind_list,
        render: render_list,
    },
    ResourceSpec {
        id: APPROVAL_RULES,
        feature: FEATURE,
        help: "standing rules: actions the user allows here without asking each time",
        label: "Show standing rules",
        scope: Scope::Project,
        params: Schema { props: &[PROJECT] },
        fields: &["id", "action", "project", "role", "session", "expires_ms"],
        bind: bind_rules,
        render: render_rules,
    },
];

pub static ACTIONS: [ActionSpec; 2] = [
    ActionSpec {
        id: APPROVAL_RULE_ADD,
        feature: FEATURE,
        help: "allow one asking action in one project without asking each time; people only",
        label: "Add a standing rule",
        class: Class::Admin,
        scope: Scope::Project,
        input: Schema {
            props: &[RULE_ACTION, PROJECT, RULE_ROLE, RULE_SESSION, RULE_DAYS],
        },
        output: "rule",
        example: r#"{"action": "session.delete", "days": 7}"#,
        errors: &[
            SurfaceErrorCode::BadInput,
            SurfaceErrorCode::NotAllowed,
            SurfaceErrorCode::NotFound,
        ],
        undo: Undo::Token,
        bind: bind_rule_add,
        render: render_rule_add,
        self_service: false,
        person: Some(PERSON_PAGE),
    },
    ActionSpec {
        id: APPROVAL_RULE_REMOVE,
        feature: FEATURE,
        help: "remove a standing rule; its action asks again; people only",
        label: "Remove a standing rule",
        class: Class::Admin,
        scope: Scope::App,
        input: Schema { props: &[RULE_ID] },
        output: "id",
        example: r#"{"id": 3}"#,
        errors: &[
            SurfaceErrorCode::BadInput,
            SurfaceErrorCode::NotAllowed,
            SurfaceErrorCode::NotFound,
        ],
        undo: Undo::None,
        bind: bind_rule_remove,
        render: render_rule_remove,
        self_service: false,
        person: Some(PERSON_PAGE),
    },
];

pub static EVENTS: [EventSpec; 5] = [
    EventSpec {
        topic: APPROVAL_REQUESTED,
        feature: FEATURE,
        help: "an agent asked the user to allow an action",
        hub_kind: APPROVAL_REQUESTED,
        render: render_requested,
    },
    EventSpec {
        topic: APPROVAL_DECIDED,
        feature: FEATURE,
        help: "the user allowed or denied an approval; an allowed one carries the result",
        hub_kind: APPROVAL_DECIDED,
        render: render_decided,
    },
    EventSpec {
        topic: APPROVAL_EXPIRED,
        feature: FEATURE,
        help: "an approval expired because the asking turn ended",
        hub_kind: APPROVAL_EXPIRED,
        render: render_expired,
    },
    EventSpec {
        topic: RULE_USED,
        feature: FEATURE,
        help: "a standing rule let an action run without asking (rule, action, session)",
        hub_kind: RULE_USED,
        render: render_rule_used,
    },
    EventSpec {
        topic: RULE_CHANGED,
        feature: FEATURE,
        help: "the user added or removed a standing rule (rule, removed)",
        hub_kind: RULE_CHANGED,
        render: render_rule_changed,
    },
];

pub fn has_intent(id: &str) -> bool {
    matches!(
        id,
        REPO_DISCARD
            | REPO_FETCH
            | REPO_PULL
            | REPO_PUSH
            | EDITOR_FILE_DELETE
            | SESSION_DELETE
            | EVIDENCE_INVESTIGATION_DELETE
            | SESSION_REWIND
            | THEME_INSTALL
            | MCP_SERVER_ADD
            | WORKFLOW_DELETE
            | WORKFLOW_START
            | PAIR_SAVE
            | PAIR_REMOVE
            | PAIR_RESTORE
            | PACK_SET
            | SESSION_CONFIGURE
            | goal::SESSION_GOAL_SET
            | goal::SESSION_GOAL_RESUME
            | MCP_SERVER_ENABLE
            | MCP_SERVER_REMOVE
            | MCP_SERVER_INSTALL
            | PLUGIN_INSTALL
            | PLUGIN_UPDATE
            | PLUGIN_ENABLE
            | PLUGIN_RESTART
            | PLUGIN_REMOVE
            | INDEX_INSTALL
            | ENGINE_AGENT_ADD
            | ENGINE_AGENT_REMOVE
            | THEME_REMOVE
            | INSTALL_REMOVE
            | INSTALL_MOVE
            | UPDATES_CHECK
            | PC_USE
            | USAGE_LIMITS_REFRESH
            | SKILL_SAVE
            | SKILL_REMOVE
            | SKILL_RESTORE
            | ROLE_SAVE
            | ROLE_REMOVE
            | ROLE_RESTORE
            | PLANNER_CARD_BRIEF
            | SEO_DEEP_RUN
            | brain::BRAIN_KEEP
            | brain::BRAIN_REFUSE
            | brain::BRAIN_SWITCH
            | brain::BRAIN_DELETE
            | brain::BRAIN_LEARNING
    )
}

fn named(input: &Value, field: &str) -> String {
    cut(
        input.get(field).and_then(Value::as_str).unwrap_or_default(),
        INPUT_VALUE_CHARS,
    )
}

fn setup_intent(id: &str, input: &Value) -> Intent {
    let what = match id {
        THEME_REMOVE => format!("Remove the theme \"{}\"", named(input, "name")),
        INSTALL_REMOVE => format!(
            "Delete the files of the installed tool {}",
            named(input, "tool")
        ),
        INSTALL_MOVE => format!(
            "Move the installed tool {} to {}",
            named(input, "tool"),
            named(input, "to")
        ),
        UPDATES_CHECK => {
            "Ask GitHub once whether a newer Forge exists (one network call; nothing is downloaded)"
                .to_owned()
        }
        _ => {
            let (kind, name) = if id.starts_with("skill.") {
                ("skill", named(input, "name"))
            } else {
                ("role", named(input, "id"))
            };
            let verb = match id {
                SKILL_SAVE | ROLE_SAVE => "Save",
                SKILL_REMOVE | ROLE_REMOVE => "Move to the trash",
                _ => "Restore from the trash",
            };
            format!("{verb} the {kind} `{name}` in your app-wide {kind}s, used by every project")
        }
    };
    Intent {
        what,
        targets: Vec::new(),
        undo: None,
    }
}

fn deep_intent(input: &Value) -> Intent {
    Intent {
        what: format!(
            "Run a deep audit of site {}: up to eight specialist agents read it, on your plan",
            input
                .get("site")
                .and_then(Value::as_i64)
                .unwrap_or_default()
        ),
        targets: Vec::new(),
        undo: None,
    }
}

pub fn intent(spec: &ActionSpec, input: &Value, ctx: &BindCtx) -> Intent {
    match spec.id {
        SEO_DEEP_RUN => deep_intent(input),
        brain::BRAIN_KEEP
        | brain::BRAIN_REFUSE
        | brain::BRAIN_SWITCH
        | brain::BRAIN_DELETE
        | brain::BRAIN_LEARNING => brain::intent(spec.id, input),
        REPO_DISCARD => repo::discard_intent(input, ctx),
        REPO_FETCH | REPO_PULL | REPO_PUSH => repo::remote_intent(spec.id),
        EDITOR_FILE_DELETE => editor::delete_intent(input),
        SESSION_DELETE => sessions::delete_intent(input, ctx),
        EVIDENCE_INVESTIGATION_DELETE => evidence::delete_intent(input, ctx),
        SESSION_REWIND => sessions::rewind_intent(input, ctx),
        THEME_INSTALL => themes::install_intent(input, ctx),
        MCP_SERVER_ADD => mcp::add_intent(input, ctx),
        WORKFLOW_DELETE => workflows::delete_intent(input, ctx),
        WORKFLOW_START => workflows::start_intent(input, ctx),
        PAIR_SAVE => library::pair_save_intent(input),
        PAIR_REMOVE => library::pair_remove_intent(input),
        PAIR_RESTORE => library::pair_restore_intent(),
        PACK_SET => library::pack_intent(input),
        SETTINGS_SET => super::settings::commands_intent(input),
        SESSION_CONFIGURE => sessions::configure_intent(input, ctx),
        goal::SESSION_GOAL_SET => goal::set_intent(input, ctx),
        goal::SESSION_GOAL_RESUME => goal::resume_intent(ctx),
        PLANNER_CARD_BRIEF => planner::brief_intent(input, ctx),
        MCP_SERVER_ENABLE => mcp::enable_intent(input),
        MCP_SERVER_REMOVE => mcp::remove_intent(input),
        MCP_SERVER_INSTALL => mcp::install_intent(input),
        PLUGIN_INSTALL | PLUGIN_UPDATE | PLUGIN_ENABLE | PLUGIN_RESTART | PLUGIN_REMOVE => {
            plugins::setup_intent(spec.id, input)
        }
        INDEX_INSTALL => index::install_intent(),
        PC_USE => pc::use_intent(input),
        ENGINE_AGENT_ADD => engines::agent_add_intent(input),
        ENGINE_AGENT_REMOVE => engines::agent_remove_intent(input),
        THEME_REMOVE | INSTALL_REMOVE | INSTALL_MOVE | UPDATES_CHECK | SKILL_SAVE
        | SKILL_REMOVE | SKILL_RESTORE | ROLE_SAVE | ROLE_REMOVE | ROLE_RESTORE => {
            setup_intent(spec.id, input)
        }
        _ => Intent {
            what: cut(spec.help, WHAT_CHARS),
            targets: Vec::new(),
            undo: match spec.undo {
                Undo::None => None,
                Undo::Token => Some("Undo: the result names the undo step".to_owned()),
                Undo::Checkpoint => Some("Undo: rewind to a later checkpoint".to_owned()),
            },
        },
    }
}

const INPUT_SHOWN: usize = 8;
const INPUT_NAME_CHARS: usize = 32;
const INPUT_VALUE_CHARS: usize = 80;
const SECRET_NAMES: &[&str] = &["secret", "token", "password", "passwd", "key", "auth"];

pub(crate) fn input_targets(input: &Value) -> Vec<String> {
    let Some(fields) = input.as_object() else {
        return Vec::new();
    };
    let mut targets: Vec<String> = fields
        .iter()
        .take(INPUT_SHOWN)
        .map(|(name, value)| {
            let lower = name.to_ascii_lowercase();
            let text = if SECRET_NAMES.iter().any(|word| lower.contains(word)) {
                "<redacted>".to_owned()
            } else {
                let raw = match value {
                    Value::String(text) => text.clone(),
                    other => other.to_string(),
                };
                cut(&redact_secrets(&raw), INPUT_VALUE_CHARS)
            };
            format!("{}={text}", cut(name, INPUT_NAME_CHARS))
        })
        .collect();
    if fields.len() > INPUT_SHOWN {
        targets.push(format!("… {} more inputs", fields.len() - INPUT_SHOWN));
    }
    targets
}

pub const CARD_LINE_CHARS: usize = 96;
pub const CARD_TEXT_MAX: usize = 4096;

pub fn card_lines(label: &str, text: &str) -> Vec<String> {
    let chars: Vec<char> = format!("{label}: {text}").chars().collect();
    chars
        .chunks(CARD_LINE_CHARS)
        .enumerate()
        .map(|(n, chunk)| {
            let line: String = chunk.iter().collect();
            if n == 0 { line } else { format!("  {line}") }
        })
        .collect()
}

pub fn command_text(command: &str, args: &[String]) -> String {
    let mut line = command.to_owned();
    for arg in args {
        line.push(' ');
        line.push_str(arg);
    }
    line
}

pub fn dynamic_intent(action: &DynamicAction, input: &Value) -> Intent {
    let what = if action.help.is_empty() {
        format!("{} (plugin {})", action.label, action.plugin)
    } else {
        format!(
            "{}: {} (plugin {})",
            action.label, action.help, action.plugin
        )
    };
    Intent {
        what: cut(&what, WHAT_CHARS),
        targets: input_targets(input),
        undo: None,
    }
}

pub fn no_window_for(id: &str, person: Option<&str>) -> SurfaceError {
    refusal(
        SurfaceErrorCode::NeedsApproval,
        format!(
            "`{id}` needs the user's approval and no Forge window is open to ask; ask the user to do it"
        ),
        person.map(str::to_owned),
    )
}

pub fn asks(spec: &ActionSpec) -> bool {
    matches!(spec.class, Class::External | Class::Destructive)
        || ASK_BY_SETTING.iter().any(|(id, _, _)| *id == spec.id)
        || asks_always(spec.id)
}

pub fn stands_for_many(action: &str) -> bool {
    matches!(action, EVERYTHING | AUTO | FULL)
}

pub fn everything_covers(action: &str) -> bool {
    if super::engine_permission::is_engine_action(action) {
        return !super::engine_permission::is_own_tool(action);
    }
    !stands_for_many(action) && rule_refusal(action).is_none()
}

pub fn full_covers(action: &str) -> bool {
    if super::engine_permission::is_engine_action(action) {
        return !super::engine_permission::is_own_tool(action);
    }
    if stands_for_many(action) || action == brain::BRAIN_KEEP {
        return false;
    }
    if is_dynamic_id(action) {
        return true;
    }
    catalogue()
        .action(action)
        .is_ok_and(|spec| spec.class != Class::Admin && !in_family(spec.id, NEVER_FULL_FAMILIES))
}

fn in_family(id: &str, families: &[&str]) -> bool {
    let family = id.split('.').next().unwrap_or(id);
    families.contains(&family.trim_end_matches('s'))
}

pub fn rule_refusal(action: &str) -> Option<String> {
    if stands_for_many(action) {
        return None;
    }
    if super::engine_permission::is_engine_action(action) {
        return super::engine_permission::engine_rule_refusal(action);
    }
    if is_dynamic_id(action) {
        return None;
    }
    let Ok(spec) = catalogue().action(action) else {
        return Some(format!(
            "`{}` is not an action; forge_find lists them",
            cut(action, 64)
        ));
    };
    if spec.class == Class::Admin {
        return Some(format!(
            "`{}` is for people only, and no rule lets an agent do it",
            spec.id
        ));
    }
    if spec.id == PC_USE {
        return Some(format!(
            "`{PC_USE}` lets an agent work in another program on this PC, so it asks every time and no rule covers it"
        ));
    }
    if NEVER_RULED_SETUP.contains(&spec.id) {
        return Some(format!(
            "`{}` runs a program, or installs or moves something on this PC, so it asks every time and no rule covers it",
            spec.id
        ));
    }
    if NEVER_RULED_RUNS.contains(&spec.id) {
        return Some(format!(
            "`{}` changes what a session runs (engine, model, pair and its heads), so it asks every time and no rule covers it",
            spec.id
        ));
    }
    if spec.id == PLANNER_CARD_BRIEF {
        return Some(format!(
            "`{}` changes what a task asks for, so it asks every time and no rule covers it",
            spec.id
        ));
    }
    if NEVER_RULED.contains(&spec.id) || in_family(spec.id, NEVER_RULED_FAMILIES) {
        return Some(format!(
            "`{}` changes settings, permissions, rules or the Vault, which a rule never covers",
            spec.id
        ));
    }
    if !asks(spec) {
        return Some(format!(
            "`{}` never asks, so there is nothing to allow in advance",
            spec.id
        ));
    }
    None
}

pub fn scope_refusal(view: &ApprovalView, scope: RuleScope) -> Option<String> {
    match scope {
        RuleScope::Session | RuleScope::Project => rule_refusal(view.rule_action()),
        RuleScope::FullSession | RuleScope::FullProject if view.guarded => {
            Some("this names Forge's own files, which stay closed under Full control".to_owned())
        }
        RuleScope::FullSession | RuleScope::FullProject => (!full_covers(&view.action))
            .then(|| format!("`{}` asks every time, also under Full control", view.action)),
    }
}

pub fn rule_scopes(view: &ApprovalView) -> Vec<RuleScope> {
    [
        RuleScope::Session,
        RuleScope::Project,
        RuleScope::FullSession,
        RuleScope::FullProject,
    ]
    .into_iter()
    .filter(|scope| scope_refusal(view, *scope).is_none())
    .collect()
}

pub fn rule_draft(view: &ApprovalView, scope: RuleScope) -> RuleDraft {
    let full = matches!(scope, RuleScope::FullSession | RuleScope::FullProject);
    let session = matches!(scope, RuleScope::Session | RuleScope::FullSession);
    let action = if full { FULL } else { view.rule_action() };
    RuleDraft {
        action: action.to_owned(),
        project: view.project,
        role: None,
        session: session.then_some(
            view.asker
                .head
                .as_ref()
                .filter(|_| full)
                .map_or(view.asker.session, |head| head.lead),
        ),
        days: None,
    }
}

pub fn rule_expires(days: Option<u16>, now_ms: UnixMs) -> Option<UnixMs> {
    days.map(|days| now_ms.saturating_add(UnixMs::from(days) * DAY_MS))
}

fn left(ms: UnixMs) -> String {
    const HOUR_MS: UnixMs = 3_600_000;
    match ms {
        ..HOUR_MS => "under an hour".to_owned(),
        HOUR_MS..DAY_MS => format!("{}h", (ms + HOUR_MS - 1) / HOUR_MS),
        _ => format!("{}d", ms.saturating_add(DAY_MS - 1) / DAY_MS),
    }
}

pub fn rule_words(rule: &RuleRow, now_ms: UnixMs) -> String {
    let what = match super::engine_permission::exact_command(&rule.action) {
        _ if rule.action == FULL => FULL_WORDS.to_owned(),
        Some(command) => format!("exactly `{}`", cut(command, WHAT_CHARS)),
        None => format!("`{}`", rule.action),
    };
    if rule.id == HIS_PERMISSIONS {
        return "the assistant's own permissions".to_owned();
    }
    if rule.id == FULL_EVERYWHERE {
        return format!("{what} in all of Forge · until the user turns it off");
    }
    let mut words = format!("{what} in project {}", rule.project.0);
    if let Some(role) = &rule.role {
        words.push_str(&format!(" · role {}", role.as_str()));
    }
    if let Some(session) = rule.session {
        words.push_str(&format!(" · session #{} until it ends", session.0));
    }
    match rule.expires_ms {
        Some(expires) => words.push_str(&format!(" · ends in {}", left(expires - now_ms))),
        None => words.push_str(" · until removed"),
    }
    words
}

pub fn by_rule(rule: &RuleRow, now_ms: UnixMs, outcome: ActOutcome) -> ActOutcome {
    ActOutcome {
        text: format!(
            "ran without asking: standing rule #{} ({}) allows it\n{}",
            rule.id.0,
            rule_words(rule, now_ms),
            outcome.text
        ),
        ..outcome
    }
}

pub fn rule_saved(rule: &RuleRow, now_ms: UnixMs) -> String {
    format!(
        "saved standing rule #{}: {}",
        rule.id.0,
        rule_words(rule, now_ms)
    )
}

fn rules(call: RuleCall) -> Request {
    Request::Rules { call }
}

fn rule_bad(message: String, example: &str) -> SurfaceError {
    SurfaceError {
        code: SurfaceErrorCode::BadInput,
        message,
        valid: Vec::new(),
        example: Some(format!("forge_do(\"{APPROVAL_RULE_ADD}\", {example})")),
        next: None,
    }
}

fn bind_rules(params: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(rules(RuleCall::List {
        project: Some(input_project(params).unwrap_or(ctx.project)),
    }))
}

fn bind_rule_add(input: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    let action = input
        .get("action")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let role = match input.get("role").and_then(Value::as_str) {
        Some(role) => Some(RoleId::try_from(role).map_err(|_| {
            rule_bad(
                format!("`{}` is not a role id", cut(role, 24)),
                r#"{"action": "session.delete", "role": "worker"}"#,
            )
        })?),
        None => None,
    };
    let days = input
        .get("days")
        .and_then(Value::as_u64)
        .map(|days| u16::try_from(days).unwrap_or(u16::MAX));
    Ok(rules(RuleCall::Add {
        draft: RuleDraft {
            action,
            project: input_project(input).unwrap_or(ctx.project),
            role,
            session: input.get("session").and_then(Value::as_i64).map(SessionId),
            days,
        },
    }))
}

fn bind_rule_remove(input: &Value, _ctx: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(rules(RuleCall::Remove {
        id: RuleId(input.get("id").and_then(Value::as_i64).unwrap_or_default()),
    }))
}

fn rule_teach(refusal: CallRefusal) -> SurfaceError {
    let (code, next) = match &refusal {
        CallRefusal::NotFound { .. } => (
            SurfaceErrorCode::NotFound,
            Some(format!("forge_read(\"{APPROVAL_RULES}\") lists the rules")),
        ),
        CallRefusal::PeopleOnly { .. } => (
            SurfaceErrorCode::NotAllowed,
            Some(format!("ask the user ({PERSON_PAGE})")),
        ),
        CallRefusal::Invalid { .. }
        | CallRefusal::Exists { .. }
        | CallRefusal::TooLarge { .. }
        | CallRefusal::Stale { .. } => (SurfaceErrorCode::BadInput, None),
        CallRefusal::Busy { .. } => (SurfaceErrorCode::Busy, None),
        CallRefusal::Failed { .. } => (SurfaceErrorCode::Internal, None),
    };
    let message = match refusal {
        CallRefusal::PeopleOnly { why } => why,
        other => other.to_string(),
    };
    SurfaceError {
        code,
        message,
        valid: Vec::new(),
        example: None,
        next,
    }
}

fn rule_reply(reply: Reply, id: &str) -> Result<RuleReply, SurfaceError> {
    match reply {
        Reply::Rules {
            reply: RuleReply::Refused(refusal),
        } => Err(rule_teach(refusal)),
        Reply::Rules { reply } => Ok(reply),
        _ => Err(unexpected_reply(id)),
    }
}

fn render_rules(
    reply: Reply,
    params: &Value,
    ctx: &RenderCtx,
) -> Result<ReadOutcome, SurfaceError> {
    let RuleReply::Rules(rows) = rule_reply(reply, APPROVAL_RULES)? else {
        return Err(unexpected_reply(APPROVAL_RULES));
    };
    let mut text = APPROVAL_RULES.to_owned();
    if let Some(project) = input_project(params).or(ctx.only_project) {
        text.push_str(&format!(" · project {}", project.0));
    }
    match rows.len() {
        0 => text.push_str(" · none; every asking action waits for the user"),
        n => text.push_str(&format!(" · {n}")),
    }
    let mut cut_rows = 0;
    for rule in &rows {
        let line = format!("#{} {}", rule.id.0, rule_words(rule, ctx.now_ms));
        if text.len() + 1 + line.len() > TEXT_CAP_BYTES - 64 {
            cut_rows += 1;
            continue;
        }
        text.push('\n');
        text.push_str(&line);
    }
    if cut_rows > 0 {
        text.push_str(&format!(
            "\n… {cut_rows} more: forge_read(\"{APPROVAL_RULES}\", {{\"format\": \"json\"}})"
        ));
    }
    if ctx.caller.is_some() {
        text.push_str(&format!(
            "\nonly the user adds or removes rules ({PERSON_PAGE})"
        ));
    }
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

fn render_rule_add(
    reply: Reply,
    _input: &Value,
    ctx: &RenderCtx,
) -> Result<ActOutcome, SurfaceError> {
    let RuleReply::Added(rule) = rule_reply(reply, APPROVAL_RULE_ADD)? else {
        return Err(unexpected_reply(APPROVAL_RULE_ADD));
    };
    Ok(ActOutcome {
        text: rule_saved(&rule, ctx.now_ms),
        data: json!({ "rule": rule }),
        undo: Some(format!(
            "forge_do(\"{APPROVAL_RULE_REMOVE}\", {{\"id\": {}}})",
            rule.id.0
        )),
    })
}

fn render_rule_remove(
    reply: Reply,
    _input: &Value,
    _ctx: &RenderCtx,
) -> Result<ActOutcome, SurfaceError> {
    let RuleReply::Removed { id } = rule_reply(reply, APPROVAL_RULE_REMOVE)? else {
        return Err(unexpected_reply(APPROVAL_RULE_REMOVE));
    };
    Ok(ActOutcome {
        text: format!("removed standing rule #{}; its action asks again", id.0),
        data: json!({ "id": id }),
        undo: None,
    })
}

fn bind_list(params: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(Request::Approval {
        call: ApprovalCall::List {
            project: Some(input_project(params).unwrap_or(ctx.project)),
        },
    })
}

fn row_line(view: &ApprovalView) -> String {
    let mut line = format!(
        "#{} {} · {} · {} · {}",
        view.id.0,
        snake(&view.class),
        view.who,
        cut(&view.intent.what, WHAT_CHARS),
        view.undo_line()
    );
    if !view.intent.targets.is_empty() {
        line.push_str(&format!(" · {}", view.intent.targets.join(", ")));
    }
    line.push_str(&format!(" · {}", view.waits));
    line
}

fn render_list(reply: Reply, params: &Value, ctx: &RenderCtx) -> Result<ReadOutcome, SurfaceError> {
    let Reply::Approval {
        reply: ApprovalReply::List(rows),
    } = reply
    else {
        return Err(unexpected_reply(APPROVALS));
    };
    let mut text = APPROVALS.to_owned();
    if let Some(project) = input_project(params).or(ctx.only_project) {
        text.push_str(&format!(" · project {}", project.0));
    }
    match rows.len() {
        0 => text.push_str(" · none pending"),
        n => text.push_str(&format!(" · {n} pending")),
    }
    text.push_str(&format!(" · rev {}", ctx.rev));
    let mut cut_rows = 0;
    for view in &rows {
        let line = row_line(view);
        if text.len() + 1 + line.len() > TEXT_CAP_BYTES - 64 {
            cut_rows += 1;
            continue;
        }
        text.push('\n');
        text.push_str(&line);
    }
    if cut_rows > 0 {
        text.push_str(&format!(
            "\n… {cut_rows} more: forge_read(\"{APPROVALS}\", {{\"format\": \"json\"}})"
        ));
    }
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

fn view_of(event: &Event) -> Option<ApprovalView> {
    serde_json::from_value(event.payload.get("approval")?.clone()).ok()
}

fn render_requested(event: &Event) -> Option<String> {
    let view = view_of(event)?;
    Some(format!(
        "approval #{} waits for the user · {} · {} · {}",
        view.id.0,
        view.asker.short(),
        snake(&view.class),
        cut(&view.intent.what, WHAT_CHARS)
    ))
}

fn render_decided(event: &Event) -> Option<String> {
    let view = view_of(event)?;
    let allowed = event.payload.get("allowed")?.as_bool()?;
    let tail = match event.payload.get("result").and_then(|r| r.get("text")) {
        Some(Value::String(result)) if allowed => cut(result, WHAT_CHARS),
        Some(_) | None => cut(&view.intent.what, WHAT_CHARS),
    };
    Some(format!(
        "approval #{} {} · {} · {} · {tail}",
        view.id.0,
        verdict(&allowed),
        view.asker.short(),
        view.action
    ))
}

fn render_expired(event: &Event) -> Option<String> {
    let view = view_of(event)?;
    Some(format!(
        "approval #{} expired · {} · {} · the turn ended before the user answered; nothing ran",
        view.id.0,
        view.asker.short(),
        view.action
    ))
}

fn render_rule_used(event: &Event) -> Option<String> {
    let rule = event.payload.get("rule")?.as_i64()?;
    let session = event.payload.get("session")?.as_i64()?;
    let action = event.payload.get("action")?.as_str()?;
    Some(format!(
        "standing rule #{rule} let session #{session} run `{}` without asking",
        cut(action, 64)
    ))
}

pub fn rule_used_payload(rule: RuleId, action: &str, session: SessionId) -> Value {
    json!({ "rule": rule.0, "action": action, "session": session.0 })
}

pub fn rule_changed_payload(rule: &RuleRow, removed: bool) -> Value {
    json!({ "rule": rule, "removed": removed })
}

fn render_rule_changed(event: &Event) -> Option<String> {
    let rule: RuleRow = serde_json::from_value(event.payload.get("rule")?.clone()).ok()?;
    let removed = event.payload.get("removed")?.as_bool()?;
    Some(format!(
        "standing rule #{} {}: {}",
        rule.id.0,
        if removed { "removed" } else { "added" },
        rule_words(&rule, event.at_ms)
    ))
}

pub fn requested_payload(view: &ApprovalView) -> Value {
    json!({ "approval": view })
}

pub fn decided_payload(
    view: &ApprovalView,
    result: Option<&Result<ActOutcome, SurfaceError>>,
) -> Value {
    let result = result.map(|result| match result {
        Ok(outcome) => json!({ "ok": true, "text": outcome.text, "undo": outcome.undo }),
        Err(err) => json!({ "ok": false, "text": err.to_text() }),
    });
    json!({ "approval": view, "allowed": result.is_some(), "result": result })
}

pub fn expired_payload(view: &ApprovalView) -> Value {
    json!({ "approval": view, "reason": "turn_ended" })
}

pub fn decided(
    view: &ApprovalView,
    result: Option<&Result<ActOutcome, SurfaceError>>,
) -> ApprovalDecided {
    let (ok, text) = match result {
        Some(Ok(outcome)) => (true, outcome.text.clone()),
        Some(Err(err)) => (false, err.to_text()),
        None => (false, format!("denied: {}", view.intent.what)),
    };
    ApprovalDecided {
        id: view.id,
        allowed: result.is_some(),
        ok,
        text,
    }
}

pub fn no_window(spec: &ActionSpec) -> SurfaceError {
    no_window_for(spec.id, spec.person)
}

pub fn still_waiting(view: &ApprovalView) -> SurfaceError {
    refusal(
        SurfaceErrorCode::NeedsApproval,
        format!(
            "approval #{} waits for the user: {}",
            view.id.0,
            cut(&view.intent.what, WHAT_CHARS)
        ),
        Some(format!(
            "forge_wait([\"{APPROVAL_DECIDED}\"]) brings the answer and the result; the request expires when your turn ends"
        )),
    )
}

pub fn denied(view: &ApprovalView) -> SurfaceError {
    refusal(
        SurfaceErrorCode::NotAllowed,
        format!(
            "the user denied approval #{}: {}; nothing ran",
            view.id.0,
            lower_first(&cut(&view.intent.what, WHAT_CHARS))
        ),
        Some("carry on without it, or say in your answer why it is needed".to_owned()),
    )
}

pub fn expired(view: &ApprovalView) -> SurfaceError {
    refusal(
        SurfaceErrorCode::NotAllowed,
        format!(
            "approval #{} expired: the turn ended before the user answered; nothing ran",
            view.id.0
        ),
        None,
    )
}

pub fn allowed(view: &ApprovalView, outcome: ActOutcome) -> ActOutcome {
    ActOutcome {
        text: format!("the user allowed approval #{}\n{}", view.id.0, outcome.text),
        ..outcome
    }
}

pub fn with_undo(outcome: &ActOutcome) -> String {
    match &outcome.undo {
        Some(undo) => format!("{}\nundo: {undo}", outcome.text),
        None => outcome.text.clone(),
    }
}

fn lower_first(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_lowercase().chain(chars).collect(),
        None => String::new(),
    }
}

pub fn allowed_notice(view: &ApprovalView, result: &Result<ActOutcome, SurfaceError>) -> String {
    if result.is_ok()
        && let Some(asked) = engine_ask(view)
    {
        return format!("You allowed {} to {asked}", view.asker.short());
    }
    if result.is_ok() && view.action == super::pc::PC_USE {
        let what = lower_first(&view.intent.what);
        return format!("You allowed: {what} ({})", view.asker.short());
    }
    let done = match result {
        Ok(outcome) => {
            let for_agents = outcome.text.find("\nnext: ").unwrap_or(outcome.text.len());
            format!("{} {}", view.asker.short(), &outcome.text[..for_agents])
        }
        Err(err) => format!("it failed: {}", err.message),
    };
    format!(
        "You allowed: {} ({}) · {} → {done}",
        lower_first(&cut(&view.intent.what, WHAT_CHARS)),
        view.asker.short(),
        view.undo_line()
    )
}

fn engine_ask(view: &ApprovalView) -> Option<&str> {
    super::engine_permission::is_engine_action(&view.action)
        .then(|| view.intent.what.split_once(" wants to "))
        .flatten()
        .map(|(_, asked)| asked)
}

pub fn denied_notice(view: &ApprovalView) -> String {
    let who = view.asker.short();
    if let Some(asked) = engine_ask(view) {
        return format!("You did not let {who} {asked}. It was told and carries on without it.");
    }
    format!(
        "You denied: {} ({who}) · {who} was told and carries on without it",
        lower_first(&cut(&view.intent.what, WHAT_CHARS))
    )
}

pub fn expired_notice(view: &ApprovalView) -> String {
    if let Some(asked) = engine_ask(view) {
        return format!(
            "{} asked to {asked}, but its turn ended before you answered. Nothing was run.",
            view.asker.short()
        );
    }
    format!(
        "Expired: {} ({}) · its turn ended before you answered; nothing was changed.",
        lower_first(&cut(&view.intent.what, WHAT_CHARS)),
        view.asker.short()
    )
}
