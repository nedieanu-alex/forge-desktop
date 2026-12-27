use super::*;
use crate::composer;

const KNOWN_PROJECTS_SHOWN: usize = 6;
const KNOWN_PROJECTS_WIDTH: f32 = 420.0;

impl Shell {
    pub(super) fn known_projects(&self, ui: &mut Ui, side: egui::Align) -> Option<PathBuf> {
        let mut known: Vec<&forge_core::Project> = self.state.recent_projects.iter().collect();
        if known.is_empty() {
            return None;
        }
        let activity = &self.state.activity;
        known.sort_by_key(|project| {
            let row = activity.row(project.id);
            std::cmp::Reverse((
                row.is_some_and(|row| row.needs_you > 0),
                row.is_some_and(|row| row.running > 0),
                row.and_then(|row| row.last_end_ms),
                project.id.0,
            ))
        });
        let theme = &self.theme;
        let c = theme.colors;
        let mut picked = None;
        ui.add_space(theme.space.s22);
        ui.vertical_centered(|ui| {
            ui.set_max_width(KNOWN_PROJECTS_WIDTH.min(ui.available_width() - theme.space.s22));
            ui.label(
                RichText::new(copy::KNOWN_PROJECTS)
                    .font(font_regular(theme.text.small))
                    .color(c.text_muted),
            );
            ui.add_space(theme.space.s6);
            for project in known.into_iter().take(KNOWN_PROJECTS_SHOWN) {
                let badge = activity.badge(project.id);
                let height = theme.sizes.button + theme.space.s14;
                let (rect, response) = ui.allocate_exact_size(
                    egui::vec2(ui.available_width(), height),
                    egui::Sense::click(),
                );
                let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
                crate::drive::AgentControl::button(
                    format!("empty.project:{}", project.id.0),
                    badge.label(&project.name),
                )
                .protected()
                .attach(ui, &response);
                if response.hovered() || response.has_focus() {
                    ui.painter().rect_filled(rect, theme.radii.r9, c.surface_2);
                }
                let inner = rect.shrink2(egui::vec2(theme.space.s12, theme.space.s6));
                let word = badge.word();
                let word_width = if word.is_empty() {
                    0.0
                } else {
                    ui.painter()
                        .text(
                            egui::pos2(inner.right(), inner.top()),
                            egui::Align2::RIGHT_TOP,
                            word,
                            font_regular(theme.text.meta),
                            badge.color(&c).unwrap_or(c.text_muted),
                        )
                        .width()
                        + theme.space.s8
                };
                let word_width = if side == egui::Align::Center {
                    2.0 * word_width
                } else {
                    word_width
                };
                let lines = [
                    (
                        project.name.clone(),
                        font_medium(theme.text.dense),
                        c.text,
                        egui::Align::Min,
                        inner.top(),
                        inner.width() - word_width,
                    ),
                    (
                        project.root.display().to_string(),
                        font_regular(theme.text.meta),
                        c.text_muted,
                        egui::Align::Max,
                        inner.bottom(),
                        inner.width(),
                    ),
                ];
                for (text, font, color, align, y, width) in lines {
                    let mut job = egui::text::LayoutJob::simple_singleline(text, font, color);
                    job.wrap = egui::text::TextWrapping::truncate_at_width(width);
                    let galley = ui.painter().layout_job(job);
                    let x = match side {
                        egui::Align::Center => inner.center().x,
                        _ => inner.left(),
                    };
                    let at = egui::Align2([side, align]);
                    let at = at.anchor_size(egui::pos2(x, y), galley.size());
                    ui.painter().galley(at.min, galley, color);
                }
                if response.clicked() {
                    picked = Some(project.root.clone());
                }
            }
        });
        picked
    }

