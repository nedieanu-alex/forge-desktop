use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::thread::JoinHandle;
use std::time::Duration;

const GRACE: Duration = Duration::from_millis(150);
const AFTER_CANCEL: Duration = Duration::from_millis(250);
const RUNTIME_WIND_DOWN: Duration = Duration::from_millis(100);

pub struct LinkExit {
    ended: Receiver<()>,
    cancel: tokio::sync::watch::Sender<bool>,
}

pub struct ThreadEnd {
    ended: Sender<()>,
    cancel: tokio::sync::watch::Receiver<bool>,
}

pub fn pair() -> (LinkExit, ThreadEnd) {
    let (ended_tx, ended_rx) = channel();
    let (cancel_tx, cancel_rx) = tokio::sync::watch::channel(false);
    (
        LinkExit {
            ended: ended_rx,
            cancel: cancel_tx,
        },
        ThreadEnd {
            ended: ended_tx,
            cancel: cancel_rx,
        },
    )
}

impl ThreadEnd {
    pub fn run_to_end<F: std::future::Future<Output = ()>>(
        self,
        runtime: tokio::runtime::Runtime,
        work: F,
    ) {
        let Self { ended, mut cancel } = self;
        runtime.block_on(async {
            tokio::select! {
                () = work => {}
                _ = cancel.wait_for(|cancelled| *cancelled) => {}
            }
        });
        runtime.shutdown_timeout(RUNTIME_WIND_DOWN);
        let _ = ended.send(());
    }
}

impl LinkExit {
    pub fn finish(&self, thread: JoinHandle<()>) {
        if self.ended_within(GRACE) || self.cancel_and_wait() {
            let _ = thread.join();
        } else {
            tracing::warn!(
                "a link thread did not stop in time; leaving it to end with the process"
            );
        }
    }

    fn cancel_and_wait(&self) -> bool {
        let _ = self.cancel.send(true);
        self.ended_within(AFTER_CANCEL)
    }

    fn ended_within(&self, wait: Duration) -> bool {
        !matches!(
            self.ended.recv_timeout(wait),
            Err(RecvTimeoutError::Timeout)
        )
    }
}
