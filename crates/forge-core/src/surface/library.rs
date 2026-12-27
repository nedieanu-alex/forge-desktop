use serde_json::{Value, json};

use super::approval::Intent;
use super::catalogue::{cut, input_project, read_outcome, unexpected_reply};
use super::error::{SurfaceError, SurfaceErrorCode};
use super::exposure::{Exposure, NotForAgents};
use super::schema::{Prop, Schema, Ty};
use super::sessions::{PROJECT, SESSION_CONFIGURE, TEXT_CAP_BYTES};
use super::spec::{
    ActOutcome, ActionSpec, BindCtx, Class, EventSpec, ReadOutcome, RenderCtx, ResourceSpec, Scope,
    Undo,
};
use crate::Event;
use crate::ProjectId;
use crate::acp::AgentId;
use crate::agent::{AgentMode, EffortLevel, ModelId};
use crate::engine::EngineKind;
use crate::hydra::{EngineSpec, PAIR_HEADS_MAX, PAIR_ROLES_MAX, RecipeId, RoleId};
use crate::ipc::{Reply, Request};
use crate::ipc_m8::{
    CallRefusal, LibraryCall, LibraryReply, PairCall, PairDoc, PairReply, RoleDoc,
    SKILLS_MISSING_KIND, SkillDoc, SkillName, SkillsMissingEvent, Where,
};
use crate::views_m8::{PackItem, PackRow, PairRow, RoleRow, SkillGap, SkillGapWhy, SkillRow};

pub const FEATURE: &str = "library";
pub const SKILLS: &str = "skills";
pub const SKILL: &str = "skill";
pub const SKILL_SAVE: &str = "skill.save";
pub const SKILL_REMOVE: &str = "skill.remove";
pub const SKILL_RESTORE: &str = "skill.restore";
pub const ROLES: &str = "roles";
pub const ROLE: &str = "role";
pub const ROLE_SAVE: &str = "role.save";
pub const ROLE_REMOVE: &str = "role.remove";
pub const ROLE_RESTORE: &str = "role.restore";
pub const SKILL_CHANGED: &str = "skill.changed";
pub const ROLE_CHANGED: &str = "role.changed";
pub const PAIR_CHANGED: &str = "pair.changed";
pub const PAIRS: &str = "pairs";
pub const PAIR_SAVE: &str = "pair.save";
pub const PAIR_REMOVE: &str = "pair.remove";
pub const PAIR_RESTORE: &str = "pair.restore";
pub const PAIR_OPTIONS: &str = "pair.options";
pub const PACKS: &str = "packs";
pub const PACK: &str = "pack";
pub const PACK_SET: &str = "pack.set";
pub const SKILLS_PAGE: &str = "Settings › Skills";

pub const LATER: &[&str] = &[];
pub const PAIRS_PAGE: &str = "Settings › Agents and pairs";

pub const SKILL_TEXT_MAX_BYTES: usize = 32 * 1024;
pub const SKILL_DESCRIPTION_MAX_BYTES: usize = 300;
pub const ROLE_PROMPT_MAX_BYTES: usize = 8 * 1024;
const MORE_LINE_BYTES: usize = 160;
const ROLE_LINE_CHARS: usize = 90;

const NAME: Prop = Prop {
    name: "name",
    ty: Ty::Str { max_len: 48 },
    required: true,
    help: "skill name: a-z, 0-9 and hyphens, starts with a letter",
};

const DESCRIPTION: Prop = Prop {
    name: "description",
    ty: Ty::Str { max_len: 300 },
    required: true,
    help: "one line: what the skill is for and when to use it",
};

const TEXT: Prop = Prop {
    name: "text",
    ty: Ty::Str { max_len: 32_768 },
    required: true,
    help: "the skill's Markdown, up to 32 KiB",
};

const AT: Prop = Prop {
    name: "at",
    ty: Ty::Enum(&["project", "yours"]),
    required: false,
    help: "project (default, this project's .forge folder) or yours (the app-wide folder; the user allows it on a card)",
};

const ROLE_AT: Prop = Prop {
    name: "at",
    ty: Ty::Enum(&["project", "yours"]),
    required: false,
    help: "yours (default, every project; the user allows it on a card) or project (only this one)",
};

const ROLE_SKILLS: Prop = Prop {
    name: "skills",
    ty: Ty::StrList {
        max_items: 64,
        max_len: 200,
    },
    required: false,
    help: "the only skills this agent gets; [\"*\"] every one that is on; left out: unchanged",
};

pub const UNKNOWN_SKILL_NEXT: &str = "use names from forge_read(\"skills\"), or a pack's from forge_read(\"packs\") and forge_read(\"pack\", {\"id\": …})";

const REV: Prop = Prop {
    name: "rev",
    ty: Ty::Int {
        min: 0,
        max: i64::MAX,
    },
    required: false,
    help: "the rev you read; refused as stale if the file changed since",
};

const SOURCE: Prop = Prop {
    name: "source",
    ty: Ty::Enum(&["all", "project", "yours", "pack"]),
    required: false,
    help: "which folder to list, or pack for the packs that are on; default all",
};

const PACK_ID: Prop = Prop {
    name: "id",
    ty: Ty::Str { max_len: 32 },
    required: true,
    help: "pack id as `packs` lists it",
};

const PACK_ON: Prop = Prop {
    name: "on",
    ty: Ty::Bool,
    required: true,
    help: "true turns the pack on for this project, false off",
};

const ROLE_ID: Prop = Prop {
    name: "id",
    ty: Ty::Str { max_len: 24 },
    required: true,
    help: "role id: 2-24 characters of a-z, 0-9 and hyphens, starts with a letter",
};

const ROLE_NAME: Prop = Prop {
    name: "name",
    ty: Ty::Str { max_len: 60 },
    required: true,
    help: "the name people see",
};

const PURPOSE: Prop = Prop {
    name: "purpose",
    ty: Ty::Str { max_len: 200 },
    required: true,
    help: "one line: what a head with this role does",
};

const PROMPT: Prop = Prop {
    name: "prompt",
    ty: Ty::Str { max_len: 8_192 },
    required: true,
    help: "the role's instructions, up to 8 KiB",
};

const EDIT: Prop = Prop {
    name: "edit",
    ty: Ty::Bool,
    required: false,
    help: "may edit files; default false",
};

const INDEX: Prop = Prop {
    name: "index",
    ty: Ty::Bool,
    required: false,
    help: "may use the code index; default true",
};

const MCP: Prop = Prop {
    name: "mcp",
    ty: Ty::Bool,
    required: false,
    help: "may use MCP servers; default false",
};

const MODE: Prop = Prop {
    name: "mode",
    ty: Ty::Enum(&["build", "plan", "ask"]),
    required: false,
    help: "default mode; default build",
};

const PAIR_ID: Prop = Prop {
    name: "id",
    ty: Ty::Str { max_len: 24 },
    required: true,
    help: "pair id as `pairs` lists it",
};

const PAIR_DOC: Prop = Prop {
    name: "doc",
    ty: Ty::Str { max_len: 16_384 },
    required: false,
    help: "the pair as JSON (id, label, lead, roles, max_heads); or use the flat inputs instead",
};

const PAIR_NEW_ID: Prop = Prop {
    name: "id",
    ty: Ty::Str { max_len: 24 },
    required: false,
    help: "pair id: a-z, 0-9 and hyphens",
};

const PAIR_LABEL: Prop = Prop {
    name: "label",
    ty: Ty::Str { max_len: 60 },
    required: false,
    help: "the name people see; default the id",
};

const PAIR_LEAD: Prop = Prop {
    name: "lead",
    ty: Ty::Str { max_len: 120 },
    required: false,
    help: "the lead's engine words, e.g. \"claude opus high\" (see pair.options)",
};

const PAIR_ROLES: Prop = Prop {
    name: "roles",
    ty: Ty::StrList {
        max_items: 6,
        max_len: 160,
    },
    required: false,
    help: "one line per head role: \"<role id>=<engine words>\", e.g. \"worker=codex gpt-5 medium\"",
};

const PAIR_MAX_HEADS: Prop = Prop {
    name: "max_heads",
    ty: Ty::Int { min: 1, max: 8 },
    required: false,
    help: "live heads at most; default the number of roles",
};

