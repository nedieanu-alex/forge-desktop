use std::collections::BTreeSet;
use std::path::Path;

use crate::parse::ManifestError;
use crate::types::{
    DeclaredClass, InputProp, InputType, Lifecycle, Manifest, McpServerDecl, PanelDecl, ToolDecl,
};

pub const RESERVED_NAMES: &[&str] = &[
    "forge",
    "subagent",
    "browser",
    "codegraph",
    "mcp",
    "panel",
    "signers",
    "signer",
    "command",
    "invoke",
    "install",
    "update",
    "enable",
    "grant",
    "restart",
    "remove",
    "changed",
];

pub const DEVICE_NAMES: &[&str] = &[
    "con", "prn", "aux", "nul", "com1", "com2", "com3", "com4", "com5", "com6", "com7", "com8",
    "com9", "lpt1", "lpt2", "lpt3", "lpt4", "lpt5", "lpt6", "lpt7", "lpt8", "lpt9",
];

pub const RESERVED_INPUTS: &[&str] = &["project"];

pub const PLUGIN_NAME_MIN: usize = 2;
pub const PLUGIN_NAME_MAX: usize = 32;
pub const IDENT_MAX: usize = 32;
pub const MAX_DYNAMIC_ID_BYTES: usize = 64;
pub const MAX_TOOLS: usize = 16;
pub const MAX_COMMANDS: usize = 16;
pub const MAX_PANELS: usize = 8;
pub const MAX_PANEL_ACTIONS: usize = 16;
pub const MAX_MCP_SERVERS: usize = 8;
pub const MAX_LISTED: usize = 16;
pub const MAX_INPUT_PROPS: usize = 32;
pub const MAX_STR_LEN: u32 = 65_536;
pub const MAX_LIST_ITEMS: u32 = 1_000;
pub const MAX_ENUM_VALUES: usize = 32;
pub const MAX_TIMEOUT_S: u32 = 600;
pub const MIN_REFRESH_S: u32 = 30;
pub const TITLE_MAX: usize = 40;
pub const HELP_MAX: usize = 80;
pub const DESCRIPTION_MAX: usize = 200;
pub const PATH_MAX: usize = 260;
pub const PERMISSION_ENTRIES_MAX: usize = 16;
pub const PERMISSION_ENTRY_MAX: usize = 200;

pub fn is_plugin_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    name.len() >= PLUGIN_NAME_MIN
        && name.len() <= PLUGIN_NAME_MAX
        && bytes.next().is_some_and(|b| b.is_ascii_lowercase())
        && bytes.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !RESERVED_NAMES.contains(&name)
        && !DEVICE_NAMES.contains(&name.to_ascii_lowercase().as_str())
}

pub fn is_entry_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    !name.is_empty()
        && name.len() <= IDENT_MAX
        && bytes.next().is_some_and(|b| b.is_ascii_lowercase())
        && bytes.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
}

pub fn dynamic_id(name: &str, tool: &str) -> String {
    format!("plugin.{name}.{tool}")
}

pub fn validate(
    manifest: &Manifest,
    host_seam: u32,
    target: Option<&str>,
) -> Result<(), ManifestError> {
    check_identity(manifest, host_seam)?;
    check_run(manifest, target)?;
    check_permissions(manifest)?;
    check_tools(manifest)?;
    check_panels(manifest)?;
    check_commands(manifest)?;
    check_mcp_servers(manifest)?;
    check_shown_only(manifest)?;
    check_signature(manifest)
}

pub fn check_files(
    manifest: &Manifest,
    root: &Path,
    target: Option<&str>,
) -> Result<(), ManifestError> {
    let Some(target) = target else {
        return Err(ManifestError::field(
            "run.targets",
            "this PC is not a supported plugin platform",
        ));
    };
    let Some(decl) = manifest.run.targets.get(target) else {
        return Err(missing_target(manifest, target));
    };
    let field = format!("run.targets.{target}.exec");
    let exec = file_inside(root, &decl.exec, &field)?;
    if !exec.is_file() {
        return Err(ManifestError::field(
            field,
            format!(
                "`{}` is not a file in the plugin folder; ship the executable for {target}",
                decl.exec
            ),
        ));
    }
    for (index, server) in manifest.mcp_servers.iter().enumerate() {
        let field = format!("mcp_servers[{index}].command");
        file_inside(root, &server.command, &field)?;
    }
    Ok(())
}

