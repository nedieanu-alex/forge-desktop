use std::collections::HashSet;
use std::path::PathBuf;

use forge_core::settings::{
    ASSISTANT_CATCH_UP, ASSISTANT_IDLE_OFF, ASSISTANT_LISTEN, ASSISTANT_MICROPHONE, ASSISTANT_NAME,
    ASSISTANT_NAME_DEFAULT, ASSISTANT_SAY_DONE, ASSISTANT_VOICE_NAME, ASSISTANT_VOICE_RATE,
};
use forge_core::surface::approval::ApprovalId;
use forge_core::voice_pack::{TalkState, VoicePackCall, VoicePackState, VoicePackView};
use forge_paths::resolve::reaches_system_drive;
use forge_voice::talk::{Ear, Talk};

use super::assistant::{asks_for, running_tool};
use egui::{Rect, UiBuilder, pos2, vec2};

use super::*;
use crate::agent::queue::QueuedMessage;
use crate::agent::state::TranscriptLoad;
use crate::appearance_toast::restore_input;
use crate::assistant::menu::{MenuAction, MenuView, NameMenu};
use crate::assistant::pages::NotesPage;
use crate::assistant::setup::{self, SetupAction, SetupView};
use crate::assistant::talk::{self, Card, Conversation, Effect, Moment, Verdict};
use crate::assistant::talk_view::{self, Bar, Main, Needs, Plan, TalkAction, Words};
use crate::assistant::view;
use crate::assistant::voices::{self, VoicesAction, VoicesPage, VoicesView};
use crate::assistant::{Mood, TalkMaker, menu};
use crate::composer::allow::His;
use crate::composer::question::QuestionRequest;
use crate::composer::{Host, Mic};
use crate::notify::NoticeKind;

const FOR_OTHERS: &str = "That was not for me, so I did nothing";
const LISTENING: &str = "Go on, I am listening";
const DEAF: &str = "I cannot hear you. Turn the microphone on to go on.";
const SAY_OR_PRESS: &str =
    "Say \u{201c}allow it\u{201d}, \u{201c}allow all\u{201d} or \u{201c}no\u{201d}, or press";
const OR_PRESS: &str = "Press Allow or Deny, or turn the microphone on and say it";
const INVITE: &str = "Press the ball or the microphone, or type";
const NO_MICROPHONE: &str = "No microphone";
const FORGE_WIDE: &str =
    "Full control is on for all of Forge. You can turn it off in Settings, under Permissions.";
const REMOVED: &str = "The voice download is gone, so the conversation ended.";
const NOT_SENT: &str = "I could not open my chat. Say it again in a moment.";
const MISSED: usize = 3;

#[derive(Debug, Default)]
pub(super) enum Page {
    #[default]
    Main,
    Voices(VoicesPage),
    Setup,
    Days,
    Day(SessionId),
    Notes(NotesPage),
}

#[derive(Debug, Clone, Copy)]
struct TalkPrefs {
    listen: bool,
    say_done: bool,
    catch_up: bool,
    idle_off: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Wish {
    Cards(Vec<ApprovalId>),
    Plan(u32),
}

#[derive(Debug)]
pub(super) struct Asking {
    pub(super) wish: Wish,
    mine: bool,
    line: String,
    lines: Vec<String>,
    serial: u64,
    begun: Option<f64>,
    last: f64,
    newest: bool,
}

impl Asking {
    pub(super) fn is_old(&self, now: f64) -> bool {
        let old = now - self.last > talk::ANSWER_SECONDS;
        !self.mine && self.begun.is_some() && old
    }
}

pub(super) struct Talking {
    pub(super) chat: Conversation,
    pub(super) name: String,
    pub(super) page: Page,
    pub(super) unsaved: Option<NotesPage>,
    pub(super) menu: NameMenu,
    pub(super) ended: bool,
    prefs: TalkPrefs,
    problem: Option<String>,
    pack: Option<VoicePackView>,
    folder: Option<PathBuf>,
    system_drive: bool,
    folder_click: bool,
    unsent: Vec<String>,
    held: Vec<String>,
    missed: Vec<String>,
    catching: bool,
    away_ms: Option<i64>,
    pub(super) asking: Option<Asking>,
    pub(super) seen: Vec<ApprovalId>,
    serial: u64,
    was_speaking: bool,
    pub(super) clock: f64,
    pub(super) others_ran: HashSet<ProjectId>,
    question_said: Option<u64>,
    plan_said: Option<u32>,
    too_old: bool,
    pub(super) reported: TalkState,
    setup_height: f32,
    pub(super) pressed: bool,
}

impl Default for Talking {
    fn default() -> Self {
        Talking {
            chat: Conversation::default(),
            name: ASSISTANT_NAME_DEFAULT.to_owned(),
            page: Page::default(),
            unsaved: None,
            menu: NameMenu::default(),
            ended: false,
            prefs: TalkPrefs {
                listen: true,
                say_done: true,
                catch_up: true,
                idle_off: true,
            },
            problem: None,
            pack: None,
            folder: None,
            system_drive: false,
            folder_click: false,
            unsent: Vec::new(),
            held: Vec::new(),
            missed: Vec::new(),
            catching: false,
            away_ms: None,
            asking: None,
            seen: Vec::new(),
            serial: 0,
            was_speaking: false,
            clock: 0.0,
            others_ran: HashSet::new(),
            question_said: None,
            plan_said: None,
            too_old: !forge_voice::helper::processor_is_enough(),
            reported: TalkState::Off,
            setup_height: 0.0,
            pressed: false,
        }
    }
}

struct Face<'a> {
    mood: Mood,
    state: String,
    short: &'static str,
    ink: Color32,
    words: Words<'a>,
    trouble: Option<String>,
}

impl Face<'_> {
    fn words(&self) -> Words<'_> {
        match &self.trouble {
            Some(why) => Words {
                above: None,
                main: Main::Hint(why),
            },
            None => self.words,
        }
    }
}

impl Talking {
    pub(super) fn catches_up(&self) -> bool {
        self.prefs.catch_up
    }

    pub(super) fn day(&self) -> Option<SessionId> {
        match self.page {
            Page::Day(session) => Some(session),
            _ => None,
        }
    }
}

impl Shell {
    pub fn set_talk_maker(&mut self, maker: TalkMaker) {
        self.assistant.state.voice.set_talk_maker(maker);
    }

    pub fn conversation(&self) -> &Conversation {
        &self.assistant.talk.chat
    }

    pub fn assistant_name(&self) -> &str {
        &self.assistant.talk.name
    }

    pub fn take_voice_folder_click(&mut self) -> bool {
        std::mem::take(&mut self.assistant.talk.folder_click)
    }

    pub fn set_voice_folder(&mut self, folder: PathBuf) {
        self.assistant.talk.folder = Some(folder);
    }

    pub(super) fn talk_bar_shown(&self) -> bool {
        self.assistant.talk.chat.live() && self.route != Route::Assistant
    }

    pub(super) fn talk_bar_room(&self) -> f32 {
        if self.talk_bar_shown() {
            self.theme.sizes.talk_bar + self.theme.sizes.panel_gap
        } else {
            0.0
        }
    }

    pub(super) fn close_assistant_page(&mut self) -> bool {
        if self.route != Route::Assistant || matches!(self.assistant.talk.page, Page::Main) {
            return false;
        }
        self.leave_voices();
        self.turn_page(Page::Main);
        true
    }

    pub(super) fn turn_page(&mut self, page: Page) {
        let talk = &mut self.assistant.talk;
        if let Page::Notes(notes) = std::mem::replace(&mut talk.page, page) {
            talk.unsaved = notes.changed().then_some(notes);
        }
    }