const PAIR_EXAMPLE: &str = r#"{"id": "plan-build", "label": "Claude plans, Codex builds", "lead": "claude opus high", "roles": ["worker=codex gpt-5 medium", "reviewer=claude sonnet medium"], "max_heads": 2}"#;

/// Effort words a single trailing spec word is read as; anything else is a model id.
pub const EFFORT_WORDS: &[&str] = &["minimal", "low", "medium", "high", "xhigh", "max"];
const DEFAULT_WORD: &str = "default";

pub static RESOURCES: [ResourceSpec; 8] = [
    ResourceSpec {
        id: SKILLS,
        feature: FEATURE,
        help: "this project's skills, yours and those of packs that are on, minus any off",
        label: "Show skills",
        scope: Scope::Project,
        params: Schema {
            props: &[SOURCE, PROJECT],
        },
        fields: &["name", "description", "at", "off", "tokens", "rev"],
        bind: bind_skills,
        render: render_skills,
    },
    ResourceSpec {
        id: SKILL,
        feature: FEATURE,
        help: "one skill's text and rev; yours wins over the project's, both over a pack's",
        label: "Read a skill",
        scope: Scope::Project,
        params: Schema {
            props: &[NAME, PROJECT],
        },
        fields: &["name", "description", "at", "off", "tokens", "rev", "text"],
        bind: bind_skill,
        render: render_skill,
    },
    ResourceSpec {
        id: ROLES,
        feature: FEATURE,
        help: "agent roles: built-in, the project's, yours, and those of packs that are on",
        label: "Show agent roles",
        scope: Scope::Project,
        params: Schema { props: &[PROJECT] },
        fields: &[
            "id", "name", "purpose", "at", "edit", "index", "mcp", "mode", "rev", "skills",
            "missing",
        ],
        bind: bind_roles,
        render: render_roles,
    },
    ResourceSpec {
        id: ROLE,
        feature: FEATURE,
        help: "one agent role's prompt, tools and rev",
        label: "Read an agent role",
        scope: Scope::Project,
        params: Schema {
            props: &[ROLE_ID, PROJECT],
        },
        fields: &[
            "id", "name", "purpose", "at", "edit", "index", "mcp", "mode", "rev", "skills",
            "missing", "prompt",
        ],
        bind: bind_role,
        render: render_role,
    },
    ResourceSpec {
        id: PAIRS,
        feature: FEATURE,
        help: "Hydra pairs: the built-in ones and those people saved",
        label: "Show pairs",
        scope: Scope::App,
        params: Schema { props: &[] },
        fields: &[
            "id",
            "label",
            "built_in",
            "lead",
            "roles",
            "max_heads",
            "rev",
        ],
        bind: bind_pairs,
        render: render_pairs,
    },
    ResourceSpec {
        id: PAIR_OPTIONS,
        feature: FEATURE,
        help: "what a Hydra pair can bind: role ids, engines, models, limits, an example",
        label: "Pair options",
        scope: Scope::App,
        params: Schema { props: &[PROJECT] },
        fields: &["roles", "engines", "limits"],
        bind: bind_pair_options,
        render: render_pair_options,
    },
    ResourceSpec {
        id: PACKS,
        feature: FEATURE,
        help: "ready-made skill packs that ship with Forge, and whether each is on here",
        label: "Show skill packs",
        scope: Scope::Project,
        params: Schema { props: &[PROJECT] },
        fields: &[
            "id",
            "label",
            "description",
            "source",
            "licence",
            "version",
            "on",
            "skills",
            "roles",
        ],
        bind: bind_packs,
        render: render_packs,
    },
    ResourceSpec {
        id: PACK,
        feature: FEATURE,
        help: "what is inside one skill pack: its skills, roles and licence",
        label: "Show a skill pack",
        scope: Scope::Project,
        params: Schema {
            props: &[PACK_ID, PROJECT],
        },
        fields: &[
            "id",
            "label",
            "on",
            "source",
            "url",
            "licence",
            "version",
            "note",
            "skills",
            "roles",
            "licence_text",
        ],
        bind: bind_pack,
        render: render_pack,
    },
];

pub static ACTIONS: [ActionSpec; 10] = [
    ActionSpec {
        id: SKILL_SAVE,
        feature: FEATURE,
        help: "create, write or replace a skill; yours (app-wide) asks the user with a card",
        label: "Save a skill",
        class: Class::Write,
        scope: Scope::Project,
        input: Schema {
            props: &[NAME, DESCRIPTION, TEXT, AT, REV, PROJECT],
        },
        output: "name, rev",
        example: r##"{"name": "review-checklist", "description": "Review a diff before merging", "text": "# Review\n- read the diff"}"##,
        errors: &[
            SurfaceErrorCode::BadInput,
            SurfaceErrorCode::NotAllowed,
            SurfaceErrorCode::NeedsGrant,
            SurfaceErrorCode::Stale,
        ],
        undo: Undo::None,
        bind: bind_skill_save,
        render: render_saved,
        self_service: false,
        person: None,
    },
    ActionSpec {
        id: SKILL_REMOVE,
        feature: FEATURE,
        help: "move a skill to the trash folder; the undo restores it",
        label: "Move a skill to trash",
        class: Class::Write,
        scope: Scope::Project,
        input: Schema {
            props: &[NAME, AT, PROJECT],
        },
        output: "name",
        example: r#"{"name": "review-checklist"}"#,
        errors: &[
            SurfaceErrorCode::BadInput,
            SurfaceErrorCode::NotAllowed,
            SurfaceErrorCode::NeedsGrant,
            SurfaceErrorCode::NotFound,
        ],
        undo: Undo::Token,
        bind: bind_skill_remove,
        render: render_removed,
        self_service: false,
        person: None,
    },
    ActionSpec {
        id: SKILL_RESTORE,
        feature: FEATURE,
        help: "bring a skill back from the trash folder",
        label: "Restore a skill",
        class: Class::Write,
        scope: Scope::Project,
        input: Schema {
            props: &[NAME, AT, PROJECT],
        },
        output: "name, rev",
        example: r#"{"name": "review-checklist"}"#,
        errors: &[
            SurfaceErrorCode::BadInput,
            SurfaceErrorCode::NotAllowed,
            SurfaceErrorCode::NeedsGrant,
            SurfaceErrorCode::NotFound,
        ],
        undo: Undo::None,
        bind: bind_skill_restore,
        render: render_restored,
        self_service: false,
        person: None,
    },
    ActionSpec {
        id: ROLE_SAVE,
        feature: FEATURE,
        help: "create or replace an agent role; all projects asks the user, or at project",
        label: "Save an agent role",
        class: Class::Write,
        scope: Scope::Project,
        input: Schema {
            props: &[
                ROLE_ID,
                ROLE_NAME,
                PURPOSE,
                PROMPT,
                EDIT,
                INDEX,
                MCP,
                MODE,
                ROLE_SKILLS,
                ROLE_AT,
                REV,
                PROJECT,
            ],
        },
        output: "id, rev",
        example: r#"{"id": "docs-writer", "name": "Docs writer", "purpose": "Keeps the docs true", "prompt": "Read the code, then fix the docs.", "edit": true}"#,
        errors: &[
            SurfaceErrorCode::BadInput,
            SurfaceErrorCode::NotAllowed,
            SurfaceErrorCode::NeedsGrant,
            SurfaceErrorCode::Stale,
        ],
        undo: Undo::None,
        bind: bind_role_save,
        render: render_saved,
        self_service: false,
        person: None,
    },
    ActionSpec {
        id: ROLE_REMOVE,
        feature: FEATURE,
        help: "move an agent role to the trash folder; the undo restores it",
        label: "Move a role to trash",
        class: Class::Write,
        scope: Scope::Project,
        input: Schema {
            props: &[ROLE_ID, AT, PROJECT],
        },
        output: "id",
        example: r#"{"id": "docs-writer"}"#,
        errors: &[
            SurfaceErrorCode::BadInput,
            SurfaceErrorCode::NotAllowed,
            SurfaceErrorCode::NeedsGrant,
            SurfaceErrorCode::NotFound,
        ],
        undo: Undo::Token,
        bind: bind_role_remove,
        render: render_removed,
        self_service: false,
        person: None,
    },
    ActionSpec {
        id: ROLE_RESTORE,
        feature: FEATURE,
        help: "bring an agent role back from the trash folder",
        label: "Restore a role",
        class: Class::Write,
        scope: Scope::Project,
        input: Schema {
            props: &[ROLE_ID, AT, PROJECT],
        },
        output: "id, rev",
        example: r#"{"id": "docs-writer"}"#,
        errors: &[
            SurfaceErrorCode::BadInput,
            SurfaceErrorCode::NotAllowed,
            SurfaceErrorCode::NeedsGrant,
            SurfaceErrorCode::NotFound,
        ],
        undo: Undo::None,
        bind: bind_role_restore,
        render: render_restored,
        self_service: false,
        person: None,
    },
    ActionSpec {
        id: PAIR_SAVE,
        feature: FEATURE,
        help: "set up a Hydra pair: create or replace one (lead and head roles); asks the user",
        label: "Save a pair",
        class: Class::Write,
        scope: Scope::App,
        input: Schema {
            props: &[
                PAIR_NEW_ID,
                PAIR_LABEL,
                PAIR_LEAD,
                PAIR_ROLES,
                PAIR_MAX_HEADS,
                PAIR_DOC,
                REV,
            ],
        },
        output: "id, rev, warnings",
        example: PAIR_EXAMPLE,
        errors: &[
            SurfaceErrorCode::BadInput,
            SurfaceErrorCode::NeedsApproval,
            SurfaceErrorCode::NotAllowed,
            SurfaceErrorCode::Stale,
        ],
        undo: Undo::None,
        bind: bind_pair_save,
        render: render_pair_saved,
        self_service: false,
        person: Some(PAIRS_PAGE),
    },
    ActionSpec {
        id: PAIR_REMOVE,
        feature: FEATURE,
        help: "remove a Hydra pair, saved or built-in; asks the user",
        label: "Remove a pair",
        class: Class::Destructive,
        scope: Scope::App,
        input: Schema { props: &[PAIR_ID] },
        output: "id",
        example: r#"{"id": "my-pair"}"#,
        errors: &[
            SurfaceErrorCode::BadInput,
            SurfaceErrorCode::NeedsApproval,
            SurfaceErrorCode::NotAllowed,
            SurfaceErrorCode::NotFound,
        ],
        undo: Undo::None,
        bind: bind_pair_remove,
        render: render_pair_removed,
        self_service: false,
        person: Some(PAIRS_PAGE),
    },
    ActionSpec {
        id: PAIR_RESTORE,
        feature: FEATURE,
        help: "bring back the built-in Hydra pairs that were removed; asks the user",
        label: "Restore built-in pairs",
        class: Class::Write,
        scope: Scope::App,
        input: Schema { props: &[] },
        output: "ids",
        example: "{}",
        errors: &[
            SurfaceErrorCode::NeedsApproval,
            SurfaceErrorCode::NotAllowed,
        ],
        undo: Undo::None,
        bind: bind_pair_restore,
        render: render_pair_restored,
        self_service: false,
        person: Some(PAIRS_PAGE),
    },
    ActionSpec {
        id: PACK_SET,
        feature: FEATURE,
        help: "turn a ready-made skill pack on or off here; an agent's request asks the user",
        label: "Switch a skill pack",
        class: Class::Write,
        scope: Scope::Project,
        input: Schema {
            props: &[PACK_ID, PACK_ON, PROJECT],
        },
        output: "id, on",
        example: r#"{"id": "seo", "on": true}"#,
        errors: &[
            SurfaceErrorCode::BadInput,
            SurfaceErrorCode::NotAllowed,
            SurfaceErrorCode::NeedsGrant,
            SurfaceErrorCode::NotFound,
        ],
        undo: Undo::None,
        bind: bind_pack_set,
        render: render_pack_set,
        self_service: false,
        person: Some(SKILLS_PAGE),
    },
];

