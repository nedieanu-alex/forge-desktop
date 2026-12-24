use forge_core::alone::AloneReport;
use forge_voice::talk::Speech;

pub const SILENCE_SECONDS: f64 = 300.0;
pub const SHOWN: &str = "Here it is. I will stay down here, just talk to me.";
pub const PLAN_READY: &str =
    "My plan is ready. Should I start? Say \u{201c}show me\u{201d} to read it first.";
pub const NOTHING_TO_SHOW: &str = "Nothing is running for you right now.";
pub const SAY_IT_AGAIN: &str = "I am not sure that was for me. Please say it again.";
pub const NOT_CAUGHT: &str = "I did not catch that. Please say it again.";
pub const NOT_ASKING: &str = "From now on I just get it done, installs and other programs too. If you want the questions back, tell me to ask first.";
pub const ASKING: &str = "I will check with you first.";
pub const CAREFUL: &str = "I will check with you before I send, delete or install anything.";
pub const WHAT_INSTEAD: &str = "Then tell me what to change.";
pub const HERE: &str = "I am here.";
pub const TO_STOP_ASKING: &str = "If you want no more questions, tell me to allow everything.";
pub const ANSWER_SECONDS: f64 = 30.0;
pub const HEARD_SECONDS: f64 = 1.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    ShowWork,
    Minimize,
    FullScreen,
    Mute,
    Hush,
    StopAll,
    End,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effect {
    Listen(bool),
    Pause,
    Resume,
    Hush,
    Say(&'static str),
    Send(String),
    ShowWork,
    Minimize,
    FullScreen,
    StopAll,
    Close,
    Decide(Verdict),
    AskAgain,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Allow,
    AllowAll,
    Deny,
    AskFirst,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Card {
    JustAsked,
    Waiting,
    Elsewhere,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Moment<'a> {
    pub now: f64,
    pub name: &'a str,
    pub echo: bool,
    pub over_him: bool,
    pub saying: &'a str,
    pub card: Option<Card>,
    pub ready: Option<u64>,
    pub options: &'a [String],
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Conversation {
    live: bool,
    muted: bool,
    by_silence: bool,
    pub typing: bool,
    hearing: Option<String>,
    asked: Option<String>,
    dropping: bool,
    over_him: bool,
    saying: Vec<String>,
    ready: Option<u64>,
    not_caught: Option<u64>,
    aside: bool,
    last_word: f64,
}

fn plain(text: &str) -> Vec<String> {
    let text = text.to_lowercase().replace('\u{2019}', "'");
    let text = text
        .replace("you're", "you are")
        .replace("what's", "what is");
    text.split(|c: char| !(c.is_alphanumeric() || c == '\''))
        .filter(|word| !word.is_empty())
        .map(str::to_owned)
        .collect()
}

const BEFORE: &[&[&str]] = &[
    &["yes"],
    &["yeah"],
    &["sure"],
    &["hey"],
    &["hi"],
    &["ok"],
    &["okay"],
    &["so"],
    &["and"],
    &["now"],
    &["just"],
    &["please"],
    &["can", "you"],
    &["could", "you"],
    &["would", "you"],
    &["will", "you"],
];
const AFTER: &[&[&str]] = &[
    &["please"],
    &["now"],
    &["thanks"],
    &["thank", "you"],
    &["for", "me"],
    &["for", "now"],
];

const COMMANDS: &[(Command, &[&str])] = &[
    (
        Command::ShowWork,
        &[
            "show me",
            "show me what you are doing",
            "show me what you do",
            "show me what you are working on",
            "show me what is happening",
            "show me your work",
            "show me the work",
            "show me the plan",
            "show me your plan",
        ],
    ),
    (
        Command::Minimize,
        &[
            "minimize",
            "minimise",
            "minimize this",
            "minimise this",
            "minimize it",
            "minimise it",
            "minimize yourself",
            "minimise yourself",
            "make this small",
            "make yourself small",
        ],
    ),
    (
        Command::FullScreen,
        &[
            "full screen",
            "fullscreen",
            "go full screen",
            "go fullscreen",
            "make it full screen",
            "come back",
            "come back up",
        ],
    ),
    (
        Command::Mute,
        &[
            "mute",
            "mute me",
            "mute my microphone",
            "mute the microphone",
            "turn off my microphone",
            "turn off the microphone",
            "turn my microphone off",
            "turn the microphone off",
        ],
    ),
    (
        Command::Hush,
        &[
            "stop",
            "stop talking",
            "stop speaking",
            "be quiet",
            "quiet",
            "hush",
            "wait",
        ],
    ),
    (
        Command::StopAll,
        &[
            "stop everything",
            "stop everyone",
            "stop all",
            "stop all of it",
            "stop all of them",
            "stop all agents",
            "stop all the agents",
            "stop every agent",
            "stop all chats",
            "stop all the chats",
            "stop all work",
        ],
    ),
    (
        Command::End,
        &[
            "goodbye",
            "good bye",
            "bye",
            "bye bye",
            "end",
            "end the conversation",
            "end this conversation",
            "end conversation",
        ],
    ),
];

const YES: &[&str] = &["yes", "yeah", "yep", "yup", "sure", "ok", "okay", "course"];
const ALLOW: &[&str] = &["allow", "approve"];
const GO: &[&str] = &["accept", "confirm", "ahead", "start"];
const NO: &[&str] = &["no", "nope"];
const DENY: &[&str] = &["deny", "reject", "refuse", "don't", "not"];
const ALL: &[&str] = &["all", "everything", "anything"];
const THESE: &[&str] = &["it", "them", "these", "those", "this", "that"];
const AROUND: &[&str] = &[
    "it", "that", "this", "them", "these", "those", "please", "i", "you", "can", "may", "of",
    "fine", "the", "one", "just", "and", "do", "go", "always", "now", "yet", "thanks", "thank",
    "plan", "in", "project",
];
const STOP_ASKING: &[&str] = &["stop asking", "stop asking me"];
const NEVER_ASK: &[&str] = &[
    "do not ask again",
    "do not ask me again",
    "don't ask again",
    "don't ask me again",
    "never ask again",
    "never ask me again",
];
const ASK_FIRST: &[&str] = &[
    "ask first",
    "ask me first",
    "ask me again",
    "ask before",
    "ask me before",
    "start asking again",
    "start asking me again",
];

fn trimmed<'a>(mut words: &'a [String], name: &[String]) -> &'a [String] {
    loop {
        let before = BEFORE
            .iter()
            .filter(|phrase| words.len() > phrase.len())
            .find(|phrase| phrase.iter().zip(words).all(|(a, b)| a == b))
            .map(|phrase| phrase.len())
            .or_else(|| {
                (!name.is_empty() && words.len() > name.len() && words.starts_with(name))
                    .then_some(name.len())
            });
        if let Some(count) = before {
            words = &words[count..];
            continue;
        }
        let after = AFTER
            .iter()
            .filter(|phrase| words.len() > phrase.len())
            .find(|phrase| {
                let tail = &words[words.len() - phrase.len()..];
                phrase.iter().zip(tail).all(|(a, b)| a == b)
            })
            .map(|phrase| phrase.len())
            .or_else(|| {
                (!name.is_empty() && words.len() > name.len() && words.ends_with(name))
                    .then_some(name.len())
            });
        match after {
            Some(count) => words = &words[..words.len() - count],
            None => return words,
        }
    }
}

pub fn command(text: &str, name: &str) -> Option<Command> {
    let (words, name) = (plain(text), plain(name));
    let said = trimmed(&words, &name).join(" ");
    COMMANDS
        .iter()
        .find(|(_, phrases)| phrases.contains(&said.as_str()))
        .map(|(command, _)| *command)
}

pub fn asks_to_see(text: &str, name: &str) -> bool {
    let (words, name) = (plain(text), plain(name));
    let said = trimmed(&words, &name);
    said.len() > 2 && said[0] == "show" && said[1] == "me"
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Heard {
    Clear(Verdict),
    Weak(Verdict),
    Unclear,
    Confirm,
}

fn without_name<'a>(mut words: &'a [String], name: &[String]) -> &'a [String] {
    let part_of_answer = |word: &String| {
        let lists = [YES, ALLOW, GO, NO, DENY, ALL, THESE, AROUND];
        lists.iter().any(|list| list.contains(&word.as_str()))
    };
    if name.is_empty() || name.iter().any(part_of_answer) {
        return words;
    }
    words = words.strip_prefix(name).unwrap_or(words);
    words.strip_suffix(name).unwrap_or(words)
}

