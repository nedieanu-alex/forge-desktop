use egui::{Rect, UiBuilder};
use forge_core::agent::SessionRow;
use forge_core::ipc_activity::ACTIVITY_EVENT;
use forge_core::ipc_session::assistant_settings;
use forge_core::settings::{ASSISTANT_VOICE, ASSISTANT_VOICE_NAME, ASSISTANT_VOICE_RATE};
use forge_core::surface::catalogue;
use forge_core::surface::pc::used_app;
use forge_voice::Speaker;

use super::*;
use crate::agent::state::{SessionUi, TranscriptLoad};
use crate::agent::{PortCommandId, PortOutcome};
use crate::appearance_toast::restore_input;
use crate::assistant::shape::Place;
use crate::assistant::view::{
    self, HeaderAction, Needs, Plan, Stage, WorkSnapshot, WorkState, failure_words,
};
use crate::assistant::{self, AssistantState, Mood, MoodFacts, SpeakerMaker, VoicePrefs, mood};
use crate::composer::Host;
use crate::transcript::tool_kind::short_name;
use crate::transcript::tool_label::tool_label;
use crate::transcript::{Block, HeadsEnv, TranscriptAction};

const FADE_SECONDS: f64 = 0.2;
const OLD_SESSION_MS: i64 = 60_000;
const SAMPLE_SECONDS: f64 = 86_400.0;
const ANSWER: &str = "Waiting for your answer";

struct Kept {
    selected: Option<SessionId>,
    draft: DraftSession,
}

#[derive(Default)]
pub(super) struct AssistantScreen {
    pub(super) state: AssistantState,
    kept: Option<Kept>,
    draft: DraftSession,
    opening: Option<PortCommandId>,
    leaving: Option<(Rect, Place, f64)>,
    shown: Option<(Rect, Place)>,
    by_agent: bool,
    was_stopped: bool,
    exchange_height: f32,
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

