use serde_json::{Value, json};

use super::approval::Intent;
use super::catalogue::{ReadFormat, cut, int_param, snake, unexpected_reply};
use super::error::{SurfaceError, SurfaceErrorCode};
use super::exposure::{Exposure, NotForAgents};
use super::schema::{Prop, Schema, Ty};
use super::sessions::TEXT_CAP_BYTES;
use super::settings::SETTINGS_SET;
use super::spec::{
    ActOutcome, ActionSpec, BindCtx, Class, EventSpec, ReadOutcome, RenderCtx, ResourceSpec, Scope,
    Undo,
};
use crate::ProjectId;
use crate::ipc::{Reply, Request};
use crate::ipc_m8::{CallRefusal, ThemeCall, ThemeKind, ThemeReply};
use crate::settings::BUILTIN_THEMES;
use crate::views_m8::{Appearance, IconSetRow, Origin, Rgb, StoreRow, ThemeRow, ThemeView};

pub const FEATURE: &str = "themes";
pub const THEMES: &str = "themes";
pub const THEME: &str = "theme";
pub const ICONS: &str = "icons";
pub const THEME_IMPORT: &str = "theme.import";
pub const THEME_SEARCH: &str = "theme.search";
pub const THEME_INSTALL: &str = "theme.install";
pub const THEME_REMOVE: &str = "theme.remove";

pub const EXPOSE_THEMES: Exposure = Exposure::Resource(THEMES);
pub const EXPOSE_THEME: Exposure = Exposure::Resource(THEME);
pub const EXPOSE_ICONS: Exposure = Exposure::Resource(ICONS);
pub const EXPOSE_IMPORT: Exposure = Exposure::Action(THEME_IMPORT);
pub const EXPOSE_SEARCH: Exposure = Exposure::Action(THEME_SEARCH);
pub const EXPOSE_INSTALL: Exposure = Exposure::Action(THEME_INSTALL);
pub const EXPOSE_REMOVE: Exposure = Exposure::Action(THEME_REMOVE);

pub const LATER: &[&str] = &[];

const NAME_CHARS: usize = 48;
const MORE_LINE_BYTES: usize = 96;
const PERSON_PAGE: &str = "the user can do this in Settings › Appearance";
const THEME_KEY: &str = "appearance.theme";
const ICONS_KEY: &str = "appearance.icons";

const KINDS: &[&str] = &["theme", "icons"];

const FILTER: Prop = Prop {
    name: "filter",
    ty: Ty::Str { max_len: 64 },
    required: false,
    help: "only names or families containing this text",
};

const AFTER: Prop = Prop {
    name: "after",
    ty: Ty::Int {
        min: 0,
        max: 100_000,
    },
    required: false,
    help: "skip this many rows (from the more: line)",
};

const NAME: Prop = Prop {
    name: "name",
    ty: Ty::Str { max_len: 128 },
    required: true,
    help: "the theme's name, as forge_read(\"themes\") lists it",
};

const KIND: Prop = Prop {
    name: "kind",
    ty: Ty::Enum(KINDS),
    required: false,
    help: "theme (default) or icons for a file icon set",
};

const PATH: Prop = Prop {
    name: "path",
    ty: Ty::Str { max_len: 520 },
    required: true,
    help: "a Zed theme file or folder; icons: the icon set's folder. Agents: inside the project",
};

const QUERY: Prop = Prop {
    name: "query",
    ty: Ty::Str { max_len: 80 },
    required: false,
    help: "a theme or author name; leave it out to see the whole list",
};

const STORE_ID: Prop = Prop {
    name: "id",
    ty: Ty::Str { max_len: 200 },
    required: true,
    help: "an id from theme.search",
};

const REMOVE_NAME: Prop = Prop {
    name: "name",
    ty: Ty::Str { max_len: 128 },
    required: true,
    help: "the theme or icon set to remove",
};

