//! Hydra head lifecycle service. The crate owns head domain orchestration only;
//! daemon process ownership, IPC and MCP transport live outside it.

mod prompt;
mod service;

pub use prompt::{LEAD_REMINDER, head_prefix, lead_prefix};
pub use service::{
    BoxFuture, CheckoutHook, HeadEventSink, HeadService, HeadServiceError, HeadTurnError,
    HeadTurnLaunch, HeadTurns,
};
