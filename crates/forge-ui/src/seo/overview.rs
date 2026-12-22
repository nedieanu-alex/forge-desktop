use egui::{
    Align, Align2, CornerRadius, Frame, Layout, Margin, Rect, RichText, ScrollArea, Sense, Stroke,
    Ui, pos2, vec2,
};
use forge_core::ipc_seo::{
    AuditState, CheckRow, CheckState, FIX_FINDINGS_MAX, KeywordRow, SeoFindingRow, SiteRow, TileRow,
};
use forge_core::now_ms;
use forge_core::surface::seo::{SEO_AUDIT_RUN, SEO_FIX_BRANCH, SEO_SITE_ADD, SEO_SITE_LINK};

use super::{
    ADD_WEBSITE, AUDIT_RUNNING, AUTOMATIONS_HEAD, AUTOMATIONS_NOTE, CONNECT_GOOGLE, COPY_AS_TASK,
    CRAWLER_SAW, DETAIL_CAP, Do, EXPORT_FINDINGS, FIX_LANDS, FIX_WITH_AGENT, HOW_FIXES_BODY,
    HOW_FIXES_LAND, KEYWORDS_NOTE, LINK_PROJECT, MONITOR_BODY, MONITOR_HEAD, MONITOR_NOTE,
    NAME_CAP, NEEDS_AUDIT, NEEDS_FINDINGS, NO_LINKED_SITE, NO_SITES, NO_SITES_BODY, NOT_YET,
    NOTE_SHOWN, OPEN_AUDIT, OTHER_FINDINGS, RUN_AUDIT, SAMPLE_CHIP, SEARCH_RESULTS, SITE_AUDIT,
    SOURCES_NOTE, SeoState, TITLE_CAP, TRACKED_KEYWORDS, URL_CAP, View, clean, severity_ink,
    severity_label,
};
use crate::artifacts::ago_label;
use crate::drive::mark::AgentControl;
use crate::settings::kit::{self, Btn, Check, Chip, Seg};
use crate::theme::{Theme, font_regular, font_semibold};

const ROW_H: f32 = 24.0;
const THREE_LANES: f32 = 1240.0;
const TWO_LANES: f32 = 760.0;
const AUDIT_LANE: f32 = 400.0;
const AUDIT_LANE_NARROW: f32 = 340.0;
const SOURCES_LANE: f32 = 380.0;
const FINDING_HEADS: [&str; 5] = ["Fix", "Severity", "Rule", "Page", "What"];
const FINDING_FR: [f32; 5] = [0.06, 0.12, 0.24, 0.22, 0.36];
const FINDING_FR_NARROW: [f32; 5] = [0.05, 0.13, 0.32, 0.22, 0.28];
const FINDING_NARROW: f32 = 560.0;

pub fn centre(ui: &mut Ui, state: &mut SeoState, theme: &Theme) -> Vec<Do> {
    let mut todo = Vec::new();
    let Some(row) = state.current().cloned() else {
        empty(ui, state, theme, &mut todo);
        return todo;
    };
    header(ui, state, theme, &row, &mut todo);
    match state.screen {
        View::Overview => {
            kit::soft_fade(ui, theme);
            let area = ScrollArea::vertical()
                .id_salt("seo.main")
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    Frame::new()
                        .inner_margin(Margin::symmetric(
                            theme.space.s22 as i8,
                            theme.space.s14 as i8,
                        ))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.spacing_mut().item_spacing.y = theme.space.s14;
                            body(ui, state, theme, &row, &mut todo);
                            ui.add_space(theme.space.s8);
                        });
                });
            crate::drive::mark::scroll_bars(ui, area.id);
        }
        View::Deep => super::deep::body(ui, state, theme, &row, &mut todo),
        _ => super::tabs::body(ui, state, theme, &row, &mut todo),
    }
    todo
}

fn empty(ui: &mut Ui, state: &SeoState, theme: &Theme, todo: &mut Vec<Do>) {
    let c = theme.colors;
    ui.add_space(theme.space.s22 * 2.0);
    ui.vertical_centered(|ui| {
        let text = if state.loaded {
            NO_SITES
        } else {
            "Loading\u{2026}"
        };
        ui.label(
            RichText::new(text)
                .font(font_semibold(theme.text.page_title))
                .color(c.text),
        );
        if state.loaded {
            ui.label(
                RichText::new(NO_SITES_BODY)
                    .font(font_regular(theme.text.dense))
                    .color(c.text_muted),
            );
            ui.add_space(theme.space.s12);
            if Btn::new("seo.empty.add", ADD_WEBSITE)
                .primary()
                .protected()
                .action(SEO_SITE_ADD)
                .clicked(ui, theme)
            {
                todo.push(Do::AddOpen);
            }
        }
        if let Some(message) = state.beside.get("list") {
            ui.label(
                RichText::new(message)
                    .font(font_regular(theme.text.meta))
                    .color(c.error),
            );
            if !state.loaded {
                ui.add_space(theme.space.s8);
                if Btn::new("seo.retry", "Try again").clicked(ui, theme) {
                    todo.push(Do::Retry);
                }
            }
        }
    });
}