fn verdict(text: &str, name: &str) -> Option<Heard> {
    let (words, name) = (plain(text), plain(name));
    let phrase = without_name(trimmed(&words, &name), &name).join(" ");
    if NEVER_ASK.contains(&phrase.as_str()) {
        return Some(Heard::Confirm);
    }
    if STOP_ASKING.contains(&phrase.as_str()) {
        return Some(Heard::Clear(Verdict::AllowAll));
    }
    if ASK_FIRST.contains(&phrase.as_str()) {
        return Some(Heard::Clear(Verdict::AskFirst));
    }
    let words = without_name(&words, &name);
    let has = |list: &[&str]| words.iter().any(|word| list.contains(&word.as_str()));
    let known = [YES, ALLOW, GO, NO, DENY, ALL, AROUND];
    let mut lists = words
        .iter()
        .map(|word| known.iter().any(|list| list.contains(&word.as_str())));
    if !lists.all(|known| known) {
        return None;
    }
    let done = ["do it", "do that"].iter().any(|end| phrase.ends_with(end));
    let (allows, goes) = (has(ALLOW), has(GO) || done);
    let asks = text.trim_end().ends_with('?')
        || words
            .first()
            .is_some_and(|first| first == "can" || first == "may");
    let wide =
        has(&["always"]) || (has(ALL) && (!has(THESE) || phrase.ends_with("in this project")));
    if has(DENY) {
        let clear = has(&["deny", "reject", "refuse"]) || allows;
        let deny = if clear { Heard::Clear } else { Heard::Weak };
        return Some(if asks {
            Heard::Unclear
        } else {
            deny(Verdict::Deny)
        });
    }
    if has(NO) {
        let mixed = asks || allows || goes || has(YES);
        return Some(if mixed {
            Heard::Unclear
        } else {
            Heard::Weak(Verdict::Deny)
        });
    }
    if !allows && !goes && !has(YES) {
        return None;
    }
    if has(&["always"]) && !has(ALL) && allows && !asks {
        return Some(Heard::Confirm);
    }
    Some(match (asks, wide, allows) {
        (true, ..) | (false, true, false) => Heard::Unclear,
        (false, true, true) => Heard::Clear(Verdict::AllowAll),
        (false, false, true) => Heard::Clear(Verdict::Allow),
        (false, false, false) => Heard::Weak(Verdict::Allow),
    })
}

