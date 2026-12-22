use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use forge_core::SessionId;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Mutex as AsyncMutex, Semaphore};
use tokio::task::JoinHandle;

const MAX_HEAD_BYTES: usize = 8 * 1024;
const MAX_FILE_BYTES: u64 = 64 * 1024 * 1024;
const MAX_CONNECTIONS: usize = 64;
const CONNECTION_BUDGET: Duration = Duration::from_secs(15);
const MAX_PATH_BYTES: usize = 1000;
const PAGE_POLICY: &str = "default-src 'self' https: 'unsafe-inline' 'unsafe-eval' data: blob:; \
                           connect-src 'self'; form-action 'self'; base-uri 'self'";

#[derive(Debug, thiserror::Error)]
pub enum PreviewError {
    #[error("{0}")]
    Refused(String),
    #[error("{0}")]
    Unavailable(String),
}

type Roots = Arc<Mutex<HashMap<String, PathBuf>>>;

struct Running {
    port: u16,
    task: JoinHandle<()>,
}

#[derive(Default)]
struct State {
    running: Option<Running>,
    by_session: HashMap<SessionId, String>,
}

#[derive(Default)]
pub struct PreviewFiles {
    state: AsyncMutex<State>,
    roots: Roots,
}

impl std::fmt::Debug for PreviewFiles {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PreviewFiles").finish_non_exhaustive()
    }
}

impl PreviewFiles {
    pub fn new() -> Self {
        Self::default()
    }

    pub async fn is_running(&self) -> bool {
        self.state.lock().await.running.is_some()
    }

    pub async fn address(
        &self,
        root: &Path,
        session: SessionId,
        relative: &str,
    ) -> Result<String, PreviewError> {
        let (root_owned, relative_owned) = (root.to_path_buf(), relative.to_owned());
        let resolved = tokio::task::spawn_blocking(move || resolve(&root_owned, &relative_owned))
            .await
            .map_err(|err| PreviewError::Unavailable(format!("file check failed: {err}")))??;
        let mut state = self.state.lock().await;
        let port = match &state.running {
            Some(running) => running.port,
            None => {
                let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
                    .await
                    .map_err(|err| {
                        PreviewError::Unavailable(format!("could not start the file server: {err}"))
                    })?;
                let port = listener
                    .local_addr()
                    .map_err(|err| {
                        PreviewError::Unavailable(format!("could not start the file server: {err}"))
                    })?
                    .port();
                let task = tokio::spawn(accept_loop(listener, self.roots.clone()));
                state.running = Some(Running { port, task });
                port
            }
        };
        let token = self.token_for(&mut state, session, &resolved.root)?;
        let mut url = format!("http://127.0.0.1:{port}/{token}");
        for part in &resolved.parts {
            url.push('/');
            url.push_str(&percent_encode(part));
        }
        Ok(url)
    }

    fn token_for(
        &self,
        state: &mut State,
        session: SessionId,
        root: &Path,
    ) -> Result<String, PreviewError> {
        let mut roots = self
            .roots
            .lock()
            .map_err(|_| PreviewError::Unavailable("file server state is poisoned".into()))?;
        if let Some(existing) = state.by_session.get(&session) {
            if roots.get(existing).is_some_and(|known| known == root) {
                return Ok(existing.clone());
            }
            roots.remove(existing);
        }
        let mut bytes = [0u8; 16];
        getrandom::fill(&mut bytes)
            .map_err(|err| PreviewError::Unavailable(format!("no randomness: {err}")))?;
        let token: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
        roots.insert(token.clone(), root.to_path_buf());
        state.by_session.insert(session, token.clone());
        Ok(token)
    }

    pub async fn shutdown(&self) {
        let mut state = self.state.lock().await;
        if let Some(running) = state.running.take() {
            running.task.abort();
        }
        state.by_session.clear();
        if let Ok(mut roots) = self.roots.lock() {
            roots.clear();
        }
    }
}

impl Drop for PreviewFiles {
    fn drop(&mut self) {
        if let Some(running) = self.state.get_mut().running.take() {
            running.task.abort();
        }
    }
}

#[derive(Debug)]
struct Resolved {
    root: PathBuf,
    file: PathBuf,
    parts: Vec<String>,
}

fn refused(text: &str) -> PreviewError {
    PreviewError::Refused(text.to_owned())
}