fn missing_target(manifest: &Manifest, target: &str) -> ManifestError {
    let have: Vec<&str> = manifest.run.targets.keys().map(String::as_str).collect();
    ManifestError::field(
        "run.targets",
        format!(
            "this plugin has no program for {target} (it has: {}); ship one for this PC",
            have.join(", ")
        ),
    )
}

fn file_inside(root: &Path, rel: &str, field: &str) -> Result<std::path::PathBuf, ManifestError> {
    check_rel_path(field, rel)?;
    let mut current = root.to_path_buf();
    for segment in rel.split(['/', '\\']) {
        current.push(segment);
        if let Ok(meta) = std::fs::symlink_metadata(&current)
            && is_link(&meta)
        {
            return Err(ManifestError::field(
                field,
                format!("`{rel}` goes through a link or junction; ship the real file instead"),
            ));
        }
    }
    Ok(current)
}

#[cfg(windows)]
fn is_link(meta: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const REPARSE_POINT: u32 = 0x400;
    meta.file_type().is_symlink() || meta.file_attributes() & REPARSE_POINT != 0
}

#[cfg(not(windows))]
fn is_link(meta: &std::fs::Metadata) -> bool {
    meta.file_type().is_symlink()
}

fn check_rel_path(field: &str, rel: &str) -> Result<(), ManifestError> {
    let bad = |rule: &str| ManifestError::field(field, format!("`{rel}` {rule}"));
    if rel.is_empty() || rel.len() > PATH_MAX {
        return Err(bad("must be 1 to 260 characters"));
    }
    if rel.starts_with(['/', '\\']) || rel.contains(':') {
        return Err(bad(
            "must be a path inside the plugin folder, like bin/name",
        ));
    }
    if rel.chars().any(char::is_control) {
        return Err(bad("has a control character"));
    }
    for segment in rel.split(['/', '\\']) {
        match segment {
            "" | "." => return Err(bad("has an empty or `.` part; write it like bin/name")),
            ".." => return Err(bad("must not use `..`; keep the program inside its folder")),
            _ => {}
        }
    }
    Ok(())
}

fn check_text(
    field: &str,
    value: &str,
    min: usize,
    max: usize,
    what: &str,
) -> Result<(), ManifestError> {
    let count = value.chars().count();
    if count < min || count > max {
        return Err(ManifestError::field(
            field,
            format!("{what} must be {min} to {max} characters, not {count}"),
        ));
    }
    if value.chars().any(char::is_control) {
        return Err(ManifestError::field(
            field,
            format!("{what} has a control character; use plain text"),
        ));
    }
    Ok(())
}

fn check_label(field: &str, value: &str) -> Result<(), ManifestError> {
    check_text(field, value, 1, TITLE_MAX, "the title")?;
    if value.trim() != value || value.ends_with('.') {
        return Err(ManifestError::field(
            field,
            "the title must have no spaces at the ends and no full stop",
        ));
    }
    Ok(())
}

fn check_entry_name(field: &str, value: &str) -> Result<(), ManifestError> {
    if is_entry_name(value) {
        Ok(())
    } else {
        Err(ManifestError::field(
            field,
            format!(
                "`{value}` must be 1 to {IDENT_MAX} characters: a lowercase letter, then lowercase letters, digits, `-` or `_`"
            ),
        ))
    }
}

fn check_identity(m: &Manifest, host_seam: u32) -> Result<(), ManifestError> {
    if !is_plugin_name(&m.name) {
        return Err(ManifestError::field(
            "name",
            format!(
                "`{}` must be 2 to {PLUGIN_NAME_MAX} characters: a lowercase letter, then lowercase letters, digits or `-`, and not one of the names Forge keeps ({})",
                m.name,
                RESERVED_NAMES.join(", ")
            ),
        ));
    }
    if !is_semver(&m.version) {
        return Err(ManifestError::field(
            "version",
            format!("`{}` must be a semantic version like 1.2.3", m.version),
        ));
    }
    if m.seam == 0 {
        return Err(ManifestError::field("seam", "must be 1 or more"));
    }
    if m.seam > host_seam {
        return Err(ManifestError::field(
            "seam",
            format!(
                "this plugin needs host level {}, this Forge has {host_seam}; update Forge or ask the author for an older build",
                m.seam
            ),
        ));
    }
    check_text(
        "display_name",
        &m.display_name,
        1,
        TITLE_MAX,
        "the display name",
    )?;
    check_text(
        "description",
        &m.description,
        0,
        DESCRIPTION_MAX,
        "the description",
    )?;
    if let Some(publisher) = &m.publisher {
        check_text("publisher", publisher, 1, TITLE_MAX, "the publisher")?;
    }
    if let Some(digest) = &m.content_sha256
        && !is_sha256_hex(digest)
    {
        return Err(ManifestError::field(
            "content_sha256",
            "must be 64 lowercase hex characters; run forge-plugin-sign to write it",
        ));
    }
    Ok(())
}