fn audit_chip_text(row: &SiteRow) -> String {
    match &row.last_audit {
        None => "never audited".to_owned(),
        Some(audit) if audit.state == AuditState::Running => "audit running".to_owned(),
        Some(audit) => format!(
            "last audit {}",
            ago_label(audit.finished_ms.unwrap_or(audit.started_ms), now_ms())
        ),
    }
}

fn header(ui: &mut Ui, state: &SeoState, theme: &Theme, row: &SiteRow, todo: &mut Vec<Do>) {
    let c = theme.colors;
    let inline = ui.available_width() >= 900.0;
    Frame::new()
        .inner_margin(Margin {
            left: theme.space.s22 as i8,
            right: theme.space.s22 as i8,
            top: theme.space.s18 as i8,
            bottom: theme.space.s10 as i8,
        })
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = theme.space.s12;
                ui.label(
                    RichText::new(clean(&row.name, NAME_CAP))
                        .font(font_semibold(theme.text.page_title))
                        .color(c.text),
                );
                match &row.project_name {
                    Some(name) => {
                        Chip::new(&format!("linked repo: {}", clean(name, NAME_CAP)))
                            .show(ui, theme);
                    }
                    None => {
                        Chip::new("monitor only").show(ui, theme);
                        if Btn::new("seo.link", LINK_PROJECT)
                            .small()
                            .protected()
                            .action(SEO_SITE_LINK)
                            .clicked(ui, theme)
                        {
                            todo.push(Do::LinkOpen(Some(row.id)));
                        }
                    }
                }
                Chip::new(&audit_chip_text(row)).show(ui, theme);
                if state.sample {
                    Chip::new(SAMPLE_CHIP).small().show(ui, theme);
                }
                if inline {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        tab_strip(ui, state, theme, todo);
                    });
                }
            });
            if !inline {
                ui.add_space(theme.space.s8);
                tab_strip(ui, state, theme, todo);
            }
        });
}

fn tab_strip(ui: &mut Ui, state: &SeoState, theme: &Theme, todo: &mut Vec<Do>) {
    const VIEWS: [View; 5] = [
        View::Overview,
        View::Deep,
        View::Keywords,
        View::Pages,
        View::Audit,
    ];
    let slugs: Vec<String> = VIEWS.iter().map(|view| view.slug().to_owned()).collect();
    let items: Vec<(&str, &str)> = VIEWS
        .iter()
        .zip(&slugs)
        .map(|(view, slug)| (slug.as_str(), view.title()))
        .collect();
    let selected = VIEWS.iter().position(|view| *view == state.screen);
    if let Some(index) = Seg::new("seo.tab", &items, selected).show(ui, theme)
        && let Some(view) = VIEWS.get(index)
    {
        todo.push(Do::SetView(*view));
    }
}

fn body(ui: &mut Ui, state: &mut SeoState, theme: &Theme, row: &SiteRow, todo: &mut Vec<Do>) {
    if state.no_linked {
        notice(ui, theme, NO_LINKED_SITE, |ui| {
            if Btn::new("seo.focus.add", ADD_WEBSITE)
                .protected()
                .action(SEO_SITE_ADD)
                .clicked(ui, theme)
            {
                todo.push(Do::AddOpen);
            }
        });
    }
    for key in ["list", "site"] {
        if let Some(message) = state.beside.get(key)
            && kit::banner(ui, theme, message, Some(("seo.retry", "Try again")))
        {
            todo.push(Do::Retry);
        }
    }
    let width = ui.available_width();
    let gap = theme.space.s12;
    if width >= THREE_LANES {
        let middle = width - AUDIT_LANE - SOURCES_LANE - 2.0 * gap;
        lanes(
            ui,
            &[AUDIT_LANE, middle, SOURCES_LANE],
            gap,
            |ui, lane| match lane {
                0 => audit_card(ui, state, theme, row, todo),
                1 => {
                    findings_card(ui, state, theme, row, todo);
                    others_card(ui, state, theme, row, todo);
                }
                _ => {
                    keywords_card(ui, state, theme, todo);
                    sources_card(ui, state, theme);
                    automations_card(ui, theme, todo);
                }
            },
        );
    } else if width >= TWO_LANES {
        let rest = width - AUDIT_LANE_NARROW - gap;
        lanes(ui, &[AUDIT_LANE_NARROW, rest], gap, |ui, lane| {
            if lane == 0 {
                audit_card(ui, state, theme, row, todo);
                sources_card(ui, state, theme);
                automations_card(ui, theme, todo);
            } else {
                findings_card(ui, state, theme, row, todo);
                others_card(ui, state, theme, row, todo);
                keywords_card(ui, state, theme, todo);
            }
        });
    } else {
        audit_card(ui, state, theme, row, todo);
        findings_card(ui, state, theme, row, todo);
        others_card(ui, state, theme, row, todo);
        keywords_card(ui, state, theme, todo);
        sources_card(ui, state, theme);
        automations_card(ui, theme, todo);
    }
}

