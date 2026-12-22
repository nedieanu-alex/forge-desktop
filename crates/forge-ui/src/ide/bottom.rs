use egui::{Align2, CornerRadius, Pos2, Rect, RichText, Sense, Stroke, Ui, vec2};

use crate::agent::AgentPort;
use crate::drive::AgentControl;
use crate::ide::scm::ScmPanel;
use crate::ide::scm::graph::GraphAction;
use crate::ide::terminal_view::TerminalView;
use crate::theme::{Theme, font_medium, font_regular};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum BottomTab {
    #[default]
    Terminal,
    Problems,
    Tests,
    Output,
    GitGraph,
}

impl BottomTab {
    pub const ALL: [BottomTab; 5] = [
        BottomTab::Terminal,
        BottomTab::Problems,
        BottomTab::Tests,
        BottomTab::Output,
        BottomTab::GitGraph,
    ];

    pub fn label(self) -> &'static str {
        match self {
            BottomTab::Terminal => "Terminal",
            BottomTab::Problems => "Problems",
            BottomTab::Tests => "Tests",
            BottomTab::Output => "Output",
            BottomTab::GitGraph => "Git graph",
        }
    }

    pub fn slug(self) -> &'static str {
        match self {
            BottomTab::Terminal => "terminal",
            BottomTab::Problems => "problems",
            BottomTab::Tests => "tests",
            BottomTab::Output => "output",
            BottomTab::GitGraph => "git-graph",
        }
    }
}

fn shown_label(item: BottomTab, sample_mode: bool, short: bool) -> &'static str {
    match item {
        BottomTab::Problems if sample_mode => "Problems 0",
        BottomTab::GitGraph if short => "Graph",
        other => other.label(),
    }
}

fn tab_pad(theme: &Theme, level: usize) -> f32 {
    match level {
        0 | 1 => theme.space.s10,
        2 => theme.space.s6,
        _ => theme.space.s4,
    }
}

fn tab_level(ui: &Ui, theme: &Theme, sample_mode: bool, room: f32) -> usize {
    let gap = theme.space.s4;
    let fits = |level: usize| {
        let total: f32 = BottomTab::ALL
            .iter()
            .map(|item| {
                let label = shown_label(*item, sample_mode, level > 0);
                let width = ui
                    .painter()
                    .layout_no_wrap(
                        label.to_owned(),
                        font_medium(theme.text.button),
                        theme.colors.text_muted,
                    )
                    .size()
                    .x;
                width + tab_pad(theme, level) * 2.0 + gap
            })
            .sum();
        total <= room
    };
    (0..3).find(|level| fits(*level)).unwrap_or(3)
}

fn tab(
    ui: &mut Ui,
    theme: &Theme,
    active: bool,
    id: &str,
    label: &str,
    shown: (&str, f32),
) -> bool {
    let c = theme.colors;
    let (shown, pad) = shown;
    let font = if active {
        font_medium(theme.text.button)
    } else {
        font_regular(theme.text.button)
    };
    let galley = ui
        .painter()
        .layout_no_wrap(shown.to_owned(), font.clone(), c.text_muted);
    let width = galley.size().x + pad * 2.0;
    let (rect, response) =
        ui.allocate_exact_size(vec2(width, theme.sizes.bottom_tab), Sense::click());
    if active {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(theme.radii.r7), c.surface);
    } else if response.hovered() {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(theme.radii.r7), c.hover);
    }
    ui.painter().text(
        rect.center(),
        Align2::CENTER_CENTER,
        shown,
        font,
        if active { c.text } else { c.text_muted },
    );
    AgentControl::tab(id, label)
        .selected(active)
        .attach(ui, &response);
    response.clicked()
}

fn terminal_sample(ui: &mut Ui, theme: &Theme) {
    let c = theme.colors;
    let mono = egui::FontId::monospace(theme.text.terminal);
    ui.add_space(theme.space.s8);
    ui.horizontal(|ui| {
        ui.label(
            RichText::new("~/acmeweb-v2")
                .font(mono.clone())
                .color(theme.ansi.green),
        );
        ui.label(
            RichText::new(" $ npm test -- pager")
                .font(mono.clone())
                .color(c.text_2),
        );
    });
    for (text, color) in [
        ("  ✓ shows 10 posts on page 1 (12 ms)", c.text_muted),
        ("  ✓ reads ?page=2 from the URL (8 ms)", c.text_muted),
        ("  ✓ hides Next on the last page (5 ms)", c.text_muted),
    ] {
        ui.label(RichText::new(text).font(mono.clone()).color(color));
    }
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        ui.label(RichText::new("Tests:  ").font(mono.clone()).color(c.text_2));
        ui.label(RichText::new("3 passed").font(mono.clone()).color(c.ok));
        ui.label(RichText::new(", 3 total").font(mono).color(c.text_2));
    });
}

fn empty_line(ui: &mut Ui, theme: &Theme, text: &str) {
    ui.add_space(theme.space.s18);
    ui.label(
        RichText::new(text)
            .font(font_regular(theme.text.small))
            .color(theme.colors.text_muted),
    );
}

fn output_lines(ui: &mut Ui, theme: &Theme, terminal: &TerminalView) {
    let lines = terminal.dev_output_lines();
    if lines.is_empty() {
        empty_line(
            ui,
            theme,
            "No output yet · start the dev server or run a command",
        );
        return;
    }
    let mono = egui::FontId::monospace(theme.text.terminal);
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .stick_to_bottom(true)
        .show(ui, |ui| {
            ui.add_space(theme.space.s8);
            for line in lines.iter().rev().take(200).rev() {
                ui.label(
                    RichText::new(line)
                        .font(mono.clone())
                        .color(theme.colors.text_2),
                );
            }
        });
}