fn check_run(m: &Manifest, target: Option<&str>) -> Result<(), ManifestError> {
    if m.run.lifecycle == Lifecycle::Always {
        return Err(ManifestError::field(
            "run.lifecycle",
            "`always` arrives with plugin events; use `on-demand`",
        ));
    }
    if m.run.targets.is_empty() {
        return Err(ManifestError::field(
            "run.targets",
            "name at least one platform, like windows-x86_64",
        ));
    }
    for (key, decl) in &m.run.targets {
        let known = key.split_once('-').is_some_and(|(os, arch)| {
            !os.is_empty()
                && !arch.is_empty()
                && key
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
        });
        if !known {
            return Err(ManifestError::field(
                format!("run.targets.{key}"),
                "the platform must look like windows-x86_64 or macos-aarch64",
            ));
        }
        check_rel_path(&format!("run.targets.{key}.exec"), &decl.exec)?;
        if decl.args.len() > 32 || decl.args.iter().any(|a| a.len() > 500) {
            return Err(ManifestError::field(
                format!("run.targets.{key}.args"),
                "at most 32 arguments of 500 characters",
            ));
        }
    }
    match target {
        Some(target) if !m.run.targets.contains_key(target) => Err(missing_target(m, target)),
        Some(_) => Ok(()),
        None => Err(ManifestError::field(
            "run.targets",
            "this PC is not a supported plugin platform",
        )),
    }
}

fn check_permissions(m: &Manifest) -> Result<(), ManifestError> {
    let p = &m.permissions;
    for (name, list) in [
        ("network", &p.network),
        ("secrets", &p.secrets),
        ("events", &p.events),
    ] {
        if list.len() > PERMISSION_ENTRIES_MAX {
            return Err(ManifestError::field(
                format!("permissions.{name}"),
                format!("at most {PERMISSION_ENTRIES_MAX} entries"),
            ));
        }
        for (index, entry) in list.iter().enumerate() {
            check_text(
                &format!("permissions.{name}[{index}]"),
                entry,
                1,
                PERMISSION_ENTRY_MAX,
                "the entry",
            )?;
        }
    }
    Ok(())
}

fn check_class(field: &str, class: DeclaredClass) -> Result<(), ManifestError> {
    if class == DeclaredClass::Admin {
        return Err(ManifestError::field(
            field,
            "`admin` is not allowed; use read, write, external or destructive",
        ));
    }
    Ok(())
}

fn check_tools(m: &Manifest) -> Result<(), ManifestError> {
    if m.tools.len() > MAX_TOOLS {
        return Err(ManifestError::field(
            "tools",
            format!("at most {MAX_TOOLS} tools"),
        ));
    }
    let mut seen = BTreeSet::new();
    for (index, tool) in m.tools.iter().enumerate() {
        let at = format!("tools[{index}]");
        check_tool(m, tool, &at)?;
        if !seen.insert(tool.name.as_str()) {
            return Err(ManifestError::field(
                format!("{at}.name"),
                format!(
                    "`{}` is declared twice; tool names must be unique",
                    tool.name
                ),
            ));
        }
    }
    Ok(())
}

