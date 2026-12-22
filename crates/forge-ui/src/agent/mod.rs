//! Agent bridge and its test implementation.

pub mod pairs;
pub mod port;
pub mod queue;
pub mod state;
pub mod switcher;

pub use port::{
    AgentPort, DRAIN_MAX_EVENTS, FakeAgentCall, FakeLog, FakePort, PortCommandId, PortConnection,
    PortEvent, PortOperation, PortOutcome,
};
