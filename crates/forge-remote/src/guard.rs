use std::collections::HashMap;
use std::net::IpAddr;
use std::time::{Duration, Instant};

use forge_core::ipc_remote::DeviceId;

use crate::token::DeviceToken;

pub const SECURITY_HEADERS: &[(&str, &str)] = &[
    (
        "Content-Security-Policy",
        "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self' data:; font-src 'self'; connect-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'",
    ),
    ("X-Content-Type-Options", "nosniff"),
    ("Referrer-Policy", "no-referrer"),
    ("X-Frame-Options", "DENY"),
];

#[derive(Debug, Clone)]
pub struct Origins {
    tls: bool,
    port: u16,
    bound: IpAddr,
    hosts: Vec<String>,
}

impl Origins {
    pub fn new(tls: bool, port: u16, bound: IpAddr, hosts: &[String]) -> Self {
        Origins {
            tls,
            port,
            bound: crate::net::canonical(bound),
            hosts: hosts
                .iter()
                .map(|host| host.to_ascii_lowercase())
                .filter(|host| valid_host_name(host))
                .collect(),
        }
    }

    fn default_port(&self) -> u16 {
        if self.tls { 443 } else { 80 }
    }

    pub fn host_ok(&self, host: &str) -> bool {
        if host.is_empty() || host.len() > HOST_CHARS_MAX {
            return false;
        }
        let (name, port) = if let Some(rest) = host.strip_prefix('[') {
            let Some((inside, after)) = rest.split_once(']') else {
                return false;
            };
            let port = match after {
                "" => None,
                _ => match after.strip_prefix(':') {
                    Some(port) => Some(port),
                    None => return false,
                },
            };
            match inside.parse::<std::net::Ipv6Addr>() {
                Ok(addr) => {
                    return self.port_ok(port) && IpAddr::V6(addr) == self.bound;
                }
                Err(_) => return false,
            }
        } else {
            match host.rsplit_once(':') {
                Some((name, port)) => (name, Some(port)),
                None => (host, None),
            }
        };
        if !self.port_ok(port) {
            return false;
        }
        if let Ok(addr) = name.parse::<std::net::Ipv4Addr>() {
            return IpAddr::V4(addr) == self.bound;
        }
        let name = name.strip_suffix('.').unwrap_or(name).to_ascii_lowercase();
        valid_host_name(&name) && self.hosts.contains(&name)
    }

    fn port_ok(&self, port: Option<&str>) -> bool {
        match port {
            None => self.port == self.default_port(),
            Some(text) => {
                !text.is_empty()
                    && text.len() <= 5
                    && text.bytes().all(|byte| byte.is_ascii_digit())
                    && text.parse::<u16>().ok() == Some(self.port)
            }
        }
    }

    pub fn origin_ok(&self, origin: &str) -> bool {
        let scheme = if self.tls { "https://" } else { "http://" };
        match origin.strip_prefix(scheme) {
            Some(authority) => {
                !authority.contains(['/', '?', '#', '@', ' ']) && self.host_ok(authority)
            }
            None => false,
        }
    }

    pub fn base_url(&self) -> String {
        let scheme = if self.tls { "https" } else { "http" };
        if let Some(host) = self.hosts.first() {
            return format!("{scheme}://{host}:{}", self.port);
        }
        match self.bound {
            IpAddr::V4(addr) => format!("{scheme}://{addr}:{}", self.port),
            IpAddr::V6(addr) => format!("{scheme}://[{addr}]:{}", self.port),
        }
    }

    pub fn computer(&self) -> String {
        self.hosts
            .first()
            .and_then(|host| host.split('.').next())
            .filter(|label| !label.is_empty())
            .map_or_else(|| "This computer".to_owned(), str::to_owned)
    }
}

const HOST_CHARS_MAX: usize = 260;

pub fn valid_host_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 253
        && name.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'.' || byte == b'-'
        })
        && name.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
        })
        && name.parse::<IpAddr>().is_err()
}

pub const COOKIE_NAME: &str = "forge_device";
pub const SECURE_COOKIE_NAME: &str = "__Host-forge_device";

pub fn cookie_name(secure: bool) -> &'static str {
    if secure {
        SECURE_COOKIE_NAME
    } else {
        COOKIE_NAME
    }
}