pub static RESOURCES: [ResourceSpec; 3] = [
    ResourceSpec {
        id: THEMES,
        feature: FEATURE,
        help: "colour themes, built-in first: name, light or dark, family, where it came from",
        label: "Show themes",
        scope: Scope::App,
        params: Schema {
            props: &[FILTER, AFTER],
        },
        fields: &["name", "family", "appearance", "author", "strip", "origin"],
        bind: bind_list,
        render: render_themes,
    },
    ResourceSpec {
        id: THEME,
        feature: FEATURE,
        help: "one theme's colours: surfaces, text, accents, syntax and terminal",
        label: "Show a theme's colours",
        scope: Scope::App,
        params: Schema { props: &[NAME] },
        fields: &["row", "tokens"],
        bind: bind_get,
        render: render_theme,
    },
    ResourceSpec {
        id: ICONS,
        feature: FEATURE,
        help: "imported file icon sets",
        label: "Show icon sets",
        scope: Scope::App,
        params: Schema::EMPTY,
        fields: &["name", "author", "icons", "bytes", "origin"],
        bind: bind_icons,
        render: render_icons,
    },
];

pub static ACTIONS: [ActionSpec; 4] = [
    ActionSpec {
        id: THEME_IMPORT,
        feature: FEATURE,
        help: "import a Zed theme file or folder, or an icon set folder, from disk",
        label: "Import a theme",
        class: Class::Write,
        scope: Scope::App,
        input: Schema {
            props: &[PATH, KIND],
        },
        output: "names",
        example: r#"{"path": "design/my-theme.json"}"#,
        errors: &[
            SurfaceErrorCode::BadInput,
            SurfaceErrorCode::NotAllowed,
            SurfaceErrorCode::Unavailable,
        ],
        undo: Undo::None,
        bind: bind_import,
        render: render_imported,
        self_service: false,
        person: Some(PERSON_PAGE),
    },
    ActionSpec {
        id: THEME_SEARCH,
        feature: FEATURE,
        help: "list the themes Forge can download, with author and licence; no network call",
        label: "Find a theme",
        class: Class::Read,
        scope: Scope::App,
        input: Schema {
            props: &[QUERY, KIND],
        },
        output: "ids",
        example: r#"{"query": "dracula"}"#,
        errors: &[SurfaceErrorCode::BadInput, SurfaceErrorCode::Unavailable],
        undo: Undo::None,
        bind: bind_search,
        render: render_found,
        self_service: false,
        person: Some(PERSON_PAGE),
    },
    ActionSpec {
        id: THEME_INSTALL,
        feature: FEATURE,
        help: "download a listed theme by id from its author's GitHub page (asks first)",
        label: "Install a theme",
        class: Class::External,
        scope: Scope::App,
        input: Schema {
            props: &[STORE_ID, KIND],
        },
        output: "names",
        example: r#"{"id": "dracula", "kind": "theme"}"#,
        errors: &[
            SurfaceErrorCode::BadInput,
            SurfaceErrorCode::NeedsApproval,
            SurfaceErrorCode::Unavailable,
        ],
        undo: Undo::None,
        bind: bind_install,
        render: render_installed,
        self_service: false,
        person: Some(PERSON_PAGE),
    },
    ActionSpec {
        id: THEME_REMOVE,
        feature: FEATURE,
        help: "remove an imported theme or icon set; the card names it",
        label: "Remove a theme",
        class: Class::Destructive,
        scope: Scope::App,
        input: Schema {
            props: &[REMOVE_NAME, KIND],
        },
        output: "name",
        example: r#"{"name": "Dracula"}"#,
        errors: &[SurfaceErrorCode::NotAllowed, SurfaceErrorCode::NotFound],
        undo: Undo::None,
        bind: bind_remove,
        render: render_removed,
        self_service: false,
        person: Some("Settings › Appearance › Manage"),
    },
];

pub static EVENTS: [EventSpec; 0] = [];

#[deny(
    clippy::wildcard_enum_match_arm,
    clippy::match_wildcard_for_single_variants
)]
pub fn exposure(call: &ThemeCall) -> Exposure {
    match call {
        ThemeCall::List => EXPOSE_THEMES,
        ThemeCall::Get { .. } => EXPOSE_THEME,
        ThemeCall::Icons => EXPOSE_ICONS,
        ThemeCall::IconSet { .. } => Exposure::NotForAgents(NotForAgents::WindowHost),
        ThemeCall::Import { .. } => EXPOSE_IMPORT,
        ThemeCall::Search { .. } => EXPOSE_SEARCH,
        ThemeCall::Install { .. } => EXPOSE_INSTALL,
        ThemeCall::Remove { .. } => EXPOSE_REMOVE,
    }
}