fn nearly(a: &str, b: &str) -> bool {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let same = a.iter().zip(&b).take_while(|(a, b)| a == b).count();
    let (rest_a, rest_b) = (&a[same..], &b[same..]);
    match (rest_a, rest_b) {
        ([], []) => true,
        _ if b.len() < 4 => false,
        ([], [_]) | ([_], []) => true,
        ([_, x @ ..], [_, y @ ..]) => x == y || rest_a == y || x == rest_b,
        _ => false,
    }
}

const NOT_HIS_NAME: &[&str] = &["forget", "force", "forced", "forest", "gorge", "fore"];

fn bare(words: &[String]) -> String {
    let letters = words.iter().flat_map(|word| word.chars());
    let letters = letters.filter(|letter| letter.is_alphanumeric());
    letters
        .map(|letter| match letter {
            '\u{e0}'..='\u{e5}' | '\u{103}' | '\u{105}' => 'a',
            '\u{e8}'..='\u{eb}' | '\u{119}' | '\u{11b}' => 'e',
            '\u{ec}'..='\u{ef}' => 'i',
            '\u{f2}'..='\u{f6}' | '\u{f8}' => 'o',
            '\u{f9}'..='\u{fc}' => 'u',
            '\u{e7}' | '\u{107}' | '\u{10d}' => 'c',
            '\u{f1}' | '\u{144}' => 'n',
            '\u{15f}' | '\u{219}' | '\u{161}' => 's',
            '\u{163}' | '\u{21b}' => 't',
            other => other,
        })
        .collect()
}

