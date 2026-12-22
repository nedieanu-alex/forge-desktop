use egui::UiBuilder;
use forge_core::hydra::HeadId;

use super::*;
use crate::agent::state::Focus;
use crate::ide::head_page::PageTab;
use crate::ide::right::RightTab;

impl Shell {
    pub(super) fn focus_head(&mut self, lead: SessionId, head: Option<HeadId>) -> bool {
        if let Some(head) = head
            && self.mode == LayoutMode::Ide
        {
            return self.open_head_tab(lead, head, PageTab::Conversation);
        }
        let focus = head.map_or(Focus::Lead, Focus::Head);
        if !self.state.set_focus(lead, focus) {
            return false;
        }
        if self.state.selected != Some(lead) {
            self.state.selected = Some(lead);
            self.route = Route::Main;
        }
        if head.is_some() && self.mode == LayoutMode::Agentic {
            self.hide_browser();
        }
        true
    }

    pub(super) fn open_head_tab(&mut self, lead: SessionId, head: HeadId, on: PageTab) -> bool {
        let known = self
            .state
            .heads
            .get(&lead)
            .is_some_and(|model| model.head(head).is_some());
        if !known {
            return false;
        }
        self.state.selected = Some(lead);
        self.route = Route::Main;
        self.show_code_app();
        self.ide.open_head_page(&mut self.state, head, on);
        true
    }

    pub(super) fn merge_head(&mut self, lead: SessionId, head: HeadId) {
        let Some(port) = &mut self.port else {
            return;
        };
        let command = port.head_call(lead, forge_core::hydra::HeadCall::Merge { head });
        self.state.track_command(command, lead);
        if let Some(page) = self.state.head_pages.get_mut(&head) {
            page.merge_command = Some(command);
            page.merge_note = None;
        }
    }

    pub(super) fn head_center(&mut self, ui: &mut Ui, lead: SessionId, head: HeadId) {
        let theme = self.theme;
        let area = ui.max_rect();
        let mut head_ui = ui.new_child(UiBuilder::new().max_rect(area).layout(*ui.layout()));
        let output =
            crate::head_view::show_head_view(&mut head_ui, &theme, &mut self.state, lead, head);
        self.apply_heads_actions(output.actions);
        if let Some(request) = output.reveal {
            self.show_code_app();
            self.show_ide_for_person();
            self.state.pending_reveal = Some(request);
        }
    }

    #[doc(hidden)]
    pub fn focus_head_for_test(&mut self, lead: SessionId, head: Option<HeadId>) {
        self.focus_head(lead, head);
    }

    #[doc(hidden)]
    pub fn set_right_tab_for_test(&mut self, tab: RightTab) {
        self.ide.right_tab = tab;
    }
}