fn resolve(root: &Path, relative: &str) -> Result<Resolved, PreviewError> {
    if relative.is_empty() || relative.len() > MAX_PATH_BYTES {
        return Err(refused("give a project-relative file path"));
    }
    if relative.contains(['\0', '\\', ':']) || relative.starts_with('/') {
        return Err(refused(
            "the path must be project-relative with / separators: no drive letters, no absolute or UNC paths, no backslashes",
        ));
    }
    let mut asked = Vec::new();
    for part in relative.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                return Err(refused(
                    "the path may not use `..`; stay inside the project",
                ));
            }
            other => asked.push(other.to_owned()),
        }
    }
    if asked.is_empty() {
        return Err(refused("give a project-relative file path"));
    }
    if let Some(why) = blocked(&asked) {
        return Err(PreviewError::Refused(why.to_owned()));
    }
    let root = std::fs::canonicalize(root).map_err(|err| {
        PreviewError::Unavailable(format!("project folder is not readable: {err}"))
    })?;
    let mut joined = root.clone();
    for part in &asked {
        joined.push(part);
    }
    let file = std::fs::canonicalize(&joined)
        .map_err(|_| refused("no such file in the project; write the file first"))?;
    let inside = file
        .strip_prefix(&root)
        .map_err(|_| refused("that path resolves outside the project"))?;
    let parts: Vec<String> = inside
        .components()
        .map(|part| part.as_os_str().to_string_lossy().into_owned())
        .collect();
    if parts.is_empty() {
        return Err(refused("that is the project folder, not a file"));
    }
    if let Some(why) = blocked(&parts) {
        return Err(PreviewError::Refused(why.to_owned()));
    }
    if !file.is_file() {
        return Err(refused(
            "that is a folder; Forge serves single files, not listings",
        ));
    }
    Ok(Resolved { root, file, parts })
}

fn blocked(parts: &[String]) -> Option<&'static str> {
    for (index, part) in parts.iter().enumerate() {
        if part.starts_with('.') {
            let canvases = index == 0
                && part.eq_ignore_ascii_case(".forge")
                && parts.len() > 2
                && parts[1].eq_ignore_ascii_case("canvases");
            if !canvases {
                return Some(
                    "dot folders and dot files (.git, .forge, .env) are not served; only .forge/canvases is",
                );
            }
        }
    }
    let name = parts.last()?.to_ascii_lowercase();
    let secret_ext = [
        ".pem",
        ".key",
        ".crt",
        ".cer",
        ".der",
        ".p12",
        ".pfx",
        ".p8",
        ".jks",
        ".keystore",
        ".gpg",
        ".asc",
        ".ppk",
        ".kdbx",
    ];
    let secret_name = [
        "id_rsa",
        "id_dsa",
        "id_ecdsa",
        "id_ed25519",
        "credentials",
        "credentials.json",
        "secrets.json",
        "secrets.toml",
        "secrets.yaml",
        "secrets.yml",
        "secret.json",
    ];
    if secret_ext.iter().any(|ext| name.ends_with(ext)) || secret_name.contains(&name.as_str()) {
        return Some("key, certificate and secrets files are never served");
    }
    None
}

fn content_type(file: &Path) -> &'static str {
    let ext = file
        .extension()
        .map(|ext| ext.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "html" | "htm" => "text/html; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "json" | "map" => "application/json; charset=utf-8",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "ico" => "image/x-icon",
        "woff2" => "font/woff2",
        "woff" => "font/woff",
        "ttf" => "font/ttf",
        "txt" | "md" | "csv" => "text/plain; charset=utf-8",
        "xml" => "application/xml; charset=utf-8",
        _ => "application/octet-stream",
    }
}

fn runs_script(content_type: &str) -> bool {
    ["text/html", "image/svg+xml", "application/xml"]
        .iter()
        .any(|kind| content_type.starts_with(kind))
}

fn names_this_listener(head: &str, port: u16) -> bool {
    let hosts: Vec<&str> = head
        .split("\r\n")
        .skip(1)
        .take_while(|line| !line.is_empty())
        .filter_map(|line| line.split_once(':'))
        .filter(|(name, _)| name.eq_ignore_ascii_case("host"))
        .map(|(_, value)| value.trim())
        .collect();
    let [host] = hosts.as_slice() else {
        return false;
    };
    ["127.0.0.1", "localhost"]
        .iter()
        .any(|name| host.eq_ignore_ascii_case(&format!("{name}:{port}")))
}