    fn leave_voices(&mut self) {
        if matches!(self.assistant.talk.page, Page::Voices(_)) {
            let talk = &mut self.assistant.talk;
            self.assistant.state.voice.end_sample();
            if talk.chat.live() {
                self.assistant.state.voice.clear_script();
                self.assistant.state.voice.listen(!talk.chat.muted());
            } else {
                self.assistant.state.voice.close_talk();
            }
        }
    }

    pub(super) fn close_talk_page(&mut self) {
        self.leave_voices();
        self.turn_page(Page::Main);
        let talk = &mut self.assistant.talk;
        if !talk.chat.live() {
            talk.ended = false;
            talk.problem = None;
            talk.chat.typing = false;
        }
    }

    pub(super) fn read_voice_pack(&mut self) {
        if !self.sample_mode
            && let Some(port) = &mut self.port
        {
            port.voice_pack(VoicePackCall::Read);
        }
    }

    pub(super) fn on_voice_pack(&mut self, view: VoicePackView) {
        let ready = view.state == VoicePackState::Ready;
        self.assistant
            .state
            .voice
            .set_models(ready.then(|| view.folder.clone()));
        let talk = &mut self.assistant.talk;
        if matches!(talk.page, Page::Setup) {
            talk.problem = None;
        }
        if view.have() > 0 {
            talk.folder = None;
        }
        if talk.pack.as_ref().map(|pack| &pack.folder) != Some(&view.folder) {
            talk.system_drive = reaches_system_drive(&view.folder);
        }
        talk.pack = Some(view);
    }

    pub(super) fn on_voice_pack_refused(&mut self, why: &str) {
        self.assistant.talk.problem = Some(why.to_owned());
    }

    pub(super) fn talk_pref(&mut self, key: &str, value: &serde_json::Value) {
        let talk = &mut self.assistant.talk;
        let flag = value.as_bool().unwrap_or(true);
        match key {
            ASSISTANT_NAME => {
                let name = value.as_str().and_then(menu::valid_name);
                name.unwrap_or(ASSISTANT_NAME_DEFAULT)
                    .clone_into(&mut talk.name);
            }
            ASSISTANT_LISTEN => talk.prefs.listen = flag,
            ASSISTANT_SAY_DONE => talk.prefs.say_done = flag,
            ASSISTANT_CATCH_UP => talk.prefs.catch_up = flag,
            ASSISTANT_IDLE_OFF => talk.prefs.idle_off = flag,
            ASSISTANT_MICROPHONE => {
                let id = value.as_str().filter(|id| !id.is_empty());
                let id = id.map(str::to_owned);
                self.assistant.state.voice.set_microphone(id);
            }
            _ => {}
        }
    }

