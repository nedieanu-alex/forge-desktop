use egui::{Rect, UiBuilder};
use forge_core::agent::SessionRow;
use forge_core::alone::ALONE_CHANGED;
use forge_core::ipc_activity::ACTIVITY_EVENT;
use forge_core::ipc_session::assistant_settings;
use forge_core::settings::{
    ASSISTANT_PERMISSIONS, ASSISTANT_VOICE, ASSISTANT_VOICE_NAME, ASSISTANT_VOICE_RATE,
};
use forge_core::surface::approval::{ApprovalId, ApprovalView};
use forge_core::surface::catalogue;
use forge_core::surface::pc::used_app;
use forge_core::voice_pack::{TalkState, VOICE_PACK_CHANGED, VoicePackView};
use forge_voice::Speaker;

use super::talk::{Asking, Talking, Wish};
use super::*;
use crate::agent::state::{SessionUi, TranscriptLoad};
use crate::agent::{PortCommandId, PortConnection, PortOperation, PortOutcome};
use crate::assistant::card_words;
use crate::assistant::shape::Place;
use crate::assistant::talk_view::{self, TalkAction};
use crate::assistant::view::{
    self, HeaderAction, Needs, Plan, Showing, Stage, WorkPlace, WorkSnapshot, WorkState,
    failure_words,
};
use crate::assistant::{AssistantState, Mood, MoodFacts, SpeakerMaker, VoicePrefs, mood};
use crate::composer::allow::His;
use crate::transcript::tool_kind::short_name;
use crate::transcript::tool_label::tool_label;
use crate::transcript::{Block, HeadsEnv, TranscriptAction};

const FADE_SECONDS: f64 = 0.2;
const OLD_SESSION_MS: i64 = 60_000;
const SAMPLE_SECONDS: f64 = 86_400.0;
const SHOW_WAIT: Duration = Duration::from_secs(20);
const ANSWER: &str = "Waiting for your answer";

struct Kept {
    selected: Option<SessionId>,
    draft: DraftSession,
}

#[derive(Default)]
pub(super) struct AssistantScreen {
    pub(super) state: AssistantState,
    pub(super) talk: Talking,
    kept: Option<Kept>,
    draft: DraftSession,
    pub(super) opening: Option<PortCommandId>,
    leaving: Option<(Rect, Place, f64)>,
    shown: Option<(Rect, Place)>,
    by_agent: bool,
    was_stopped: bool,
    exchange_height: f32,
    whole: bool,
    pub(super) hidden: bool,
    last_asked: Option<usize>,
    pub(super) call: Option<PortCommandId>,
    pub(super) notes: Option<PortCommandId>,
    pub(super) report_said: Option<i64>,
    pub(super) then_show: Option<(ProjectId, SessionId, Instant)>,
}

impl Shell {
    pub fn set_speaker_maker(&mut self, maker: SpeakerMaker) {
        self.assistant.state.voice.set_maker(maker);
    }

    pub fn set_speaker(&mut self, speaker: Box<dyn Speaker>) {
        self.assistant.state.voice.set_speaker(speaker);
    }

    pub fn assistant(&self) -> &AssistantState {
        &self.assistant.state
    }

    pub fn open_assistant(&mut self) {
        self.route = Route::Assistant;
    }

    pub(super) fn show_assistant_for_agent(&mut self) {
        self.assistant.by_agent = self.assistant.kept.is_none();
        self.open_assistant();
    }

    pub(super) fn sync_assistant(&mut self, ctx: &egui::Context) {
        let open = self.route == Route::Assistant;
        match (self.assistant.kept.is_some(), open) {
            (false, true) => self.enter_assistant(ctx),
            (true, false) => {
                self.leave_assistant();
                if let Some((area, place)) = self.assistant.shown.take()
                    && ctx.global_style().animation_time > 0.0
                {
                    let now = ctx.input(|input| input.time);
                    self.assistant.leaving = Some((area, place, now));
                }
            }
            (true, true) => {}
            (false, false) => return,
        }
        if open {
            self.hold_assistant();
        }
    }

    pub(super) fn keep_assistant_near(&mut self) {
        let open = self.state.project.as_ref().map(|project| project.id);
        self.assistant.state.follow(open);
        let Some((project, session, asked)) = self.assistant.then_show else {
            return;
        };
        if asked.elapsed() > SHOW_WAIT {
            self.assistant.then_show = None;
        } else if open == Some(project)
            && self
                .state
                .sessions
                .iter()
                .any(|row| row.session.id == session)
        {
            self.assistant.then_show = None;
            self.show_session(session);
        }
    }

    fn hold_his_row(&mut self, row: Option<SessionRow>) {
        let before = self.state.guest.as_ref().map(|row| row.session.id);
        let now = row.as_ref().map(|row| row.session.id);
        if before == now && row.is_some() {
            self.state.guest = row;
            return;
        }
        if row.is_none() && before == self.assistant.state.session() {
            return;
        }
        let old = before.and_then(|session| self.state.session_ui.remove(&session));
        self.state.guest = row;
        if let Some(old) = old {
            let draft = self.assistants_draft_mut();
            if !crate::composer::draft_has_content(&draft.ui) {
                draft.ui.draft = old.draft;
                draft.ui.attachments = old.attachments;
            }
        }
    }

