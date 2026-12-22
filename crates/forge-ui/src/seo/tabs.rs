use std::ops::Range;

use egui::{Align, Frame, Layout, Margin, Rect, RichText, ScrollArea, Sense, Ui, vec2};
use forge_core::ipc_seo::{FIX_FINDINGS_MAX, KEYWORD_MAX, KEYWORDS_PER_SITE, Severity, SiteRow};
use forge_core::now_ms;
use forge_core::surface::seo::{
    SEO_FIX_BRANCH, SEO_KEYWORD_ADD, SEO_KEYWORD_REMOVE, SEO_REPORT_BUILD,
};

use super::overview::position_text;
use super::{
    DETAIL_CAP, Do, FIX_WITH_AGENT, KEYWORD_CAP, NAME_CAP, NEEDS_AUDIT, Pending, SeoState,
    TITLE_CAP, URL_CAP, View, audit_label, clean, severity_ink, severity_label,
};
use crate::artifacts::ago_label;
use crate::drive::mark::{AgentControl, agent_list, scroll_bars};
use crate::ide::agent_id::fnv_hex;
use crate::settings::kit::{self, Btn, Check, Choice, Dropdown, Seg, TextBox};
use crate::theme::{Theme, font_regular, font_semibold};

const KEYWORD_ROW: f32 = 30.0;
const PAGE_ROW: f32 = 28.0;
const FINDING_ROW: f32 = 30.0;
const REPORT_ROW: f32 = 36.0;
const LINE_ROW: f32 = 17.0;
const PAGE_FR: [f32; 7] = [3.0, 0.8, 2.4, 0.9, 0.5, 0.6, 0.7];
const FINDING_FR: [f32; 4] = [0.35, 0.8, 1.6, 4.0];

pub fn body(ui: &mut Ui, state: &mut SeoState, theme: &Theme, row: &SiteRow, todo: &mut Vec<Do>) {
    Frame::new()
        .inner_margin(Margin::symmetric(
            theme.space.s22 as i8,
            theme.space.s14 as i8,
        ))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.set_height(ui.available_height());
            ui.spacing_mut().item_spacing.y = theme.space.s8;
            match state.screen {
                View::Keywords => keywords(ui, state, theme, todo),
                View::Pages => pages(ui, state, theme, row, todo),
                View::Audit => audit(ui, state, theme, row, todo),
                View::Reports => reports(ui, state, theme, row, todo),
                View::Overview | View::Deep => {}
            }
        });
}

fn heading(ui: &mut Ui, theme: &Theme, title: &str, note: &str) {
    ui.horizontal(|ui| {
        kit::section_title(ui, theme, title);
        if !note.is_empty() {
            ui.label(
                RichText::new(note)
                    .font(font_regular(theme.text.small))
                    .color(theme.colors.text_muted),
            );
        }
    });
}

fn error_line(ui: &mut Ui, theme: &Theme, state: &SeoState, key: &str) {
    if let Some(message) = state.beside.get(key) {
        ui.label(
            RichText::new(message)
                .font(font_regular(theme.text.meta))
                .color(theme.colors.error),
        );
    }
}

fn muted(ui: &mut Ui, theme: &Theme, text: &str) {
    ui.label(
        RichText::new(text)
            .font(font_regular(theme.text.dense))
            .color(theme.colors.text_muted),
    );
}

fn table(
    ui: &mut Ui,
    theme: &Theme,
    salt: &str,
    total: usize,
    row_height: f32,
    mut rows: impl FnMut(&mut Ui, Range<usize>),
) {
    ui.spacing_mut().item_spacing.y = 0.0;
    let reserve = theme.sizes.button + theme.space.s8;
    let height = (ui.available_height() - reserve).max(row_height * 3.0);
    let area = ScrollArea::vertical()
        .id_salt(salt)
        .max_height(height)
        .auto_shrink([false, false])
        .show_rows(ui, row_height, total, |ui, range| {
            agent_list(
                ui,
                ui.unique_id(),
                total,
                range.start + 1,
                range.end.min(total),
            );
            rows(ui, range);
        });
    scroll_bars(ui, area.id);
}

fn line(ui: &mut Ui, theme: &Theme, height: f32, fr: &[f32], tail: f32) -> Vec<Rect> {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover());
    ui.painter().hline(
        rect.x_range(),
        rect.top(),
        egui::Stroke::new(1.0, theme.colors.border),
    );
    kit::split(rect, fr, tail, theme.space.s10)
}