fn lanes(ui: &mut Ui, widths: &[f32], gap: f32, mut add: impl FnMut(&mut Ui, usize)) {
    let origin = ui.cursor().min;
    let bottom = ui.max_rect().bottom().max(origin.y);
    let mut left = origin.x;
    let mut height: f32 = 0.0;
    for (index, width) in widths.iter().enumerate() {
        let rect = Rect::from_min_max(pos2(left, origin.y), pos2(left + width, bottom));
        let mut lane = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(rect)
                .id_salt(("seo.lane", index))
                .layout(Layout::top_down(Align::LEFT)),
        );
        lane.set_width(*width);
        lane.spacing_mut().item_spacing.y = gap;
        add(&mut lane, index);
        height = height.max(lane.min_rect().height());
        left += width + gap;
    }
    ui.advance_cursor_after_rect(Rect::from_min_size(
        origin,
        vec2(left - gap - origin.x, height),
    ));
}

fn muted(ui: &mut Ui, theme: &Theme, text: &str) {
    ui.add(
        egui::Label::new(
            RichText::new(text)
                .font(font_regular(theme.text.dense))
                .color(theme.colors.text_muted),
        )
        .wrap(),
    );
}

fn finding_rows(
    ui: &mut Ui,
    state: &SeoState,
    theme: &Theme,
    row: &SiteRow,
    rows: &[&SeoFindingRow],
    todo: &mut Vec<Do>,
) {
    let c = theme.colors;
    let row_h = theme.sizes.button + theme.space.s8;
    let linked = row.project.is_some();
    let heads: Vec<&str> = std::iter::once(if linked { FINDING_HEADS[0] } else { "" })
        .chain(FINDING_HEADS[1..].iter().copied())
        .collect();
    ui.spacing_mut().item_spacing.y = 0.0;
    let fr = if ui.available_width() < FINDING_NARROW {
        &FINDING_FR_NARROW
    } else {
        &FINDING_FR
    };
    kit::header_row(ui, theme, fr, 0.0, &heads);
    let full = state.selected_findings().len() >= FIX_FINDINGS_MAX;
    let mono = egui::FontId::monospace(theme.text.chip);
    for finding in rows.iter().take(NOTE_SHOWN) {
        let (rect, response) =
            ui.allocate_exact_size(vec2(ui.available_width(), row_h), Sense::click());
        let wide = rect.expand2(vec2(theme.space.s8, 0.0));
        let on = state.focused == Some(finding.id);
        ui.painter().rect_filled(
            wide,
            CornerRadius::same(theme.radii.r7),
            kit::state_fill(
                theme,
                Some(kit::interaction(&response)),
                if on {
                    c.selected
                } else {
                    egui::Color32::TRANSPARENT
                },
            ),
        );
        ui.painter()
            .hline(rect.x_range(), rect.top(), Stroke::new(1.0, c.border));
        let rule = clean(&finding.rule, NAME_CAP);
        let page = clean(&finding.url, URL_CAP);
        let detail = clean(&finding.detail, DETAIL_CAP);
        AgentControl::row(
            format!("seo.finding:{}", finding.id.0),
            format!("{rule} {page}"),
        )
        .selected(on)
        .attach(ui, &response);
        let cells = kit::split(rect, fr, 0.0, theme.space.s10);
        if linked {
            let ticked = state.checked.contains(&finding.id);
            let mut cell = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(cells[0])
                    .id_salt(("seo.finding.check", finding.id.0))
                    .layout(Layout::left_to_right(Align::Center)),
            );
            let id = format!("seo.finding.check:{}", finding.id.0);
            if Check::new(&id, "Select finding", ticked)
                .text("")
                .off((full && !ticked).then_some("at most 20 findings per fix branch"))
                .show(&mut cell, theme)
            {
                todo.push(Do::Check(finding.id));
            }
        }
        let small = font_regular(theme.text.small);
        let mut cut = false;
        for (cell, text, font, ink) in [
            (
                cells[1],
                severity_label(finding.severity),
                small.clone(),
                severity_ink(theme, finding.severity),
            ),
            (cells[2], rule.as_str(), mono.clone(), c.text),
            (cells[3], page.as_str(), mono.clone(), c.text),
            (cells[4], detail.as_str(), small, c.text_2),
        ] {
            cut |= crate::elide::paint_left(
                ui.painter(),
                cell.left_center(),
                text,
                font,
                ink,
                cell.width(),
            );
        }
        if response.clicked() {
            todo.push(Do::FocusFinding(finding.id));
        }
        if cut {
            response.on_hover_text(format!("{rule}  {page}  {detail}"));
        }
    }
}