pub static EVENTS: [EventSpec; 4] = [
    EventSpec {
        topic: SKILL_CHANGED,
        feature: FEATURE,
        help: "a skill was saved, removed or restored; carries no file text",
        hub_kind: SKILL_CHANGED,
        render: render_skill_changed,
    },
    EventSpec {
        topic: ROLE_CHANGED,
        feature: FEATURE,
        help: "a role was saved, removed or restored; carries no file text",
        hub_kind: ROLE_CHANGED,
        render: render_role_changed,
    },
    EventSpec {
        topic: PAIR_CHANGED,
        feature: FEATURE,
        help: "a Hydra pair was saved, removed or restored",
        hub_kind: PAIR_CHANGED,
        render: render_pair_changed,
    },
    EventSpec {
        topic: SKILLS_MISSING_KIND,
        feature: FEATURE,
        help: "an agent started without a skill it lists; once per project and agent",
        hub_kind: SKILLS_MISSING_KIND,
        render: render_skills_missing,
    },
];

fn render_skills_missing(event: &Event) -> Option<String> {
    let note: SkillsMissingEvent = serde_json::from_value(event.payload.clone()).ok()?;
    let gaps: Vec<String> = note.missing.iter().map(gap_word).collect();
    Some(format!(
        "agent {} started without: {}",
        note.agent.as_str(),
        cut(&gaps.join(", "), 200)
    ))
}

fn render_skill_changed(event: &Event) -> Option<String> {
    render_library_event("skill", event)
}

fn render_role_changed(event: &Event) -> Option<String> {
    render_library_event("role", event)
}

fn render_pair_changed(event: &Event) -> Option<String> {
    render_library_event("pair", event)
}

fn render_library_event(word: &str, event: &Event) -> Option<String> {
    let id = event.payload.get("id")?.as_str()?;
    let change = event.payload.get("change")?.as_str()?;
    let at = event.payload.get("at")?.as_str()?;
    let by = event
        .payload
        .get("by")
        .and_then(Value::as_str)
        .map(|by| format!(" by {}", cut(by, 40)))
        .unwrap_or_default();
    Some(format!("{word}: {} {change} ({at}){by}", cut(id, 48)))
}

fn project_of(input: &Value, ctx: &BindCtx) -> ProjectId {
    input_project(input).unwrap_or(ctx.project)
}

fn str_of<'a>(input: &'a Value, name: &str) -> &'a str {
    input.get(name).and_then(Value::as_str).unwrap_or_default()
}

fn flag_of(input: &Value, name: &str, default: bool) -> bool {
    input.get(name).and_then(Value::as_bool).unwrap_or(default)
}

fn rev_of(input: &Value) -> Option<u64> {
    input
        .get("rev")
        .and_then(Value::as_i64)
        .and_then(|rev| u64::try_from(rev).ok())
}

fn at_of(input: &Value, ctx: &BindCtx) -> Where {
    match input.get("at").and_then(Value::as_str) {
        Some("yours") => Where::Yours,
        Some(_) | None => Where::Project(project_of(input, ctx)),
    }
}

fn at_word(at: Where) -> &'static str {
    match at {
        Where::Project(_) => "project",
        Where::Yours => "yours",
    }
}

fn bad(id: &str, message: impl Into<String>, example: &str) -> SurfaceError {
    SurfaceError {
        code: SurfaceErrorCode::BadInput,
        message: message.into(),
        valid: Vec::new(),
        example: Some(format!("forge_do(\"{id}\", {example})")),
        next: None,
    }
}

fn skill_name(input: &Value, id: &str) -> Result<SkillName, SurfaceError> {
    let raw = str_of(input, "name");
    SkillName::try_from(raw).map_err(|err| {
        bad(
            id,
            format!("`name` {err}: {}", cut(raw, 60)),
            r#"{"name": "review-checklist"}"#,
        )
    })
}

fn role_id(input: &Value, id: &str) -> Result<RoleId, SurfaceError> {
    let raw = str_of(input, "id");
    let parsed = RoleId::try_from(raw).map_err(|err| {
        bad(
            id,
            format!("`id` {err}: {}", cut(raw, 60)),
            r#"{"id": "docs-writer"}"#,
        )
    })?;
    if raw.len() < 2 {
        return Err(bad(
            id,
            "`id` must be at least 2 characters",
            r#"{"id": "docs-writer"}"#,
        ));
    }
    Ok(parsed)
}

