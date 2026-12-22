use std::path::PathBuf;

use forge_core::ipc_evidence::{
    CapturePart, EvidenceCall, EvidenceReply, FindingStatus, InstallTool, ItemRef,
};
use forge_core::surface::evidence::EVIDENCE_FINDING_STATUS;
use forge_core::surface::planner::PLANNER_TASK_CREATE;
use forge_core::{ProjectId, SessionId};

use super::{
    Do, ERROR_CAP, EvidenceState, FindingForm, ITEM_CAP, InstallForm, ItemView, LocateForm,
    Pending, PlanView, StatusMenu, cap, investigate_brief, refusal_text,
};
use crate::agent::{AgentPort, PortCommandId, PortOutcome};
use crate::settings::Cx;
use crate::shell::{Goto, Toast, ToastTone, ToastUndo};

pub const TOOL_KEYS: [(&str, &str); 6] = [
    (forge_core::settings::EVIDENCE_TOOL_NODE, "Node"),
    (forge_core::settings::EVIDENCE_TOOL_GHIDRA, "Ghidra"),
    (forge_core::settings::EVIDENCE_TOOL_JDK, "JDK"),
    (forge_core::settings::EVIDENCE_TOOL_APKTOOL, "apktool"),
    (forge_core::settings::EVIDENCE_TOOL_JADX, "jadx"),
    (forge_core::settings::EVIDENCE_TOOL_ADB, "adb"),
];

const MISMATCH: &str = "the daemon answered with something else";

fn reply_of(result: &Result<PortOutcome, String>) -> Result<EvidenceReply, String> {
    match result {
        Ok(PortOutcome::Evidence { reply, .. }) => match reply {
            EvidenceReply::Refused(refusal) => Err(refusal_text(refusal)),
            other => Ok(other.clone()),
        },
        Ok(_) => Err(MISMATCH.to_owned()),
        Err(message) => Err(message.clone()),
    }
}

impl EvidenceState {
    pub(super) fn apply(&mut self, id: PortCommandId, result: &Result<PortOutcome, String>) {
        let Some(at) = self.pending.iter().position(|(cmd, _)| *cmd == id) else {
            return;
        };
        let (_, kind) = self.pending.remove(at);
        match kind {
            Pending::Card => self.card_settled(result),
            Pending::Locate(key) => self.locate_settled(key, result),
            other => match reply_of(result) {
                Ok(reply) => self.succeeded(other, reply),
                Err(message) => self.failed(other, message),
            },
        }
    }

    fn card_settled(&mut self, result: &Result<PortOutcome, String>) {
        match result {
            Ok(PortOutcome::Acted { .. }) => {
                self.beside.remove("run");
                self.toast(
                    ToastTone::Changed,
                    "Investigation started",
                    "An agent session is on it. Open the session to follow along.",
                );
            }
            Ok(_) => self.beside_toast("run", "Could not start the run", MISMATCH.to_owned()),
            Err(message) => self.beside_toast("run", "Could not start the run", message.clone()),
        }
    }

    fn locate_settled(&mut self, key: &'static str, result: &Result<PortOutcome, String>) {
        match result {
            Ok(PortOutcome::Acted { .. }) => {
                self.beside.remove("locate");
                self.toast(ToastTone::Changed, "Tool located", key);
                self.mark_ready_dirty(true);
            }
            Ok(_) => {
                self.beside
                    .insert("locate".to_owned(), cap(MISMATCH, ERROR_CAP));
            }
            Err(message) => {
                self.beside
                    .insert("locate".to_owned(), cap(message, ERROR_CAP));
            }
        }
    }

    fn beside_toast(&mut self, key: &str, title: &str, message: String) {
        self.beside.insert(key.to_owned(), cap(&message, ERROR_CAP));
        self.toast(ToastTone::Refused, title, cap(&message, ERROR_CAP));
    }