pub fn calls_him(text: &str, name: &str) -> bool {
    const LONGEST: usize = 4;
    let (words, name) = (plain(text), plain(name));
    let (count, name) = (name.len(), bare(&name));
    if name.is_empty() {
        return false;
    }
    (1..=LONGEST.min(words.len())).any(|size| {
        let last = words.len() - size;
        words.windows(size).enumerate().any(|(at, some)| {
            let said = bare(some);
            let near =
                size == count && (at == 0 || at == last) && !NOT_HIS_NAME.contains(&said.as_str());
            said == name || (near && nearly(&said, &name))
        })
    })
}

pub fn is_for_others(text: &str) -> bool {
    plain(text) == ["not", "for", "me"]
}

pub fn aloud(label: &str) -> &str {
    label.split_once(" (").map_or(label, |(name, _)| name)
}

pub fn same_choice(option: &str, said: &str) -> bool {
    plain(aloud(option)) == plain(aloud(said))
}

pub fn question(text: &str, options: &[&str]) -> String {
    let choices = match options {
        [] => return text.to_owned(),
        [one] => (*one).to_owned(),
        [all @ .., last] => format!("{} or {last}", all.join(", ")),
    };
    let end = if text.trim_end().ends_with(['.', '!', '?', ':']) {
        ""
    } else {
        "."
    };
    format!("{}{end} You can say: {choices}.", text.trim_end())
}

pub fn catch_up(ended: &[&str], waiting: usize) -> Option<String> {
    let waits = match waiting {
        0 => None,
        1 => Some("one approval waits for you".to_owned()),
        many => Some(format!("{many} approvals wait for you")),
    };
    let ended = match ended {
        [] => None,
        [one] => Some(format!("{one} ended")),
        [one, two] => Some(format!("{one} and {two} ended")),
        [one, two, rest @ ..] => Some(format!(
            "{one}, {two} and {} ended",
            crate::copy::plural(rest.len(), "other chat", "other chats")
        )),
    };
    match (ended, waits) {
        (None, None) => None,
        (Some(ended), None) => Some(format!("While you were away, {ended}.")),
        (None, Some(waits)) => Some(format!("Welcome back, {waits}.")),
        (Some(ended), Some(waits)) => Some(format!("While you were away, {ended}, and {waits}.")),
    }
}

pub fn stopped_line(count: u32) -> String {
    match count {
        0 => "Nothing was running.".to_owned(),
        1 => "Stopped. One chat was working.".to_owned(),
        many => format!("Stopped. {many} chats were working."),
    }
}

pub fn report_line(report: &AloneReport) -> String {
    let mut line = if report.words.trim().is_empty() {
        let hours = super::pages::long_text(report.ended_ms - report.since_ms);
        format!("I worked alone for {hours}.")
    } else {
        report.words.trim().to_owned()
    };
    match report.aside.len() + report.more as usize {
        0 => {}
        1 => line.push_str(" One thing waits for you."),
        many => line.push_str(&format!(" {many} things wait for you.")),
    }
    line
}

impl Conversation {
    pub fn live(&self) -> bool {
        self.live
    }

    pub fn muted(&self) -> bool {
        self.muted
    }

    pub fn closed_by_silence(&self) -> bool {
        self.live && self.muted && self.by_silence
    }

    pub fn hearing(&self) -> Option<&str> {
        self.hearing.as_deref()
    }

