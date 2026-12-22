use std::collections::HashMap;
use std::fmt;
use std::time::Duration;

use egui::{
    Color32, ColorImage, CornerRadius, Frame, Margin, RichText, Stroke, TextureHandle,
    TextureOptions, Ui, vec2,
};
use forge_core::ipc_remote::{
    Ability, AbilitySet, DeviceId, DeviceRow, FileAccess, IfaceKind, InterfaceRow, Listening,
    PairingLinkText, PairingView, PendingPhone, RemoteCall, RemoteConfig, RemoteMode,
    RemoteRefusal, RemoteReply, RemoteSettings, RemoteStatus,
};
use forge_core::surface::SurfaceErrorCode;
use forge_core::surface::remote::{
    REMOTE_ABILITIES_SET, REMOTE_CHANGED, REMOTE_DEVICE_REVOKE, REMOTE_MODE_SET, REMOTE_PAIR,
};
use forge_core::{Event, UnixMs, now_ms};

use super::kit::{self, Btn, Check, Choice, Dropdown, Seg, TextBox};
use super::vault::day_month;
use super::{Cx, Page};
use crate::agent::port::refusal_code;
use crate::agent::{AgentPort, PortCommandId, PortOutcome};
use crate::artifacts::ago_label;
use crate::shell::{Toast, ToastTone};
use crate::theme::{Colors, Theme, font_medium, font_regular, font_semibold};

const MASK: &str = "••••••••";
const CODE_MARK: &str = "#code=";
const DAY_MS: i64 = 86_400_000;

const MODES: [(&str, &str); 3] = [
    ("off", "Off"),
    ("lan", "Same Wi-Fi"),
    ("tailscale", "Tailscale"),
];
const MODE_VALUES: [RemoteMode; 3] = [RemoteMode::Off, RemoteMode::Lan, RemoteMode::Tailscale];
const FILES: [(&str, &str); 3] = [
    ("none", "No access"),
    ("read", "Read"),
    ("write", "Read and write"),
];
const FILE_VALUES: [FileAccess; 3] = [FileAccess::None, FileAccess::Read, FileAccess::Write];
const ABILITIES: [(Ability, &str); 6] = [
    (
        Ability::Watch,
        "Watch sessions, heads and the agent browser",
    ),
    (Ability::Send, "Send follow-ups and start new tasks"),
    (Ability::Approve, "Approve plans and merges"),
    (Ability::Stop, "Interrupt and stop agents"),
    (Ability::Seo, "Run and pause SEO bots"),
    (Ability::Terminal, "Open a terminal on this computer"),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Wait {
    Settings,
    Status,
    Mode,
    Abilities,
    Pair,
    Revoke,
    Confirm,
}

struct Qr {
    width: usize,
    dark: Vec<bool>,
    texture: Option<TextureHandle>,
}

impl fmt::Debug for Qr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[qr]")
    }
}

#[derive(Debug)]
struct Pairing {
    link: PairingLinkText,
    expires_ms: UnixMs,
    fingerprint: Option<String>,
    qr: Option<Qr>,
}

#[derive(Debug)]
pub struct State {
    settings: Option<RemoteSettings>,
    status: Option<RemoteStatus>,
    settings_dirty: bool,
    settings_inflight: bool,
    status_dirty: bool,
    status_inflight: bool,
    waiting: HashMap<PortCommandId, Wait>,
    pairing: Option<Pairing>,
    code_expired: bool,
    confirm_revoke: Option<DeviceId>,
    interface: Option<String>,
    port_text: String,
    hosts_text: String,
    loaded_port: Option<u16>,
    loaded_hosts: Vec<String>,
    wanted: Option<RemoteMode>,
    error: Option<String>,
    sample: bool,
}

impl Default for State {
    fn default() -> Self {
        State {
            settings: None,
            status: None,
            settings_dirty: true,
            settings_inflight: false,
            status_dirty: true,
            status_inflight: false,
            waiting: HashMap::new(),
            pairing: None,
            code_expired: false,
            confirm_revoke: None,
            interface: None,
            port_text: String::new(),
            hosts_text: String::new(),
            loaded_port: None,
            loaded_hosts: Vec::new(),
            wanted: None,
            error: None,
            sample: false,
        }
    }
}

#[derive(Debug, Default)]
struct Actions {
    mode: Option<RemoteMode>,
    interface: Option<String>,
    save_network: bool,
    abilities: Option<AbilitySet>,
    files: Option<FileAccess>,
    pair: bool,
    copy: bool,
    revoke: Option<DeviceId>,
    confirm: Option<DeviceId>,
    cancel: bool,
    answer: Option<(u64, bool)>,
}

