//! Single-instance guard: an exclusive lock on `<data>/ipc/daemon.lock`.

use std::fs::{File, OpenOptions, TryLockError};

use forge_paths::DataDir;

use crate::DaemonError;

/// Held for the daemon's lifetime; the OS releases it if the process dies.
#[derive(Debug)]
pub struct InstanceLock {
    _file: File,
}

impl InstanceLock {
    /// Take the lock, or `AlreadyRunning` if another daemon holds it.
    pub fn acquire(data: &DataDir) -> Result<Self, DaemonError> {
        data.ipc_dir()?;
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(data.lock_path())?;
        match file.try_lock() {
            Ok(()) => Ok(Self { _file: file }),
            Err(TryLockError::WouldBlock) => Err(DaemonError::AlreadyRunning),
            Err(TryLockError::Error(err)) => Err(DaemonError::Io(err)),
        }
    }
}