    /// Width the session title may take in the header: what is left of the row after the
    /// indent, the engine or pair chips and the checkpoint group on the right.
    fn header_title_room(
        &self,
        ui: &Ui,
        row: &forge_core::agent::SessionRow,
        width: f32,
        worktree_chip: bool,
        checkpoint_text: bool,
    ) -> f32 {
        let text_width = |text: &str, font: egui::FontId| {
            ui.painter()
                .layout_no_wrap(text.to_owned(), font, self.theme.colors.text)
                .size()
                .x
        };
        let gap = ui.spacing().item_spacing.x;
        let chip_font = font_regular(self.theme.text.chip);
        let meta_font = font_regular(self.theme.text.meta);
        let chip_width = |text: &str| text_width(text, chip_font.clone()) + 16.0 + 2.0 + gap;
        let mut taken = 18.0 + 18.0 + gap;
        if row.settings.pair.is_none() {
            taken += chip_width(&crate::composer::engine_chip_label(
                &row.settings,
                &self.state.engines,
                &self.state.pairs,
            ));
        } else if let Some(pair) = row
            .settings
            .pair
            .as_ref()
            .and_then(forge_core::hydra::builtin_recipe)
        {
            taken += chip_width(&pair.label);
            if worktree_chip {
                taken += chip_width("own worktree");
            }
        }
        if let Some(checkpoint) = row.checkpoint {
            taken += text_width("Rewind", meta_font.clone()) + 2.0 * ui.spacing().button_padding.x;
            if checkpoint_text {
                taken += gap + text_width(&format!("Checkpoint {checkpoint}"), meta_font);
            }
        } else if self.state.no_checkpoints && checkpoint_text {
            taken += text_width("No checkpoints — not a git repository", meta_font);
        }
        width - taken
    }

    pub(super) fn center_panel(&mut self, ui: &mut Ui) {
        if self.route == Route::Assistant {
            self.assistant_screen(ui);
            return;
        }
        if self.route != Route::Main {
            self.route_screen(ui);
            return;
        }

        if self.app == AppKind::Seo {
            self.seo_screen(ui);
            return;
        }

        if self.app == AppKind::Automations {
            self.automations_screen(ui);
            return;
        }

        if self.browser.is_some() {
            self.browser_center(ui);
            return;
        }

        self.agentic_center(ui);
    }

    pub(super) fn browser_center(&mut self, ui: &mut Ui) {
        let theme = self.theme;
        let project_open = self.sample_mode || self.state.project.is_some();
        let output = browser_output(
            ui,
            &theme,
            &mut self.browser,
            project_open,
            self.native_covered,
            self.native_problem.as_ref(),
            (&mut self.browser_drawers, self.mode),
        );
        self.apply_browser_output(output);
    }

