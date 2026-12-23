use std::time::Duration;

use egui::{Id, Order, Panel, Rect, Sense, Ui, pos2, vec2};
use forge_core::SessionId;
use forge_core::ipc_pc::{PcCall, PcLease, PcReply};
use forge_core::surface::pc::{HUB_CHANGED, PC_RELEASE, used_app};

use crate::agent::port::PortConnection;
use crate::agent::{AgentPort, PortCommandId, PortEvent, PortOutcome};
use crate::drive::AgentControl;
use crate::elide::one_line;
use crate::settings::kit::Btn;
use crate::theme::{Theme, font_medium, font_regular};

pub const STOP: &str = "pc.stop";
pub const NOT_STOPPED: &str = "Stop did not go through. Press it again.";
const MINUTE_MS: i64 = 60_000;
const LEAST_WAIT: Duration = Duration::from_secs(1);
const APP_SHARE: f32 = 0.4;

#[derive(Debug, Default)]
pub struct State {
    want_read: bool,
    reading: Option<PortCommandId>,
    want_stop: bool,
    stopping: Option<PortCommandId>,
    stop_failed: bool,
    lease: Option<PcLease>,
}

fn left_ms(lease: &PcLease, now_ms: i64) -> i64 {
    lease.ends_ms - now_ms
}

pub fn time_left(left_ms: i64) -> String {
    if left_ms < MINUTE_MS {
        return "under 1 min left".to_owned();
    }
    format!("{} min left", (left_ms + MINUTE_MS - 1) / MINUTE_MS)
}

fn next_change(left_ms: i64) -> Duration {
    let wait = match left_ms {
        ..MINUTE_MS => left_ms,
        MINUTE_MS => 1,
        _ => (left_ms - 1) % MINUTE_MS + 1,
    };
    Duration::from_millis(u64::try_from(wait).unwrap_or(0)).max(LEAST_WAIT)
}

impl State {
    pub fn lease(&self) -> Option<&PcLease> {
        self.lease.as_ref()
    }

    pub fn used_by(&self) -> Option<SessionId> {
        self.lease.as_ref().map(|lease| lease.session)
    }

    pub fn on_port_event(&mut self, event: &PortEvent) {
        match event {
            PortEvent::Connection(PortConnection::Connected { .. }) => self.want_read = true,
            PortEvent::Daemon(daemon) if daemon.kind == HUB_CHANGED => {
                if daemon.payload["state"] == "ended" {
                    self.over();
                }
                self.want_read = true;
            }
            PortEvent::Command { id, result, .. } if self.reading == Some(*id) => {
                self.reading = None;
                if let Ok(PortOutcome::Pc { reply, .. }) = result
                    && let PcReply::Status(status) = &**reply
                {
                    self.set_lease(status.lease.clone());
                }
            }
            PortEvent::Command { id, result, .. } if self.stopping == Some(*id) => {
                self.stopping = None;
                let stopped = matches!(
                    result,
                    Ok(PortOutcome::Pc { reply, .. })
                        if matches!(**reply, PcReply::Released { .. })
                );
                if stopped {
                    self.over();
                }
                self.stop_failed = !stopped;
                self.want_read = true;
            }
            _ => {}
        }
    }

    pub fn set_lease(&mut self, lease: Option<PcLease>) {
        match lease {
            Some(lease) => self.lease = Some(lease),
            None => self.over(),
        }
    }

    fn over(&mut self) {
        self.lease = None;
        self.stop_failed = false;
    }

    pub fn pump(&mut self, port: &mut dyn AgentPort) {
        if std::mem::take(&mut self.want_stop) {
            self.stopping = Some(port.pc(PcCall::Release));
        }
        if std::mem::take(&mut self.want_read) {
            self.reading = Some(port.pc(PcCall::Status));
        }
    }