    fn failed(&mut self, kind: Pending, message: String) {
        let message = cap(&message, ERROR_CAP);
        match kind {
            Pending::List | Pending::Show(_) => self.error = Some(message),
            Pending::Readiness => self.readiness_error = Some(message),
            Pending::Create { .. } => {
                self.beside.insert("create".to_owned(), message);
            }
            Pending::Status(finding) | Pending::Export(finding) => {
                self.beside
                    .insert(format!("finding:{}", finding.0), message);
                self.mark_view_dirty();
            }
            Pending::Note => {
                self.beside.insert("note".to_owned(), message);
            }
            Pending::FindingAdd => {
                self.beside.insert("form".to_owned(), message);
            }
            Pending::Brief => {
                self.beside.insert("build".to_owned(), message);
            }
            Pending::Delete(_) => {
                self.beside.insert("delete".to_owned(), message);
            }
            Pending::Install => {
                if let Some(form) = &mut self.install {
                    form.installing = false;
                    form.error = Some(message);
                }
            }
            Pending::Item(..) => {
                if let Some(item) = &mut self.item {
                    item.loading = false;
                    item.error = Some(message);
                }
            }
            Pending::Card | Pending::Locate(_) => {}
        }
    }

    fn succeeded(&mut self, kind: Pending, reply: EvidenceReply) {
        match (kind, reply) {
            (Pending::List, EvidenceReply::Investigations(rows)) => self.take_list(rows),
            (Pending::Show(id), EvidenceReply::Investigation(view)) => {
                if self.open == Some(id) {
                    self.take_view(*view);
                }
            }
            (Pending::Readiness, EvidenceReply::Readiness(view)) => {
                self.readiness = Some(view);
                self.readiness_error = None;
            }
            (Pending::Create { .. }, EvidenceReply::Created(row)) => {
                self.created(row);
            }
            (Pending::Status(_), EvidenceReply::Moved { finding, from, to }) => {
                self.menu = None;
                self.beside.remove(&format!("finding:{}", finding.0));
                self.mark_view_dirty();
                self.mark_list_dirty();
                self.set_notice(Toast {
                    tone: ToastTone::Changed,
                    title: format!("Finding {} moved", finding.0),
                    sub: format!("{from} \u{2192} {to}"),
                    undo: Some(ToastUndo {
                        action: EVIDENCE_FINDING_STATUS.to_owned(),
                        input: serde_json::json!({
                            "finding": finding.0,
                            "status": from.as_str(),
                            "reason": "undo",
                        }),
                    }),
                });
            }
            (Pending::Note, EvidenceReply::Noted { .. }) => {
                self.note_input.clear();
                self.beside.remove("note");
                self.mark_view_dirty();
                self.mark_list_dirty();
            }
            (Pending::FindingAdd, EvidenceReply::Filed(_)) => {
                self.form = None;
                self.beside.remove("form");
                self.mark_view_dirty();
                self.mark_list_dirty();
            }
            (Pending::Export(finding), EvidenceReply::Exported { path }) => {
                self.beside.remove(&format!("finding:{}", finding.0));
                self.toast(
                    ToastTone::Changed,
                    "Finding exported",
                    cap(&path, ERROR_CAP),
                );
            }
            (Pending::Brief, EvidenceReply::BriefBuilt { card, chars }) => {
                self.checked.clear();
                self.beside.remove("build");
                self.toast(
                    ToastTone::Changed,
                    "Brief built",
                    format!(
                        "{chars} characters in a new Planner card (session #{})",
                        card.0
                    ),
                );
            }
            (Pending::Delete(id), EvidenceReply::Deleted { files, .. }) => {
                self.confirm_delete = None;
                self.beside.remove("delete");
                self.investigations.retain(|row| row.id != id);
                if self.open == Some(id) {
                    self.open = self.investigations.first().map(|row| row.id);
                    self.view = None;
                    self.item = None;
                    self.checked.clear();
                    self.mark_view_dirty();
                }
                self.mark_list_dirty();
                self.toast(
                    ToastTone::Changed,
                    "Investigation deleted",
                    format!("{files} files removed"),
                );
            }
            (
                Pending::Install,
                EvidenceReply::Installed {
                    tool,
                    version,
                    path,
                    ..
                },
            ) => {
                self.install = None;
                self.toast(
                    ToastTone::Changed,
                    &format!("{} installed", tool_name(tool)),
                    format!("{version} in {}", path.display()),
                );
                self.mark_ready_dirty(true);
            }
            (
                Pending::Install,
                EvidenceReply::InstallPlan {
                    version,
                    url,
                    size,
                    dest,
                    ..
                },
            ) => {
                if let Some(form) = &mut self.install {
                    form.installing = false;
                    form.error = None;
                    form.plan = Some(PlanView {
                        version,
                        url,
                        size,
                        dest,
                    });
                }
            }
            (Pending::Item(item, part, append), EvidenceReply::Item(page)) => {
                if let Some(view) = &mut self.item
                    && view.item == item
                    && view.part == part
                {
                    view.loading = false;
                    view.error = None;
                    let mut text = if append {
                        std::mem::take(&mut view.text)
                    } else {
                        String::new()
                    };
                    text.push_str(&page.text);
                    view.text = cap_bytes(text, ITEM_CAP);
                    view.more = page.more.filter(|_| view.text.len() < ITEM_CAP);
                }
            }
            (kind, _) => self.failed(kind, MISMATCH.to_owned()),
        }
    }