    pub(super) fn agentic_center(&mut self, ui: &mut Ui) {
        let c = self.theme.colors;
        if self.state.project.is_none() {
            if empty_state(
                ui,
                &self.theme,
                copy::EMPTY_CODE,
                "Sessions live in a project.",
                Some(copy::MENU_OPEN_FOLDER),
            ) {
                self.open_folder_clicked = true;
            }
            if let Some(root) = self.known_projects(ui, egui::Align::Min) {
                self.open_project(root);
            }
            return;
        }
        if self.state.project.is_some()
            && !self.state.engines.is_empty()
            && !self.state.any_engine_installed()
        {
            empty_state(
                ui,
                &self.theme,
                "No agent CLI found.",
                "Install Claude Code, Codex, opencode or Cursor, then reopen Forge.",
                None,
            );
            return;
        }
        let Some(session_id) = self.state.selected else {
            self.draft_center(ui);
            return;
        };
        if let Focus::Head(head) = self.state.focus_of(session_id) {
            self.head_center(ui, session_id, head);
            return;
        }

        // Header: title · engine/model chip · checkpoint rewind right.
        let row = self
            .state
            .sessions
            .iter()
            .find(|row| row.session.id == session_id)
            .cloned();
        let area = ui.max_rect();
        if let Some(row) = &row {
            ui.add_space(self.theme.space.s10);
            let row_height = self.theme.title_row();
            let header_rect = egui::Rect::from_min_max(
                ui.cursor().min,
                egui::pos2(area.right(), ui.cursor().top() + row_height),
            );
            let mut header_ui = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(header_rect)
                    .layout(egui::Layout::left_to_right(egui::Align::Center)),
            );
            header_ui.set_min_height(row_height);
            header_ui.shrink_clip_rect(header_rect);
            let header_width = header_rect.width();
            let room = |worktree: bool, text: bool| {
                self.header_title_room(&header_ui, row, header_width, worktree, text)
            };
            let worktree_chip = room(true, true) >= 120.0;
            let checkpoint_text = room(worktree_chip, true) >= 48.0;
            let title_room = room(worktree_chip, checkpoint_text).max(48.0);
            header_ui.scope(|ui| {
                ui.add_space(18.0);
                ui.scope(|ui| {
                    ui.set_max_width(title_room);
                    ui.add(
                        egui::Label::new(
                            RichText::new(&row.session.title)
                                .font(font_semibold(theme_text(self, 14.0)))
                                .color(c.text),
                        )
                        .truncate(),
                    );
                });
                // Canvas: a pair session shows the pair chips only; a solo one its engine.
                if row.settings.pair.is_none() {
                    let chip = crate::composer::engine_chip_label(
                        &row.settings,
                        &self.state.engines,
                        &self.state.pairs,
                    );
                    Frame::new()
                        .fill(c.surface)
                        .stroke(Stroke::new(1.0, c.border_strong))
                        .corner_radius(CornerRadius::same(self.theme.radii.r6))
                        .inner_margin(Margin::symmetric(8, 2))
                        .show(ui, |ui| {
                            ui.label(
                                RichText::new(chip)
                                    .font(font_regular(self.theme.text.chip))
                                    .color(c.text_2),
                            );
                        });
                }
                if let Some(pair) = row
                    .settings
                    .pair
                    .as_ref()
                    .and_then(forge_core::hydra::builtin_recipe)
                {
                    let labels = [pair.label.clone(), "own worktree".to_owned()];
                    for text in labels.into_iter().take(if worktree_chip { 2 } else { 1 }) {
                        Frame::new()
                            .fill(c.surface)
                            .stroke(Stroke::new(1.0, c.border_strong))
                            .corner_radius(CornerRadius::same(self.theme.radii.r6))
                            .inner_margin(Margin::symmetric(8, 2))
                            .show(ui, |ui| {
                                ui.label(
                                    RichText::new(text)
                                        .font(font_regular(self.theme.text.chip))
                                        .color(c.text_2),
                                );
                            });
                    }
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.add_space(18.0);
                    if let Some(checkpoint) = row.checkpoint {
                        let rewind = ui.add(
                            egui::Button::new(
                                RichText::new("Rewind")
                                    .font(font_regular(self.theme.text.meta))
                                    .color(c.text_muted),
                            )
                            .fill(Color32::TRANSPARENT)
                            .stroke(Stroke::NONE),
                        );
                        crate::drive::AgentControl::button(
                            format!("session.header.rewind:{checkpoint}"),
                            "Rewind",
                        )
                        .attach(ui, &rewind);
                        if rewind.clicked() {
                            self.state.rewind_dialog = Some((session_id, checkpoint));
                        }
                        if checkpoint_text {
                            ui.label(
                                RichText::new(format!("Checkpoint {checkpoint}"))
                                    .font(font_regular(self.theme.text.meta))
                                    .color(c.text_muted),
                            );
                        } else {
                            rewind
                                .clone()
                                .on_hover_text(format!("Checkpoint {checkpoint}"));
                        }
                    } else if self.state.no_checkpoints && checkpoint_text {
                        ui.label(
                            RichText::new("No checkpoints — not a git repository")
                                .font(font_regular(self.theme.text.meta))
                                .color(c.text_disabled),
                        );
                    }
                });
            });
            ui.advance_cursor_after_rect(header_ui.min_rect());
            ui.add_space(4.0);
        }

        // A head diff replaces the centre pane while open. It is read-only and closes back
        // to the transcript; the head card remains visible in the right panel. It belongs to
        // the session whose head it shows, so selecting another session closes it.
        let diff_is_foreign = self.state.diff_view.as_ref().is_some_and(|view| {
            self.state
                .heads
                .get(&session_id)
                .and_then(|model| model.head(view.head()))
                .is_none()
        });
        if diff_is_foreign {
            self.state.diff_view = None;
        }
        if self.state.diff_view.is_some() {
            let rect = egui::Rect::from_min_max(ui.cursor().min, ui.max_rect().max);
            let mut diff_ui =
                ui.new_child(egui::UiBuilder::new().max_rect(rect).layout(*ui.layout()));
            let mut close = false;
            if let Some(view) = self.state.diff_view.as_mut() {
                close = show_diff_view(&mut diff_ui, &self.theme, view);
            }
            if close {
                self.state.diff_view = None;
            }
            return;
        }

        let reserve = self.chat_reserve(ui, session_id, row.as_ref(), area, None);
        let composer_height = reserve.height;
        let transcript_rect = egui::Rect::from_min_max(
            ui.cursor().min,
            egui::pos2(area.right(), area.bottom() - composer_height),
        );
        let mut transcript_ui = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(transcript_rect)
                .layout(*ui.layout())
                .ui_stack_info(crate::kit::stack_fill(c.panel)),
        );
        let mut approve = None;
        let mut rewind_request = None;
        let mut reveal_request = None;
        let mut resend = Vec::new();
        let project_root = self
            .state
            .project
            .as_ref()
            .map(|project| project.root.clone());
        self.state.ui_for(session_id);
        let heads_env = self.state.heads.get(&session_id).map(|heads| HeadsEnv {
            lead: session_id,
            heads,
            now: now_ms(),
        });
        let mut focus_requests = Vec::new();
        let mut lesson_calls = Vec::new();
        let mut skill_asks = Vec::new();
        if let Some(session_ui) = self.state.session_ui.get_mut(&session_id) {
            session_ui.model.set_project_root(project_root.as_deref());
            if session_ui.model.blocks().is_empty() {
                let rect = transcript_ui.max_rect();
                transcript_ui.painter().text(
                    rect.center(),
                    egui::Align2::CENTER_CENTER,
                    "What should we work on?",
                    font_regular(self.theme.text.page_title),
                    c.text_muted,
                );
            } else {
                let out = show_transcript_with(
                    &mut transcript_ui,
                    &mut session_ui.model,
                    &mut session_ui.list,
                    &self.theme,
                    heads_env.as_ref(),
                );
                for action in out.actions {
                    match action {
                        TranscriptAction::Rewind { checkpoint } => {
                            rewind_request = Some(checkpoint);
                        }
                        TranscriptAction::ApprovePlan { turn } => approve = Some(turn),
                        TranscriptAction::OpenFile { path, line } => {
                            reveal_request =
                                Some(crate::agent::state::RevealRequest { path, line });
                        }
                        again @ (TranscriptAction::Retry { .. }
                        | TranscriptAction::EditResend { .. }) => resend.push(again),
                        TranscriptAction::FocusHead { head } => {
                            focus_requests.push(HeadsAction::Focus {
                                lead: session_id,
                                head: Some(head),
                            });
                        }
                        TranscriptAction::Lesson(call) => lesson_calls.push(call),
                        TranscriptAction::TurnOnSkills(gaps) => skill_asks.push(gaps),
                    }
                }
            }
        }
        self.apply_heads_actions(focus_requests);
        self.state.lesson_calls.extend(lesson_calls);
        self.state.skill_calls.asks.extend(skill_asks);
        for action in resend {
            self.resend_action(session_id, action);
        }
        if let Some(request) = reveal_request {
            self.show_code_app();
            self.show_ide_for_person();
            self.state.pending_reveal = Some(request);
        }
        if let Some(checkpoint) = rewind_request {
            self.state.rewind_dialog = Some((session_id, checkpoint));
        }
        if let Some(turn) = approve {
            self.pending_approve = Some((session_id, turn));
        }
        self.chat_composer(ui, session_id, row, area, reserve, composer::Host::Chat);
    }

    pub(super) fn chat_reserve(
        &mut self,
        ui: &Ui,
        session_id: SessionId,
        row: Option<&forge_core::agent::SessionRow>,
        area: egui::Rect,
        cards: Option<f32>,
    ) -> crate::composer::place::Reserve {
        self.state.approvals.prepare(
            Some(session_id),
            row.map_or("", |row| row.session.title.as_str()),
        );
        self.state.approvals.limit_to(area.height(), cards);
        let room = cards.unwrap_or(area.height() - crate::composer::place::BASE_ESTIMATE)
            - self.state.approvals.height(&self.theme);
        if let Some(question) = self
            .state
            .session_ui
            .get_mut(&session_id)
            .and_then(|session_ui| session_ui.question.as_mut())
        {
            question.room = room;
        }
        let attach_extra = self
            .state
            .session_ui
            .get(&session_id)
            .map_or(0.0, |session_ui| {
                crate::composer::extra_height(
                    ui,
                    &self.theme,
                    &row.map(|row| row.settings.clone()).unwrap_or_default(),
                    &self.state.pairs,
                    session_ui,
                    area.width(),
                )
            });
        let strip_height = crate::composer::lead_strip::height(
            &self.theme,
            self.state.heads.get(&session_id),
            false,
        );
        let estimate = crate::composer::place::BASE_ESTIMATE
            + self.state.approvals.height(&self.theme)
            + attach_extra
            + strip_height;
        crate::composer::place::reserve(ui.ctx(), "agentic", session_id, estimate)
    }

    pub(super) fn chat_composer(
        &mut self,
        ui: &mut Ui,
        session_id: SessionId,
        row: Option<forge_core::agent::SessionRow>,
        area: egui::Rect,
        reserve: crate::composer::place::Reserve,
        host: composer::Host,
    ) {
        let composer_height = reserve.height;
        let composer_rect = crate::composer::place::inset(
            &self.theme,
            egui::Rect::from_min_max(
                egui::pos2(area.left(), area.bottom() - composer_height),
                area.max,
            ),
        );
        let mut composer_ui = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(composer_rect)
                .layout(*ui.layout()),
        );
        let strip_actions = crate::composer::lead_strip::show_lead_strip(
            &mut composer_ui,
            &self.theme,
            &self.state,
            session_id,
            false,
        );
        self.apply_heads_actions(strip_actions);
        let row = row.unwrap_or_else(|| {
            let now = now_ms();
            forge_core::agent::SessionRow {
                session: forge_core::Session {
                    id: session_id,
                    project: forge_core::ProjectId(0),
                    title: String::new(),
                    created_at_ms: now,
                },
                status: SessionStatus::Idle,
                last_active_ms: now,
                checkpoint: None,
                settings: forge_core::agent::SessionSettings::default(),
            }
        });
        let focus = self.state.focus_composer;
        self.state.focus_composer = false;
        let engines = self.state.engines.clone();
        let any_installed = self.state.any_engine_installed() || engines.is_empty();
        let heads = self.state.heads.get(&session_id).cloned();
        let output;
        let model_updates = self.state.model_updates;
        let lists = self.state.agent_lists.clone();
        let state = &mut self.state;
        {
            let session_ui = state.session_ui.entry(session_id).or_default();
            output = composer::show_composer_hinted(
                &mut composer_ui,
                host,
                &self.theme,
                &row,
                session_ui,
                &engines,
                model_updates,
                &lists,
                &state.pairs,
                any_installed,
                focus,
                heads.as_ref(),
                Some(&mut state.approvals),
            );
        }
        crate::composer::place::settle(
            ui.ctx(),
            &self.theme,
            "agentic",
            session_id,
            &composer_ui,
            composer_rect.top(),
            reserve,
        );
        crate::composer::place::record(ui.ctx(), "agentic", area, output.frame);
        self.apply_composer_output(session_id, output);
    }
}

pub(super) fn browser_output(
    ui: &mut Ui,
    theme: &Theme,
    browser: &mut Option<BrowserPane>,
    project_open: bool,
    native_covered: bool,
    native_problem: Option<&String>,
    (drawers, layout): (&mut [BrowserDrawers; 2], LayoutMode),
) -> BrowserOutput {
    match browser.as_mut() {
        Some(pane) => {
            let slot = usize::from(layout == LayoutMode::Ide);
            pane.project_open = project_open;
            pane.native_covered = native_covered;
            pane.native_problem = native_problem.cloned();
            pane.drawers = drawers[slot];
            let out = show_browser(ui, theme, pane);
            drawers[slot] = pane.drawers;
            out
        }
        None => BrowserOutput::default(),
    }
}