impl State {
    pub fn load_sample(&mut self) {
        let now = now_ms();
        let mut abilities = AbilitySet::default();
        abilities.insert(Ability::Approve);
        let device = DeviceRow {
            id: DeviceId(1),
            name: "Phone · Chrome".to_owned(),
            agent: "Chrome".to_owned(),
            paired_ms: now - 5 * DAY_MS,
            last_seen_ms: Some(now),
            expires_ms: now + 30 * DAY_MS,
            active: true,
        };
        let config = RemoteConfig {
            mode: RemoteMode::Tailscale,
            abilities: abilities.clone(),
            ..RemoteConfig::default()
        };
        let status = RemoteStatus {
            mode: RemoteMode::Tailscale,
            listening: Listening::On { tls: false },
            abilities,
            files: FileAccess::None,
            token_days: config.token_days,
            devices: vec![device],
        };
        let link = "http://my-computer.example:47630/pair#code=SAMPLE";
        self.apply_settings(RemoteSettings {
            config,
            status,
            interfaces: vec![InterfaceRow {
                name: "Tailscale".to_owned(),
                addrs: vec!["100.64.0.2".to_owned()],
                kind: IfaceKind::Tailnet,
            }],
            url: Some("http://my-computer.example:47630".to_owned()),
            fingerprint: None,
            pairing_until: Some(now + 114_000),
            pending: Vec::new(),
        });
        self.set_pairing(PairingView {
            link: PairingLinkText::new(link),
            expires_ms: now + 114_000,
            fingerprint: None,
        });
        self.sample = true;
        self.settings_dirty = false;
        self.status_dirty = false;
    }

    pub fn badge(&self) -> Option<String> {
        let status = self.status.as_ref()?;
        if status.mode == RemoteMode::Off {
            return None;
        }
        Some(match status.devices.len() {
            0 => "Remote · no phones".to_owned(),
            1 => "Remote · 1 phone".to_owned(),
            count => format!("Remote · {count} phones"),
        })
    }

    pub fn phone_can_approve(&self) -> bool {
        self.status.as_ref().is_some_and(|status| {
            status.mode != RemoteMode::Off
                && !status.devices.is_empty()
                && status.abilities.contains(Ability::Approve)
        })
    }

    pub fn poll(&mut self, port: &mut dyn AgentPort) {
        if self.status_dirty && !self.status_inflight && !self.settings_inflight {
            self.status_dirty = false;
            self.status_inflight = true;
            let id = port.remote(RemoteCall::Status);
            self.waiting.insert(id, Wait::Status);
        }
    }

    pub fn qr_ready(&self) -> bool {
        self.pairing
            .as_ref()
            .and_then(|pairing| pairing.qr.as_ref())
            .is_some_and(|qr| qr.texture.is_some())
    }

    fn now(&self) -> UnixMs {
        now_ms()
    }

    fn mode(&self) -> RemoteMode {
        self.status
            .as_ref()
            .map_or(RemoteMode::Off, |status| status.mode)
    }

    fn effective(&self) -> RemoteMode {
        self.wanted.unwrap_or_else(|| self.mode())
    }

    fn abilities(&self) -> AbilitySet {
        match (&self.settings, &self.status) {
            (Some(settings), _) => settings.config.abilities.clone(),
            (None, Some(status)) => status.abilities.clone(),
            (None, None) => AbilitySet::default(),
        }
    }

    fn files(&self) -> FileAccess {
        self.settings
            .as_ref()
            .map_or(FileAccess::None, |settings| settings.config.files)
    }

    fn candidates(&self, mode: RemoteMode) -> Vec<&InterfaceRow> {
        let kind = match mode {
            RemoteMode::Off => return Vec::new(),
            RemoteMode::Lan => IfaceKind::Lan,
            RemoteMode::Tailscale => IfaceKind::Tailnet,
        };
        self.settings
            .iter()
            .flat_map(|settings| settings.interfaces.iter())
            .filter(|row| row.kind == kind)
            .collect()
    }

    fn has_tailnet(&self) -> bool {
        !self.candidates(RemoteMode::Tailscale).is_empty()
    }

    fn chosen_interface(&self, mode: RemoteMode) -> Option<String> {
        let candidates = self.candidates(mode);
        let wanted = self
            .interface
            .as_deref()
            .or_else(|| {
                self.settings
                    .as_ref()
                    .and_then(|settings| settings.config.interface.as_deref())
            })
            .filter(|name| candidates.iter().any(|row| row.name == *name));
        wanted.map(str::to_owned)
    }