fn findings_card(ui: &mut Ui, state: &SeoState, theme: &Theme, row: &SiteRow, todo: &mut Vec<Do>) {
    let c = theme.colors;
    let Some(check) = state.shown_check() else {
        return;
    };
    let rows = state.check_findings();
    let chosen = state.selected_findings().len();
    let issues = match check.state {
        CheckState::Issues(count) => count,
        _ => 0,
    };
    kit::card(ui, theme, None, theme.space.s14 as i8, |ui| {
        let mut note = match issues {
            0 => String::new(),
            1 => "1 issue".to_owned(),
            count => format!("{count} issues"),
        };
        if chosen > 0 {
            note.push_str(&format!(" \u{b7} {chosen} selected"));
        }
        titled(ui, theme, &clean(&check.label, NAME_CAP), &note, |ui| {
            if rows.is_empty() {
                return;
            }
            if row.project.is_some() {
                let label = if chosen == 0 {
                    FIX_WITH_AGENT.to_owned()
                } else {
                    format!("Fix {chosen} with agent")
                };
                if Btn::new("seo.fix.selected", &label)
                    .primary()
                    .small()
                    .protected()
                    .action(SEO_FIX_BRANCH)
                    .off(state.fix_selected_off(chosen))
                    .clicked(ui, theme)
                {
                    todo.push(Do::FixSelected);
                }
            }
            if Btn::new("seo.check.copy", "Copy")
                .small()
                .clicked(ui, theme)
            {
                todo.push(Do::CopyCheck);
            }
        });
        if let Some(message) = state.beside.get("check") {
            ui.label(
                RichText::new(message)
                    .font(font_regular(theme.text.meta))
                    .color(c.error),
            );
        }
        let empty = match check.state {
            CheckState::NotRun => "Run an audit to see what the crawler finds here.",
            CheckState::Pass => "The last audit found nothing to fix here.",
            CheckState::NeedsSource => {
                "This check needs a source that is not in this Forge yet. The crawler works without it."
            }
            CheckState::Issues(_)
                if state.waiting(|kind| {
                    matches!(
                        kind,
                        super::Pending::RuleFindings { .. } | super::Pending::Audit(_)
                    )
                }) =>
            {
                "Loading\u{2026}"
            }
            CheckState::Issues(_) => "These findings are in the Audit tab.",
        };
        if rows.is_empty() {
            ui.add_space(theme.space.s4);
            muted(ui, theme, empty);
            return;
        }
        finding_rows(ui, state, theme, row, &rows, todo);
        if rows.len() > NOTE_SHOWN || (issues as usize) > rows.len() {
            ui.add_space(theme.space.s6);
            if Btn::new("seo.check.all", &format!("All {issues} in the Audit tab"))
                .small()
                .clicked(ui, theme)
            {
                todo.push(Do::SetView(View::Audit));
            }
        }
        let seen = rows
            .iter()
            .find(|finding| Some(finding.id) == state.focused)
            .or(rows.first());
        ui.spacing_mut().item_spacing.y = theme.space.s2;
        if let Some(finding) = seen {
            let text = format!(
                "{}: {}",
                clean(&finding.url, URL_CAP),
                clean(&finding.detail, DETAIL_CAP)
            );
            fact(ui, theme, CRAWLER_SAW, &text);
        }
        if row.project.is_some() {
            let name = row.project_name.as_deref().map_or_else(
                || "the linked project".to_owned(),
                |name| clean(name, NAME_CAP),
            );
            fact(
                ui,
                theme,
                FIX_LANDS,
                &format!(
                    "A new branch in {name}. An agent session works on it; you review and merge. Nothing is pushed."
                ),
            );
        }
    });
}

fn fact(ui: &mut Ui, theme: &Theme, title: &str, text: &str) {
    ui.add_space(theme.space.s10);
    kit::row_line(ui, theme);
    ui.add_space(theme.space.s10);
    ui.label(
        RichText::new(title)
            .font(font_regular(theme.text.small))
            .color(theme.colors.text_muted),
    );
    ui.add(
        egui::Label::new(
            RichText::new(text)
                .font(font_regular(theme.text.dense))
                .color(theme.colors.text_2),
        )
        .wrap(),
    );
}

fn others_card(ui: &mut Ui, state: &SeoState, theme: &Theme, row: &SiteRow, todo: &mut Vec<Do>) {
    let rows = state.other_findings();
    let Some(audit) = state.audit.as_ref().filter(|_| !rows.is_empty()) else {
        return;
    };
    let summary = &audit.summary;
    let all = (summary.errors + summary.warnings + summary.notices) as usize;
    let issues = match state.shown_check().map(|check| check.state) {
        Some(CheckState::Issues(count)) => count as usize,
        _ => 0,
    };
    let more = all.saturating_sub(issues).max(rows.len());
    kit::card(ui, theme, None, theme.space.s14 as i8, |ui| {
        let note = format!(
            "{} of {more} more, errors first",
            rows.len().min(NOTE_SHOWN)
        );
        titled(ui, theme, OTHER_FINDINGS, &note, |ui| {
            if Btn::new("seo.open_audit", OPEN_AUDIT)
                .small()
                .quiet()
                .clicked(ui, theme)
            {
                todo.push(Do::SetView(View::Audit));
            }
        });
        finding_rows(ui, state, theme, row, &rows, todo);
    });
}