fn check_tool(m: &Manifest, tool: &ToolDecl, at: &str) -> Result<(), ManifestError> {
    check_entry_name(&format!("{at}.name"), &tool.name)?;
    let id = dynamic_id(&m.name, &tool.name);
    if id.len() > MAX_DYNAMIC_ID_BYTES {
        return Err(ManifestError::field(
            format!("{at}.name"),
            format!(
                "the agent id {id} is longer than {MAX_DYNAMIC_ID_BYTES} bytes; shorten the tool or plugin name"
            ),
        ));
    }
    check_label(&format!("{at}.title"), &tool.title)?;
    check_text(&format!("{at}.help"), &tool.help, 0, HELP_MAX, "the help")?;
    check_class(&format!("{at}.class"), tool.class)?;
    if tool.timeout_s == 0 || tool.timeout_s > MAX_TIMEOUT_S {
        return Err(ManifestError::field(
            format!("{at}.timeout_s"),
            format!("must be 1 to {MAX_TIMEOUT_S} seconds"),
        ));
    }
    if tool.input.len() > MAX_INPUT_PROPS {
        return Err(ManifestError::field(
            format!("{at}.input"),
            format!("at most {MAX_INPUT_PROPS} inputs"),
        ));
    }
    for (name, prop) in &tool.input {
        let field = format!("{at}.input.{name}");
        check_entry_name(&field, name)?;
        if RESERVED_INPUTS.contains(&name.as_str()) {
            return Err(ManifestError::field(
                field,
                format!("`{name}` is reserved for Forge; rename this input"),
            ));
        }
        check_prop(&field, prop)?;
    }
    Ok(())
}

fn check_prop(field: &str, prop: &InputProp) -> Result<(), ManifestError> {
    check_text(
        &format!("{field}.help"),
        &prop.help,
        0,
        HELP_MAX,
        "the help",
    )?;
    let need = |present: bool, key: &str| {
        if present {
            Ok(())
        } else {
            Err(ManifestError::field(
                field,
                format!("a {} input needs `{key}`", ty_name(prop.ty)),
            ))
        }
    };
    let only = |allowed: &[&str]| {
        let used = [
            ("max_len", prop.max_len.is_some()),
            ("values", prop.values.is_some()),
            ("min", prop.min.is_some()),
            ("max", prop.max.is_some()),
            ("max_items", prop.max_items.is_some()),
        ];
        match used
            .iter()
            .find(|(key, present)| *present && !allowed.contains(key))
        {
            Some((key, _)) => Err(ManifestError::field(
                field,
                format!(
                    "`{key}` does not apply to a {} input; remove it",
                    ty_name(prop.ty)
                ),
            )),
            None => Ok(()),
        }
    };
    match prop.ty {
        InputType::Str => {
            only(&["max_len"])?;
            need(prop.max_len.is_some(), "max_len")?;
            check_bound(field, "max_len", prop.max_len, MAX_STR_LEN)
        }
        InputType::Enum => {
            only(&["values"])?;
            need(prop.values.is_some(), "values")?;
            check_enum(field, prop.values.as_deref().unwrap_or_default())
        }
        InputType::Int | InputType::Num => {
            only(&["min", "max"])?;
            need(prop.min.is_some() && prop.max.is_some(), "min and max")?;
            check_range(field, prop.min, prop.max)
        }
        InputType::Bool => only(&[]),
        InputType::StrList => {
            only(&["max_len", "max_items"])?;
            need(
                prop.max_items.is_some() && prop.max_len.is_some(),
                "max_items and max_len",
            )?;
            check_bound(field, "max_items", prop.max_items, MAX_LIST_ITEMS)?;
            check_bound(field, "max_len", prop.max_len, MAX_STR_LEN)
        }
        InputType::IntList => {
            only(&["min", "max", "max_items"])?;
            need(
                prop.max_items.is_some() && prop.min.is_some() && prop.max.is_some(),
                "max_items, min and max",
            )?;
            check_bound(field, "max_items", prop.max_items, MAX_LIST_ITEMS)?;
            check_range(field, prop.min, prop.max)
        }
    }
}

fn ty_name(ty: InputType) -> &'static str {
    match ty {
        InputType::Str => "str",
        InputType::Enum => "enum",
        InputType::Int => "int",
        InputType::Num => "num",
        InputType::Bool => "bool",
        InputType::StrList => "str_list",
        InputType::IntList => "int_list",
    }
}

fn check_bound(field: &str, key: &str, value: Option<u32>, max: u32) -> Result<(), ManifestError> {
    match value {
        Some(v) if v >= 1 && v <= max => Ok(()),
        _ => Err(ManifestError::field(
            field,
            format!("`{key}` must be 1 to {max}"),
        )),
    }
}

fn check_range(field: &str, min: Option<i64>, max: Option<i64>) -> Result<(), ManifestError> {
    match (min, max) {
        (Some(min), Some(max)) if min <= max => Ok(()),
        _ => Err(ManifestError::field(field, "`min` must not be above `max`")),
    }
}