pub fn install_intent(input: &Value, _ctx: &BindCtx) -> Intent {
    let (word, folder) = match kind_of(input) {
        ThemeKind::Theme => ("theme", "the themes folder"),
        ThemeKind::Icons => ("icon set", "the icon sets folder"),
    };
    Intent {
        what: format!(
            "Download the {word} \"{}\" from its author's GitHub page",
            cut(&text_of(input, "id"), NAME_CHARS)
        ),
        targets: vec![
            "a network download from raw.githubusercontent.com".to_owned(),
            format!(
                "saved into {folder} of the Forge data folder, over one with the same name if there is one"
            ),
        ],
        undo: None,
    }
}

fn text_of(input: &Value, name: &str) -> String {
    input
        .get(name)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_owned()
}

fn kind_of(input: &Value) -> ThemeKind {
    match input.get("kind").and_then(Value::as_str) {
        Some("icons") => ThemeKind::Icons,
        Some(_) | None => ThemeKind::Theme,
    }
}

fn kind_word(kind: ThemeKind) -> &'static str {
    match kind {
        ThemeKind::Theme => "theme",
        ThemeKind::Icons => "icon set",
    }
}

fn bind_list(_params: &Value, _ctx: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(Request::Themes {
        call: ThemeCall::List,
    })
}

fn bind_get(params: &Value, _ctx: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(Request::Themes {
        call: ThemeCall::Get {
            name: text_of(params, "name"),
        },
    })
}

fn bind_icons(_params: &Value, _ctx: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(Request::Themes {
        call: ThemeCall::Icons,
    })
}

fn bind_import(input: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(Request::Themes {
        call: ThemeCall::Import {
            project: (ctx.project != ProjectId(0)).then_some(ctx.project),
            path: text_of(input, "path"),
            kind: kind_of(input),
        },
    })
}

fn bind_search(input: &Value, _ctx: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(Request::Themes {
        call: ThemeCall::Search {
            query: text_of(input, "query"),
        },
    })
}

fn bind_install(input: &Value, _ctx: &BindCtx) -> Result<Request, SurfaceError> {
    if kind_of(input) == ThemeKind::Icons {
        return Err(teach(
            SurfaceErrorCode::BadInput,
            "the list has colour themes only".to_owned(),
            None,
            Some(format!(
                "forge_do(\"{THEME_IMPORT}\", {{\"path\": \"…\", \"kind\": \"icons\"}}) imports an icon set folder"
            )),
        ));
    }
    Ok(Request::Themes {
        call: ThemeCall::Install {
            id: text_of(input, "id"),
            kind: kind_of(input),
        },
    })
}

fn bind_remove(input: &Value, _ctx: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(Request::Themes {
        call: ThemeCall::Remove {
            name: text_of(input, "name"),
            kind: kind_of(input),
        },
    })
}

fn teach(
    code: SurfaceErrorCode,
    message: String,
    example: Option<String>,
    next: Option<String>,
) -> SurfaceError {
    SurfaceError {
        code,
        message,
        valid: Vec::new(),
        example,
        next,
    }
}

fn refusal(refused: CallRefusal) -> SurfaceError {
    let message = refused.to_string();
    match refused {
        CallRefusal::NotFound { .. } => teach(
            SurfaceErrorCode::NotFound,
            message,
            None,
            Some(format!(
                "forge_read(\"{THEMES}\") and forge_read(\"{ICONS}\") list what is installed"
            )),
        ),
        CallRefusal::PeopleOnly { .. } => teach(
            SurfaceErrorCode::NotAllowed,
            message,
            None,
            Some("ask the user (Settings › Appearance), or give a path inside the project".into()),
        ),
        CallRefusal::Invalid { ref field, .. } if field == "name" => teach(
            SurfaceErrorCode::BadInput,
            message,
            None,
            Some(format!(
                "forge_read(\"{THEMES}\") lists the themes; only imported ones can be removed, by a person"
            )),
        ),
        CallRefusal::Invalid { .. } | CallRefusal::Exists { .. } => teach(
            SurfaceErrorCode::BadInput,
            message,
            Some(format!(
                "forge_do(\"{THEME_IMPORT}\", {})",
                json!({"path": "design/my-theme.json"})
            )),
            Some("point `path` at a theme file that exists (project-relative or absolute) and call again".into()),
        ),
        CallRefusal::TooLarge { .. } => teach(
            SurfaceErrorCode::BadInput,
            message,
            None,
            Some("use a smaller file, or ask the user to import it".into()),
        ),
        CallRefusal::Stale { .. } => teach(SurfaceErrorCode::Stale, message, None, None),
        CallRefusal::Busy { .. } => teach(SurfaceErrorCode::Busy, message, None, None),
        CallRefusal::Failed { .. } => teach(
            SurfaceErrorCode::Unavailable,
            message,
            None,
            Some(format!(
                "forge_do(\"{THEME_IMPORT}\", {{\"path\": \"…\"}}) imports a theme file or folder"
            )),
        ),
    }
}