    fn enter_assistant(&mut self, ctx: &egui::Context) {
        let by_agent = std::mem::take(&mut self.assistant.by_agent);
        self.read_voice_pack();
        self.assistant.state.want();
        self.assistant.state.voice.open();
        self.assistant.state.shape.enter();
        self.assistant.state.opened_at = Some(ctx.input(|input| input.time));
        self.assistant.leaving = None;
        let draft = std::mem::take(&mut self.assistant.draft);
        self.assistant.kept = Some(Kept {
            selected: self.state.selected,
            draft: std::mem::replace(&mut self.draft, draft),
        });
        let root = self.state.project.as_ref();
        let root = root.map(|project| project.root.clone());
        self.draft.ui.images.bind_root(root);
        self.state.selected = self.assistant.state.session();
        self.state.focus_composer = !by_agent;
        self.assistant.was_stopped = self.assistant_chat().is_some_and(SessionUi::stopped);
        self.notify_stale = true;
    }

    pub(super) fn leave_assistant(&mut self) {
        let Some(kept) = self.assistant.kept.take() else {
            return;
        };
        self.close_talk_page();
        if !self.assistant.talk.chat.live() {
            self.assistant.state.voice.leave();
        }
        let mut draft = std::mem::replace(&mut self.draft, kept.draft);
        match draft.creating.take() {
            Some(creating) => {
                self.inflight_drafts.insert(
                    creating,
                    InflightDraft {
                        draft,
                        project: self.assistant.state.open_project(),
                        assistant: true,
                    },
                );
            }
            None => self.assistant.draft = draft,
        }
        if self.state.selected == self.assistant.state.session() {
            self.state.selected = kept.selected;
        }
        self.state.focus_composer = false;
    }

    fn hold_assistant(&mut self) {
        let session = self.assistant.state.session();
        if self.state.selected != session {
            if let Some(kept) = &mut self.assistant.kept
                && self.state.selected.is_some()
            {
                kept.selected = self.state.selected;
            }
            self.state.selected = session;
        }
        if let Some(session) = session
            && crate::composer::draft_has_content(&self.draft.ui)
            && self.draft.creating.is_none()
        {
            self.carry_draft_to(session);
        }
    }

    pub(super) fn persons_place(&self) -> (Option<SessionId>, &DraftSession) {
        match &self.assistant.kept {
            Some(kept) => (kept.selected, &kept.draft),
            None => (self.state.selected, &self.draft),
        }
    }

    pub(super) fn persons_draft_mut(&mut self) -> &mut DraftSession {
        match &mut self.assistant.kept {
            Some(kept) => &mut kept.draft,
            None => &mut self.draft,
        }
    }

    pub(super) fn assistants_draft(&self) -> &DraftSession {
        match &self.assistant.kept {
            Some(_) => &self.draft,
            None => &self.assistant.draft,
        }
    }

    pub(super) fn assistants_draft_mut(&mut self) -> &mut DraftSession {
        match &self.assistant.kept {
            Some(_) => &mut self.draft,
            None => &mut self.assistant.draft,
        }
    }

    pub(super) fn his_unsent(&self) -> (String, Vec<PathBuf>) {
        let draft = &self.assistants_draft().ui;
        let mut text = Vec::new();
        let mut files = Vec::new();
        if let Some(chat) = self.assistant_chat() {
            for message in chat.queue.messages() {
                text.push(message.prompt.as_str());
                files.extend(message.attachments.iter().cloned());
            }
            if !chat.sending {
                text.push(&chat.draft);
                files.extend(chat.attachments.iter().cloned());
            }
        }
        text.push(&draft.draft);
        files.extend(draft.attachments.iter().cloned());
        text.retain(|text| !text.trim().is_empty());
        (text.join("\n\n"), files)
    }

    fn assistant_chat(&self) -> Option<&SessionUi> {
        let session = self.assistant.state.session()?;
        self.state.session_ui.get(&session)
    }

    pub(super) fn show_session(&mut self, session: SessionId) {
        if self.assistant.state.session() == Some(session) {
            self.open_assistant();
            return;
        }
        match &mut self.assistant.kept {
            Some(kept) => kept.selected = Some(session),
            None => self.state.selected = Some(session),
        }
        self.show_code_app();
        if self.mode == LayoutMode::Ide {
            self.right_visible = true;
            self.ide.right_tab = crate::ide::right::RightTab::Agent;
        }
    }

    pub(super) fn open_assistant_session(&mut self) {
        if let Some(port) = &mut self.port {
            let command = port.assistant_open(self.assistant.state.open_project());
            self.assistant.opening = Some(command);
            self.draft.creating = Some(command);
            self.assistant.state.voice.engage();
            let text = self.draft.ui.draft.clone();
            self.assistant_typed(&text);
        }
    }

    pub(super) fn assistant_sent(&mut self, session: SessionId) {
        let model = self.state.session_ui.get(&session).map(|chat| &chat.model);
        self.assistant.state.voice.sent(model);
    }

