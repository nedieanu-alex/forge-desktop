use std::collections::BTreeMap;

use egui::text::{LayoutJob, TextFormat};
use egui::{CornerRadius, Frame, Margin, Rect, RichText, Sense, Stroke, Ui, pos2, vec2};
use forge_core::engine::{EngineKind, TokenUsage};

use crate::drive::AgentControl;
use crate::kit::StateDot;
use crate::theme::{Theme, font_regular, font_semibold};
use crate::transcript::copy::{copy_icon, copy_labelled};
use crate::transcript::heads_block::{self, HeadsEnv};
use crate::transcript::lessons::{self, LearnedRow};
use crate::transcript::markdown::{MdDoc, MdEnv, estimate_height, render_markdown_in};
use crate::transcript::missing::{self, Gap, MissingNote};
use crate::transcript::paths::PathChecker;
use crate::transcript::tool_kind::{ToolKind, ordered_kinds};
use crate::transcript::tool_label::tool_label;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolCallRow {
    pub id: String,
    pub name: String,
    pub kind: ToolKind,
    pub starts_head: bool,
    pub input: String,
    pub output: Option<String>,
    pub is_error: bool,
    pub started_ms: i64,
    pub ended_ms: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolGroup {
    pub calls: Vec<ToolCallRow>,
    pub expanded: bool,
}

impl ToolGroup {
    pub fn counts(&self) -> BTreeMap<ToolKind, usize> {
        let mut counts = BTreeMap::new();
        for call in &self.calls {
            *counts.entry(call.kind).or_insert(0) += 1;
        }
        counts
    }

    pub fn duration_ms(&self) -> i64 {
        let Some(start) = self.calls.iter().map(|c| c.started_ms).min() else {
            return 0;
        };
        let end = self
            .calls
            .iter()
            .filter_map(|c| c.ended_ms)
            .max()
            .unwrap_or(start);
        end.saturating_sub(start).max(0)
    }

    pub fn summary(&self) -> String {
        let (title, detail) = self.parts();
        joined(&title, &detail)
    }

    pub fn started_heads(&self) -> usize {
        self.calls.iter().filter(|call| call.starts_head).count()
    }

    pub fn is_delegation(&self) -> bool {
        !self.calls.is_empty()
            && self
                .calls
                .iter()
                .all(|call| call.kind == ToolKind::Delegate)
    }

    pub fn parts(&self) -> (String, String) {
        let counts = self.counts();
        let total = self.calls.len();
        let seconds = self.duration_ms() as f32 / 1000.0;
        if self.is_delegation() {
            let started = self.started_heads();
            let title = if started > 0 {
                format!("Started {}", plural(started, "head", "heads"))
            } else {
                "Worked with the heads".to_owned()
            };
            let calls = plural(total, "tool call", "tool calls");
            let detail = if seconds < 0.5 {
                calls
            } else {
                format!("{calls} · {seconds:.0} s")
            };
            return (title, detail);
        }
        let edits = counts.get(&ToolKind::Edit).copied().unwrap_or(0);
        let commands = counts.get(&ToolKind::Command).copied().unwrap_or(0);
        let exploration = counts
            .iter()
            .filter(|(kind, _)| kind.is_exploration())
            .map(|(_, count)| *count)
            .sum::<usize>();
        let title = if edits == total && total > 0 {
            format!("Edited {}", plural(edits, "file", "files"))
        } else if commands == total && total > 0 {
            format!("Ran {}", plural(commands, "command", "commands"))
        } else if exploration == total && total > 0 {
            "Explored the code".to_owned()
        } else {
            format!("Used {}", plural(total, "tool", "tools"))
        };
        let time = (seconds >= 0.05).then(|| format!("{seconds:.1} s"));
        if (edits == total || commands == total) && total > 0 {
            return (title, time.unwrap_or_default());
        }
        if let [only] = self.calls.as_slice()
            && only.kind == ToolKind::Other
        {
            return (tool_label(&only.name), time.unwrap_or_default());
        }
        let parts = ordered_kinds()
            .into_iter()
            .filter_map(|kind| {
                let count = counts.get(&kind).copied().unwrap_or(0);
                (count > 0).then(|| {
                    let noun = kind.noun();
                    let plural = if noun.ends_with('h') || noun.ends_with('y') {
                        match noun {
                            "index query" => "index queries",
                            "search" => "searches",
                            _ => noun,
                        }
                    } else {
                        match noun {
                            "file read" => "file reads",
                            "file edit" => "file edits",
                            "command" => "commands",
                            "tool call" => "tool calls",
                            other => other,
                        }
                    };
                    format_count(count, noun, plural)
                })
            })
            .collect::<Vec<_>>()
            .join(", ");
        let detail = match time {
            Some(time) => format!("{parts} · {time}"),
            None => parts,
        };
        (title, detail)
    }
}

fn joined(title: &str, detail: &str) -> String {
    if detail.is_empty() {
        title.to_owned()
    } else {
        format!("{title} · {detail}")
    }
}

fn plural(count: usize, one: &'static str, many: &'static str) -> String {
    if count == 1 {
        format!("1 {one}")
    } else {
        format!("{count} {many}")
    }
}

fn format_count(count: usize, one: &'static str, many: &'static str) -> String {
    if count == 1 {
        format!("1 {one}")
    } else {
        format!("{count} {many}")
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanStep {
    pub text: String,
    pub done: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoticeKind {
    Info,
    Error,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Block {
    User {
        text: String,
        images: Vec<std::path::PathBuf>,
        rewound: bool,
    },
    Assistant {
        doc: MdDoc,
        rewound: bool,
    },
    Thinking {
        text: String,
        rewound: bool,
        expanded: bool,
        live: bool,
    },
    ToolGroup {
        group: ToolGroup,
        rewound: bool,
    },
    PlanCard {
        turn_n: u32,
        steps: Vec<PlanStep>,
        approved: bool,
        rewound: bool,
    },
    CheckpointRow {
        n: u32,
        tracked: bool,
    },
    AskFooter {
        engine: EngineKind,
        agent: Option<String>,
        model: Option<String>,
        usage: TokenUsage,
        rewound: bool,
    },
    Notice {
        kind: NoticeKind,
        text: String,
    },
    GoalCheck {
        text: String,
        rewound: bool,
    },
    Heads {
        floor: usize,
        shown: Option<usize>,
    },
    /// What the brain gave the turn before it started.
    LessonsGiven {
        lessons: Vec<forge_core::ipc_brain::LessonCard>,
        expanded: bool,
        rewound: bool,
    },
    Learned(Box<LearnedRow>),
    SkillsMissing(Box<MissingNote>),
}

impl Block {
    /// Mark every turn-owned variant as rewound. Checkpoint rows and notices are factual
    /// history and stay unmarked.
    pub fn mark_rewound(&mut self) {
        match self {
            Block::User { rewound, .. }
            | Block::Assistant { rewound, .. }
            | Block::Thinking { rewound, .. }
            | Block::ToolGroup { rewound, .. }
            | Block::PlanCard { rewound, .. }
            | Block::GoalCheck { rewound, .. }
            | Block::AskFooter { rewound, .. }
            | Block::LessonsGiven { rewound, .. } => *rewound = true,
            Block::CheckpointRow { .. }
            | Block::Notice { .. }
            | Block::Heads { .. }
            // A rewind gives the files back; the lesson stays in the brain.
            | Block::Learned(_)
            | Block::SkillsMissing(_) => {}
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TranscriptAction {
    Rewind {
        checkpoint: u32,
    },
    ApprovePlan {
        turn: u32,
    },
    OpenFile {
        path: std::path::PathBuf,
        line: Option<u32>,
    },
    Retry {
        prompt: String,
        attachments: Vec<std::path::PathBuf>,
    },
    EditResend {
        prompt: String,
        attachments: Vec<std::path::PathBuf>,
    },
    FocusHead {
        head: forge_core::hydra::HeadId,
    },
    /// Keep, refuse, undo or correct a lesson from its row in the chat.
    Lesson(forge_core::ipc_brain::BrainCall),
    /// Turn on the skills an agent started without.
    TurnOnSkills(Vec<Gap>),
}

fn muted(text: &str, theme: &Theme, size: f32) -> RichText {
    RichText::new(text)
        .size(size)
        .color(theme.colors.text_muted)
}

fn user_block(
    ui: &mut Ui,
    text: &str,
    images: &[std::path::PathBuf],
    rewound: bool,
    theme: &Theme,
) {
    ui.with_layout(egui::Layout::right_to_left(egui::Align::TOP), |ui| {
        let width = ui.available_width().min(user_bubble_max_width(theme));
        Frame::new()
            .fill(theme.colors.hover_strong)
            .corner_radius(CornerRadius::same(theme.radii.r10))
            .inner_margin(Margin::symmetric(
                theme.space.s12 as i8,
                theme.space.s8 as i8,
            ))
            .show(ui, |ui| {
                ui.set_max_width(width - 2.0 * theme.space.s12);
                let colour = if rewound {
                    theme.colors.text_muted
                } else {
                    theme.colors.text
                };
                ui.scope_builder(
                    egui::UiBuilder::new().layout(egui::Layout::top_down(egui::Align::Min)),
                    |ui| {
                        ui.label(RichText::new(text).size(theme.text.base).color(colour));
                        if !images.is_empty() {
                            crate::composer::images::thumb_row(ui, theme, images);
                        }
                    },
                );
            });
    });
}

fn tool_group_block(
    ui: &mut Ui,
    group: &mut ToolGroup,
    rewound: bool,
    index: usize,
    theme: &Theme,
) {
    let c = theme.colors;
    let (title, detail) = group.parts();
    let (ink, soft) = if rewound {
        (c.text_disabled, c.text_disabled)
    } else {
        (c.text_2, c.text_muted)
    };
    let arrow = if group.expanded { "▾" } else { "▸" };
    let font = font_regular(theme.text.dense);
    let mut job = LayoutJob::default();
    job.append(
        &format!("{arrow} {title}"),
        0.0,
        TextFormat::simple(font.clone(), ink),
    );
    if !detail.is_empty() {
        job.append(&format!(" · {detail}"), 0.0, TextFormat::simple(font, soft));
    }
    let response = ui.add(egui::Label::new(job).sense(Sense::click()));
    AgentControl::button(format!("transcript.tools:{index}"), joined(&title, &detail))
        .selected(group.expanded)
        .attach(ui, &response);
    if response.clicked() {
        group.expanded = !group.expanded;
    }
    if !group.expanded {
        return;
    }
    if group.is_delegation() {
        delegate_calls(ui, group, rewound, theme);
        return;
    }
    for call in &group.calls {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = theme.space.s6;
            ui.add_space(theme.space.s18);
            let state = match (call.ended_ms, call.is_error) {
                (None, _) => "running",
                (Some(_), true) => "failed",
                (Some(_), false) => "done",
            };
            ui.label(muted(&tool_label(&call.name), theme, theme.text.small))
                .on_hover_text(call.name.as_str());
            ui.label(muted(state, theme, theme.text.meta));
        });
        if !call.input.is_empty() {
            ui.horizontal_top(|ui| {
                ui.add_space(theme.space.s22);
                ui.add(
                    egui::Label::new(
                        RichText::new(&call.input)
                            .monospace()
                            .size(theme.text.meta)
                            .color(theme.colors.text_muted),
                    )
                    .wrap(),
                );
            });
        }
    }
}

fn delegate_calls(ui: &mut Ui, group: &ToolGroup, rewound: bool, theme: &Theme) {
    let c = theme.colors;
    let (ink, soft) = if rewound {
        (c.text_disabled, c.text_disabled)
    } else {
        (c.text_2, c.text_muted)
    };
    Frame::new()
        .fill(c.bg)
        .corner_radius(CornerRadius::same(theme.radii.r10))
        .inner_margin(Margin::symmetric(
            theme.space.s12 as i8,
            theme.space.s8 as i8,
        ))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = theme.space.s4;
            for call in &group.calls {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = theme.space.s8;
                    let dot = match (call.ended_ms, call.is_error) {
                        (None, _) => StateDot::Running,
                        (Some(_), true) => StateDot::Failed,
                        (Some(_), false) => StateDot::Done,
                    };
                    dot.show(ui, theme);
                    ui.label(
                        RichText::new(tool_label(&call.name))
                            .size(theme.text.dense)
                            .color(ink),
                    )
                    .on_hover_text(call.name.as_str());
                    ui.add(
                        egui::Label::new(
                            RichText::new(&call.input)
                                .size(theme.text.dense)
                                .color(soft),
                        )
                        .truncate(),
                    );
                });
            }
        });
}

const THINKING_SHOWN_CHARS: usize = 8000;

fn with_commas(count: usize) -> String {
    let digits = count.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (at, digit) in digits.chars().enumerate() {
        if at > 0 && (digits.len() - at).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

fn thinking_title(live: bool, chars: usize) -> String {
    let count = with_commas(chars);
    if live {
        format!("Thinking\u{2026} \u{b7} {count} chars")
    } else {
        format!("Thought for a moment \u{b7} {count} chars")
    }
}

fn thinking_block(
    ui: &mut Ui,
    text: &str,
    rewound: bool,
    expanded: &mut bool,
    live: bool,
    index: usize,
    theme: &Theme,
) {
    let c = theme.colors;
    let colour = if rewound {
        c.text_disabled
    } else {
        c.text_muted
    };
    let arrow = if *expanded { "\u{25be}" } else { "\u{25b8}" };
    let title = thinking_title(live, text.chars().count());
    let shown = if live {
        title.clone()
    } else {
        format!("{arrow} {title}")
    };
    let control = format!("transcript.thinking:{index}");
    ui.horizontal(|ui| {
        ui.set_min_height(24.0);
        ui.spacing_mut().item_spacing.x = theme.space.s6;
        if live {
            let (dot, _) = ui.allocate_exact_size(vec2(6.0, 6.0), Sense::hover());
            ui.painter().circle_filled(dot.center(), 3.0, c.ok);
        }
        let response = ui.add(
            egui::Label::new(RichText::new(shown).size(theme.text.small).color(colour))
                .sense(Sense::click()),
        );
        AgentControl::button(control.clone(), title.clone())
            .selected(*expanded)
            .attach(ui, &response);
        if response.clicked() {
            *expanded = !*expanded;
        } else if response.has_focus() {
            let (right, left) = ui.input(|i| {
                (
                    i.key_pressed(egui::Key::ArrowRight),
                    i.key_pressed(egui::Key::ArrowLeft),
                )
            });
            if right {
                *expanded = true;
            } else if left {
                *expanded = false;
            }
        }
        if *expanded {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                copy_labelled(
                    ui,
                    theme,
                    &format!("transcript.copy_thinking:{index}"),
                    "Copy thinking",
                    text,
                );
            });
        }
    });
    if *expanded {
        let mut body = text;
        let cut;
        if let Some((at, _)) = text.char_indices().nth(THINKING_SHOWN_CHARS) {
            cut = format!("{}\u{2026}", &text[..at]);
            body = &cut;
        }
        let left = ui.cursor().left() + theme.space.s2;
        let top = ui.cursor().top();
        let shown = ui
            .horizontal_top(|ui| {
                ui.add_space(theme.space.s14);
                ui.add(
                    egui::Label::new(
                        RichText::new(body)
                            .italics()
                            .size(theme.text.small)
                            .color(c.thinking),
                    )
                    .wrap(),
                );
            })
            .response
            .rect;
        ui.painter().vline(
            left,
            top..=shown.bottom(),
            Stroke::new(2.0, c.border_strong),
        );
    } else if live {
        let last = text.lines().rev().find(|line| !line.trim().is_empty());
        if let Some(last) = last {
            ui.horizontal(|ui| {
                ui.add_space(theme.space.s14);
                ui.add(
                    egui::Label::new(
                        RichText::new(last.trim())
                            .italics()
                            .size(theme.text.small)
                            .color(c.thinking),
                    )
                    .truncate(),
                );
            });
        }
    }
}

fn plan_card_block(
    ui: &mut Ui,
    turn_n: u32,
    steps: &mut [PlanStep],
    approved: bool,
    rewound: bool,
    theme: &Theme,
    actions: &mut Vec<TranscriptAction>,
) {
    Frame::new()
        .fill(theme.colors.seg_bg)
        .stroke(Stroke::new(1.0, theme.colors.border_strong))
        .corner_radius(CornerRadius::same(theme.radii.r9))
        .inner_margin(Margin::same(theme.space.s12 as i8))
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = theme.space.s6;
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(format!("Plan · {} steps", steps.len()))
                        .font(font_semibold(theme.text.dense))
                        .color(theme.colors.text),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if approved {
                        ui.label(muted("approved by you", theme, theme.text.meta));
                    } else {
                        let id = format!("plan.approve:{turn_n}");
                        let approve = crate::kit::Btn::new(&id, "Approve")
                            .primary()
                            .small()
                            .protected();
                        if approve.clicked(ui, theme) {
                            actions.push(TranscriptAction::ApprovePlan { turn: turn_n });
                        }
                    }
                });
            });
            for step in steps {
                let colour = if rewound {
                    theme.colors.text_disabled
                } else if step.done {
                    theme.colors.text
                } else {
                    theme.colors.text_muted
                };
                let mark = if step.done { "✓" } else { "○" };
                let mark_colour = if step.done {
                    theme.colors.ok
                } else {
                    theme.colors.text_muted
                };
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = theme.space.s6;
                    ui.label(
                        RichText::new(mark)
                            .size(theme.text.dense)
                            .color(mark_colour),
                    );
                    ui.add(
                        egui::Label::new(
                            RichText::new(&step.text)
                                .size(theme.text.dense)
                                .color(colour),
                        )
                        .wrap(),
                    );
                });
            }
            if !approved {
                ui.label(muted(
                    "Approve to run it, or type the changes you want.",
                    theme,
                    theme.text.meta,
                ));
            }
        });
}