    pub(super) fn save_settings(&mut self, changed: Vec<(&'static str, serde_json::Value)>) {
        let person = self.person_target();
        if let Some(port) = &mut self.port {
            for (key, value) in changed {
                port.act("settings.set", restore_input(key, Some(&value)), person);
            }
        }
    }

    fn save_talk_pref(&mut self, key: &'static str, value: serde_json::Value) {
        self.talk_pref(key, &value);
        self.save_settings(vec![(key, value)]);
    }

    pub(super) fn start_talk(&mut self, now: f64) {
        if self.assistant.talk.chat.live() {
            return;
        }
        if !self.assistant.state.voice.ready_to_talk() {
            self.turn_page(Page::Setup);
            self.read_voice_pack();
            return;
        }
        self.turn_page(Page::Main);
        if let Err(why) = self.assistant.state.voice.open_talk() {
            self.assistant.talk.problem = Some(why);
            self.assistant.talk.ended = true;
            return;
        }
        self.assistant.state.voice.set_talking(true);
        self.assistant.state.mark_stale();
        let talk = &mut self.assistant.talk;
        talk.ended = false;
        talk.problem = None;
        talk.unsent.clear();
        talk.held.clear();
        talk.missed.clear();
        talk.asking = None;
        talk.seen.clear();
        talk.question_said = None;
        talk.plan_said = None;
        talk.catching = talk.prefs.catch_up;
        let effects = talk.chat.start(now, talk.prefs.listen);
        self.apply_effects(effects);
        self.state.focus_composer = false;
    }

    fn end_talk(&mut self, why: Option<String>) {
        let effects = self.assistant.talk.chat.end();
        self.apply_effects(effects);
        if why.is_some() {
            self.assistant.talk.ended = true;
        }
        if let (Some(why), true) = (&why, self.route != Route::Assistant) {
            self.set_toast(Toast {
                tone: ToastTone::Refused,
                title: format!("The conversation with {} ended", self.assistant.talk.name),
                sub: why.clone(),
                undo: None,
            });
        }
        self.assistant.talk.problem = why;
    }

    pub(super) fn talk_over(&mut self) {
        self.assistant.talk.away_ms = Some(now_ms());
        self.assistant.talk.ended = self.route == Route::Assistant;
        self.assistant.talk.unsent.clear();
        self.assistant.talk.held.clear();
        self.assistant.state.voice.leave();
    }

    pub(super) fn tell(&mut self, line: String) {
        let own_turn = self.own_turn();
        let talk = &mut self.assistant.talk;
        if talk.chat.hearing().is_some() {
            talk.held.push(line);
            return;
        }
        if talk.chat.live() && !own_turn {
            talk.chat.told();
        }
        self.assistant.state.voice.announce(line);
    }

    pub(super) fn tell_ended(&mut self, line: String) {
        let talk = &mut self.assistant.talk;
        if talk.catching && talk.chat.asked().is_none() {
            return;
        }
        if talk.prefs.say_done {
            self.tell(line);
        } else if talk.chat.live() && talk.missed.len() < MISSED {
            talk.missed.push(line);
        }
    }

    pub(super) fn tell_card(&mut self, wish: Wish, mine: bool, line: String) {
        let talk = &mut self.assistant.talk;
        talk.serial += 1;
        talk.asking = Some(Asking {
            wish,
            mine,
            lines: forge_voice::SentenceFeed::new().take(&line, true),
            line: line.clone(),
            serial: talk.serial,
            begun: None,
            last: talk.clock,
            newest: false,
        });
        self.tell(line);
    }

    fn watch_asking(&mut self) {
        let speaks = self.speaks_now();
        let talk = &mut self.assistant.talk;
        let Some(asking) = &mut talk.asking else {
            return;
        };
        let voice = &self.assistant.state.voice;
        let (lines, begun) = voice.script();
        let first = asking.lines.first();
        let place = lines.iter().rposition(|line| Some(line) == first);
        let begins = place.is_some_and(|at| at < begun) && !voice.cut();
        if begins && asking.begun.is_none() {
            asking.begun = Some(talk.clock);
            asking.last = talk.clock;
        }
        let current = begun.checked_sub(1).and_then(|at| lines.get(at));
        asking.newest = current.is_some_and(|line| {
            asking.lines.contains(line) || talk::NOT_CAUGHT.contains(line.as_str())
        });
        if asking.newest && speaks {
            asking.last = talk.clock;
        }
        let lost = place.is_none() || voice.stopped();
        let held = talk.held.contains(&asking.line);
        if asking.begun.is_none() && lost && !held && talk.chat.live() {
            self.drop_asking();
        }
    }

    fn cut_short(&mut self) {
        let talk = &mut self.assistant.talk;
        if let Some(asking) = &mut talk.asking
            && asking
                .begun
                .is_some_and(|begun| begun + talk::HEARD_SECONDS > talk.clock)
        {
            asking.begun = None;
        }
    }

    pub(super) fn drop_asking(&mut self) {
        let talk = &mut self.assistant.talk;
        match talk.asking.take().map(|asking| asking.wish) {
            Some(Wish::Cards(ids)) => talk.seen.retain(|id| !ids.contains(id)),
            Some(Wish::Plan(_)) => talk.plan_said = None,
            None => {}
        }
    }

    fn asking_words(&self) -> String {
        let asking = self.assistant.talk.asking.as_ref();
        asking.map(|asking| asking.line.clone()).unwrap_or_default()
    }

    fn speaks_now(&self) -> bool {
        self.assistant.state.voice.level().is_some() || self.assistant.talk.was_speaking
    }

    fn speaks_of_other_things(&self) -> bool {
        if !self.speaks_now() {
            return false;
        }
        let (lines, begun) = self.assistant.state.voice.script();
        let Some(now) = begun.checked_sub(1).and_then(|at| lines.get(at)) else {
            return true;
        };
        let asking = self.assistant.talk.asking.as_ref();
        let asks = asking.is_some_and(|asking| asking.lines.contains(now));
        let again = [talk::SAY_IT_AGAIN, talk::NOT_CAUGHT];
        !asks && !again.iter().any(|line| line.contains(now.as_str()))
    }

    fn still_waits(&self, id: ApprovalId) -> bool {
        let row = self.state.approvals.row(id);
        row.is_some_and(|row| row.live() && !row.deciding)
    }

    fn card(&self) -> Option<Card> {
        let talk = &self.assistant.talk;
        let asking = talk.asking.as_ref().filter(|asking| match &asking.wish {
            Wish::Cards(ids) => ids.iter().any(|id| self.still_waits(*id)),
            Wish::Plan(plan) => self.waiting_plan() == Some(*plan),
        })?;
        let just = asking.newest && talk.clock - asking.last <= talk::ANSWER_SECONDS;
        Some(match (just, asking.mine) {
            (true, _) => Card::JustAsked,
            (false, true) => Card::Waiting,
            (false, false) => Card::Elsewhere,
        })
    }

    pub(super) fn waiting_plan(&self) -> Option<u32> {
        let session = self.assistant.state.session()?;
        self.state.session_ui.get(&session)?.plan_waiting
    }

    fn decide_aloud(&mut self, verdict: Verdict) {
        match verdict {
            Verdict::Allow => self.answer_waiting(true),
            Verdict::Deny => self.answer_waiting(false),
            Verdict::AllowAll => {
                let asking = self.assistant.talk.asking.as_ref();
                let plan = asking.filter(|asking| matches!(asking.wish, Wish::Plan(_)));
                let again = plan.map(|asking| asking.line.clone());
                if again.is_none() && self.card() != Some(Card::Elsewhere) {
                    self.answer_waiting(true);
                }
                self.ask_or_not(true);
                if let Some(line) = again {
                    self.tell(line);
                }
            }
            Verdict::AskFirst => self.ask_or_not(false),
        }
    }

    fn ask_or_not(&mut self, full: bool) {
        let allow = &self.state.approvals.allow;
        let (his, line) = match (full, allow.his) {
            (true, _) => (His::Full, talk::NOT_ASKING),
            (false, _) if allow.everywhere_on() => {
                self.tell(FORGE_WIDE.to_owned());
                return;
            }
            (false, His::Full) => (His::Careful, talk::CAREFUL),
            (false, _) => (His::Ask, talk::ASKING),
        };
        if self.state.approvals.allow.his != his {
            self.choose_his(his);
        }
        self.tell(line.to_owned());
    }

    fn answer_waiting(&mut self, allow: bool) {
        let Some(asked) = self.assistant.talk.asking.take() else {
            return;
        };
        self.assistant.state.voice.leave_out(&asked.lines);
        match asked.wish {
            Wish::Cards(ids) => {
                for id in ids {
                    if self.still_waits(id) {
                        self.decide_approval(crate::approvals::Decision {
                            id,
                            allow,
                            rule: None,
                        });
                    }
                }
            }
            Wish::Plan(plan) if allow && self.waiting_plan() == Some(plan) => {
                let session = self.assistant.state.session();
                self.pending_approve = session.map(|session| (session, plan));
            }
            Wish::Plan(_) if !allow => self.tell(talk::WHAT_INSTEAD.to_owned()),
            Wish::Plan(_) => {}
        }
    }

    fn catch_up(&mut self) {
        if !self.assistant.talk.catching || !self.assistant.state.loaded() {
            return;
        }
        self.assistant.talk.catching = false;
        let live = self.state.approvals.rows().iter().filter(|row| row.live());
        let waiting = live.count();
        if self.assistant.talk.chat.asked().is_some() {
            return;
        }
        if self.assistant.state.report().is_some() {
            return;
        }
        let last = self.assistant.state.session();
        let since = self.assistant.talk.away_ms.or_else(|| {
            let row = self.state.row_of(last?)?;
            Some(row.last_active_ms)
        });
        let ended: Vec<&str> = since.map_or_else(Vec::new, |since| {
            self.assistant
                .state
                .work()
                .iter()
                .filter(|work| !work.running && work.ended_ms.is_some_and(|at| at > since))
                .map(|work| work.title.as_str())
                .collect()
        });
        if let Some(line) = talk::catch_up(&ended, waiting) {
            self.tell(line);
        }
    }

    pub fn hidden_pass(&mut self, ctx: &egui::Context, now: f64) {
        if !self.assistant.talk.chat.live() {
            return;
        }
        self.sync_assistant(ctx);
        self.drain_port(ctx);
        self.sync_assistant(ctx);
        self.pump_notifications(ctx);
        self.pump_assistant(ctx);
        self.pump_talk(ctx, now);
        self.report_talk();
        self.issue_followups();
    }

    pub(super) fn pump_talk(&mut self, ctx: &egui::Context, now: f64) {
        if self.sample_mode {
            return;
        }
        if !self.assistant.talk.chat.live() {
            if let Page::Voices(page) = &mut self.assistant.talk.page
                && let Some(why) = self.assistant.state.voice.take_talk_failure()
            {
                page.playing = None;
                self.assistant.talk.problem = Some(why);
            }
            return;
        }
        if let Some(why) = self.assistant.state.voice.take_talk_failure() {
            self.end_talk(Some(why));
            return;
        }
        if !self.assistant.state.voice.has_talk() {
            self.end_talk(Some(REMOVED.to_owned()));
            return;
        }
        self.assistant.talk.clock = now;
        self.watch_asking();
        for speech in self.assistant.state.voice.take_speech() {
            if matches!(self.assistant.talk.page, Page::Voices(_)) {
                continue;
            }
            let card = self.card();
            let over_him = self.speaks_of_other_things();
            let saying = if self.speaks_now() {
                self.asking_words()
            } else {
                String::new()
            };
            let ready = self.assistant.talk.asking.as_ref().and_then(|asking| {
                let heard = asking.begun? + talk::HEARD_SECONDS <= now;
                heard.then_some(asking.serial)
            });
            let options: Vec<String> = self.said_question().map_or_else(Vec::new, |question| {
                let labels = question.options.iter().map(|option| option.label.clone());
                labels.collect()
            });
            let talk = &mut self.assistant.talk;
            let at = Moment {
                now,
                name: &talk.name,
                echo: self.assistant.state.voice.echoes(),
                over_him,
                saying: &saying,
                card,
                ready,
                options: &options,
            };
            let effects = talk.chat.hear(speech, &at);
            self.apply_effects(effects);
            if !self.assistant.talk.chat.live() {
                return;
            }
        }
        self.send_waiting();
        self.catch_up();
        self.announce_cards();
        self.follow_answer();
        if self.assistant.state.voice.take_for_others() {
            self.leave_them_alone();
        }
        self.announce_questions();
        if self.assistant.talk.chat.hearing().is_none() {
            for line in std::mem::take(&mut self.assistant.talk.held) {
                self.tell(line);
            }
        }
        let speaks = self.assistant.state.voice.level().is_some();
        let talk = &mut self.assistant.talk;
        talk.was_speaking = speaks;
        match talk.chat.quiet_left(now, talk.prefs.idle_off, speaks) {
            Some(left) if left <= 0.0 => {
                let effects = talk.chat.close_for_silence();
                self.apply_effects(effects);
                ctx.request_repaint();
            }
            Some(left) => ctx.request_repaint_after(Duration::from_secs_f64(left)),
            None => {}
        }
    }

    fn leave_them_alone(&mut self) {
        let talk = &mut self.assistant.talk;
        let calls = |text: &str| talk::calls_him(text, &talk.name);
        talk.unsent.retain(|text| calls(text));
        let mut called = !talk.unsent.is_empty();
        let session = self.assistant.state.session();
        if let Some(chat) = session.and_then(|session| self.state.session_ui.get_mut(&session)) {
            let mut dropped = 0;
            for index in (0..chat.queue.len()).rev() {
                let message = &chat.queue.messages()[index];
                if message.spoken && calls(&message.prompt) {
                    called = true;
                } else if message.spoken {
                    chat.queue.remove(index);
                    dropped += 1;
                }
            }
            self.assistant.state.voice.withdrawn(dropped);
        }
        if !called {
            let effects = self.assistant.talk.chat.stand_aside();
            self.apply_effects(effects);
        }
    }

    pub(super) fn report_talk(&mut self) {
        let state = self.assistant.talk.chat.state();
        if state != self.assistant.talk.reported
            && !self.sample_mode
            && let Some(port) = &mut self.port
        {
            port.talking(state);
            self.assistant.talk.reported = state;
        }
    }

    fn apply_effects(&mut self, effects: Vec<Effect>) {
        for effect in effects {
            match effect {
                Effect::Listen(on) => {
                    self.assistant.state.voice.listen(on);
                    if on {
                        self.say_what_was_missed();
                    }
                }
                Effect::Pause => {
                    self.cut_short();
                    self.assistant.state.voice.pause();
                }
                Effect::Resume => self.assistant.state.voice.resume(),
                Effect::Hush => {
                    self.cut_short();
                    self.assistant.state.voice.stop_talking();
                }
                Effect::Say(line) => {
                    self.assistant.state.voice.clear_script();
                    self.assistant.state.voice.announce(line.to_owned());
                }
                Effect::AskAgain => {
                    self.cut_short();
                    let talk = &mut self.assistant.talk;
                    let line = talk.asking.as_mut().map(|asking| {
                        asking.last = talk.clock;
                        asking.line.clone()
                    });
                    if let Some(line) = line {
                        self.assistant.state.voice.clear_script();
                        self.tell(line);
                    }
                }
                Effect::Decide(verdict) => self.decide_aloud(verdict),
                Effect::Send(text) => self.send_spoken(text),
                Effect::ShowWork => self.show_his_work(),
                Effect::Minimize => self.minimize_talk(),
                Effect::FullScreen => self.expand_talk(),
                Effect::StopAll => self.stop_everything(),
                Effect::Close => self.talk_over(),
            }
        }
    }

    pub fn told_aloud(&self, notice: &crate::notify::Notice) -> bool {
        let talk = &self.assistant.talk;
        let work = self.assistant.state.work();
        talk.chat.live()
            && notice.kind == (NoticeKind::Finished { failed: false })
            && work.iter().any(|work| work.project == notice.project)
            && !talk.others_ran.contains(&notice.project)
            && self.assistant.state.voice.sound_trouble().is_none()
    }

    pub fn note_others(&mut self, rows: &[forge_core::ipc_activity::ProjectActivity]) {
        for row in rows {
            let work = self.assistant.state.work().iter();
            let his = work.filter(|work| work.running && work.project == row.project);
            if row.running as usize > his.count() {
                self.assistant.talk.others_ran.insert(row.project);
            }
        }
    }

    fn say_what_was_missed(&mut self) {
        let missed = std::mem::take(&mut self.assistant.talk.missed);
        if self.assistant.talk.prefs.catch_up {
            for line in missed {
                self.tell(line);
            }
        }
    }

    fn minimize_talk(&mut self) {
        if self.route == Route::Assistant {
            self.close_talk_page();
            self.route = Route::Main;
        }
    }

    fn expand_talk(&mut self) {
        self.assistant.talk.chat.typing = false;
        self.open_assistant();
    }

    fn show_his_work(&mut self) {
        let work = self.assistant.state.work().iter().find(|work| work.running);
        let own = (self.own_turn() || self.own_question())
            .then(|| self.assistant.state.session())
            .flatten();
        let Some(session) = work.map(|work| work.session).or(own) else {
            self.assistant.state.voice.clear_script();
            self.tell(talk::NOTHING_TO_SHOW.to_owned());
            return;
        };
        self.minimize_talk();
        self.show_work_of(session);
        self.assistant.state.voice.clear_script();
        self.tell(talk::SHOWN.to_owned());
    }

    pub(super) fn show_work_of(&mut self, session: SessionId) {
        let open = self.state.project.as_ref().map(|project| project.id);
        let mut work = self.assistant.state.work().iter();
        let place = work.find(|work| work.session == session);
        let place = place.map(|work| work.project).filter(|_| {
            let mut rows = self.state.sessions.iter();
            !rows.any(|row| row.session.id == session)
        });
        let Some(place) = place.filter(|place| Some(*place) != open) else {
            self.goto = Some(Goto::Session(session));
            return;
        };
        let root = self
            .state
            .recent_projects
            .iter()
            .find(|project| project.id == place)
            .map(|project| project.root.clone());
        if let Some(root) = root {
            self.route = Route::Main;
            self.assistant.then_show = Some((place, session, Instant::now()));
            self.open_project(root);
        }
    }

    fn own_turn(&self) -> bool {
        let chat = self
            .assistant
            .state
            .session()
            .and_then(|session| self.state.session_ui.get(&session));
        !self.assistant.talk.unsent.is_empty()
            || self.assistants_draft().creating.is_some()
            || chat.is_some_and(|chat| {
                chat.running_turn.is_some() || chat.sending || chat.queue.in_flight()
            })
    }

    fn own_card(&self) -> bool {
        self.assistant.state.session().is_some_and(|session| {
            let mut rows = self.state.approvals.rows().iter();
            rows.any(|row| row.live() && asks_for(row, session))
        })
    }

    pub(super) fn waiting_question(&self) -> Option<&forge_core::question::Question> {
        let session = self.assistant.state.session()?;
        let chat = self.state.session_ui.get(&session)?;
        chat.question.as_ref().map(|waiting| &waiting.question)
    }

    fn said_question(&self) -> Option<&forge_core::question::Question> {
        self.waiting_question()
            .filter(|question| self.assistant.talk.question_said == Some(question.id))
    }

    pub(super) fn question_answered(&mut self, session: SessionId) {
        if self.assistant.state.session() != Some(session) {
            return;
        }
        let chat = self.state.session_ui.get(&session);
        match chat.filter(|chat| chat.running_turn.is_some()) {
            Some(chat) => self.assistant.state.voice.answered(&chat.model),
            None => self.assistant_sent(session),
        }
    }

    fn announce_questions(&mut self) {
        if self.assistant.talk.chat.hearing().is_some() {
            return;
        }
        let question = self.waiting_question();
        let id = question.map(|question| question.id);
        let line = question.map(|question| {
            let options: Vec<&str> = question
                .options
                .iter()
                .map(|option| talk::aloud(&option.label))
                .collect();
            talk::question(&question.text, &options)
        });
        let plan = self.waiting_plan();
        let talk = &mut self.assistant.talk;
        let new_question = id.is_some() && talk.question_said != id;
        talk.question_said = id;
        if new_question && let Some(line) = line {
            self.drop_asking();
            self.tell(line);
        }
        let talk = &mut self.assistant.talk;
        if plan.is_none() {
            talk.plan_said = None;
        }
        let asking = talk.asking.as_ref();
        let free = asking.is_none_or(|asking| asking.is_old(talk.clock));
        if let Some(plan) = plan.filter(|_| id.is_none() && free)
            && talk.plan_said != Some(plan)
        {
            talk.plan_said = Some(plan);
            self.tell_card(Wish::Plan(plan), true, talk::PLAN_READY.to_owned());
        }
    }

    pub(super) fn own_question(&self) -> bool {
        self.assistant
            .state
            .session()
            .and_then(|session| self.state.session_ui.get(&session))
            .is_some_and(|chat| chat.question.is_some() || chat.plan_waiting.is_some())
    }

    fn send_spoken(&mut self, text: String) {
        self.assistant.talk.catching = false;
        self.assistant.state.voice.give_way();
        self.assistant.talk.unsent.push(text);
        self.send_waiting();
    }

    pub(super) fn spoken_lost(&mut self) {
        if !std::mem::take(&mut self.assistant.talk.unsent).is_empty() {
            self.tell(NOT_SENT.to_owned());
        }
    }

    fn send_waiting(&mut self) {
        if self.assistant.talk.unsent.is_empty() {
            return;
        }
        let Some(session) = self.assistant.state.session() else {
            if self.assistant.opening.is_none()
                && let Some(port) = &mut self.port
            {
                let open = self.assistant.state.open_project();
                self.assistant.opening = Some(port.assistant_open(open));
            }
            return;
        };
        if self.state.ui_for(session).transcript_load != TranscriptLoad::Loaded {
            return;
        }
        for text in std::mem::take(&mut self.assistant.talk.unsent) {
            if let Some(answer) = self.spoken_answer(session, &text) {
                self.question_request(session, answer);
                continue;
            }
            let chat = self.state.ui_for(session);
            let running = chat.running_turn;
            let busy = running.is_some() || chat.sending || chat.queue.in_flight();
            chat.queue.arm(chat.transcript_seq);
            chat.queue.push(
                QueuedMessage {
                    prompt: text,
                    attachments: Vec::new(),
                    spoken: true,
                },
                running,
            );
            self.assistant_sent(session);
            if !busy {
                self.start_queued(session, false);
            }
        }
    }

    fn spoken_answer(&self, session: SessionId, text: &str) -> Option<QuestionRequest> {
        if self.assistant.state.session() != Some(session) {
            return None;
        }
        let question = self.said_question()?;
        let option = question
            .options
            .iter()
            .find(|option| talk::same_choice(&option.label, text));
        let answer = match option {
            Some(option) => option.label.clone(),
            None if question.free_text => text.to_owned(),
            None => return None,
        };
        Some(QuestionRequest::Answer {
            id: question.id,
            text: answer,
        })
    }

    pub(super) fn talk_action(&mut self, action: TalkAction, now: f64) {
        match action {
            TalkAction::Ball if !self.assistant.talk.chat.live() => self.start_talk(now),
            TalkAction::Ball => {
                self.cut_short();
                self.assistant.talk.chat.turn_to_him();
                self.assistant.state.voice.stop_talking();
            }
            TalkAction::Mute => {
                let effects = self.assistant.talk.chat.mute();
                self.apply_effects(effects);
            }
            TalkAction::Unmute => {
                let effects = self.assistant.talk.chat.unmute(now);
                self.apply_effects(effects);
            }
            TalkAction::Minimize => self.minimize_talk(),
            TalkAction::FullScreen => self.expand_talk(),
            TalkAction::Type => {
                self.assistant.talk.chat.typing = true;
                self.state.focus_composer = true;
            }
            TalkAction::End => self.end_talk(None),
        }
    }

    fn talk_mood(&self) -> Mood {
        let voice = &self.assistant.state.voice;
        let chat = self
            .assistant
            .state
            .session()
            .and_then(|session| self.state.session_ui.get(&session));
        let own = self.own_card() || self.own_question();
        let hears = self.assistant.talk.chat.hearing().is_some();
        if own && !hears {
            return Mood::NeedsYou;
        }
        if let Some(level) = voice.level() {
            return Mood::Speaking { level };
        }
        if hears {
            return Mood::Listening {
                level: voice.ear_level(),
            };
        }
        if self.state.approvals.rows().iter().any(|row| row.live()) {
            return Mood::NeedsYou;
        }
        if self.own_turn() {
            return Mood::Thinking;
        }
        if chat.is_some_and(|chat| chat.failure().is_some()) {
            return Mood::Failed;
        }
        if self.assistant.talk.chat.muted() || voice.ear() != Ear::Open {
            return Mood::Resting;
        }
        Mood::Listening {
            level: voice.ear_level(),
        }
    }

    fn talk_face(&self, now: f64) -> Face<'_> {
        let c = &self.theme.colors;
        let voice = &self.assistant.state.voice;
        let talk = &self.assistant.talk;
        let session = self.assistant.state.session();
        let chat = session.and_then(|session| self.state.session_ui.get(&session));
        let mood = self.talk_mood();
        let muted = talk.chat.muted();
        let (lines, begun) = voice.script();
        let ear = voice.ear();
        let (state, short, ink): (String, _, _) = match mood {
            Mood::NeedsYou => ("Needs you".to_owned(), "Needs you", c.warn),
            Mood::Speaking { .. } => ("Speaking".to_owned(), "Speaking", c.text_muted),
            Mood::Failed => (
                "Something went wrong".to_owned(),
                "Something is wrong",
                c.error,
            ),
            Mood::Thinking | Mood::Working { .. } => {
                let tool = chat.and_then(running_tool);
                let mut state = tool.unwrap_or_else(|| "Thinking".to_owned());
                if chat.is_some_and(|chat| !chat.queue.is_empty()) {
                    state.push_str(", your last message waits");
                }
                (state, "Thinking", c.text_muted)
            }
            Mood::Listening { .. } if talk.chat.waits_for_his_name() => (
                format!("Say \u{201c}{}\u{201d} when you need me", talk.name),
                "Waits for his name",
                c.text_muted,
            ),
            Mood::Listening { .. } => ("Listening".to_owned(), "Listening", c.text_muted),
            Mood::Resting if talk.chat.closed_by_silence() => (
                "I turned your microphone off: nobody spoke for 5 minutes".to_owned(),
                "Microphone off",
                c.text_muted,
            ),
            Mood::Resting if muted => (
                "Your microphone is off".to_owned(),
                "Microphone off",
                c.text_muted,
            ),
            Mood::Resting => match &ear {
                Ear::Trouble(_) => (NO_MICROPHONE.to_owned(), NO_MICROPHONE, c.warn),
                _ => ("Getting ready".to_owned(), "Getting ready", c.text_muted),
            },
        };
        let (state, short, ink) = match voice.sound_trouble() {
            Some(why) if matches!(mood, Mood::Listening { .. } | Mood::Speaking { .. }) => {
                (why, "No loudspeaker", c.warn)
            }
            _ => (state, short, ink),
        };
        let (state, ink) = match self.assistant.state.note(now) {
            Some(note)
                if !matches!(mood, Mood::NeedsYou | Mood::Failed | Mood::Speaking { .. }) =>
            {
                (note.text.clone(), c.text)
            }
            _ => (state, ink),
        };
        let heard = talk.chat.hearing().filter(|text| !text.is_empty());
        let asked = talk.chat.asked();
        let words = match heard {
            Some(text) => Words {
                above: None,
                main: Main::Heard(text),
            },
            None if mood == Mood::Failed => Words {
                above: asked,
                main: Main::Hint(chat.map_or("", view::failure_words)),
            },
            None if matches!(mood, Mood::Listening { .. }) && talk.chat.waits_for_his_name() => {
                Words {
                    above: None,
                    main: Main::Hint(FOR_OTHERS),
                }
            }
            None if !lines.is_empty() => Words {
                above: asked,
                main: Main::Said { lines, begun },
            },
            None if mood == Mood::Thinking => Words {
                above: asked,
                main: Main::Hint(""),
            },
            None => Words {
                above: None,
                main: Main::Hint(match (&ear, muted) {
                    (_, true) => DEAF,
                    (Ear::Open, _) => LISTENING,
                    _ => "One moment",
                }),
            },
        };
        let trouble = match ear {
            Ear::Trouble(why) if mood == Mood::Resting && !muted && heard.is_none() => Some(why),
            _ => None,
        };
        Face {
            mood,
            state,
            short,
            ink,
            words,
            trouble,
        }
    }