fn percent_encode(part: &str) -> String {
    let mut out = String::new();
    for byte in part.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

fn percent_decode(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            let pair = bytes.get(index + 1..index + 3)?;
            let digits = std::str::from_utf8(pair).ok()?;
            out.push(u8::from_str_radix(digits, 16).ok()?);
            index += 3;
        } else {
            out.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8(out).ok()
}

async fn accept_loop(listener: TcpListener, roots: Roots) {
    let permits = Arc::new(Semaphore::new(MAX_CONNECTIONS));
    loop {
        let Ok((stream, _)) = listener.accept().await else {
            tokio::time::sleep(Duration::from_millis(50)).await;
            continue;
        };
        let Ok(permit) = permits.clone().try_acquire_owned() else {
            continue;
        };
        let roots = roots.clone();
        tokio::spawn(async move {
            let _permit = permit;
            let _ = tokio::time::timeout(CONNECTION_BUDGET, handle(stream, roots)).await;
        });
    }
}

struct Answer {
    status: &'static str,
    content_type: &'static str,
    body: Vec<u8>,
}

impl Answer {
    fn plain(status: &'static str) -> Self {
        Answer {
            status,
            content_type: "text/plain; charset=utf-8",
            body: status.as_bytes().to_vec(),
        }
    }
}

async fn handle(mut stream: TcpStream, roots: Roots) -> std::io::Result<()> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 1024];
    while !buf.windows(4).any(|window| window == b"\r\n\r\n") {
        if buf.len() > MAX_HEAD_BYTES {
            return Ok(());
        }
        let read = stream.read(&mut chunk).await?;
        if read == 0 {
            return Ok(());
        }
        buf.extend_from_slice(&chunk[..read]);
    }
    let head = String::from_utf8_lossy(&buf).into_owned();
    let line = head.lines().next().unwrap_or("");
    let mut words = line.split(' ');
    let (method, target) = (words.next().unwrap_or(""), words.next().unwrap_or(""));
    let head_only = method == "HEAD";
    let answer = if !names_this_listener(&head, stream.local_addr()?.port()) {
        Answer::plain("421 Misdirected Request")
    } else if method != "GET" && !head_only {
        Answer::plain("405 Method Not Allowed")
    } else {
        answer_for(target, &roots).await
    };
    let mut out = format!(
        "HTTP/1.1 {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nX-Content-Type-Options: nosniff\r\nCache-Control: no-store\r\nConnection: close\r\n",
        answer.status,
        answer.content_type,
        answer.body.len()
    );
    if runs_script(answer.content_type) {
        out.push_str(&format!("Content-Security-Policy: {PAGE_POLICY}\r\n"));
    }
    if answer.status.starts_with("405") {
        out.push_str("Allow: GET, HEAD\r\n");
    }
    out.push_str("\r\n");
    stream.write_all(out.as_bytes()).await?;
    if !head_only {
        stream.write_all(&answer.body).await?;
    }
    stream.shutdown().await
}

async fn answer_for(target: &str, roots: &Roots) -> Answer {
    let not_found = || Answer::plain("404 Not Found");
    let path_part = target.split(['?', '#']).next().unwrap_or("");
    let Some(rest) = path_part.strip_prefix('/') else {
        return not_found();
    };
    let (token, path) = rest.split_once('/').unwrap_or((rest, ""));
    let root = match roots.lock() {
        Ok(roots) => roots.get(token).cloned(),
        Err(_) => None,
    };
    let (Some(root), Some(path)) = (root, percent_decode(path)) else {
        return not_found();
    };
    let loaded = tokio::task::spawn_blocking(move || {
        let resolved = resolve(&root, &path).ok()?;
        let size = std::fs::metadata(&resolved.file).ok()?.len();
        if size > MAX_FILE_BYTES {
            return None;
        }
        let body = std::fs::read(&resolved.file).ok()?;
        Some((body, content_type(&resolved.file)))
    })
    .await;
    match loaded {
        Ok(Some((body, content_type))) => Answer {
            status: "200 OK",
            content_type,
            body,
        },
        _ => not_found(),
    }
}
