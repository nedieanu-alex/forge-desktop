use std::error::Error;
use std::fmt::Write;
use std::path::{Path, PathBuf};

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Meta {
    id: String,
    label: String,
    description: String,
    source: String,
    url: String,
    licence: String,
    version: String,
    note: String,
    icon: String,
}

fn main() -> Result<(), Box<dyn Error>> {
    let root = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR")?).join("packs");
    let out = PathBuf::from(std::env::var("OUT_DIR")?).join("packs.rs");
    println!("cargo:rerun-if-changed=packs");
    let mut code = String::from("&[\n");
    for dir in entries(&root)?.into_iter().filter(|path| path.is_dir()) {
        let meta: Meta = serde_json::from_str(&std::fs::read_to_string(dir.join("pack.json"))?)?;
        if dir.file_name().and_then(|name| name.to_str()) != Some(meta.id.as_str()) {
            return Err(format!("pack `{}` must live in packs/{}", meta.id, meta.id).into());
        }
        writeln!(code, "Pack {{")?;
        for (field, value) in [
            ("id", &meta.id),
            ("label", &meta.label),
            ("description", &meta.description),
            ("source", &meta.source),
            ("url", &meta.url),
            ("licence", &meta.licence),
            ("version", &meta.version),
            ("note", &meta.note),
            ("icon", &meta.icon),
        ] {
            writeln!(code, "{field}: {value:?},")?;
        }
        let licence = included(&dir.join("LICENSE"));
        let credits = dir.join("NOTICE");
        if credits.is_file() {
            writeln!(
                code,
                "licence_text: concat!({}, \"\\n\", {licence}),",
                included(&credits)
            )?;
        } else {
            writeln!(code, "licence_text: {licence},")?;
        }
        for folder in ["skills", "roles"] {
            writeln!(code, "{folder}: &[")?;
            let path = dir.join(folder);
            if path.is_dir() {
                for file in entries(&path)? {
                    let name = file
                        .file_name()
                        .and_then(|name| name.to_str())
                        .and_then(|name| name.strip_suffix(".md"))
                        .ok_or_else(|| format!("only .md files belong in {}", path.display()))?;
                    writeln!(
                        code,
                        "PackFile {{ name: {name:?}, text: {} }},",
                        included(&file)
                    )?;
                }
            }
            writeln!(code, "],")?;
        }
        writeln!(code, "}},")?;
    }
    code.push(']');
    std::fs::write(out, code)?;
    Ok(())
}

fn entries(dir: &Path) -> std::io::Result<Vec<PathBuf>> {
    let mut paths = std::fs::read_dir(dir)?
        .map(|entry| entry.map(|entry| entry.path()))
        .collect::<std::io::Result<Vec<_>>>()?;
    paths.sort();
    Ok(paths)
}

fn included(path: &Path) -> String {
    format!("include_str!({:?})", path.display().to_string())
}