    pub(super) fn talk_screen(&mut self, ui: &mut Ui, still: bool) -> bool {
        let area = ui.max_rect();
        match self.assistant.talk.page {
            Page::Voices(_) => self.voices_page(ui, area, still),
            Page::Setup => self.setup_page(ui, area, still),
            Page::Days => self.days_page(ui, area),
            Page::Day(session) => self.day_page(ui, area, session),
            Page::Notes(_) => self.notes_page(ui, area),
            Page::Main if self.report_waits() => self.report_page(ui, area),
            Page::Main if self.assistant.talk.chat.live() && !self.assistant.talk.chat.typing => {
                self.live_screen(ui, area, still);
            }
            Page::Main if self.assistant.talk.ended && !self.assistant.talk.chat.live() => {
                self.ended_screen(ui, area, still);
            }
            Page::Main => return false,
        }
        true
    }

    fn talk_header(&mut self, ui: &mut Ui, header: Rect) {
        let theme = self.theme;
        let area = ui.max_rect();
        if setup::back(ui, &theme, area) {
            self.close_screen();
            ui.ctx().request_repaint();
        }
        let left = self.name_chip(ui, header.right_center(), header.width() / 2.0);
        let mut room = header;
        room.min.x += theme.sizes.icon_button + theme.space.s8;
        room.max.x = left - theme.space.s8;
        self.alone_strip(ui, room);
    }