    pub(super) fn assistant_composed(&mut self, session: SessionId, output: &ComposerOutput) {
        if output.send || output.queue {
            self.assistant_sent(session);
            let chat = self.state.session_ui.get(&session);
            let text = chat.map_or_else(String::new, |chat| chat.draft.clone());
            self.assistant_typed(&text);
        }
        let Some(chat) = self.state.session_ui.get(&session) else {
            return;
        };
        let queued = chat.queue.len();
        let voice = &mut self.assistant.state.voice;
        if output.send_queued {
            voice.resumed(Some(&chat.model), queued);
        }
        if output.queue_clear {
            voice.withdrawn(queued);
        } else if output.queue_remove.is_some() {
            voice.withdrawn(1);
        }
    }

    pub(super) fn on_refused_send(&mut self, event: &PortEvent) {
        if let PortEvent::Command {
            id, result: Err(_), ..
        } = event
            && let Some(session) = self.state.pending_sends.get(id)
            && self.assistant.state.session() == Some(*session)
        {
            self.assistant.state.voice.withdrawn(1);
        }
    }

    pub(super) fn on_assistant_event(
        &mut self,
        ctx: &egui::Context,
        event: &PortEvent,
        before: Option<SessionId>,
    ) {
        if let PortEvent::Command {
            id,
            operation: PortOperation::AssistantCall,
            result,
        } = event
        {
            self.on_his_reply(*id, result);
            return;
        }
        match event {
            PortEvent::Connection(PortConnection::Connected { .. }) => {
                self.assistant.talk.reported = TalkState::Off;
                self.assistant.state.want();
                if self.assistant.talk.chat.live() || self.route == Route::Assistant {
                    self.read_voice_pack();
                }
            }
            PortEvent::Daemon(daemon) if daemon.kind == VOICE_PACK_CHANGED => {
                match serde_json::from_value::<VoicePackView>(daemon.payload.clone()) {
                    Ok(view) => self.on_voice_pack(view),
                    Err(err) => tracing::warn!(%err, "the voice download state was not read"),
                }
            }
            PortEvent::Daemon(daemon)
                if daemon.kind == ACTIVITY_EVENT
                    || daemon.kind == ALONE_CHANGED
                    || daemon.kind.starts_with("session.") =>
            {
                self.assistant.state.mark_stale();
            }
            PortEvent::Command {
                id,
                operation,
                result,
            } => match result {
                Ok(PortOutcome::Assistant { view, .. }) => {
                    let now = ctx.input(|input| input.time);
                    let ended = self.assistant.state.apply(*id, view.clone());
                    self.hold_his_row(view.row.as_deref().cloned());
                    self.note_his_chats();
                    if self.assistant.talk.chat.live() {
                        self.say_report();
                    }
                    for line in ended {
                        self.assistant.state.set_note(line.clone(), now);
                        self.tell_ended(line);
                    }
                }
                Ok(PortOutcome::SessionCreated { session })
                    if self.assistant.opening == Some(*id) =>
                {
                    self.assistant.opening = None;
                    let created = session.session.id;
                    self.assistant.state.opened(created);
                    self.hold_his_row(Some(session.clone()));
                    self.note_his_chats();
                    let fresh = now_ms() - session.session.created_at_ms <= OLD_SESSION_MS;
                    let chat = self.state.ui_for(created);
                    if fresh && chat.transcript_load == TranscriptLoad::Unrequested {
                        chat.transcript_load = TranscriptLoad::Loaded;
                    }
                    if self.route == Route::Assistant {
                        self.state.focus_composer = true;
                    }
                    if self.route != Route::Assistant {
                        self.state.selected = before;
                        self.state.focus_composer = false;
                    }
                }
                Ok(PortOutcome::SessionDeleted { session })
                    if self.assistant.state.session() == Some(*session) =>
                {
                    self.assistant.state.forget_session();
                }
                Ok(PortOutcome::VoicePack { view }) => self.on_voice_pack(view.clone()),
                Err(why) => {
                    if *operation == PortOperation::VoicePack {
                        self.on_voice_pack_refused(why);
                    }
                    self.assistant.state.read_failed(*id);
                    if self.assistant.opening == Some(*id) {
                        self.assistant.opening = None;
                        self.spoken_lost();
                    }
                }
                _ => {}
            },
            _ => {}
        }
    }

    pub(super) fn assistant_pref(&mut self, key: &str, value: &serde_json::Value) {
        let mut prefs = self.assistant.state.voice.prefs().clone();
        let default = VoicePrefs::default();
        match key {
            ASSISTANT_PERMISSIONS => {
                self.state.approvals.allow.his = His::of(value.as_str().unwrap_or_default());
                return;
            }
            ASSISTANT_VOICE => prefs.on = value.as_bool().unwrap_or(default.on),
            ASSISTANT_VOICE_NAME => {
                prefs.name = value
                    .as_str()
                    .filter(|name| !name.is_empty())
                    .map(str::to_owned);
            }
            ASSISTANT_VOICE_RATE => {
                prefs.rate_pct = value
                    .as_u64()
                    .and_then(|rate| u16::try_from(rate).ok())
                    .unwrap_or(default.rate_pct);
            }
            _ => {
                self.talk_pref(key, value);
                return;
            }
        }
        self.assistant.state.voice.set_prefs(prefs);
    }

