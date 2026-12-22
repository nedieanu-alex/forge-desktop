use std::collections::HashMap;
use std::time::{Duration, Instant};

use forge_core::ProjectId;
use forge_core::ipc_workflow::{WorkflowId, WorkflowSlug};
use tokio::io::{AsyncRead, AsyncReadExt};

pub const READ_TIMEOUT: Duration = Duration::from_secs(5);
pub const WINDOW: Duration = Duration::from_secs(60);
pub const HEADERS_MAX: usize = 8 * 1024;
pub const BODY_MAX: usize = 64 * 1024;
pub const PER_WORKFLOW_PER_MINUTE: u32 = 6;
pub const TOTAL_PER_MINUTE: u32 = 60;

#[derive(Clone, PartialEq, Eq)]
pub struct HookRequest {
    pub project: ProjectId,
    pub slug: WorkflowSlug,
    pub token: String,
    pub body: Vec<u8>,
}

impl std::fmt::Debug for HookRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HookRequest")
            .field("project", &self.project)
            .field("slug", &self.slug)
            .field("token", &"[token]")
            .field("body", &self.body.len())
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum HookError {
    #[error("bad request: {0}")]
    BadRequest(String),
    #[error("not found")]
    NotFound,
    #[error("request too large")]
    TooLarge,
    #[error("request timed out")]
    Timeout,
}

impl HookError {
    pub fn status(&self) -> u16 {
        match self {
            HookError::BadRequest(_) => 400,
            HookError::NotFound => 404,
            HookError::TooLarge => 413,
            HookError::Timeout => 408,
        }
    }
}

pub async fn read_hook<R: AsyncRead + Unpin>(io: &mut R) -> Result<HookRequest, HookError> {
    tokio::time::timeout(READ_TIMEOUT, read_inner(io))
        .await
        .map_err(|_| HookError::Timeout)?
}

fn bad(why: &str) -> HookError {
    HookError::BadRequest(why.to_owned())
}

async fn read_inner<R: AsyncRead + Unpin>(io: &mut R) -> Result<HookRequest, HookError> {
    let mut buf: Vec<u8> = Vec::with_capacity(1_024);
    let mut chunk = [0u8; 1_024];
    let head_end = loop {
        if let Some(at) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break at;
        }
        if buf.len() > HEADERS_MAX {
            return Err(HookError::TooLarge);
        }
        let n = io
            .read(&mut chunk)
            .await
            .map_err(|_| bad("the connection failed"))?;
        if n == 0 {
            return Err(bad("the request ended before its headers"));
        }
        buf.extend_from_slice(&chunk[..n]);
    };
    if head_end > HEADERS_MAX {
        return Err(HookError::TooLarge);
    }
    let head = std::str::from_utf8(&buf[..head_end]).map_err(|_| bad("headers are not text"))?;
    let mut lines = head.split("\r\n");
    let request_line = lines.next().unwrap_or_default();
    let mut parts = request_line.split(' ');
    let (Some(method), Some(target), Some(version), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err(bad("the request line is not METHOD PATH HTTP/1.1"));
    };
    if version != "HTTP/1.1" && version != "HTTP/1.0" {
        return Err(bad("only HTTP/1.1 is spoken here"));
    }
    if method != "POST" {
        return Err(bad("a hook is called with POST"));
    }
    let (project, slug) = hook_target(target).ok_or(HookError::NotFound)?;
    let mut length: Option<usize> = None;
    let mut token: Option<String> = None;
    for line in lines {
        let Some((name, value)) = line.split_once(':') else {
            return Err(bad("a header line has no colon"));
        };
        if name.is_empty() || name.bytes().any(|b| b.is_ascii_whitespace()) {
            return Err(bad("a header name is malformed"));
        }
        let value = value.trim();
        if name.eq_ignore_ascii_case("content-length") {
            if length.is_some() {
                return Err(bad("Content-Length is given twice"));
            }
            let n: usize = value
                .parse()
                .map_err(|_| bad("Content-Length is not a number"))?;
            length = Some(n);
        } else if name.eq_ignore_ascii_case("transfer-encoding") {
            return Err(bad(
                "send the body with Content-Length, not Transfer-Encoding",
            ));
        } else if name.eq_ignore_ascii_case("authorization") {
            if token.is_some() {
                return Err(bad("Authorization is given twice"));
            }
            let given = value
                .strip_prefix("Bearer ")
                .or_else(|| value.strip_prefix("bearer "))
                .map(str::trim)
                .unwrap_or_default();
            token = Some(given.to_owned());
        }
    }
    let length = length.unwrap_or(0);
    if length > BODY_MAX {
        return Err(HookError::TooLarge);
    }
    let mut body: Vec<u8> = buf[head_end + 4..].to_vec();
    if body.len() > length {
        return Err(bad("the body is longer than Content-Length"));
    }
    while body.len() < length {
        let want = (length - body.len()).min(chunk.len());
        let n = io
            .read(&mut chunk[..want])
            .await
            .map_err(|_| bad("the connection failed"))?;
        if n == 0 {
            return Err(bad("the body is shorter than Content-Length"));
        }
        body.extend_from_slice(&chunk[..n]);
    }
    Ok(HookRequest {
        project,
        slug,
        token: token.unwrap_or_default(),
        body,
    })
}

fn hook_target(target: &str) -> Option<(ProjectId, WorkflowSlug)> {
    let rest = target.strip_prefix("/hooks/")?;
    let (project, slug) = rest.split_once('/')?;
    if project.is_empty() || !project.bytes().all(|b| b.is_ascii_digit()) || project.len() > 18 {
        return None;
    }
    let project: i64 = project.parse().ok().filter(|n| *n >= 1)?;
    let slug = WorkflowSlug::try_from(slug).ok()?;
    Some((ProjectId(project), slug))
}

pub fn token_matches(given: &str, sha_hex: &str) -> bool {
    let given = crate::load::hash(given);
    let (a, b) = (given.as_bytes(), sha_hex.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

pub fn response(status: u16, body: &str) -> Vec<u8> {
    let reason = match status {
        202 => "Accepted",
        400 => "Bad Request",
        401 => "Unauthorized",
        404 => "Not Found",
        408 => "Request Timeout",
        409 => "Conflict",
        413 => "Content Too Large",
        429 => "Too Many Requests",
        503 => "Service Unavailable",
        _ => "Error",
    };
    let mut out = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len() + 1
    )
    .into_bytes();
    out.extend_from_slice(body.as_bytes());
    out.push(b'\n');
    out
}

#[derive(Debug, Default)]
pub struct RateLimit {
    per_workflow: HashMap<WorkflowId, Vec<Instant>>,
    total: Vec<Instant>,
}

impl RateLimit {
    pub fn allow(&mut self, key: WorkflowId, now: Instant) -> bool {
        let fresh = |at: &Instant| now.saturating_duration_since(*at) < WINDOW;
        self.total.retain(fresh);
        self.per_workflow.retain(|_, hits| {
            hits.retain(fresh);
            !hits.is_empty()
        });
        let hits = self.per_workflow.entry(key).or_default();
        if self.total.len() >= TOTAL_PER_MINUTE as usize
            || hits.len() >= PER_WORKFLOW_PER_MINUTE as usize
        {
            return false;
        }
        hits.push(now);
        self.total.push(now);
        true
    }
}