    pub(super) fn name_chip(&mut self, ui: &mut Ui, right: egui::Pos2, most: f32) -> f32 {
        let theme = self.theme;
        let chip = talk_view::chip(ui, &theme, right, &self.assistant.talk.name, most);
        let voice = &self.assistant.state.voice;
        let popup = egui::Popup::default_response_id(&chip);
        let open = chip.clicked() || egui::Popup::is_id_open(ui.ctx(), popup);
        let (computer, microphones) = if open {
            (voice.voices(), voice.microphones())
        } else {
            Default::default()
        };
        let human = voice.ready_to_talk();
        let menu_view = MenuView {
            name: &self.assistant.talk.name,
            voice: voices::voice_name(voice.prefs().name.as_deref(), &computer, human),
            microphone: voice.microphone(),
            microphones: &microphones,
            can_talk: human,
            say_done: self.assistant.talk.prefs.say_done,
            catch_up: self.assistant.talk.prefs.catch_up,
            idle_off: self.assistant.talk.prefs.idle_off,
            days: self.assistant.state.days().len(),
            alone: self.assistant.state.alone().is_some(),
        };
        let mut state = std::mem::take(&mut self.assistant.talk.menu);
        let action = menu::show(&theme, &chip, &mut state, &menu_view);
        let left = chip.rect.left();
        self.assistant.talk.menu = state;
        if let Some(action) = action {
            self.menu_action(action);
        }
        left
    }