    fn apply_settings(&mut self, settings: RemoteSettings) {
        if self.loaded_port != Some(settings.config.port) {
            self.loaded_port = Some(settings.config.port);
            self.port_text = settings.config.port.to_string();
        }
        if self.loaded_hosts != settings.config.hosts {
            self.loaded_hosts = settings.config.hosts.clone();
            self.hosts_text = settings.config.hosts.join(", ");
        }
        if settings.pairing_until.is_none() {
            self.pairing = None;
        }
        self.status = Some(settings.status.clone());
        self.settings = Some(settings);
    }

    fn set_pairing(&mut self, view: PairingView) {
        let qr = qrcode::QrCode::new(view.link.expose().as_bytes())
            .ok()
            .map(|code| Qr {
                width: code.width(),
                dark: code
                    .to_colors()
                    .into_iter()
                    .map(|color| color == qrcode::Color::Dark)
                    .collect(),
                texture: None,
            });
        self.pairing = Some(Pairing {
            link: view.link,
            expires_ms: view.expires_ms,
            fingerprint: view.fingerprint,
            qr,
        });
        self.code_expired = false;
    }

    fn expire_code(&mut self) {
        let now = self.now();
        if self
            .pairing
            .as_ref()
            .is_some_and(|pairing| pairing.expires_ms <= now)
        {
            self.pairing = None;
            self.code_expired = true;
        }
    }

    fn apply_reply(&mut self, wait: Wait, reply: RemoteReply) {
        match reply {
            RemoteReply::Settings(settings) => {
                self.settings_inflight = false;
                self.apply_settings(*settings);
            }
            RemoteReply::Status(status) => {
                self.status_inflight = false;
                self.status = Some(status);
            }
            RemoteReply::Changed(status) => {
                self.error = None;
                self.wanted = None;
                self.status = Some(status);
                self.settings_dirty = true;
            }
            RemoteReply::Pairing(view) => {
                self.error = None;
                self.set_pairing(view);
            }
            RemoteReply::Revoked { .. } => {
                self.error = None;
                self.confirm_revoke = None;
                self.settings_dirty = true;
                self.status_dirty = true;
            }
            RemoteReply::Refused(refusal) => {
                self.error = Some(refusal_text(&refusal, self.now()));
                if matches!(wait, Wait::Settings) {
                    self.settings_inflight = false;
                }
                if matches!(wait, Wait::Status) {
                    self.status_inflight = false;
                }
                self.settings_dirty = true;
            }
        }
    }

    fn refresh(&mut self, port: &mut dyn AgentPort) {
        if self.settings_dirty && !self.settings_inflight {
            self.settings_dirty = false;
            self.settings_inflight = true;
            self.status_dirty = false;
            let id = port.remote(RemoteCall::Settings);
            self.waiting.insert(id, Wait::Settings);
        }
    }

    fn run(
        &mut self,
        port: &mut dyn AgentPort,
        actions: Actions,
        cx: &mut Cx<'_>,
        ctx: &egui::Context,
    ) {
        if let Some(mode) = actions.mode {
            self.error = None;
            self.wanted = (mode != RemoteMode::Off).then_some(mode);
            let interface = self.chosen_interface(mode);
            self.interface = interface.clone();
            let id = port.remote(RemoteCall::SetMode {
                mode,
                interface,
                hosts: None,
                port: None,
            });
            self.waiting.insert(id, Wait::Mode);
        }
        if let Some(name) = actions.interface {
            self.error = None;
            self.interface = Some(name.clone());
            let id = port.remote(RemoteCall::SetMode {
                mode: self.effective(),
                interface: Some(name),
                hosts: None,
                port: None,
            });
            self.waiting.insert(id, Wait::Mode);
        }
        if actions.save_network {
            self.save_network(port);
        }
        if actions.abilities.is_some() || actions.files.is_some() {
            self.error = None;
            let abilities = actions.abilities.unwrap_or_else(|| self.abilities());
            let files = actions.files.unwrap_or_else(|| self.files());
            if let Some(settings) = &mut self.settings {
                settings.config.abilities = abilities.clone();
                settings.config.files = files;
            }
            let id = port.remote(RemoteCall::SetAbilities {
                abilities,
                files,
                token_days: None,
            });
            self.waiting.insert(id, Wait::Abilities);
        }
        if actions.pair {
            self.error = None;
            let id = port.remote(RemoteCall::Pair);
            self.waiting.insert(id, Wait::Pair);
        }
        if actions.copy
            && let Some(pairing) = &self.pairing
        {
            ctx.copy_text(pairing.link.expose().to_owned());
            *cx.toast = Some(Toast {
                tone: ToastTone::Changed,
                title: "Copied".to_owned(),
                sub: "Pairing link".to_owned(),
                undo: None,
            });
        }
        if let Some(device) = actions.revoke {
            self.confirm_revoke = Some(device);
        }
        if actions.cancel {
            self.confirm_revoke = None;
        }
        if let Some(device) = actions.confirm {
            self.error = None;
            let id = port.remote(RemoteCall::Revoke { device });
            self.waiting.insert(id, Wait::Revoke);
        }
        if let Some((pending, allow)) = actions.answer {
            self.error = None;
            if let Some(settings) = &mut self.settings {
                settings.pending.retain(|phone| phone.id != pending);
            }
            let id = port.remote(RemoteCall::Confirm { pending, allow });
            self.waiting.insert(id, Wait::Confirm);
        }
    }