    pub(super) fn note_his_chats(&mut self) {
        let state = &self.assistant.state;
        let draft = (self.route == Route::Assistant).then_some(SessionId(0));
        let chats = &mut self.state.approvals.allow.his_chats;
        chats.clear();
        chats.extend(state.session());
        chats.extend(draft);
        chats.extend(state.work().iter().map(|work| work.session));
        chats.extend(state.chats());
    }

    pub(super) fn choose_his(&mut self, his: His) {
        self.state.approvals.allow.his = his;
        self.save_settings(vec![(
            ASSISTANT_PERMISSIONS,
            serde_json::json!(his.value()),
        )]);
    }

    fn save_voice(&mut self, prefs: VoicePrefs) {
        let before = self.assistant.state.voice.prefs().clone();
        self.assistant.state.voice.set_prefs(prefs.clone());
        let mut changed = Vec::new();
        if prefs.on != before.on {
            changed.push((ASSISTANT_VOICE, serde_json::json!(prefs.on)));
        }
        if prefs.name != before.name {
            changed.push((ASSISTANT_VOICE_NAME, serde_json::json!(prefs.name)));
        }
        if prefs.rate_pct != before.rate_pct {
            changed.push((ASSISTANT_VOICE_RATE, serde_json::json!(prefs.rate_pct)));
        }
        self.save_settings(changed);
    }

    pub(super) fn pump_assistant(&mut self, ctx: &egui::Context) {
        let live = self.assistant.talk.chat.live();
        let looking = self.route == Route::Assistant || live || self.assistant.state.wanted();
        if !looking || self.sample_mode {
            return;
        }
        let now = Instant::now();
        match self.assistant.state.read_due(now) {
            Some(Duration::ZERO) => {
                if let Some(port) = &mut self.port {
                    let command = port.assistant(self.assistant.state.open_project());
                    self.assistant.state.track_read(command, now);
                }
            }
            Some(wait) => ctx.request_repaint_after(wait),
            None => {}
        }
    }

    fn work_state(&self, work: &forge_core::ipc_session::AssistantWork) -> WorkState {
        let waiting = self
            .state
            .approvals
            .rows()
            .iter()
            .any(|row| row.live() && asks_for(row, work.session))
            || self
                .state
                .session_ui
                .get(&work.session)
                .is_some_and(|chat| chat.plan_waiting.is_some() || chat.question.is_some());
        WorkState::of(work, waiting)
    }

    pub(super) fn announce_cards(&mut self) {
        let own = self.assistant.state.session();
        let rows = self.state.approvals.rows().iter();
        let mut live: Vec<_> = rows.filter(|row| row.live() && !row.deciding).collect();
        live.sort_by_key(|row| !own.is_some_and(|session| asks_for(row, session)));
        let live: Vec<ApprovalView> = live.into_iter().map(|row| row.view.clone()).collect();
        let waits = |id: &ApprovalId| live.iter().any(|view| view.id == *id);
        let plan = self.waiting_plan();
        let question = self.waiting_question().is_some();
        let talk = &mut self.assistant.talk;
        talk.seen.retain(waits);
        let over = talk
            .asking
            .as_mut()
            .is_some_and(|asking| match &mut asking.wish {
                Wish::Cards(ids) => {
                    ids.retain(waits);
                    ids.is_empty()
                }
                Wish::Plan(asked) => plan != Some(*asked),
            });
        if over {
            talk.asking = None;
        }
        if question || talk.chat.hearing().is_some() {
            return;
        }
        let own_new = live
            .iter()
            .find(|view| own == Some(view.asker.session) && !talk.seen.contains(&view.id));
        let named = match talk.asking.as_ref() {
            Some(asking) if own_new.is_some() && asking.is_old(talk.clock) => None,
            Some(asking) => match &asking.wish {
                Wish::Cards(ids) => live.iter().find(|view| ids.contains(&view.id)),
                Wish::Plan(_) => None,
            },
            None => None,
        };
        let new = |view: &&ApprovalView| !talk.seen.contains(&view.id);
        let first = match &talk.asking {
            Some(Asking {
                wish: Wish::Cards(_),
                ..
            }) => named.or(own_new),
            Some(_) => live.iter().find(new),
            None => live.iter().find(new).or(live.first()),
        };
        let Some(first) = first else {
            return;
        };
        let alike = |view: &&ApprovalView| {
            view.id == first.id
                || (card_words::only_reads(&first.action)
                    && view.action == first.action
                    && view.asker.session == first.asker.session)
        };
        let ids: Vec<ApprovalId> = live.iter().filter(alike).map(|view| view.id).collect();
        let joined = ids.iter().filter(|id| !talk.seen.contains(id));
        let joined: Vec<ApprovalId> = joined.copied().collect();
        talk.seen.extend(joined);
        if named.is_some() {
            if let Some(asking) = &mut talk.asking {
                asking.wish = Wish::Cards(ids);
            }
            return;
        }
        let mine = own == Some(first.asker.session);
        let line = card_words::ask(first, mine);
        self.drop_asking();
        self.tell_card(Wish::Cards(ids), mine, line);
    }