    fn menu_action(&mut self, action: MenuAction) {
        let flag = |on: bool| serde_json::json!(on);
        match action {
            MenuAction::Rename(name) => {
                self.save_talk_pref(ASSISTANT_NAME, serde_json::json!(name));
            }
            MenuAction::Voice => self.open_voices(),
            MenuAction::ListMicrophones => {
                if let Err(why) = self.assistant.state.voice.open_talk() {
                    self.assistant.talk.problem = Some(why);
                }
            }
            MenuAction::Microphone(id) => {
                self.save_talk_pref(ASSISTANT_MICROPHONE, serde_json::json!(id));
            }
            MenuAction::SayDone(on) => self.save_talk_pref(ASSISTANT_SAY_DONE, flag(on)),
            MenuAction::CatchUp(on) => self.save_talk_pref(ASSISTANT_CATCH_UP, flag(on)),
            MenuAction::IdleOff(on) => self.save_talk_pref(ASSISTANT_IDLE_OFF, flag(on)),
            MenuAction::Alone(on) => self.work_alone(on),
            MenuAction::Days => {
                self.assistant.state.want();
                self.turn_page(Page::Days);
            }
            MenuAction::Notes => self.open_notes(),
            MenuAction::StopAll => self.stop_everything(),
        }
    }

    pub(super) fn open_voices(&mut self) {
        let voice = &mut self.assistant.state.voice;
        voice.listen(false);
        voice.stop_talking();
        self.assistant.talk.chat.stop_hearing();
        let prefs = voice.prefs();
        let page = VoicesPage::new(prefs.name.clone(), prefs.rate_pct, voice.ready_to_talk());
        self.assistant.talk.problem = None;
        self.turn_page(Page::Voices(page));
    }

    fn live_screen(&mut self, ui: &mut Ui, area: Rect, still: bool) {
        let theme = self.theme;
        let now = ui.input(|input| input.time);
        let session = self.assistant.state.session();
        let asks = self.own_question();
        let block = Rect::from_center_size(
            area.center(),
            vec2(
                (720.0_f32).min(area.width() - 2.0 * theme.space.s4),
                area.height(),
            ),
        );
        let row = session.and_then(|session| self.state.row_of(session).cloned());
        let reserve = match (asks, session) {
            (true, Some(session)) => {
                let cards = area.height() * 0.5;
                Some(self.chat_reserve(ui, session, row.as_ref(), block, Some(cards)))
            }
            _ => None,
        };
        let note = theme.text.dense * theme.text.line + theme.space.s16;
        let live = self.state.approvals.rows().iter().any(|row| row.live());
        let title = row.as_ref().map_or("", |row| row.session.title.as_str());
        let cards = if live && !asks {
            self.state.approvals.prepare(session, title);
            let foot = talk_view::pills_foot(&theme) + note;
            let most = talk_view::cards_room(&theme, area.height(), foot);
            self.state.approvals.limit_to(area.height(), Some(most));
            self.state.approvals.height(&theme)
        } else {
            0.0
        };
        let pills = talk_view::pills_foot(&theme);
        let mut foot = pills + reserve.map_or(0.0, |reserve| reserve.height - theme.space.s14);
        if cards > 0.0 {
            foot += note;
        }
        let plan = Plan::new(
            &theme,
            area,
            &Needs {
                foot,
                cards,
                work: !self.assistant.state.work().is_empty(),
            },
        );
        self.talk_header(ui, plan.header);
        self.assistant_work(ui, plan.work);
        let face = self.talk_face(now);
        let (mood, muted) = (face.mood, self.assistant.talk.chat.muted());
        talk_view::state_line(ui, &theme, plan.state, &face.state, face.ink);
        let said = talk_view::words(ui, &theme, plan.words, &face.words());
        self.paint_shape(ui, area, plan.ball, mood, still);
        let mut action = talk_view::ball(ui, &theme, plan.ball, "Interrupt and listen", false)
            .clicked()
            .then_some(TalkAction::Ball);
        if cards > 0.0 {
            let place = plan.cards_under(&theme, said);
            let mut list = ui.new_child(UiBuilder::new().max_rect(place).id_salt("talk-cards"));
            let decision = crate::approvals::show_stack(
                &mut list,
                &theme,
                &mut self.state.approvals,
                session,
                title,
            );
            if let Some(decision) = decision {
                self.decide_approval(decision);
            }
            ui.painter().text(
                pos2(area.center().x, area.bottom() - theme.space.s18),
                egui::Align2::CENTER_CENTER,
                if muted { OR_PRESS } else { SAY_OR_PRESS },
                font_regular(theme.text.dense),
                theme.colors.text_muted,
            );
        }
        let bottom = pos2(
            area.center().x,
            area.bottom() - foot + theme.sizes.talk_pill,
        );
        let room = area.width() - 2.0 * theme.space.s14;
        action = talk_view::pills(ui, &theme, bottom, room, muted, false).or(action);
        if let (Some(reserve), Some(session)) = (reserve, session) {
            let mut below = ui.new_child(
                UiBuilder::new()
                    .scope_id(egui::Id::unique("assistant.composer"))
                    .max_rect(area)
                    .layout(*ui.layout()),
            );
            let host = self.assistant_host();
            self.chat_composer(&mut below, session, row, block, reserve, host);
            self.after_composer(ui.ctx());
        }
        if let Some(note) = self.assistant.state.note(now) {
            ui.ctx()
                .request_repaint_after(Duration::from_secs_f64((note.until - now).max(0.0)));
        }
        if let Some(action) = action {
            self.talk_action(action, now);
            ui.ctx().request_repaint();
        }
    }