    pub fn show(&mut self, ui: &mut Ui, theme: &Theme, title: &str, now_ms: i64) -> f32 {
        let Some(lease) = self.lease.clone() else {
            return 0.0;
        };
        let left = left_ms(&lease, now_ms);
        if left <= 0 {
            self.over();
            self.want_read = true;
            ui.ctx().request_repaint();
            return 0.0;
        }
        let height = theme.sizes.button + theme.space.s6;
        let rect = Panel::top("forge_pc_banner")
            .exact_size(height)
            .show_separator_line(false)
            .frame(egui::Frame::new().fill(theme.colors.bg))
            .show(ui, |ui| ui.max_rect())
            .inner;
        let under_a_menu = egui::Popup::is_any_open(ui.ctx());
        let order = if under_a_menu {
            Order::Middle
        } else {
            Order::Tooltip
        };
        crate::kit::popup_area(Id::unique("forge.pc_banner"))
            .order(order)
            .fixed_pos(rect.min)
            .constrain(false)
            .show(ui.ctx(), |ui| {
                self.paint(ui, theme, rect.size(), title, &lease, left);
            });
        ui.ctx().request_repaint_after(next_change(left));
        height
    }

    fn paint(
        &mut self,
        ui: &mut Ui,
        theme: &Theme,
        size: egui::Vec2,
        title: &str,
        lease: &PcLease,
        left: i64,
    ) {
        let c = theme.colors;
        let (whole, response) = ui.allocate_exact_size(size, Sense::hover());
        ui.painter().rect_filled(whole, 0.0, c.bg);
        let bar = Rect::from_min_max(
            whole.min + vec2(theme.sizes.panel_gap, 0.0),
            whole.max - vec2(theme.sizes.panel_gap, theme.sizes.panel_gap),
        );
        ui.painter().rect_filled(bar, theme.radii.r8, c.live_bg);

        let busy = self.want_stop || self.stopping.is_some();
        let stop = Btn::new(STOP, "Stop")
            .danger()
            .small()
            .action(PC_RELEASE)
            .off(busy.then_some("Stopping"));
        let wide = stop.natural_width(ui, theme);
        let button = Rect::from_center_size(
            pos2(bar.right() - theme.space.s4 - wide / 2.0, bar.center().y),
            vec2(wide, theme.sizes.small_btn),
        );
        let mut place = ui.new_child(egui::UiBuilder::new().max_rect(button).id_salt("stop"));
        if stop.clicked(&mut place, theme) {
            self.want_stop = true;
            self.stop_failed = false;
            ui.ctx().request_repaint();
        }

        let painter = ui.painter();
        let dot = theme.sizes.chip_dot;
        let mut x = bar.left() + theme.space.s12;
        painter.circle_filled(pos2(x + dot / 2.0, bar.center().y), dot / 2.0, c.live_text);
        x += dot + theme.space.s8;
        let strong = font_medium(theme.text.dense);
        let plain = font_regular(theme.text.dense);
        let app = used_app(&lease.app);
        let time = time_left(left);
        let end = if self.stop_failed {
            format!(" \u{b7} {NOT_STOPPED}")
        } else {
            format!(" \u{b7} {time}")
        };
        let end = painter.layout_no_wrap(end, plain.clone(), c.text);
        let verb = painter.layout_no_wrap(" is using ".to_owned(), plain, c.text);
        let room = button.left() - theme.space.s12 - x - end.size().x - verb.size().x;
        let app_wide = painter
            .layout_no_wrap(app.clone(), strong.clone(), c.text)
            .size()
            .x;
        let app_text = one_line(
            painter,
            &app,
            strong.clone(),
            c.text,
            app_wide.min(room * APP_SHARE).ceil(),
        );
        let who = one_line(painter, title, strong, c.text, room - app_text.size().x);
        for galley in [who, verb, app_text, end] {
            let at = pos2(x, bar.center().y - galley.size().y / 2.0);
            x += galley.size().x;
            painter.galley(at, galley, c.text);
        }
        AgentControl::info("pc.banner", format!("{title} is using {app}, {time}"))
            .attach(ui, &response);
        response.on_hover_text(format!(
            "{title} is using {app}\nThe agent's reason: {}",
            lease.goal
        ));
    }
}