pub const MESSAGE_ROW_HEIGHT: f32 = 4.0;
const COPY_SIDE: f32 = 18.0;

pub fn show_block(
    ui: &mut Ui,
    block: &mut Block,
    theme: &Theme,
    index: usize,
    files: Option<&mut PathChecker>,
    heads: Option<&HeadsEnv<'_>>,
    actions: &mut Vec<TranscriptAction>,
) -> f32 {
    let top = ui.cursor().top();
    match block {
        Block::User {
            text,
            images,
            rewound,
        } => user_block(ui, text, images, *rewound, theme),
        Block::Assistant { doc, rewound } => {
            if *rewound {
                ui.visuals_mut().override_text_color = Some(theme.colors.text_muted);
            }
            let top_left = ui.cursor().min;
            let mut env = match files {
                Some(files) => MdEnv::with_files(index, files),
                None => MdEnv::new(index),
            };
            render_markdown_in(ui, doc, theme, &mut env);
            if let Some((relative, line)) = env.opened.take()
                && let Some(path) = env.files.as_deref().and_then(|f| f.absolute(&relative))
            {
                actions.push(TranscriptAction::OpenFile { path, line });
            }
            if *rewound {
                ui.visuals_mut().override_text_color = None;
            }
            let row_top = ui.cursor().min;
            let row =
                Rect::from_min_max(top_left, pos2(ui.max_rect().right(), row_top.y + COPY_SIDE));
            let hovered = ui.rect_contains_pointer(row);
            copy_icon(
                ui,
                theme,
                Rect::from_min_size(row_top, vec2(COPY_SIDE, COPY_SIDE)),
                &format!("transcript.copy_message:{index}"),
                "Copy message",
                &doc.source,
                hovered,
            );
            ui.allocate_space(vec2(COPY_SIDE, MESSAGE_ROW_HEIGHT));
        }
        Block::Thinking {
            text,
            rewound,
            expanded,
            live,
        } => thinking_block(ui, text, *rewound, expanded, *live, index, theme),
        Block::ToolGroup { group, rewound } => {
            tool_group_block(ui, group, *rewound, index, theme);
        }
        Block::Heads { floor, shown } => {
            heads_block::freeze(heads, *floor, shown);
            heads_block::show(
                ui,
                theme,
                heads,
                heads_block::rows_shown(*floor, *shown),
                index,
                actions,
            );
        }
        Block::PlanCard {
            turn_n,
            steps,
            approved,
            rewound,
        } => plan_card_block(ui, *turn_n, steps, *approved, *rewound, theme, actions),
        Block::CheckpointRow { n, tracked } => {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = theme.space.s4;
                if *tracked {
                    ui.label(muted(&format!("Checkpoint {n} ·"), theme, theme.text.meta));
                    let rewind = ui.link(muted("Rewind", theme, theme.text.meta));
                    AgentControl::link(format!("transcript.checkpoint:{n}"), "Rewind")
                        .attach(ui, &rewind);
                    if rewind.clicked() {
                        actions.push(TranscriptAction::Rewind { checkpoint: *n });
                    }
                } else {
                    ui.label(muted(
                        &format!("Checkpoint {n} · files not tracked"),
                        theme,
                        theme.text.meta,
                    ));
                }
            });
        }
        Block::AskFooter {
            engine,
            agent,
            model,
            usage,
            rewound,
        } => {
            let name = agent.as_deref();
            let mut parts = vec![format!(
                "Ask · {}",
                name.unwrap_or_else(|| engine_name(*engine))
            )];
            if let Some(model) = model {
                parts.push(model.clone());
            }
            if let Some(input) = usage.input_tokens {
                parts.push(format_tokens(input, "in"));
            }
            if let Some(output) = usage.output_tokens {
                parts.push(format_tokens(output, "out"));
            }
            if let Some(cost) = usage.cost_usd_micros {
                parts.push(format!("${:.4}", cost as f64 / 1_000_000.0));
            } else {
                parts.push(format!(
                    "cost not reported by {}",
                    name.unwrap_or_else(|| engine_display(*engine))
                ));
            }
            let colour = if *rewound {
                theme.colors.text_disabled
            } else {
                theme.colors.text_muted
            };
            ui.label(
                RichText::new(parts.join(" · "))
                    .size(theme.text.meta)
                    .color(colour),
            );
        }
        Block::GoalCheck { text, rewound } => {
            let colour = if *rewound {
                theme.colors.text_disabled
            } else {
                theme.colors.text_muted
            };
            let line = format!("goal check · {}", text.replace('\n', " "));
            let label = ui.add(
                egui::Label::new(RichText::new(line).size(theme.text.small).color(colour))
                    .truncate(),
            );
            label.on_hover_text(text.as_str());
        }
        Block::LessonsGiven {
            lessons: cards,
            expanded,
            rewound,
        } => lessons::given_block(ui, theme, cards, expanded, *rewound, index),
        Block::SkillsMissing(note) => {
            if let Some(gaps) = missing::missing_block(ui, theme, note, index) {
                note.asked = true;
                actions.push(TranscriptAction::TurnOnSkills(gaps));
            }
        }
        Block::Learned(row) => {
            if let Some(call) = lessons::learned_block(ui, theme, row) {
                actions.push(TranscriptAction::Lesson(call));
            }
        }
        Block::Notice { kind, text } => {
            let colour = match kind {
                NoticeKind::Info => theme.colors.text_muted,
                NoticeKind::Error => theme.colors.error,
            };
            ui.label(
                RichText::new(text.as_str())
                    .size(theme.text.small)
                    .color(colour),
            );
        }
    }
    (ui.cursor().top() - top).max(0.0)
}

