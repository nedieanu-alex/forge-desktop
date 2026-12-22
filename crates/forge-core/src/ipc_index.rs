//! Index IPC envelope. The operation and success types live in `crate::index`; this wrapper
//! keeps backend failures inside the reply so `IpcError` remains transport/policy level.

use serde::{Deserialize, Serialize};

use crate::index::{IndexError, IndexReply};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndexResponse {
    pub result: Result<IndexReply, IndexError>,
}
