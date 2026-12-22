//! Line-level gutter diff marks computed with `similar`.

use std::collections::{BTreeMap, BTreeSet};

use similar::{DiffOp, TextDiff};

/// Origin/kind of one gutter mark. Agent and user marks are additions or modifications;
/// deletions are shown as the red notch regardless of origin.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GutterMark {
    Agent,
    User,
    Deleted,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GutterMarks {
    pub lines: BTreeMap<usize, GutterMark>,
}

impl GutterMarks {
    pub fn at(&self, line: usize) -> Option<GutterMark> {
        self.lines.get(&line).copied()
    }
}

fn current_line_count(text: &str) -> usize {
    text.lines().count().max(1)
}

fn mark_user_diff(base: &str, current: &str, out: &mut BTreeMap<usize, GutterMark>) {
    let diff = TextDiff::from_lines(base, current);
    let current_lines = current_line_count(current);
    for op in diff.ops() {
        match *op {
            DiffOp::Equal { .. } => {}
            DiffOp::Insert {
                new_index, new_len, ..
            } => {
                for line in new_index..new_index + new_len {
                    out.insert(line, GutterMark::User);
                }
            }
            DiffOp::Delete { new_index, .. } => {
                out.insert(new_index.min(current_lines - 1), GutterMark::Deleted);
            }
            DiffOp::Replace {
                old_len,
                new_index,
                new_len,
                ..
            } => {
                for line in new_index..new_index + new_len {
                    out.insert(line, GutterMark::User);
                }
                if old_len > new_len {
                    out.insert(
                        (new_index + new_len).min(current_lines - 1),
                        GutterMark::Deleted,
                    );
                }
            }
        }
    }
}

fn changed_lines_in_new(base: &str, new: &str) -> BTreeSet<usize> {
    let diff = TextDiff::from_lines(base, new);
    let mut lines = BTreeSet::new();
    for op in diff.ops() {
        match *op {
            DiffOp::Insert {
                new_index, new_len, ..
            }
            | DiffOp::Replace {
                new_index, new_len, ..
            } => {
                for line in new_index..new_index + new_len {
                    lines.insert(line);
                }
            }
            DiffOp::Equal { .. } | DiffOp::Delete { .. } => {}
        }
    }
    lines
}

/// Compute origin-aware gutter marks.
///
/// `agent_before` is the checkpoint immediately before the latest turn and `agent_after`
/// is the checkpoint after it (`None` while that turn is still running, which uses the
/// current text as the in-progress agent result). Lines introduced or changed in that
/// turn are agent marks while they survive unchanged into `current`; edits after the
/// post-turn checkpoint become user marks. `user_base` is HEAD and covers files with no
/// agent turn, plus user edits that already existed before the turn and survived it.
/// Deletions are shown as the red notch regardless of origin.
pub fn compute_gutter_marks(
    agent_before: Option<&str>,
    agent_after: Option<&str>,
    user_base: Option<&str>,
    current: &str,
) -> GutterMarks {
    let mut lines = BTreeMap::new();
    let current_lines = current_line_count(current);

    if let Some(agent_before) = agent_before {
        let agent_after = agent_after.unwrap_or(current);
        let agent_lines = changed_lines_in_new(agent_before, agent_after);
        let agent_deletions = deletion_positions_in_new(agent_before, agent_after);
        let before_to_after = equal_line_mapping(agent_before, agent_after);
        let preexisting_user_lines = user_base
            .map(|base| changed_lines_in_new(base, agent_before))
            .unwrap_or_default()
            .into_iter()
            .filter_map(|line| before_to_after.get(&line).copied())
            .collect::<BTreeSet<_>>();

        for position in agent_deletions {
            lines.insert(position.min(current_lines - 1), GutterMark::Deleted);
        }

        let diff = TextDiff::from_lines(agent_after, current);
        for op in diff.ops() {
            match *op {
                DiffOp::Equal {
                    old_index,
                    new_index,
                    len,
                } => {
                    for offset in 0..len {
                        let before_line = old_index + offset;
                        if agent_lines.contains(&before_line) {
                            lines.insert(new_index + offset, GutterMark::Agent);
                        } else if preexisting_user_lines.contains(&before_line) {
                            lines.insert(new_index + offset, GutterMark::User);
                        }
                    }
                }
                DiffOp::Insert {
                    new_index, new_len, ..
                } => {
                    for line in new_index..new_index + new_len {
                        lines.insert(line, GutterMark::User);
                    }
                }
                DiffOp::Delete { new_index, .. } => {
                    lines.insert(new_index.min(current_lines - 1), GutterMark::Deleted);
                }
                DiffOp::Replace {
                    old_len,
                    new_index,
                    new_len,
                    ..
                } => {
                    for line in new_index..new_index + new_len {
                        lines.insert(line, GutterMark::User);
                    }
                    if old_len > new_len {
                        lines.insert(
                            (new_index + new_len).min(current_lines - 1),
                            GutterMark::Deleted,
                        );
                    }
                }
            }
        }
        return GutterMarks { lines };
    }

    if let Some(user_base) = user_base {
        mark_user_diff(user_base, current, &mut lines);
    }
    GutterMarks { lines }
}

fn equal_line_mapping(old: &str, new: &str) -> BTreeMap<usize, usize> {
    let diff = TextDiff::from_lines(old, new);
    let mut mapping = BTreeMap::new();
    for op in diff.ops() {
        if let DiffOp::Equal {
            old_index,
            new_index,
            len,
        } = *op
        {
            for offset in 0..len {
                mapping.insert(old_index + offset, new_index + offset);
            }
        }
    }
    mapping
}

fn deletion_positions_in_new(base: &str, new: &str) -> BTreeSet<usize> {
    let diff = TextDiff::from_lines(base, new);
    let mut positions = BTreeSet::new();
    for op in diff.ops() {
        match *op {
            DiffOp::Delete { new_index, .. } => {
                positions.insert(new_index);
            }
            DiffOp::Replace {
                old_len,
                new_index,
                new_len,
                ..
            } if old_len > new_len => {
                positions.insert(new_index + new_len);
            }
            _ => {}
        }
    }
    positions
}