    pub fn asked(&self) -> Option<&str> {
        self.asked.as_deref()
    }

    pub fn state(&self) -> forge_core::voice_pack::TalkState {
        use forge_core::voice_pack::TalkState;
        match (self.live, self.muted) {
            (false, _) => TalkState::Off,
            (true, false) => TalkState::On,
            (true, true) => TalkState::Muted,
        }
    }

    pub fn start(&mut self, now: f64, listen: bool) -> Vec<Effect> {
        if self.live {
            return Vec::new();
        }
        *self = Conversation {
            live: true,
            muted: !listen,
            last_word: now,
            ..Conversation::default()
        };
        vec![Effect::Listen(listen)]
    }

    pub fn mute(&mut self) -> Vec<Effect> {
        if !self.live || self.muted {
            return Vec::new();
        }
        self.muted = true;
        self.by_silence = false;
        self.dropping = false;
        let mut effects = vec![Effect::Listen(false)];
        if self.hearing.take().is_some() {
            effects.push(Effect::Resume);
        }
        effects
    }

    pub fn unmute(&mut self, now: f64) -> Vec<Effect> {
        if !self.live || !self.muted {
            return Vec::new();
        }
        self.muted = false;
        self.by_silence = false;
        self.aside = false;
        self.last_word = now;
        vec![Effect::Listen(true)]
    }

    pub fn end(&mut self) -> Vec<Effect> {
        if !self.live {
            return Vec::new();
        }
        *self = Conversation::default();
        vec![Effect::Listen(false), Effect::Hush, Effect::Close]
    }

    pub fn stand_aside(&mut self) -> Vec<Effect> {
        self.asked = None;
        self.aside = self.live;
        let spoke = self.hearing.take().is_some();
        if spoke {
            vec![Effect::Resume]
        } else {
            Vec::new()
        }
    }

    pub fn waits_for_his_name(&self) -> bool {
        self.live && !self.muted && self.aside
    }

    pub fn turn_to_him(&mut self) {
        self.aside = false;
    }

    pub fn stop_hearing(&mut self) {
        self.hearing = None;
        self.dropping = true;
    }

    pub fn told(&mut self) {
        self.asked = None;
    }

    pub fn sent_typed(&mut self, text: &str) {
        if self.live {
            self.aside = false;
            self.asked = Some(text.to_owned());
        }
    }

    pub fn hear(&mut self, speech: Speech, at: &Moment<'_>) -> Vec<Effect> {
        if !self.live || self.muted {
            return Vec::new();
        }
        if at.echo {
            self.dropping = true;
            return Vec::new();
        }
        if self.dropping {
            if speech != Speech::Began {
                return Vec::new();
            }
            self.dropping = false;
        }
        if speech == Speech::Began {
            self.over_him = at.over_him;
            self.saying = plain(at.saying);
            self.ready = at.ready;
        }
        if self.aside {
            return self.overhear(speech, at);
        }
        match speech {
            Speech::Began => {
                self.last_word = at.now;
                self.hearing = Some(String::new());
                vec![Effect::Pause]
            }
            Speech::SoFar(text) => {
                self.last_word = at.now;
                let new = self.hearing.is_none();
                self.hearing = Some(text);
                if new { vec![Effect::Pause] } else { Vec::new() }
            }
            Speech::Nothing => {
                self.hearing = None;
                let asked = at.card == Some(Card::JustAsked) && self.was_for_the_card("", at);
                if asked && self.not_caught != at.ready {
                    self.not_caught = at.ready;
                    return vec![Effect::Say(NOT_CAUGHT)];
                }
                vec![Effect::Resume]
            }
            Speech::Said(text) => {
                self.last_word = at.now;
                self.hearing = None;
                self.said(text, at)
            }
        }
    }

