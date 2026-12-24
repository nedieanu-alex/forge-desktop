use std::path::{Path, PathBuf};

use forge_voice::talk::{Ear, Microphone, Speech, Talk};
use forge_voice::{SentenceFeed, Speaker, VoiceChoice, VoiceInfo, VoiceState};

use super::talk::is_for_others;
use crate::transcript::{Block, TranscriptModel};

pub type SpeakerMaker = Box<dyn FnOnce() -> Box<dyn Speaker>>;
pub type TalkMaker = Box<dyn FnMut(&Path, Option<String>) -> Result<Box<dyn Talk>, String>>;

pub const HUMAN: &str = "human:";
pub const FIRST_HUMAN: &str = "charles";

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
    from: usize,
    feed: SentenceFeed,
    revision: Option<u64>,
    seen_running: bool,
    silenced: bool,
    first: bool,
}

#[derive(Default)]
struct Expected {
    next: usize,
    left: usize,
}

#[derive(Default)]
struct Script {
    lines: Vec<String>,
    base: usize,
    before: usize,
    cut: Option<usize>,
    mid: bool,
    paused: bool,
    resumed: u8,
}

const RESUMES: u8 = 2;

#[derive(Default)]
pub struct Voice {
    maker: Option<SpeakerMaker>,
    speaker: Option<Box<dyn Speaker>>,
    talk_maker: Option<TalkMaker>,
    talk: Option<Box<dyn Talk>>,
    models: Option<PathBuf>,
    microphone: Option<String>,
    broken: Option<String>,
    talking: bool,
    script: Script,
    given: usize,
    prefs: VoicePrefs,
    expected: Expected,
    following: Option<Following>,
    engaged: bool,
    for_others: bool,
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

    pub fn set_talk_maker(&mut self, maker: TalkMaker) {
        self.talk_maker = Some(maker);
    }

    pub fn set_models(&mut self, models: Option<PathBuf>) {
        if self.models != models {
            self.close_talk();
            self.broken = None;
            self.models = models;
        }
    }

    pub fn ready_to_talk(&self) -> bool {
        self.models.is_some()
    }

    pub fn microphone(&self) -> Option<&str> {
        self.microphone.as_deref()
    }

    pub fn set_microphone(&mut self, id: Option<String>) {
        if self.microphone != id {
            self.microphone.clone_from(&id);
            if let Some(talk) = &mut self.talk {
                talk.use_microphone(id);
            }
        }
    }

    pub fn microphones(&self) -> Vec<Microphone> {
        self.talk
            .as_ref()
            .map(|talk| talk.microphones())
            .unwrap_or_default()
    }

    pub fn open_talk(&mut self) -> Result<(), String> {
        if self.talk.is_some() {
            return Ok(());
        }
        let (Some(maker), Some(models)) = (&mut self.talk_maker, &self.models) else {
            return Err("The voice download is missing.".to_owned());
        };
        match maker(models, self.microphone.clone()) {
            Ok(talk) => {
                self.talk = Some(talk);
                self.broken = None;
                self.apply_choice();
                Ok(())
            }
            Err(why) => {
                self.broken = Some(why.clone());
                Err(why)
            }
        }
    }

    pub fn close_talk(&mut self) {
        if let Some(mut talk) = self.talk.take() {
            talk.listen(false);
            talk.stop();
        }
    }

    pub fn take_talk_failure(&mut self) -> Option<String> {
        let VoiceState::Unavailable(why) = self.talk.as_ref()?.state() else {
            return None;
        };
        self.talk = None;
        self.broken = Some(why.clone());
        Some(why)
    }

    pub fn sound_trouble(&self) -> Option<String> {
        self.talk.as_ref().and_then(|talk| talk.sound_trouble())
    }

    pub fn has_talk(&self) -> bool {
        self.talk.is_some()
    }

    pub fn starting(&self) -> bool {
        self.talk
            .as_ref()
            .is_some_and(|talk| talk.state() == VoiceState::Starting)
    }

    pub fn listen(&mut self, on: bool) {
        if let Some(talk) = &mut self.talk {
            talk.listen(on);
        }
    }

    pub fn ear(&self) -> Ear {
        self.talk
            .as_ref()
            .map(|talk| talk.ear())
            .unwrap_or_default()
    }

