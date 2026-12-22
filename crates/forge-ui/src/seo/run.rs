use forge_core::ipc_seo::{
    FIX_FINDINGS_MAX, KEYWORD_MAX, KEYWORDS_PER_SITE, SeoCall, SeoRefusal, SeoReply,
};
use forge_core::surface::seo::{SEO_KEYWORD_ADD, SEO_KEYWORD_REMOVE};

use super::{
    DETAIL_CAP, Dialog, Do, ERROR_CAP, FixDone, NAME_CAP, Pending, REPORT_LINES_CAP, ROWS_CAP,
    ReportView, RunBatch, SeoState, URL_CAP, audit_label, cap, clean, host_of, refusal_text,
    tasks_text,
};
use crate::agent::{AgentPort, PortCommandId, PortOutcome};
use crate::settings::{Cx, Page};
use crate::shell::{Goto, Toast, ToastTone, ToastUndo};

const MISMATCH: &str = "the daemon answered with something else";

type Failure = (String, Option<SeoRefusal>);

fn reply_of(result: &Result<PortOutcome, String>) -> Result<SeoReply, Failure> {
    match result {
        Ok(PortOutcome::Seo { reply, .. }) => match reply {
            SeoReply::Refused(refusal) => Err((refusal_text(refusal), Some(refusal.clone()))),
            other => Ok(other.clone()),
        },
        Ok(_) => Err((MISMATCH.to_owned(), None)),
        Err(message) => Err((message.clone(), None)),
    }
}

impl SeoState {
    pub(super) fn apply(&mut self, id: PortCommandId, result: &Result<PortOutcome, String>) {
        let Some(at) = self.pending.iter().position(|(cmd, _)| *cmd == id) else {
            return;
        };
        let (_, kind) = self.pending.remove(at);
        match reply_of(result) {
            Ok(reply) => self.succeeded(kind, reply),
            Err((message, refusal)) => self.failed(kind, message, refusal),
        }
    }

    fn failed(&mut self, kind: Pending, message: String, refusal: Option<SeoRefusal>) {
        let message = cap(&message, ERROR_CAP);
        match kind {
            Pending::Sites => {
                self.beside.insert("list".to_owned(), message);
            }
            Pending::Site(_) => {
                self.beside.insert("site".to_owned(), message);
            }
            Pending::Deep(_) | Pending::DeepRun(_) | Pending::DeepCompare(_) => {
                self.beside.insert("deep".to_owned(), message);
            }
            Pending::Audit(_) => {
                if matches!(
                    refusal,
                    Some(SeoRefusal::NoAudit { .. } | SeoRefusal::NotFound { .. })
                ) {
                    self.audit = None;
                } else {
                    self.beside.insert("audit".to_owned(), message);
                }
            }
            Pending::Findings { .. } => {
                self.beside.insert("findings".to_owned(), message);
            }
            Pending::RuleFindings { .. } => {
                self.beside.insert("check".to_owned(), message);
            }
            Pending::Pages { .. } => {
                self.beside.insert("pages".to_owned(), message);
            }
            Pending::Keywords(_) => {
                self.beside.insert("keywords".to_owned(), message);
            }
            Pending::Reports(_) => {
                self.beside.insert("reports".to_owned(), message);
            }
            Pending::Report(..) => {
                if let Some(report) = &mut self.report {
                    report.loading = false;
                }
                self.beside.insert("report".to_owned(), message);
            }
            Pending::Run { batch, .. } => {
                if batch {
                    let busy = matches!(refusal, Some(SeoRefusal::Busy { .. }));
                    self.settle_batch(|run| {
                        if busy {
                            run.busy += 1;
                        } else {
                            run.failed += 1;
                        }
                    });
                } else {
                    self.toast(ToastTone::Refused, "Could not run the audit", message);
                }
            }
            Pending::KeywordAdd(_) | Pending::KeywordRemove(_) => {
                self.beside.insert("keyword".to_owned(), message.clone());
                self.toast(ToastTone::Refused, "Keyword not changed", message);
            }
            Pending::ReportBuild(_) => {
                self.beside.insert("reports".to_owned(), message.clone());
                self.toast(ToastTone::Refused, "Could not build the report", message);
            }
            Pending::Fix(_) => {
                self.beside.insert("fix".to_owned(), message.clone());
                self.toast(ToastTone::Refused, "Could not open a fix branch", message);
            }
            Pending::Export { .. } => {
                self.toast(ToastTone::Refused, "Could not read the findings", message);
            }
            Pending::SiteAdd => {
                if let Some(Dialog::Add(form)) = &mut self.dialog {
                    form.error = Some(message);
                }
            }
            Pending::SiteLink => {
                if let Some(Dialog::Link(form)) = &mut self.dialog {
                    form.error = Some(message);
                }
            }
            Pending::SiteRemove(_) => {
                self.beside.insert("remove".to_owned(), message);
            }
        }
    }

