use std::cell::RefCell;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

#[derive(Debug, Default)]
pub struct Tally {
    done: AtomicU32,
    total: AtomicU32,
}

impl Tally {
    pub fn start(&self, total: usize) {
        self.total
            .store(u32::try_from(total).unwrap_or(u32::MAX), Ordering::Relaxed);
    }

    pub fn step(&self) {
        self.done.fetch_add(1, Ordering::Relaxed);
    }

    pub fn read(&self) -> Option<(u32, u32)> {
        let total = self.total.load(Ordering::Relaxed);
        (total > 0).then(|| (self.done.load(Ordering::Relaxed).min(total), total))
    }
}

thread_local! {
    static CURRENT: RefCell<Option<Arc<Tally>>> = const { RefCell::new(None) };
}

pub fn counted<R>(tally: Arc<Tally>, work: impl FnOnce() -> R) -> R {
    CURRENT.with(|current| *current.borrow_mut() = Some(tally));
    let out = work();
    CURRENT.with(|current| *current.borrow_mut() = None);
    out
}

pub(crate) fn current() -> Option<Arc<Tally>> {
    CURRENT.with(|current| current.borrow().clone())
}