    pub(super) fn assistant_host(&self) -> Host {
        let talk = &self.assistant.talk.chat;
        Host::Assistant(match (talk.live(), talk.muted()) {
            (true, false) => Mic::None,
            (true, true) => Mic::Unmute,
            (false, _) if self.assistant.state.voice.ready_to_talk() => Mic::Talk,
            (false, _) => Mic::Offer,
        })
    }

    fn ended_screen(&mut self, ui: &mut Ui, area: Rect, still: bool) {
        let theme = self.theme;
        let now = ui.input(|input| input.time);
        let session = self.assistant.state.session();
        let row = session.and_then(|session| self.state.row_of(session).cloned());
        let block = Rect::from_center_size(
            area.center(),
            vec2(
                (720.0_f32).min(area.width() - 2.0 * theme.space.s4),
                area.height(),
            ),
        );
        let cards = Some(area.height() * 0.4);
        let reserve = match session {
            Some(session) => self.chat_reserve(ui, session, row.as_ref(), block, cards),
            None => self.draft_reserve(ui, block, cards),
        };
        let plan = Plan::new(
            &theme,
            area,
            &Needs {
                foot: reserve.height,
                cards: 0.0,
                work: !self.assistant.state.work().is_empty(),
            },
        );
        self.talk_header(ui, plan.header);
        self.assistant_work(ui, plan.work);
        let title = format!("Talk to {}", self.assistant.talk.name);
        let problem = self.assistant.talk.problem.as_deref();
        let used = talk_view::words(
            ui,
            &theme,
            plan.words,
            &Words {
                above: None,
                main: Main::Invite {
                    title: &title,
                    body: problem.unwrap_or(INVITE),
                    bad: problem.is_some(),
                },
            },
        );
        self.paint_shape(ui, area, plan.ball, Mood::Resting, still);
        let clicked = talk_view::ball(ui, &theme, plan.ball, &title, true).clicked();
        if session.is_some() {
            let link = crate::kit::Btn::new("assistant.show_chat", crate::assistant::SHOW_CHAT)
                .quiet()
                .small();
            let size = vec2(link.natural_width(ui, &theme), theme.sizes.small_btn);
            let top = pos2(area.center().x, used.bottom() + theme.space.s14);
            let place = egui::Align2::CENTER_TOP.anchor_size(top, size);
            if place.bottom() <= plan.words.bottom() {
                let mut corner = ui.new_child(UiBuilder::new().max_rect(place).id_salt("chat"));
                if link.clicked(&mut corner, &theme) {
                    self.show_his_chat();
                    ui.ctx().request_repaint();
                }
            }
        }
        let mut below = ui.new_child(
            UiBuilder::new()
                .scope_id(egui::Id::unique("assistant.composer"))
                .max_rect(area)
                .layout(*ui.layout()),
        );
        let host = self.assistant_host();
        match session {
            Some(session) => self.chat_composer(&mut below, session, row, block, reserve, host),
            None => self.draft_composer(&mut below, block, reserve, host),
        }
        self.after_composer(ui.ctx());
        if clicked {
            self.start_talk(now);
            ui.ctx().request_repaint();
        }
    }

    pub(super) fn after_composer(&mut self, ctx: &egui::Context) {
        if !std::mem::take(&mut self.assistant.talk.pressed) {
            return;
        }
        let now = ctx.input(|input| input.time);
        if self.assistant.talk.chat.live() {
            self.talk_action(TalkAction::Unmute, now);
        } else {
            self.start_talk(now);
        }
        ctx.request_repaint();
    }

    pub(super) fn assistant_typed(&mut self, text: &str) {
        let talk = &mut self.assistant.talk;
        talk.ended = false;
        talk.problem = None;
        talk.chat.sent_typed(text);
    }

    fn assistant_engine(&self) -> &str {
        let row = self
            .assistant
            .state
            .session()
            .and_then(|session| self.state.row_of(session));
        let settings = row.map_or(&self.assistants_draft().settings, |row| &row.settings);
        let known = self.state.engines.iter().find(|engine| {
            engine.kind == settings.engine
                && engine.acp.as_ref().map(|acp| &acp.agent)
                    == settings.acp.as_ref().map(|acp| &acp.agent)
        });
        known
            .and_then(|engine| engine.acp.as_ref())
            .map_or(crate::composer::pair::engine_name(settings.engine), |acp| {
                acp.name.as_str()
            })
    }

    fn setup_page(&mut self, ui: &mut Ui, area: Rect, still: bool) {
        let theme = self.theme;
        if setup::back(ui, &theme, area) {
            self.close_assistant_page();
            ui.ctx().request_repaint();
        }
        let talk = &self.assistant.talk;
        let plan = setup::plan(&theme, area, talk.setup_height.max(area.height() * 0.5));
        let view = SetupView {
            pack: talk.pack.as_ref(),
            folder: talk.folder.as_deref(),
            system_drive: talk.system_drive,
            name: &talk.name,
            problem: talk.problem.as_deref(),
            engine: self.assistant_engine(),
            too_old: talk.too_old,
        };
        let (action, height) = setup::show(ui, &theme, &plan, &view);
        if (height - self.assistant.talk.setup_height).abs() > 0.5 {
            self.assistant.talk.setup_height = height;
            ui.ctx().request_repaint();
        }
        if let Some(ball) = plan.ball {
            self.paint_shape(ui, area, ball, Mood::Resting, still);
        }
        let call = match action {
            None => return,
            Some(SetupAction::Back) => {
                self.close_assistant_page();
                None
            }
            Some(SetupAction::Folder) => {
                self.assistant.talk.folder_click = true;
                None
            }
            Some(SetupAction::Talk) => {
                self.start_talk(ui.input(|input| input.time));
                None
            }
            Some(SetupAction::Stop) => Some(VoicePackCall::Stop),
            Some(SetupAction::DownloadHere) => {
                let talk = &mut self.assistant.talk;
                talk.folder = talk.pack.as_ref().map(|pack| pack.folder.clone());
                Some(VoicePackCall::Download {
                    folder: talk.folder.clone(),
                })
            }
            Some(SetupAction::Download) => Some(VoicePackCall::Download {
                folder: self.assistant.talk.folder.clone(),
            }),
        };
        if let (Some(call), Some(port)) = (call, &mut self.port) {
            self.assistant.talk.problem = None;
            port.voice_pack(call);
        }
        ui.ctx().request_repaint();
    }