    fn settle_batch(&mut self, change: impl FnOnce(&mut RunBatch)) {
        let Some(run) = &mut self.batch else {
            return;
        };
        change(run);
        run.waiting = run.waiting.saturating_sub(1);
        if run.waiting > 0 {
            return;
        }
        let done = std::mem::take(run);
        self.batch = None;
        self.mark_list_dirty();
        if done.started == 0 && done.busy == 0 {
            self.toast(
                ToastTone::Refused,
                "No audit started",
                format!("{} sites could not be audited", done.failed),
            );
        } else if done.busy > 0 {
            self.toast(
                ToastTone::Changed,
                &format!("Started {} audits", done.started),
                format!("{} sites skipped: an audit is already running", done.busy),
            );
        } else {
            self.toast(
                ToastTone::Changed,
                &format!("Started {} audits", done.started),
                "Findings appear when each audit finishes",
            );
        }
    }

    fn succeeded(&mut self, kind: Pending, reply: SeoReply) {
        match (kind, reply) {
            (Pending::Sites, SeoReply::Sites { rows, skipped }) => self.take_sites(rows, skipped),
            (Pending::Site(id), SeoReply::Site(view)) => {
                if self.open == Some(id) {
                    self.beside.remove("site");
                    self.view = Some(*view);
                }
            }
            (Pending::Audit(id), SeoReply::Audit(view)) => {
                if self.open == Some(id) {
                    self.beside.remove("audit");
                    let before = self.audit.as_ref().map(|audit| audit.summary.id);
                    if before != Some(view.summary.id) {
                        self.forget_checks();
                    }
                    self.audit = Some(*view);
                }
            }
            (
                Pending::Findings {
                    site,
                    append,
                    severity,
                    rule,
                },
                SeoReply::Findings(page),
            ) => {
                if self.open == Some(site) && self.severity == severity && self.rule == rule {
                    self.beside.remove("findings");
                    if !append {
                        self.findings.clear();
                    }
                    self.findings.extend(page.rows);
                    self.findings.truncate(ROWS_CAP);
                    self.findings_more = page.more.filter(|_| self.findings.len() < ROWS_CAP);
                    let live: std::collections::HashSet<_> =
                        self.findings.iter().map(|finding| finding.id).collect();
                    self.checked.retain(|id| live.contains(id));
                }
            }
            (Pending::RuleFindings { site, audit, rule }, SeoReply::Findings(page)) => {
                let shown = self.audit.as_ref().map(|view| view.summary.id);
                if self.open == Some(site) && shown == Some(audit) {
                    self.rule_findings.insert(rule, page.rows);
                }
            }
            (Pending::Pages { site, append }, SeoReply::Pages(page)) => {
                if self.open == Some(site) {
                    self.beside.remove("pages");
                    if !append {
                        self.pages.clear();
                    }
                    self.pages.extend(page.rows);
                    self.pages.truncate(ROWS_CAP);
                    self.pages_total = page.total;
                    self.pages_more = page.more.filter(|_| self.pages.len() < ROWS_CAP);
                }
            }
            (Pending::Keywords(site), SeoReply::Keywords(rows)) => {
                if self.open == Some(site) {
                    self.beside.remove("keywords");
                    self.keywords = rows;
                }
            }
            (Pending::Reports(site), SeoReply::Reports(rows)) => {
                if self.open == Some(site) {
                    self.beside.remove("reports");
                    self.reports = rows;
                }
            }
            (Pending::Report(id, append), SeoReply::Report(page)) => {
                if let Some(report) = &mut self.report
                    && report.id == id
                {
                    self.beside.remove("report");
                    report.loading = false;
                    if !append {
                        report.lines.clear();
                    }
                    report
                        .lines
                        .extend(page.text.lines().map(|line| clean(line, URL_CAP * 2)));
                    report.lines.truncate(REPORT_LINES_CAP);
                    report.more = page.more.filter(|_| report.lines.len() < REPORT_LINES_CAP);
                }
            }
            (Pending::Run { batch, .. }, SeoReply::AuditStarted { site, audit }) => {
                self.mark_list_dirty();
                if batch {
                    self.settle_batch(|run| run.started += 1);
                } else {
                    self.toast(
                        ToastTone::Changed,
                        "Audit started",
                        format!(
                            "{} \u{b7} {} is crawling its own pages",
                            self.site_name(site),
                            audit_label(audit)
                        ),
                    );
                }
            }
            (Pending::KeywordAdd(_), SeoReply::KeywordAdded(row)) => {
                self.keyword_form.keyword.clear();
                self.keyword_form.page.clear();
                self.beside.remove("keyword");
                self.mark_keywords_dirty();
                self.mark_list_dirty();
                let site = self.open.map_or(0, |site| site.0);
                self.set_notice(Toast {
                    tone: ToastTone::Changed,
                    title: "Keyword tracked".to_owned(),
                    sub: clean(&row.keyword, NAME_CAP),
                    undo: Some(ToastUndo {
                        action: SEO_KEYWORD_REMOVE.to_owned(),
                        input: serde_json::json!({ "site": site, "keyword": row.keyword }),
                    }),
                });
            }
            (Pending::KeywordRemove(_), SeoReply::KeywordRemoved(row)) => {
                self.beside.remove("keyword");
                self.mark_keywords_dirty();
                self.mark_list_dirty();
                let site = self.open.map_or(0, |site| site.0);
                self.set_notice(Toast {
                    tone: ToastTone::Changed,
                    title: "Keyword removed".to_owned(),
                    sub: clean(&row.keyword, NAME_CAP),
                    undo: Some(ToastUndo {
                        action: SEO_KEYWORD_ADD.to_owned(),
                        input: serde_json::json!({
                            "site": site,
                            "keyword": row.keyword,
                            "page": row.page,
                        }),
                    }),
                });
            }
            (Pending::ReportBuild(_), SeoReply::ReportBuilt(row)) => {
                self.beside.remove("reports");
                self.mark_reports_dirty();
                self.read_report = Some((row.id, None));
                self.toast(
                    ToastTone::Changed,
                    "Report built",
                    format!(
                        "{} characters from audit {}",
                        row.chars,
                        audit_label(row.audit)
                    ),
                );
            }
            (
                Pending::Fix(site),
                SeoReply::FixBranched {
                    project,
                    branch,
                    card,
                    findings,
                },
            ) => {
                self.beside.remove("fix");
                self.checked.clear();
                let name = self
                    .sites
                    .iter()
                    .find(|row| row.project == Some(project))
                    .and_then(|row| row.project_name.clone())
                    .unwrap_or_else(|| format!("project {}", project.0));
                self.toast(
                    ToastTone::Changed,
                    "Fix branch opened",
                    format!(
                        "{} in {} (not switched) \u{b7} session #{} started \u{b7} nothing is pushed",
                        clean(&branch, NAME_CAP),
                        clean(&name, NAME_CAP),
                        card.0
                    ),
                );
                self.last_fix = Some(FixDone {
                    site,
                    branch: clean(&branch, NAME_CAP),
                    card,
                    findings,
                });
            }
            (Pending::Export { task }, SeoReply::Findings(page)) => {
                let (Some(site), Some(audit)) = (self.current().cloned(), self.audit.as_ref())
                else {
                    return;
                };
                let mut text = tasks_text(&site, audit, &page.rows);
                if page.more.is_some() {
                    text.push_str("- more findings are in Forge\n");
                }
                self.to_copy = Some(text);
                let title = if task {
                    "Task note copied"
                } else {
                    "Findings copied"
                };
                self.toast(
                    ToastTone::Changed,
                    title,
                    format!("{} findings on the clipboard", page.rows.len()),
                );
            }
            (Pending::SiteAdd, SeoReply::SiteAdded(row)) => {
                self.dialog = None;
                self.mark_list_dirty();
                let id = row.id;
                self.toast(
                    ToastTone::Changed,
                    "Website added",
                    clean(host_of(&row.origin), URL_CAP),
                );
                self.sites.retain(|have| have.id != id);
                self.sites.push(row);
                self.loaded = true;
                self.select(id);
            }
            (Pending::SiteLink, SeoReply::SiteLinked { site, project }) => {
                self.dialog = None;
                self.mark_list_dirty();
                self.mark_site_dirty();
                let sub = match project {
                    Some(project) => {
                        format!("{} linked to project {}", self.site_name(site), project.0)
                    }
                    None => format!("{} is monitor only now", self.site_name(site)),
                };
                self.toast(ToastTone::Changed, "Website updated", sub);
            }
            (Pending::SiteRemove(id), SeoReply::SiteRemoved { audits, .. }) => {
                self.dialog = None;
                self.beside.remove("remove");
                self.sites.retain(|row| row.id != id);
                if self.open == Some(id) {
                    self.open = None;
                    self.view = None;
                    if let Some(first) = self.sites.first().map(|row| row.id) {
                        self.select(first);
                    }
                }
                self.mark_list_dirty();
                self.toast(
                    ToastTone::Changed,
                    "Website removed",
                    format!("{audits} audits removed with it"),
                );
            }
            (Pending::Deep(site), SeoReply::Deep(view)) => self.take_deep_view(site, *view),
            (Pending::DeepRun(site), SeoReply::DeepStarted { .. }) => {
                if self.open == Some(site) {
                    self.deep.dirty = true;
                }
            }
            (Pending::DeepRun(site), SeoReply::DeepStopped { .. }) => {
                if self.open == Some(site) {
                    self.deep.dirty = true;
                }
            }
            (Pending::DeepCompare(site), SeoReply::DeepCompare(diff)) => {
                if self.open == Some(site) {
                    self.beside.remove("deep");
                    self.deep.diff = Some(*diff);
                }
            }
            (Pending::DeepCompare(_), SeoReply::DeepPrintable { name, html, .. }) => {
                self.deep.to_save = Some((name, html));
            }
            (kind, _) => self.failed(kind, MISMATCH.to_owned(), None),
        }
    }