pub fn keyword_form(ui: &mut Ui, state: &mut SeoState, theme: &Theme, todo: &mut Vec<Do>) {
    let count = state.keyword_form.keyword.trim().chars().count();
    let reason = if state.waiting(|kind| matches!(kind, Pending::KeywordAdd(_))) {
        Some("adding")
    } else if count == 0 {
        Some("type a keyword first")
    } else if count > KEYWORD_MAX {
        Some("a keyword is 1 to 80 characters")
    } else if state.keywords.len() >= KEYWORDS_PER_SITE {
        Some("this site already tracks 200 keywords")
    } else {
        None
    };
    let width = ui.available_width();
    let button = 64.0;
    let free = (width - button - theme.space.s8 * 2.0).max(120.0);
    let mut submitted = false;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = theme.space.s8;
        let first = TextBox::new("seo.keyword.input", "Keyword")
            .hint("keyword to track")
            .width(free * 0.6)
            .show(ui, theme, &mut state.keyword_form.keyword);
        let second = TextBox::new("seo.keyword.page", "Page")
            .hint("/page (optional)")
            .mono(true)
            .width(free * 0.4)
            .show(ui, theme, &mut state.keyword_form.page);
        let enter = ui.input(|input| input.key_pressed(egui::Key::Enter));
        submitted = (first.lost_focus() || second.lost_focus()) && enter;
        if Btn::new("seo.keyword.add", "Add")
            .primary()
            .action(SEO_KEYWORD_ADD)
            .off(reason)
            .width(button)
            .clicked(ui, theme)
        {
            submitted = true;
        }
    });
    if submitted && reason.is_none() {
        todo.push(Do::KeywordAdd);
    }
    error_line(ui, theme, state, "keyword");
}

fn keywords(ui: &mut Ui, state: &mut SeoState, theme: &Theme, todo: &mut Vec<Do>) {
    heading(
        ui,
        theme,
        "Tracked keywords",
        &format!("{} of {KEYWORDS_PER_SITE}", state.keywords.len()),
    );
    keyword_form(ui, state, theme, todo);
    error_line(ui, theme, state, "keywords");
    kit::header_row(
        ui,
        theme,
        &[2.0, 1.0, 1.0, 1.4],
        88.0,
        &["Keyword", "Position", "Change", "Page", ""],
    );
    if state.keywords.is_empty() {
        muted(ui, theme, "No keywords tracked yet");
        return;
    }
    let rows = &state.keywords;
    let total = rows.len();
    table(
        ui,
        theme,
        "seo.keywords",
        total,
        KEYWORD_ROW,
        |ui, range| {
            for row in &rows[range] {
                let cells = line(ui, theme, KEYWORD_ROW, &[2.0, 1.0, 1.0, 1.4], 88.0);
                let (position, change) = position_text(row);
                let c = theme.colors;
                kit::cell(
                    ui,
                    cells[0],
                    &clean(&row.keyword, KEYWORD_CAP),
                    font_regular(theme.text.dense),
                    c.text,
                );
                kit::cell(
                    ui,
                    cells[1],
                    &position,
                    font_regular(theme.text.dense),
                    c.text_2,
                );
                kit::cell(
                    ui,
                    cells[2],
                    &change,
                    font_regular(theme.text.dense),
                    c.text_2,
                );
                kit::cell(
                    ui,
                    cells[3],
                    &row.page
                        .as_deref()
                        .map_or(String::new(), |page| clean(page, TITLE_CAP)),
                    egui::FontId::monospace(theme.text.chip),
                    c.text_2,
                );
                let id = format!("seo.keyword.remove:{}", fnv_hex(row.keyword.as_bytes()));
                kit::in_cell(
                    ui,
                    cells[4],
                    ("seo.keyword.remove", &row.keyword),
                    Layout::right_to_left(Align::Center),
                    |ui| {
                        if Btn::new(&id, "Remove")
                            .small()
                            .action(SEO_KEYWORD_REMOVE)
                            .clicked(ui, theme)
                        {
                            todo.push(Do::KeywordRemove(row.keyword.clone()));
                        }
                    },
                );
            }
        },
    );
}

