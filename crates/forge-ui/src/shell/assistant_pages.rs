use egui::{Rect, Ui, UiBuilder, pos2, vec2};
use forge_core::ipc_session::{SessionCall, SessionReply};
use forge_core::{SessionId, now_ms};

use super::talk::Page;
use super::*;
use crate::agent::state::TranscriptLoad;
use crate::agent::{PortCommandId, PortOutcome};
use crate::assistant::pages::{self, NotesAction, NotesPage, ReportAction};
use crate::assistant::{setup, talk};
use crate::transcript::show_transcript_with;

impl Shell {
    fn his_call(&mut self, call: SessionCall) -> Option<PortCommandId> {
        let port = self.port.as_mut()?;
        let id = port.assistant_call(call);
        self.assistant.call = Some(id);
        Some(id)
    }

    pub(super) fn work_alone(&mut self, on: bool) {
        self.his_call(SessionCall::AssistantAlone { on, report: None });
    }

    pub(super) fn stop_everything(&mut self) {
        self.his_call(SessionCall::StopAll);
    }

    pub(super) fn open_notes(&mut self) {
        let page = self.assistant.talk.unsaved.take().unwrap_or_default();
        self.turn_page(Page::Notes(NotesPage {
            problem: None,
            saving: false,
            ..page
        }));
        self.assistant.notes = self.his_call(SessionCall::AssistantNotes);
    }

    pub(super) fn unsaved_notes(&self) -> Option<UnsavedFile> {
        let talk = &self.assistant.talk;
        let open = match &talk.page {
            Page::Notes(page) => page.changed(),
            _ => false,
        };
        (open || talk.unsaved.is_some()).then(|| UnsavedFile {
            project: talk.name.clone(),
            path: PathBuf::from(pages::NOTES_TITLE),
            why: None,
        })
    }

    pub(super) fn save_notes_to_close(&mut self) -> Option<UnsavedFile> {
        let file = self.unsaved_notes()?;
        if let Some(page) = self.assistant.talk.unsaved.take() {
            self.turn_page(Page::Notes(page));
        }
        self.save_notes();
        let why = "being saved; close again in a moment".to_owned();
        Some(UnsavedFile {
            why: Some(UnsavedBlock::Failed(why)),
            ..file
        })
    }

    fn save_notes(&mut self) {
        let Page::Notes(page) = &mut self.assistant.talk.page else {
            return;
        };
        let Some(was) = page.saved.clone().filter(|_| !page.saving) else {
            return;
        };
        page.saving = true;
        page.problem = None;
        let text = page.text.clone();
        self.assistant.notes = self.his_call(SessionCall::AssistantSaveNotes { text, was });
    }

    pub fn open_sample_notes(&mut self, text: &str) {
        if self.sample_mode {
            self.assistant.talk.page = Page::Notes(NotesPage {
                text: format!("{text}\n- The shop comes before the blog."),
                saved: Some(text.to_owned()),
                ..NotesPage::default()
            });
        }
    }

    pub(super) fn on_his_reply(&mut self, id: PortCommandId, result: &Result<PortOutcome, String>) {
        let notes = self.assistant.notes == Some(id);
        if notes {
            self.assistant.notes = None;
        }
        match result {
            Ok(PortOutcome::AssistantReply { reply }) => match reply.as_ref() {
                SessionReply::AssistantNotes { text } if notes => {
                    if let Page::Notes(page) = &mut self.assistant.talk.page {
                        page.arrived(text);
                    }
                    self.relist_close();
                }
                SessionReply::StoppedAll { count } => {
                    let line = talk::stopped_line(*count);
                    self.set_toast(Toast {
                        tone: ToastTone::Changed,
                        title: line.clone(),
                        sub: String::new(),
                        undo: None,
                    });
                    self.tell(line);
                    self.assistant.state.mark_stale();
                }
                _ => self.assistant.state.want(),
            },
            Ok(_) => {}
            Err(why) if notes => {
                let mut read_again = false;
                if let Page::Notes(page) = &mut self.assistant.talk.page {
                    page.problem = Some(why.clone());
                    read_again = std::mem::take(&mut page.saving);
                }
                if read_again {
                    self.assistant.notes = self.his_call(SessionCall::AssistantNotes);
                }
            }
            Err(why) if self.assistant.call == Some(id) => self.set_toast(Toast {
                tone: ToastTone::Refused,
                title: "That did not work".to_owned(),
                sub: why.clone(),
                undo: None,
            }),
            Err(_) => {}
        }
    }

