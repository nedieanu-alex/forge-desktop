use forge_core::views_m8::ImportEntry;

use super::*;

const ENTRIES_MAX: usize = 2000;
const SHOWN_CHARS: usize = 200;
const SKILL_FILE: &str = "SKILL.md";
const NOT_SKILLS: [&str; 4] = ["readme.md", "license.md", "changelog.md", "notice.md"];
const ALREADY_THERE: &str = "already there";
const A_LINK: &str = "it is a link, so it was not followed";
const NOT_TEXT: &str = "it is not a text file";
const BAD_NAME: &str = "a name is a-z, 0-9 and hyphens, starting with a letter";

struct Entry {
    name: String,
    kind: std::fs::FileType,
    path: PathBuf,
}

struct Candidate {
    name: String,
    description: String,
    text: String,
    problem: Option<String>,
}

impl Candidate {
    fn refused(name: &str, why: &str) -> Self {
        Candidate {
            name: name.to_owned(),
            description: String::new(),
            text: String::new(),
            problem: Some(why.to_owned()),
        }
    }

    fn entry(&self) -> ImportEntry {
        ImportEntry {
            name: clip(&self.name),
            description: clip(&self.description),
            problem: self.problem.clone(),
        }
    }
}

#[derive(Default)]
struct Scan {
    found: Vec<Candidate>,
    left_out: usize,
}

fn clip(text: &str) -> String {
    text.chars().take(SHOWN_CHARS).collect()
}

fn people_only(actor: Option<SessionId>) -> Option<LibraryReply> {
    (actor.is_some()
        || crate::surface_wire::current_workflow().is_some()
        || crate::surface_wire::current_device().is_some())
    .then(|| {
        refused(CallRefusal::PeopleOnly {
            why: "only a person imports skills from a folder, in Settings > Skills; an agent saves one skill with skill.save".to_owned(),
        })
    })
}

fn children(dir: &Path) -> Result<Vec<Entry>, CallRefusal> {
    let read = |err: std::io::Error| failed("reading the folder", &err);
    let mut out = Vec::new();
    for entry in std::fs::read_dir(dir).map_err(read)? {
        let entry = entry.map_err(read)?;
        if out.len() == ENTRIES_MAX {
            return Err(invalid(
                "path",
                "that folder holds more than 2,000 files; pick the folder that holds the skills",
            ));
        }
        out.push(Entry {
            name: entry.file_name().to_string_lossy().into_owned(),
            kind: entry.file_type().map_err(read)?,
            path: entry.path(),
        });
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(out)
}

fn skill_file(entries: &[Entry]) -> Option<&Entry> {
    entries
        .iter()
        .find(|entry| entry.name.eq_ignore_ascii_case(SKILL_FILE) && !entry.kind.is_dir())
}

fn markdown_stem(name: &str) -> Option<&str> {
    let (stem, ext) = name.rsplit_once('.')?;
    let other = NOT_SKILLS.iter().any(|not| name.eq_ignore_ascii_case(not));
    (ext.eq_ignore_ascii_case("md") && !other).then_some(stem)
}

fn unquote(value: &str) -> &str {
    ['"', '\'']
        .iter()
        .find_map(|&quote| value.strip_prefix(quote)?.strip_suffix(quote))
        .unwrap_or(value)
}

fn front_value(raw: &str, key: &str) -> Option<String> {
    let mut lines = raw.lines();
    if lines.next()?.trim_end() != "---" {
        return None;
    }
    while let Some(line) = lines.next() {
        if line.trim_end() == "---" {
            break;
        }
        let Some(rest) = line
            .strip_prefix(key)
            .and_then(|rest| rest.strip_prefix(':'))
        else {
            continue;
        };
        let value = rest.trim();
        if value.is_empty() || value.starts_with('>') || value.starts_with('|') {
            let block: Vec<&str> = lines
                .take_while(|line| line.starts_with([' ', '\t']))
                .map(str::trim)
                .collect();
            return Some(block.join(" "));
        }
        return Some(unquote(value).to_owned());
    }
    None
}

fn read_skill(file: &Path) -> Result<String, &'static str> {
    const UNREADABLE: &str = "it could not be read";
    let meta = std::fs::symlink_metadata(file).map_err(|_| UNREADABLE)?;
    if meta.file_type().is_symlink() {
        return Err(A_LINK);
    }
    if !meta.is_file() {
        return Err(UNREADABLE);
    }
    if meta.len() > FILE_READ_MAX_BYTES {
        return Err("the file is over 48 KB");
    }
    let bytes = std::fs::read(file).map_err(|_| UNREADABLE)?;
    let text = String::from_utf8(bytes).map_err(|_| NOT_TEXT)?;
    if text.contains('\0') {
        return Err(NOT_TEXT);
    }
    Ok(text.trim_start_matches('\u{feff}').to_owned())
}

fn why(refusal: &CallRefusal) -> String {
    match refusal {
        CallRefusal::Invalid { field, .. } if field == "description" => {
            "it has no description line at the top".to_owned()
        }
        CallRefusal::Invalid { why, .. } => why.clone(),
        CallRefusal::TooLarge { what, max_bytes } => format!("{what} is over {max_bytes} bytes"),
        other => other.to_string(),
    }
}