    fn enter_assistant(&mut self, ctx: &egui::Context) {
        let by_agent = std::mem::take(&mut self.assistant.by_agent);
        let project = self.state.project.as_ref().map(|project| project.id);
        self.assistant.state.bind(project);
        self.assistant.state.mark_stale();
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
        self.assistant.state.voice.leave();
        let mut draft = std::mem::replace(&mut self.draft, kept.draft);
        let project = self.state.project.as_ref().map(|project| project.id);
        match (draft.creating.take(), project) {
            (Some(creating), Some(project)) => {
                self.inflight_drafts.insert(
                    creating,
                    InflightDraft {
                        draft,
                        project,
                        assistant: true,
                    },
                );
            }
            _ => self.assistant.draft = draft,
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

    pub(super) fn take_assistant_draft(&mut self) -> DraftSession {
        std::mem::take(&mut self.assistant.draft)
    }

    fn assistant_chat(&self) -> Option<&SessionUi> {
        let session = self.assistant.state.session()?;
        self.state.session_ui.get(&session)
    }

    pub(super) fn show_session(&mut self, session: SessionId) {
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
        if let (Some(port), Some(project)) = (&mut self.port, &self.state.project) {
            let command = port.assistant_open(project.id);
            self.assistant.opening = Some(command);
            self.draft.creating = Some(command);
            self.assistant.state.voice.engage();
        }
    }

    pub(super) fn assistant_sent(&mut self, session: SessionId) {
        let model = self.state.session_ui.get(&session).map(|chat| &chat.model);
        self.assistant.state.voice.sent(model);
    }

    pub(super) fn assistant_composed(&mut self, session: SessionId, output: &ComposerOutput) {
        if output.send || output.queue {
            self.assistant_sent(session);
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
        match event {
            PortEvent::Daemon(daemon)
                if daemon.kind == ACTIVITY_EVENT || daemon.kind.starts_with("session.") =>
            {
                self.assistant.state.mark_stale();
            }
            PortEvent::Command { id, result, .. } => match result {
                Ok(PortOutcome::Assistant { project, view }) => {
                    let now = ctx.input(|input| input.time);
                    for line in self.assistant.state.apply(*id, *project, view.clone()) {
                        self.assistant.state.set_note(line.clone(), now);
                        self.assistant.state.voice.announce(line);
                    }
                }
                Ok(PortOutcome::SessionCreated { session })
                    if self.assistant.opening == Some(*id) =>
                {
                    self.assistant.opening = None;
                    let open = self.state.project.as_ref().map(|project| project.id);
                    if open != Some(session.session.project) {
                        return;
                    }
                    let created = session.session.id;
                    self.assistant.state.opened(created);
                    if now_ms() - session.session.created_at_ms > OLD_SESSION_MS {
                        self.state.ui_for(created).transcript_load = TranscriptLoad::Unrequested;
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
                Err(_) => {
                    self.assistant.state.read_failed(*id);
                    if self.assistant.opening == Some(*id) {
                        self.assistant.opening = None;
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
            _ => return,
        }
        self.assistant.state.voice.set_prefs(prefs);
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
        let person = self.person_target();
        if let Some(port) = &mut self.port {
            for (key, value) in changed {
                port.act("settings.set", restore_input(key, Some(&value)), person);
            }
        }
    }

    pub(super) fn pump_assistant(&mut self, ctx: &egui::Context) {
        if self.route != Route::Assistant || self.sample_mode {
            return;
        }
        let Some(project) = self.state.project.as_ref().map(|project| project.id) else {
            return;
        };
        let now = Instant::now();
        match self.assistant.state.read_due(now) {
            Some(Duration::ZERO) => {
                if let Some(port) = &mut self.port {
                    let command = port.assistant(project);
                    self.assistant.state.track_read(project, command, now);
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

    fn announce_cards(&mut self) {
        let mut live = Vec::new();
        let mut news = Vec::new();
        for row in self.state.approvals.rows().iter().filter(|row| row.live()) {
            live.push(row.view.id);
            if self.assistant.state.first_seen(row.view.id) {
                let own = self
                    .state
                    .selected
                    .is_some_and(|session| asks_for(row, session));
                let who = if own { "I need" } else { "Another chat needs" };
                let label = catalogue().action(&row.view.action).map(|spec| spec.label);
                news.push(match label {
                    Ok(label) => format!("{who} your Allow for this: {label}."),
                    Err(_) => format!("{who} your Allow for something."),
                });
            }
        }
        self.assistant.state.keep_announced(&live);
        for line in news {
            self.assistant.state.voice.announce(line);
        }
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
            Mood::Listening | Mood::Resting => (String::new(), quiet),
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
        if self.state.project.is_none() {
            self.assistant_without_project(ui, still);
            return;
        }
        if !self.state.engines.is_empty() && !self.state.any_engine_installed() {
            self.assistant_without_engine(ui, still);
            return;
        }
        self.announce_cards();

        let session = self.state.selected;
        let row: Option<SessionRow> = session.and_then(|session| {
            self.state
                .sessions
                .iter()
                .find(|row| row.session.id == session)
                .cloned()
        });
        let stage = match session.and_then(|session| self.state.session_ui.get(&session)) {
            Some(chat) if !chat.model.is_empty() => Stage::Talk,
            _ => Stage::Empty,
        };
        self.follow_answer();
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
        let plan = Plan::new(&theme, area, &needs);

        self.assistant_header(ui, plan.header);
        self.paint_shape(ui, area, plan.shape, mood, still);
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
        self.assistant_work(ui, &plan);
        match (stage, session) {
            (Stage::Talk, Some(session)) => self.assistant_exchange(ui, session, plan.middle),
            _ if self.assistant_loading(session) => {}
            _ => {
                if session.is_none() && !self.draft.chosen {
                    self.draft.settings = assistant_settings(&self.state.engines);
                }
                if let Some(words) = view::suggestions(ui, &theme, plan.middle) {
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
        match session {
            Some(session) => {
                self.chat_composer(&mut below, session, row, block, reserve, Host::Assistant);
            }
            None => self.draft_composer(&mut below, block, reserve, Host::Assistant),
        }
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

    fn paint_shape(&mut self, ui: &Ui, area: Rect, place: Place, mood: Mood, still: bool) {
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
        let voice = &self.assistant.state.voice;
        let action = view::header(
            ui,
            &self.theme,
            rect,
            voice.prefs(),
            || voice.voices(),
            voice.level().is_some(),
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
    }

    fn assistant_work(&mut self, ui: &mut Ui, plan: &Plan) {
        let work = self.assistant.state.work();
        let picked = view::work(ui, &self.theme, plan.work, work.len(), now_ms(), |index| {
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
            self.goto_session(ui.ctx(), session);
        }
    }

    fn goto_session(&mut self, ctx: &egui::Context, session: SessionId) {
        self.goto = Some(Goto::Session(session));
        ctx.request_repaint();
    }

    fn follow_answer(&mut self) {
        let Some(chat) = self
            .state
            .selected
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
        let Some(chat) = self.state.session_ui.get_mut(&session) else {
            return;
        };
        chat.model.set_project_root(root.as_deref());
        let output = view::exchange(
            ui,
            &self.theme,
            rect,
            chat,
            &mut self.assistant.state.exchange,
            heads.as_ref(),
        );
        if (output.height - self.assistant.exchange_height).abs() > 0.5 {
            self.assistant.exchange_height = output.height;
            ui.ctx().request_repaint();
        }
        if output.show_chat {
            self.goto_session(ui.ctx(), session);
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
                TranscriptAction::Rewind { .. } | TranscriptAction::FocusHead { .. } => {
                    self.goto_session(ui.ctx(), session);
                }
            }
        }
    }

    fn assistant_without_project(&mut self, ui: &mut Ui, still: bool) {
        let (column, clicked) = self.assistant_notice(
            ui,
            still,
            assistant::NO_PROJECT,
            "",
            Some(copy::MENU_OPEN_FOLDER),
        );
        if clicked {
            self.open_folder_clicked = true;
        }
        let mut below = ui.new_child(UiBuilder::new().max_rect(column).id_salt("assistant-known"));
        if let Some(root) = self.known_projects(&mut below, egui::Align::Center) {
            self.open_project(root);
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
            let project = self.state.project.as_ref().map(|project| project.id);
            self.assistant.state.bind(project);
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

fn asks_for(row: &crate::approvals::ApprovalRow, session: SessionId) -> bool {
    let asker = &row.view.asker;
    asker.session == session || asker.head.as_ref().is_some_and(|head| head.lead == session)
}

fn running_tool(chat: &crate::agent::state::SessionUi) -> Option<String> {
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