    fn voices_page(&mut self, ui: &mut Ui, area: Rect, still: bool) {
        let theme = self.theme;
        if setup::back(ui, &theme, area) {
            self.close_assistant_page();
            ui.ctx().request_repaint();
            return;
        }
        let voice = &self.assistant.state.voice;
        let level = voice.level();
        let human = voice.ready_to_talk();
        let computer = voice.voices();
        let saved = voice.prefs().clone();
        let plan = voices::plan(&theme, area);
        let problem = self.assistant.talk.problem.clone();
        let problem = problem.or_else(|| voice.sound_trouble());
        let Page::Voices(page) = &mut self.assistant.talk.page else {
            return;
        };
        if level.is_none() && !self.sample_mode && !voice.starting() {
            page.playing = None;
        }
        let first = VoicesPage::new(saved.name, saved.rate_pct, human);
        let view = VoicesView {
            computer: &computer,
            human,
            problem: problem.as_deref(),
            in_use: page.picked == first.picked && page.rate == first.rate,
        };
        let action = voices::show(ui, &theme, &plan, page, &view);
        let mut hear = None;
        let mut save = None;
        match action {
            None => {}
            Some(VoicesAction::Hear(id)) => {
                page.picked = Some(id.clone());
                hear = Some((id, page.rate));
            }
            Some(VoicesAction::Rate(rate)) => {
                page.rate = rate;
                hear = page.picked.clone().map(|id| (id, rate));
            }
            Some(VoicesAction::Use) => save = Some((page.picked.clone(), page.rate)),
            Some(VoicesAction::Download) => {
                self.assistant.state.voice.end_sample();
                self.turn_page(Page::Setup);
                self.read_voice_pack();
            }
            Some(VoicesAction::Remove) => {
                self.assistant.state.voice.end_sample();
                self.assistant.state.voice.close_talk();
                self.turn_page(Page::Setup);
                if let Some(port) = &mut self.port {
                    port.voice_pack(VoicePackCall::Remove);
                }
            }
        }
        if let Some((id, rate)) = hear {
            let heard = self.assistant.state.voice.sample(&id, rate, voices::SAMPLE);
            self.assistant.talk.problem = heard.err();
            if let Page::Voices(page) = &mut self.assistant.talk.page {
                page.playing = self.assistant.talk.problem.is_none().then_some(id);
            }
            ui.ctx().request_repaint();
        }
        if let Some((name, rate_pct)) = save {
            let mut prefs = self.assistant.state.voice.prefs().clone();
            let mut changed = Vec::new();
            if prefs.name != name {
                changed.push((ASSISTANT_VOICE_NAME, serde_json::json!(name)));
            }
            if prefs.rate_pct != rate_pct {
                changed.push((ASSISTANT_VOICE_RATE, serde_json::json!(rate_pct)));
            }
            prefs.name = name;
            prefs.rate_pct = rate_pct;
            self.assistant.state.voice.set_prefs(prefs);
            self.save_settings(changed);
            self.close_assistant_page();
            ui.ctx().request_repaint();
        }
        let mood = level.map_or(Mood::Resting, |level| Mood::Speaking { level });
        self.paint_shape(ui, area, plan.ball, mood, still);
    }

    pub(super) fn talk_bar(&mut self, ui: &mut Ui, rect: Rect) {
        let theme = self.theme;
        let now = ui.input(|input| input.time);
        let still = ui.ctx().global_style().animation_time <= 0.0;
        crate::composer::place::cover(ui.ctx(), rect);
        talk_view::bar_frame(ui, &theme, rect);
        let face = self.talk_face(now);
        let mood = face.mood;
        let main = match face.words() {
            Words {
                above: Some(asked),
                main: Main::Hint(""),
            } => Main::Hint(asked),
            Words {
                main: Main::Hint(DEAF),
                ..
            } => Main::Hint("I cannot hear you"),
            words => words.main,
        };
        let action = talk_view::bar(
            ui,
            &theme,
            rect,
            &Bar {
                name: &self.assistant.talk.name,
                state: face.short,
                state_ink: face.ink,
                main,
                muted: self.assistant.talk.chat.muted(),
                ball: "Back to the full screen",
            },
        );
        let place = talk_view::bar_ball(&theme, rect);
        let focused = ui.input(|input| input.focused);
        let next =
            self.assistant
                .state
                .shape
                .show(ui.painter(), place, mood, still, focused, &theme);
        match next {
            Some(Duration::ZERO) => ui.ctx().request_repaint(),
            Some(pace) => ui.ctx().request_repaint_after(pace),
            None => {}
        }
        if let Some(action) = action {
            let action = match action {
                TalkAction::Ball => TalkAction::FullScreen,
                action => action,
            };
            self.talk_action(action, now);
            ui.ctx().request_repaint();
        }
    }

    pub(super) fn talk_controls(&mut self, ui: &mut Ui, right: egui::Pos2, room: f32) -> bool {
        if !self.assistant.talk.chat.live() {
            return false;
        }
        let muted = self.assistant.talk.chat.muted();
        let action = talk_view::small_controls(ui, &self.theme, right, room, muted);
        if let Some(action) = action {
            let now = ui.input(|input| input.time);
            self.talk_action(action, now);
            ui.ctx().request_repaint();
        }
        true
    }

    pub fn set_processor_too_old(&mut self, too_old: bool) {
        self.assistant.talk.too_old = too_old;
    }

    pub fn open_sample_talk(&mut self, sample: SampleTalk, talk: Box<dyn Talk>) {
        if !self.sample_mode {
            return;
        }
        let voice = &mut self.assistant.state.voice;
        let mut made = Some(talk);
        voice.set_talk_maker(Box::new(move |_, _| {
            made.take().ok_or_else(|| "taken".to_owned())
        }));
        voice.set_models(sample.ready.then(|| PathBuf::from("voice")));
        self.assistant.talk.system_drive = sample.system_drive;
        self.assistant.talk.pack = sample.pack;
        if let Some(name) = sample.name {
            self.assistant.talk.name = name;
        }
        if sample.live {
            let _ = voice.open_talk();
            voice.set_talking(true);
            voice.listen(true);
            self.assistant.talk.chat.start(0.0, true);
            for line in sample.says {
                self.assistant.state.voice.announce(line);
            }
            if let Some(asked) = &sample.asked {
                self.assistant.talk.chat.sent_typed(asked);
            }
            if sample.aside {
                let _ = self.assistant.talk.chat.stand_aside();
            }
            if let Some(heard) = sample.hears {
                let at = Moment {
                    name: "Forge",
                    ..Moment::default()
                };
                let speech = forge_voice::talk::Speech::SoFar(heard);
                self.assistant.talk.chat.hear(speech, &at);
            }
            if sample.muted {
                self.assistant.talk.chat.mute();
                self.assistant.state.voice.listen(false);
            }
        }
        self.assistant.talk.ended = sample.ended;
        self.assistant.talk.problem = sample.problem;
        match sample.page {
            SamplePage::Talk => {}
            SamplePage::Setup => self.turn_page(Page::Setup),
            SamplePage::Voices => {
                self.open_voices();
                if let Page::Voices(page) = &mut self.assistant.talk.page {
                    page.playing.clone_from(&page.picked);
                }
            }
        }
        if sample.bar {
            self.route = Route::Main;
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SamplePage {
    #[default]
    Talk,
    Voices,
    Setup,
}

#[derive(Debug, Clone, Default)]
pub struct SampleTalk {
    pub ready: bool,
    pub live: bool,
    pub muted: bool,
    pub ended: bool,
    pub bar: bool,
    pub name: Option<String>,
    pub asked: Option<String>,
    pub hears: Option<String>,
    pub aside: bool,
    pub says: Vec<String>,
    pub problem: Option<String>,
    pub page: SamplePage,
    pub pack: Option<VoicePackView>,
    pub system_drive: bool,
}