    fn assistant_facts(&self) -> MoodFacts {
        let chat = self
            .state
            .selected
            .and_then(|session| self.state.session_ui.get(&session));
        let work = self.assistant.state.work();
        let own_turn = self.draft.creating.is_some()
            || chat.is_some_and(|chat| chat.running_turn.is_some() || chat.sending);
        MoodFacts {
            waiting: self.state.approvals.rows().iter().any(|row| row.live())
                || chat.is_some_and(|chat| chat.question.is_some() || chat.plan_waiting.is_some()),
            voice: self.assistant.state.voice.level(),
            failed: !own_turn && chat.unwrap_or(&self.draft.ui).failure().is_some(),
            own_turn,
            tool_running: self.pc.lease().is_some()
                || chat.is_some_and(|chat| running_tool(chat).is_some()),
            chats_running: work.iter().filter(|work| work.running).count(),
            typing: !chat.unwrap_or(&self.draft.ui).draft.is_empty(),
        }
    }

    fn status_words(&self, mood: Mood, now: f64) -> (String, Color32) {
        let c = &self.theme.colors;
        let quiet = c.text_muted;
        let chat = self
            .state
            .selected
            .and_then(|session| self.state.session_ui.get(&session));
        let note = self.assistant.state.note(now).map(|note| note.text.clone());
        match mood {
            Mood::NeedsYou => (self.waiting_words(), c.text),
            Mood::Failed => (
                failure_words(chat.unwrap_or(&self.draft.ui)).to_owned(),
                c.text,
            ),
            Mood::Speaking { .. } => (note.unwrap_or_else(|| "Speaking".to_owned()), quiet),
            _ if note.is_some() => (note.unwrap_or_default(), c.text),
            Mood::Working { running, .. } => {
                let words = match (self.pc.lease(), chat.and_then(running_tool)) {
                    (Some(lease), _) if Some(lease.session) == self.state.selected => {
                        format!("Working in {}", used_app(&lease.app))
                    }
                    (Some(lease), _) => {
                        format!("Another chat works in {}", used_app(&lease.app))
                    }
                    (None, Some(tool)) => tool,
                    (None, None) => format!(
                        "{} at work",
                        copy::plural(usize::from(running), "chat", "chats")
                    ),
                };
                (words, quiet)
            }
            Mood::Thinking => ("Thinking".to_owned(), quiet),
            Mood::Listening { .. } | Mood::Resting => (String::new(), quiet),
        }
    }

    fn waiting_words(&self) -> String {
        let session = self.state.selected;
        let asked = session
            .and_then(|session| self.state.session_ui.get(&session))
            .is_some_and(|chat| chat.question.is_some() || chat.plan_waiting.is_some());
        let mut others = 0;
        for row in self.state.approvals.rows().iter().filter(|row| row.live()) {
            if session.is_some_and(|session| asks_for(row, session)) {
                return ANSWER.to_owned();
            }
            others += 1;
        }
        match others {
            _ if asked => ANSWER.to_owned(),
            1 => "1 approval waits in another chat".to_owned(),
            many => format!("{many} approvals wait in other chats"),
        }
    }

    fn note_a_stop(&mut self, now: f64) {
        let stopped = self
            .assistant_chat()
            .is_some_and(|chat| chat.stopped() && chat.running_turn.is_none() && !chat.sending);
        if stopped && !self.assistant.was_stopped {
            self.assistant.state.set_note("Stopped".to_owned(), now);
        }
        self.assistant.was_stopped = stopped;
    }

