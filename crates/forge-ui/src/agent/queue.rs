//! Messages written while a turn runs. They wait here, per session, in UI memory only, and go
//! out one at a time as each turn ends normally.

use std::path::PathBuf;

use forge_core::agent::TurnId;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QueuedMessage {
    pub prompt: String,
    pub attachments: Vec<PathBuf>,
    pub spoken: bool,
}

impl QueuedMessage {
    pub fn images(&self) -> usize {
        self.attachments
            .iter()
            .filter(|path| forge_core::attach::is_image_path(path))
            .count()
    }
}

#[derive(Debug, Default)]
pub struct MessageQueue {
    messages: Vec<QueuedMessage>,
    after: Option<TurnId>,
    in_flight: bool,
    due: bool,
    /// The turn before the queue failed or was stopped: nothing goes out by itself.
    held: bool,
    /// Transcript events at or below this seq were already folded when the queue began, so a
    /// replayed old turn cannot release it.
    armed_seq: u64,
}

impl MessageQueue {
    pub fn messages(&self) -> &[QueuedMessage] {
        &self.messages
    }

    pub fn len(&self) -> usize {
        self.messages.len()
    }

    pub fn is_empty(&self) -> bool {
        self.messages.is_empty()
    }

    pub fn held(&self) -> bool {
        self.held && !self.messages.is_empty()
    }

    /// A queued message is on its way, so the session is as busy as with a running turn.
    pub fn in_flight(&self) -> bool {
        self.in_flight
    }

    pub fn push(&mut self, message: QueuedMessage, running: Option<TurnId>) {
        if self.after.is_none() && !self.held {
            self.after = running;
        }
        self.messages.push(message);
    }

    /// Messages parked with their project: they wait, and nothing goes out by itself, because
    /// the turn they waited for ended while the window showed another project.
    pub fn restore_held(&mut self, messages: Vec<QueuedMessage>) {
        self.held = !messages.is_empty();
        self.messages = messages;
    }

    /// Remember how far the transcript had been folded when the queue began.
    pub fn arm(&mut self, folded_seq: u64) {
        if self.messages.is_empty() {
            self.armed_seq = folded_seq;
        }
    }

    /// Whether a transcript event is newer than the queue, so it may release it.
    pub fn sees(&self, seq: u64) -> bool {
        seq > self.armed_seq
    }

    pub fn remove(&mut self, index: usize) {
        if index < self.messages.len() {
            self.messages.remove(index);
        }
        self.settle();
    }

    pub fn edit(&mut self, index: usize, prompt: &str) -> bool {
        let Some(message) = self.messages.get_mut(index) else {
            return false;
        };
        let text = prompt.trim();
        if text.is_empty() && message.attachments.is_empty() {
            return false;
        }
        message.prompt = text.to_owned();
        true
    }

    pub fn clear(&mut self) {
        self.messages.clear();
        self.settle();
    }

    fn settle(&mut self) {
        if self.messages.is_empty() {
            self.after = None;
            self.due = false;
            self.held = false;
        }
    }

    pub fn on_turn_started(&mut self, turn: TurnId) {
        self.in_flight = false;
        self.due = false;
        self.held = false;
        self.after = (!self.messages.is_empty()).then_some(turn);
    }

    pub fn on_turn_ended(&mut self, turn: TurnId, normally: bool) {
        if self.after != Some(turn) || self.messages.is_empty() {
            return;
        }
        self.after = None;
        if normally {
            self.due = true;
        } else {
            self.held = true;
        }
    }

    pub fn is_due(&self) -> bool {
        self.due && !self.in_flight && !self.messages.is_empty()
    }

    pub fn take_due(&mut self) -> Option<QueuedMessage> {
        if !self.due || self.in_flight || self.messages.is_empty() {
            return None;
        }
        self.due = false;
        self.take_front()
    }

    pub fn take_next(&mut self) -> Option<QueuedMessage> {
        if self.in_flight || self.messages.is_empty() {
            return None;
        }
        self.due = false;
        self.take_front()
    }

    fn take_front(&mut self) -> Option<QueuedMessage> {
        self.in_flight = true;
        Some(self.messages.remove(0))
    }

    /// The daemon refused to start the turn: the message goes back to the front and waits.
    pub fn send_failed(&mut self, message: QueuedMessage) {
        self.messages.insert(0, message);
        self.in_flight = false;
        self.due = false;
        self.held = true;
        self.after = None;
    }
}