    fn take_list(&mut self, rows: Vec<forge_core::ipc_evidence::InvestigationRow>) {
        self.loaded = true;
        self.error = None;
        self.investigations = rows;
        let keep = self
            .open
            .filter(|open| self.investigations.iter().any(|row| row.id == *open));
        if keep.is_none() {
            self.open = self.investigations.first().map(|row| row.id);
            self.view = None;
            self.mark_view_dirty();
        }
    }

    fn take_view(&mut self, view: forge_core::ipc_evidence::InvestigationView) {
        self.error = None;
        let live: std::collections::HashSet<_> =
            view.findings.iter().map(|finding| finding.id).collect();
        self.checked.retain(|id| live.contains(id));
        if let Some(menu) = &self.menu
            && !live.contains(&menu.finding)
        {
            self.menu = None;
        }
        self.view = Some(view);
    }

    fn created(&mut self, row: forge_core::ipc_evidence::InvestigationRow) {
        self.beside.remove("create");
        self.target.clear();
        self.investigations.retain(|have| have.id != row.id);
        self.investigations.insert(0, row.clone());
        self.open = Some(row.id);
        self.view = None;
        self.checked.clear();
        self.item = None;
        self.mark_view_dirty();
        self.mark_list_dirty();
        self.pending_card = Some(row);
    }

