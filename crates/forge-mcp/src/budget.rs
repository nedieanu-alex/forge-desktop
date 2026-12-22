use forge_core::browser::{BrowserAccess, BrowserCall, BrowserError, BrowserReply};
use forge_core::hydra::{HeadCall, HeadReply, HeadsView, McpScope, UiAccess, builtin_recipes};
use forge_core::index::{IndexCall, IndexError, IndexReply};

use crate::tools::{BoxFuture, ToolBackend, ToolError, tools_list};

struct Stub(McpScope);

impl ToolBackend for Stub {
    fn scope(&self) -> McpScope {
        self.0
    }

    fn heads<'a>(&'a self, _call: HeadCall) -> BoxFuture<'a, Result<HeadReply, ToolError>> {
        Box::pin(async {
            Ok(HeadReply::Listed(HeadsView {
                pair: builtin_recipes().first().map(|recipe| recipe.view()),
                heads: Vec::new(),
            }))
        })
    }

    fn index<'a>(
        &'a self,
        _call: IndexCall,
    ) -> BoxFuture<'a, Result<Result<IndexReply, IndexError>, ToolError>> {
        Box::pin(async { Ok(Err(IndexError::NotInstalled)) })
    }

    fn browser<'a>(
        &'a self,
        _call: BrowserCall,
    ) -> BoxFuture<'a, Result<Result<BrowserReply, BrowserError>, ToolError>> {
        Box::pin(async { Ok(Err(BrowserError::NoWindow)) })
    }
}

pub fn turn_kinds() -> [(&'static str, McpScope); 6] {
    [
        (
            "ask/plan",
            McpScope::index_only().with_browser(BrowserAccess::ReadOnly),
        ),
        (
            "build",
            McpScope::index_only()
                .with_build(true)
                .with_browser(BrowserAccess::Full),
        ),
        (
            "pair-lead build",
            McpScope::heads_and_index()
                .with_build(true)
                .with_browser(BrowserAccess::Full),
        ),
        (
            "build + ui-read",
            McpScope::index_only()
                .with_build(true)
                .with_browser(BrowserAccess::Full)
                .with_ui(UiAccess::Read),
        ),
        (
            "build + ui-drive",
            McpScope::index_only()
                .with_build(true)
                .with_browser(BrowserAccess::Full)
                .with_ui(UiAccess::Drive),
        ),
        (
            "pair-lead build + ui-drive",
            McpScope::heads_and_index()
                .with_build(true)
                .with_browser(BrowserAccess::Full)
                .with_ui(UiAccess::Drive),
        ),
    ]
}

pub fn tokens_of_json_bytes(bytes: usize) -> u32 {
    u32::try_from(bytes.div_ceil(4)).unwrap_or(u32::MAX)
}

pub fn without_meta(mut list: serde_json::Value) -> serde_json::Value {
    for tool in list
        .get_mut("tools")
        .and_then(serde_json::Value::as_array_mut)
        .into_iter()
        .flatten()
        .filter_map(serde_json::Value::as_object_mut)
    {
        tool.remove("_meta");
    }
    list
}

pub async fn tool_list_tokens(scope: McpScope) -> Result<Vec<(String, u32)>, ToolError> {
    let list = without_meta(tools_list(&Stub(scope)).await?);
    let tools = list
        .get("tools")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| ToolError::new("tools/list had no tools array"))?;
    Ok(tools
        .iter()
        .map(|tool| {
            let name = tool
                .get("name")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default()
                .to_owned();
            (name, tokens_of_json_bytes(tool.to_string().len()))
        })
        .collect())
}