    fn save_network(&mut self, port: &mut dyn AgentPort) {
        let Some(number) = self
            .port_text
            .trim()
            .parse::<u16>()
            .ok()
            .filter(|number| *number >= 1024)
        else {
            self.error = Some("The port must be a whole number from 1024 to 65535.".to_owned());
            return;
        };
        let hosts: Vec<String> = self
            .hosts_text
            .split(',')
            .map(|host| host.trim().to_owned())
            .filter(|host| !host.is_empty())
            .collect();
        self.error = None;
        let mode = self.effective();
        let id = port.remote(RemoteCall::SetMode {
            mode,
            interface: self.chosen_interface(mode),
            hosts: Some(hosts),
            port: Some(number),
        });
        self.waiting.insert(id, Wait::Mode);
    }
}

pub fn refusal_text(refusal: &RemoteRefusal, now: UnixMs) -> String {
    match refusal {
        RemoteRefusal::NoInterface {
            mode: RemoteMode::Tailscale,
            ..
        } => "No Tailscale interface on this computer. Install Tailscale and sign in yourself, then choose Tailscale again.".to_owned(),
        RemoteRefusal::NoInterface { valid, .. } => format!(
            "No private network interface found for Same Wi-Fi.{}",
            names_hint(valid)
        ),
        RemoteRefusal::Several { valid } => format!(
            "{} interfaces have private addresses; choose one.{}",
            valid.len(),
            names_hint(valid)
        ),
        RemoteRefusal::PublicAddress { interface } => format!(
            "Interface \"{interface}\" has a public address; Same Wi-Fi listens only on private addresses."
        ),
        RemoteRefusal::BadHost { host } => format!("\"{host}\" is not a valid host name."),
        RemoteRefusal::PortBusy { port } => {
            format!("Port {port} is in use; choose another port.")
        }
        RemoteRefusal::TooManyDevices { max } => {
            format!("{max} phones are paired; revoke one first.")
        }
        RemoteRefusal::PairingLocked { until_ms } => {
            let minutes = ((*until_ms - now).max(0) + 59_999) / 60_000;
            format!("Pairing is locked for {minutes} more minutes after wrong codes.")
        }
        RemoteRefusal::Off => "Remote access is off; turn it on first.".to_owned(),
        RemoteRefusal::NotFound { device, .. } => format!("No paired phone #{}.", device.0),
        RemoteRefusal::NotYet { what } => format!("{what} is not in this Forge yet."),
        RemoteRefusal::Unavailable { reason } => format!("Remote access is unavailable: {reason}."),
    }
}

fn names_hint(valid: &[String]) -> String {
    if valid.is_empty() {
        String::new()
    } else {
        format!(" ({})", valid.join(", "))
    }
}

fn failure_text(why: &str) -> String {
    match refusal_code(why) {
        Some(SurfaceErrorCode::NotAllowed) => {
            "Only you can change remote access, from this page.".to_owned()
        }
        _ => why.to_owned(),
    }
}

pub fn masked_link(link: &str) -> String {
    match link.find(CODE_MARK) {
        Some(at) => format!("{}{CODE_MARK}{MASK}", &link[..at]),
        None => MASK.to_owned(),
    }
}

