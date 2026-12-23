use forge_voice::{SentenceFeed, Speaker, VoiceChoice, VoiceInfo, VoiceState};

use crate::transcript::{Block, TranscriptModel};

pub type SpeakerMaker = Box<dyn FnOnce() -> Box<dyn Speaker>>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VoicePrefs {
    pub on: bool,
    pub name: Option<String>,
    pub rate_pct: u16,
}

impl Default for VoicePrefs {
    fn default() -> Self {
        VoicePrefs {
            on: true,
            name: None,
            rate_pct: 100,
        }
    }
}

struct Following {
    question: usize,
    feed: SentenceFeed,
    revision: Option<u64>,
    seen_running: bool,
    silenced: bool,
}

#[derive(Default)]
struct Expected {
    next: usize,
    left: usize,
}

#[derive(Default)]
pub struct Voice {
    maker: Option<SpeakerMaker>,
    speaker: Option<Box<dyn Speaker>>,
    prefs: VoicePrefs,
    expected: Expected,
    following: Option<Following>,
    engaged: bool,
}

fn questions(model: &TranscriptModel) -> impl DoubleEndedIterator<Item = usize> + '_ {
    model
        .blocks()
        .iter()
        .enumerate()
        .filter(|(_, block)| matches!(block, Block::User { .. }))
        .map(|(index, _)| index)
}

fn answer_text(model: &TranscriptModel, question: usize, end: usize) -> String {
    let after = model.blocks().get(question + 1..end).unwrap_or_default();
    let mut text = String::new();
    for (index, block) in after.iter().enumerate() {
        if let Block::Assistant { doc, .. } = block {
            text.push_str(&doc.source);
            if index + 1 < after.len() {
                text.push_str("\n\n");
            }
        }
    }
    text
}

impl Voice {
    pub fn set_maker(&mut self, maker: SpeakerMaker) {
        self.maker = Some(maker);
    }

    pub fn set_speaker(&mut self, speaker: Box<dyn Speaker>) {
        self.speaker = Some(speaker);
        self.maker = None;
        self.apply_choice();
    }

    pub fn open(&mut self) {
        if self.speaker.is_none()
            && let Some(maker) = self.maker.take()
        {
            self.set_speaker(maker());
        }
    }

    pub fn prefs(&self) -> &VoicePrefs {
        &self.prefs
    }

    pub fn set_prefs(&mut self, prefs: VoicePrefs) {
        if prefs == self.prefs {
            return;
        }
        if !prefs.on && self.prefs.on {
            self.hush();
        }
        self.prefs = prefs;
        self.apply_choice();
    }

    fn apply_choice(&mut self) {
        if let Some(speaker) = &mut self.speaker {
            speaker.choose(VoiceChoice {
                id: self.prefs.name.clone(),
                rate_pct: self.prefs.rate_pct,
            });
        }
    }

    pub fn voices(&self) -> Vec<VoiceInfo> {
        self.speaker
            .as_ref()
            .map(|speaker| speaker.voices())
            .unwrap_or_default()
    }

    pub fn problem(&self) -> Option<String> {
        if !self.prefs.on {
            return None;
        }
        match self.speaker.as_ref()?.state() {
            VoiceState::Unavailable(why) => Some(why),
            _ => None,
        }
    }

    pub fn level(&self) -> Option<f32> {
        let speaker = self.speaker.as_ref()?;
        matches!(speaker.state(), VoiceState::Speaking).then(|| speaker.level())
    }

    fn hush(&mut self) {
        if let Some(speaker) = &mut self.speaker {
            speaker.stop();
        }
    }

    fn say(&mut self, text: String) {
        if self.prefs.on
            && let Some(speaker) = &mut self.speaker
        {
            speaker.say(text);
        }
    }

    pub fn engage(&mut self) {
        self.hush();
        self.following = None;
        self.engaged = true;
    }

    fn expect(&mut self, model: Option<&TranscriptModel>, left: usize) {
        self.engage();
        if self.expected.left == 0 {
            self.expected.next = model.map_or(0, |model| questions(model).count());
        }
        self.expected.left = left;
    }

    pub fn sent(&mut self, model: Option<&TranscriptModel>) {
        self.expect(model, self.expected.left + 1);
    }

    pub fn resumed(&mut self, model: Option<&TranscriptModel>, queued: usize) {
        self.expect(model, self.expected.left.max(queued));
    }

    pub fn withdrawn(&mut self, messages: usize) {
        self.expected.left = self.expected.left.saturating_sub(messages);
    }

    pub fn stop_talking(&mut self) {
        self.hush();
        if let Some(following) = &mut self.following {
            following.silenced = true;
        }
    }

    pub fn leave(&mut self) {
        self.hush();
        self.expected = Expected::default();
        self.following = None;
        self.engaged = false;
    }

    pub fn announce(&mut self, text: String) {
        if self.engaged {
            for sentence in SentenceFeed::new().take(&text, true) {
                self.say(sentence);
            }
        }
    }

    pub fn follow(&mut self, model: &TranscriptModel, running: bool) {
        while self.following.is_some() || self.next_answer(model) {
            if !self.read(model, running) {
                return;
            }
        }
    }

    fn next_answer(&mut self, model: &TranscriptModel) -> bool {
        if self.expected.left == 0 {
            return false;
        }
        let Some(question) = questions(model).nth(self.expected.next) else {
            return false;
        };
        self.expected.next += 1;
        self.expected.left -= 1;
        self.following = Some(Following {
            question,
            feed: SentenceFeed::new(),
            revision: None,
            seen_running: false,
            silenced: false,
        });
        true
    }

    fn read(&mut self, model: &TranscriptModel, running: bool) -> bool {
        let Some(following) = &mut self.following else {
            return true;
        };
        following.seen_running |= running;
        let revision = Some(model.revision());
        if running && following.revision == revision {
            return false;
        }
        following.revision = revision;
        let later = questions(model).find(|index| *index > following.question);
        let end = later.unwrap_or(model.blocks().len());
        let text = answer_text(model, following.question, end);
        let done = later.is_some() || (!running && (following.seen_running || !text.is_empty()));
        let sentences = following.feed.take(&text, done);
        let silenced = following.silenced;
        if done {
            self.following = None;
        }
        if !silenced {
            for sentence in sentences {
                self.say(sentence);
            }
        }
        done
    }
}