    fn take_sites(&mut self, rows: Vec<forge_core::ipc_seo::SiteRow>, skipped: u32) {
        self.loaded = true;
        self.beside.remove("list");
        self.sites = rows;
        self.skipped = skipped;
        let keep = self
            .open
            .filter(|open| self.sites.iter().any(|row| row.id == *open));
        if keep.is_none() {
            self.open = None;
            self.view = None;
            if let Some(first) = self.sites.first().map(|row| row.id) {
                self.select(first);
            }
        }
        self.apply_focus();
        let now = self
            .current()
            .and_then(|row| row.last_audit.as_ref())
            .map(|audit| (audit.id, audit.state));
        if now != self.seen_audit {
            self.seen_audit = now;
            self.mark_audit_dirty();
        }
    }

    pub(super) fn run(&mut self, port: &mut dyn AgentPort, cx: &mut Cx<'_>, action: Do) {
        match action {
            Do::Deep(action) => self.run_deep(port, cx, action),
            Do::Select(id) => self.select(id),
            Do::SetView(view) => self.set_view(view),
            Do::RunAudit => {
                if let Some(site) = self.open
                    && !self.waiting(|kind| matches!(kind, Pending::Run { .. }))
                {
                    self.issue(
                        port,
                        SeoCall::AuditRun { site },
                        Pending::Run { site, batch: false },
                    );
                }
            }
            Do::RunAll => self.request_run_all(),
            Do::FixAgent => {
                let findings = self.fixable();
                self.start_fix(port, findings);
            }
            Do::FixSelected => {
                let findings = self.selected_findings();
                self.start_fix(port, findings);
            }
            Do::PickCheck(group) => {
                self.picked_check = Some(group);
                self.focused = None;
            }
            Do::FocusFinding(id) => self.focused = Some(id),
            Do::CopyCheck => self.copy_check(),
            Do::Export => self.read_findings(port, false),
            Do::CopyTask => self.read_findings(port, true),
            Do::AddOpen => self.open_add(cx.project),
            Do::LinkOpen(site) => self.open_link(site, cx.project.filter(|_| site.is_none())),
            Do::RemoveAsk(site) => {
                self.beside.remove("remove");
                self.dialog = Some(Dialog::Remove(site));
            }
            Do::DialogCancel => self.dialog = None,
            Do::AddSubmit => self.submit_add(port),
            Do::LinkSubmit => {
                if let Some(Dialog::Link(form)) = &self.dialog
                    && let Some(site) = form.site
                {
                    let project = form.project;
                    self.issue(port, SeoCall::SiteLink { site, project }, Pending::SiteLink);
                }
            }
            Do::RemoveConfirm => {
                if let Some(Dialog::Remove(site)) = self.dialog {
                    self.issue(
                        port,
                        SeoCall::SiteRemove { site },
                        Pending::SiteRemove(site),
                    );
                }
            }
            Do::KeywordFormOpen => self.keyword_form.open = !self.keyword_form.open,
            Do::KeywordAdd => self.submit_keyword(port),
            Do::KeywordRemove(keyword) => {
                if let Some(site) = self.open {
                    self.issue(
                        port,
                        SeoCall::KeywordRemove {
                            site,
                            keyword: keyword.clone(),
                        },
                        Pending::KeywordRemove(keyword),
                    );
                }
            }
            Do::ReportBuild => {
                if let Some(site) = self.open {
                    self.issue(
                        port,
                        SeoCall::ReportBuild { site, audit: None },
                        Pending::ReportBuild(site),
                    );
                }
            }
            Do::ReportOpen(id) => self.read_report = Some((id, None)),
            Do::ReportCopy => {
                if let Some(report) = &self.report {
                    self.to_copy = Some(report.lines.join("\n"));
                }
            }
            Do::ReportMore => {
                if let Some(report) = &self.report
                    && let Some(cursor) = report.more
                {
                    self.read_report = Some((report.id, Some(cursor)));
                }
            }
            Do::ReportClose => self.report = None,
            Do::PagesMore => {
                if let (Some(site), Some(cursor)) = (self.open, self.pages_more) {
                    self.issue_pages(port, site, Some(cursor));
                }
            }
            Do::FindingsMore => {
                if let (Some(site), Some(cursor)) = (self.open, self.findings_more) {
                    self.issue_findings(port, site, Some(cursor));
                }
            }
            Do::Check(id) => {
                if !self.checked.remove(&id) {
                    self.checked.insert(id);
                }
            }
            Do::Severity(severity) => {
                self.severity = severity;
                self.reset_findings();
            }
            Do::Rule(rule) => {
                self.rule = rule;
                self.reset_findings();
            }
            Do::OpenSession(session) => *cx.goto = Some(Goto::Session(session)),
            Do::OpenSettings => *cx.goto = Some(Goto::Settings(Page::General)),
            Do::OpenAutomations => *cx.goto = Some(Goto::Automations(self.open)),
            Do::Retry => {
                self.beside.clear();
                self.mark_list_dirty();
                self.mark_site_dirty();
                self.mark_audit_dirty();
                self.mark_keywords_dirty();
                self.mark_reports_dirty();
                self.deep.dirty = true;
            }
        }
    }

