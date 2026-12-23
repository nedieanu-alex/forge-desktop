use std::sync::atomic::{AtomicU8, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use crate::types::PcError;

const WAITING: u8 = 0;
const STARTED: u8 = 1;
const GIVEN_UP: u8 = 2;
const DONE: u8 = 3;
const ACTED: u8 = 4;
const MAX_LOST: usize = 3;

pub(crate) struct Go {
    state: Arc<AtomicU8>,
    end: Instant,
}

impl Go {
    pub(crate) fn act(&self) -> Result<(), PcError> {
        if Instant::now() >= self.end {
            return Err(PcError::Hung);
        }
        self.state
            .compare_exchange(STARTED, ACTED, Ordering::SeqCst, Ordering::SeqCst)
            .map(|_| ())
            .map_err(|_| PcError::Hung)
    }
}

type Job<E> = Box<dyn FnOnce(&mut Result<E, PcError>) + Send>;

pub(crate) struct Worker<E: 'static> {
    start: fn() -> Result<E, PcError>,
    jobs: Mutex<Option<Sender<Job<E>>>>,
    lost: Arc<AtomicUsize>,
}

impl<E: 'static> Worker<E> {
    pub(crate) fn new(start: fn() -> Result<E, PcError>) -> Self {
        Worker {
            start,
            jobs: Mutex::new(None),
            lost: Arc::default(),
        }
    }

    fn slot(&self) -> MutexGuard<'_, Option<Sender<Job<E>>>> {
        self.jobs.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn rest(&self) {
        self.slot().take();
    }

    fn sender(&self) -> Result<Sender<Job<E>>, PcError> {
        let mut slot = self.slot();
        if let Some(jobs) = slot.as_ref() {
            return Ok(jobs.clone());
        }
        if self.lost.load(Ordering::SeqCst) >= MAX_LOST {
            return Err(PcError::Hung);
        }
        let (jobs, inbox): (Sender<Job<E>>, Receiver<Job<E>>) = channel();
        let start = self.start;
        std::thread::Builder::new()
            .name("forge-pc".to_owned())
            .spawn(move || {
                let mut engine = start();
                while let Ok(job) = inbox.recv() {
                    job(&mut engine);
                }
            })
            .map_err(|err| PcError::Unavailable {
                why: err.to_string(),
            })?;
        *slot = Some(jobs.clone());
        Ok(jobs)
    }

    pub(crate) fn call<T: Send + 'static>(
        &self,
        limit: Duration,
        work: impl FnOnce(&mut E, &Go) -> Result<T, PcError> + Send + 'static,
    ) -> Result<T, PcError> {
        let jobs = self.sender()?;
        let (answer, wait) = channel();
        let state = Arc::new(AtomicU8::new(WAITING));
        let seen = Arc::clone(&state);
        let lost = Arc::clone(&self.lost);
        let go = Go {
            state: Arc::clone(&state),
            end: Instant::now() + limit,
        };
        let job: Job<E> = Box::new(move |engine| {
            if seen
                .compare_exchange(WAITING, STARTED, Ordering::SeqCst, Ordering::SeqCst)
                .is_err()
            {
                return;
            }
            let done = match engine {
                Ok(engine) => work(engine, &go),
                Err(err) => Err(err.clone()),
            };
            let _ = answer.send(done);
            if seen.swap(DONE, Ordering::SeqCst) == GIVEN_UP {
                lost.fetch_sub(1, Ordering::SeqCst);
            }
        });
        if jobs.send(job).is_err() {
            self.rest();
            return Err(PcError::Failed("the reader stopped".to_owned()));
        }
        match wait.recv_timeout(limit) {
            Ok(done) => {
                if matches!(done, Err(PcError::Unavailable { .. })) {
                    self.rest();
                }
                done
            }
            Err(RecvTimeoutError::Disconnected) => {
                self.rest();
                Err(PcError::Failed("the reader stopped".to_owned()))
            }
            Err(RecvTimeoutError::Timeout) => {
                self.lost.fetch_add(1, Ordering::SeqCst);
                let was = state.swap(GIVEN_UP, Ordering::SeqCst);
                if was != STARTED && was != ACTED {
                    self.lost.fetch_sub(1, Ordering::SeqCst);
                }
                self.rest();
                Err(if was == ACTED {
                    PcError::MayHaveRun
                } else {
                    PcError::Hung
                })
            }
        }
    }
}