fn reply_of(reply: Reply, id: &str) -> Result<ThemeReply, SurfaceError> {
    match reply {
        Reply::Themes {
            reply: ThemeReply::Refused(refused),
        } => Err(refusal(refused)),
        Reply::Themes { reply } => Ok(reply),
        _ => Err(unexpected_reply(id)),
    }
}

fn dark_or_light(appearance: Appearance) -> &'static str {
    match appearance {
        Appearance::Dark => "dark",
        Appearance::Light => "light",
    }
}

fn origin_word(origin: &Origin) -> String {
    match origin {
        Origin::BuiltIn => "built in".to_owned(),
        Origin::Person => "imported by a person".to_owned(),
        Origin::Store => "downloaded".to_owned(),
        Origin::List => "from the list".to_owned(),
        Origin::Agent { session } => format!("imported by session #{}", session.0),
        Origin::Plugin { id } => format!("plugin {}", cut(id, 32)),
    }
}

fn page(
    mut text: String,
    lines: &[String],
    params: &Value,
    id: &str,
    start: usize,
    ctx: &RenderCtx,
) -> (String, Option<String>, usize) {
    let for_agent = ctx.caller.is_some();
    let mut shown = 0;
    for line in lines {
        if for_agent && text.len() + 1 + line.len() > TEXT_CAP_BYTES - MORE_LINE_BYTES {
            break;
        }
        text.push('\n');
        text.push_str(line);
        shown += 1;
    }
    let more = (shown < lines.len()).then(|| {
        let mut next = params.as_object().cloned().unwrap_or_default();
        next.remove("format");
        next.insert("after".to_owned(), json!(start + shown));
        format!("forge_read(\"{id}\", {})", Value::Object(next))
    });
    if let Some(more) = &more {
        text.push_str("\n… more: ");
        text.push_str(more);
    }
    (text, more, shown)
}

const BUILTIN_LOOKS: [(Appearance, [Rgb; 6]); 2] = [
    (
        Appearance::Dark,
        [
            Rgb::opaque(0x0B, 0x0B, 0x0C),
            Rgb::opaque(0x14, 0x14, 0x15),
            Rgb::opaque(0xED, 0xED, 0xED),
            Rgb::opaque(0xA1, 0xA1, 0xAA),
            Rgb::opaque(0x4A, 0xDE, 0x80),
            Rgb::opaque(0xF8, 0x71, 0x71),
        ],
    ),
    (
        Appearance::Light,
        [
            Rgb::opaque(0xFA, 0xFA, 0xFA),
            Rgb::opaque(0xF4, 0xF4, 0xF5),
            Rgb::opaque(0x18, 0x18, 0x1B),
            Rgb::opaque(0x7C, 0x3A, 0xED),
            Rgb::opaque(0x16, 0xA3, 0x4A),
            Rgb::opaque(0xDC, 0x26, 0x26),
        ],
    ),
];

fn builtin_rows() -> Vec<ThemeRow> {
    BUILTIN_THEMES
        .iter()
        .zip(BUILTIN_LOOKS)
        .map(|(name, (appearance, strip))| ThemeRow {
            name: (*name).to_owned(),
            family: "Forge".to_owned(),
            appearance,
            author: None,
            strip,
            origin: Origin::BuiltIn,
        })
        .collect()
}

fn theme_line(row: &ThemeRow) -> String {
    let mut line = format!(
        "{} · {} · {}",
        cut(&row.name, NAME_CHARS),
        dark_or_light(row.appearance),
        cut(&row.family, NAME_CHARS)
    );
    if let Some(author) = &row.author {
        line.push_str(&format!(" · by {}", cut(author, 30)));
    }
    line.push_str(&format!(" · {}", origin_word(&row.origin)));
    line
}

