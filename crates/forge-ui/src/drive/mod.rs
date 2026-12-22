pub mod act;
pub mod diff;
pub mod driver;
pub mod headless;
pub mod mark;
pub mod refs;
pub mod snapshot;
pub mod tree;

pub use driver::{Answer, Shot, UiDriver};
pub use headless::{Drivable, FnUi, HeadlessWindow};
pub use mark::{
    AgentControl, ControlRole, DriveContext, Mark, agent_list, agent_region, marks, view_only,
};
pub use refs::Refs;
pub use snapshot::{DEFAULT_DEPTH, DEFAULT_MAX_BYTES, MAX_LABEL_CHARS, SnapshotArgs, snapshot};
pub use tree::Tree;