    pub(super) fn say_report(&mut self) {
        let Some(report) = self.assistant.state.report() else {
            return;
        };
        if self.assistant.report_said == Some(report.ended_ms) || !self.assistant.talk.catches_up()
        {
            return;
        }
        self.assistant.report_said = Some(report.ended_ms);
        let line = talk::report_line(report);
        self.tell(line);
    }

    pub(super) fn report_waits(&self) -> bool {
        self.assistant.state.report().is_some()
            && !self.own_question()
            && !self.state.approvals.rows().iter().any(|row| row.live())
    }

    fn page_back(&mut self, ui: &mut Ui, area: Rect) -> bool {
        let theme = self.theme;
        let back = setup::back(ui, &theme, area);
        if back {
            ui.ctx().request_repaint();
        }
        back
    }

    pub(super) fn days_page(&mut self, ui: &mut Ui, area: Rect) {
        if self.page_back(ui, area) {
            self.close_assistant_page();
            return;
        }
        let state = &self.assistant.state;
        let offset = state.utc_offset_ms();
        let picked = pages::days(ui, &self.theme, area, state.days(), now_ms(), offset);
        if let Some(session) = picked {
            self.turn_page(Page::Day(session));
            ui.ctx().request_repaint();
        }
    }

    pub(super) fn day_page(&mut self, ui: &mut Ui, area: Rect, session: SessionId) {
        let theme = self.theme;
        if self.page_back(ui, area) {
            self.turn_page(Page::Days);
            return;
        }
        let state = &self.assistant.state;
        let offset = state.utc_offset_ms();
        let day = state.days().iter().find(|day| day.session == session);
        let title = day.map_or_else(String::new, |day| {
            pages::day_text(day.started_ms, now_ms(), offset)
        });
        let bar = area.top() + theme.space.s10 + theme.sizes.button;
        ui.painter().text(
            pos2(
                area.center().x,
                area.top() + theme.space.s10 + theme.sizes.button / 2.0,
            ),
            egui::Align2::CENTER_CENTER,
            title,
            crate::theme::font_medium(theme.text.base),
            theme.colors.text,
        );
        let body = Rect::from_min_max(
            pos2(area.left(), bar + theme.space.s8),
            area.max - vec2(0.0, theme.space.s14),
        );
        let chat = self.state.ui_for(session);
        let missing = match &chat.last_error {
            Some(why) => Some(why.as_str()),
            None if chat.model.is_empty() => Some(match chat.transcript_load {
                TranscriptLoad::Loaded => "Nothing was said on this day.",
                _ => "Reading that day\u{2026}",
            }),
            None => None,
        };
        if let Some(line) = missing {
            ui.painter().text(
                area.center(),
                egui::Align2::CENTER_CENTER,
                line,
                crate::theme::font_regular(theme.text.base),
                theme.colors.text_muted,
            );
            return;
        }
        let mut below = ui.new_child(
            UiBuilder::new()
                .max_rect(body)
                .id_salt(("assistant-day", session.0)),
        );
        show_transcript_with(&mut below, &mut chat.model, &mut chat.list, &theme, None);
    }

    pub(super) fn notes_page(&mut self, ui: &mut Ui, area: Rect) {
        if self.page_back(ui, area) {
            self.close_assistant_page();
            return;
        }
        let theme = self.theme;
        let Page::Notes(page) = &mut self.assistant.talk.page else {
            return;
        };
        match pages::notes(ui, &theme, area, page) {
            None => return,
            Some(NotesAction::UseHis) => {
                page.use_his();
                ui.ctx().request_repaint();
                return;
            }
            Some(NotesAction::Save) => {}
        }
        self.save_notes();
        ui.ctx().request_repaint();
    }

    pub(super) fn report_page(&mut self, ui: &mut Ui, area: Rect) {
        if self.page_back(ui, area) {
            self.close_screen();
            return;
        }
        self.say_report();
        let state = &self.assistant.state;
        let Some(report) = state.report() else {
            return;
        };
        match pages::report(ui, &self.theme, area, report, state.utc_offset_ms()) {
            Some(ReportAction::Seen) => {
                let ended_ms = report.ended_ms;
                self.assistant.state.seen_report();
                self.his_call(SessionCall::AssistantReportSeen { ended_ms });
            }
            Some(ReportAction::Open(session)) => self.show_work_of(session),
            None => return,
        }
        ui.ctx().request_repaint();
    }

    pub(super) fn alone_strip(&mut self, ui: &mut Ui, room: Rect) {
        let state = &self.assistant.state;
        let Some(alone) = state.alone() else {
            return;
        };
        let text = pages::alone_text(alone, state.utc_offset_ms());
        if pages::strip(ui, &self.theme, room, &text) {
            self.work_alone(false);
            ui.ctx().request_repaint();
        }
    }
}
