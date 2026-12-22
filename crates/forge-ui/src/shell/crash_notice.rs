use std::collections::HashSet;

use egui::{Align2, CornerRadius, Frame, Margin, RichText, Stroke, Ui, vec2};
use forge_core::ipc::PersonTarget;
use forge_core::ipc_health::{CrashSummary, HealthCall, HealthReply, NO_DETAILS_LINE};

use crate::agent::port::PortConnection;
use crate::agent::{AgentPort, PortCommandId, PortEvent, PortOutcome};
use crate::settings::kit::Btn;
use crate::theme::{Theme, font_medium, font_regular};

pub const TITLE: &str = "Forge closed unexpectedly";
pub const WITH_REPORT: &str = "A report was saved on this computer.";
pub const NO_DETAILS: &str = "No details were captured.";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Notice {
    pub key: String,
    pub report: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    Open(Option<String>),
}

#[derive(Debug, Default)]
pub struct State {
    want_read: bool,
    pending: Option<PortCommandId>,
    acks: Vec<String>,
    notice: Option<Notice>,
    seen: HashSet<String>,
}

fn notice_of(summary: &CrashSummary, seen: &HashSet<String>) -> Option<Notice> {
    if !summary.unseen {
        return None;
    }
    let newest = summary.newest.as_ref()?;
    let report = (!newest.first_line.starts_with(NO_DETAILS_LINE)).then(|| newest.name.clone());
    (!seen.contains(&newest.name)).then(|| Notice {
        key: newest.name.clone(),
        report,
    })
}

impl State {
    pub fn notice(&self) -> Option<&Notice> {
        self.notice.as_ref()
    }

    pub fn on_port_event(&mut self, event: &PortEvent) {
        match event {
            PortEvent::Connection(PortConnection::Connected { .. }) => self.want_read = true,
            PortEvent::Command { id, result, .. } if self.pending == Some(*id) => {
                self.pending = None;
                if let Ok(PortOutcome::Health { reply, .. }) = result
                    && let HealthReply::CrashSummary(summary) = &**reply
                {
                    self.notice = notice_of(summary, &self.seen);
                }
            }
            _ => {}
        }
    }

    pub fn pump(&mut self, port: &mut dyn AgentPort, _person: PersonTarget) {
        if self.want_read {
            self.want_read = false;
            self.pending = Some(port.health(HealthCall::CrashSummary));
        }
        for name in self.acks.drain(..) {
            port.health(HealthCall::AckCrash { name });
        }
    }

    pub fn show(&mut self, ui: &mut Ui, theme: &Theme, lifted: bool) -> Option<Action> {
        let notice = self.notice.clone()?;
        let c = theme.colors;
        let lift = if lifted { theme.space.s22 * 3.0 } else { 0.0 };
        let mut open = false;
        let mut dismissed = false;
        crate::kit::popup_area(egui::Id::unique("forge.crash_notice"))
            .anchor(
                Align2::RIGHT_BOTTOM,
                vec2(
                    -theme.space.s18,
                    -(theme.sizes.status_bar + theme.space.s16 + lift),
                ),
            )
            .show(ui.ctx(), |ui| {
                Frame::new()
                    .fill(c.surface_2)
                    .stroke(Stroke::new(1.0, c.border_strong))
                    .corner_radius(CornerRadius::same(theme.radii.r10))
                    .shadow(egui::Shadow {
                        offset: [0, 12],
                        blur: 32,
                        spread: 0,
                        color: c.shadow,
                    })
                    .inner_margin(Margin::symmetric(12, 10))
                    .show(ui, |ui| {
                        ui.set_width(theme.sizes.toast_width - theme.space.s12 * 2.0);
                        ui.horizontal_top(|ui| {
                            let (dot_rect, _) = ui.allocate_exact_size(
                                vec2(theme.sizes.chip_dot, theme.text.dense),
                                egui::Sense::hover(),
                            );
                            ui.painter().circle_filled(
                                dot_rect.center(),
                                theme.sizes.chip_dot / 2.0,
                                c.warn,
                            );
                            ui.vertical(|ui| {
                                ui.label(
                                    RichText::new(TITLE)
                                        .font(font_medium(theme.text.dense))
                                        .color(c.text),
                                );
                                ui.label(
                                    RichText::new(if notice.report.is_some() {
                                        WITH_REPORT
                                    } else {
                                        NO_DETAILS
                                    })
                                    .font(font_regular(theme.text.meta))
                                    .color(c.text_muted),
                                );
                                ui.add_space(theme.space.s8);
                                ui.horizontal(|ui| {
                                    if notice.report.is_some()
                                        && Btn::new("crash_notice.open", "Open report")
                                            .small()
                                            .show(ui, theme)
                                            .clicked()
                                    {
                                        open = true;
                                    }
                                    if Btn::new("crash_notice.dismiss", "Dismiss")
                                        .small()
                                        .show(ui, theme)
                                        .clicked()
                                    {
                                        dismissed = true;
                                    }
                                });
                            });
                        });
                    });
            });
        if open || dismissed {
            self.dismiss();
        }
        open.then_some(Action::Open(notice.report))
    }

    pub fn dismiss(&mut self) {
        if let Some(notice) = self.notice.take() {
            self.acks.push(notice.key.clone());
            self.seen.insert(notice.key);
        }
    }
}
