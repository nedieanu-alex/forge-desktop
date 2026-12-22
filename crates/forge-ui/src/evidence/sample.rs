use forge_core::ipc_evidence::{
    EvidenceBy, FindingId, FindingKind, FindingRow, FindingStatus, InvestigationId,
    InvestigationRow, InvestigationView, ItemRef, ItemRow, NoteRow, ReadinessView, Ready, ReadyRow,
    ReadyTool, RunId, RunKind, RunRow, RunState, StyleSummary, TargetKind,
};
use forge_core::{SessionId, now_ms};

const MINUTE: i64 = 60_000;

pub fn rows() -> Vec<InvestigationRow> {
    vec![
        InvestigationRow {
            id: InvestigationId(1),
            name: "Competitor landing page".to_owned(),
            target: "competitor.example".to_owned(),
            kind: TargetKind::Web,
            kind_why: "detected from URL".to_owned(),
            captures: 4,
            results: 0,
            notes: 3,
            findings: 5,
            state: RunState::Finished,
            session: Some(SessionId(1)),
        },
        InvestigationRow {
            id: InvestigationId(2),
            name: "Desktop invoicing tool".to_owned(),
            target: "invoicing.exe".to_owned(),
            kind: TargetKind::Binary,
            kind_why: "detected from the file".to_owned(),
            captures: 0,
            results: 3,
            notes: 0,
            findings: 0,
            state: RunState::Running,
            session: Some(SessionId(2)),
        },
        InvestigationRow {
            id: InvestigationId(3),
            name: "Partner app onboarding".to_owned(),
            target: "partner.apk".to_owned(),
            kind: TargetKind::Android,
            kind_why: "detected from the file".to_owned(),
            captures: 0,
            results: 0,
            notes: 0,
            findings: 0,
            state: RunState::Idle,
            session: None,
        },
    ]
}

fn finding(
    id: i64,
    kind: FindingKind,
    title: &str,
    what: &str,
    cites: Vec<ItemRef>,
    status: FindingStatus,
) -> FindingRow {
    FindingRow {
        id: FindingId(id),
        investigation: InvestigationId(1),
        kind,
        title: title.to_owned(),
        what: what.to_owned(),
        status,
        cites,
        by: EvidenceBy::Session(SessionId(1)),
        changed_ms: now_ms() - id * 4 * MINUTE,
    }
}

fn item(item: ItemRef, summary: &str, bytes: u64, minutes: i64) -> ItemRow {
    ItemRow {
        item,
        run: RunId(1),
        summary: summary.to_owned(),
        bytes,
        at_ms: now_ms() - minutes * MINUTE,
    }
}

pub fn view() -> InvestigationView {
    let now = now_ms();
    let row = rows().swap_remove(0);
    InvestigationView {
        row,
        items: vec![
            item(
                ItemRef::Capture(1),
                "home, 1440 wide, full page",
                184_320,
                40,
            ),
            item(ItemRef::Capture(2), "quote form, 3 steps", 96_256, 38),
            item(ItemRef::Capture(3), "pricing, computed styles", 212_992, 36),
            item(ItemRef::Capture(4), "case studies and footer", 140_288, 34),
            item(
                ItemRef::Rea(2),
                "inspect_artifact \u{2192} Electron 31, asar",
                8_192,
                30,
            ),
            item(
                ItemRef::Rea(3),
                "analyze-javascript-application \u{2192} 212 modules",
                61_440,
                28,
            ),
            item(
                ItemRef::Rea(4),
                "ipc boundaries \u{2192} 9 channels",
                12_288,
                26,
            ),
        ],
        notes: vec![
            NoteRow {
                id: 1,
                text: "The quote form saves progress between visits. Worth matching.".to_owned(),
                by: EvidenceBy::You,
                at_ms: now - 22 * MINUTE,
            },
            NoteRow {
                id: 2,
                text: "Pricing toggle changes the numbers without a reload.".to_owned(),
                by: EvidenceBy::Session(SessionId(1)),
                at_ms: now - 18 * MINUTE,
            },
            NoteRow {
                id: 3,
                text: "The footer map is an embedded iframe, not an image.".to_owned(),
                by: EvidenceBy::You,
                at_ms: now - 9 * MINUTE,
            },
        ],
        findings: vec![
            finding(
                1,
                FindingKind::Ui,
                "Hero with split image",
                "Two columns, image bleeds right, CTA pair under the title",
                vec![ItemRef::Capture(1), ItemRef::Capture(3)],
                FindingStatus::New,
            ),
            finding(
                2,
                FindingKind::Feature,
                "Sticky quote form",
                "Form follows on scroll, 3 steps, saves progress",
                vec![ItemRef::Capture(2), ItemRef::Note(1)],
                FindingStatus::New,
            ),
            finding(
                3,
                FindingKind::Ui,
                "Pricing cards",
                "3 tiers, middle raised, monthly/yearly toggle",
                vec![ItemRef::Capture(3)],
                FindingStatus::Planned,
            ),
            finding(
                4,
                FindingKind::Feature,
                "Project filter",
                "Filters case studies by industry without reload",
                vec![ItemRef::Capture(4)],
                FindingStatus::Built,
            ),
            finding(
                5,
                FindingKind::Ui,
                "Footer with offices map",
                "Map + 2 office cards, dark band",
                vec![ItemRef::Capture(4)],
                FindingStatus::Dismissed,
            ),
        ],
        runs: vec![
            RunRow {
                id: RunId(1),
                kind: RunKind::Capture,
                tool: None,
                session: Some(SessionId(1)),
                state: RunState::Finished,
                error: None,
                started_ms: now - 42 * MINUTE,
                finished_ms: Some(now - 33 * MINUTE),
            },
            RunRow {
                id: RunId(2),
                kind: RunKind::Capture,
                tool: None,
                session: Some(SessionId(1)),
                state: RunState::Finished,
                error: None,
                started_ms: now - 31 * MINUTE,
                finished_ms: Some(now - 29 * MINUTE),
            },
        ],
        measured: Some(StyleSummary {
            colours: ["0F172A", "F8FAFC", "2563EB", "F59E0B", "64748B", "E2E8F0"]
                .map(|hex| format!("#{hex}"))
                .to_vec(),
            fonts: vec!["Manrope 600/400".to_owned()],
            radius: vec!["12 px".to_owned()],
            spacing: ["8", "16", "24", "48"].map(str::to_owned).to_vec(),
            from: ItemRef::Capture(3),
        }),
    }
}

pub fn readiness() -> ReadinessView {
    let row = |tool, state, note: &str| ReadyRow {
        tool,
        state,
        note: note.to_owned(),
        path: None,
    };
    ReadinessView {
        rows: vec![
            row(ReadyTool::Rea, Ready::Found, "found"),
            row(ReadyTool::Node, Ready::Found, "found"),
            row(ReadyTool::Ghidra, Ready::Missing, "missing"),
            row(ReadyTool::Jdk, Ready::Missing, "missing"),
            row(ReadyTool::Apktool, Ready::Found, "found"),
            row(ReadyTool::Jadx, Ready::Missing, "missing"),
            row(ReadyTool::Adb, Ready::Optional, "only for a device"),
        ],
        rea_pin: "sample".to_owned(),
        rea_tools: Vec::new(),
        checked_ms: now_ms(),
    }
}