fn bind_skills(params: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(Request::Library {
        call: LibraryCall::Skills {
            project: project_of(params, ctx),
        },
    })
}

fn bind_skill(params: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(Request::Library {
        call: LibraryCall::Skill {
            project: project_of(params, ctx),
            name: skill_name(params, SKILL_SAVE)?,
        },
    })
}

fn bind_roles(params: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(Request::Library {
        call: LibraryCall::Roles {
            project: project_of(params, ctx),
        },
    })
}

fn bind_role(params: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(Request::Library {
        call: LibraryCall::Role {
            project: project_of(params, ctx),
            id: role_id(params, ROLE_SAVE)?,
        },
    })
}

fn bind_skill_save(input: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(Request::Library {
        call: LibraryCall::SkillSave {
            at: at_of(input, ctx),
            doc: SkillDoc {
                name: skill_name(input, SKILL_SAVE)?,
                description: str_of(input, "description").to_owned(),
                text: str_of(input, "text").to_owned(),
            },
            rev: rev_of(input),
        },
    })
}

fn bind_skill_remove(input: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(Request::Library {
        call: LibraryCall::SkillRemove {
            at: at_of(input, ctx),
            name: skill_name(input, SKILL_REMOVE)?,
        },
    })
}

fn bind_skill_restore(input: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(Request::Library {
        call: LibraryCall::SkillRestore {
            at: at_of(input, ctx),
            name: skill_name(input, SKILL_RESTORE)?,
        },
    })
}

fn bind_role_save(input: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    let mode = match input.get("mode").and_then(Value::as_str) {
        Some("plan") => AgentMode::Plan,
        Some("ask") => AgentMode::Ask,
        Some(_) | None => AgentMode::Build,
    };
    let skills = input.get("skills").and_then(Value::as_array).map(|names| {
        names
            .iter()
            .filter_map(Value::as_str)
            .map(|name| name.trim().to_owned())
            .filter(|name| !name.is_empty())
            .collect()
    });
    let at = match input.get("at").and_then(Value::as_str) {
        Some("project") => Where::Project(project_of(input, ctx)),
        Some(_) | None => Where::Yours,
    };
    Ok(Request::Library {
        call: LibraryCall::RoleSave {
            at,
            doc: RoleDoc {
                id: role_id(input, ROLE_SAVE)?,
                name: str_of(input, "name").to_owned(),
                purpose: str_of(input, "purpose").to_owned(),
                prompt: str_of(input, "prompt").to_owned(),
                edit: flag_of(input, "edit", false),
                index: flag_of(input, "index", true),
                mcp: flag_of(input, "mcp", false),
                mode,
                skills,
            },
            rev: rev_of(input),
        },
    })
}

fn bind_role_remove(input: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(Request::Library {
        call: LibraryCall::RoleRemove {
            at: at_of(input, ctx),
            id: role_id(input, ROLE_REMOVE)?,
        },
    })
}

fn bind_role_restore(input: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(Request::Library {
        call: LibraryCall::RoleRestore {
            at: at_of(input, ctx),
            id: role_id(input, ROLE_RESTORE)?,
        },
    })
}

fn teach(id: &str, refusal: CallRefusal) -> SurfaceError {
    let roles = id.starts_with("role");
    let (page, list) = if roles {
        ("Agents and pairs", ROLES)
    } else if id.starts_with(PACK) {
        ("Skills", PACKS)
    } else {
        ("Skills", SKILLS)
    };
    let (code, message, next) = match refusal {
        CallRefusal::NotFound { what } => (
            SurfaceErrorCode::NotFound,
            format!("{} was not found", cut(&what, 120)),
            Some(format!("forge_read(\"{list}\")")),
        ),
        CallRefusal::Exists { what } => (
            SurfaceErrorCode::BadInput,
            format!("{} already exists", cut(&what, 120)),
            Some(format!("forge_read(\"{list}\")")),
        ),
        CallRefusal::Stale { current } => (
            SurfaceErrorCode::Stale,
            format!("it changed since you read it; it is now at rev {current}"),
            Some(format!(
                "forge_read(\"{}\") for the current rev, then save again with it",
                if roles { ROLE } else { SKILL }
            )),
        ),
        CallRefusal::PeopleOnly { why } => (
            SurfaceErrorCode::NotAllowed,
            cut(&why, 200),
            Some(format!(
                "save it with \"at\": \"project\", or ask the user (Settings › {page})"
            )),
        ),
        CallRefusal::Invalid { field, why } => (
            SurfaceErrorCode::BadInput,
            format!("`{}`: {}", cut(&field, 40), cut(&why, 160)),
            (field == "skills").then(|| UNKNOWN_SKILL_NEXT.to_owned()),
        ),
        CallRefusal::TooLarge { what, max_bytes } => (
            SurfaceErrorCode::BadInput,
            format!("{} is larger than {max_bytes} bytes", cut(&what, 80)),
            Some("shorten it and save again".to_owned()),
        ),
        CallRefusal::Busy { what } => (SurfaceErrorCode::Busy, cut(&what, 160), None),
        CallRefusal::Failed { what, detail } => (
            SurfaceErrorCode::Internal,
            format!("{} failed: {}", cut(&what, 80), cut(&detail, 160)),
            None,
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

fn reply_of(reply: Reply, id: &str) -> Result<LibraryReply, SurfaceError> {
    match reply {
        Reply::Library {
            reply: LibraryReply::Refused(refusal),
        } => Err(teach(id, refusal)),
        Reply::Library { reply } => Ok(reply),
        _ => Err(unexpected_reply(id)),
    }
}

fn tokens_word(tokens: u32) -> String {
    format!("~{tokens} tokens")
}

fn render_skills(
    reply: Reply,
    params: &Value,
    ctx: &RenderCtx,
) -> Result<ReadOutcome, SurfaceError> {
    let LibraryReply::Skills(rows) = reply_of(reply, SKILLS)? else {
        return Err(unexpected_reply(SKILLS));
    };
    let source = params
        .get("source")
        .and_then(Value::as_str)
        .unwrap_or("all");
    let rows: Vec<_> = rows
        .into_iter()
        .filter(|row| source == "all" || skill_at(row) == source)
        .collect();
    let mut text = format!("{SKILLS} · {} skills", rows.len());
    let mut cut_rows = 0;
    for row in &rows {
        let off = if row.off { " · off here" } else { "" };
        let line = format!(
            "{} · {} · {}{off} · rev {} — {}",
            row.name.as_str(),
            skill_from(row),
            tokens_word(row.tokens),
            row.rev,
            cut(&row.description, 80)
        );
        if text.len() + 1 + line.len() > TEXT_CAP_BYTES - MORE_LINE_BYTES {
            cut_rows += 1;
            continue;
        }
        text.push('\n');
        text.push_str(&line);
    }
    if cut_rows > 0 {
        text.push_str(&format!(
            "\n… {cut_rows} more: forge_read(\"{SKILLS}\", {{\"format\": \"json\"}})"
        ));
    }
    let data: Vec<Value> = rows.iter().map(skill_data).collect();
    Ok(read_outcome(
        text,
        json!({"skills": data}),
        params,
        ctx,
        None,
    ))
}

fn render_skill(
    reply: Reply,
    params: &Value,
    ctx: &RenderCtx,
) -> Result<ReadOutcome, SurfaceError> {
    let LibraryReply::Skill(view) = reply_of(reply, SKILL)? else {
        return Err(unexpected_reply(SKILL));
    };
    let row = &view.row;
    let head = format!(
        "skill {} · {} · {} · rev {}\n{}\n",
        row.name.as_str(),
        skill_from(row),
        tokens_word(row.tokens),
        row.rev,
        cut(&row.description, 200)
    );
    let room = TEXT_CAP_BYTES - MORE_LINE_BYTES - head.len();
    let mut end = view.text.len().min(room);
    while !view.text.is_char_boundary(end) {
        end -= 1;
    }
    let more = (end < view.text.len()).then(|| {
        format!(
            "{} more bytes: forge_read(\"{SKILL}\", {{\"name\": \"{}\", \"format\": \"json\"}})",
            view.text.len() - end,
            row.name.as_str()
        )
    });
    let text = format!("{head}{}", &view.text[..end]);
    let mut data = skill_data(row);
    data["text"] = json!(view.text);
    Ok(read_outcome(text, data, params, ctx, more))
}

fn skill_at(row: &SkillRow) -> &'static str {
    row.at.map_or("pack", at_word)
}

fn skill_from(row: &SkillRow) -> String {
    row.pack
        .as_ref()
        .map_or_else(|| skill_at(row).to_owned(), |id| format!("pack {id}"))
}

fn skill_data(row: &SkillRow) -> Value {
    let mut data = json!({
        "name": row.name.as_str(),
        "description": row.description,
        "at": skill_at(row),
        "off": row.off,
        "tokens": row.tokens,
        "rev": row.rev,
    });
    if let Some(pack) = &row.pack {
        data["pack"] = json!(pack);
    }
    data
}

fn role_at(row: &RoleRow) -> &'static str {
    let none = if row.pack.is_some() {
        "pack"
    } else {
        "built-in"
    };
    row.at.map_or(none, at_word)
}

fn mode_word(mode: AgentMode) -> &'static str {
    match mode {
        AgentMode::Build => "build",
        AgentMode::Plan => "plan",
        AgentMode::Ask => "ask",
    }
}

