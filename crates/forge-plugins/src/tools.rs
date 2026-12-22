use std::path::Path;
use std::time::Duration;

use forge_plugin_api::methods;
use serde_json::{Value, json};

use crate::PluginError;
use crate::host::ToolText;
use crate::log::redact;
use crate::supervisor::Supervisor;

pub const MAX_TOOL_TEXT_BYTES: usize = 8_000;
pub const CUT_NOTE: &str = "\n… cut by Forge";

pub fn cut(text: &str) -> ToolText {
    if text.len() <= MAX_TOOL_TEXT_BYTES {
        return ToolText {
            text: text.to_owned(),
            cut: false,
        };
    }
    let mut end = MAX_TOOL_TEXT_BYTES - CUT_NOTE.len();
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    ToolText {
        text: format!("{}{CUT_NOTE}", &text[..end]),
        cut: true,
    }
}

pub fn tool_text(result: &Value) -> ToolText {
    let text = result
        .get("content")
        .and_then(Value::as_array)
        .map(|blocks| {
            blocks
                .iter()
                .filter_map(|block| block.get("text").and_then(Value::as_str))
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default();
    let failed = result.get("isError").and_then(Value::as_bool) == Some(true);
    let text = if failed {
        format!("the tool reported an error: {text}")
    } else {
        text
    };
    cut(&redact(&text))
}

pub async fn call_tool(
    sup: &Supervisor,
    tool: &str,
    input: Value,
    project_root: Option<&Path>,
    read_only: bool,
    deadline: Duration,
) -> Result<ToolText, PluginError> {
    let mut forge = json!({"read_only": read_only});
    if let Some(root) = project_root {
        forge["project_root"] = json!(root);
    }
    let params = json!({
        "name": tool,
        "arguments": input,
        "_meta": {"forge": forge},
    });
    let result = sup.call(methods::TOOLS_CALL, params, deadline).await?;
    Ok(tool_text(&result))
}