#[allow(clippy::too_many_arguments)]
pub fn show_bottom_panel(
    ui: &mut Ui,
    theme: &Theme,
    rect: Rect,
    active_tab: &mut BottomTab,
    terminal: &mut TerminalView,
    project_name: Option<&str>,
    sample_mode: bool,
    port: Option<&mut dyn AgentPort>,
) {
    show_bottom_panel_with(
        ui,
        theme,
        rect,
        active_tab,
        terminal,
        project_name,
        sample_mode,
        port,
        None,
    );
}

#[allow(clippy::too_many_arguments)]
pub fn show_bottom_panel_with(
    ui: &mut Ui,
    theme: &Theme,
    rect: Rect,
    active_tab: &mut BottomTab,
    terminal: &mut TerminalView,
    project_name: Option<&str>,
    sample_mode: bool,
    port: Option<&mut dyn AgentPort>,
    mut scm: Option<&mut ScmPanel>,
) -> Option<GraphAction> {
    if let Some(scm) = scm.as_deref_mut() {
        let on_graph = *active_tab == BottomTab::GitGraph;
        if on_graph && !scm.graph.wanted {
            scm.graph.error = None;
        }
        scm.graph.wanted = on_graph;
    }
    let mut port = port;
    let c = theme.colors;
    ui.painter().rect_filled(rect, CornerRadius::ZERO, c.panel);
    let tabs_rect = Rect::from_min_max(
        rect.min,
        Pos2::new(rect.right(), rect.top() + theme.sizes.bottom_strip),
    );
    let mut tabs_ui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(tabs_rect)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    tabs_ui.add_space(theme.space.s8);
    tabs_ui.spacing_mut().item_spacing.x = 0.0;
    let tab_gap = theme.space.s4;
    let plus_room = theme.space.s12
        + theme.space.s8
        + 2.0 * tabs_ui.spacing().button_padding.x
        + crate::theme::text_width(tabs_ui.painter(), "+", font_medium(theme.text.meta));
    let level = tab_level(
        &tabs_ui,
        theme,
        sample_mode,
        rect.width() - theme.space.s8 - plus_room,
    );
    for item in BottomTab::ALL {
        let label = shown_label(item, sample_mode, false);
        let shown = shown_label(item, sample_mode, level > 0);
        if tab(
            &mut tabs_ui,
            theme,
            *active_tab == item,
            &format!("bottom.tab.{}", item.slug()),
            label,
            (shown, tab_pad(theme, level)),
        ) {
            *active_tab = item;
        }
        tabs_ui.add_space(tab_gap);
    }
    let strip_left = tabs_ui.min_rect().right() + theme.space.s8;
    let strip_rect = Rect::from_min_max(
        Pos2::new(strip_left.min(rect.right()), tabs_rect.top()),
        tabs_rect.max,
    );
    let mut strip_ui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(strip_rect)
            .layout(egui::Layout::right_to_left(egui::Align::Center)),
    );
    strip_ui.shrink_clip_rect(strip_rect);
    let picked = strip_ui.scope(|ui| {
        ui.add_space(theme.space.s12);
        if *active_tab == BottomTab::GitGraph {
            ui.label(
                RichText::new("All branches, heads included")
                    .font(font_regular(theme.text.small))
                    .color(c.text_muted),
            );
            return false;
        }
        if sample_mode {
            let shell = project_name.unwrap_or("project");
            ui.add(
                egui::Label::new(
                    RichText::new(format!("bash · {shell} +"))
                        .font(font_regular(theme.text.meta))
                        .color(c.text_muted),
                )
                .truncate(),
            );
        } else if let Some(port) = port.as_deref_mut() {
            return terminal.show_tab_strip(ui, theme, project_name, strip_rect.width(), port);
        } else {
            ui.label(
                RichText::new("shell · project")
                    .font(font_regular(theme.text.meta))
                    .color(c.text_muted),
            );
        }
        false
    });
    if picked.inner {
        *active_tab = BottomTab::Terminal;
    }
    ui.painter().hline(
        rect.x_range(),
        tabs_rect.bottom() - 0.5,
        Stroke::new(1.0, c.border),
    );

    let body = Rect::from_min_max(Pos2::new(rect.left(), tabs_rect.bottom()), rect.max);
    let mut body_ui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(body)
            .layout(egui::Layout::top_down(egui::Align::LEFT)),
    );
    body_ui.set_clip_rect(body.intersect(ui.clip_rect()));
    if *active_tab == BottomTab::Terminal && !sample_mode {
        if let Some(port) = port {
            terminal.show(&mut body_ui, theme, body, port);
        } else {
            empty_line(&mut body_ui, theme, "Terminal needs a daemon connection");
        }
        return None;
    }
    if *active_tab == BottomTab::GitGraph {
        return match scm {
            Some(scm) => scm.show_graph(&mut body_ui, theme),
            None => {
                empty_line(&mut body_ui, theme, "Open a project to see its history");
                None
            }
        };
    }
    body_ui.add_space(theme.space.s4);
    body_ui.horizontal(|ui| {
        ui.add_space(theme.space.s12);
        ui.vertical(|ui| match *active_tab {
            BottomTab::Terminal => terminal_sample(ui, theme),
            BottomTab::Problems => empty_line(
                ui,
                theme,
                "No problems · language-server diagnostics are not wired yet",
            ),
            BottomTab::Tests => {
                empty_line(ui, theme, "No test run yet · test running is not wired yet")
            }
            BottomTab::Output => output_lines(ui, theme, terminal),
            BottomTab::GitGraph => {}
        });
    });
    None
}