pub fn set_cookie(token: &DeviceToken, max_age: Duration, secure: bool) -> String {
    let name = cookie_name(secure);
    let secure = if secure { "; Secure" } else { "" };
    format!(
        "{name}={}; Path=/; Max-Age={}; HttpOnly; SameSite=Strict{secure}",
        token.expose(),
        max_age.as_secs()
    )
}

pub fn clear_cookie(secure: bool) -> String {
    let name = cookie_name(secure);
    let secure = if secure { "; Secure" } else { "" };
    format!("{name}=; Path=/; Max-Age=0; HttpOnly; SameSite=Strict{secure}")
}

pub fn cookie<'a>(headers: impl IntoIterator<Item = &'a str>) -> Option<&'a str> {
    cookie_for(headers, false)
}

pub fn cookie_for<'a>(headers: impl IntoIterator<Item = &'a str>, secure: bool) -> Option<&'a str> {
    let wanted = cookie_name(secure);
    headers
        .into_iter()
        .flat_map(|header| header.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .find(|(name, _)| *name == wanted)
        .map(|(_, value)| value.trim())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LimitKey {
    PairPeer(IpAddr),
    PairTotal,
    BadAuth(IpAddr),
    Read(DeviceId),
    Act(DeviceId),
    Decide(DeviceId),
}

impl LimitKey {
    pub fn per_minute(self) -> u32 {
        match self {
            LimitKey::PairPeer(_) => 5,
            LimitKey::PairTotal => 20,
            LimitKey::BadAuth(_) => 20,
            LimitKey::Read(_) => 240,
            LimitKey::Act(_) => 60,
            LimitKey::Decide(_) => 30,
        }
    }

    pub fn penalty(self) -> Option<Duration> {
        match self {
            LimitKey::BadAuth(_) => Some(Duration::from_secs(5 * 60)),
            _ => None,
        }
    }
}

const WINDOW: Duration = Duration::from_secs(60);
const KEYS_MAX: usize = 8192;

#[derive(Debug)]
struct Window {
    start: Instant,
    count: u32,
    blocked_until: Option<Instant>,
}

#[derive(Debug, Default)]
pub struct Limits {
    windows: HashMap<LimitKey, Window>,
}

impl Limits {
    pub fn allow(&mut self, key: LimitKey, now: Instant) -> bool {
        if self.windows.len() >= KEYS_MAX && !self.windows.contains_key(&key) {
            self.windows.retain(|_, window| {
                window.blocked_until.is_some_and(|until| until > now)
                    || now.saturating_duration_since(window.start) < WINDOW
            });
        }
        let window = self.windows.entry(key).or_insert(Window {
            start: now,
            count: 0,
            blocked_until: None,
        });
        if let Some(until) = window.blocked_until {
            if until > now {
                return false;
            }
            window.blocked_until = None;
            window.count = 0;
            window.start = now;
        }
        if now.saturating_duration_since(window.start) >= WINDOW {
            window.start = now;
            window.count = 0;
        }
        window.count = window.count.saturating_add(1);
        if window.count <= key.per_minute() {
            return true;
        }
        if let Some(penalty) = key.penalty() {
            window.blocked_until = Some(now + penalty);
        }
        false
    }

    pub fn blocked(&self, key: LimitKey, now: Instant) -> bool {
        self.windows.get(&key).is_some_and(|window| {
            window.blocked_until.is_some_and(|until| until > now)
                || (now.saturating_duration_since(window.start) < WINDOW
                    && window.count > key.per_minute())
        })
    }

    pub fn retry_after(&self, key: LimitKey, now: Instant) -> Duration {
        match self.windows.get(&key) {
            Some(window) => match window.blocked_until {
                Some(until) if until > now => until - now,
                _ => WINDOW.saturating_sub(now.saturating_duration_since(window.start)),
            },
            None => Duration::ZERO,
        }
    }
}

pub fn fetch_site_ok(value: Option<&str>, write: bool) -> bool {
    match value {
        None => true,
        Some("same-origin") => true,
        Some("none") => !write,
        Some(_) => false,
    }
}

pub fn json_content_type(value: Option<&str>) -> bool {
    value.is_some_and(|value| {
        value
            .split(';')
            .next()
            .is_some_and(|media| media.trim().eq_ignore_ascii_case("application/json"))
    })
}
