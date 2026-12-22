//! CLI backend: composition of registry, parser and runner behind the [`EngineBackend`]
//! trait. A turn is: registry builds the launch from the detected CLI and the request,
//! the runner spawns it inside the process fence and tree, and the engine's stream
//! parser turns stdout lines into events.

use std::sync::Arc;

use forge_core::engine::{EngineEvent, EngineKind, PlanUsage};
use forge_paths::fence::ProcessFence;

use crate::backend::{BoxFuture, Capabilities, EngineBackend, Turn, TurnRequest};
use crate::detect::DetectedCli;
use crate::error::EngineError;
use crate::parser::parser_for;
use crate::plan_usage::reader_for;
use crate::registry::CliRegistry;
use crate::runner::ProcessRunner;
use crate::stream_parser::{ParseError, ParserFactory, StreamParser};

/// One installed engine CLI, ready to run turns.
pub struct CliBackend {
    registry: CliRegistry,
    detected: DetectedCli,
    parser: ParserFactory,
    capabilities: Capabilities,
    runner: ProcessRunner,
    tap: Option<LineTap>,
}

pub type LineTap = Arc<dyn Fn(&[u8]) + Send + Sync>;

struct TapParser {
    inner: Box<dyn StreamParser>,
    tap: LineTap,
}

impl StreamParser for TapParser {
    fn feed_line(&mut self, line: &[u8]) -> Result<Vec<EngineEvent>, ParseError> {
        (self.tap)(line);
        self.inner.feed_line(line)
    }

    fn finish(&mut self) -> Result<Vec<EngineEvent>, ParseError> {
        self.inner.finish()
    }
}

impl CliBackend {
    /// A backend for a CLI found by detection, using the builtin registry row.
    pub fn new(detected: DetectedCli, fence: ProcessFence) -> Result<Self, EngineError> {
        Self::with_registry(CliRegistry::builtin(), detected, fence)
    }

    /// A backend over an explicit registry (tests point a row at a fake engine). Fails
    /// when the registry has no row or Forge has no stream parser for the engine.
    pub fn with_registry(
        registry: CliRegistry,
        detected: DetectedCli,
        fence: ProcessFence,
    ) -> Result<Self, EngineError> {
        let capabilities = registry
            .spec(detected.kind)
            .ok_or(EngineError::Unsupported("engine not in the CLI registry"))?
            .capabilities;
        let parser = parser_for(detected.kind)
            .ok_or(EngineError::Unsupported("engine has no CLI stream parser"))?;
        Ok(CliBackend {
            registry,
            detected,
            parser,
            capabilities,
            runner: ProcessRunner::new(fence),
            tap: None,
        })
    }

    pub fn with_line_tap(mut self, tap: LineTap) -> Self {
        self.tap = Some(tap);
        self
    }

    pub fn detected(&self) -> &DetectedCli {
        &self.detected
    }
}

impl EngineBackend for CliBackend {
    fn kind(&self) -> EngineKind {
        self.detected.kind
    }

    fn capabilities(&self) -> Capabilities {
        self.capabilities
    }

    fn start_turn<'a>(&'a self, req: TurnRequest) -> BoxFuture<'a, Result<Turn, EngineError>> {
        Box::pin(async move {
            let launch = self
                .registry
                .build_launch(self.detected.kind, &self.detected, &req)?;
            let parser = (self.parser)();
            let parser: Box<dyn StreamParser> = match &self.tap {
                Some(tap) => Box::new(TapParser {
                    inner: parser,
                    tap: tap.clone(),
                }),
                None => parser,
            };
            self.runner.run(launch, parser, req.timeouts).await
        })
    }

    fn read_plan_usage<'a>(&'a self) -> BoxFuture<'a, Result<Option<PlanUsage>, EngineError>> {
        Box::pin(async move {
            match reader_for(&self.detected, self.runner.fence()) {
                Some(reader) => reader.read().await.map(Some),
                None => Ok(None),
            }
        })
    }
}
