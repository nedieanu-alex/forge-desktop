use std::io::Cursor;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc as std_mpsc;
use std::time::{Duration, Instant};

use egui::{ColorImage, Context, FullOutput, RawInput};
use forge_core::ui_drive::{UiCall, UiError, UiReply};
use forge_daemon::client::Client;
use forge_daemon::ui_wire::deadline_for;
use forge_paths::DataDir;
use forge_ui::drive::{Answer, DriveContext, UiDriver};
use tokio::sync::{mpsc, watch};

const RECONNECT: Duration = Duration::from_secs(1);
const QUEUE_CAP: usize = 8;
const EXPIRY_MARGIN: Duration = Duration::from_millis(500);

pub struct Queued {
    epoch: u64,
    call: u64,
    request: UiCall,
    arrived: Instant,
}

impl Queued {
    fn expired(&self) -> bool {
        self.arrived.elapsed() + EXPIRY_MARGIN >= deadline_for(&self.request.request)
    }
}

type Tagged = (u64, Answer);

enum Enqueued {
    Queued,
    Refused(UiError),
    Closed,
}

fn queue() -> (std_mpsc::SyncSender<Queued>, std_mpsc::Receiver<Queued>) {
    std_mpsc::sync_channel(QUEUE_CAP)
}

fn enqueue(calls: &std_mpsc::SyncSender<Queued>, queued: Queued) -> Enqueued {
    match calls.try_send(queued) {
        Ok(()) => Enqueued::Queued,
        Err(std_mpsc::TrySendError::Full(_)) => Enqueued::Refused(UiError::Busy),
        Err(std_mpsc::TrySendError::Disconnected(_)) => Enqueued::Closed,
    }
}

pub struct UiPump {
    fresh: fn() -> UiDriver,
    driver: UiDriver,
    epoch: Arc<AtomicU64>,
    seen: u64,
    calls: std_mpsc::Receiver<Queued>,
    answers: mpsc::UnboundedSender<Tagged>,
}

impl UiPump {
    pub fn new(
        fresh: fn() -> UiDriver,
        epoch: Arc<AtomicU64>,
        calls: std_mpsc::Receiver<Queued>,
        answers: mpsc::UnboundedSender<Tagged>,
    ) -> Self {
        UiPump {
            fresh,
            driver: fresh(),
            epoch,
            seen: 0,
            calls,
            answers,
        }
    }

    fn send(&self, answer: Answer) {
        let _ = self.answers.send((self.seen, answer));
    }

    pub fn before_pass(&mut self, ctx: &Context, raw: &mut RawInput) {
        let epoch = self.epoch.load(Ordering::Acquire);
        if epoch != self.seen {
            self.seen = epoch;
            self.driver = (self.fresh)();
        }
        while !self.driver.busy() {
            let Ok(queued) = self.calls.try_recv() else {
                break;
            };
            if queued.epoch != self.seen {
                continue;
            }
            if queued.expired() {
                self.send((queued.call, Err(UiError::NotVisible)));
                continue;
            }
            if let Err(error) = self.driver.submit(queued.call, queued.request) {
                self.send((queued.call, Err(error)));
            }
        }
        self.driver.before_pass(ctx, raw);
    }

    pub fn after_pass(&mut self, ctx: &Context, out: &mut FullOutput, dctx: &DriveContext) {
        if let Some(answer) = self.driver.after_pass(ctx, out, dctx) {
            self.send(answer);
        }
        if let Some(shot) = self.driver.take_shot() {
            self.send((shot.call, encode_png(&shot.image)));
        }
    }
}

pub fn encode_png(image: &ColorImage) -> Result<UiReply, UiError> {
    let [width, height] = image.resolution();
    let bytes: Vec<u8> = image
        .pixels()
        .iter()
        .flat_map(|pixel| pixel.to_array())
        .collect();
    let rgba = image::RgbaImage::from_raw(width as u32, height as u32, bytes)
        .ok_or_else(|| UiError::Unavailable("the screenshot has an inconsistent size".into()))?;
    let mut png = Cursor::new(Vec::new());
    rgba.write_to(&mut png, image::ImageFormat::Png)
        .map_err(|error| UiError::Unavailable(format!("cannot encode the screenshot: {error}")))?;
    Ok(UiReply::Shot {
        png: png.into_inner(),
        width: width as u32,
        height: height as u32,
    })
}

pub struct UiLink {
    shutdown: watch::Sender<bool>,
}

impl Drop for UiLink {
    fn drop(&mut self) {
        let _ = self.shutdown.send(true);
    }
}

pub fn start(data: &DataDir, ctx: Context) -> (UiLink, UiPump) {
    let (call_tx, call_rx) = queue();
    let (answer_tx, answer_rx) = mpsc::unbounded_channel();
    let (shutdown, shutdown_rx) = watch::channel(false);
    let epoch = Arc::new(AtomicU64::new(0));
    let link = Hosting {
        ctx,
        calls: call_tx,
        epoch: Arc::clone(&epoch),
    };
    let data = data.clone();
    let spawned = std::thread::Builder::new()
        .name("forge-ui-drive-link".into())
        .spawn(move || {
            let runtime = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(runtime) => runtime,
                Err(error) => {
                    tracing::error!(%error, "ui drive link: cannot start the runtime");
                    return;
                }
            };
            runtime.block_on(run(data, link, answer_rx, shutdown_rx));
        });
    if let Err(error) = spawned {
        tracing::error!(%error, "ui drive link: cannot start the thread");
    }
    let pump = UiPump::new(UiDriver::for_window, epoch, call_rx, answer_tx);
    (UiLink { shutdown }, pump)
}

struct Hosting {
    ctx: Context,
    calls: std_mpsc::SyncSender<Queued>,
    epoch: Arc<AtomicU64>,
}

async fn run(
    data: DataDir,
    link: Hosting,
    mut answers: mpsc::UnboundedReceiver<Tagged>,
    mut shutdown: watch::Receiver<bool>,
) {
    loop {
        if *shutdown.borrow() {
            return;
        }
        match host_once(&data, &link, &mut answers, &mut shutdown).await {
            Ok(()) => return,
            Err(error) => tracing::debug!(%error, "ui drive link: not hosting yet"),
        }
        tokio::select! {
            () = tokio::time::sleep(RECONNECT) => {}
            _ = shutdown.changed() => return,
        }
    }
}

async fn host_once(
    data: &DataDir,
    link: &Hosting,
    answers: &mut mpsc::UnboundedReceiver<Tagged>,
    shutdown: &mut watch::Receiver<bool>,
) -> Result<(), forge_daemon::client::ClientError> {
    let mut client = Client::connect(data, "forge-ui-drive").await?;
    client.ui_host().await?;
    let epoch = link.epoch.fetch_add(1, Ordering::AcqRel) + 1;
    link.ctx.request_repaint();
    tracing::info!("this window is a ui host for agent drive jobs");
    loop {
        tokio::select! {
            _ = shutdown.changed() => return Ok(()),
            incoming = client.next_ui_call() => {
                let (_, call, request) = incoming?;
                let queued = Queued { epoch, call, request, arrived: Instant::now() };
                match enqueue(&link.calls, queued) {
                    Enqueued::Queued => link.ctx.request_repaint(),
                    Enqueued::Refused(error) => client.ui_answer(call, Err(error)).await?,
                    Enqueued::Closed => return Ok(()),
                }
            }
            answer = answers.recv() => {
                let Some((tag, (call, result))) = answer else {
                    return Ok(());
                };
                if tag == epoch {
                    client.ui_answer(call, result).await?;
                }
            }
        }
    }
}
