use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};

use forge_browser::capture::cut;
use forge_core::ipc_evidence::SUMMARY_MAX;
use forge_install::PinnedArchive;
use serde_json::{Map, Value};

use crate::readiness::Located;

pub const REA_MCP_ARGS: &[&str] = &[];
pub const REA_INSTALL_NAME: &str = "rea";
pub const NODE_INSTALL_NAME: &str = "node";
pub const REA_BIN_NAME: &str = "rea";
pub const RESULT_MAX: usize = 8 * 1024 * 1024;
pub const SUMMARY_TEXT_MAX: usize = 2_000;
pub const LIMITS_FILE: &str = "limits.txt";
pub const ARGS_MAX: usize = 16;
pub const ARG_KEY_MAX: usize = 64;
pub const ARG_VALUE_MAX: usize = 1_000;
const CUT_MARGIN: usize = 256;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ArgError {
    #[error("`{0}` is not key=value with a key of letters, digits, `_` or `-`")]
    Shape(String),
    #[error("`path` is always the investigation's target; leave it out")]
    Path,
    #[error("at most {max} args")]
    TooMany { max: usize },
    #[error("the value of `{key}` is over {max} bytes")]
    TooLong { key: String, max: usize },
    #[error("the value of `{0}` has control characters; give one line of plain text")]
    Control(String),
    #[error("`{0}` names a file or folder; REA only reads the investigation's target")]
    PathLike(String),
    #[error("`{0}` is given twice")]
    Repeated(String),
}

const PATH_LIKE: [&str; 9] = [
    "path", "file", "dir", "folder", "dest", "output", "target", "cwd", "root",
];

