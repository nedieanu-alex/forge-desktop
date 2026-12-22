use forge_core::hydra::{Access, HeadSlug, HydraPair, Role, role};

pub const LEAD_PREFIX_CAP: usize = 5000;
const ROLE_NOTE_CAP: usize = 150;
const ROLE_LIST_CAP: usize = 12;

pub fn lead_prefix(pair: &HydraPair) -> String {
    let view = pair.view();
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
                    shorten(role_note(built_in.instructions), ROLE_NOTE_CAP)
                ));
                match id {
                    "architect" | "scout" => planners.push(id),
                    "tester" | "reviewer" => checkers.push(id),
                    _ if built_in.access == Access::Edit => editors.push(id),
                    _ => {}
                }
            }
            None => {
                lines.push(format!(
                    "- {id}: custom role of this pair; its own instructions apply when you create a head"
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
    let mut order = Vec::new();
    if !planners.is_empty() {
        order.push(format!(
            "first brief {} for the plan and the split into parts",
            planners.join(" / ")
        ));
    }
    if !editors.is_empty() {
        order.push(format!(
            "then brief {} in parallel, one separate part each",
            editors.join(" / ")
        ));
    }
    if !checkers.is_empty() {
        order.push(format!(
            "then brief {} on what was built",
            checkers.join(" / ")
        ));
    }
    order.push("then review the results and merge the heads".to_owned());
    let text = format!(
        "You are the lead of a Forge Hydra pair: {label}. You lead; you do not do the work. You plan, split the work into parts, brief heads with the forge subagent tools, wait for them, review what they return and merge it. You do not do design, implementation, testing or research work yourself when one of your roles covers it. Delegating is the default and the user does not have to ask for it.{nl}{nl}Your roles:{nl}{roles}{nl}{nl}Default order: {order}. Deliverables that project or user rule files ask for (for example a design canvas before code) are work too: give them to the fitting role.{nl}{nl}Do the work yourself only when: the user explicitly asks you to do it yourself; the request is a plain question or a tiny lookup; or no role fits the task (then tell the user that no role fits).{nl}{nl}The pair allows at most {max} live heads; wait for a head or close one before creating another. Heads work independently and do not wake you automatically; use subagent_wait when you need their results.",
        label = shorten(&pair.label, 80),
        roles = lines.join("\n"),
        order = order.join("; "),
        max = pair.max_heads,
        nl = "\n",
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
        forge_core::hydra::Access::Edit => format!(
            "You are head `{}` in your own git worktree. Commit early; never push.",
            slug.as_str()
        ),
        forge_core::hydra::Access::ReadOnly => format!(
            "You are head `{}` in the lead's checkout. Read-only mode is enforced; do not edit files.",
            slug.as_str()
        ),
    };
    format!(
        "{placement}\n\n{}\n\nAnswer the lead concisely with files changed, verification and anything left undone.",
        role.instructions
    )
}
