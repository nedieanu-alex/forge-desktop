//! Background syntax and gutter jobs. The UI thread sends cheap rope snapshots;
//! workers own all whole-file string conversion, tree-sitter highlighting and diffing.

use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use ropey::Rope;

use crate::editor::gutter::{GutterMarks, compute_gutter_marks};
use crate::syntax::{HighlightedCode, highlight_source};

const HIGHLIGHT_DEBOUNCE: Duration = Duration::from_millis(150);
const GUTTER_DEBOUNCE: Duration = Duration::from_millis(200);
const MAX_HIGHLIGHT_BYTES: usize = 8 * 1024 * 1024;

struct HighlightRequest {
    version: u64,
    language: String,
    rope: Rope,
}

struct HighlightResult {
    version: u64,
    code: HighlightedCode,
}

pub struct HighlightJob {
    language: Option<String>,
    tx: Sender<HighlightRequest>,
    rx: Receiver<HighlightResult>,
    highlighted: Option<(u64, HighlightedCode)>,
    requested: Option<u64>,
    seen_version: u64,
    changed_at: Instant,
}

impl HighlightJob {
    pub fn new(language: Option<&str>) -> Self {
        let (request_tx, request_rx) = mpsc::channel::<HighlightRequest>();
        let (result_tx, result_rx) = mpsc::channel::<HighlightResult>();
        thread::spawn(move || highlight_worker(request_rx, result_tx));
        Self {
            language: language.map(str::to_owned),
            tx: request_tx,
            rx: result_rx,
            highlighted: None,
            requested: None,
            seen_version: 0,
            changed_at: Instant::now(),
        }
    }

    /// Submit a revision when its debounce expires. This never highlights inline.
    pub fn sync(&mut self, version: u64, len_bytes: usize, rope: &Rope) {
        if version != self.seen_version {
            self.seen_version = version;
            self.changed_at = Instant::now();
        }
        let ready = self.highlighted.is_none() || self.changed_at.elapsed() >= HIGHLIGHT_DEBOUNCE;
        if !ready
            || self.requested == Some(version)
            || self
                .highlighted
                .as_ref()
                .is_some_and(|(v, _)| *v == version)
        {
            return;
        }
        let Some(language) = self.language.clone() else {
            return;
        };
        if len_bytes > MAX_HIGHLIGHT_BYTES {
            return;
        }
        if self
            .tx
            .send(HighlightRequest {
                version,
                language,
                rope: rope.clone(),
            })
            .is_ok()
        {
            self.requested = Some(version);
        }
    }

    pub fn poll(&mut self) {
        if let Ok(result) = self.rx.try_recv()
            && result.version == self.seen_version
        {
            self.highlighted = Some((result.version, result.code));
        }
    }

    pub fn highlighted(&self) -> Option<&HighlightedCode> {
        self.highlighted.as_ref().map(|(_, code)| code)
    }

    pub fn highlighted_version(&self) -> Option<u64> {
        self.highlighted.as_ref().map(|(version, _)| *version)
    }

    pub fn pending(&self) -> bool {
        self.requested.is_some() && self.highlighted_version() != self.requested
    }
}

fn highlight_worker(rx: Receiver<HighlightRequest>, tx: Sender<HighlightResult>) {
    while let Ok(mut request) = rx.recv() {
        while let Ok(newer) = rx.try_recv() {
            request = newer;
        }
        let source = request.rope.to_string();
        let code = highlight_source(&request.language, &source, None);
        if tx
            .send(HighlightResult {
                version: request.version,
                code,
            })
            .is_err()
        {
            return;
        }
    }
}

struct GutterRequest {
    key: (u64, u64),
    agent_base: Option<String>,
    agent_result_base: Option<String>,
    user_base: Option<String>,
    rope: Rope,
}

struct GutterResult {
    key: (u64, u64),
    marks: GutterMarks,
}

pub struct GutterJob {
    tx: Sender<GutterRequest>,
    rx: Receiver<GutterResult>,
    marks: Option<((u64, u64), GutterMarks)>,
    requested: Option<(u64, u64)>,
    seen_key: (u64, u64),
    changed_at: Instant,
    base_revision: Arc<Mutex<u64>>,
}

impl GutterJob {
    pub fn new() -> Self {
        let (request_tx, request_rx) = mpsc::channel::<GutterRequest>();
        let (result_tx, result_rx) = mpsc::channel::<GutterResult>();
        thread::spawn(move || gutter_worker(request_rx, result_tx));
        Self {
            tx: request_tx,
            rx: result_rx,
            marks: None,
            requested: None,
            seen_key: (0, 0),
            changed_at: Instant::now(),
            base_revision: Arc::new(Mutex::new(0)),
        }
    }

    pub fn bump_base(&self) {
        if let Ok(mut revision) = self.base_revision.lock() {
            *revision += 1;
        }
    }

    fn base_revision(&self) -> u64 {
        self.base_revision.lock().map(|v| *v).unwrap_or_default()
    }

    /// Submit a revision/base pair when its debounce expires.
    pub fn sync(
        &mut self,
        version: u64,
        agent_base: &Option<String>,
        agent_result_base: &Option<String>,
        user_base: &Option<String>,
        rope: &Rope,
    ) {
        let key = (version, self.base_revision());
        if key != self.seen_key {
            self.seen_key = key;
            self.changed_at = Instant::now();
        }
        let initial = self.marks.is_none() && self.requested.is_none();
        if (!initial && self.changed_at.elapsed() < GUTTER_DEBOUNCE)
            || self.requested == Some(key)
            || self.marks.as_ref().is_some_and(|(k, _)| *k == key)
        {
            return;
        }
        if self
            .tx
            .send(GutterRequest {
                key,
                agent_base: agent_base.clone(),
                agent_result_base: agent_result_base.clone(),
                user_base: user_base.clone(),
                rope: rope.clone(),
            })
            .is_ok()
        {
            self.requested = Some(key);
        }
    }

    pub fn poll(&mut self) {
        if let Ok(result) = self.rx.try_recv()
            && result.key == self.seen_key
        {
            self.marks = Some((result.key, result.marks));
        }
    }

    /// Whether the current input key is debouncing or awaiting a worker result.
    pub fn needs_wakeup(&self) -> bool {
        self.requested != Some(self.seen_key)
            || self.marks.as_ref().map(|(key, _)| *key) != Some(self.seen_key)
    }

    pub fn marks(&self) -> Option<&GutterMarks> {
        self.marks.as_ref().map(|(_, marks)| marks)
    }

    pub fn set_marks_for_test(&mut self, marks: GutterMarks) {
        self.marks = Some((self.seen_key, marks));
    }
}

impl Default for GutterJob {
    fn default() -> Self {
        Self::new()
    }
}

fn gutter_worker(rx: Receiver<GutterRequest>, tx: Sender<GutterResult>) {
    while let Ok(mut request) = rx.recv() {
        while let Ok(newer) = rx.try_recv() {
            request = newer;
        }
        let current = request.rope.to_string();
        let marks = compute_gutter_marks(
            request.agent_base.as_deref(),
            request.agent_result_base.as_deref(),
            request.user_base.as_deref(),
            &current,
        );
        if tx
            .send(GutterResult {
                key: request.key,
                marks,
            })
            .is_err()
        {
            return;
        }
    }
}