fn render_themes(
    reply: Reply,
    params: &Value,
    ctx: &RenderCtx,
) -> Result<ReadOutcome, SurfaceError> {
    let ThemeReply::Themes(mut rows) = reply_of(reply, THEMES)? else {
        return Err(unexpected_reply(THEMES));
    };
    rows.sort_by(|a, b| a.name.cmp(&b.name));
    rows.retain(|row| row.origin != Origin::BuiltIn);
    if ctx.caller.is_some() {
        rows.splice(0..0, builtin_rows());
    }
    let filter = text_of(params, "filter").to_lowercase();
    if !filter.is_empty() {
        rows.retain(|row| {
            row.name.to_lowercase().contains(&filter) || row.family.to_lowercase().contains(&filter)
        });
    }
    let total = rows.len();
    let start = int_param(params, "after")
        .and_then(|n| usize::try_from(n).ok())
        .unwrap_or(0)
        .min(total);
    let rows = &rows[start..];
    let lines: Vec<String> = rows.iter().map(theme_line).collect();
    let header = format!(
        "{THEMES} · {total} themes · rev {} · apply with forge_do(\"{SETTINGS_SET}\", {{\"key\": \"{THEME_KEY}\", \"text\": \"<name>\"}})",
        ctx.rev
    );
    let (text, more, shown) = page(header, &lines, params, THEMES, start, ctx);
    let data = json!({"total": total, "rows": &rows[..shown]});
    let text = if ReadFormat::of(params) == ReadFormat::Json {
        data.to_string()
    } else {
        text
    };
    Ok(ReadOutcome {
        text,
        data,
        rev: ctx.rev,
        more,
    })
}

fn token_lines(
    label: &str,
    tokens: &std::collections::BTreeMap<String, crate::views_m8::Rgb>,
) -> Option<String> {
    if tokens.is_empty() {
        return None;
    }
    let body: Vec<String> = tokens
        .iter()
        .map(|(name, colour)| format!("{name} {}", colour.to_hex()))
        .collect();
    Some(format!("{label}: {}", body.join(", ")))
}