fn check_enum(field: &str, values: &[String]) -> Result<(), ManifestError> {
    if values.is_empty() || values.len() > MAX_ENUM_VALUES {
        return Err(ManifestError::field(
            field,
            format!("`values` must list 1 to {MAX_ENUM_VALUES} choices"),
        ));
    }
    let mut seen = BTreeSet::new();
    for value in values {
        check_text(&format!("{field}.values"), value, 1, 64, "a choice")?;
        if !seen.insert(value.as_str()) {
            return Err(ManifestError::field(
                format!("{field}.values"),
                format!("`{value}` is listed twice"),
            ));
        }
    }
    Ok(())
}

fn check_panels(m: &Manifest) -> Result<(), ManifestError> {
    if m.panels.len() > MAX_PANELS {
        return Err(ManifestError::field(
            "panels",
            format!("at most {MAX_PANELS} panels"),
        ));
    }
    let mut seen = BTreeSet::new();
    for (index, panel) in m.panels.iter().enumerate() {
        let at = format!("panels[{index}]");
        check_panel(panel, &at)?;
        if !seen.insert(panel.id.as_str()) {
            return Err(ManifestError::field(
                format!("{at}.id"),
                format!("`{}` is declared twice; panel ids must be unique", panel.id),
            ));
        }
    }
    Ok(())
}

fn check_panel(panel: &PanelDecl, at: &str) -> Result<(), ManifestError> {
    check_entry_name(&format!("{at}.id"), &panel.id)?;
    check_label(&format!("{at}.title"), &panel.title)?;
    if let Some(icon) = &panel.icon {
        check_text(&format!("{at}.icon"), icon, 1, IDENT_MAX, "the icon name")?;
    }
    if panel.refresh_s != 0 && panel.refresh_s < MIN_REFRESH_S {
        return Err(ManifestError::field(
            format!("{at}.refresh_s"),
            format!("must be 0 (never) or at least {MIN_REFRESH_S} seconds"),
        ));
    }
    if panel.actions.len() > MAX_PANEL_ACTIONS {
        return Err(ManifestError::field(
            format!("{at}.actions"),
            format!("at most {MAX_PANEL_ACTIONS} actions"),
        ));
    }
    let mut seen = BTreeSet::new();
    for (index, action) in panel.actions.iter().enumerate() {
        let field = format!("{at}.actions[{index}]");
        check_entry_name(&format!("{field}.id"), &action.id)?;
        check_label(&format!("{field}.title"), &action.title)?;
        check_class(&format!("{field}.class"), action.class)?;
        if !seen.insert(action.id.as_str()) {
            return Err(ManifestError::field(
                format!("{field}.id"),
                format!("`{}` is declared twice in this panel", action.id),
            ));
        }
    }
    Ok(())
}

fn check_commands(m: &Manifest) -> Result<(), ManifestError> {
    if m.commands.len() > MAX_COMMANDS {
        return Err(ManifestError::field(
            "commands",
            format!("at most {MAX_COMMANDS} commands"),
        ));
    }
    let mut seen = BTreeSet::new();
    for (index, command) in m.commands.iter().enumerate() {
        let at = format!("commands[{index}]");
        check_entry_name(&format!("{at}.id"), &command.id)?;
        check_label(&format!("{at}.title"), &command.title)?;
        check_class(&format!("{at}.class"), command.class)?;
        if !seen.insert(command.id.as_str()) {
            return Err(ManifestError::field(
                format!("{at}.id"),
                format!(
                    "`{}` is declared twice; command ids must be unique",
                    command.id
                ),
            ));
        }
    }
    Ok(())
}

fn check_mcp_servers(m: &Manifest) -> Result<(), ManifestError> {
    if m.mcp_servers.len() > MAX_MCP_SERVERS {
        return Err(ManifestError::field(
            "mcp_servers",
            format!("at most {MAX_MCP_SERVERS} servers"),
        ));
    }
    let mut seen = BTreeSet::new();
    for (index, server) in m.mcp_servers.iter().enumerate() {
        let at = format!("mcp_servers[{index}]");
        check_mcp_server(server, &at)?;
        if !seen.insert(server.name.as_str()) {
            return Err(ManifestError::field(
                format!("{at}.name"),
                format!("`{}` is declared twice", server.name),
            ));
        }
    }
    Ok(())
}

