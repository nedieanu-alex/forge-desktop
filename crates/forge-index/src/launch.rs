use std::ffi::OsString;
use std::path::{Path, PathBuf};

use forge_paths::fence::ProcessFence;
use forge_paths::os::ProcessSpec;

use crate::pins::CODEGRAPH_NODE_ARGS;

const NODE_PROGRAM: &str = "node.exe";
const ENTRY_SCRIPT: [&str; 4] = ["lib", "dist", "bin", "codegraph.js"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Launch {
    pub program: PathBuf,
    pub prefix: Vec<OsString>,
}

impl Launch {
    pub fn for_entry(entry: &Path) -> Launch {
        if let Some(root) = node_layout_root(entry) {
            let script = ENTRY_SCRIPT
                .iter()
                .fold(root.clone(), |dir, part| dir.join(part));
            let mut prefix: Vec<OsString> =
                CODEGRAPH_NODE_ARGS.iter().map(OsString::from).collect();
            prefix.push(script.into_os_string());
            return Launch {
                program: root.join(NODE_PROGRAM),
                prefix,
            };
        }
        Launch {
            program: entry.to_path_buf(),
            prefix: Vec::new(),
        }
    }

    pub fn args<I, S>(&self, rest: I) -> Vec<OsString>
    where
        I: IntoIterator<Item = S>,
        S: Into<OsString>,
    {
        self.prefix
            .iter()
            .cloned()
            .chain(rest.into_iter().map(Into::into))
            .collect()
    }

    pub fn string_args(&self, rest: &[String]) -> Vec<String> {
        self.args(rest.iter().map(String::as_str))
            .into_iter()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect()
    }

    pub fn spec<I, S>(&self, fence: &ProcessFence, rest: I) -> ProcessSpec
    where
        I: IntoIterator<Item = S>,
        S: Into<OsString>,
    {
        fence.process_spec(self.program.as_os_str(), self.args(rest))
    }
}

pub fn is_node_layout(entry: &Path) -> bool {
    node_layout_root(entry).is_some()
}

fn node_layout_root(entry: &Path) -> Option<PathBuf> {
    if !cfg!(windows) {
        return None;
    }
    let bin = entry.parent()?;
    if !bin.file_name()?.eq_ignore_ascii_case("bin") {
        return None;
    }
    let root = bin.parent()?;
    let script = ENTRY_SCRIPT
        .iter()
        .fold(root.to_path_buf(), |dir, part| dir.join(part));
    (root.join(NODE_PROGRAM).is_file() && script.is_file()).then(|| root.to_path_buf())
}
