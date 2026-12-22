use std::collections::HashMap;

use forge_core::browser::{BrowserError, Ref};
use forge_core::surface::fence::fence_untrusted;
use serde_json::Value;

use crate::redact::Redactor;

const SNAPSHOT_CAP_CHARS: usize = 20_000;

/// Internal target data for one reference. This is never serialized to the model.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct SnapshotTarget {
    /// Chrome backend DOM node id used for internal geometry lookup.
    pub(crate) backend_node_id: Option<u64>,
    pub(crate) visible: bool,
    pub(crate) enabled: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct CompactSnapshot {
    /// Model-facing text, already wrapped as untrusted page content.
    pub(crate) text: String,
    /// Valid references in table order.
    pub(crate) refs: Vec<Ref>,
    pub(crate) targets: HashMap<String, SnapshotTarget>,
}

fn interactive_role(role: &str) -> bool {
    matches!(
        role,
        "button"
            | "link"
            | "textbox"
            | "searchbox"
            | "checkbox"
            | "radio"
            | "combobox"
            | "menuitem"
            | "tab"
            | "switch"
            | "slider"
    )
}

fn value_text(node: &Value, key: &str) -> String {
    node.get(key)
        .and_then(|value| value.get("value"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_owned()
}

fn bool_property(node: &Value, name: &str) -> bool {
    node.get("properties")
        .and_then(Value::as_array)
        .is_some_and(|properties| {
            properties.iter().any(|property| {
                property.get("name").and_then(Value::as_str) == Some(name)
                    && property
                        .get("value")
                        .and_then(|value| value.get("value"))
                        .and_then(Value::as_bool)
                        .unwrap_or(false)
            })
        })
}

/// Parse Chrome's `Accessibility.getFullAXTree` result into compact model-facing text and an
/// internal reference index. Input values are deliberately omitted, so password and sign-in
/// values never appear in the snapshot.
pub(crate) fn compact_ax_tree(
    result: &Value,
    redactor: &Redactor,
) -> Result<CompactSnapshot, BrowserError> {
    let nodes = result
        .get("nodes")
        .and_then(Value::as_array)
        .ok_or_else(|| BrowserError::Backend("accessibility tree had no nodes".into()))?;
    let mut lines = Vec::new();
    let mut refs = Vec::new();
    let mut targets = HashMap::new();
    for node in nodes {
        let role = value_text(node, "role");
        let name = redactor.redact(value_text(node, "name"));
        if name.is_empty() && !interactive_role(&role) {
            continue;
        }
        if interactive_role(&role) {
            let reference = format!("e{}", refs.len() + 1);
            let reference = Ref::new(reference)
                .map_err(|err| BrowserError::Backend(format!("bad generated ref: {err}")))?;
            let visible = !bool_property(node, "hidden");
            let enabled = !bool_property(node, "disabled");
            let backend_node_id = node.get("backendDOMNodeId").and_then(Value::as_u64);
            targets.insert(
                reference.as_str().to_owned(),
                SnapshotTarget {
                    backend_node_id,
                    visible,
                    enabled,
                },
            );
            lines.push(format!("{role} \"{name}\" [ref={}]", reference.as_str()));
            refs.push(reference);
        } else if !name.is_empty() {
            lines.push(name);
        }
    }
    let mut body = lines.join("\n");
    if body.chars().count() > SNAPSHOT_CAP_CHARS {
        body = body.chars().take(SNAPSHOT_CAP_CHARS).collect();
        body.push_str("\n[snapshot truncated]");
    }
    Ok(CompactSnapshot {
        text: fence_untrusted("the web page", &body),
        refs,
        targets,
    })
}