fn titled(ui: &mut Ui, theme: &Theme, title: &str, note: &str, right: impl FnOnce(&mut Ui)) {
    ui.horizontal(|ui| {
        ui.set_min_height(theme.sizes.button);
        kit::right(ui, |ui| {
            ui.spacing_mut().item_spacing.x = theme.space.s8;
            right(ui);
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                let mut job = egui::text::LayoutJob::default();
                job.append(
                    title,
                    0.0,
                    egui::TextFormat::simple(kit::section_font(theme), theme.colors.text),
                );
                if !note.is_empty() {
                    job.append(
                        note,
                        theme.space.s10,
                        egui::TextFormat::simple(
                            font_regular(theme.text.small),
                            theme.colors.text_muted,
                        ),
                    );
                }
                ui.add(egui::Label::new(job).truncate());
            });
        });
    });
}

fn sources_card(ui: &mut Ui, state: &SeoState, theme: &Theme) {
    let c = theme.colors;
    let Some(view) = &state.view else {
        return;
    };
    kit::card(ui, theme, None, theme.space.s14 as i8, |ui| {
        titled(ui, theme, SEARCH_RESULTS, SOURCES_NOTE, |_| {});
        ui.spacing_mut().item_spacing.y = 0.0;
        for tile in &view.tiles {
            tile_row(ui, theme, tile);
        }
        ui.painter().hline(
            ui.available_rect_before_wrap().x_range(),
            ui.cursor().top(),
            Stroke::new(1.0, c.border),
        );
        ui.add_space(theme.space.s10);
        Btn::new("seo.connect_google", CONNECT_GOOGLE)
            .small()
            .disabled(NOT_YET)
            .clicked(ui, theme);
    });
}

fn tile_row(ui: &mut Ui, theme: &Theme, tile: &TileRow) {
    let c = theme.colors;
    let (rect, _) = ui.allocate_exact_size(
        vec2(ui.available_width(), theme.sizes.button + theme.space.s4),
        Sense::hover(),
    );
    ui.painter()
        .hline(rect.x_range(), rect.top(), Stroke::new(1.0, c.border));
    let value = tile.value.as_deref().map(|value| clean(value, 12));
    let cells = kit::split(rect, &[1.0, 1.2, 0.35], 0.0, theme.space.s8);
    kit::cell(
        ui,
        cells[0],
        &clean(&tile.label, NAME_CAP),
        font_regular(theme.text.dense),
        c.text,
    );
    kit::cell(
        ui,
        cells[1],
        &clean(&tile.source, NAME_CAP),
        font_regular(theme.text.small),
        c.text_muted,
    );
    ui.painter().text(
        cells[2].right_center(),
        Align2::RIGHT_CENTER,
        value.as_deref().unwrap_or("\u{2014}"),
        font_semibold(theme.text.dense),
        if value.is_some() {
            c.text
        } else {
            c.text_muted
        },
    );
}

fn automations_card(ui: &mut Ui, theme: &Theme, todo: &mut Vec<Do>) {
    kit::card(ui, theme, None, theme.space.s14 as i8, |ui| {
        kit::section_title(ui, theme, AUTOMATIONS_HEAD);
        ui.spacing_mut().item_spacing.y = theme.space.s8;
        muted(ui, theme, AUTOMATIONS_NOTE);
        if Btn::new("seo.automations.open", "Open in Automations")
            .small()
            .clicked(ui, theme)
        {
            todo.push(Do::OpenAutomations);
        }
    });
}

fn notice(ui: &mut Ui, theme: &Theme, text: &str, add: impl FnOnce(&mut Ui)) {
    let c = theme.colors;
    kit::card_frame(theme, Some(c.border_strong))
        .fill(c.surface)
        .inner_margin(Margin::symmetric(
            theme.space.s14 as i8,
            theme.space.s12 as i8,
        ))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                kit::right(ui, |ui| {
                    add(ui);
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        ui.add(
                            egui::Label::new(
                                RichText::new(text)
                                    .font(font_regular(theme.text.card_title))
                                    .color(c.text),
                            )
                            .wrap(),
                        );
                    });
                });
            });
        });
}

fn card_head(ui: &mut Ui, theme: &Theme, title: &str, right: impl FnOnce(&mut Ui)) {
    ui.horizontal(|ui| {
        ui.set_min_height(theme.sizes.button);
        kit::section_title(ui, theme, title);
        kit::right(ui, right);
    });
}

