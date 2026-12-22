use base64::Engine;
use forge_core::ui_drive::{
    ActReport, Hit, UiCondition, UiError, UiMods, UiReply, UiRequest, UiTarget, describe,
};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::tools::{ToolError, object_schema, parse_args};

const TARGET_HELP: &str = "Ref n12, agent id, or region.";

pub fn ui_tool_schema(name: &str) -> Option<Value> {
    let schema = match name {
        "forge_ui_snapshot" => json!({
            "name": name,
            "description": "Read the Forge window as text: roles, labels, states, ids and refs.",
            "inputSchema": object_schema(&[], json!({
                "root": {"type":"string","description":"Only this region or id."},
                "depth": {"type":"integer","minimum":1,"maximum":32},
                "interactive_only": {"type":"boolean"}
            }))
        }),
        "forge_ui_wait_for" => json!({
            "name": name,
            "description": "Wait until a window condition holds.",
            "inputSchema": object_schema(&["kind"], condition_properties(true))
        }),
        "forge_ui_assert" => json!({
            "name": name,
            "description": "Check a window condition now and return what was observed.",
            "inputSchema": object_schema(&["kind"], condition_properties(false))
        }),
        "forge_ui_screenshot" => json!({
            "name": name,
            "description": "PNG of the Forge window or one region.",
            "inputSchema": object_schema(&[], json!({
                "region": {"type":"string","description":TARGET_HELP}
            }))
        }),
        "forge_ui_click" => json!({
            "name": name,
            "description": "Click a control in the Forge window. Reports what was hit and what changed.",
            "inputSchema": object_schema(&["target"], json!({
                "target": {"type":"string","description":TARGET_HELP},
                "double": {"type":"boolean"},
                "secondary": {"type":"boolean","description":"Right click."}
            }))
        }),
        "forge_ui_type" => json!({
            "name": name,
            "description": "Type text, after clicking target when given.",
            "inputSchema": object_schema(&["text"], json!({
                "text": {"type":"string","maxLength":4096},
                "target": {"type":"string","description":TARGET_HELP},
                "submit": {"type":"boolean","description":"Press Enter after."}
            }))
        }),
        "forge_ui_key" => json!({
            "name": name,
            "description": "Press one key, such as Enter, Escape or A.",
            "inputSchema": object_schema(&["key"], json!({
                "key": {"type":"string"},
                "mods": {"type":"array","items":{"type":"string","enum":["ctrl","shift","alt","command"]}}
            }))
        }),
        "forge_ui_scroll" => json!({
            "name": name,
            "description": "Scroll by lines; negative goes up.",
            "inputSchema": object_schema(&["lines"], json!({
                "lines": {"type":"integer"},
                "target": {"type":"string","description":TARGET_HELP}
            }))
        }),
        _ => return None,
    };
    Some(schema)
}

fn condition_properties(with_timeout: bool) -> Value {
    let mut properties = json!({
        "kind": {"type":"string","enum":["exists","gone","enabled","disabled","focused","selected","text_visible"]},
        "target": {"type":"string","description":TARGET_HELP},
        "text": {"type":"string","description":"For text_visible."}
    });
    if with_timeout && let Some(map) = properties.as_object_mut() {
        map.insert(
            "timeout_s".into(),
            json!({"type":"integer","minimum":1,"maximum":55}),
        );
    }
    properties
}

pub fn ui_request_from_tool(name: &str, arguments: Value) -> Result<UiRequest, ToolError> {
    let request = match name {
        "forge_ui_snapshot" => {
            let args: SnapshotArgs = parse_args(arguments)?;
            UiRequest::Snapshot {
                root: optional_target(args.root)?,
                depth: args.depth,
                interactive_only: args.interactive_only,
            }
        }
        "forge_ui_wait_for" => {
            let args: ConditionArgs = parse_args(arguments)?;
            UiRequest::WaitFor {
                condition: args.condition()?,
                timeout_s: args.timeout_s.unwrap_or(10),
            }
        }
        "forge_ui_assert" => {
            let args: ConditionArgs = parse_args(arguments)?;
            UiRequest::Assert {
                condition: args.condition()?,
            }
        }
        "forge_ui_screenshot" => {
            let args: ShotArgs = parse_args(arguments)?;
            UiRequest::Screenshot {
                region: optional_target(args.region)?,
            }
        }
        "forge_ui_click" => {
            let args: ClickArgs = parse_args(arguments)?;
            UiRequest::Click {
                target: target(&args.target)?,
                double: args.double,
                secondary: args.secondary,
            }
        }
        "forge_ui_type" => {
            let args: TypeArgs = parse_args(arguments)?;
            UiRequest::Type {
                target: optional_target(args.target)?,
                text: args.text,
                submit: args.submit,
            }
        }
        "forge_ui_key" => {
            let args: KeyArgs = parse_args(arguments)?;
            UiRequest::Key {
                key: args.key,
                mods: mods(&args.mods),
            }
        }
        "forge_ui_scroll" => {
            let args: ScrollArgs = parse_args(arguments)?;
            UiRequest::Scroll {
                target: optional_target(args.target)?,
                lines: args.lines,
            }
        }
        _ => return Err(ToolError::new(format!("unknown tool {name:?}"))),
    };
    Ok(request)
}