fn audited(row: &SiteRow) -> bool {
    row.last_audit.is_some()
}

fn pages(ui: &mut Ui, state: &mut SeoState, theme: &Theme, row: &SiteRow, todo: &mut Vec<Do>) {
    let note = if state.pages_total > 0 {
        format!("{} pages crawled", state.pages_total)
    } else {
        String::new()
    };
    heading(ui, theme, "Pages", &note);
    error_line(ui, theme, state, "pages");
    if !audited(row) {
        muted(ui, theme, "Run an audit to see the pages the crawler found");
        return;
    }
    kit::header_row(
        ui,
        theme,
        &PAGE_FR,
        0.0,
        &[
            "URL",
            "Status",
            "Title",
            "Description",
            "H1",
            "Depth",
            "Time",
        ],
    );
    if state.pages.is_empty() {
        muted(ui, theme, "No pages to show yet");
        return;
    }
    let rows = &state.pages;
    let total = rows.len();
    table(ui, theme, "seo.pages", total, PAGE_ROW, |ui, range| {
        for page in &rows[range] {
            let cells = line(ui, theme, PAGE_ROW, &PAGE_FR, 0.0);
            let c = theme.colors;
            let code = if page.status == 0 {
                "failed".to_owned()
            } else {
                page.status.to_string()
            };
            let status = if page.noindex {
                format!("{code} \u{b7} noindex")
            } else {
                code
            };
            let ink = if page.status == 0 || page.status >= 400 {
                c.error
            } else {
                c.text_2
            };
            kit::cell(
                ui,
                cells[0],
                &clean(&page.url, URL_CAP),
                egui::FontId::monospace(theme.text.chip),
                c.text,
            );
            kit::cell(ui, cells[1], &status, font_regular(theme.text.small), ink);
            kit::cell(
                ui,
                cells[2],
                &page
                    .title
                    .as_deref()
                    .map_or("\u{2014}".to_owned(), |title| clean(title, TITLE_CAP)),
                font_regular(theme.text.small),
                c.text_2,
            );
            kit::cell(
                ui,
                cells[3],
                &page
                    .description_chars
                    .map_or("\u{2014}".to_owned(), |chars| format!("{chars} chars")),
                font_regular(theme.text.small),
                c.text_2,
            );
            kit::cell(
                ui,
                cells[4],
                &page.h1.to_string(),
                font_regular(theme.text.small),
                c.text_2,
            );
            kit::cell(
                ui,
                cells[5],
                &page.depth.to_string(),
                font_regular(theme.text.small),
                c.text_2,
            );
            kit::cell(
                ui,
                cells[6],
                &format!("{} ms", page.ms),
                font_regular(theme.text.small),
                c.text_2,
            );
        }
    });
    if state.pages_more.is_some()
        && Btn::new("seo.pages.more", "Load more")
            .off(
                state
                    .waiting(|kind| matches!(kind, Pending::Pages { .. }))
                    .then_some("loading"),
            )
            .clicked(ui, theme)
    {
        todo.push(Do::PagesMore);
    }
}

fn severity_index(severity: Option<Severity>) -> usize {
    match severity {
        None => 0,
        Some(Severity::Error) => 1,
        Some(Severity::Warning) => 2,
        Some(Severity::Notice) => 3,
    }
}