    fn overhear(&mut self, speech: Speech, at: &Moment<'_>) -> Vec<Effect> {
        let Speech::Said(text) = speech else {
            return Vec::new();
        };
        let answers = at.card == Some(Card::JustAsked)
            && matches!(verdict(&text, at.name), Some(Heard::Clear(_)))
            && self.was_for_the_card(&text, at);
        let called = calls_him(&text, at.name);
        if !answers && !called {
            return Vec::new();
        }
        self.aside = false;
        self.last_word = at.now;
        let only_his_name = plain(&text).len() <= plain(at.name).len() + 1;
        if called && only_his_name && command(&text, at.name).is_none() {
            return vec![Effect::Say(HERE)];
        }
        self.said(text, at)
    }

    fn was_for_the_card(&self, text: &str, at: &Moment<'_>) -> bool {
        let words = plain(text);
        let mut own_words = self.saying.windows(words.len().max(1));
        let echo = own_words.any(|some| some == words);
        self.ready.is_some() && self.ready == at.ready && !self.over_him && !echo
    }

    fn decided(&mut self, text: &str, at: &Moment<'_>) -> Option<Vec<Effect>> {
        let heard = verdict(text, at.name)?;
        let lasting = matches!(heard, Heard::Clear(Verdict::AllowAll | Verdict::AskFirst));
        let decide = |verdict| Some(vec![Effect::Decide(verdict), Effect::Resume]);
        let effects = match (at.card, heard) {
            (_, Heard::Confirm) => Some(vec![Effect::Say(TO_STOP_ASKING)]),
            (None, Heard::Clear(_)) if lasting && self.over_him => {
                Some(vec![Effect::Say(SAY_IT_AGAIN)])
            }
            (None, Heard::Clear(verdict)) if lasting => decide(verdict),
            (None, _) => None,
            (Some(Card::Elsewhere), Heard::Clear(verdict)) if lasting && !self.over_him => {
                decide(verdict)
            }
            (Some(_), Heard::Clear(verdict)) | (Some(Card::JustAsked), Heard::Weak(verdict))
                if self.was_for_the_card(text, at) =>
            {
                decide(verdict)
            }
            (Some(Card::Elsewhere), Heard::Weak(_) | Heard::Unclear) => None,
            (Some(_), _) => Some(vec![Effect::AskAgain]),
        };
        if effects.is_some() {
            self.asked = None;
        }
        effects
    }

    fn said(&mut self, text: String, at: &Moment<'_>) -> Vec<Effect> {
        if at.options.iter().any(|option| same_choice(option, &text)) {
            self.asked = Some(text.clone());
            return vec![Effect::Send(text)];
        }
        if let Some(effects) = self.decided(&text, at) {
            return effects;
        }
        match command(&text, at.name) {
            Some(Command::ShowWork) => vec![Effect::Resume, Effect::ShowWork],
            Some(Command::Minimize) => vec![Effect::Resume, Effect::Minimize],
            Some(Command::FullScreen) => vec![Effect::Resume, Effect::FullScreen],
            Some(Command::StopAll) => {
                self.asked = None;
                vec![Effect::Resume, Effect::StopAll]
            }
            Some(Command::Mute) => {
                let mut effects = vec![Effect::Resume];
                effects.extend(self.mute());
                effects
            }
            Some(Command::Hush) => vec![Effect::Hush],
            Some(Command::End) => self.end(),
            None => {
                self.asked = Some(text.clone());
                let show = asks_to_see(&text, at.name);
                let mut effects = vec![Effect::Send(text)];
                if show {
                    effects.push(Effect::Minimize);
                }
                effects
            }
        }
    }

    pub fn quiet_left(&mut self, now: f64, idle_off: bool, busy: bool) -> Option<f64> {
        if !self.live || self.muted || !idle_off {
            return None;
        }
        if busy || self.hearing.is_some() {
            self.last_word = now;
        }
        Some((self.last_word + SILENCE_SECONDS - now).max(0.0))
    }

    pub fn close_for_silence(&mut self) -> Vec<Effect> {
        let effects = self.mute();
        self.by_silence = !effects.is_empty();
        effects
    }
}