    pub(super) fn run(&mut self, port: &mut dyn AgentPort, cx: &mut Cx<'_>, action: Do) {
        let Some(project) = cx.project else {
            return;
        };
        match action {
            Do::Select(id) => self.select(id),
            Do::FocusTarget => self.focus_target = true,
            Do::CreateAndRun => {
                let target = self.target.trim().to_owned();
                if !target.is_empty()
                    && !self.waiting(|kind| matches!(kind, Pending::Create { .. }))
                {
                    self.beside.remove("create");
                    self.issue(
                        port,
                        EvidenceCall::Create {
                            project,
                            target,
                            name: None,
                        },
                        Pending::Create { run: true },
                    );
                }
            }
            Do::RunAgain => {
                if let Some(row) = self.current().cloned() {
                    self.start_card(port, cx, project, &row);
                }
            }
            Do::OpenSession(session) => *cx.goto = Some(Goto::Session(session)),
            Do::Tab(tab) => self.tab = tab,
            Do::Check(finding) => {
                if !self.checked.remove(&finding) {
                    self.checked.insert(finding);
                }
            }
            Do::OpenMenu(finding) => self.toggle_menu(finding),
            Do::CloseMenu => self.menu = None,
            Do::StartDismiss => {
                if let Some(menu) = &mut self.menu {
                    menu.dismissing = true;
                }
            }
            Do::Move(finding, to) => self.move_finding(port, project, finding, to),
            Do::Export(finding) => self.issue(
                port,
                EvidenceCall::FindingExport { project, finding },
                Pending::Export(finding),
            ),
            Do::BuildSelected => {
                let findings = self.selected_findings();
                if self.waiting(|kind| matches!(kind, Pending::Brief)) {
                    return;
                }
                if let (Some(investigation), false) = (self.open, findings.is_empty()) {
                    self.issue(
                        port,
                        EvidenceCall::BriefBuild {
                            project,
                            investigation,
                            findings,
                            start: false,
                        },
                        Pending::Brief,
                    );
                }
            }
            Do::NoteAdd => {
                let text = self.note_input.trim().to_owned();
                if self.waiting(|kind| matches!(kind, Pending::Note)) {
                    return;
                }
                if let (Some(investigation), false) = (self.open, text.is_empty()) {
                    self.issue(
                        port,
                        EvidenceCall::NoteAdd {
                            project,
                            investigation,
                            text,
                        },
                        Pending::Note,
                    );
                }
            }
            Do::NewFindingOpen => self.form = Some(FindingForm::default()),
            Do::NewFindingCancel => {
                self.form = None;
                self.beside.remove("form");
            }
            Do::FileFinding => self.file_finding(port, project),
            Do::OpenItem(item) => {
                self.tab = super::Tab::Captures;
                self.open_item(port, project, item, CapturePart::Summary);
            }
            Do::Part(part) => {
                if let Some(item) = self.item.as_ref().map(|view| view.item) {
                    self.open_item(port, project, item, part);
                }
            }
            Do::MoreItem => self.more_item(port, project),
            Do::CloseItem => self.item = None,
            Do::DeleteAsk => self.confirm_delete = self.open,
            Do::DeleteCancel => {
                self.confirm_delete = None;
                self.beside.remove("delete");
            }
            Do::DeleteConfirm => {
                if let Some(investigation) = self.confirm_delete
                    && !self.waiting(|kind| matches!(kind, Pending::Delete(_)))
                {
                    self.issue(
                        port,
                        EvidenceCall::Delete {
                            project,
                            investigation,
                        },
                        Pending::Delete(investigation),
                    );
                }
            }
            Do::CheckReady => self.mark_ready_dirty(true),
            Do::InstallOpen => {
                self.install = Some(InstallForm {
                    tool: self.missing_install().unwrap_or(InstallTool::Rea),
                    dest: String::new(),
                    c_confirmed: false,
                    plan: None,
                    installing: false,
                    error: None,
                    focused: false,
                });
            }
            Do::InstallTool(tool) => {
                if let Some(form) = &mut self.install {
                    form.tool = tool;
                    form.plan = None;
                    form.c_confirmed = false;
                    form.error = None;
                }
            }
            Do::InstallGo => self.install_go(port),
            Do::InstallCancel => {
                if self.install.as_ref().is_some_and(|form| !form.installing) {
                    self.install = None;
                }
            }
            Do::LocateOpen => {
                self.locate = LocateForm {
                    open: true,
                    paths: TOOL_KEYS
                        .iter()
                        .map(|(key, _)| (*key, String::new()))
                        .collect(),
                    focused: false,
                };
            }
            Do::LocateClose => {
                self.locate.open = false;
                self.beside.remove("locate");
            }
            Do::LocateSave(key) => {
                let text = self
                    .locate
                    .paths
                    .iter()
                    .find(|(have, _)| *have == key)
                    .map(|(_, path)| path.trim().to_owned())
                    .unwrap_or_default();
                let id = port.act(
                    "settings.set",
                    serde_json::json!({"key": key, "text": text}),
                    cx.person,
                );
                self.pending.push((id, Pending::Locate(key)));
            }
            Do::Retry => {
                self.error = None;
                self.readiness_error = None;
                self.reconnected();
            }
        }
    }

    pub(super) fn start_card(
        &mut self,
        port: &mut dyn AgentPort,
        cx: &Cx<'_>,
        project: ProjectId,
        row: &forge_core::ipc_evidence::InvestigationRow,
    ) {
        let input = serde_json::json!({
            "project": project.0,
            "title": cap(&format!("Evidence: {}", row.name), 120),
            "brief": investigate_brief(row),
            "start": true,
        });
        let id = port.act(PLANNER_TASK_CREATE, input, cx.person);
        self.pending.push((id, Pending::Card));
    }