fn audit(ui: &mut Ui, state: &mut SeoState, theme: &Theme, row: &SiteRow, todo: &mut Vec<Do>) {
    let c = theme.colors;
    let summary = match &state.audit {
        Some(audit) => format!(
            "audit {} {} \u{b7} {} pages \u{b7} robots {} \u{b7} sitemap {} \u{b7} {} errors {} warnings {} notices",
            audit_label(audit.summary.id),
            audit.summary.state,
            audit.summary.pages,
            clean(&audit.robots, NAME_CAP),
            clean(&audit.sitemap, NAME_CAP),
            audit.summary.errors,
            audit.summary.warnings,
            audit.summary.notices,
        ),
        None => String::new(),
    };
    heading(ui, theme, "Audit", "");
    error_line(ui, theme, state, "audit");
    if !summary.is_empty() {
        ui.label(
            RichText::new(summary)
                .font(font_regular(theme.text.small))
                .color(c.text_muted),
        );
    }
    if !audited(row) {
        muted(
            ui,
            theme,
            "No audit has run yet. Use Run audit on the Overview.",
        );
        return;
    }
    let chosen = state.selected_findings().len();
    let rules: Vec<Choice> = std::iter::once(Choice::new("", "All rules"))
        .chain(
            state
                .audit
                .iter()
                .flat_map(|audit| audit.by_rule.iter())
                .map(|(rule, _, count)| Choice::new(rule, &format!("{rule} ({count})"))),
        )
        .collect();
    let current_rule = state
        .rule
        .as_ref()
        .and_then(|rule| rules.iter().position(|choice| &choice.key == rule))
        .unwrap_or(0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = theme.space.s8;
        let items = [
            ("all", "All"),
            ("error", "Errors"),
            ("warning", "Warnings"),
            ("notice", "Notices"),
        ];
        if let Some(index) = Seg::new(
            "seo.filter.severity",
            &items,
            Some(severity_index(state.severity)),
        )
        .show(ui, theme)
        {
            todo.push(Do::Severity(match index {
                1 => Some(Severity::Error),
                2 => Some(Severity::Warning),
                3 => Some(Severity::Notice),
                _ => None,
            }));
        }
        if let Some(index) = Dropdown::new("seo.filter.rule", &rules, current_rule).show(ui, theme)
        {
            let key = rules[index].key.clone();
            todo.push(Do::Rule((!key.is_empty()).then_some(key)));
        }
        kit::right(ui, |ui| {
            if row.project.is_some() {
                let off = state.fix_selected_off(chosen);
                let label = if chosen == 0 {
                    format!("{FIX_WITH_AGENT} (selected)")
                } else {
                    format!("{FIX_WITH_AGENT} ({chosen})")
                };
                if Btn::new("seo.fix.selected", &label)
                    .protected()
                    .action(SEO_FIX_BRANCH)
                    .off(off)
                    .clicked(ui, theme)
                {
                    todo.push(Do::FixSelected);
                }
            }
        });
    });
    error_line(ui, theme, state, "findings");
    error_line(ui, theme, state, "fix");
    kit::header_row(
        ui,
        theme,
        &FINDING_FR,
        0.0,
        &["", "Severity", "Rule", "Where and what"],
    );
    if state.findings.is_empty() {
        muted(ui, theme, "No findings match");
        return;
    }
    let full = state.checked.len() >= FIX_FINDINGS_MAX;
    let rows = &state.findings;
    let checked = &state.checked;
    let total = rows.len();
    table(
        ui,
        theme,
        "seo.findings",
        total,
        FINDING_ROW,
        |ui, range| {
            for finding in &rows[range] {
                let cells = line(ui, theme, FINDING_ROW, &FINDING_FR, 0.0);
                let on = checked.contains(&finding.id);
                if row.project.is_some() {
                    kit::in_cell(
                        ui,
                        cells[0],
                        ("seo.finding.check", finding.id.0),
                        Layout::left_to_right(Align::Center),
                        |ui| {
                            let off = (full && !on).then_some("at most 20 findings per fix branch");
                            if Check::new(
                                &format!("seo.finding.check:{}", finding.id.0),
                                "Select finding",
                                on,
                            )
                            .text("")
                            .off(off)
                            .show(ui, theme)
                            {
                                todo.push(Do::Check(finding.id));
                            }
                        },
                    );
                }
                kit::cell(
                    ui,
                    cells[1],
                    severity_label(finding.severity),
                    font_regular(theme.text.small),
                    severity_ink(theme, finding.severity),
                );
                kit::cell(
                    ui,
                    cells[2],
                    &clean(&finding.rule, NAME_CAP),
                    egui::FontId::monospace(theme.text.chip),
                    c.text,
                );
                kit::cell(
                    ui,
                    cells[3],
                    &format!(
                        "{}  {}",
                        clean(&finding.url, URL_CAP),
                        clean(&finding.detail, DETAIL_CAP)
                    ),
                    font_regular(theme.text.small),
                    c.text_2,
                );
            }
        },
    );
    if state.findings_more.is_some()
        && Btn::new("seo.findings.more", "Load more")
            .off(
                state
                    .waiting(|kind| matches!(kind, Pending::Findings { .. }))
                    .then_some("loading"),
            )
            .clicked(ui, theme)
    {
        todo.push(Do::FindingsMore);
    }
}