fn keywords_card(ui: &mut Ui, state: &mut SeoState, theme: &Theme, todo: &mut Vec<Do>) {
    let c = theme.colors;
    kit::card(ui, theme, None, theme.space.s14 as i8, |ui| {
        card_head(ui, theme, TRACKED_KEYWORDS, |ui| {
            if Btn::new("seo.keyword.new", "+ Add")
                .small()
                .selected(state.keyword_form.open)
                .clicked(ui, theme)
            {
                todo.push(Do::KeywordFormOpen);
            }
        });
        ui.add_space(theme.space.s6);
        if state.keyword_form.open {
            super::tabs::keyword_form(ui, state, theme, todo);
            ui.add_space(theme.space.s6);
        }
        if state.keywords.is_empty() {
            ui.label(
                RichText::new("No keywords tracked yet")
                    .font(font_regular(theme.text.dense))
                    .color(c.text_muted),
            );
        } else {
            keyword_table(
                ui,
                theme,
                &state.keywords[..state.keywords.len().min(NOTE_SHOWN)],
            );
            if state.keywords.len() > NOTE_SHOWN
                && Btn::new(
                    "seo.keywords.all",
                    &format!("All {} keywords", state.keywords.len()),
                )
                .small()
                .clicked(ui, theme)
            {
                todo.push(Do::SetView(View::Keywords));
            }
        }
        if let Some(message) = state.beside.get("keywords") {
            ui.label(
                RichText::new(message)
                    .font(font_regular(theme.text.meta))
                    .color(c.error),
            );
        }
        ui.add_space(theme.space.s6);
        ui.label(
            RichText::new(KEYWORDS_NOTE)
                .font(font_regular(theme.text.small))
                .color(c.text_muted),
        );
    });
}

const KEYWORD_HEADS: [&str; 4] = ["Keyword", "Position", "Change", "Page"];
const KEYWORD_FR: [f32; 4] = [2.0, 1.0, 1.0, 1.4];
const KEYWORD_SETS: [&[usize]; 3] = [&[0, 1, 2, 3], &[0, 1, 3], &[0, 3]];

fn keyword_columns(width: f32, gap: f32, page: f32) -> &'static [usize] {
    let fits = |set: &&[usize]| {
        let total: f32 = set.iter().map(|&at| KEYWORD_FR[at]).sum();
        let room = width - gap * set.len().saturating_sub(1) as f32;
        room * KEYWORD_FR[3] / total >= page
    };
    KEYWORD_SETS
        .into_iter()
        .find(fits)
        .unwrap_or(KEYWORD_SETS[2])
}

pub fn position_text(row: &KeywordRow) -> (String, String) {
    let position = row
        .position
        .map_or("\u{2014}".to_owned(), |value| value.to_string());
    let change = match row.change {
        None => "\u{2014}".to_owned(),
        Some(0) => "0".to_owned(),
        Some(value) if value > 0 => format!("+{value}"),
        Some(value) => value.to_string(),
    };
    (position, change)
}

fn keyword_table(ui: &mut Ui, theme: &Theme, rows: &[KeywordRow]) {
    let c = theme.colors;
    let mono = egui::FontId::monospace(theme.text.chip);
    let pages: Vec<String> = rows
        .iter()
        .map(|row| {
            row.page
                .as_deref()
                .map_or(String::new(), |page| clean(page, TITLE_CAP))
        })
        .collect();
    let longest = pages.iter().fold(0.0_f32, |most, page| {
        let galley = ui
            .painter()
            .layout_no_wrap(page.clone(), mono.clone(), c.text_2);
        most.max(galley.size().x)
    });
    let shown = keyword_columns(ui.available_width(), theme.space.s10, longest.ceil());
    let fr: Vec<f32> = shown.iter().map(|&at| KEYWORD_FR[at]).collect();
    let heads: Vec<&str> = shown.iter().map(|&at| KEYWORD_HEADS[at]).collect();
    kit::header_row(ui, theme, &fr, 0.0, &heads);
    for (row, page) in rows.iter().zip(&pages) {
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), ROW_H), Sense::hover());
        let cells = kit::split(rect, &fr, 0.0, theme.space.s10);
        let (position, change) = position_text(row);
        let keyword = clean(&row.keyword, super::KEYWORD_CAP);
        for (cell, &at) in cells.into_iter().zip(shown) {
            let (text, font, ink) = match at {
                0 => (&keyword, font_regular(theme.text.dense), c.text),
                1 => (&position, font_regular(theme.text.dense), c.text_2),
                2 => (&change, font_regular(theme.text.dense), c.text_2),
                _ => (page, mono.clone(), c.text_2),
            };
            kit::cell(ui, cell, text, font, ink);
        }
    }
}

pub fn check_text(theme: &Theme, check: &CheckRow) -> (egui::Color32, String, egui::Color32) {
    let c = theme.colors;
    match check.state {
        CheckState::NotRun => (c.text_muted, clean(&check.how, NAME_CAP), c.text_muted),
        CheckState::Pass => (c.ok, "ok".to_owned(), c.text_muted),
        CheckState::Issues(1) => (c.warn, "1 issue".to_owned(), c.warn),
        CheckState::Issues(count) => (c.warn, format!("{count} issues"), c.warn),
        CheckState::NeedsSource => (c.dot_idle, "needs a source".to_owned(), c.text_muted),
    }
}

