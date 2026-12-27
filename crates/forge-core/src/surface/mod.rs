pub mod ansi;
pub mod approval;
pub mod artifacts;
pub mod assistant;
pub mod bench;
pub mod brain;
pub mod browser;
pub mod careful;
pub mod catalogue;
pub mod compact;
pub mod editor;
pub mod engine_permission;
pub mod engines;
pub mod error;
pub mod evidence;
pub mod exposure;
pub mod fence;
pub mod find;
pub mod goal;
pub mod grants;
pub mod handoff;
pub mod heads;
pub mod health;
pub mod index;
pub mod info;
pub mod ledger;
pub mod library;
pub mod mcp;
pub mod ordinary;
mod ordinary_tools;
pub mod owned_schema;
pub mod pc;
pub mod planner;
pub mod plugins;
pub mod primer;
pub mod projects;
pub mod question;
pub mod reach;
pub mod read_only;
pub mod remote;
pub mod repo;
pub mod retry;
pub mod schema;
pub mod seo;
pub mod sessions;
pub mod settings;
pub mod spec;
pub mod target;
pub mod terminal;
pub mod themes;
pub mod vault;
pub mod verify;
pub mod view;
pub mod workflows;

pub use catalogue::{
    Catalogue, DynamicLine, FeatureCount, FindKind, FindLine, ReadFormat, catalogue,
};
pub use error::{SurfaceError, SurfaceErrorCode, nearest};
pub use exposure::{Exposure, NotForAgents, exposure, later_ids, request_cap};
pub use primer::{PrimerFacts, primer};
pub use schema::{Prop, Schema, SchemaViolation, Ty};
pub use spec::{
    ActOutcome, ActionSpec, BindCtx, Class, EventSpec, ReadOutcome, RenderCtx, ResourceSpec, Scope,
    TargetSession, Undo, WaitOutcome,
};
pub use target::{Target, request_target};