fn role_data(row: &crate::views_m8::RoleRow) -> Value {
    let mut data = json!({
        "id": row.id.as_str(),
        "name": row.name,
        "purpose": row.purpose,
        "at": role_at(row),
        "edit": row.edit,
        "index": row.index,
        "mcp": row.mcp,
        "mode": mode_word(row.mode),
        "rev": row.rev,
    });
    if let Some(pack) = &row.pack {
        data["pack"] = json!(pack);
    }
    if let Some(skills) = &row.skills {
        data["skills"] = json!(skills);
    }
    if !row.missing.is_empty() {
        data["missing"] = json!(row.missing);
    }
    data
}

fn gap_word(gap: &SkillGap) -> String {
    let why = match (gap.why, &gap.pack) {
        (SkillGapWhy::Off, _) => "switched off".to_owned(),
        (SkillGapWhy::PackOff, Some(pack)) => format!("pack {pack} is off"),
        (SkillGapWhy::PackOff, None) => "its pack is off".to_owned(),
        (SkillGapWhy::Gone, _) => "gone".to_owned(),
    };
    let also = if gap.also_off {
        ", and switched off"
    } else {
        ""
    };
    format!("{} ({why}{also})", cut(&gap.name, 48))
}

fn skills_note(row: &RoleRow) -> String {
    let Some(skills) = &row.skills else {
        return "skills: every one that is on".to_owned();
    };
    let mut note = format!("skills: {}", cut(&skills.join(", "), 400));
    if !row.missing.is_empty() {
        let gaps: Vec<String> = row.missing.iter().map(gap_word).collect();
        note.push_str(&format!(
            "; not usable here: {}",
            cut(&gaps.join(", "), 400)
        ));
    }
    note
}

fn tools_word(row: &crate::views_m8::RoleRow) -> String {
    let mut tools = Vec::new();
    for (on, name) in [(row.edit, "edit"), (row.index, "index"), (row.mcp, "mcp")] {
        if on {
            tools.push(name);
        }
    }
    if tools.is_empty() {
        "read-only".to_owned()
    } else {
        tools.join("+")
    }
}

fn render_roles(
    reply: Reply,
    params: &Value,
    ctx: &RenderCtx,
) -> Result<ReadOutcome, SurfaceError> {
    let LibraryReply::Roles(rows) = reply_of(reply, ROLES)? else {
        return Err(unexpected_reply(ROLES));
    };
    let mut text = format!("{ROLES} · {} roles", rows.len());
    let mut cut_rows = 0;
    for row in &rows {
        let mut line = format!(
            "{} · {} · {} · {} — {}",
            row.id.as_str(),
            role_at(row),
            tools_word(row),
            mode_word(row.mode),
            cut(&row.purpose, ROLE_LINE_CHARS)
        );
        if let Some(skills) = &row.skills {
            line.push_str(&format!(" · {} skills", skills.len()));
            if !row.missing.is_empty() {
                line.push_str(&format!(", {} not usable here", row.missing.len()));
            }
        }
        if text.len() + 1 + line.len() > TEXT_CAP_BYTES - MORE_LINE_BYTES {
            cut_rows += 1;
            continue;
        }
        text.push('\n');
        text.push_str(&line);
    }
    if cut_rows > 0 {
        text.push_str(&format!(
            "\n… {cut_rows} more: forge_read(\"{ROLES}\", {{\"format\": \"json\"}})"
        ));
    }
    let data: Vec<Value> = rows.iter().map(role_data).collect();
    Ok(read_outcome(
        text,
        json!({"roles": data}),
        params,
        ctx,
        None,
    ))
}

fn render_role(reply: Reply, params: &Value, ctx: &RenderCtx) -> Result<ReadOutcome, SurfaceError> {
    let LibraryReply::Role(view) = reply_of(reply, ROLE)? else {
        return Err(unexpected_reply(ROLE));
    };
    let row = &view.row;
    let head = format!(
        "role {} · {} · {} · {} · rev {}\n{}\n{}\n",
        row.id.as_str(),
        row.at.map_or_else(
            || format!("{} (read-only)", role_at(row)),
            |at| at_word(at).to_owned()
        ),
        tools_word(row),
        mode_word(row.mode),
        row.rev,
        cut(&row.purpose, 200),
        skills_note(row)
    );
    let room = TEXT_CAP_BYTES - MORE_LINE_BYTES - head.len();
    let mut end = view.prompt.len().min(room);
    while !view.prompt.is_char_boundary(end) {
        end -= 1;
    }
    let more = (end < view.prompt.len()).then(|| {
        format!(
            "{} more bytes: forge_read(\"{ROLE}\", {{\"id\": \"{}\", \"format\": \"json\"}})",
            view.prompt.len() - end,
            row.id.as_str()
        )
    });
    let text = format!("{head}{}", &view.prompt[..end]);
    let mut data = role_data(row);
    data["prompt"] = json!(view.prompt);
    Ok(read_outcome(text, data, params, ctx, more))
}

fn place(at: Where, ctx: &RenderCtx) -> String {
    match at {
        Where::Yours => "in your app-wide folder".to_owned(),
        Where::Project(project) => {
            if ctx.only_project == Some(project) {
                String::new()
            } else {
                format!("in project {}", project.0)
            }
        }
    }
}

