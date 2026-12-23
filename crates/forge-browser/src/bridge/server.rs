use std::collections::HashMap;
use std::io::Write as _;
use std::net::{Ipv4Addr, TcpListener as StdListener};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Semaphore, broadcast, mpsc, watch};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::handshake::server::{ErrorResponse, Request, Response};
use tokio_tungstenite::tungstenite::http::{StatusCode, header};

use super::{PageEvent, PageEvents, Pages, Peer, Translator, locked};
use crate::attach::webview_user_data_dir;

const PORT_FILE: &str = "DevToolsActivePort";
const HANDSHAKE_WAIT: Duration = Duration::from_secs(5);
const MAX_PEERS: usize = 64;
const OUT_CAP: usize = 256;

type Doors = Arc<Mutex<HashMap<String, PathBuf>>>;

pub struct Bridge {
    port: u16,
    doors: Doors,
    stop: watch::Sender<bool>,
}

impl std::fmt::Debug for Bridge {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Bridge").field("port", &self.port).finish()
    }
}

impl Bridge {
    pub fn start(pages: Arc<dyn Pages>, events: PageEvents) -> Result<Bridge, String> {
        let listener = StdListener::bind((Ipv4Addr::LOCALHOST, 0))
            .and_then(|listener| listener.set_nonblocking(true).map(|()| listener))
            .map_err(|err| format!("open the local browser port: {err}"))?;
        let port = listener
            .local_addr()
            .map_err(|err| format!("read the local browser port: {err}"))?
            .port();
        let doors = Doors::default();
        let (stop, stopped) = watch::channel(false);
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|err| format!("start the browser link: {err}"))?;
        let known = doors.clone();
        std::thread::Builder::new()
            .name("forge-browser-link".into())
            .spawn(move || runtime.block_on(serve(listener, known, pages, events, stopped)))
            .map_err(|err| format!("start the browser link: {err}"))?;
        Ok(Bridge { port, doors, stop })
    }

    pub fn offer(&self, profile: &Path) -> Result<(), String> {
        let dir = webview_user_data_dir(profile);
        let file = dir.join(PORT_FILE);
        let known = locked(&self.doors)
            .iter()
            .find(|(_, open)| open.as_path() == profile)
            .map(|(door, _)| door.clone());
        if known.is_some() && file.exists() {
            return Ok(());
        }
        let door = match known {
            Some(door) => door,
            None => new_door()?,
        };
        std::fs::create_dir_all(&dir).map_err(|err| format!("create {}: {err}", dir.display()))?;
        write_private(&file, &format!("{}\n{door}\n", self.port))
            .map_err(|err| format!("write {}: {err}", file.display()))?;
        locked(&self.doors).insert(door, profile.to_path_buf());
        Ok(())
    }
}

impl Drop for Bridge {
    fn drop(&mut self) {
        let _ = self.stop.send(true);
        for (_, profile) in locked(&self.doors).drain() {
            let _ = std::fs::remove_file(webview_user_data_dir(&profile).join(PORT_FILE));
        }
    }
}

fn new_door() -> Result<String, String> {
    let mut secret = [0_u8; 32];
    getrandom::fill(&mut secret).map_err(|err| format!("make the browser link secret: {err}"))?;
    let mut door = String::from("/devtools/browser/");
    for byte in secret {
        door.push_str(&format!("{byte:02x}"));
    }
    Ok(door)
}

fn write_private(file: &Path, text: &str) -> std::io::Result<()> {
    let fresh = file.with_extension("new");
    let _ = std::fs::remove_file(&fresh);
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let mut out = options.open(&fresh)?;
    out.write_all(text.as_bytes())?;
    out.sync_all()?;
    drop(out);
    std::fs::rename(&fresh, file)
}

async fn serve(
    listener: StdListener,
    doors: Doors,
    pages: Arc<dyn Pages>,
    events: PageEvents,
    mut stopped: watch::Receiver<bool>,
) {
    let listener = match TcpListener::from_std(listener) {
        Ok(listener) => listener,
        Err(error) => {
            tracing::error!(target: "forge::browser", %error, "browser link not started");
            return;
        }
    };
    let peers = Arc::new(Semaphore::new(MAX_PEERS));
    loop {
        let socket = tokio::select! {
            _ = stopped.changed() => return,
            socket = listener.accept() => socket,
        };
        let Ok((socket, _)) = socket else {
            tokio::time::sleep(Duration::from_millis(100)).await;
            continue;
        };
        let Ok(place) = peers.clone().try_acquire_owned() else {
            continue;
        };
        let doors = doors.clone();
        let pages = pages.clone();
        let events = events.clone();
        tokio::spawn(async move {
            let _place = place;
            peer(socket, doors, pages, events).await;
        });
    }
}

#[allow(clippy::result_large_err)]
fn check(doors: &Doors, request: &Request) -> Result<PathBuf, ErrorResponse> {
    let refused = |status: StatusCode| {
        let mut response = ErrorResponse::new(None);
        *response.status_mut() = status;
        response
    };
    if request.headers().contains_key(header::ORIGIN) {
        return Err(refused(StatusCode::FORBIDDEN));
    }
    locked(doors)
        .get(request.uri().path())
        .cloned()
        .ok_or_else(|| refused(StatusCode::NOT_FOUND))
}

async fn peer(socket: TcpStream, doors: Doors, pages: Arc<dyn Pages>, events: PageEvents) {
    let mut profile = None;
    #[allow(clippy::result_large_err)]
    let gate = |request: &Request, response: Response| {
        profile = Some(check(&doors, request)?);
        Ok(response)
    };
    let Ok(Ok(socket)) = tokio::time::timeout(
        HANDSHAKE_WAIT,
        tokio_tungstenite::accept_hdr_async(socket, gate),
    )
    .await
    else {
        return;
    };
    let Some(profile) = profile else {
        return;
    };
    let (mut writer, mut reader) = socket.split();
    let (out, mut outgoing) = mpsc::channel::<String>(OUT_CAP);
    let mut page_events = events.tx.subscribe();
    let peer = Peer {
        pages,
        profile: profile.clone(),
        attached: Arc::default(),
        casts: Arc::default(),
        out,
    };
    let mut translator = Translator::default();
    loop {
        tokio::select! {
            text = outgoing.recv() => {
                let Some(text) = text else { return; };
                if writer.send(Message::text(text)).await.is_err() {
                    return;
                }
            }
            incoming = reader.next() => match incoming {
                Some(Ok(Message::Text(text))) => {
                    let peer = peer.clone();
                    tokio::spawn(async move {
                        if let Some(reply) = peer.answer(text.as_str()).await {
                            let _ = peer.out.send(reply).await;
                        }
                    });
                }
                Some(Ok(Message::Close(_)) | Err(_)) | None => return,
                Some(Ok(_)) => {}
            },
            event = page_events.recv() => match event {
                Ok(sent) if sent.profile == profile => {
                    let attached = locked(&peer.attached).contains(&sent.page);
                    if !attached {
                        continue;
                    }
                    if sent.event == PageEvent::Closed {
                        locked(&peer.attached).remove(&sent.page);
                        if let Some(cast) = locked(&peer.casts).remove(&sent.page) {
                            cast.abort();
                        }
                    }
                    for text in translator.translate(&sent.page, sent.event) {
                        if writer.send(Message::text(text)).await.is_err() {
                            return;
                        }
                    }
                }
                Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {}
                Err(broadcast::error::RecvError::Closed) => return,
            }
        }
    }
}
