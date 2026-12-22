use std::collections::HashMap;

use forge_browser::capture::PageRaw;
use forge_core::ipc_evidence::{CapturePart, ItemRef, SUMMARY_MAX};
use serde::{Deserialize, Serialize};

pub const DIGEST_FILE: &str = "digest.json";
pub const SCREENSHOT_FILE: &str = "screenshot.png";
const PER_KIND: usize = 8;
const TITLE_SHOWN: usize = 80;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CaptureDigest {
    pub title: String,
    pub assets: u32,
    pub colours: Vec<String>,
    pub fonts: Vec<String>,
    pub radius: Vec<String>,
    pub spacing: Vec<String>,
}

impl CaptureDigest {
    pub fn summary(&self) -> String {
        let title: String = self.title.chars().take(TITLE_SHOWN).collect();
        let mut text = format!(
            "page \"{title}\", {} assets, {} colours, {} fonts",
            self.assets,
            self.colours.len(),
            self.fonts.len()
        );
        forge_browser::capture::cut(&mut text, SUMMARY_MAX);
        text
    }
}

const LANDED_SHOWN: usize = 120;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LandedError {
    #[error("the page reported no usable address, so the capture was not saved")]
    NoUrl,
    #[error(
        "the page moved to another site ({landed}), so the capture was not saved; capture that URL itself if it is the one you want"
    )]
    OtherOrigin { landed: String },
    #[error(
        "the page is on this computer or a private network ({host}), so the capture was not saved; ask the user to run it from Evidence if they want it"
    )]
    Private { host: String },
}

pub fn is_private_ip(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => {
            let [a, b, ..] = v4.octets();
            v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || v4.is_unspecified()
                || v4.is_broadcast()
                || a == 0
                || (a == 100 && (64..128).contains(&b))
                || (a == 192 && b == 0 && v4.octets()[2] == 0)
                || a >= 240
        }
        std::net::IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_private_ip(std::net::IpAddr::V4(v4));
            }
            let first = v6.segments()[0];
            v6.is_loopback()
                || v6.is_unspecified()
                || (first & 0xfe00) == 0xfc00
                || (first & 0xffc0) == 0xfe80
                || (first & 0xffc0) == 0xfec0
        }
    }
}

fn shown_url(text: &str) -> String {
    let mut out = forge_core::browser::strip_url_query_and_fragment(text);
    forge_browser::capture::cut(&mut out, LANDED_SHOWN);
    out
}

pub fn check_landed(
    requested: &str,
    landed: &str,
    person_asked: bool,
    resolve: impl Fn(&str, u16) -> Option<Vec<std::net::IpAddr>>,
) -> Result<(), LandedError> {
    let landed_url = url::Url::parse(landed).map_err(|_| LandedError::NoUrl)?;
    let requested_url = url::Url::parse(requested).map_err(|_| LandedError::NoUrl)?;
    if !matches!(landed_url.scheme(), "http" | "https") {
        return Err(LandedError::NoUrl);
    }
    if landed_url.origin() != requested_url.origin() {
        return Err(LandedError::OtherOrigin {
            landed: shown_url(landed),
        });
    }
    if person_asked {
        return Ok(());
    }
    let port = landed_url.port_or_known_default().unwrap_or(0);
    let host = landed_url.host_str().unwrap_or_default().to_owned();
    let private = || LandedError::Private {
        host: host.chars().take(LANDED_SHOWN).collect(),
    };
    let addresses = match landed_url.host() {
        Some(url::Host::Ipv4(ip)) => vec![std::net::IpAddr::V4(ip)],
        Some(url::Host::Ipv6(ip)) => vec![std::net::IpAddr::V6(ip)],
        Some(url::Host::Domain(name)) => {
            let lower = name.trim_end_matches('.').to_ascii_lowercase();
            if lower == "localhost" || lower.ends_with(".localhost") {
                return Err(private());
            }
            resolve(name, port).ok_or_else(private)?
        }
        None => return Err(LandedError::NoUrl),
    };
    if addresses.is_empty() || addresses.into_iter().any(is_private_ip) {
        return Err(private());
    }
    Ok(())
}

pub fn system_resolve(host: &str, port: u16) -> Option<Vec<std::net::IpAddr>> {
    use std::net::ToSocketAddrs;
    (host, port)
        .to_socket_addrs()
        .ok()
        .map(|addrs| addrs.map(|addr| addr.ip()).collect())
}

