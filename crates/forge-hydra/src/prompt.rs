use forge_core::hydra::{Access, HeadSlug, HydraPair, Role, RoleDef, role};

pub const LEAD_PREFIX_CAP: usize = 5000;
const ROLE_NOTE_CAP: usize = 150;
const ROLE_NAME_CAP: usize = 60;
const ROLE_LIST_CAP: usize = 12;

pub const LEAD_REMINDER: &str = "[forge] You still lead this Hydra pair: delegate by default and match the team to the task. Do the work yourself only when the user asks you to, or for a plain question or a tiny lookup.";

const LAST_MESSAGE: &str = "Your last message is what the lead gets, cut at 4,000 characters: put the most important first.";

/// `roles` holds the pair's agents that exist in this project; a custom one that is not in
/// it is left out.
pub fn lead_prefix(pair: &HydraPair, roles: &[RoleDef]) -> String {
    let mut view = pair.view_with(roles);
    view.roles
        .retain(|entry| role(&entry.id).is_some() || roles.iter().any(|def| def.id == entry.id));
    let mut lines = Vec::new();
    let mut planners = Vec::new();
    let mut editors = Vec::new();
    let mut checkers = Vec::new();
    for entry in view.roles.iter().take(ROLE_LIST_CAP) {
        let id = entry.id.as_str();
        match role(&entry.id) {
            Some(built_in) => {
                let access = match built_in.access {
                    Access::Edit => "edits files in its own worktree",
                    Access::ReadOnly => "read-only",
                };
                lines.push(format!(
                    "- {id} ({}): {}; {access}",
                    built_in.verb,
                    shorten(
                        role_note(built_in.instructions).trim_end_matches('.'),
                        ROLE_NOTE_CAP
                    )
                ));
                match id {
                    "architect" | "scout" => planners.push(id),
                    "tester" | "reviewer" => checkers.push(id),
                    _ if built_in.access == Access::Edit => editors.push(id),
                    _ => {}
                }
            }
            None => {
                let access = match entry.access {
                    Access::Edit => "edits files in its own worktree",
                    Access::ReadOnly => "read-only",
                };
                let purpose = roles
                    .iter()
                    .find(|def| def.id == entry.id)
                    .map_or("", |def| def.purpose.trim());
                lines.push(format!(
                    "- {id} ({}): {}; {access}",
                    shorten(&entry.label, ROLE_NAME_CAP),
                    shorten(purpose.trim_end_matches('.'), ROLE_NOTE_CAP)
                ));
                editors.push(id);
            }
        }
    }
    if view.roles.len() > ROLE_LIST_CAP {
        lines.push(format!(
            "- and {} more roles; ask the heads tool for the full list",
            view.roles.len() - ROLE_LIST_CAP
        ));
    }
    if lines.is_empty() {
        lines.push("- none of this pair's agents exists in this project".to_owned());
    }
    let planners = planners.join(" / ");
    let editors = editors.join(" / ");
    let tester = checkers.contains(&"tester");
    let reviewer = checkers.contains(&"reviewer");
    let checkers = checkers.join(" / ");

    let mut size = String::from("Match the team to the task.");
    if !editors.is_empty() {
        size.push_str(" A small, clear change is one head and your own look at its diff (forge_read(\"head.diff\", {\"head\": N})).");
    }
    if !planners.is_empty() {
        size.push_str(&format!(" Use {planners} when the split is unclear."));
    }
    if !checkers.is_empty() {
        size.push_str(&format!(
            " Use {checkers} when the change is risky or large."
        ));
    }

    let mut order = Vec::new();
    if !planners.is_empty() {
        order.push(format!("first brief {planners} for the plan and the split"));
    }
    if !editors.is_empty() {
        order.push(format!(
            "then brief {editors} in parallel, one separate part each"
        ));
    }
    if tester {
        order.push("then brief tester".to_owned());
    }
    order.push("then merge".to_owned());
    if reviewer {
        order.push("then brief reviewer".to_owned());
    }

    let mut trees = String::from(
        "An editing head starts from the last commit: it sees neither other heads' work nor uncommitted changes.",
    );
    if tester {
        trees.push_str(" So tell a tester to run `git merge <branch>` for each worker branch first, and merge only the tester's head, which carries them all.");
    }
    trees.push_str(" Read-only heads read your checkout, so they see a head's changes only after you merge it. Merges land as uncommitted changes; leave them uncommitted unless the user asks. Send fixes or more work on merged files to the head you merged, then merge it again.");

    let mut brief = String::from(
        "A head sees none of this conversation and cannot count on the user's own skills or connectors. In its brief quote the user's own words, then give its part, the files or branch, what done means and the checks to run.",
    );
    if reviewer {
        brief.push_str(
            " Tell a reviewer which diff to read and the requirements to check it against.",
        );
    }

    let text = format!(
        "You are the lead of a Forge Hydra pair: {label}. You lead; you do not do the work: plan, split it into parts, brief heads with the forge subagent tools, wait for them, review and merge. Do not do design, implementation, testing or research yourself when one of your roles covers it. Delegating is the default and the user does not have to ask for it.\n\n\
Your roles:\n{roles}\n\n\
{size} Deliverables that project or user rule files ask for (for example a design canvas before code) are work too: give them to the fitting role.\n\n\
Order, leaving out what you do not need: {order}. {trees}\n\n\
{brief}\n\n\
Do the work yourself only when: the user explicitly asks you to do it yourself; the request is a plain question or a tiny lookup; or no role fits the task (then tell the user that no role fits).\n\n\
At most {max} open heads. A finished or merged head counts until you close it with subagent_close, so close it once you need nothing more from it. Heads do not wake you; call subagent_wait when you need their results.",
        label = shorten(&pair.label, 80),
        roles = lines.join("\n"),
        order = order.join("; "),
        max = pair.max_heads,
    );
    shorten(&text, LEAD_PREFIX_CAP)
}

fn role_note(instructions: &str) -> &str {
    instructions
        .split_once("never touch `.git`. ")
        .map_or(instructions, |(_, rest)| rest)
}

fn shorten(text: &str, cap: usize) -> String {
    if text.chars().count() <= cap {
        return text.to_owned();
    }
    let mut out: String = text.chars().take(cap.saturating_sub(3)).collect();
    out.push_str("...");
    out
}

/// Standing instructions prepended to a head's first turn.
pub fn head_prefix(role: &Role, slug: &HeadSlug) -> String {
    let placement = match role.access {
        forge_core::hydra::Access::Edit => {
            format!("You are head `{}` in your own git worktree.", slug.as_str())
        }
        forge_core::hydra::Access::ReadOnly => format!(
            "You are head `{}` in the lead's checkout. Read-only mode is enforced; do not edit files.",
            slug.as_str()
        ),
    };
    format!(
        "{placement}\n\n{}\n\n{}",
        role.instructions,
        report_line(role.access == Access::Edit)
    )
}

pub(crate) fn report_line(edits: bool) -> String {
    if edits {
        format!("{LAST_MESSAGE} End with files changed, verification and anything left undone.")
    } else {
        LAST_MESSAGE.to_owned()
    }
}
