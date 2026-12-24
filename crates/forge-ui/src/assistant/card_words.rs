use forge_core::surface::Class;
use forge_core::surface::approval::ApprovalView;
use forge_core::surface::catalogue::catalogue;

const WHY_CHARS: usize = 110;
const TITLE_CHARS: usize = 60;

pub fn only_reads(action: &str) -> bool {
    matches!(action, "tool.Read" | "tool.Grep" | "tool.Glob")
}

fn target<'a>(view: &'a ApprovalView, name: &str) -> Option<&'a str> {
    let targets = view.intent.targets.iter();
    let mut found = targets.filter_map(|target| target.strip_prefix(name));
    found
        .next()
        .map(str::trim)
        .filter(|found| !found.is_empty())
}

fn short(text: &str, most: usize) -> String {
    let line = text.lines().next().unwrap_or_default();
    let clean: String = line.chars().filter(|c| !c.is_control()).collect();
    if clean.chars().count() <= most {
        return clean.trim_end_matches(['.', ' ']).to_owned();
    }
    let cut: String = clean.chars().take(most).collect();
    let whole = cut
        .rsplit_once(' ')
        .map_or(cut.as_str(), |(whole, _)| whole);
    whole.trim_end_matches([',', '.', ' ']).to_owned()
}

fn wish(view: &ApprovalView) -> String {
    let action = view.action.as_str();
    if let Some(tool) = action.strip_prefix("tool.") {
        let file = || {
            let path = target(view, "file_path=").or_else(|| target(view, "notebook_path="))?;
            path.rsplit(['/', '\\']).next().map(str::to_owned)
        };
        return match tool {
            "Read" => "read some files".to_owned(),
            "Grep" | "Glob" => "search some files".to_owned(),
            "WebSearch" => "search the web".to_owned(),
            "WebFetch" => "open a web page".to_owned(),
            "Write" | "Edit" | "MultiEdit" | "NotebookEdit" => file().map_or_else(
                || "change a file".to_owned(),
                |file| format!("change {file}"),
            ),
            other => format!(
                "use the tool {}",
                short(&other.replace('_', " "), WHY_CHARS)
            ),
        };
    }
    if action == "bash" || action.starts_with("bash.") {
        let program = action.strip_prefix("bash.");
        let command = program.map_or_else(
            || "run a command".to_owned(),
            |program| format!("run {program}"),
        );
        return match target(view, "why: ") {
            Some(why) => format!("{command}. It says: {}", short(why, WHY_CHARS)),
            None => command,
        };
    }
    match catalogue().action(action) {
        Ok(spec) => format!("do this: {}", spec.label),
        Err(_) => "do something. It is on the screen".to_owned(),
    }
}

pub fn ask(view: &ApprovalView, mine: bool) -> String {
    let who = if mine {
        "I need".to_owned()
    } else {
        let title = short(&view.asker.title, TITLE_CHARS);
        format!("The chat {title} needs")
    };
    let gone = view.class == Class::Destructive && view.intent.undo.is_none();
    let end = if gone { " It cannot be undone." } else { "" };
    format!("{who} your okay to {}.{end}", wish(view))
}