pub fn part_file(item: &ItemRef, part: CapturePart) -> Option<&'static str> {
    match (item, part) {
        (ItemRef::Capture(_) | ItemRef::Rea(_), CapturePart::Summary) => Some("summary.txt"),
        (ItemRef::Capture(_), CapturePart::A11y) => Some("a11y.txt"),
        (ItemRef::Capture(_), CapturePart::Styles) => Some("styles.json"),
        (ItemRef::Capture(_), CapturePart::Assets) => Some("assets.json"),
        (ItemRef::Capture(_), CapturePart::Html) => Some("page.html"),
        (ItemRef::Rea(_), CapturePart::Result) => Some("result.json"),
        (ItemRef::Capture(_), CapturePart::Result)
        | (
            ItemRef::Rea(_),
            CapturePart::A11y | CapturePart::Styles | CapturePart::Assets | CapturePart::Html,
        )
        | (ItemRef::Note(_), _) => None,
    }
}

pub fn parts_of(item: &ItemRef) -> &'static [CapturePart] {
    match item {
        ItemRef::Capture(_) => &[
            CapturePart::Summary,
            CapturePart::A11y,
            CapturePart::Styles,
            CapturePart::Assets,
            CapturePart::Html,
        ],
        ItemRef::Rea(_) => &[CapturePart::Summary, CapturePart::Result],
        ItemRef::Note(_) => &[],
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Use {
    Colour,
    Font,
    Radius,
    Spacing,
}

fn use_of(property: &str) -> Option<Use> {
    match property {
        "color" | "background-color" | "border-top-color" | "border-color" => Some(Use::Colour),
        "font-family" => Some(Use::Font),
        "border-radius" | "border-top-left-radius" => Some(Use::Radius),
        "padding" | "padding-top" | "padding-left" | "margin" | "margin-top" | "margin-bottom"
        | "gap" => Some(Use::Spacing),
        _ => None,
    }
}

fn channel(text: &str) -> Option<u8> {
    text.trim()
        .parse::<f64>()
        .ok()
        .map(|v| v.clamp(0.0, 255.0).round() as u8)
}

fn colour(value: &str) -> Option<String> {
    let value = value.trim().to_ascii_lowercase();
    if value.is_empty() || value == "transparent" || value == "currentcolor" {
        return None;
    }
    let inner = value
        .strip_prefix("rgba(")
        .or_else(|| value.strip_prefix("rgb("))
        .and_then(|rest| rest.strip_suffix(')'));
    let Some(inner) = inner else {
        return Some(value);
    };
    let parts: Vec<&str> = inner
        .split([',', ' ', '/'])
        .filter(|p| !p.is_empty())
        .collect();
    let alpha = match parts.get(3) {
        None => 1.0,
        Some(alpha) => alpha.trim().parse::<f64>().unwrap_or(1.0),
    };
    if alpha <= 0.0 {
        return None;
    }
    match (parts.first(), parts.get(1), parts.get(2)) {
        (Some(r), Some(g), Some(b)) if alpha >= 1.0 => {
            let (r, g, b) = (channel(r)?, channel(g)?, channel(b)?);
            Some(format!("#{r:02x}{g:02x}{b:02x}"))
        }
        _ => Some(value),
    }
}

fn font(value: &str) -> Option<String> {
    let first = value
        .split(',')
        .next()?
        .trim()
        .trim_matches(['"', '\''])
        .trim();
    (!first.is_empty()).then(|| first.to_owned())
}

fn length(value: &str) -> Option<String> {
    let value = value.trim();
    let zero = value
        .split_whitespace()
        .all(|part| part == "0" || part == "0px");
    (!value.is_empty() && !zero && value != "normal" && value != "auto").then(|| value.to_owned())
}

fn ranked(tally: HashMap<String, u64>) -> Vec<String> {
    let mut rows: Vec<(String, u64)> = tally.into_iter().collect();
    rows.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    rows.into_iter()
        .take(PER_KIND)
        .map(|(value, _)| value)
        .collect()
}

fn ax_title(ax_text: &str) -> Option<String> {
    let line = ax_text.lines().find(|line| line.contains("RootWebArea"))?;
    let start = line.find('"')? + 1;
    let end = line[start..].find('"')? + start;
    let title = line[start..end].trim();
    (!title.is_empty()).then(|| title.to_owned())
}

pub fn digest(raw: &PageRaw, ax_text: &str) -> CaptureDigest {
    let mut tallies: [HashMap<String, u64>; 4] = Default::default();
    for row in &raw.styles {
        let Some(kind) = use_of(row.property.trim()) else {
            continue;
        };
        let value = match kind {
            Use::Colour => colour(&row.value),
            Use::Font => font(&row.value),
            Use::Radius | Use::Spacing => length(&row.value),
        };
        let Some(value) = value else { continue };
        let slot = match kind {
            Use::Colour => 0,
            Use::Font => 1,
            Use::Radius => 2,
            Use::Spacing => 3,
        };
        *tallies[slot].entry(value).or_default() += u64::from(row.count.max(1));
    }
    let [colours, fonts, radius, spacing] = tallies;
    let title = raw.title.trim();
    CaptureDigest {
        title: if title.is_empty() {
            ax_title(ax_text).unwrap_or_default()
        } else {
            title.to_owned()
        },
        assets: u32::try_from(raw.assets.len()).unwrap_or(u32::MAX),
        colours: ranked(colours),
        fonts: ranked(fonts),
        radius: ranked(radius),
        spacing: ranked(spacing),
    }
}

fn starts_tag(lower: &str, at: usize, name: &str) -> bool {
    let rest = &lower[at..];
    rest.starts_with(name)
        && rest[name.len()..]
            .chars()
            .next()
            .is_none_or(|c| c.is_ascii_whitespace() || c == '/' || c == '>')
}

fn tag_end(html: &str, from: usize) -> usize {
    let mut quote: Option<u8> = None;
    for (offset, byte) in html.as_bytes()[from..].iter().enumerate() {
        match (quote, *byte) {
            (Some(open), b) if b == open => quote = None,
            (Some(_), _) => {}
            (None, b'"' | b'\'') => quote = Some(*byte),
            (None, b'>') => return from + offset,
            _ => {}
        }
    }
    html.len()
}

fn scrub_attributes(attrs: &str) -> String {
    let bytes = attrs.as_bytes();
    let mut out = String::with_capacity(attrs.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i].is_ascii_whitespace() || bytes[i] == b'/' {
            out.push(char::from(bytes[i]));
            i += 1;
            continue;
        }
        let start = i;
        while i < bytes.len() && !bytes[i].is_ascii_whitespace() && !matches!(bytes[i], b'=' | b'/')
        {
            i += 1;
        }
        let name_end = i;
        let mut j = i;
        while j < bytes.len() && bytes[j].is_ascii_whitespace() {
            j += 1;
        }
        let mut end = name_end;
        if j < bytes.len() && bytes[j] == b'=' {
            j += 1;
            while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            if j < bytes.len() && matches!(bytes[j], b'"' | b'\'') {
                let open = bytes[j];
                j += 1;
                while j < bytes.len() && bytes[j] != open {
                    j += 1;
                }
                j = (j + 1).min(bytes.len());
            } else {
                while j < bytes.len() && !bytes[j].is_ascii_whitespace() {
                    j += 1;
                }
            }
            end = j;
        }
        if attrs[start..name_end].eq_ignore_ascii_case("value") {
            out.push_str("value=\"\"");
        } else {
            out.push_str(&attrs[start..end]);
        }
        i = end.max(name_end).max(start + 1);
    }
    out
}

pub fn scrub_inputs(html: &str) -> String {
    let lower = html.to_ascii_lowercase();
    let mut out = String::with_capacity(html.len());
    let mut copied = 0;
    let mut search = 0;
    while let Some(found) = lower[search..].find('<') {
        let at = search + found;
        if starts_tag(&lower, at + 1, "input") {
            let attrs_start = at + 1 + "input".len();
            let end = tag_end(html, attrs_start);
            out.push_str(&html[copied..attrs_start]);
            out.push_str(&scrub_attributes(&html[attrs_start..end]));
            copied = end;
            search = end;
        } else if starts_tag(&lower, at + 1, "textarea") {
            let open_end = tag_end(html, at + 1);
            let body_start = (open_end + 1).min(html.len());
            let close = lower[body_start..]
                .find("</textarea")
                .map_or(html.len(), |offset| body_start + offset);
            out.push_str(&html[copied..body_start]);
            copied = close;
            search = close.max(at + 1);
        } else {
            search = at + 1;
        }
        if search >= html.len() {
            break;
        }
    }
    out.push_str(&html[copied.min(html.len())..]);
    out
}
