use std::collections::{HashMap, VecDeque};

use egui::{Align2, CornerRadius, Rect, Stroke, StrokeKind, Ui, pos2, vec2};
use forge_core::ipc_artifacts::{BoardId, EditBy};
use forge_core::surface::artifacts::ARTIFACT_PATCH;

use crate::settings::kit::Btn;
use crate::theme::{Theme, font_regular};
use crate::workspace::{ParkedConflict, ParkedNodeDraft, TextPiece};

pub const CHANGED: &str = "This board changed while you were editing";
pub const GONE: &str = "That text is gone; your text is copied";
pub const KEEP_MINE: &str = "Keep mine";
pub const USE_THEIRS: &str = "Use theirs";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Draft {
    pub fid: String,
    pub piece: Option<TextPiece>,
    pub text: Option<String>,
    pub base_rev: u64,
    pub sending: bool,
    again: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Conflict {
    pub board: BoardId,
    pub who: String,
    pub current: Option<u64>,
    pub gone: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resend {
    pub board: BoardId,
    pub fid: String,
    pub piece: Option<TextPiece>,
    pub text: String,
    pub rev: u64,
}

#[derive(Debug, Default)]
pub struct Drafts {
    drafts: HashMap<BoardId, Draft>,
    behind: HashMap<BoardId, VecDeque<Draft>>,
    own: HashMap<BoardId, (u64, u64)>,
    conflicts: Vec<Conflict>,
}

pub fn who_label(by: &EditBy) -> String {
    match by {
        EditBy::You => "you".to_owned(),
        EditBy::Session(id) => format!("session #{}", id.0),
        EditBy::File => "a file edit".to_owned(),
        EditBy::Forge => "Forge".to_owned(),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stale {
    pub current: Option<u64>,
    pub who: Option<String>,
}

pub fn parse_stale(message: &str) -> Stale {
    let lower = message.to_ascii_lowercase();
    let digits: String = lower
        .find("is at rev ")
        .map(|at| {
            lower[at + "is at rev ".len()..]
                .chars()
                .take_while(char::is_ascii_digit)
                .collect()
        })
        .unwrap_or_default();
    let who = lower.find("changed by ").map(|found| {
        let rest = &message[found + "changed by ".len()..];
        let end = rest.find([')', '\n']).unwrap_or(rest.len());
        let parts: Vec<&str> = rest[..end].split(", ").collect();
        parts
            .first()
            .copied()
            .unwrap_or("someone")
            .trim()
            .to_owned()
    });
    Stale {
        current: digits.parse().ok(),
        who,
    }
}

impl Drafts {
    pub fn from_page(&self, board: &BoardId, shown: u64) -> u64 {
        self.own
            .get(board)
            .filter(|(first, last)| shown + 1 >= *first && shown < *last)
            .map_or(shown, |(_, last)| *last)
    }

    pub fn wrote(&mut self, board: &BoardId, rev: u64) {
        let span = self.own.entry(board.clone()).or_insert((rev, rev));
        *span = if span.1 + 1 == rev {
            (span.0, rev)
        } else {
            (rev, rev)
        };
        if let Some(draft) = self.drafts.get_mut(board)
            && draft.base_rev + 1 == rev
        {
            draft.base_rev = rev;
        }
    }

    pub fn begin(&mut self, board: BoardId, fid: String, rev: u64) {
        let before = self.drafts.insert(
            board.clone(),
            Draft {
                fid,
                piece: None,
                text: None,
                base_rev: rev,
                sending: false,
                again: false,
            },
        );
        if let Some(sent) = before.filter(|draft| draft.sending) {
            self.behind.entry(board).or_default().push_back(sent);
        }
    }

    pub fn saved(&mut self, board: &BoardId, rev: u64) -> bool {
        self.wrote(board, rev);
        if self.leave_queue(board).is_none() {
            self.settled(board);
            return true;
        }
        let waiting = self.behind.get_mut(board).into_iter().flatten();
        for draft in waiting.chain(self.drafts.get_mut(board)) {
            draft.base_rev = draft.base_rev.max(rev);
        }
        false
    }

    fn leave_queue(&mut self, board: &BoardId) -> Option<Draft> {
        let queue = self.behind.get_mut(board)?;
        let first = queue.pop_front();
        if queue.is_empty() {
            self.behind.remove(board);
        }
        first
    }

    pub fn refused_behind(&mut self, board: &BoardId) -> Option<String> {
        self.leave_queue(board).and_then(|draft| draft.text)
    }

    fn in_flight(&self, board: &BoardId) -> Option<&Draft> {
        self.behind
            .get(board)
            .and_then(VecDeque::front)
            .or_else(|| self.drafts.get(board).filter(|draft| draft.sending))
    }

    pub fn next(&self, board: &BoardId) -> Option<Resend> {
        let draft = self.in_flight(board)?;
        Some(Resend {
            board: board.clone(),
            fid: draft.fid.clone(),
            piece: draft.piece.clone(),
            text: draft.text.clone()?,
            rev: draft.base_rev,
        })
    }

    pub fn send_again(&mut self) -> Vec<Resend> {
        let boards: Vec<BoardId> = self.drafts.keys().cloned().collect();
        let mut lost = Vec::new();
        for board in boards {
            let Some(resend) = self.next(&board) else {
                continue;
            };
            let queued = self.behind.get_mut(&board).and_then(VecDeque::front_mut);
            if let Some(draft) = queued.or_else(|| self.drafts.get_mut(&board)) {
                draft.again = true;
            }
            lost.push(resend);
        }
        lost
    }

    pub fn was_saved(&self, board: &BoardId, stale: &Stale) -> bool {
        stale.who.as_deref() == Some("you") && self.in_flight(board).is_some_and(|d| d.again)
    }

    pub fn unsent(&self) -> Option<String> {
        self.behind.iter().find_map(|(board, queue)| {
            let last = self.drafts.get(board).filter(|draft| draft.sending);
            let waiting = last.or_else(|| queue.iter().skip(1).last())?;
            waiting.text.clone()
        })
    }

    pub fn rev_for(&self, board: &BoardId, fid: &str, rev: u64) -> u64 {
        self.drafts
            .get(board)
            .filter(|draft| draft.fid == fid && self.conflict(board).is_none())
            .map_or(rev, |draft| draft.base_rev.max(rev))
    }

    pub fn outdated(&self, board: &BoardId, rev: u64) -> bool {
        self.conflict(board).is_none()
            && !self.behind.contains_key(board)
            && self
                .drafts
                .get(board)
                .is_some_and(|draft| !draft.sending && rev > draft.base_rev)
    }

    pub fn commit(
        &mut self,
        board: &BoardId,
        fid: &str,
        piece: Option<TextPiece>,
        text: String,
        rev: u64,
    ) -> bool {
        self.drafts.insert(
            board.clone(),
            Draft {
                fid: fid.to_owned(),
                piece,
                text: Some(text),
                base_rev: rev,
                sending: true,
                again: false,
            },
        );
        !self.behind.contains_key(board)
    }

    pub fn typed(&mut self, board: &BoardId, fid: &str, piece: Option<TextPiece>, text: String) {
        if let Some(draft) = self.drafts.get_mut(board)
            && draft.fid == fid
            && !draft.sending
        {
            draft.piece = piece;
            draft.text = Some(text);
        }
    }

    pub fn typed_drafts(&self) -> Vec<(BoardId, String, Option<TextPiece>, String)> {
        let mut rows: Vec<_> = self
            .drafts
            .iter()
            .filter(|(board, draft)| !draft.sending && self.conflict(board).is_none())
            .filter_map(|(board, draft)| {
                Some((
                    board.clone(),
                    draft.fid.clone(),
                    draft.piece.clone(),
                    draft.text.clone()?,
                ))
            })
            .collect();
        rows.sort_by_key(|row| row.0.to_string());
        rows
    }

    pub fn fingerprint(&self) -> u64 {
        use std::hash::{Hash, Hasher};

        self.drafts
            .iter()
            .map(|(board, draft)| {
                let mut hasher = std::collections::hash_map::DefaultHasher::new();
                (board.to_string(), &draft.fid, &draft.text, draft.sending).hash(&mut hasher);
                hasher.finish()
            })
            .fold(0, |all, one| all ^ one)
    }

    pub fn cancel(&mut self, board: &BoardId) -> bool {
        if self.is_sending(board) {
            return false;
        }
        let asked = self.conflict(board).is_some();
        self.settled(board);
        asked
    }

    pub fn draft(&self, board: &BoardId) -> Option<&Draft> {
        self.drafts.get(board)
    }

    pub fn is_sending(&self, board: &BoardId) -> bool {
        self.drafts.get(board).is_some_and(|draft| draft.sending)
    }

    pub fn has_draft(&self, board: &BoardId) -> bool {
        self.drafts.contains_key(board)
    }

    pub fn conflicts(&self) -> &[Conflict] {
        &self.conflicts
    }

    pub fn conflict(&self, board: &BoardId) -> Option<&Conflict> {
        self.conflicts.iter().find(|c| &c.board == board)
    }

    pub fn raise(&mut self, board: &BoardId, who: String, current: Option<u64>) -> bool {
        if !self.drafts.contains_key(board) {
            return false;
        }
        match self.conflicts.iter_mut().find(|c| &c.board == board) {
            Some(existing) => {
                existing.who = who;
                existing.current = current.or(existing.current);
            }
            None => self.conflicts.push(Conflict {
                board: board.clone(),
                who,
                current,
                gone: false,
            }),
        }
        true
    }

    pub fn changed(&mut self, board: &BoardId, by: &EditBy, rev: u64) -> bool {
        let sending = self.is_sending(board) || self.behind.contains_key(board);
        let known = self.drafts.get(board).is_some_and(|d| rev <= d.base_rev);
        if known || (*by == EditBy::You && sending) {
            return false;
        }
        self.raise(board, who_label(by), Some(rev))
    }

    pub fn settled(&mut self, board: &BoardId) {
        self.drafts.remove(board);
        self.conflicts.retain(|c| &c.board != board);
    }

    pub fn keep_mine(&mut self, board: &BoardId, known_rev: u64) -> Option<Resend> {
        let conflict = self.conflicts.iter().find(|c| &c.board == board)?;
        let rev = conflict.current.unwrap_or(known_rev);
        let draft = self.drafts.get_mut(board)?;
        let text = draft.text.clone()?;
        draft.sending = true;
        draft.base_rev = rev;
        Some(Resend {
            board: board.clone(),
            fid: draft.fid.clone(),
            piece: draft.piece.clone(),
            text,
            rev,
        })
    }

    pub fn mark_gone(&mut self, board: &BoardId) -> Option<String> {
        let text = self.drafts.get(board).and_then(|d| d.text.clone());
        if let Some(conflict) = self.conflicts.iter_mut().find(|c| &c.board == board) {
            conflict.gone = true;
        }
        if let Some(draft) = self.drafts.get_mut(board) {
            draft.sending = false;
        }
        text
    }

    pub fn failed(&mut self, board: &BoardId) {
        if let Some(draft) = self.drafts.get_mut(board) {
            draft.sending = false;
        }
    }

    pub fn park(&self) -> (Vec<ParkedNodeDraft>, Vec<ParkedConflict>) {
        let mut drafts = Vec::new();
        let mut conflicts = Vec::new();
        let mut open: Vec<_> = self.drafts.iter().collect();
        open.sort_by_key(|(board, _)| board.to_string());
        for (board, draft) in open {
            let Some(text) = &draft.text else {
                continue;
            };
            let sent = draft.sending && !self.behind.contains_key(board);
            if sent && self.conflict(board).is_none() {
                continue;
            }
            drafts.push(ParkedNodeDraft {
                board: board.to_string(),
                fid: draft.fid.clone(),
                piece: draft.piece.clone(),
                text: text.clone(),
                base_rev: draft.base_rev,
            });
        }
        for conflict in &self.conflicts {
            if !drafts
                .iter()
                .any(|draft| draft.board == conflict.board.to_string())
            {
                continue;
            }
            conflicts.push(ParkedConflict {
                board: conflict.board.to_string(),
                who: conflict.who.clone(),
                current: conflict.current,
                gone: conflict.gone,
            });
        }
        (drafts, conflicts)
    }

    pub fn restore(&mut self, drafts: &[ParkedNodeDraft], conflicts: &[ParkedConflict]) {
        for draft in drafts {
            let Ok(board) = BoardId::try_from(draft.board.as_str()) else {
                continue;
            };
            self.drafts.insert(
                board,
                Draft {
                    fid: draft.fid.clone(),
                    piece: draft.piece.clone(),
                    text: Some(draft.text.clone()),
                    base_rev: draft.base_rev,
                    sending: false,
                    again: false,
                },
            );
        }
        for conflict in conflicts {
            let Ok(board) = BoardId::try_from(conflict.board.as_str()) else {
                continue;
            };
            if self.drafts.contains_key(&board) {
                self.conflicts.push(Conflict {
                    board,
                    who: conflict.who.clone(),
                    current: conflict.current,
                    gone: conflict.gone,
                });
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BarAction {
    KeepMine(BoardId),
    UseTheirs(BoardId),
}

pub fn bar_height(theme: &Theme, count: usize) -> f32 {
    count as f32 * (theme.sizes.button + theme.space.s12)
}

pub fn show_bars(
    ui: &mut Ui,
    theme: &Theme,
    area: Rect,
    conflicts: &[Conflict],
    title_of: &dyn Fn(&BoardId) -> String,
) -> Option<BarAction> {
    let c = theme.colors;
    let mut action = None;
    let row = theme.sizes.button + theme.space.s12;
    for (index, conflict) in conflicts.iter().enumerate() {
        let rect = Rect::from_min_size(
            pos2(area.left(), area.top() + index as f32 * row),
            vec2(area.width(), row),
        );
        ui.painter().rect(
            rect,
            CornerRadius::ZERO,
            c.surface,
            Stroke::new(1.0, c.needs_border),
            StrokeKind::Inside,
        );
        let board = title_of(&conflict.board);
        let message = if conflict.gone {
            format!("{board}: {GONE}")
        } else {
            format!("{board}: {CHANGED} (by {}).", conflict.who)
        };
        ui.painter().text(
            pos2(rect.left() + theme.space.s12, rect.center().y),
            Align2::LEFT_CENTER,
            message,
            font_regular(theme.text.small),
            c.needs_text,
        );
        let mut child = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(rect.shrink2(vec2(theme.space.s12, 0.0)))
                .layout(egui::Layout::right_to_left(egui::Align::Center)),
        );
        let theirs_id = format!("artifacts.conflict.theirs:{}", conflict.board);
        let keep_id = format!("artifacts.conflict.keep:{}", conflict.board);
        if Btn::new(&theirs_id, USE_THEIRS)
            .small()
            .clicked(&mut child, theme)
        {
            action = Some(BarAction::UseTheirs(conflict.board.clone()));
        }
        child.add_space(theme.space.s6);
        let keep = Btn::new(&keep_id, KEEP_MINE)
            .small()
            .action(ARTIFACT_PATCH)
            .off(conflict.gone.then_some("your text is already copied"))
            .clicked(&mut child, theme);
        if keep {
            action = Some(BarAction::KeepMine(conflict.board.clone()));
        }
    }
    action
}