    pub(super) fn assistant_screen(&mut self, ui: &mut Ui) {
        let theme = self.theme;
        let area = ui.max_rect();
        let ctx = ui.ctx().clone();
        let now = ctx.input(|input| input.time);
        let still = ctx.global_style().animation_time <= 0.0;
        let shown_for = self.assistant.state.opened_at.map_or(1.0, |at| now - at);
        if !still && shown_for < FADE_SECONDS {
            ui.set_opacity((shown_for / FADE_SECONDS) as f32);
            ctx.request_repaint();
        }
        let arrived = self.assistant.shown.is_none();
        if !self.state.engines.is_empty() && !self.state.any_engine_installed() {
            self.assistant_without_engine(ui, still);
            return;
        }
        if self.talk_screen(ui, still) {
            return;
        }
        if !self.assistant.talk.chat.live() {
            self.announce_cards();
        }

        let session = self.state.selected;
        let row: Option<SessionRow> =
            session.and_then(|session| self.state.row_of(session).cloned());
        let stage = match session.and_then(|session| self.state.session_ui.get(&session)) {
            Some(chat) if !chat.model.is_empty() => Stage::Talk,
            _ => Stage::Empty,
        };
        if !self.assistant.talk.chat.live() {
            self.follow_answer();
        }
        self.note_a_stop(now);
        let mood = mood(&self.assistant_facts());
        let (words, ink) = self.status_words(mood, now);
        let mut needs = Needs {
            stage,
            has_work: !self.assistant.state.work().is_empty(),
            ..Needs::empty(&theme)
        };
        let problem = self.assistant.state.voice.problem();
        let first = Plan::new(&theme, area, &needs);
        let failed = mood == Mood::Failed;
        let status = view::status(ui, &theme, first.column, &words, ink, failed);
        let reason = problem.map(|why| view::reason(ui, &theme, first.column, &why));
        let reason_height = reason
            .as_ref()
            .map_or(0.0, |reason| reason.size().y + theme.space.s8);
        if let Some(status) = &status {
            needs.status = status.height(&theme);
        }
        needs.reason = reason_height;
        let block = Rect::from_min_max(
            egui::pos2(first.column.left(), first.header.bottom()),
            first.column.max,
        );
        let cards =
            Plan::room_for_cards(&theme, area, &needs) - crate::composer::place::BASE_ESTIMATE;
        let reserve = match session {
            Some(session) => self.chat_reserve(ui, session, row.as_ref(), block, Some(cards)),
            None => self.draft_reserve(ui, block, Some(cards)),
        };
        needs.composer = reserve.height;
        needs.exchange = ctx.animate_value_with_time(
            egui::Id::unique("assistant.exchange"),
            self.assistant.exchange_height.min(area.height()),
            if still || shown_for < FADE_SECONDS {
                0.0
            } else {
                FADE_SECONDS as f32
            },
        );
        needs.reading = ctx.animate_bool_with_time(
            egui::Id::unique("assistant.reading"),
            stage == Stage::Talk && self.showing(session) == Showing::Whole,
            if still { 0.0 } else { FADE_SECONDS as f32 },
        );
        let plan = Plan::new(&theme, area, &needs);

        self.assistant_header(ui, plan.header);
        self.paint_shape(ui, area, plan.shape, mood, still);
        let live = self.assistant.talk.chat.live();
        let ready = self.assistant.state.voice.ready_to_talk();
        let label = if live {
            "Interrupt and listen".to_owned()
        } else {
            format!("Talk to {}", self.assistant.talk.name)
        };
        if talk_view::ball(ui, &theme, plan.shape, &label, ready && !live).clicked() {
            self.talk_action(TalkAction::Ball, now);
            ctx.request_repaint();
        }
        if let Some(status) = status
            && status.show(ui, &theme, plan.status)
        {
            let chat = session.and_then(|session| self.state.session_ui.get_mut(&session));
            chat.unwrap_or(&mut self.draft.ui).last_error = None;
        }
        if let Some(reason) = reason {
            let room = if words.is_empty() {
                plan.status.union(plan.reason)
            } else {
                plan.reason
            };
            let top = room.center().y - reason.size().y / 2.0;
            ui.painter().galley(
                egui::pos2(room.center().x, top),
                reason,
                theme.colors.text_muted,
            );
        }
        if let Some(note) = self.assistant.state.note(now) {
            ctx.request_repaint_after(Duration::from_secs_f64((note.until - now).max(0.0)));
        }
        self.assistant_work(ui, plan.work);
        match (stage, session) {
            (Stage::Talk, Some(session)) => self.assistant_exchange(ui, session, plan.middle),
            _ if self.assistant_loading(session) => {}
            _ => {
                if session.is_none() && !self.draft.chosen {
                    self.draft.settings = assistant_settings(&self.state.engines);
                }
                if let Some(words) = view::suggestions(ui, &theme, plan.middle, &label) {
                    let target = match session {
                        Some(session) => self.state.ui_for(session),
                        None => &mut self.draft.ui,
                    };
                    words.clone_into(&mut target.draft);
                    self.state.focus_composer = true;
                }
            }
        }
        let field = ctx
            .memory(|memory| memory.focused())
            .filter(|_| !arrived)
            .filter(|id| egui::TextEdit::load_state(&ctx, *id).is_some());
        let mut below = ui.new_child(
            UiBuilder::new()
                .scope_id(egui::Id::unique("assistant.composer"))
                .max_rect(area)
                .layout(*ui.layout()),
        );
        let host = self.assistant_host();
        match session {
            Some(session) => {
                self.chat_composer(&mut below, session, row, block, reserve, host);
            }
            None => self.draft_composer(&mut below, block, reserve, host),
        }
        self.after_composer(&ctx);
        if field.is_some_and(|field| !drawn(&ctx, field)) {
            self.state.focus_composer = true;
            ctx.request_repaint();
        }
    }

    fn assistant_loading(&self, session: Option<SessionId>) -> bool {
        !self.sample_mode
            && session.is_some_and(|session| {
                self.state
                    .session_ui
                    .get(&session)
                    .is_none_or(|chat| chat.transcript_load != TranscriptLoad::Loaded)
            })
    }

    pub(super) fn paint_shape(
        &mut self,
        ui: &Ui,
        area: Rect,
        place: Place,
        mood: Mood,
        still: bool,
    ) {
        let ctx = ui.ctx();
        let seconds = if still { 0.0 } else { FADE_SECONDS as f32 };
        let fresh = self.assistant.shown.is_none();
        let ease = |name: &str, value: f32| {
            let id = egui::Id::unique(("assistant.shape", name));
            let seconds = if fresh { 0.0 } else { seconds };
            ctx.animate_value_with_time(id, value, seconds)
        };
        let place = Place {
            centre: egui::pos2(ease("x", place.centre.x), ease("y", place.centre.y)),
            radius: ease("r", place.radius),
        };
        self.assistant.shown = Some((area, place));
        let focused = ctx.input(|input| input.focused);
        let next =
            self.assistant
                .state
                .shape
                .show(ui.painter(), place, mood, still, focused, &self.theme);
        match next {
            Some(Duration::ZERO) => ctx.request_repaint(),
            Some(pace) => ctx.request_repaint_after(pace),
            None => {}
        }
    }

