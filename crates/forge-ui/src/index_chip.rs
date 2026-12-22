//! The status-bar code-index chip: phase-driven label and colour, plus its popup with
//! Sync now / Re-index / Auto-index / Install CodeGraph… / Open index settings.

use crate::kit::PopupSolid;
use egui::{Color32, Frame, Margin, RichText, Stroke, Ui, vec2};

use forge_core::index::{IndexKind, IndexPhase};
use forge_core::{ProjectId, now_ms};

use crate::agent::state::IndexState;
use crate::drive::AgentControl;
use crate::theme::{Theme, font_medium, font_regular};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ChipState {
    OffInstall,
    Off,
    Installing {
        pct: Option<u8>,
    },
    Indexing {
        pct: Option<u8>,
        files: Option<(u32, u32)>,
    },
    Syncing,
    /// The index is ready. `auto` appends the "· auto" suffix.
    Synced {
        auto: bool,
    },
    Stale,
    Failed,
}

pub fn chip_state(index: &IndexState, project: Option<ProjectId>) -> ChipState {
    if index.installing {
        return ChipState::Installing { pct: None };
    }
    match index.phase(project) {
        IndexPhase::NotInstalled if index.backend_of(project) == IndexKind::CodeGraph => {
            ChipState::OffInstall
        }
        IndexPhase::NotInstalled => ChipState::Off,
        IndexPhase::Off => ChipState::Off,
        IndexPhase::Queued => ChipState::Indexing {
            pct: None,
            files: None,
        },
        IndexPhase::Building { pct, files } => ChipState::Indexing { pct, files },
        IndexPhase::Ready { .. } => ChipState::Synced { auto: index.auto },
        IndexPhase::Syncing { .. } => ChipState::Syncing,
        IndexPhase::Stale { .. } => ChipState::Stale,
        IndexPhase::Failed { .. } => ChipState::Failed,
    }
}

pub fn chip_label(index: &IndexState, project: Option<ProjectId>) -> String {
    let state = chip_state(index, project);
    let label = state.label();
    if index.backend_of(project) == IndexKind::Index3d && state != ChipState::OffInstall {
        label.replacen("Index", "3D index", 1)
    } else {
        label
    }
}

impl ChipState {
    pub fn label(&self) -> String {
        match self {
            ChipState::OffInstall => "Index off · Install".to_owned(),
            ChipState::Off => "Index off".to_owned(),
            ChipState::Installing { pct } => match pct {
                Some(pct) => format!("Installing {pct}%"),
                None => "Installing…".to_owned(),
            },
            ChipState::Indexing { pct, files } => match (files, pct) {
                (Some(files), _) => format!("Indexing {}", progress(*files)),
                (None, Some(pct)) => format!("Indexing {pct}%"),
                (None, None) => "Indexing…".to_owned(),
            },
            ChipState::Syncing => "Index syncing".to_owned(),
            ChipState::Synced { auto } => {
                if *auto {
                    "Index synced · auto".to_owned()
                } else {
                    "Index synced".to_owned()
                }
            }
            ChipState::Stale => "Index stale".to_owned(),
            ChipState::Failed => "Index failed".to_owned(),
        }
    }

    /// Dot and label colour per state: muted off, warn while working or stale, ok when
    /// synced, error when failed.
    pub fn colour(&self, theme: &Theme) -> Color32 {
        let c = theme.colors;
        match self {
            ChipState::OffInstall | ChipState::Off => c.text_muted,
            ChipState::Installing { .. } | ChipState::Indexing { .. } | ChipState::Syncing => {
                c.warn
            }
            ChipState::Synced { .. } => c.ok,
            ChipState::Stale => c.warn,
            ChipState::Failed => c.error,
        }
    }
}

fn progress((done, total): (u32, u32)) -> String {
    format!(
        "{} of {}",
        crate::kit::thousands(u64::from(done)),
        crate::kit::thousands(u64::from(total))
    )
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IndexAction {
    OpenInstall,
    SyncNow,
    Reindex,
    SetAuto(bool),
    OpenSettings,
}

/// One status line for the popup: counts and last-sync time when ready, else the phase copy.
pub fn popup_status_line(index: &IndexState, project: Option<ProjectId>) -> String {
    match index.phase(project) {
        IndexPhase::Ready {
            files,
            symbols,
            synced_ms,
        } => {
            let elapsed = (now_ms() as i64 - synced_ms).max(0) as u64 / 60_000;
            let ago = if elapsed < 1 {
                "just now".to_owned()
            } else if elapsed < 60 {
                format!("{elapsed}m ago")
            } else {
                format!("{}h ago", elapsed / 60)
            };
            if synced_ms <= 0 {
                format!("{files} files · {symbols} symbols")
            } else {
                format!("{files} files · {symbols} symbols · synced {ago}")
            }
        }
        IndexPhase::NotInstalled if index.backend_of(project) == IndexKind::CodeGraph => {
            "CodeGraph is not installed.".to_owned()
        }
        IndexPhase::NotInstalled => "No code index is picked for this project.".to_owned(),
        IndexPhase::Off => "Automatic indexing is off.".to_owned(),
        IndexPhase::Queued => "Indexing starts when the worker is free.".to_owned(),
        IndexPhase::Building { pct, files } => match (files, pct) {
            (Some(files), _) => format!("Building the index… {} files", progress(files)),
            (None, Some(pct)) => format!("Building the index… {pct}%"),
            (None, None) => "Building the index…".to_owned(),
        },
        IndexPhase::Syncing { files } => format!("Syncing {files} files…"),
        IndexPhase::Stale { .. } => "Files changed since the last sync.".to_owned(),
        IndexPhase::Failed { message } => format!("Indexing failed: {message}"),
    }
}

struct PopupRow<'a> {
    agent_id: &'a str,
    label: &'a str,
    enabled: bool,
    reason: &'a str,
    people_only: bool,
}