    fn toggle_menu(&mut self, finding: forge_core::ipc_evidence::FindingId) {
        if self
            .menu
            .as_ref()
            .is_some_and(|menu| menu.finding == finding)
        {
            self.menu = None;
            return;
        }
        let from = self
            .view
            .iter()
            .flat_map(|view| view.findings.iter())
            .find(|have| have.id == finding)
            .map(|have| have.status);
        if let Some(from) = from {
            self.beside.remove(&format!("finding:{}", finding.0));
            self.menu = Some(StatusMenu {
                finding,
                from,
                dismissing: false,
                reason: String::new(),
            });
        }
    }

    fn move_finding(
        &mut self,
        port: &mut dyn AgentPort,
        project: ProjectId,
        finding: forge_core::ipc_evidence::FindingId,
        to: FindingStatus,
    ) {
        let reason = if to == FindingStatus::Dismissed {
            let reason = self
                .menu
                .as_ref()
                .map(|menu| menu.reason.trim().to_owned())
                .unwrap_or_default();
            if reason.is_empty() {
                if let Some(menu) = &mut self.menu {
                    menu.dismissing = true;
                }
                return;
            }
            Some(cap(&reason, forge_core::ipc_evidence::REASON_MAX))
        } else {
            None
        };
        self.issue(
            port,
            EvidenceCall::FindingStatus {
                project,
                finding,
                status: to,
                reason,
            },
            Pending::Status(finding),
        );
    }

    fn file_finding(&mut self, port: &mut dyn AgentPort, project: ProjectId) {
        let (Some(investigation), Some(form)) = (self.open, self.form.clone()) else {
            return;
        };
        let title = form.title.trim().to_owned();
        if title.is_empty() || self.waiting(|kind| matches!(kind, Pending::FindingAdd)) {
            return;
        }
        self.issue(
            port,
            EvidenceCall::FindingAdd {
                project,
                investigation,
                kind: form.kind,
                title,
                what: form.what.trim().to_owned(),
                cites: form.cites,
            },
            Pending::FindingAdd,
        );
    }

    fn open_item(
        &mut self,
        port: &mut dyn AgentPort,
        project: ProjectId,
        item: ItemRef,
        part: CapturePart,
    ) {
        self.item = Some(ItemView {
            item,
            part,
            text: String::new(),
            more: None,
            loading: true,
            error: None,
        });
        self.issue(
            port,
            EvidenceCall::Item {
                project,
                item,
                part,
                cursor: None,
            },
            Pending::Item(item, part, false),
        );
    }

    fn more_item(&mut self, port: &mut dyn AgentPort, project: ProjectId) {
        let Some(view) = &mut self.item else {
            return;
        };
        let (Some(cursor), false) = (view.more, view.loading) else {
            return;
        };
        view.loading = true;
        let (item, part) = (view.item, view.part);
        self.issue(
            port,
            EvidenceCall::Item {
                project,
                item,
                part,
                cursor: Some(cursor),
            },
            Pending::Item(item, part, true),
        );
    }

    fn install_go(&mut self, port: &mut dyn AgentPort) {
        let Some(form) = &mut self.install else {
            return;
        };
        let dest = form.dest.trim().to_owned();
        if dest.is_empty() || form.installing {
            return;
        }
        form.installing = true;
        form.error = None;
        let call = EvidenceCall::Install {
            tool: form.tool,
            dest: PathBuf::from(dest),
            c_confirmed: form.c_confirmed,
        };
        self.issue(port, call, Pending::Install);
    }

    pub fn session_of_open(&self) -> Option<SessionId> {
        self.current().and_then(|row| row.session)
    }
}

pub fn tool_name(tool: InstallTool) -> &'static str {
    match tool {
        InstallTool::Rea => "REA",
        InstallTool::Node => "Node",
    }
}

fn cap_bytes(text: String, max: usize) -> String {
    if text.len() <= max {
        return text;
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_owned()
}
