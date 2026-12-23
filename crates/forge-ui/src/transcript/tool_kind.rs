#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ToolKind {
    IndexQuery,
    FileRead,
    Search,
    Edit,
    Command,
    Delegate,
    Other,
}

const HEAD_ACTION_MARKS: [&str; 2] = ["\"heads.", "\"head."];

impl ToolKind {
    pub fn from_call(name: &str, input: &str) -> Self {
        let kind = Self::from_tool_name(name);
        if kind == ToolKind::Other
            && short_name(name) == "forge_do"
            && HEAD_ACTION_MARKS.iter().any(|mark| input.contains(mark))
        {
            return ToolKind::Delegate;
        }
        kind
    }

    pub fn starts_head(name: &str, input: &str) -> bool {
        let short = short_name(name);
        match short.as_str() {
            "subagent_create" => true,
            "forge_do" => {
                input.contains("heads.create")
                    || input.contains("heads.start")
                    || input.contains("head.create")
            }
            _ => false,
        }
    }

    /// Classify an engine-reported tool name. Engines use different casing and
    /// sometimes nest the effective name (`mcp__server__tool`), so matching is
    /// deliberately case-insensitive and suffix-aware.
    pub fn from_tool_name(name: &str) -> Self {
        let short = short_name(name);
        let short = short.as_str();
        if short.starts_with("subagent_") {
            ToolKind::Delegate
        } else if short.contains("codegraph") || short.contains("index") {
            ToolKind::IndexQuery
        } else if matches!(
            short,
            "read" | "read_file" | "readfile" | "view" | "cat" | "open" | "file_read"
        ) || short.starts_with("read_")
        {
            ToolKind::FileRead
        } else if short.contains("search")
            || short.contains("grep")
            || short.contains("glob")
            || short.contains("find")
            || short == "ls"
            || short == "list"
            || short.starts_with("list_")
        {
            ToolKind::Search
        } else if short.contains("edit")
            || short.contains("write")
            || short.contains("patch")
            || short.contains("replace")
            || short.contains("apply_diff")
            || short.contains("delete")
            || short.contains("create")
        {
            ToolKind::Edit
        } else if short.contains("bash")
            || short.contains("shell")
            || short.contains("command")
            || short.contains("terminal")
            || short.contains("process")
            || short == "run"
            || short.starts_with("run_")
        {
            ToolKind::Command
        } else {
            ToolKind::Other
        }
    }

    pub fn is_exploration(self) -> bool {
        matches!(
            self,
            ToolKind::IndexQuery | ToolKind::FileRead | ToolKind::Search
        )
    }

    pub fn noun(self) -> &'static str {
        match self {
            ToolKind::IndexQuery => "index query",
            ToolKind::FileRead => "file read",
            ToolKind::Search => "search",
            ToolKind::Edit => "file edit",
            ToolKind::Command => "command",
            ToolKind::Delegate => "head call",
            ToolKind::Other => "tool call",
        }
    }
}

const SUMMARY_CHARS: usize = 120;

pub fn delegate_summary(input: &str) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(input).ok()?;
    let args = value.get("input").unwrap_or(&value);
    let text = |keys: &[&str]| {
        keys.iter()
            .filter_map(|key| args.get(*key).and_then(serde_json::Value::as_str))
            .map(str::trim)
            .find(|text| !text.is_empty())
    };
    let role = text(&["role"]);
    let task = text(&["task", "title", "brief", "name"]);
    let line = match (role, task) {
        (Some(role), Some(task)) => format!("{role} \u{b7} {task}"),
        (Some(only), None) | (None, Some(only)) => only.to_owned(),
        (None, None) => return None,
    };
    let line = line.split_whitespace().collect::<Vec<_>>().join(" ");
    Some(line.chars().take(SUMMARY_CHARS).collect())
}

pub(crate) fn short_name(name: &str) -> String {
    let lowered = name.to_ascii_lowercase();
    lowered
        .rsplit("__")
        .next()
        .unwrap_or(lowered.as_str())
        .trim_end_matches("tool_call")
        .trim_end_matches("toolcall")
        .to_owned()
}

pub fn ordered_kinds() -> [ToolKind; 7] {
    [
        ToolKind::IndexQuery,
        ToolKind::FileRead,
        ToolKind::Search,
        ToolKind::Edit,
        ToolKind::Command,
        ToolKind::Delegate,
        ToolKind::Other,
    ]
}