pub fn countdown(expires_ms: UnixMs, now: UnixMs) -> String {
    let seconds = ((expires_ms - now).max(0) + 999) / 1000;
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

fn expires_text(expires_ms: UnixMs, now: UnixMs) -> String {
    let left = expires_ms - now;
    if left <= 0 {
        return "expired".to_owned();
    }
    match (left + DAY_MS - 1) / DAY_MS {
        1 => "expires in 1 day".to_owned(),
        days => format!("expires in {days} days"),
    }
}

fn device_meta(row: &DeviceRow, now: UnixMs) -> String {
    let seen = match (row.active, row.last_seen_ms) {
        (true, _) => "active now".to_owned(),
        (false, Some(at)) => format!("seen {}", ago_label(at, now)),
        (false, None) => "never seen".to_owned(),
    };
    format!(
        "paired {} · {seen} · {}",
        day_month(row.paired_ms),
        expires_text(row.expires_ms, now)
    )
}

fn luminance(color: Color32) -> u32 {
    u32::from(color.r()) * 299 + u32::from(color.g()) * 587 + u32::from(color.b()) * 114
}

fn qr_inks(colors: &Colors) -> (Color32, Color32) {
    let dark = if luminance(colors.bg) <= luminance(colors.text_strong) {
        colors.bg
    } else {
        colors.text_strong
    };
    (colors.bone, dark)
}

fn qr_image(qr: &Qr, light: Color32, dark: Color32) -> ColorImage {
    let pixels = qr
        .dark
        .iter()
        .map(|&on| if on { dark } else { light })
        .collect();
    ColorImage::new([qr.width, qr.width], pixels)
}

fn status_card(ui: &mut Ui, theme: &Theme, state: &State) {
    let c = theme.colors;
    let mode = state.mode();
    let listening = state.status.as_ref().map(|status| status.listening.clone());
    let host = state
        .settings
        .as_ref()
        .and_then(|settings| settings.url.as_deref())
        .map(|url| {
            url.split_once("://")
                .map_or(url, |(_, rest)| rest)
                .to_owned()
        });
    let (color, title, note) = match (mode, listening) {
        (RemoteMode::Off, _) | (_, None | Some(Listening::Off)) => (
            c.dot_idle,
            "Remote access is off".to_owned(),
            "Forge listens only on this computer".to_owned(),
        ),
        (_, Some(Listening::Waiting { why })) => {
            (c.warn, format!("Waiting for {why}"), String::new())
        }
        (RemoteMode::Tailscale, Some(Listening::On { .. })) => (
            c.ok,
            "Tailscale connected".to_owned(),
            "Encrypted, private to your devices".to_owned(),
        ),
        (_, Some(Listening::On { .. })) => (
            c.ok,
            "Listening on Wi-Fi".to_owned(),
            "Encrypted with Forge's own certificate".to_owned(),
        ),
    };
    kit::card(ui, theme, None, 11, |ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = theme.space.s10;
            kit::dot(ui, theme, color);
            ui.label(
                RichText::new(title)
                    .font(font_regular(theme.text.dense))
                    .color(c.text),
            );
            if let Some(host) = &host {
                kit::mono(ui, theme, host, c.text_muted);
            }
            kit::right(ui, |ui| {
                ui.label(
                    RichText::new(note)
                        .font(font_regular(theme.text.meta))
                        .color(c.text_muted),
                );
            });
        });
    });
}

fn network_rows(ui: &mut Ui, theme: &Theme, state: &mut State, actions: &mut Actions) {
    let saving = state
        .waiting
        .values()
        .any(|wait| matches!(wait, Wait::Mode));
    let mode = state.effective();
    if mode == RemoteMode::Off {
        return;
    }
    ui.add_space(theme.space.s8);
    let candidates = state.candidates(mode);
    if candidates.len() > 1 {
        let choices: Vec<Choice> = candidates
            .iter()
            .map(|row| Choice::new(&row.name, &row.name))
            .collect();
        let current = state
            .chosen_interface(mode)
            .and_then(|name| candidates.iter().position(|row| row.name == name))
            .unwrap_or(0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = theme.space.s12;
            ui.label(
                RichText::new("Interface")
                    .font(font_regular(theme.text.dense))
                    .color(theme.colors.text),
            );
            if let Some(picked) = Dropdown::new("settings.remote.interface", &choices, current)
                .protected()
                .show(ui, theme)
            {
                actions.interface = Some(choices[picked].key.clone());
            }
        });
        ui.add_space(theme.space.s6);
    }
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = theme.space.s8;
        ui.set_min_height(theme.sizes.input);
        ui.label(
            RichText::new("Port")
                .font(font_regular(theme.text.dense))
                .color(theme.colors.text),
        );
        let port_field = TextBox::new("settings.remote.port", "Remote port")
            .width(theme.space.s22 * 4.0)
            .mono(true)
            .protected()
            .show(ui, theme, &mut state.port_text);
        actions.save_network |= kit::entered(&port_field) && !saving;
        ui.label(
            RichText::new("Host names")
                .font(font_regular(theme.text.dense))
                .color(theme.colors.text),
        );
        let hosts_field = TextBox::new("settings.remote.hosts", "Allowed host names")
            .width(theme.space.s22 * 12.0)
            .hint("comma separated, optional")
            .mono(true)
            .protected()
            .show(ui, theme, &mut state.hosts_text);
        actions.save_network |= kit::entered(&hosts_field) && !saving;
        if Btn::new("settings.remote.network.save", "Save")
            .off(saving.then_some("waiting for the daemon's answer"))
            .protected()
            .action(REMOTE_MODE_SET)
            .clicked(ui, theme)
        {
            actions.save_network = true;
        }
    });
    if mode == RemoteMode::Lan
        && let Some(print) = state
            .settings
            .as_ref()
            .and_then(|settings| settings.fingerprint.as_deref())
    {
        ui.add_space(theme.space.s8);
        kit::note(
            ui,
            theme,
            "Your phone shows a certificate warning once. Compare this fingerprint, then continue.",
        );
        kit::mono(ui, theme, print, theme.colors.text_muted);
    }
}

