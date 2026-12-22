pub mod assets;
pub mod guard;
pub mod net;
pub mod pairing;
pub mod server;
pub mod tls;
pub mod token;

pub use forge_core::ipc_remote::NOT_BUILT;

#[derive(Debug, thiserror::Error)]
pub enum RemoteError {
    #[error("remote access is {NOT_BUILT}")]
    NotBuilt,
    #[error("network interfaces could not be read: {0}")]
    Interfaces(String),
    #[error("certificate: {0}")]
    Tls(String),
    #[error("listener: {0}")]
    Listen(String),
}