fn check_mcp_server(server: &McpServerDecl, at: &str) -> Result<(), ManifestError> {
    let name = &server.name;
    let mut bytes = name.bytes();
    let ok = !name.is_empty()
        && name.len() <= IDENT_MAX
        && bytes.next().is_some_and(|b| b.is_ascii_lowercase())
        && bytes.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !RESERVED_NAMES.contains(&name.as_str());
    if !ok {
        return Err(ManifestError::field(
            format!("{at}.name"),
            format!(
                "`{name}` must be a lowercase letter, then lowercase letters, digits or `-`, up to {IDENT_MAX} characters"
            ),
        ));
    }
    check_rel_path(&format!("{at}.command"), &server.command)?;
    if server.args.len() > 32 || server.args.iter().any(|a| a.len() > 500) {
        return Err(ManifestError::field(
            format!("{at}.args"),
            "at most 32 arguments of 500 characters",
        ));
    }
    if server.extra.contains_key("env") {
        return Err(ManifestError::field(
            format!("{at}.env"),
            "a plugin cannot set environment variables for its MCP server; remove `env`",
        ));
    }
    Ok(())
}

fn check_shown_only(m: &Manifest) -> Result<(), ManifestError> {
    for (name, len) in [
        ("skills", m.skills.len()),
        ("agents", m.agents.len()),
        ("jobs", m.jobs.len()),
        ("seo_sources", m.seo_sources.len()),
    ] {
        if len > MAX_LISTED {
            return Err(ManifestError::field(
                name,
                format!("at most {MAX_LISTED} entries"),
            ));
        }
    }
    for (index, skill) in m.skills.iter().enumerate() {
        check_rel_path(&format!("skills[{index}].path"), &skill.path)?;
    }
    for (index, agent) in m.agents.iter().enumerate() {
        check_rel_path(&format!("agents[{index}].path"), &agent.path)?;
    }
    for (index, job) in m.jobs.iter().enumerate() {
        let at = format!("jobs[{index}]");
        check_entry_name(&format!("{at}.id"), &job.id)?;
        check_label(&format!("{at}.title"), &job.title)?;
        check_text(
            &format!("{at}.schedule"),
            &job.schedule,
            1,
            64,
            "the schedule",
        )?;
    }
    for (index, source) in m.seo_sources.iter().enumerate() {
        let at = format!("seo_sources[{index}]");
        check_entry_name(&format!("{at}.id"), &source.id)?;
        check_label(&format!("{at}.title"), &source.title)?;
        if source.metrics.len() > MAX_LISTED {
            return Err(ManifestError::field(
                format!("{at}.metrics"),
                format!("at most {MAX_LISTED} metrics"),
            ));
        }
    }
    Ok(())
}

fn check_signature(m: &Manifest) -> Result<(), ManifestError> {
    let Some(signature) = &m.signature else {
        return Ok(());
    };
    if m.content_sha256.is_none() {
        return Err(ManifestError::field(
            "content_sha256",
            "is required when the manifest is signed; run forge-plugin-sign to write it",
        ));
    }
    let key = signature
        .signer
        .strip_prefix("ed25519:")
        .unwrap_or_default();
    if key.is_empty()
        || key.len() > 128
        || signature.value.is_empty()
        || signature.value.len() > 256
    {
        return Err(ManifestError::field(
            "signature",
            "`signer` must be `ed25519:<base64 key>` and `value` the base64 signature",
        ));
    }
    Ok(())
}

fn is_sha256_hex(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn is_semver(value: &str) -> bool {
    if value.len() > 64 {
        return false;
    }
    let (rest, build) = match value.split_once('+') {
        Some((rest, build)) => (rest, Some(build)),
        None => (value, None),
    };
    let ident =
        |id: &str| !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
    if build.is_some_and(|b| !b.split('.').all(ident)) {
        return false;
    }
    let (core, pre) = match rest.split_once('-') {
        Some((core, pre)) => (core, Some(pre)),
        None => (rest, None),
    };
    let number = |n: &str| {
        !n.is_empty()
            && n.len() <= 9
            && n.bytes().all(|b| b.is_ascii_digit())
            && (n == "0" || !n.starts_with('0'))
    };
    let parts: Vec<&str> = core.split('.').collect();
    parts.len() == 3
        && parts.iter().all(|n| number(n))
        && pre.is_none_or(|pre| {
            pre.split('.').all(|id| {
                ident(id)
                    && (!id.bytes().all(|b| b.is_ascii_digit())
                        || id == "0"
                        || !id.starts_with('0'))
            })
        })
}