pub fn ui_reply_value(step: &str, reply: &UiReply) -> Value {
    match reply {
        UiReply::Snapshot { text, .. } => text_result(text),
        UiReply::Acted(report) => text_result(&act_text(step, report)),
        UiReply::Waited { met, observed } => {
            text_result(&format!("met: {met}\nobserved: {observed}"))
        }
        UiReply::Asserted { passed, actual } => {
            text_result(&format!("passed: {passed}\nactual: {actual}"))
        }
        UiReply::Shot { png, width, height } => json!({
            "content": [
                {"type":"image","data":base64::engine::general_purpose::STANDARD.encode(png),"mimeType":"image/png"},
                {"type":"text","text":format!("screenshot {width}x{height}")}
            ],
            "isError": false,
        }),
    }
}

pub fn ui_error_value(error: &UiError) -> Value {
    json!({
        "content": [{"type":"text","text":error.to_text()}],
        "isError": true,
    })
}

pub fn ui_step_text(request: &UiRequest) -> String {
    describe(request).1
}

fn text_result(text: &str) -> Value {
    json!({
        "content": [{"type":"text","text":text}],
        "isError": false,
    })
}

fn act_text(step: &str, report: &ActReport) -> String {
    let hit = match &report.hit {
        Hit::Target => "hit the target".to_owned(),
        Hit::Other { got, .. } => format!("hit {got}, not the target"),
        Hit::Nothing { .. } => "hit nothing".to_owned(),
        Hit::Dragged { by, .. } => format!("started a drag on {by}, not a click"),
    };
    let mut lines = vec![
        format!("{step} → {hit}"),
        format!("focus: {}", report.focus.as_deref().unwrap_or("none")),
    ];
    if report.changes.is_empty() {
        lines.push("changes: none".to_owned());
    } else {
        lines.push("changes:".to_owned());
        lines.extend(report.changes.iter().map(|change| format!("  {change}")));
        if report.more_changes > 0 {
            lines.push(format!("  … {} more", report.more_changes));
        }
    }
    if !report.notices.is_empty() {
        lines.push(format!("notices: {}", report.notices.join("; ")));
    }
    let ran = if report.ran.is_empty() {
        "none".to_owned()
    } else {
        report.ran.join(", ")
    };
    lines.push(format!(
        "ran: {ran} (declared: {})",
        report.declared.as_deref().unwrap_or("none")
    ));
    lines.push(if report.settled {
        format!("settled in {} ms", report.settled_ms)
    } else {
        format!("not settled after {} ms", report.settled_ms)
    });
    lines.join("\n")
}

fn target(text: &str) -> Result<UiTarget, ToolError> {
    text.parse::<UiTarget>()
        .map_err(|err| ToolError::new(format!("bad_input: {err}")))
}

fn optional_target(text: Option<String>) -> Result<Option<UiTarget>, ToolError> {
    text.as_deref().map(target).transpose()
}

fn mods(names: &[ModName]) -> UiMods {
    let has = |wanted: ModName| names.contains(&wanted);
    UiMods {
        ctrl: has(ModName::Ctrl),
        shift: has(ModName::Shift),
        alt: has(ModName::Alt),
        command: has(ModName::Command),
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct SnapshotArgs {
    root: Option<String>,
    depth: Option<u8>,
    #[serde(default)]
    interactive_only: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ConditionArgs {
    kind: ConditionKind,
    target: Option<String>,
    text: Option<String>,
    timeout_s: Option<u8>,
}

impl ConditionArgs {
    fn condition(&self) -> Result<UiCondition, ToolError> {
        if let ConditionKind::TextVisible = self.kind {
            let text = self
                .text
                .clone()
                .ok_or_else(|| ToolError::new("bad_input: text_visible requires text"))?;
            return Ok(UiCondition::TextVisible(text));
        }
        let wanted = self.target.as_deref().ok_or_else(|| {
            ToolError::new("bad_input: this kind requires target (ref, id or region)")
        })?;
        let wanted = target(wanted)?;
        Ok(match self.kind {
            ConditionKind::Exists => UiCondition::Exists(wanted),
            ConditionKind::Gone => UiCondition::Gone(wanted),
            ConditionKind::Enabled => UiCondition::Enabled(wanted),
            ConditionKind::Disabled => UiCondition::Disabled(wanted),
            ConditionKind::Focused => UiCondition::Focused(wanted),
            ConditionKind::Selected => UiCondition::Selected(wanted),
            ConditionKind::TextVisible => return Err(ToolError::new("bad_input: no target")),
        })
    }
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
enum ConditionKind {
    Exists,
    Gone,
    Enabled,
    Disabled,
    Focused,
    Selected,
    TextVisible,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ShotArgs {
    region: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ClickArgs {
    target: String,
    #[serde(default)]
    double: bool,
    #[serde(default)]
    secondary: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct TypeArgs {
    text: String,
    target: Option<String>,
    #[serde(default)]
    submit: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct KeyArgs {
    key: String,
    #[serde(default)]
    mods: Vec<ModName>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum ModName {
    Ctrl,
    Shift,
    Alt,
    Command,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ScrollArgs {
    lines: i16,
    target: Option<String>,
}