    fn assistant_header(&mut self, ui: &mut Ui, rect: Rect) {
        let theme = self.theme;
        let left = self.name_chip(ui, rect.right_center(), rect.width() / 2.0);
        let mut bar = rect;
        bar.max.x = left - theme.space.s8;
        let after_back = theme.sizes.icon_button + theme.space.s8;
        let live = self.talk_controls(ui, bar.right_center(), bar.width() - after_back);
        let voice = &self.assistant.state.voice;
        let (action, free) = view::header(
            ui,
            &theme,
            bar,
            (!live).then(|| voice.prefs()),
            !live && voice.level().is_some(),
        );
        match action {
            Some(HeaderAction::Back) => {
                self.close_screen();
                ui.ctx().request_repaint();
            }
            Some(HeaderAction::StopTalking) => self.assistant.state.voice.stop_talking(),
            Some(HeaderAction::Voice(prefs)) => self.save_voice(prefs),
            None => {}
        }
        let mut room = bar;
        room.min.x += after_back;
        room.max.x = if live {
            room.left() + bar.width() * 0.45
        } else {
            free
        };
        self.alone_strip(ui, room);
    }

    fn showing(&self, session: Option<SessionId>) -> Showing {
        let waits = session
            .and_then(|session| self.state.session_ui.get(&session))
            .is_some_and(|chat| chat.plan_waiting.is_some());
        if self.assistant.hidden && !waits {
            Showing::Hidden
        } else if self.assistant.whole {
            Showing::Whole
        } else {
            Showing::Last
        }
    }

    pub(super) fn show_his_chat(&mut self) {
        self.assistant.hidden = false;
        self.assistant.talk.ended = false;
    }

    fn change_showing(&mut self, session: SessionId, showing: Showing, column: f32) {
        self.assistant.hidden = showing == Showing::Hidden;
        self.assistant.whole = showing == Showing::Whole;
        if showing == Showing::Whole
            && let Some(chat) = self.state.session_ui.get_mut(&session)
        {
            view::scroll_to_last_question(&self.theme, column, chat);
        }
    }

    pub(super) fn assistant_work(&mut self, ui: &mut Ui, place: WorkPlace) {
        let work = self.assistant.state.work();
        let picked = view::work(ui, &self.theme, place, work.len(), now_ms(), |index| {
            let work = work.get(index)?;
            Some(WorkSnapshot {
                state: self.work_state(work),
                heads: self
                    .state
                    .heads
                    .get(&work.session)
                    .map_or(0, |model| model.running_count()),
                work: work.clone(),
            })
        });
        if let Some(session) = picked {
            self.show_work_of(session);
            ui.ctx().request_repaint();
        }
    }

    pub(super) fn follow_answer(&mut self) {
        let Some(chat) = self
            .assistant
            .state
            .session()
            .and_then(|session| self.state.session_ui.get(&session))
        else {
            return;
        };
        let running = chat.running_turn.is_some() || chat.sending;
        self.assistant.state.voice.follow(&chat.model, running);
    }

    fn assistant_exchange(&mut self, ui: &mut Ui, session: SessionId, rect: Rect) {
        let root = self
            .state
            .project
            .as_ref()
            .map(|project| project.root.clone());
        let heads = self.state.heads.get(&session).map(|heads| HeadsEnv {
            lead: session,
            heads,
            now: now_ms(),
        });
        let showing = self.showing(Some(session));
        let Some(chat) = self.state.session_ui.get_mut(&session) else {
            return;
        };
        chat.model.set_project_root(root.as_deref());
        let asked = view::last_question(chat.model.blocks());
        let new = self.assistant.last_asked.replace(asked.unwrap_or_default());
        if new != self.assistant.last_asked {
            self.assistant.whole = false;
        }
        let output = view::exchange(
            ui,
            &self.theme,
            rect,
            chat,
            &mut self.assistant.state.exchange,
            heads.as_ref(),
            showing,
        );
        if showing != Showing::Whole && (output.height - self.assistant.exchange_height).abs() > 0.5
        {
            self.assistant.exchange_height = output.height;
            ui.ctx().request_repaint();
        }
        if let Some(showing) = output.showing {
            self.change_showing(session, showing, rect.width());
            ui.ctx().request_repaint();
        }
        for action in output.actions {
            match action {
                TranscriptAction::OpenFile { path, line } => {
                    self.show_code_app();
                    self.show_ide_for_person();
                    self.state.pending_reveal =
                        Some(crate::agent::state::RevealRequest { path, line });
                }
                TranscriptAction::ApprovePlan { turn } => {
                    if !self.state.plan_approve_in_flight(session) {
                        self.assistant_sent(session);
                    }
                    self.pending_approve = Some((session, turn));
                }
                again @ TranscriptAction::Retry { .. } => {
                    self.assistant_sent(session);
                    self.resend_action(session, again);
                }
                edit @ TranscriptAction::EditResend { .. } => self.resend_action(session, edit),
                TranscriptAction::Rewind { checkpoint } => {
                    self.state.rewind_dialog = Some((session, checkpoint));
                }
                TranscriptAction::FocusHead { .. } => {}
                TranscriptAction::Lesson(call) => self.state.lesson_calls.push(call),
                TranscriptAction::TurnOnSkills(gaps) => self.state.skill_calls.asks.push(gaps),
            }
        }
    }