fn candidate(folder_name: &str, file: &Path, named_inside: bool) -> Candidate {
    let raw = match read_skill(file) {
        Ok(raw) => raw,
        Err(problem) => return Candidate::refused(folder_name, problem),
    };
    let name = named_inside
        .then(|| front_value(&raw, "name"))
        .flatten()
        .unwrap_or_else(|| folder_name.to_owned());
    let Some(id) = SkillName::try_from(name.as_str())
        .ok()
        .filter(|_| valid_skill(&name))
    else {
        return Candidate::refused(&name, BAD_NAME);
    };
    let doc = SkillDoc {
        name: id,
        description: front_value(&raw, "description").unwrap_or_default(),
        text: parse(&raw).body,
    };
    let description = one_line(&doc.description);
    let problem = check_skill(&doc, &description).err().map(|err| why(&err));
    Candidate {
        name,
        description,
        text: doc.text,
        problem,
    }
}

fn scan(root: &Path, target: &Folder) -> Result<Scan, CallRefusal> {
    if !root.is_absolute() {
        return Err(invalid("path", "give the folder's full path"));
    }
    match std::fs::metadata(root) {
        Ok(meta) if meta.is_dir() => {}
        Ok(_) => return Err(invalid("path", "that is a file, not a folder")),
        Err(_) => return Err(invalid("path", "there is no folder there")),
    }
    let entries = children(root)?;
    let mut scan = Scan::default();
    if let Some(skill) = skill_file(&entries) {
        let folder_name = root
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        scan.found.push(candidate(&folder_name, &skill.path, true));
        scan.left_out = entries.len() - 1;
    } else {
        for entry in &entries {
            if entry.kind.is_symlink() {
                let name = markdown_stem(&entry.name).unwrap_or(&entry.name);
                scan.found.push(Candidate::refused(name, A_LINK));
            } else if entry.kind.is_dir() {
                let inside = children(&entry.path)?;
                match skill_file(&inside) {
                    Some(skill) => {
                        scan.found.push(candidate(&entry.name, &skill.path, false));
                        scan.left_out += inside.len() - 1;
                    }
                    None => scan.left_out += 1,
                }
            } else if let Some(stem) = markdown_stem(&entry.name) {
                scan.found.push(candidate(stem, &entry.path, false));
            } else {
                scan.left_out += 1;
            }
        }
    }
    scan.left_out += scan.found.len().saturating_sub(FILES_MAX);
    scan.found.truncate(FILES_MAX);
    let mut seen = BTreeSet::new();
    for found in scan
        .found
        .iter_mut()
        .filter(|found| found.problem.is_none())
    {
        if !seen.insert(found.name.clone()) {
            found.problem = Some("another entry in this folder has the same name".to_owned());
        } else if std::fs::symlink_metadata(target.file(&found.name)).is_ok() {
            found.problem = Some(ALREADY_THERE.to_owned());
        }
    }
    Ok(scan)
}

pub(super) async fn find(
    shared: &Shared,
    actor: Option<SessionId>,
    at: Where,
    path: String,
) -> Result<LibraryReply, IpcError> {
    if let Some(refusal) = people_only(actor) {
        return Ok(refusal);
    }
    let target = folder(shared, at, Kind::Skill).await?;
    let found = run(move || scan(Path::new(&path), &target)).await?;
    Ok(match found {
        Ok(scan) => LibraryReply::Found {
            entries: scan.found.iter().map(Candidate::entry).collect(),
            left_out: u32::try_from(scan.left_out).unwrap_or(u32::MAX),
        },
        Err(refusal) => refused(refusal),
    })
}

type Saved = (Vec<(String, u64)>, Vec<ImportEntry>);

fn save(root: &Path, target: &Folder, names: &BTreeSet<String>) -> Result<Saved, CallRefusal> {
    let scan = scan(root, target)?;
    let mut saved = Vec::new();
    let mut skipped = Vec::new();
    for name in names {
        let mut same = scan.found.iter().filter(|found| found.name == *name);
        let Some(found) = same
            .clone()
            .find(|found| found.problem.is_none())
            .or_else(|| same.next())
        else {
            skipped.push(Candidate::refused(name, "it is no longer in the folder").entry());
            continue;
        };
        if found.problem.is_some() {
            skipped.push(found.entry());
            continue;
        }
        let content = render(
            &[
                ("name", name.as_str()),
                ("description", found.description.as_str()),
            ],
            &found.text,
        );
        match write_file(target, Kind::Skill, name, &content, None, true) {
            Ok(rev) => saved.push((name.clone(), rev)),
            Err(refusal) => skipped.push(Candidate::refused(name, &why(&refusal)).entry()),
        }
    }
    Ok((saved, skipped))
}

pub(super) async fn import(
    shared: &Shared,
    actor: Option<SessionId>,
    at: Where,
    path: String,
    names: Vec<String>,
) -> Result<LibraryReply, IpcError> {
    if let Some(refusal) = people_only(actor) {
        return Ok(refusal);
    }
    let target = folder(shared, at, Kind::Skill).await?;
    let names: BTreeSet<String> = names.into_iter().collect();
    let done = run(move || save(Path::new(&path), &target, &names)).await?;
    let (saved, skipped) = match done {
        Ok(done) => done,
        Err(refusal) => return Ok(refused(refusal)),
    };
    for (name, rev) in &saved {
        let reply = LibraryReply::Saved {
            at,
            name: name.clone(),
            rev: *rev,
        };
        announce(shared, Kind::Skill, actor, &reply).await;
    }
    Ok(LibraryReply::Imported {
        at,
        saved: saved.into_iter().map(|(name, _)| name).collect(),
        skipped,
    })
}