fn spaced(parts: [String; 2]) -> String {
    parts
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn render_saved(reply: Reply, input: &Value, ctx: &RenderCtx) -> Result<ActOutcome, SurfaceError> {
    let id = if input.get("id").is_some() {
        ROLE_SAVE
    } else {
        SKILL_SAVE
    };
    let LibraryReply::Saved { at, name, rev } = reply_of(reply, id)? else {
        return Err(unexpected_reply(id));
    };
    let kind = if id == ROLE_SAVE { "role" } else { "skill" };
    let text = spaced([format!("saved {kind} {name} (rev {rev})"), place(at, ctx)]);
    Ok(ActOutcome {
        text,
        data: json!({"name": name, "at": at_word(at), "rev": rev}),
        undo: None,
    })
}

fn restore_call(kind: &str, name: &str, at: Where) -> String {
    let (action, field) = if kind == "role" {
        (ROLE_RESTORE, "id")
    } else {
        (SKILL_RESTORE, "name")
    };
    let project = match at {
        Where::Project(project) => format!(", \"project\": {}", project.0),
        Where::Yours => String::new(),
    };
    format!(
        "forge_do(\"{action}\", {{\"{field}\": {}, \"at\": \"{}\"{project}}})",
        json!(name),
        at_word(at)
    )
}

fn render_removed(
    reply: Reply,
    input: &Value,
    ctx: &RenderCtx,
) -> Result<ActOutcome, SurfaceError> {
    let id = if input.get("id").is_some() {
        ROLE_REMOVE
    } else {
        SKILL_REMOVE
    };
    let LibraryReply::Removed { at, name } = reply_of(reply, id)? else {
        return Err(unexpected_reply(id));
    };
    let kind = if id == ROLE_REMOVE { "role" } else { "skill" };
    let text = spaced([
        format!("moved {kind} {name} to the trash folder"),
        place(at, ctx),
    ]);
    Ok(ActOutcome {
        text,
        data: json!({"name": name, "at": at_word(at)}),
        undo: Some(restore_call(kind, &name, at)),
    })
}

fn render_restored(
    reply: Reply,
    input: &Value,
    ctx: &RenderCtx,
) -> Result<ActOutcome, SurfaceError> {
    let id = if input.get("id").is_some() {
        ROLE_RESTORE
    } else {
        SKILL_RESTORE
    };
    let LibraryReply::Restored { at, name } = reply_of(reply, id)? else {
        return Err(unexpected_reply(id));
    };
    let kind = if id == ROLE_RESTORE { "role" } else { "skill" };
    let text = spaced([format!("restored {kind} {name}"), place(at, ctx)]);
    Ok(ActOutcome {
        text,
        data: json!({"name": name, "at": at_word(at)}),
        undo: None,
    })
}

fn pack_id(input: &Value) -> String {
    str_of(input, "id").to_owned()
}

fn bind_packs(params: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(Request::Library {
        call: LibraryCall::Packs {
            project: project_of(params, ctx),
        },
    })
}

fn bind_pack(params: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(Request::Library {
        call: LibraryCall::Pack {
            project: project_of(params, ctx),
            id: pack_id(params),
        },
    })
}

fn bind_pack_set(input: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    let Some(on) = input.get("on").and_then(Value::as_bool) else {
        return Err(bad(
            PACK_SET,
            "`on` is true or false",
            r#"{"id": "seo", "on": true}"#,
        ));
    };
    Ok(Request::Library {
        call: LibraryCall::PackSet {
            project: project_of(input, ctx),
            id: pack_id(input),
            on,
        },
    })
}

pub fn pack_intent(input: &Value) -> Intent {
    let verb = if flag_of(input, "on", false) {
        "Turn on"
    } else {
        "Turn off"
    };
    Intent {
        what: format!(
            "{verb} the `{}` skill pack in this project",
            cut(str_of(input, "id"), 32)
        ),
        targets: Vec::new(),
        undo: Some(format!("Undo: {PACK_SET} with the other value")),
    }
}

fn pack_data(row: &PackRow) -> Value {
    json!({
        "id": row.id,
        "label": row.label,
        "description": row.description,
        "source": row.source,
        "url": row.url,
        "licence": row.licence,
        "version": row.version,
        "icon": row.icon,
        "on": row.on,
        "skills": row.skills,
        "roles": row.roles,
    })
}

fn on_word(on: bool) -> &'static str {
    if on { "on in this project" } else { "off" }
}

fn render_packs(
    reply: Reply,
    params: &Value,
    ctx: &RenderCtx,
) -> Result<ReadOutcome, SurfaceError> {
    let LibraryReply::Packs(rows) = reply_of(reply, PACKS)? else {
        return Err(unexpected_reply(PACKS));
    };
    let mut text = format!("{PACKS} · {} packs", rows.len());
    for row in &rows {
        text.push_str(&format!(
            "\n{} · {} · {} skills · {} {} — {}",
            row.id,
            on_word(row.on),
            row.skills,
            row.source,
            row.licence,
            cut(&row.description, ROLE_LINE_CHARS)
        ));
    }
    text.push_str(&format!(
        "\nnext: forge_read(\"{PACK}\", {{\"id\": \"<id>\"}}) lists what is inside; {PACK_SET} asks the user"
    ));
    let data: Vec<Value> = rows.iter().map(pack_data).collect();
    Ok(read_outcome(
        text,
        json!({"packs": data}),
        params,
        ctx,
        None,
    ))
}

fn render_pack(reply: Reply, params: &Value, ctx: &RenderCtx) -> Result<ReadOutcome, SurfaceError> {
    let LibraryReply::Pack(view) = reply_of(reply, PACK)? else {
        return Err(unexpected_reply(PACK));
    };
    let row = &view.row;
    let mut text = format!(
        "pack {} · {} · {} {} · {} licence\n{}",
        row.id,
        on_word(row.on),
        row.source,
        row.version,
        row.licence,
        cut(&view.note, 200)
    );
    let mut cut_rows = 0;
    for (word, items) in [("skill", &view.skills), ("role", &view.roles)] {
        for item in items {
            let line = format!(
                "{word} {} — {}",
                item.name,
                cut(&item.description, ROLE_LINE_CHARS)
            );
            if text.len() + 1 + line.len() > TEXT_CAP_BYTES - MORE_LINE_BYTES {
                cut_rows += 1;
                continue;
            }
            text.push('\n');
            text.push_str(&line);
        }
    }
    if cut_rows > 0 {
        text.push_str(&format!(
            "\n… {cut_rows} more: forge_read(\"{PACK}\", {{\"id\": \"{}\", \"format\": \"json\"}})",
            row.id
        ));
    }
    let items = |items: &[PackItem]| -> Vec<Value> {
        items
            .iter()
            .map(|item| json!({"name": item.name, "description": item.description}))
            .collect()
    };
    let mut data = pack_data(row);
    data["note"] = json!(view.note);
    data["skills"] = json!(items(&view.skills));
    data["roles"] = json!(items(&view.roles));
    data["licence_text"] = json!(view.licence_text);
    Ok(read_outcome(text, data, params, ctx, None))
}

fn render_pack_set(
    reply: Reply,
    _input: &Value,
    _ctx: &RenderCtx,
) -> Result<ActOutcome, SurfaceError> {
    let LibraryReply::Switched { id, on } = reply_of(reply, PACK_SET)? else {
        return Err(unexpected_reply(PACK_SET));
    };
    let text = if on {
        format!(
            "the {id} skill pack is on in this project\nnext: forge_read(\"{SKILLS}\") lists its skills"
        )
    } else {
        format!("the {id} skill pack is off in this project")
    };
    Ok(ActOutcome {
        text,
        data: json!({"id": id, "on": on}),
        undo: None,
    })
}

#[deny(
    clippy::wildcard_enum_match_arm,
    clippy::match_wildcard_for_single_variants
)]
pub fn exposure(call: &LibraryCall) -> Exposure {
    match call {
        LibraryCall::Skills { .. } => Exposure::Resource(SKILLS),
        LibraryCall::Skill { .. } => Exposure::Resource(SKILL),
        LibraryCall::SkillSave { .. } => Exposure::Action(SKILL_SAVE),
        LibraryCall::SkillRemove { .. } => Exposure::Action(SKILL_REMOVE),
        LibraryCall::SkillRestore { .. } => Exposure::Action(SKILL_RESTORE),
        LibraryCall::Roles { .. } => Exposure::Resource(ROLES),
        LibraryCall::Role { .. } => Exposure::Resource(ROLE),
        LibraryCall::RoleSave { .. } => Exposure::Action(ROLE_SAVE),
        LibraryCall::RoleRemove { .. } => Exposure::Action(ROLE_REMOVE),
        LibraryCall::RoleRestore { .. } => Exposure::Action(ROLE_RESTORE),
        LibraryCall::Packs { .. } => Exposure::Resource(PACKS),
        LibraryCall::Pack { .. } => Exposure::Resource(PACK),
        LibraryCall::PackSet { .. } => Exposure::Action(PACK_SET),
        LibraryCall::SkillImportFind { .. } | LibraryCall::SkillImport { .. } => {
            Exposure::NotForAgents(NotForAgents::PeopleOnly)
        }
    }
}

#[deny(
    clippy::wildcard_enum_match_arm,
    clippy::match_wildcard_for_single_variants
)]
pub fn pairs_exposure(call: &PairCall) -> Exposure {
    match call {
        PairCall::List => Exposure::Resource(PAIRS),
        PairCall::Options { .. } => Exposure::Resource(PAIR_OPTIONS),
        PairCall::Save { .. } => Exposure::Action(PAIR_SAVE),
        PairCall::Remove { .. } => Exposure::Action(PAIR_REMOVE),
        PairCall::Restore => Exposure::Action(PAIR_RESTORE),
    }
}

fn bind_pairs(_params: &Value, _ctx: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(Request::Pairs {
        call: PairCall::List,
    })
}