fn audit_card(ui: &mut Ui, state: &SeoState, theme: &Theme, row: &SiteRow, todo: &mut Vec<Do>) {
    let c = theme.colors;
    let running = state.running();
    let status = match &row.last_audit {
        None => "not run yet".to_owned(),
        Some(audit) if audit.state == AuditState::Running => "running\u{2026}".to_owned(),
        Some(audit) => format!(
            "{} \u{b7} {} findings",
            ago_label(audit.finished_ms.unwrap_or(audit.started_ms), now_ms()),
            audit.errors + audit.warnings + audit.notices
        ),
    };
    kit::card(ui, theme, None, theme.space.s14 as i8, |ui| {
        card_head(ui, theme, SITE_AUDIT, |ui| {
            ui.label(
                RichText::new(status)
                    .font(font_regular(theme.text.small))
                    .color(c.text_muted),
            );
        });
        ui.add_space(theme.space.s6);
        match &state.view {
            Some(view) => {
                let shown = state.shown_check().map(|check| check.group.as_str());
                ui.spacing_mut().item_spacing.y = 0.0;
                for check in &view.checks {
                    let on = shown == Some(check.group.as_str());
                    if check_row(ui, theme, check, on) {
                        todo.push(Do::PickCheck(check.group.clone()));
                    }
                }
            }
            None => {
                ui.label(
                    RichText::new("Loading\u{2026}")
                        .font(font_regular(theme.text.dense))
                        .color(c.text_muted),
                );
            }
        }
        if let Some(message) = state.beside.get("audit") {
            ui.label(
                RichText::new(message)
                    .font(font_regular(theme.text.meta))
                    .color(c.error),
            );
        }
        ui.add_space(theme.space.s10);
        let fixable = state.fixable();
        let no_audit = (!state.has_finished_audit()).then_some(NEEDS_AUDIT);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = theme.space.s8;
            if Btn::new("seo.audit.run", RUN_AUDIT)
                .action(SEO_AUDIT_RUN)
                .off(running.then_some(AUDIT_RUNNING))
                .clicked(ui, theme)
            {
                todo.push(Do::RunAudit);
            }
            if row.project.is_some() {
                let off = if running {
                    Some(AUDIT_RUNNING)
                } else if no_audit.is_some() {
                    no_audit
                } else if fixable.is_empty() {
                    Some(NEEDS_FINDINGS)
                } else {
                    None
                };
                if Btn::new("seo.fix.agent", FIX_WITH_AGENT)
                    .protected()
                    .action(SEO_FIX_BRANCH)
                    .off(off)
                    .clicked(ui, theme)
                {
                    todo.push(Do::FixAgent);
                }
            } else {
                if Btn::new("seo.export", EXPORT_FINDINGS)
                    .off(no_audit)
                    .clicked(ui, theme)
                {
                    todo.push(Do::Export);
                }
                if Btn::new("seo.copy_task", COPY_AS_TASK)
                    .off(no_audit)
                    .clicked(ui, theme)
                {
                    todo.push(Do::CopyTask);
                }
            }
        });
        if row.project.is_none() {
            ui.add_space(theme.space.s10);
            kit::card_frame(theme, Some(c.border_strong))
                .fill(c.bg)
                .inner_margin(Margin::symmetric(
                    theme.space.s10 as i8,
                    theme.space.s8 as i8,
                ))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(
                        RichText::new(MONITOR_NOTE)
                            .font(font_regular(theme.text.small))
                            .color(c.text_muted),
                    );
                    ui.add_space(theme.space.s6);
                    if Btn::new("seo.link.note", LINK_PROJECT)
                        .small()
                        .protected()
                        .action(SEO_SITE_LINK)
                        .clicked(ui, theme)
                    {
                        todo.push(Do::LinkOpen(Some(row.id)));
                    }
                });
        }
        if let Some(fix) = state.last_fix.as_ref().filter(|fix| fix.site == row.id) {
            ui.add_space(theme.space.s10);
            ui.label(
                RichText::new(format!(
                    "Branch {} \u{b7} {} findings \u{b7} nothing is pushed",
                    fix.branch, fix.findings
                ))
                .font(font_regular(theme.text.small))
                .color(c.text_2),
            );
            if Btn::new("seo.fix.open_session", "Open session")
                .small()
                .clicked(ui, theme)
            {
                todo.push(Do::OpenSession(fix.card));
            }
        }
        if let Some(message) = state.beside.get("fix") {
            ui.label(
                RichText::new(message)
                    .font(font_regular(theme.text.meta))
                    .color(c.error),
            );
        }
    });
}