fn pair_section(ui: &mut Ui, theme: &Theme, state: &mut State, actions: &mut Actions) {
    let c = theme.colors;
    let now = state.now();
    let listening = state
        .status
        .as_ref()
        .is_some_and(|status| matches!(status.listening, Listening::On { .. }));
    if !listening {
        return;
    }
    ui.add_space(theme.space.s22);
    let Some(pairing) = state.pairing.as_mut() else {
        kit::heading(ui, theme, "Pair a phone");
        ui.add_space(theme.space.s8);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = theme.space.s10;
            if Btn::new("settings.remote.pair.show", "Show pairing code")
                .primary()
                .protected()
                .action(REMOTE_PAIR)
                .clicked(ui, theme)
            {
                actions.pair = true;
            }
            let note = if state.code_expired {
                "The last code expired. A new code lives for 2 minutes."
            } else {
                "A one-time code that lives for 2 minutes."
            };
            kit::muted_sized(ui, theme, note, theme.text.meta);
        });
        return;
    };
    let (light, dark) = qr_inks(&c);
    if let Some(qr) = pairing.qr.as_mut()
        && qr.texture.is_none()
    {
        qr.texture = Some(ui.ctx().load_texture(
            "forge-remote-pair-qr",
            qr_image(qr, light, dark),
            TextureOptions::NEAREST,
        ));
    }
    let masked = masked_link(pairing.link.expose());
    let remaining = countdown(pairing.expires_ms, now);
    let fingerprint = pairing.fingerprint.clone();
    ui.ctx().request_repaint_after(Duration::from_secs(1));
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = theme.space.s22;
        if let Some(qr) = &pairing.qr
            && let Some(texture) = &qr.texture
        {
            let module = (theme.space.s22 * 8.0 / qr.width as f32).floor().max(3.0);
            let side = module * qr.width as f32;
            Frame::new()
                .fill(light)
                .stroke(Stroke::new(1.0, light))
                .corner_radius(CornerRadius::same(theme.radii.r9))
                .inner_margin(Margin::same(theme.space.s14 as i8))
                .show(ui, |ui| {
                    ui.add(egui::Image::new(egui::load::SizedTexture::new(
                        texture.id(),
                        vec2(side, side),
                    )));
                });
        }
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = theme.space.s10;
            kit::heading(ui, theme, "Pair a phone");
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                let font = font_regular(theme.text.base);
                ui.label(
                    RichText::new("Scan with your phone's camera, then tap ")
                        .font(font.clone())
                        .color(c.text),
                );
                ui.label(
                    RichText::new("Confirm")
                        .font(font_semibold(theme.text.base))
                        .color(c.text),
                );
                ui.label(
                    RichText::new(" on the page that opens.")
                        .font(font)
                        .color(c.text),
                );
            });
            Frame::new()
                .fill(c.surface)
                .stroke(Stroke::new(1.0, c.border_strong))
                .corner_radius(CornerRadius::same(theme.radii.r7))
                .inner_margin(Margin::symmetric(
                    theme.space.s10 as i8,
                    theme.space.s8 as i8,
                ))
                .show(ui, |ui| {
                    ui.label(
                        RichText::new(masked)
                            .font(egui::FontId::monospace(theme.text.meta))
                            .color(c.text_2),
                    );
                });
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = theme.space.s8;
                if Btn::new("settings.remote.pair.copy", "Copy link")
                    .protected()
                    .action(REMOTE_PAIR)
                    .clicked(ui, theme)
                {
                    actions.copy = true;
                }
                if Btn::new("settings.remote.pair.new", "New code")
                    .protected()
                    .action(REMOTE_PAIR)
                    .clicked(ui, theme)
                {
                    actions.pair = true;
                }
                kit::muted_sized(
                    ui,
                    theme,
                    &format!("One-time code · expires in {remaining}"),
                    theme.text.meta,
                );
            });
            if let Some(print) = fingerprint {
                kit::note(
                    ui,
                    theme,
                    &format!(
                        "Certificate fingerprint {print}. Forge renews this certificate every year; the fingerprint then changes and each phone warns once more."
                    ),
                );
            }
        });
    });
}

pub fn fenced(text: &str) -> String {
    text.chars()
        .filter(|ch| !ch.is_control() && !matches!(ch, '\u{200B}'..='\u{200F}' | '\u{2028}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{FEFF}'))
        .take(40)
        .collect()
}