fn bind_pair_options(params: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    let project = input_project(params).or((ctx.project != ProjectId(0)).then_some(ctx.project));
    Ok(Request::Pairs {
        call: PairCall::Options { project },
    })
}

const FLAT_KEYS: [&str; 5] = ["id", "label", "lead", "roles", "max_heads"];

fn pair_bad(message: String) -> SurfaceError {
    SurfaceError {
        next: Some(format!(
            "forge_read(\"{PAIR_OPTIONS}\") lists the role ids, engines and models"
        )),
        ..bad(PAIR_SAVE, message, PAIR_EXAMPLE)
    }
}

/// Reads engine words as `spec_word` prints them: `<engine> [<acp agent>] [<model>] [<effort>]`.
/// A single word after the engine is an effort when it is one of `EFFORT_WORDS`, else a model;
/// `default` leaves the model or effort to the engine.
pub fn parse_spec_words(text: &str) -> Result<EngineSpec, String> {
    let mut words = text.split_whitespace();
    let Some(first) = words.next() else {
        return Err("give the engine words, e.g. \"codex gpt-5 medium\"".to_owned());
    };
    let engine = serde_json::from_value::<EngineKind>(Value::String(first.to_ascii_lowercase()))
        .map_err(|_| {
            format!(
                "`{}` is not an engine; use one of {}",
                cut(first, 40),
                ENGINE_WORDS.join(", ")
            )
        })?;
    let agent = if engine == EngineKind::Acp {
        let Some(word) = words.next() else {
            return Err("an acp engine needs the agent id next, e.g. \"acp opencode\"".to_owned());
        };
        Some(AgentId::try_from(word).map_err(|err| format!("agent `{}`: {err}", cut(word, 40)))?)
    } else {
        None
    };
    let rest: Vec<&str> = words.collect();
    let (model, effort) = match rest.as_slice() {
        [] => (None, None),
        [one] if EFFORT_WORDS.contains(one) => (None, Some(*one)),
        [one] => (Some(*one), None),
        [model, effort] => (Some(*model), Some(*effort)),
        _ => {
            return Err(format!(
                "`{}` has too many words; at most engine, model and effort",
                cut(text, 60)
            ));
        }
    };
    let model = model
        .filter(|word| *word != DEFAULT_WORD)
        .map(|word| {
            ModelId::try_from(word).map_err(|err| format!("model `{}`: {err}", cut(word, 40)))
        })
        .transpose()?;
    let effort = effort
        .filter(|word| *word != DEFAULT_WORD)
        .map(|word| {
            EffortLevel::try_from(word).map_err(|err| format!("effort `{}`: {err}", cut(word, 40)))
        })
        .transpose()?;
    Ok(EngineSpec {
        engine,
        model,
        effort,
        agent,
    })
}

const ENGINE_WORDS: [&str; 8] = [
    "claude",
    "codex",
    "cursor_agent",
    "opencode",
    "anthropic_api",
    "open_ai_api",
    "ollama",
    "acp",
];

fn flat_pair(input: &Value) -> Result<PairDoc, SurfaceError> {
    let raw_id = str_of(input, "id");
    let id = RecipeId::try_from(raw_id)
        .map_err(|err| pair_bad(format!("`id` {err}: {}", cut(raw_id, 40))))?;
    let lead = input
        .get("lead")
        .and_then(Value::as_str)
        .ok_or_else(|| pair_bad("give the lead's engine words in `lead`".to_owned()))?;
    let lead = parse_spec_words(lead).map_err(|why| pair_bad(format!("`lead`: {why}")))?;
    let lines: Vec<&str> = input
        .get("roles")
        .and_then(Value::as_array)
        .map(|items| items.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    if lines.is_empty() {
        return Err(pair_bad(
            "give at least one head role in `roles`, e.g. [\"worker=codex\"]".to_owned(),
        ));
    }
    let mut roles = std::collections::BTreeMap::new();
    for line in &lines {
        let Some((role, words)) = line.split_once('=') else {
            return Err(pair_bad(format!(
                "`roles` line `{}` needs the form <role id>=<engine words>",
                cut(line, 60)
            )));
        };
        let role = role.trim();
        let role_id = RoleId::try_from(role)
            .map_err(|err| pair_bad(format!("role id `{}`: {err}", cut(role, 30))))?;
        let spec = parse_spec_words(words)
            .map_err(|why| pair_bad(format!("role `{}`: {why}", cut(role, 30))))?;
        if roles.insert(role_id, spec).is_some() {
            return Err(pair_bad(format!(
                "role `{}` is listed twice",
                cut(role, 30)
            )));
        }
    }
    let label = input
        .get("label")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|label| !label.is_empty())
        .unwrap_or(raw_id)
        .to_owned();
    let max_heads = input
        .get("max_heads")
        .and_then(Value::as_u64)
        .and_then(|n| u8::try_from(n).ok())
        .unwrap_or_else(|| u8::try_from(roles.len()).unwrap_or(u8::MAX));
    Ok(PairDoc {
        id,
        label,
        lead,
        roles,
        max_heads,
    })
}

pub fn pair_doc_of(input: &Value) -> Result<PairDoc, SurfaceError> {
    let flat = FLAT_KEYS.iter().any(|key| input.get(key).is_some());
    match (input.get("doc").and_then(Value::as_str), flat) {
        (Some(_), true) => Err(pair_bad(
            "give either `doc` or the flat inputs (id, lead, roles…), not both".to_owned(),
        )),
        (Some(text), false) => serde_json::from_str::<PairDoc>(text).map_err(|err| {
            pair_bad(format!(
                "`doc` is not a pair: {}",
                cut(&err.to_string(), 160)
            ))
        }),
        (None, true) => flat_pair(input),
        (None, false) => Err(pair_bad(
            "give the pair: id, lead and roles (or a `doc`)".to_owned(),
        )),
    }
}

fn bind_pair_save(input: &Value, _ctx: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(Request::Pairs {
        call: PairCall::Save {
            doc: pair_doc_of(input)?,
            rev: rev_of(input),
        },
    })
}

pub fn pair_save_intent(input: &Value) -> Intent {
    let Ok(doc) = pair_doc_of(input) else {
        return Intent {
            what: "Save a Hydra pair (its input does not parse; it will be refused)".to_owned(),
            targets: Vec::new(),
            undo: None,
        };
    };
    let verb = if rev_of(input).is_some() {
        "Replace"
    } else {
        "Save"
    };
    let mut targets = vec![format!("lead: {}", spec_word(&doc.lead))];
    targets.extend(
        doc.roles
            .iter()
            .map(|(id, spec)| format!("role {}: {}", id.as_str(), spec_word(spec))),
    );
    targets.push(format!("up to {} heads at once", doc.max_heads));
    Intent {
        what: format!(
            "{verb} Hydra pair {} \"{}\"",
            doc.id.as_str(),
            cut(&doc.label, ROLE_LINE_CHARS)
        ),
        targets,
        undo: Some(format!("Undo: {PAIR_REMOVE} removes it")),
    }
}

pub fn pair_remove_intent(input: &Value) -> Intent {
    Intent {
        what: format!("Remove Hydra pair {}", cut(str_of(input, "id"), 40)),
        targets: vec![
            "sessions set to this pair get no heads from their next turn".to_owned(),
            format!(
                "refused while pair.default names it; {PAIR_RESTORE} brings built-in pairs back"
            ),
        ],
        undo: None,
    }
}

pub fn pair_restore_intent() -> Intent {
    Intent {
        what: "Restore the built-in Hydra pairs".to_owned(),
        targets: vec!["the built-in pairs you removed show up in the lists again".to_owned()],
        undo: Some(format!("Undo: {PAIR_REMOVE} removes one")),
    }
}

fn bind_pair_restore(_input: &Value, _ctx: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(Request::Pairs {
        call: PairCall::Restore,
    })
}

fn bind_pair_remove(input: &Value, _ctx: &BindCtx) -> Result<Request, SurfaceError> {
    let raw = str_of(input, "id");
    let id = RecipeId::try_from(raw).map_err(|err| {
        bad(
            PAIR_REMOVE,
            format!("`id` {err}: {}", cut(raw, 60)),
            r#"{"id": "my-pair"}"#,
        )
    })?;
    Ok(Request::Pairs {
        call: PairCall::Remove { id },
    })
}

