use thiserror::Error;

use crate::UnixMs;
use crate::ipc_health::CheckResult;

pub const RELEASES_REPO: &str = "nedieanu-alex/forge-desktop";
pub const RELEASES_PAGE: &str = "https://github.com/nedieanu-alex/forge-desktop/releases";
pub const API_HOST: &str = "api.github.com";
pub const LATEST_PATH: &str = "/repos/nedieanu-alex/forge-desktop/releases/latest";
pub const USER_AGENT: &str = "Forge-Update-Check";
pub const API_VERSION: &str = "2026-03-10";
pub const BODY_MAX_BYTES: usize = 256 * 1024;
pub const NAME_MAX_CHARS: usize = 120;
pub const NOTES_MAX_BYTES: usize = 4 * 1024;
const PAGE_MAX_BYTES: usize = 300;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LatestRelease {
    pub version: semver::Version,
    pub name: String,
    pub notes: String,
    pub page: String,
    pub published_ms: Option<UnixMs>,
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ReleaseError {
    #[error("the release answer is larger than {BODY_MAX_BYTES} bytes")]
    TooLarge,
    #[error("the release answer is not valid JSON: {0}")]
    BadJson(String),
    #[error("the release tag `{0}` is not a version")]
    BadTag(String),
}

pub fn parse_latest(body: &[u8]) -> Result<LatestRelease, ReleaseError> {
    if body.len() > BODY_MAX_BYTES {
        return Err(ReleaseError::TooLarge);
    }
    let value: serde_json::Value =
        serde_json::from_slice(body).map_err(|err| ReleaseError::BadJson(err.to_string()))?;
    let text = |key: &str| value.get(key).and_then(serde_json::Value::as_str);
    let tag = text("tag_name").ok_or_else(|| ReleaseError::BadJson("no tag_name".to_owned()))?;
    let version = parse_tag(tag).ok_or_else(|| ReleaseError::BadTag(clean_line(tag, 40)))?;
    let name = clean_line(text("name").unwrap_or_default(), NAME_MAX_CHARS);
    let name = if name.is_empty() {
        format!("Forge {version}")
    } else {
        name
    };
    Ok(LatestRelease {
        notes: clean_notes(text("body").unwrap_or_default()),
        page: page_of(text("html_url")),
        published_ms: text("published_at").and_then(parse_rfc3339_ms),
        version,
        name,
    })
}

pub fn parse_tag(tag: &str) -> Option<semver::Version> {
    let tag = tag.trim();
    if tag.len() > 64 {
        return None;
    }
    let bare = tag
        .strip_prefix('v')
        .or_else(|| tag.strip_prefix('V'))
        .unwrap_or(tag);
    semver::Version::parse(bare).ok()
}

pub fn compare(current: &semver::Version, latest: &LatestRelease) -> CheckResult {
    let same_line = |version: &semver::Version| semver::Version {
        build: semver::BuildMetadata::EMPTY,
        ..version.clone()
    };
    if latest.version.pre.is_empty() && same_line(&latest.version) > same_line(current) {
        CheckResult::Available {
            version: latest.version.to_string(),
            name: latest.name.clone(),
            notes: latest.notes.clone(),
            page: latest.page.clone(),
            published_ms: latest.published_ms,
        }
    } else {
        CheckResult::UpToDate {
            latest: latest.version.to_string(),
        }
    }
}

fn page_of(url: Option<&str>) -> String {
    let prefix = format!("{RELEASES_PAGE}/");
    match url {
        Some(url)
            if url.len() <= PAGE_MAX_BYTES
                && url.starts_with(&prefix)
                && url.chars().all(|c| c.is_ascii_graphic())
                && !climbs(url) =>
        {
            url.to_owned()
        }
        _ => RELEASES_PAGE.to_owned(),
    }
}

fn climbs(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    ["..", "%2e", "%2f", "%5c", "\\"]
        .iter()
        .any(|part| lower.contains(part))
}

pub fn is_bidi_control(c: char) -> bool {
    matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
}

fn clean_line(text: &str, max_chars: usize) -> String {
    let mut out = String::new();
    for c in text
        .chars()
        .filter(|c| !c.is_control() && !is_bidi_control(*c))
    {
        if out.chars().count() >= max_chars {
            break;
        }
        out.push(c);
    }
    out.trim().to_owned()
}

fn clean_notes(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars() {
        let c = match c {
            '\n' => '\n',
            '\t' => ' ',
            c if c.is_control() || is_bidi_control(c) => continue,
            c => c,
        };
        if out.len() + c.len_utf8() > NOTES_MAX_BYTES {
            break;
        }
        out.push(c);
    }
    out.trim().to_owned()
}

fn parse_rfc3339_ms(text: &str) -> Option<UnixMs> {
    let text = text.trim();
    let (date, rest) = text.split_once('T')?;
    let mut d = date.split('-');
    let (year, month, day) = (
        d.next()?.parse::<i64>().ok()?,
        d.next()?.parse::<i64>().ok()?,
        d.next()?.parse::<i64>().ok()?,
    );
    let clock = rest.get(..8)?;
    let mut t = clock.split(':');
    let (hour, minute, second) = (
        t.next()?.parse::<i64>().ok()?,
        t.next()?.parse::<i64>().ok()?,
        t.next()?.parse::<i64>().ok()?,
    );
    let zone = rest.get(8..)?;
    let offset_min = match zone.get(..1)? {
        "Z" => 0,
        sign @ ("+" | "-") => {
            let (h, m) = zone.get(1..)?.split_once(':')?;
            let minutes = h.parse::<i64>().ok()? * 60 + m.parse::<i64>().ok()?;
            if sign == "-" { -minutes } else { minutes }
        }
        _ => return None,
    };
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || hour > 23 || minute > 59 {
        return None;
    }
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if month > 2 { month - 3 } else { month + 9 }) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    let secs = days * 86_400 + hour * 3_600 + minute * 60 + second - offset_min * 60;
    Some(secs * 1_000)
}