fn pending_section(ui: &mut Ui, theme: &Theme, state: &State, actions: &mut Actions) {
    let now = state.now();
    let pending: Vec<&PendingPhone> = state
        .settings
        .iter()
        .flat_map(|settings| settings.pending.iter())
        .filter(|phone| phone.expires_ms > now)
        .collect();
    if pending.is_empty() {
        return;
    }
    ui.ctx().request_repaint_after(Duration::from_secs(1));
    ui.add_space(theme.space.s22);
    kit::heading(ui, theme, "A phone wants to pair");
    ui.add_space(theme.space.s8);
    for phone in pending {
        kit::card(ui, theme, None, 11, |ui| {
            ui.horizontal(|ui| {
                ui.set_min_height(theme.sizes.button);
                ui.spacing_mut().item_spacing.x = theme.space.s10;
                ui.label(
                    RichText::new(format!("“{}”", fenced(&phone.name)))
                        .font(font_medium(theme.text.dense))
                        .color(theme.colors.text),
                );
                kit::muted_sized(
                    ui,
                    theme,
                    &format!(
                        "{} · decide within {}",
                        fenced(&phone.agent),
                        countdown(phone.expires_ms, now)
                    ),
                    theme.text.meta,
                );
                kit::right(ui, |ui| {
                    if Btn::new(
                        &format!("settings.remote.pending.deny:{}", phone.id),
                        "Deny",
                    )
                    .protected()
                    .clicked(ui, theme)
                    {
                        actions.answer = Some((phone.id, false));
                    }
                    if Btn::new(
                        &format!("settings.remote.pending.allow:{}", phone.id),
                        "Allow",
                    )
                    .primary()
                    .protected()
                    .clicked(ui, theme)
                    {
                        actions.answer = Some((phone.id, true));
                    }
                });
            });
            kit::note(
                ui,
                theme,
                "Allow only if this is your phone and you just scanned the code. Nothing is paired until you press Allow.",
            );
        });
        ui.add_space(theme.space.s6);
    }
}

fn devices_section(ui: &mut Ui, theme: &Theme, state: &State, actions: &mut Actions) {
    let c = theme.colors;
    let now = state.now();
    ui.add_space(theme.space.s22);
    kit::heading(ui, theme, "Paired devices");
    ui.add_space(theme.space.s8);
    let devices: &[DeviceRow] = state
        .status
        .as_ref()
        .map_or(&[], |status| status.devices.as_slice());
    if devices.is_empty() {
        kit::muted(ui, theme, "No phones are paired.");
        return;
    }
    for row in devices {
        let confirming = state.confirm_revoke == Some(row.id);
        kit::card(ui, theme, None, 11, |ui| {
            ui.horizontal(|ui| {
                ui.set_min_height(theme.sizes.button);
                ui.spacing_mut().item_spacing.x = theme.space.s10;
                kit::dot(ui, theme, if row.active { c.ok } else { c.dot_idle });
                ui.label(
                    RichText::new(&row.name)
                        .font(font_medium(theme.text.dense))
                        .color(c.text),
                );
                kit::muted_sized(ui, theme, &device_meta(row, now), theme.text.meta);
                kit::right(ui, |ui| {
                    if confirming {
                        if kit::form_escape(ui) {
                            actions.cancel = true;
                        }
                        if Btn::new(
                            &format!("settings.remote.device.revoke.confirm:{}", row.id.0),
                            "Revoke now",
                        )
                        .danger()
                        .protected()
                        .action(REMOTE_DEVICE_REVOKE)
                        .clicked(ui, theme)
                        {
                            actions.confirm = Some(row.id);
                        }
                        if Btn::new(
                            &format!("settings.remote.device.revoke.cancel:{}", row.id.0),
                            "Cancel",
                        )
                        .clicked(ui, theme)
                        {
                            actions.cancel = true;
                        }
                        kit::muted_sized(
                            ui,
                            theme,
                            "This phone loses access at once.",
                            theme.text.meta,
                        );
                    } else if Btn::new(
                        &format!("settings.remote.device.revoke:{}", row.id.0),
                        "Revoke",
                    )
                    .danger()
                    .protected()
                    .action(REMOTE_DEVICE_REVOKE)
                    .clicked(ui, theme)
                    {
                        actions.revoke = Some(row.id);
                    }
                });
            });
        });
        ui.add_space(theme.space.s6);
    }
}