fn pair_reply(reply: Reply, id: &str) -> Result<PairReply, SurfaceError> {
    match reply {
        Reply::Pairs {
            reply: PairReply::Refused(refusal),
        } => {
            let next = match refusal {
                CallRefusal::PeopleOnly { .. } => format!("ask the user ({PAIRS_PAGE})"),
                CallRefusal::Stale { .. } => format!("forge_read(\"{PAIRS}\") for the current rev"),
                _ => format!("forge_read(\"{PAIRS}\")"),
            };
            Err(super::verify::refusal_error(&refusal, Some(next)))
        }
        Reply::Pairs { reply } => Ok(reply),
        _ => Err(unexpected_reply(id)),
    }
}

fn spec_word(spec: &EngineSpec) -> String {
    let engine = serde_json::to_value(spec.engine)
        .ok()
        .and_then(|value| value.as_str().map(str::to_owned))
        .unwrap_or_default();
    let mut parts = vec![engine];
    if let Some(agent) = &spec.agent {
        parts.push(agent.as_str().to_owned());
    }
    if let Some(model) = &spec.model {
        parts.push(model.as_str().to_owned());
    }
    if let Some(effort) = &spec.effort {
        parts.push(effort.as_str().to_owned());
    }
    parts.join(" ")
}

fn pair_data(row: &PairRow) -> Value {
    let roles: serde_json::Map<String, Value> = row
        .roles
        .iter()
        .map(|(id, spec)| (id.as_str().to_owned(), json!(spec_word(spec))))
        .collect();
    let role_specs: serde_json::Map<String, Value> = row
        .roles
        .iter()
        .map(|(id, spec)| (id.as_str().to_owned(), json!(spec)))
        .collect();
    json!({
        "id": row.id.as_str(),
        "label": row.label,
        "built_in": row.built_in,
        "lead": spec_word(&row.lead),
        "lead_spec": row.lead,
        "roles": roles,
        "role_specs": role_specs,
        "max_heads": row.max_heads,
        "rev": row.rev,
    })
}

fn render_pairs(
    reply: Reply,
    params: &Value,
    ctx: &RenderCtx,
) -> Result<ReadOutcome, SurfaceError> {
    let PairReply::Pairs(rows) = pair_reply(reply, PAIRS)? else {
        return Err(unexpected_reply(PAIRS));
    };
    let mut text = format!("{PAIRS} · {} pairs", rows.len());
    let mut cut_rows = 0;
    for row in &rows {
        let roles = row
            .roles
            .iter()
            .map(|(id, _)| id.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        let line = format!(
            "{} · {} · lead {} · up to {} heads · roles {} — {}",
            row.id.as_str(),
            if row.built_in { "built-in" } else { "yours" },
            spec_word(&row.lead),
            row.max_heads,
            roles,
            cut(&row.label, ROLE_LINE_CHARS)
        );
        if text.len() + 1 + line.len() > TEXT_CAP_BYTES - MORE_LINE_BYTES {
            cut_rows += 1;
            continue;
        }
        text.push('\n');
        text.push_str(&line);
    }
    if cut_rows > 0 {
        text.push_str(&format!(
            "\n… {cut_rows} more: forge_read(\"{PAIRS}\", {{\"format\": \"json\"}})"
        ));
    }
    text.push_str(&format!(
        "\nnext: forge_read(\"{PAIR_OPTIONS}\") before {PAIR_SAVE}; {SESSION_CONFIGURE} sets a session's pair"
    ));
    let data: Vec<Value> = rows.iter().map(pair_data).collect();
    Ok(read_outcome(
        text,
        json!({"pairs": data}),
        params,
        ctx,
        None,
    ))
}

fn render_pair_saved(
    reply: Reply,
    _input: &Value,
    _ctx: &RenderCtx,
) -> Result<ActOutcome, SurfaceError> {
    let PairReply::Saved { id, rev, warnings } = pair_reply(reply, PAIR_SAVE)? else {
        return Err(unexpected_reply(PAIR_SAVE));
    };
    let mut text = format!("saved pair {} (rev {rev})", id.as_str());
    for warning in &warnings {
        text.push_str(&format!("\nwarning: {}", cut(warning, 160)));
    }
    text.push_str(&format!(
        "\nnext: forge_do(\"{SESSION_CONFIGURE}\", {{\"pair\": \"{}\"}}) gives a session's lead these heads from its next Build turn",
        id.as_str()
    ));
    Ok(ActOutcome {
        text,
        data: json!({"id": id.as_str(), "rev": rev, "warnings": warnings}),
        undo: None,
    })
}

fn role_line(row: &RoleRow) -> String {
    format!(
        "{} · {} · {} · {}",
        row.id.as_str(),
        role_at(row),
        if row.edit { "edits files" } else { "read-only" },
        cut(&row.purpose, ROLE_LINE_CHARS)
    )
}

fn render_pair_options(
    reply: Reply,
    params: &Value,
    ctx: &RenderCtx,
) -> Result<ReadOutcome, SurfaceError> {
    let PairReply::Options(options) = pair_reply(reply, PAIR_OPTIONS)? else {
        return Err(unexpected_reply(PAIR_OPTIONS));
    };
    let limits = format!(
        "limits: 1 to {PAIR_ROLES_MAX} head roles, max_heads 1 to {PAIR_HEADS_MAX}; ids are a-z, 0-9 and hyphens"
    );
    let words = "engine words: <engine> [<acp agent>] [<model>|default] [<effort>], e.g. \"codex gpt-5 medium\"";
    let example = format!("example: forge_do(\"{PAIR_SAVE}\", {PAIR_EXAMPLE})");
    let tail = format!(
        "a role that is not listed: forge_do(\"{ROLE_SAVE}\") first; the user approves {PAIR_SAVE}"
    );
    let reserved = limits.len() + words.len() + example.len() + tail.len() + 8;
    let budget = TEXT_CAP_BYTES.saturating_sub(reserved);
    let mut text = format!("{PAIR_OPTIONS} · roles a pair can bind (id · where · edits · purpose)");
    let push = |text: &mut String, line: String| {
        if text.len() + 1 + line.len() <= budget {
            text.push('\n');
            text.push_str(&line);
        }
    };
    for row in &options.roles {
        push(&mut text, role_line(row));
    }
    push(
        &mut text,
        "engines (what each pair slot can run):".to_owned(),
    );
    for info in &options.engines {
        push(&mut text, super::engines::engine_line(info));
    }
    for line in [limits, words.to_owned(), example, tail] {
        text.push('\n');
        text.push_str(&line);
    }
    let data = json!({
        "roles": options.roles.iter().map(|row| json!({
            "id": row.id.as_str(),
            "edit": row.edit,
            "purpose": row.purpose,
        })).collect::<Vec<_>>(),
        "engines": options.engines.iter().map(super::engines::engine_data).collect::<Vec<_>>(),
        "limits": {"roles": PAIR_ROLES_MAX, "max_heads": PAIR_HEADS_MAX},
    });
    Ok(read_outcome(text, data, params, ctx, None))
}

fn render_pair_removed(
    reply: Reply,
    _input: &Value,
    _ctx: &RenderCtx,
) -> Result<ActOutcome, SurfaceError> {
    let PairReply::Removed { id } = pair_reply(reply, PAIR_REMOVE)? else {
        return Err(unexpected_reply(PAIR_REMOVE));
    };
    Ok(ActOutcome {
        text: format!("removed pair {}", id.as_str()),
        data: json!({"id": id.as_str()}),
        undo: None,
    })
}

fn render_pair_restored(
    reply: Reply,
    _input: &Value,
    _ctx: &RenderCtx,
) -> Result<ActOutcome, SurfaceError> {
    let PairReply::Restored { ids } = pair_reply(reply, PAIR_RESTORE)? else {
        return Err(unexpected_reply(PAIR_RESTORE));
    };
    let ids: Vec<&str> = ids.iter().map(RecipeId::as_str).collect();
    Ok(ActOutcome {
        text: if ids.is_empty() {
            "every built-in pair is already there".to_owned()
        } else {
            format!("restored {}", ids.join(", "))
        },
        data: json!({"ids": ids}),
        undo: None,
    })
}