    fn start_fix(
        &mut self,
        port: &mut dyn AgentPort,
        findings: Vec<forge_core::ipc_seo::SeoFindingId>,
    ) {
        let Some(site) = self.open else {
            return;
        };
        if findings.is_empty() || findings.len() > FIX_FINDINGS_MAX {
            return;
        }
        if self.waiting(|kind| matches!(kind, Pending::Fix(_))) {
            return;
        }
        self.issue(
            port,
            SeoCall::FixBranch {
                site,
                findings,
                start: true,
                deep: None,
            },
            Pending::Fix(site),
        );
    }

    fn copy_check(&mut self) {
        let (Some(site), Some(audit)) = (self.current(), self.audit.as_ref()) else {
            return;
        };
        let rows: Vec<_> = self.check_findings().into_iter().cloned().collect();
        self.to_copy = Some(tasks_text(site, audit, &rows));
        self.toast(
            ToastTone::Changed,
            "Findings copied",
            format!("{} findings on the clipboard", rows.len()),
        );
    }

    fn read_findings(&mut self, port: &mut dyn AgentPort, task: bool) {
        let Some(site) = self.open else {
            return;
        };
        if self.waiting(|kind| matches!(kind, Pending::Export { .. })) {
            return;
        }
        self.issue(
            port,
            SeoCall::Findings {
                site: Some(site),
                all: false,
                severity: None,
                rule: None,
                cursor: None,
            },
            Pending::Export { task },
        );
    }