    pub fn ear_level(&self) -> f32 {
        self.talk.as_ref().map_or(0.0, |talk| talk.ear_level())
    }

    pub fn take_speech(&mut self) -> Vec<Speech> {
        self.talk
            .as_mut()
            .map(|talk| talk.take_speech())
            .unwrap_or_default()
    }

    pub fn set_talking(&mut self, on: bool) {
        self.talking = on;
        self.clear_script();
    }

    pub fn prefs(&self) -> &VoicePrefs {
        &self.prefs
    }

    pub fn set_prefs(&mut self, prefs: VoicePrefs) {
        if prefs == self.prefs {
            return;
        }
        if !prefs.on && self.prefs.on && !self.talking {
            self.hush();
        }
        if prefs.name != self.prefs.name && self.level().is_some() {
            self.hush();
        }
        self.prefs = prefs;
        self.apply_choice();
    }

    fn apply_choice(&mut self) {
        let choice = self.prefs.name.clone();
        self.choose(choice);
    }

    fn choose(&mut self, name: Option<String>) {
        let rate_pct = self.prefs.rate_pct;
        let human = name
            .as_deref()
            .map_or(Some(FIRST_HUMAN), |name| name.strip_prefix(HUMAN));
        let system = human.is_none().then(|| name.clone()).flatten();
        if let (Some(talk), Some(id)) = (&mut self.talk, human) {
            talk.choose(VoiceChoice {
                id: Some(id.to_owned()),
                rate_pct,
            });
        }
        if let Some(speaker) = &mut self.speaker {
            speaker.choose(VoiceChoice {
                id: system,
                rate_pct,
            });
        }
    }

    fn human(&self) -> bool {
        self.models.is_some()
            && self
                .prefs
                .name
                .as_deref()
                .is_none_or(|name| name.starts_with(HUMAN))
    }

    pub fn sample(&mut self, name: &str, rate_pct: u16, text: &str) -> Result<(), String> {
        self.hush();
        let rate = std::mem::replace(&mut self.prefs.rate_pct, rate_pct);
        let human = name.starts_with(HUMAN);
        let opened = if human { self.open_talk() } else { Ok(()) };
        self.choose(Some(name.to_owned()));
        self.prefs.rate_pct = rate;
        opened?;
        if human {
            if let Some(talk) = &mut self.talk {
                talk.say(text.to_owned());
            }
        } else if let Some(speaker) = &mut self.speaker {
            speaker.say(text.to_owned());
        }
        Ok(())
    }

    pub fn end_sample(&mut self) {
        self.hush();
        self.apply_choice();
    }

    pub fn voices(&self) -> Vec<VoiceInfo> {
        self.speaker
            .as_ref()
            .map(|speaker| speaker.voices())
            .unwrap_or_default()
    }

    pub fn problem(&self) -> Option<String> {
        if !self.prefs.on && !self.talking {
            return None;
        }
        if let Some(why) = &self.broken {
            return Some(why.clone());
        }
        let state = if self.human() {
            self.talk.as_ref()?.state()
        } else {
            self.speaker.as_ref()?.state()
        };
        match state {
            VoiceState::Unavailable(why) => Some(why),
            _ => None,
        }
    }

    pub fn level(&self) -> Option<f32> {
        let of = |speaker: &dyn Speaker| {
            (speaker.state() == VoiceState::Speaking).then(|| speaker.level())
        };
        let talk = self.talk.as_ref().and_then(|talk| of(talk.as_ref()));
        talk.or_else(|| of(self.speaker.as_deref()?))
    }

    pub fn echoes(&self) -> bool {
        self.speaker
            .as_ref()
            .is_some_and(|speaker| speaker.state() == VoiceState::Speaking)
    }

    fn hush(&mut self) {
        if let Some(talk) = &mut self.talk {
            talk.stop();
        }
        if let Some(speaker) = &mut self.speaker {
            speaker.stop();
        }
        self.given = 0;
        self.script.before = 0;
    }

    fn say(&mut self, text: String) {
        if !self.prefs.on && !self.talking {
            return;
        }
        if !self.script.paused {
            if let Some(cut) = self.script.cut.take() {
                self.script.lines.truncate(cut);
                self.script.base = self.script.lines.len();
            }
            self.speak(text.clone());
        }
        self.script.lines.push(text);
    }