fn check_row(ui: &mut Ui, theme: &Theme, check: &CheckRow, on: bool) -> bool {
    let c = theme.colors;
    let row_h = theme.sizes.button + theme.space.s4;
    let (rect, response) =
        ui.allocate_exact_size(vec2(ui.available_width(), row_h), Sense::click());
    ui.painter().rect_filled(
        rect.expand2(vec2(theme.space.s8, 0.0)),
        CornerRadius::same(theme.radii.r7),
        kit::state_fill(
            theme,
            Some(kit::interaction(&response)),
            if on {
                c.selected
            } else {
                egui::Color32::TRANSPARENT
            },
        ),
    );
    AgentControl::row(
        format!("seo.check:{}", check.group),
        clean(&check.label, NAME_CAP),
    )
    .selected(on)
    .attach(ui, &response);
    let (dot, text, ink) = check_text(theme, check);
    let mid = rect.center().y;
    let at = pos2(rect.left() + theme.space.s4 + 3.0, mid);
    if check.state == CheckState::NotRun {
        ui.painter()
            .circle_stroke(at, theme.sizes.chip_dot / 2.0, Stroke::new(1.0, dot));
    } else {
        ui.painter()
            .circle_filled(at, theme.sizes.chip_dot / 2.0, dot);
    }
    let note_font = font_regular(theme.text.chip);
    let name = clean(&check.label, NAME_CAP);
    let name_font = font_regular(theme.text.base);
    let name_left = rect.left() + theme.space.s18;
    let name_width = ui
        .painter()
        .layout_no_wrap(name.clone(), name_font.clone(), c.text)
        .size()
        .x;
    let note_room = (rect.right() - name_left - name_width - theme.space.s8).max(0.0);
    let short = text
        .rsplit_once(" \u{b7} ")
        .map(|(head, _)| head)
        .filter(|_| check.state == CheckState::NeedsSource);
    let note = crate::elide::one_line(
        ui.painter(),
        short.unwrap_or(&text),
        note_font,
        ink,
        note_room,
    );
    let note_left = rect.right() - note.size().x;
    let name_elided = crate::elide::paint_left(
        ui.painter(),
        pos2(name_left, mid),
        &name,
        name_font,
        c.text,
        note_left - theme.space.s8 - name_left,
    );
    let note_elided = note.elided;
    ui.painter()
        .galley(pos2(note_left, mid - note.size().y / 2.0), note, ink);
    let clicked = response.clicked();
    if name_elided || note_elided || short.is_some() {
        response.on_hover_text(format!("{name}  {text}"));
    }
    clicked
}

pub fn side(ui: &mut Ui, state: &SeoState, theme: &Theme) -> Vec<Do> {
    let c = theme.colors;
    let rect = ui.max_rect();
    let head = AUTOMATIONS_HEAD.to_owned();
    let head_font = kit::section_font(theme);
    let link_font = font_regular(theme.text.small);
    let link_text = "Open in Automations \u{2192}";
    let width = |text: &str, font: egui::FontId| {
        ui.painter()
            .layout_no_wrap(text.to_owned(), font, c.text_muted)
            .size()
            .x
    };
    let (head_width, link_width) = (
        width(&head, head_font.clone()),
        width(link_text, link_font.clone()),
    );
    let room = rect.width() - 2.0 * theme.space.s16;
    let own_row = head_width + theme.space.s12 + link_width > room;
    ui.painter().text(
        pos2(rect.left() + theme.space.s16, rect.top() + theme.space.s22),
        Align2::LEFT_CENTER,
        head,
        head_font,
        c.text,
    );
    let link_top = if own_row {
        rect.top() + theme.space.s22 + theme.space.s10
    } else {
        rect.top() + theme.space.s14
    };
    let link_left = if own_row {
        rect.left() + theme.space.s16
    } else {
        rect.right() - link_width - theme.space.s16
    };
    let link = Rect::from_min_size(pos2(link_left, link_top), vec2(link_width.min(room), 16.0));
    let response = ui.interact(
        link.expand(theme.space.s4),
        ui.scope_id().with("seo.automations.open"),
        Sense::click(),
    );
    AgentControl::button("seo.automations.open", "Open in Automations").attach(ui, &response);
    let link_ink = if response.hovered() {
        c.text_strong
    } else {
        c.text_muted
    };
    if response.hovered() || response.is_pointer_button_down_on() {
        ui.painter().rect_filled(
            link.expand(theme.space.s4),
            CornerRadius::same(theme.radii.r6),
            if response.is_pointer_button_down_on() {
                c.selected
            } else {
                c.hover
            },
        );
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    crate::elide::paint_left(
        ui.painter(),
        link.left_center(),
        link_text,
        link_font,
        link_ink,
        link.width(),
    );
    let content_top = if own_row { 56.0 } else { 40.0 };
    let mut inner = ui.new_child(egui::UiBuilder::new().max_rect(Rect::from_min_max(
        pos2(rect.left() + theme.space.s16, rect.top() + content_top),
        pos2(rect.right() - theme.space.s16, rect.bottom()),
    )));
    inner.spacing_mut().item_spacing.y = theme.space.s14;
    inner.label(
        RichText::new(AUTOMATIONS_NOTE)
            .font(font_regular(theme.text.dense))
            .color(c.text_muted),
    );
    let (title, body) = if state.current().is_some_and(|row| row.project.is_none()) {
        (MONITOR_HEAD, MONITOR_BODY)
    } else {
        (HOW_FIXES_LAND, HOW_FIXES_BODY)
    };
    kit::card_frame(theme, Some(c.border_strong))
        .fill(c.surface)
        .inner_margin(Margin::same(theme.space.s10 as i8 + 1))
        .show(&mut inner, |ui| {
            ui.set_width(ui.available_width());
            ui.label(
                RichText::new(title)
                    .font(font_semibold(theme.text.base))
                    .color(c.text),
            );
            ui.label(
                RichText::new(body)
                    .font(font_regular(theme.text.dense))
                    .color(c.text_muted),
            );
        });
    if response.clicked() {
        return vec![Do::OpenAutomations];
    }
    Vec::new()
}