    fn submit_add(&mut self, port: &mut dyn AgentPort) {
        let Some(Dialog::Add(form)) = &mut self.dialog else {
            return;
        };
        let url = form.url.trim().to_owned();
        if url.is_empty() {
            form.error = Some("Type the website's address first".to_owned());
            return;
        }
        form.error = None;
        let name = form.name.trim();
        let call = SeoCall::SiteAdd {
            url,
            name: (!name.is_empty()).then(|| cap(name, NAME_CAP)),
            project: form.project,
        };
        self.issue(port, call, Pending::SiteAdd);
    }

    fn submit_keyword(&mut self, port: &mut dyn AgentPort) {
        let Some(site) = self.open else {
            return;
        };
        let keyword = self.keyword_form.keyword.trim().to_owned();
        let count = keyword.chars().count();
        if count == 0 || count > KEYWORD_MAX || self.keywords.len() >= KEYWORDS_PER_SITE {
            return;
        }
        let page = self.keyword_form.page.trim();
        let page = (!page.is_empty()).then(|| cap(page, DETAIL_CAP));
        self.issue(
            port,
            SeoCall::KeywordAdd {
                site,
                keyword: keyword.clone(),
                page,
            },
            Pending::KeywordAdd(keyword),
        );
    }

    pub(super) fn drive_report(&mut self, port: &mut dyn AgentPort) {
        let Some((id, cursor)) = self.read_report.take() else {
            return;
        };
        let Some(site) = self.open else {
            return;
        };
        let append = cursor.is_some();
        if !append {
            self.report = Some(ReportView {
                id,
                lines: Vec::new(),
                more: None,
                loading: true,
            });
        } else if let Some(report) = &mut self.report {
            report.loading = true;
        }
        self.issue(
            port,
            SeoCall::Reports {
                site,
                report: Some(id),
                cursor,
            },
            Pending::Report(id, append),
        );
    }
}