fn popup_row(ui: &mut Ui, theme: &Theme, row: PopupRow<'_>) -> bool {
    let c = theme.colors;
    let response = ui.add_enabled(
        row.enabled,
        egui::Button::new(
            RichText::new(row.label)
                .font(font_regular(theme.text.dense))
                .color(if row.enabled {
                    c.text_2
                } else {
                    c.text_disabled
                }),
        )
        .fill(Color32::TRANSPARENT)
        .stroke(Stroke::NONE),
    );
    let control = AgentControl::menu_item(row.agent_id, row.label).enabled(row.enabled, row.reason);
    if row.people_only {
        control.protected().attach(ui, &response);
    } else {
        control.attach(ui, &response);
    }
    response.clicked()
}

pub fn show_index_chip(
    ui: &mut Ui,
    theme: &Theme,
    index: &IndexState,
    project: Option<ProjectId>,
    force_popup_open: bool,
) -> Option<IndexAction> {
    let c = theme.colors;
    let state = chip_state(index, project);
    let label = chip_label(index, project);
    let colour = state.colour(theme);
    let mut action = None;
    let row = ui
        .horizontal(|ui| {
            ui.spacing_mut().item_spacing = vec2(5.0, 0.0);
            ui.style_mut().interaction.selectable_labels = false;
            let (dot_rect, _) = ui.allocate_exact_size(vec2(6.0, 6.0), egui::Sense::hover());
            ui.painter().circle_filled(dot_rect.center(), 3.0, colour);
            ui.label(
                RichText::new(&label)
                    .font(font_regular(theme.text.meta))
                    .color(colour),
            )
        })
        .response;
    let button = ui.interact(row.rect, row.id.with("chip"), egui::Sense::click());
    AgentControl::button("index.chip", &label).attach(ui, &button);

    if force_popup_open {
        egui::Popup::open_id(ui.ctx(), button.id.with("popup"));
    }
    let frame = Frame::new()
        .fill(c.surface_2)
        .stroke(Stroke::new(1.0, c.border_strong))
        .corner_radius(egui::CornerRadius::same(theme.radii.r10))
        .inner_margin(Margin::same(theme.space.s6 as i8));
    egui::Popup::menu(&button)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .gap(theme.space.s4)
        .frame(frame)
        .width(230.0)
        .show_solid(&button.ctx, |ui| {
            ui.spacing_mut().item_spacing = vec2(0.0, 3.0);
            ui.label(
                RichText::new(popup_status_line(index, project))
                    .font(font_regular(theme.text.meta))
                    .color(c.text_muted),
            );
            ui.add_space(theme.space.s4);
            let installed = state != ChipState::OffInstall;
            let usable = installed && !matches!(index.phase(project), IndexPhase::NotInstalled);
            let needs_index = if !installed {
                "install CodeGraph and open a project first"
            } else if !usable {
                "no code index is picked for this project"
            } else {
                "open a project first"
            };
            let sync = PopupRow {
                agent_id: "index.sync",
                label: "Sync now",
                enabled: usable && project.is_some(),
                reason: needs_index,
                people_only: false,
            };
            if popup_row(ui, theme, sync) {
                action = Some(IndexAction::SyncNow);
                egui::Popup::close_all(ui.ctx());
            }
            let reindex = PopupRow {
                agent_id: "index.reindex",
                label: if state == ChipState::Failed {
                    "Retry"
                } else {
                    "Re-index"
                },
                enabled: usable && project.is_some(),
                reason: needs_index,
                people_only: false,
            };
            if popup_row(ui, theme, reindex) {
                action = Some(IndexAction::Reindex);
                egui::Popup::close_all(ui.ctx());
            }
            let auto = PopupRow {
                agent_id: "index.auto",
                label: if index.auto {
                    "✓ Auto-index"
                } else {
                    "Auto-index"
                },
                enabled: installed,
                reason: "install CodeGraph first",
                people_only: true,
            };
            if popup_row(ui, theme, auto) {
                action = Some(IndexAction::SetAuto(!index.auto));
                egui::Popup::close_all(ui.ctx());
            }
            if !installed {
                ui.add_space(theme.space.s2);
                let response = ui.add(
                    egui::Button::new(
                        RichText::new("Install CodeGraph…")
                            .font(font_medium(theme.text.dense))
                            .color(c.text),
                    )
                    .fill(Color32::TRANSPARENT)
                    .stroke(Stroke::NONE),
                );
                AgentControl::button("index.install.open", "Install CodeGraph…")
                    .attach(ui, &response);
                if response.clicked() {
                    action = Some(IndexAction::OpenInstall);
                    egui::Popup::close_all(ui.ctx());
                }
                ui.label(
                    RichText::new("Downloads from GitHub once you confirm.")
                        .font(font_regular(theme.text.meta))
                        .color(c.text_disabled),
                );
            }
            ui.add_space(theme.space.s4);
            let settings = PopupRow {
                agent_id: "index.settings.open",
                label: "Open index settings",
                enabled: true,
                reason: "",
                people_only: false,
            };
            if popup_row(ui, theme, settings) {
                action = Some(IndexAction::OpenSettings);
                egui::Popup::close_all(ui.ctx());
            }
        });
    action
}

pub fn every_chip_state() -> Vec<ChipState> {
    vec![
        ChipState::OffInstall,
        ChipState::Off,
        ChipState::Installing { pct: Some(34) },
        ChipState::Indexing {
            pct: Some(41),
            files: None,
        },
        ChipState::Syncing,
        ChipState::Synced { auto: true },
        ChipState::Synced { auto: false },
        ChipState::Stale,
        ChipState::Failed,
    ]
}