fn path_like(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    lower == "out" || PATH_LIKE.iter().any(|word| lower.contains(word))
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReaDigest {
    pub summary: String,
    pub limits: Option<String>,
    pub truncated: bool,
}

pub fn rea_pin() -> Option<PinnedArchive> {
    None
}

pub fn node_pin() -> Option<PinnedArchive> {
    None
}

pub fn entry_script(rea_dir: &Path) -> Option<PathBuf> {
    let root = [rea_dir.join("package"), rea_dir.to_path_buf()]
        .into_iter()
        .find(|dir| dir.join("package.json").is_file())?;
    let text = std::fs::read_to_string(root.join("package.json")).ok()?;
    let package: Value = serde_json::from_str(&text).ok()?;
    let bin = match package.get("bin")? {
        Value::String(path) => path.clone(),
        Value::Object(map) => {
            let name = package.get("name").and_then(Value::as_str).unwrap_or("");
            map.get(name)
                .or_else(|| map.get(REA_BIN_NAME))
                .or_else(|| map.values().next())?
                .as_str()?
                .to_owned()
        }
        _ => return None,
    };
    let relative = Path::new(&bin);
    let plain = relative
        .components()
        .all(|part| matches!(part, Component::Normal(_) | Component::CurDir));
    if !plain {
        return None;
    }
    let entry = root.join(relative);
    let canonical_root = std::fs::canonicalize(&root).ok()?;
    let canonical = std::fs::canonicalize(&entry).ok()?;
    (canonical.starts_with(&canonical_root) && canonical.is_file()).then_some(entry)
}

pub fn rea_command(
    rea_dir: &Path,
    node: &Path,
    located: &Located,
) -> (PathBuf, Vec<String>, Vec<(String, String)>) {
    command_with_path(rea_dir, node, located, std::env::var_os("PATH"))
}

pub fn command_with_path(
    rea_dir: &Path,
    node: &Path,
    located: &Located,
    base_path: Option<OsString>,
) -> (PathBuf, Vec<String>, Vec<(String, String)>) {
    let entry = entry_script(rea_dir).unwrap_or_else(|| rea_dir.join("package.json"));
    let mut args = vec![entry.to_string_lossy().into_owned()];
    args.extend(REA_MCP_ARGS.iter().map(|arg| (*arg).to_owned()));

    let mut prefix: Vec<PathBuf> = Vec::new();
    let mut push = |dir: Option<PathBuf>| {
        if let Some(dir) = dir
            && !prefix.contains(&dir)
        {
            prefix.push(dir);
        }
    };
    push(node.parent().map(Path::to_path_buf));
    push(located.jdk.as_ref().map(|jdk| jdk.join("bin")));
    for tool in [&located.apktool, &located.jadx, &located.adb] {
        push(
            tool.as_ref()
                .and_then(|tool| tool.parent().map(Path::to_path_buf)),
        );
    }
    let base: Vec<PathBuf> = base_path
        .map(|path| std::env::split_paths(&path).collect())
        .unwrap_or_default();
    let mut env = Vec::new();
    if let Ok(joined) = std::env::join_paths(prefix.iter().chain(base.iter())) {
        env.push(("PATH".to_owned(), joined.to_string_lossy().into_owned()));
    }
    if let Some(ghidra) = &located.ghidra {
        env.push((
            "GHIDRA_INSTALL_DIR".to_owned(),
            ghidra.to_string_lossy().into_owned(),
        ));
    }
    if let Some(jdk) = &located.jdk {
        env.push(("JAVA_HOME".to_owned(), jdk.to_string_lossy().into_owned()));
    }
    (node.to_path_buf(), args, env)
}

fn valid_key(key: &str) -> bool {
    !key.is_empty()
        && key.len() <= ARG_KEY_MAX
        && key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

pub fn tool_args(target: &Path, args: &[String]) -> Result<Map<String, Value>, ArgError> {
    if args.len() > ARGS_MAX {
        return Err(ArgError::TooMany { max: ARGS_MAX });
    }
    let mut map = Map::new();
    for arg in args {
        let (key, value) = arg
            .split_once('=')
            .ok_or_else(|| ArgError::Shape(arg.clone()))?;
        let key = key.trim();
        if !valid_key(key) {
            return Err(ArgError::Shape(arg.clone()));
        }
        if key.eq_ignore_ascii_case("path") {
            return Err(ArgError::Path);
        }
        if path_like(key) {
            return Err(ArgError::PathLike(key.to_owned()));
        }
        if value.len() > ARG_VALUE_MAX {
            return Err(ArgError::TooLong {
                key: key.to_owned(),
                max: ARG_VALUE_MAX,
            });
        }
        if value.chars().any(|c| {
            c.is_control() || matches!(c, '\u{2028}' | '\u{2029}' | '\u{200B}'..='\u{200F}')
        }) {
            return Err(ArgError::Control(key.to_owned()));
        }
        if map
            .insert(key.to_owned(), Value::String(value.to_owned()))
            .is_some()
        {
            return Err(ArgError::Repeated(key.to_owned()));
        }
    }
    map.insert(
        "path".to_owned(),
        Value::String(target.to_string_lossy().into_owned()),
    );
    Ok(map)
}

fn first_text(result: &Value) -> Option<&str> {
    result
        .get("content")?
        .as_array()?
        .iter()
        .filter(|part| part.get("type").and_then(Value::as_str) == Some("text"))
        .find_map(|part| part.get("text").and_then(Value::as_str))
}

fn limits_text(result: &Value) -> Option<String> {
    let structured = result.get("structuredContent")?;
    let value = structured
        .get("limits")
        .or_else(|| structured.get("warnings"))?;
    let text = match value {
        Value::String(text) => text.clone(),
        Value::Array(items) => items
            .iter()
            .map(|item| {
                item.as_str()
                    .map_or_else(|| item.to_string(), str::to_owned)
            })
            .collect::<Vec<_>>()
            .join("\n"),
        other => other.to_string(),
    };
    let mut text = text.trim().to_owned();
    cut(&mut text, SUMMARY_TEXT_MAX);
    (!text.is_empty()).then_some(text)
}

fn digest_of(tool: &str, result: &Value, truncated: bool) -> ReaDigest {
    let mut summary = first_text(result)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map_or_else(|| format!("{tool} returned no text"), str::to_owned);
    cut(&mut summary, SUMMARY_TEXT_MAX);
    ReaDigest {
        summary,
        limits: limits_text(result),
        truncated,
    }
}

pub fn digest_result(tool: &str, result: &Value) -> ReaDigest {
    digest_of(tool, result, result.to_string().len() > RESULT_MAX)
}

fn file_of(tool: &str, text: &str) -> (String, bool) {
    let tool = serde_json::to_string(tool).unwrap_or_default();
    if text.len() <= RESULT_MAX {
        return (
            format!("{{\"result\":{text},\"tool\":{tool},\"truncated\":false}}"),
            false,
        );
    }
    let mut budget = RESULT_MAX - CUT_MARGIN;
    loop {
        let mut end = budget.min(text.len());
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        let kept = serde_json::to_string(&text[..end]).unwrap_or_default();
        let wrapped = format!("{{\"result_text\":{kept},\"tool\":{tool},\"truncated\":true}}");
        if wrapped.len() <= RESULT_MAX || budget == 0 {
            return (wrapped, true);
        }
        budget = budget.saturating_sub(wrapped.len() - RESULT_MAX + CUT_MARGIN);
    }
}

pub fn result_file(tool: &str, result: &Value) -> (String, bool) {
    file_of(tool, &result.to_string())
}

pub fn save_result(tool: &str, result: &Value) -> (String, ReaDigest) {
    let text = result.to_string();
    let (file, truncated) = file_of(tool, &text);
    (file, digest_of(tool, result, truncated))
}

pub fn row_summary(tool: &str, digest: &ReaDigest) -> String {
    let first = digest.summary.lines().next().unwrap_or("").trim();
    let suffix = if digest.truncated {
        " (cut at 8 MiB)"
    } else {
        ""
    };
    let mut text = format!("{tool} → {first}");
    cut(&mut text, SUMMARY_MAX - suffix.len());
    text.push_str(suffix);
    text
}
