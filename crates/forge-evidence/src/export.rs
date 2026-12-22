use std::path::{Path, PathBuf};

use forge_core::ipc_evidence::{EvidenceBy, FindingId, FindingRow, InvestigationRow};
use forge_core::surface::evidence::{UNTRUSTED_SOURCE, fence_untrusted};

use crate::brief::ItemSummary;
use crate::paths::is_link;

pub const EXPORT_FOLDER: [&str; 2] = ["docs", "findings"];
const SLUG_MAX: usize = 40;
const OWN_FILE_READ: u64 = 64 * 1024;
const LINE_CHARS: usize = 200;

#[derive(Debug, thiserror::Error)]
pub enum ExportError {
    #[error("{0} is a link or junction; Forge will not write through it")]
    Link(String),
    #[error("{0} is not a folder")]
    NotAFolder(String),
    #[error("{0} resolves outside the project")]
    Outside(String),
    #[error("{0} already exists and was not written by Forge for this finding")]
    NotOurs(String),
    #[error("{path}: {reason}")]
    Io { path: String, reason: String },
}

fn io_error(path: &Path, err: &std::io::Error) -> ExportError {
    ExportError::Io {
        path: path.display().to_string(),
        reason: err.to_string(),
    }
}

pub fn slug(name: &str) -> String {
    let mut out = String::new();
    for c in name.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else if !out.ends_with('-') && !out.is_empty() {
            out.push('-');
        }
    }
    let trimmed = out.trim_end_matches('-');
    let short: String = trimmed.chars().take(SLUG_MAX).collect();
    let short = short.trim_end_matches('-');
    if short.is_empty() {
        "investigation".to_owned()
    } else {
        short.to_owned()
    }
}

fn one_line(text: &str, max_chars: usize) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= max_chars {
        return flat;
    }
    let mut out: String = flat.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
}

fn by_words(by: EvidenceBy) -> String {
    match by {
        EvidenceBy::You => "a person".to_owned(),
        EvidenceBy::Session(id) => format!("agent session #{}", id.0),
    }
}

pub fn finding_markdown(inv: &InvestigationRow, f: &FindingRow, cites: &[ItemSummary]) -> String {
    let mut out = format!(
        "---\nforge-finding: {}\nforge-investigation: {}\n---\n\n# {}\n\n- Kind: {}\n- Status: {}\n- Investigation: {} ({})\n- Filed by: {}\n\n## What\n\n{}\n",
        f.id.0,
        inv.id.0,
        one_line(&f.title, LINE_CHARS),
        f.kind,
        f.status,
        one_line(&inv.name, LINE_CHARS),
        inv.kind,
        by_words(f.by),
        f.what.trim()
    );
    if !f.cites.is_empty() {
        out.push_str("\n## Evidence\n\n");
        let mut listed = String::new();
        for cite in &f.cites {
            match cites.iter().find(|found| found.item == *cite) {
                Some(found) => {
                    listed.push_str(&format!(
                        "- {cite}: {}\n",
                        one_line(&found.summary, LINE_CHARS)
                    ));
                }
                None => listed.push_str(&format!("- {cite}\n")),
            }
        }
        out.push_str(&fence_untrusted(UNTRUSTED_SOURCE, &listed));
    }
    out
}

pub fn export_path(project_root: &Path, inv: &InvestigationRow, f: FindingId) -> PathBuf {
    let mut path = project_root.to_path_buf();
    for part in EXPORT_FOLDER {
        path.push(part);
    }
    path.join(format!("{}-f{}.md", slug(&inv.name), f.0))
}

pub fn owns(existing: &str, f: FindingId) -> bool {
    let mut lines = existing.lines();
    if lines.next().map(str::trim) != Some("---") {
        return false;
    }
    let want = format!("forge-finding: {}", f.0);
    lines
        .take_while(|line| line.trim() != "---")
        .any(|line| line.trim() == want)
}

fn ensure_folder(path: &Path) -> Result<(), ExportError> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if is_link(&meta) => Err(ExportError::Link(path.display().to_string())),
        Ok(meta) if meta.is_dir() => Ok(()),
        Ok(_) => Err(ExportError::NotAFolder(path.display().to_string())),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            std::fs::create_dir(path).map_err(|err| io_error(path, &err))
        }
        Err(err) => Err(io_error(path, &err)),
    }
}

pub fn write_finding(
    project_root: &Path,
    inv: &InvestigationRow,
    f: &FindingRow,
    cites: &[ItemSummary],
) -> Result<String, ExportError> {
    let mut folder = project_root.to_path_buf();
    for part in EXPORT_FOLDER {
        folder.push(part);
        ensure_folder(&folder)?;
    }
    let canonical_root = std::fs::canonicalize(project_root).map_err(|e| io_error(&folder, &e))?;
    let canonical_folder = std::fs::canonicalize(&folder).map_err(|e| io_error(&folder, &e))?;
    if !canonical_folder.starts_with(&canonical_root) {
        return Err(ExportError::Outside(folder.display().to_string()));
    }
    let file = export_path(project_root, inv, f.id);
    match std::fs::symlink_metadata(&file) {
        Ok(meta) if is_link(&meta) => {
            return Err(ExportError::Link(file.display().to_string()));
        }
        Ok(meta) => {
            let own = meta.is_file()
                && meta.len() <= OWN_FILE_READ
                && std::fs::read_to_string(&file).is_ok_and(|text| owns(&text, f.id));
            if !own {
                return Err(ExportError::NotOurs(relative_text(&file, project_root)));
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => return Err(io_error(&file, &err)),
    }
    std::fs::write(&file, finding_markdown(inv, f, cites)).map_err(|err| io_error(&file, &err))?;
    Ok(relative_text(&file, project_root))
}

fn relative_text(path: &Path, root: &Path) -> String {
    let relative = path.strip_prefix(root).unwrap_or(path);
    relative
        .components()
        .map(|part| part.as_os_str().to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join("/")
}