    fn speak(&mut self, text: String) {
        if self.human() && self.talk.is_none() && self.broken.is_none() {
            let _ = self.open_talk();
        }
        self.given += 1;
        if self.human()
            && let Some(talk) = &mut self.talk
        {
            talk.say(text);
        } else if let Some(speaker) = &mut self.speaker {
            speaker.say(text);
        }
    }

    pub fn script(&self) -> (&[String], usize) {
        let script = &self.script;
        let begun = match (script.cut, &self.talk) {
            (Some(cut), _) => cut,
            (None, Some(talk)) if self.human() && talk.sound_trouble().is_none() => {
                script.base + talk.begun().saturating_sub(script.before)
            }
            _ => script.lines.len(),
        };
        (&script.lines, begun.min(script.lines.len()))
    }

    pub fn clear_script(&mut self) {
        self.script = Script {
            before: self.given,
            ..Script::default()
        };
    }

    pub fn pause(&mut self) {
        if !self.script.paused {
            self.script.cut = Some(self.script().1);
            self.script.paused = true;
            self.script.mid = self.level().is_some();
            self.hush();
        }
    }

    pub fn resume(&mut self) {
        if !std::mem::take(&mut self.script.paused) {
            return;
        }
        let cut = self.script.cut.unwrap_or_default();
        if self.script.resumed >= RESUMES {
            self.stop_talking();
            return;
        }
        self.script.cut = None;
        self.script.resumed += u8::from(self.script.mid);
        self.script.base = cut.saturating_sub(usize::from(self.script.mid));
        let rest = self.script.lines[self.script.base..].to_vec();
        for line in rest {
            self.speak(line);
        }
    }

    pub fn cut(&self) -> bool {
        self.script.cut.is_some()
    }

    pub fn stopped(&self) -> bool {
        self.script.cut.is_some() && !self.script.paused
    }

    pub fn leave_out(&mut self, lines: &[String]) {
        let script = &mut self.script;
        let Some(cut) = script.cut.filter(|_| script.paused) else {
            return;
        };
        script.resumed = 0;
        let begun = cut.checked_sub(1).and_then(|at| script.lines.get(at));
        script.mid &= !begun.is_some_and(|line| lines.contains(line));
        let rest = script.lines.split_off(cut.min(script.lines.len()));
        let rest = rest.into_iter().filter(|line| !lines.contains(line));
        script.lines.extend(rest);
    }

    pub fn give_way(&mut self) {
        self.hush();
        self.clear_script();
        self.engaged = true;
    }

    pub fn answered(&mut self, model: &TranscriptModel) {
        self.engaged = true;
        self.following = questions(model).last().map(|question| Following {
            question,
            from: answer_text(model, question, model.blocks().len()).len(),
            feed: SentenceFeed::new(),
            revision: None,
            seen_running: true,
            silenced: false,
            first: false,
        });
    }

    pub fn engage(&mut self) {
        self.give_way();
        self.following = self.following.take().filter(|following| following.first);
        if let Some(following) = &mut self.following {
            following.silenced = true;
        }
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

    pub fn take_for_others(&mut self) -> bool {
        std::mem::take(&mut self.for_others)
    }

    pub fn stop_talking(&mut self) {
        self.script.cut = Some(self.script().1);
        self.script.paused = false;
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
        self.talking = false;
        self.clear_script();
        self.close_talk();
    }

    pub fn announce(&mut self, text: String) {
        if self.engaged || self.talking {
            let (lines, begun) = self.script();
            if self.following.is_none() && begun >= lines.len() && self.level().is_none() {
                self.clear_script();
            }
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
        self.clear_script();
        self.following = Some(Following {
            question,
            from: 0,
            feed: SentenceFeed::new(),
            revision: None,
            seen_running: false,
            silenced: false,
            first: true,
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
        let text = text.get(following.from..).unwrap_or_default();
        let sentences = following.feed.take(text, done);
        if following.first && !sentences.is_empty() {
            following.first = false;
            if is_for_others(&sentences[0]) {
                following.silenced = true;
                self.for_others = true;
            }
        }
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