fn render_theme(
    reply: Reply,
    params: &Value,
    ctx: &RenderCtx,
) -> Result<ReadOutcome, SurfaceError> {
    let ThemeReply::Theme(view) = reply_of(reply, THEME)? else {
        return Err(unexpected_reply(THEME));
    };
    let ThemeView { row, tokens } = *view;
    let mut text = theme_line(&row);
    for line in [
        token_lines("colors", &tokens.colors),
        token_lines("syntax", &tokens.syntax),
        token_lines("terminal", &tokens.ansi),
    ]
    .into_iter()
    .flatten()
    {
        text.push('\n');
        text.push_str(&line);
    }
    text = cut_text(text);
    let data = json!({"row": row, "tokens": tokens});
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

fn cut_text(text: String) -> String {
    if text.len() <= TEXT_CAP_BYTES {
        return text;
    }
    let mut end = TEXT_CAP_BYTES - MORE_LINE_BYTES;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!(
        "{}\n… cut: forge_read(\"{THEME}\", {{\"name\": …, \"format\": \"json\"}}) has every colour",
        &text[..end]
    )
}

fn icon_line(row: &IconSetRow) -> String {
    let mut line = format!(
        "{} · {} icons · {} KiB",
        cut(&row.name, NAME_CHARS),
        row.icons,
        row.bytes.div_ceil(1024)
    );
    if let Some(author) = &row.author {
        line.push_str(&format!(" · by {}", cut(author, 30)));
    }
    line.push_str(&format!(" · {}", origin_word(&row.origin)));
    line
}

fn render_icons(
    reply: Reply,
    params: &Value,
    ctx: &RenderCtx,
) -> Result<ReadOutcome, SurfaceError> {
    let ThemeReply::IconSets(mut rows) = reply_of(reply, ICONS)? else {
        return Err(unexpected_reply(ICONS));
    };
    rows.sort_by(|a, b| a.name.cmp(&b.name));
    let lines: Vec<String> = rows.iter().map(icon_line).collect();
    let header = format!(
        "{ICONS} · {} imported · rev {} · apply with forge_do(\"{SETTINGS_SET}\", {{\"key\": \"{ICONS_KEY}\", \"text\": \"<name>\"}})",
        rows.len(),
        ctx.rev
    );
    let (text, more, shown) = page(header, &lines, params, ICONS, 0, ctx);
    let data = json!({"total": rows.len(), "rows": &rows[..shown]});
    let text = if ReadFormat::of(params) == ReadFormat::Json {
        data.to_string()
    } else {
        text
    };
    Ok(ReadOutcome {
        text,
        data,
        rev: ctx.rev,
        more,
    })
}

fn applied_hint(kind: ThemeKind, names: &[String]) -> String {
    let key = match kind {
        ThemeKind::Theme => THEME_KEY,
        ThemeKind::Icons => ICONS_KEY,
    };
    let first = names.first().map_or("<name>", String::as_str);
    format!(
        "apply with forge_do(\"{SETTINGS_SET}\", {})",
        json!({"key": key, "text": first})
    )
}

fn names_outcome(verb: &str, kind: ThemeKind, names: Vec<String>) -> ActOutcome {
    let shown: Vec<String> = names
        .iter()
        .take(8)
        .map(|name| cut(name, NAME_CHARS))
        .collect();
    let mut list = shown.join(", ");
    if names.len() > shown.len() {
        list.push_str(&format!(", +{} more", names.len() - shown.len()));
    }
    ActOutcome {
        text: format!(
            "{verb} {} {}{}: {list}\n{}",
            names.len(),
            kind_word(kind),
            if names.len() == 1 { "" } else { "s" },
            applied_hint(kind, &names)
        ),
        data: json!({"kind": snake(&kind), "names": names}),
        undo: None,
    }
}

fn render_imported(
    reply: Reply,
    _input: &Value,
    _ctx: &RenderCtx,
) -> Result<ActOutcome, SurfaceError> {
    let ThemeReply::Imported { kind, names } = reply_of(reply, THEME_IMPORT)? else {
        return Err(unexpected_reply(THEME_IMPORT));
    };
    Ok(names_outcome("imported", kind, names))
}

fn render_installed(
    reply: Reply,
    _input: &Value,
    _ctx: &RenderCtx,
) -> Result<ActOutcome, SurfaceError> {
    let ThemeReply::Installed { kind, names } = reply_of(reply, THEME_INSTALL)? else {
        return Err(unexpected_reply(THEME_INSTALL));
    };
    Ok(names_outcome("installed", kind, names))
}

fn store_line(row: &StoreRow) -> String {
    let mut line = format!(
        "{} · {} · {}",
        cut(&row.id, 60),
        cut(&row.name, NAME_CHARS),
        kind_word(row.kind)
    );
    if let Some(author) = &row.author {
        line.push_str(&format!(" · by {}", cut(author, 30)));
    }
    if let Some(downloads) = row.downloads {
        line.push_str(&format!(" · {downloads} downloads"));
    }
    if !row.description.is_empty() {
        line.push_str(&format!(" · {}", cut(&row.description, 80)));
    }
    line
}

fn render_found(reply: Reply, input: &Value, _ctx: &RenderCtx) -> Result<ActOutcome, SurfaceError> {
    let ThemeReply::Found(mut rows) = reply_of(reply, THEME_SEARCH)? else {
        return Err(unexpected_reply(THEME_SEARCH));
    };
    if input.get("kind").is_some() {
        let kind = kind_of(input);
        rows.retain(|row| row.kind == kind);
    }
    let mut text = format!("{} found", rows.len());
    for row in rows.iter().take(10) {
        text.push('\n');
        text.push_str(&store_line(row));
    }
    if let Some(first) = rows.first() {
        text.push_str(&format!(
            "\ninstall with forge_do(\"{THEME_INSTALL}\", {})",
            json!({"id": first.id, "kind": snake(&first.kind)})
        ));
    }
    Ok(ActOutcome {
        text,
        data: json!({"rows": rows}),
        undo: None,
    })
}

fn render_removed(
    reply: Reply,
    _input: &Value,
    _ctx: &RenderCtx,
) -> Result<ActOutcome, SurfaceError> {
    let ThemeReply::Removed { kind, name } = reply_of(reply, THEME_REMOVE)? else {
        return Err(unexpected_reply(THEME_REMOVE));
    };
    Ok(ActOutcome {
        text: format!("removed {} {}", kind_word(kind), cut(&name, NAME_CHARS)),
        data: json!({"kind": snake(&kind), "name": name}),
        undo: None,
    })
}
