//! Event hub: persist then broadcast under one lock; subscribers replay from the store, then
//! go live, deduplicated by sequence number.

use std::collections::VecDeque;
use std::sync::Arc;

use forge_core::{Event, EventSeq, NewEvent, Topic, now_ms};
use forge_store::{Store, StoreError};
use tokio::sync::{Mutex, broadcast};

const REPLAY_BATCH: usize = 500;

pub(crate) async fn blocking<T, F>(store: &Arc<dyn Store>, f: F) -> Result<T, StoreError>
where
    T: Send + 'static,
    F: FnOnce(&dyn Store) -> Result<T, StoreError> + Send + 'static,
{
    let store = Arc::clone(store);
    tokio::task::spawn_blocking(move || f(store.as_ref()))
        .await
        .map_err(|_| StoreError::Poisoned)?
}

pub struct EventHub {
    store: Arc<dyn Store>,
    tx: broadcast::Sender<Event>,
    publish_lock: Mutex<()>,
}

impl EventHub {
    /// A hub over `store`; `capacity` is the live broadcast buffer per subscriber.
    pub fn new(store: Arc<dyn Store>, capacity: usize) -> Self {
        let (tx, _) = broadcast::channel(capacity.max(1));
        Self {
            store,
            tx,
            publish_lock: Mutex::new(()),
        }
    }

    /// Append to the store, then broadcast. Store order equals broadcast order.
    pub async fn publish(&self, event: NewEvent) -> Result<Event, StoreError> {
        let _order = self.publish_lock.lock().await;
        let at = now_ms();
        let stored = blocking(&self.store, move |s| s.append_event(&event, at)).await?;
        // No receivers is fine: the event is persisted and will be replayed.
        let _ = self.tx.send(stored.clone());
        Ok(stored)
    }

    /// Subscribe: live events are buffered first, then history after `after` is replayed,
    /// then live events continue with no gap and no duplicate.
    pub async fn subscribe(
        &self,
        after: Option<EventSeq>,
        topic: Option<Topic>,
    ) -> Result<Subscription, StoreError> {
        Ok(Subscription {
            store: Arc::clone(&self.store),
            rx: self.tx.subscribe(),
            topic,
            last: after,
            backlog: VecDeque::new(),
            caught_up: false,
        })
    }
}

pub struct Subscription {
    store: Arc<dyn Store>,
    rx: broadcast::Receiver<Event>,
    topic: Option<Topic>,
    last: Option<EventSeq>,
    backlog: VecDeque<Event>,
    caught_up: bool,
}

impl Subscription {
    pub async fn next(&mut self) -> Option<Result<Event, StoreError>> {
        loop {
            if let Some(event) = self.backlog.pop_front() {
                self.last = Some(event.seq);
                return Some(Ok(event));
            }
            if !self.caught_up {
                let after = self.last;
                let topic = self.topic.clone();
                let batch = blocking(&self.store, move |s| {
                    s.events_after(after, topic.as_ref(), REPLAY_BATCH)
                })
                .await;
                match batch {
                    Ok(events) => {
                        if events.len() < REPLAY_BATCH {
                            self.caught_up = true;
                        }
                        self.backlog.extend(events);
                    }
                    Err(err) => return Some(Err(err)),
                }
                continue;
            }
            match self.rx.recv().await {
                Ok(event) => {
                    if self.last.is_some_and(|last| event.seq <= last) {
                        continue;
                    }
                    if self.topic.as_ref().is_some_and(|t| *t != event.topic) {
                        continue;
                    }
                    self.last = Some(event.seq);
                    return Some(Ok(event));
                }
                Err(broadcast::error::RecvError::Lagged(_)) => self.caught_up = false,
                Err(broadcast::error::RecvError::Closed) => return None,
            }
        }
    }
}