    fn assistant_without_engine(&mut self, ui: &mut Ui, still: bool) {
        self.assistant_notice(
            ui,
            still,
            "No agent CLI found.",
            "Install Claude Code, Codex, opencode or Cursor, then reopen Forge.",
            None,
        );
    }

    fn assistant_notice(
        &mut self,
        ui: &mut Ui,
        still: bool,
        title: &str,
        body: &str,
        action: Option<&str>,
    ) -> (Rect, bool) {
        let theme = self.theme;
        let area = ui.max_rect();
        let plan = Plan::new(&theme, area, &Needs::empty(&theme));
        self.assistant_header(ui, plan.header);
        self.paint_shape(ui, area, plan.shape, Mood::Resting, still);
        let mut below = ui.new_child(
            UiBuilder::new()
                .max_rect(plan.middle)
                .id_salt("assistant-notice")
                .layout(egui::Layout::top_down(egui::Align::Center)),
        );
        below.spacing_mut().item_spacing.y = theme.space.s6;
        below.label(
            RichText::new(title)
                .font(font_medium(theme.text.page_title))
                .color(theme.colors.text),
        );
        if !body.is_empty() {
            below.label(
                RichText::new(body)
                    .font(font_regular(theme.text.base))
                    .color(theme.colors.text_muted),
            );
        }
        let mut clicked = false;
        if let Some(label) = action {
            below.add_space(theme.space.s8);
            let button = below
                .add(primary_button(&theme, label))
                .on_hover_cursor(egui::CursorIcon::PointingHand);
            crate::drive::AgentControl::button("empty.action", label).attach(&below, &button);
            clicked = button.clicked();
        }
        let rest = Rect::from_min_max(
            egui::pos2(plan.column.left(), below.min_rect().bottom()),
            plan.column.max,
        );
        (rest, clicked)
    }

    pub(super) fn fade_assistant(&mut self, ctx: &egui::Context) {
        let Some((area, place, since)) = self.assistant.leaving else {
            return;
        };
        let gone = ((ctx.input(|input| input.time) - since) / FADE_SECONDS) as f32;
        if gone >= 1.0 || self.route == Route::Assistant {
            self.assistant.leaving = None;
            return;
        }
        let left = (1.0 - gone).powi(2);
        let layer = egui::LayerId::new(egui::Order::Middle, egui::Id::unique("assistant.leaving"));
        let mut painter = ctx.layer_painter(layer).with_clip_rect(area);
        painter.set_opacity(left);
        painter.rect_filled(area, self.theme.radii.r14, self.theme.colors.panel);
        let place = Place {
            centre: place.centre,
            radius: place.radius * (1.0 - 0.12 * gone),
        };
        self.assistant
            .state
            .shape
            .show(&painter, place, Mood::Resting, true, false, &self.theme);
        ctx.request_repaint();
    }

    pub fn open_sample_assistant(
        &mut self,
        view: forge_core::ipc_session::AssistantView,
        prefs: VoicePrefs,
        note: Option<&str>,
    ) {
        if self.sample_mode {
            self.state.guest = view.row.as_deref().cloned();
            self.assistant.state.load_sample(view);
            if let Some(note) = note {
                self.assistant
                    .state
                    .set_note(note.to_owned(), SAMPLE_SECONDS);
            }
            self.assistant.state.voice.set_prefs(prefs);
            self.open_assistant();
        }
    }
}

fn drawn(ctx: &egui::Context, field: egui::Id) -> bool {
    ctx.viewport(|viewport| viewport.this_pass.widgets.contains(field))
}

pub(super) fn asks_for(row: &crate::approvals::ApprovalRow, session: SessionId) -> bool {
    let asker = &row.view.asker;
    asker.session == session || asker.head.as_ref().is_some_and(|head| head.lead == session)
}

pub(super) fn running_tool(chat: &crate::agent::state::SessionUi) -> Option<String> {
    let block = chat
        .model
        .blocks()
        .iter()
        .rev()
        .take_while(|block| !matches!(block, Block::User { .. }))
        .find(|block| matches!(block, Block::ToolGroup { .. }))?;
    let Block::ToolGroup { group, .. } = block else {
        return None;
    };
    group
        .calls
        .iter()
        .rev()
        .find(|call| call.ended_ms.is_none())
        .map(|call| match forge_action(&call.name, &call.input) {
            Some(label) => label.to_owned(),
            None => tool_label(&call.name),
        })
}

fn forge_action(tool: &str, input: &str) -> Option<&'static str> {
    if short_name(tool) != "forge_do" {
        return None;
    }
    let (_, rest) = input.split_once("\"action\"")?;
    let id = rest.split('"').nth(1)?;
    catalogue().action(id).ok().map(|spec| spec.label)
}