fn engine_name(engine: EngineKind) -> &'static str {
    match engine {
        EngineKind::Claude => "claude",
        EngineKind::Codex => "codex",
        EngineKind::CursorAgent => "cursor-agent",
        EngineKind::Opencode => "opencode",
        EngineKind::AnthropicApi => "anthropic",
        EngineKind::OpenAiApi => "openai",
        EngineKind::Ollama => "ollama",
        EngineKind::Acp => "acp",
    }
}

fn engine_display(engine: EngineKind) -> &'static str {
    match engine {
        EngineKind::Claude => "Claude",
        EngineKind::Codex => "Codex",
        EngineKind::CursorAgent => "Cursor",
        EngineKind::Opencode => "opencode",
        EngineKind::AnthropicApi => "Anthropic API",
        EngineKind::OpenAiApi => "OpenAI API",
        EngineKind::Ollama => "Ollama",
        EngineKind::Acp => "ACP agent",
    }
}

fn format_tokens(tokens: u64, suffix: &str) -> String {
    if tokens >= 1000 {
        format!("{:.1}k {suffix}", tokens as f64 / 1000.0)
    } else {
        format!("{tokens} {suffix}")
    }
}

pub fn estimate_block_height(block: &Block, width: f32, theme: &Theme) -> f32 {
    let line = theme.text.base * theme.text.line;
    match block {
        Block::User { text, images, .. } => {
            let chars = text.chars().count();
            let lines = (chars as f32 / 70.0).ceil().max(1.0);
            lines * line
                + 2.0 * theme.space.s8
                + crate::composer::images::thumb_row_height(theme, images.len())
        }
        Block::Assistant { doc, .. } => estimate_height(doc, width, theme) + MESSAGE_ROW_HEIGHT,
        Block::Thinking {
            text,
            expanded,
            live,
            ..
        } => {
            let row = 24.0f32.max(line);
            if *expanded {
                let lines = (text.chars().count().min(THINKING_SHOWN_CHARS) as f32 / 90.0)
                    .ceil()
                    .max(1.0);
                row + lines * theme.text.small * theme.text.line
            } else if *live {
                row + line
            } else {
                row
            }
        }
        Block::CheckpointRow { .. } | Block::AskFooter { .. } => line,
        Block::ToolGroup { group, .. } => {
            line + if !group.expanded {
                0.0
            } else if group.is_delegation() {
                group.calls.len() as f32 * (theme.text.dense * theme.text.line + theme.space.s4)
                    + 2.0 * theme.space.s8
            } else {
                group
                    .calls
                    .iter()
                    .map(|call| line + usize::from(!call.input.is_empty()) as f32 * line)
                    .sum::<f32>()
            }
        }
        Block::PlanCard { steps, .. } => {
            (steps.len() + 2) as f32 * theme.text.dense * theme.text.line + 2.0 * theme.space.s12
        }
        Block::Notice { .. } | Block::GoalCheck { .. } => line,
        Block::LessonsGiven {
            lessons: cards,
            expanded,
            ..
        } => lessons::estimate_given(cards.len(), *expanded, theme),
        Block::Learned(_) => lessons::estimate_learned(theme),
        Block::SkillsMissing(note) => missing::estimate_missing(note, theme),
        Block::Heads { floor, shown } => {
            heads_block::height(theme, heads_block::rows_shown(*floor, *shown), width)
        }
    }
}

pub fn transcript_column_width(theme: &Theme) -> f32 {
    theme.sizes.transcript_max_width
}

fn user_bubble_max_width(theme: &Theme) -> f32 {
    theme.sizes.bubble_max_width
}

pub fn block_gap(theme: &Theme) -> f32 {
    theme.space.s14
}

pub fn content_padding(theme: &Theme) -> egui::Vec2 {
    vec2(theme.space.s18, theme.space.s18)
}