fn abilities_section(ui: &mut Ui, theme: &Theme, state: &State, actions: &mut Actions) {
    ui.add_space(theme.space.s22);
    kit::heading(ui, theme, "What a paired phone can do");
    ui.add_space(theme.space.s8);
    let abilities = state.abilities();
    let column = (ui.available_width() - theme.space.s18) / 2.0;
    egui::Grid::new("settings_remote_abilities")
        .num_columns(2)
        .min_col_width(column.max(0.0))
        .spacing(vec2(theme.space.s18, theme.space.s8))
        .show(ui, |ui| {
            for (index, (ability, label)) in ABILITIES.iter().enumerate() {
                let on = abilities.contains(*ability);
                if Check::new(
                    &format!("settings.remote.ability.{}", ability.as_str()),
                    label,
                    on,
                )
                .protected()
                .action(REMOTE_ABILITIES_SET)
                .show(ui, theme)
                {
                    let mut next = abilities.clone();
                    if on {
                        next.remove(*ability);
                    } else {
                        next.insert(*ability);
                    }
                    actions.abilities = Some(next);
                }
                if index % 2 == 1 {
                    ui.end_row();
                }
            }
        });
    ui.add_space(theme.space.s4);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = theme.space.s10;
        ui.label(
            RichText::new("Files")
                .font(font_regular(theme.text.dense))
                .color(theme.colors.text),
        );
        let current = FILE_VALUES
            .iter()
            .position(|value| *value == state.files())
            .unwrap_or(0);
        let picked = Seg::new("settings.remote.files", &FILES, Some(current))
            .item_off(1, "not in this Forge yet")
            .item_off(2, "not in this Forge yet")
            .action(REMOTE_ABILITIES_SET)
            .protected()
            .show(ui, theme);
        if let Some(index) = picked
            && index != current
        {
            actions.files = Some(FILE_VALUES[index]);
        }
    });
    ui.add_space(theme.space.s4);
    kit::note(
        ui,
        theme,
        "Settings, MCP servers, the Vault and shutting Forge down are never reachable from a phone.",
    );
}

pub fn show(ui: &mut Ui, state: &mut State, port: &mut dyn AgentPort, cx: &mut Cx<'_>) {
    let theme = *cx.theme;
    state.refresh(port);
    state.expire_code();
    kit::page_header(
        ui,
        &theme,
        Page::Remote.title(),
        "Control Forge from your phone. Off by default; the app only listens on this computer until you turn it on.",
    );
    if state.sample {
        ui.add_space(theme.space.s6);
        kit::chip(ui, &theme, "sample data", theme.colors.text_muted);
    }
    ui.add_space(theme.space.s22);
    kit::heading(ui, &theme, "How your phone reaches this computer");
    ui.add_space(theme.space.s10);
    let mut actions = Actions::default();
    let current = MODE_VALUES
        .iter()
        .position(|mode| *mode == state.mode())
        .unwrap_or(0);
    let mut seg = Seg::new("settings.remote.mode", &MODES, Some(current))
        .action(REMOTE_MODE_SET)
        .protected();
    if !state.has_tailnet() {
        seg = seg.item_off(2, "no Tailscale interface");
    }
    if let Some(index) = seg.show(ui, &theme)
        && MODE_VALUES[index] != state.mode()
    {
        actions.mode = Some(MODE_VALUES[index]);
    }
    ui.add_space(theme.space.s10);
    status_card(ui, &theme, state);
    network_rows(ui, &theme, state, &mut actions);
    pair_section(ui, &theme, state, &mut actions);
    if let Some(error) = &state.error {
        ui.add_space(theme.space.s8);
        ui.label(
            RichText::new(error)
                .font(font_regular(theme.text.small))
                .color(theme.colors.error),
        );
    }
    pending_section(ui, &theme, state, &mut actions);
    devices_section(ui, &theme, state, &mut actions);
    abilities_section(ui, &theme, state, &mut actions);
    let ctx = ui.ctx().clone();
    state.run(port, actions, cx, &ctx);
}

pub fn apply(state: &mut State, id: PortCommandId, result: &Result<PortOutcome, String>) {
    let Some(wait) = state.waiting.remove(&id) else {
        return;
    };
    match result {
        Ok(PortOutcome::Remote { reply, .. }) => state.apply_reply(wait, (**reply).clone()),
        Ok(_) => {}
        Err(why) => {
            state.error = Some(failure_text(why));
            state.settings_inflight = false;
            state.status_inflight = false;
            state.settings_dirty = !matches!(wait, Wait::Settings | Wait::Status);
        }
    }
}

pub fn reconnected(state: &mut State) {
    if !state.sample {
        state.settings_dirty = true;
        state.status_dirty = true;
        state.settings_inflight = false;
        state.status_inflight = false;
    }
}

pub fn event(state: &mut State, event: &Event) {
    if event.kind == REMOTE_CHANGED && !state.sample {
        state.settings_dirty = true;
        state.status_dirty = true;
    }
}