fn reports(ui: &mut Ui, state: &mut SeoState, theme: &Theme, row: &SiteRow, todo: &mut Vec<Do>) {
    heading(ui, theme, "Reports", "");
    error_line(ui, theme, state, "reports");
    if state.report.is_some() {
        viewer(ui, state, theme, todo);
        return;
    }
    let off = if row.last_audit.is_none() {
        Some(NEEDS_AUDIT)
    } else if state.waiting(|kind| matches!(kind, Pending::ReportBuild(_))) {
        Some("building")
    } else {
        None
    };
    if Btn::new("seo.report.build", "Build report")
        .primary()
        .action(SEO_REPORT_BUILD)
        .off(off)
        .clicked(ui, theme)
    {
        todo.push(Do::ReportBuild);
    }
    if state.reports.is_empty() {
        muted(
            ui,
            theme,
            "No reports yet. A report is built from the latest finished audit.",
        );
        return;
    }
    let rows = &state.reports;
    let total = rows.len();
    table(ui, theme, "seo.reports", total, REPORT_ROW, |ui, range| {
        for report in &rows[range] {
            let (rect, response) =
                ui.allocate_exact_size(vec2(ui.available_width(), REPORT_ROW), Sense::click());
            let c = theme.colors;
            ui.painter().rect_filled(
                rect,
                egui::CornerRadius::same(theme.radii.r7),
                kit::state_fill(
                    theme,
                    Some(kit::interaction(&response)),
                    egui::Color32::TRANSPARENT,
                ),
            );
            ui.painter()
                .hline(rect.x_range(), rect.top(), egui::Stroke::new(1.0, c.border));
            let cells = kit::split(
                rect.shrink2(vec2(theme.space.s8, 0.0)),
                &[1.0, 2.0, 1.0, 1.4],
                0.0,
                theme.space.s10,
            );
            let label = format!("Report {}", report.id.0);
            kit::cell(ui, cells[0], &label, font_regular(theme.text.dense), c.text);
            kit::cell(
                ui,
                cells[1],
                &format!(
                    "from audit {} \u{b7} {} characters",
                    audit_label(report.audit),
                    report.chars
                ),
                font_regular(theme.text.small),
                c.text_2,
            );
            kit::cell(
                ui,
                cells[2],
                &format!("by {}", report.by),
                font_regular(theme.text.small),
                c.text_muted,
            );
            kit::cell(
                ui,
                cells[3],
                &ago_label(report.built_ms, now_ms()),
                font_regular(theme.text.small),
                c.text_muted,
            );
            AgentControl::row(format!("seo.report:{}", report.id.0), label).attach(ui, &response);
            if response.clicked() {
                todo.push(Do::ReportOpen(report.id));
            }
        }
    });
}

fn viewer(ui: &mut Ui, state: &mut SeoState, theme: &Theme, todo: &mut Vec<Do>) {
    let c = theme.colors;
    let Some(report) = &state.report else {
        return;
    };
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = theme.space.s8;
        ui.label(
            RichText::new(format!("Report {}", report.id.0))
                .font(font_semibold(theme.text.base))
                .color(c.text),
        );
        kit::right(ui, |ui| {
            if Btn::new("seo.report.close", "Close").clicked(ui, theme) {
                todo.push(Do::ReportClose);
            }
            if Btn::new("seo.report.copy", "Copy")
                .off(report.lines.is_empty().then_some("nothing to copy yet"))
                .clicked(ui, theme)
            {
                todo.push(Do::ReportCopy);
            }
        });
    });
    if report.loading && report.lines.is_empty() {
        muted(ui, theme, "Loading\u{2026}");
        return;
    }
    let lines = &report.lines;
    let total = lines.len();
    table(
        ui,
        theme,
        "seo.report.text",
        total,
        LINE_ROW,
        |ui, range| {
            for text in &lines[range] {
                let (rect, _) =
                    ui.allocate_exact_size(vec2(ui.available_width(), LINE_ROW), Sense::hover());
                kit::cell(
                    ui,
                    rect,
                    text,
                    egui::FontId::monospace(theme.text.meta),
                    c.text_2,
                );
            }
        },
    );
    if report.more.is_some()
        && Btn::new("seo.report.more", "Load more")
            .off(report.loading.then_some("loading"))
            .clicked(ui, theme)
    {
        todo.push(Do::ReportMore);
    }
}
