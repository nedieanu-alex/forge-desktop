//! Sample data for headless tests and screenshots. It is never loaded by the real app.
//!
//! The sample session is a folded event stream, so screenshots exercise the real
//! transcript rendering. All names and messages are sample data.

use std::path::PathBuf;

use forge_core::agent::{
    AgentEvent, AgentMode, SessionRow, SessionSettings, SessionStatus, TurnId,
};
use forge_core::engine::{EngineEvent, EngineKind, ToolSummary, TurnEnd};
use forge_core::hydra::{
    EngineSpec, HeadId, HeadPhase, HeadRow, HeadSlug, HeadsView, RecipeId, RoleId,
};
use forge_core::ipc::EngineInfo;
use forge_core::{Event, EventSeq, Project, ProjectId, Session, SessionId, Topic};

use crate::agent::state::AgentState;
use crate::heads::diff_view::DiffViewState;
use crate::heads::lines::HeadLineKind;
use crate::heads::model::HeadsModel;

fn session(id: i64, title: &str, status: SessionStatus, checkpoint: Option<u32>) -> SessionRow {
    // Timestamps sit relative to now so the sidebar reads "2h"/"yesterday",
    // like a real project, instead of a fixed epoch drifting into the past.
    let now = forge_core::now_ms().max(0) as u64;
    let age_hours = u64::try_from(id).unwrap_or(0).saturating_mul(5);
    let active_offset = match status {
        SessionStatus::Running => 2 * 60_000,
        SessionStatus::PlanWaiting => 26 * 60_000,
        SessionStatus::Idle => age_hours.saturating_mul(3_600_000),
    };
    SessionRow {
        session: Session {
            id: SessionId(id),
            project: ProjectId(1),
            title: title.to_owned(),
            created_at_ms: now.saturating_sub(3 * 86_400_000 + id as u64) as i64,
        },
        status,
        last_active_ms: now.saturating_sub(active_offset) as i64,
        checkpoint,
        settings: SessionSettings {
            effort: forge_core::agent::EffortLevel::try_from("high".to_owned()).ok(),
            ..SessionSettings::default()
        },
    }
}

pub(crate) fn engines() -> Vec<EngineInfo> {
    let capabilities = forge_core::engine::Capabilities {
        streaming_text: true,
        thinking: true,
        tool_calls: true,
        usage: true,
        exact_cost: true,
        resume: true,
        plan_usage: false,
        effort: true,
    };
    vec![
        EngineInfo {
            kind: EngineKind::Claude,
            command: "claude".to_owned(),
            installed: true,
            version: Some("2.0.1".to_owned()),
            capabilities,
            models: Vec::new(),
            models_source: None,
            model_choices: vec![
                forge_core::agent::ModelChoice::Default,
                forge_core::agent::ModelChoice::Model {
                    model: forge_core::agent::ModelId::try_from("opus".to_owned())
                        .unwrap_or_else(|_| unreachable!("static valid id")),
                },
            ],
            acp: None,
        },
        EngineInfo {
            kind: EngineKind::Codex,
            command: "codex".to_owned(),
            installed: false,
            version: None,
            capabilities,
            models: Vec::new(),
            models_source: None,
            model_choices: vec![],
            acp: None,
        },
    ]
}

fn agent_event(seq: i64, session: SessionId, event: &AgentEvent) -> Event {
    Event {
        seq: EventSeq(seq.max(0) as u64),
        at_ms: 1_760_000_200_000 + seq,
        topic: Topic::session(session),
        kind: event.store_kind().to_owned(),
        payload: serde_json::to_value(event).unwrap_or(serde_json::Value::Null),
    }
}

fn engine_event(seq: i64, session: SessionId, event: &EngineEvent) -> Event {
    Event {
        seq: EventSeq(seq.max(0) as u64),
        at_ms: 1_760_000_200_000 + seq,
        topic: Topic::session(session),
        kind: event.store_kind().to_owned(),
        payload: serde_json::to_value(event).unwrap_or(serde_json::Value::Null),
    }
}

fn sample_events(session: SessionId) -> Vec<Event> {
    let turn = TurnId(1);
    let model = forge_core::agent::ModelId::try_from("opus".to_owned()).ok();
    let started = AgentEvent::TurnStarted {
        turn,
        n: 1,
        mode: AgentMode::Plan,
        engine: EngineKind::Claude,
        model,
        effort: None,
        prompt: "Add pagination to the blog list, 10 posts per page, with tests. Keep the URL shareable. Give each part its own head.".to_owned(),
        attachments: vec![],
        approves_plan: None,
        agent: None,
    };
    let tool = EngineEvent::ToolCallStarted {
        id: "t1".to_owned(),
        name: "Read".to_owned(),
        input_summary: ToolSummary::truncate("src/lib/posts.ts"),
    };
    let tool_end = EngineEvent::ToolCallEnded {
        id: "t1".to_owned(),
        is_error: false,
        output_summary: None,
    };
    let text = EngineEvent::TextFinal {
        text: "The list comes from getPosts() in src/lib/posts.ts. Plan:

1. Paged query and ?page= param
2. Pager component and tests
3. Review both diffs, run checks, merge"
            .to_owned(),
    };
    let usage = forge_core::engine::TokenUsage {
        input_tokens: Some(12_400),
        output_tokens: Some(820),
        cache_read_tokens: None,
        cache_write_tokens: None,
        cost_usd_micros: Some(31_000),
    };
    let ended = AgentEvent::TurnEnded {
        turn,
        end: TurnEnd::Completed { exit_code: Some(0) },
        usage,
    };
    let checkpoint = AgentEvent::CheckpointCreated {
        n: 4,
        tracked: true,
    };
    vec![
        agent_event(1, session, &started),
        engine_event(2, session, &tool),
        engine_event(3, session, &tool_end),
        engine_event(4, session, &text),
        agent_event(5, session, &ended),
        agent_event(6, session, &checkpoint),
    ]
}

fn sample_spec(engine: EngineKind) -> EngineSpec {
    EngineSpec {
        engine,
        model: None,
        effort: forge_core::agent::EffortLevel::try_from("medium").ok(),
        agent: None,
    }
}

struct SampleHead<'a> {
    id: i64,
    session: i64,
    role: &'a str,
    task: &'a str,
    phase: HeadPhase,
    now: &'a str,
    added: u32,
    removed: u32,
    files: u32,
    minutes: i64,
}

fn sample_head(spec: SampleHead<'_>) -> HeadRow {
    let SampleHead {
        id,
        session,
        role,
        task,
        phase,
        now,
        added,
        removed,
        files,
        minutes,
    } = spec;
    HeadRow {
        id: HeadId(id),
        lead: SessionId(1),
        session: SessionId(session),
        slug: HeadSlug::try_from(format!("h{id}-{role}"))
            .unwrap_or_else(|_| unreachable!("static valid slug")),
        role: RoleId::try_from(role).unwrap_or_else(|_| unreachable!("static valid role")),
        spec: sample_spec(EngineKind::Codex),
        branch: Some(format!("forge/head/1-h{id}-{role}")),
        phase,
        now: Some(now.to_owned()),
        added,
        removed,
        commits: 1,
        merged: false,
        task: Some(task.to_owned()),
        created_ms: forge_core::now_ms() - minutes * 60_000,
        files,
    }
}

pub fn sample_heads_model() -> HeadsModel {
    let mut model = HeadsModel::default();
    let pair = RecipeId::try_from("opus-codex")
        .ok()
        .and_then(|id| forge_core::hydra::builtin_recipe(&id).map(|pair| pair.view()));
    model.apply_list(HeadsView {
        pair,
        heads: vec![
            sample_head(SampleHead {
                id: 1,
                session: 21,
                role: "worker",
                task: "Paged query and ?page= param",
                phase: HeadPhase::Running,
                now: "editing src/lib/posts.ts",
                added: 31,
                removed: 4,
                files: 2,
                minutes: 4,
            }),
            sample_head(SampleHead {
                id: 2,
                session: 22,
                role: "tester",
                task: "Pager component and tests",
                phase: HeadPhase::Running,
                now: "running tests, 2 of 3 passed",
                added: 64,
                removed: 0,
                files: 2,
                minutes: 6,
            }),
            sample_head(SampleHead {
                id: 3,
                session: 23,
                role: "reviewer",
                task: "Review both diffs, run checks, merge",
                phase: HeadPhase::Paused,
                now: "starts after merge",
                added: 0,
                removed: 0,
                files: 0,
                minutes: 0,
            }),
        ],
    });
    let lines = [
        (
            1,
            [
                (
                    HeadLineKind::Thinking,
                    "thinking: getPosts already sorts by date; add offset + limit",
                ),
                (
                    HeadLineKind::Tool,
                    "→ index.explore \"getPosts callers\" → 3",
                ),
                (HeadLineKind::Tool, "→ edit src/lib/posts.ts  +31 −4"),
                (
                    HeadLineKind::Thinking,
                    "thinking: page param must clamp to 1..lastPage",
                ),
                (HeadLineKind::Tool, "→ edit src/app/blog/page.tsx  +7 −2"),
                (HeadLineKind::Tool, "→ run npm run typecheck"),
                (HeadLineKind::Success, "✓ typecheck passed"),
            ],
        ),
        (
            2,
            [
                (
                    HeadLineKind::Thinking,
                    "thinking: Pager needs prev/next + numbered pages",
                ),
                (HeadLineKind::Tool, "→ create src/ui/Pager.tsx  +52"),
                (HeadLineKind::Tool, "→ create tests/pager.test.tsx  +12"),
                (HeadLineKind::Tool, "→ run npm test -- pager"),
                (HeadLineKind::Success, "✓ shows 10 posts on page 1"),
                (HeadLineKind::Success, "✓ reads ?page=2 from the URL"),
                (HeadLineKind::Thinking, "… hides Next on the last page"),
            ],
        ),
    ];
    for (id, lines) in lines {
        if let Some(head) = model.head_mut(HeadId(id)) {
            for (kind, text) in lines {
                head.lines.push(kind, text);
            }
        }
    }
    model
}

pub fn sample_diff_view() -> DiffViewState {
    DiffViewState::new(forge_core::hydra::HeadDiff {
        head: HeadId(1),
        files: vec![
            forge_core::hydra::HeadDiffFile { path: "src/lib/posts.ts".to_owned(), added: 31, removed: 4 },
            forge_core::hydra::HeadDiffFile { path: "src/app/blog/page.tsx".to_owned(), added: 7, removed: 2 },
            forge_core::hydra::HeadDiffFile { path: "src/lib/clamp.ts".to_owned(), added: 3, removed: 0 },
            forge_core::hydra::HeadDiffFile { path: "src/lib/posts.test.ts".to_owned(), added: 4, removed: 1 },
        ],
        patch: "diff --git a/src/lib/posts.ts b/src/lib/posts.ts\n--- a/src/lib/posts.ts\n+++ b/src/lib/posts.ts\n@@ -8,7 +8,11 @@\n-export function getPosts() {\n-  return posts.sort(byDate)\n+export function getPosts(page = 1) {\n+  const clamped = Math.max(1, page)\n+  const start = (clamped - 1) * 10\n+  return posts.sort(byDate).slice(start, start + 10)\n }\n+export function pageCount() {\n+  return Math.ceil(posts.length / 10)\n+}\ndiff --git a/src/app/blog/page.tsx b/src/app/blog/page.tsx\n--- a/src/app/blog/page.tsx\n+++ b/src/app/blog/page.tsx\n@@ -3,6 +3,8 @@\n export default function BlogPage({ searchParams }) {\n-  const posts = getPosts()\n+  const page = Number(searchParams.page ?? 1)\n+  const posts = getPosts(page)\n   return <PostList posts={posts} />\n }\ndiff --git a/src/lib/clamp.ts b/src/lib/clamp.ts\nnew file mode 100644\n--- /dev/null\n+++ b/src/lib/clamp.ts\n@@ -0,0 +1,3 @@\n+export function clampPage(page, count) {\n+  return Math.min(Math.max(1, page), count)\n+}\ndiff --git a/src/lib/posts.test.ts b/src/lib/posts.test.ts\n--- a/src/lib/posts.test.ts\n+++ b/src/lib/posts.test.ts\n@@ -21,3 +21,6 @@\n test('returns the first page', () => {\n-  expect(getPosts()).toHaveLength(3)\n+  expect(getPosts(1)).toHaveLength(10)\n+  expect(getPosts(2)[0]).toBe(posts[10])\n+  expect(getPosts(99)).toEqual(getPosts(pageCount()))\n+  expect(getPosts(-1)).toEqual(getPosts(1))\n })".to_owned(),
        truncated: false,
    })
    .with_head_row(&sample_head(SampleHead {
        id: 1,
        session: 21,
        role: "worker",
        task: "Paged query and ?page= param",
        phase: HeadPhase::Running,
        now: "editing src/lib/posts.ts",
        added: 31,
        removed: 4,
        files: 2,
        minutes: 4,
    }))
}

#[allow(clippy::field_reassign_with_default)]
pub fn sample_state() -> AgentState {
    let mut state = AgentState::default();
    state.project = Some(Project {
        id: ProjectId(1),
        root: PathBuf::from("sample-project"),
        name: "acmeweb-v2".to_owned(),
        created_at_ms: 1_760_000_000_000,
    });
    state.branch = Some("main".to_owned());
    state.sessions = vec![
        session(1, "Blog pagination", SessionStatus::Running, Some(4)),
        session(2, "Admin login flow", SessionStatus::PlanWaiting, Some(2)),
        session(3, "Contact validation", SessionStatus::Idle, Some(1)),
        session(4, "Hero redesign", SessionStatus::Idle, None),
        session(5, "Sitemap and robots.txt", SessionStatus::Idle, None),
        session(6, "Footer links", SessionStatus::Idle, None),
    ];
    if let Some(row) = state.sessions.first_mut() {
        row.settings.pair = RecipeId::try_from("opus-codex").ok();
    }
    if let Some(row) = state.sessions.get_mut(4) {
        row.settings.pinned = true;
    }
    state.heads.insert(SessionId(1), sample_heads_model());
    state.switcher.apply_links(&[
        forge_core::ipc_session::SessionLink {
            from: SessionId(3),
            to: SessionId(4),
            kind: forge_core::ipc_session::LinkKind::Handoff,
            at_ms: 1_760_000_100_000,
        },
        forge_core::ipc_session::SessionLink {
            from: SessionId(3),
            to: SessionId(6),
            kind: forge_core::ipc_session::LinkKind::Fork,
            at_ms: 1_760_000_150_000,
        },
    ]);
    state
        .switcher
        .note_turn_ended(SessionId(4), Some(SessionId(1)));
    // The sample index is synced, so the status-bar chip is green.
    state.index.backend = forge_core::index::IndexKind::Index3d;
    state.index.auto = true;
    state.index.phases.insert(
        ProjectId(1),
        forge_core::index::IndexPhase::Ready {
            files: 412,
            symbols: 3_806,
            synced_ms: forge_core::now_ms() as i64 - 120_000,
        },
    );
    state.selected = Some(SessionId(1));
    state.engines = engines();
    state.ui_for(SessionId(1)).transcript_load = crate::agent::state::TranscriptLoad::Loaded;
    let events = sample_events(SessionId(1));
    for event in &events {
        state.apply(&crate::agent::port::PortEvent::Daemon(event.clone()));
    }
    // The sample plan waits for approval.
    if let Some(ui) = state.session_ui.get_mut(&SessionId(1)) {
        ui.plan_waiting = Some(1);
    }
    state
}

fn sample_approval(
    id: u64,
    session: i64,
    head: Option<(&str, &str)>,
    class: forge_core::surface::Class,
    what: &str,
    targets: &[&str],
    undo: Option<&str>,
) -> forge_core::surface::approval::ApprovalView {
    use forge_core::surface::approval::{ApprovalId, ApprovalView, Asker, AskerHead, Intent};
    let asker = Asker {
        session: SessionId(session),
        title: "Admin login flow".to_owned(),
        engine: if head.is_some() { "codex" } else { "claude" }.to_owned(),
        model: None,
        head: head.map(|(slug, role)| AskerHead {
            head: HeadId(id as i64),
            lead: SessionId(1),
            slug: slug.to_owned(),
            role: role.to_owned(),
        }),
    };
    ApprovalView {
        exact: None,
        guarded: false,
        id: ApprovalId(id),
        project: ProjectId(1),
        who: asker.label(),
        waits: format!("waits until {}'s turn ends", asker.short()),
        asker,
        action: "repo.discard".to_owned(),
        class,
        intent: Intent {
            what: what.to_owned(),
            targets: targets.iter().map(|target| (*target).to_owned()).collect(),
            undo: undo.map(str::to_owned),
        },
        created_ms: 1_760_000_000_000 + id as i64,
    }
}

pub fn sample_approvals() -> Vec<forge_core::surface::approval::ApprovalView> {
    use forge_core::surface::Class;
    vec![
        sample_approval(
            1,
            21,
            Some(("h1-worker", "worker")),
            Class::Destructive,
            "Discard changes in 3 files",
            &[
                "src/lib/posts.ts  −4 +31",
                "src/app/blog/page.tsx  −2 +7",
                "src/ui/Pager.tsx  +52",
            ],
            Some("Undo: rewind to checkpoint 4 brings them back"),
        ),
        sample_approval(
            2,
            22,
            Some(("h2-tester", "tester")),
            Class::External,
            "Push branch blog-pagination to origin",
            &["github.com/acmeweb/site · 3 commits ahead"],
            None,
        ),
        sample_approval(
            3,
            2,
            None,
            Class::Destructive,
            "Delete session #6 Footer links",
            &["transcript, checkpoints and its worktree"],
            None,
        ),
    ]
}

pub fn sample_pc_use(session: SessionId) -> forge_core::ipc_pc::PcLease {
    forge_core::ipc_pc::PcLease {
        app: "Notepad".to_owned(),
        exe: r"C:\Program Files\WindowsApps\Microsoft.WindowsNotepad\Notepad.exe".to_owned(),
        goal: "Write the release notes into the open file".to_owned(),
        session,
        ends_ms: forge_core::now_ms() + 12 * 60_000 - 5_000,
    }
}

pub fn sample_pc_approval() -> forge_core::surface::approval::ApprovalView {
    use forge_core::surface::approval::card_lines;
    let mut lines = card_lines("app", "Notepad (pid 14210)");
    lines.extend(card_lines("program", "Notepad.exe"));
    lines.extend(card_lines(
        "in",
        r"C:\Program Files\WindowsApps\Microsoft.WindowsNotepad_11.2510.14.0_x64__8wekyb3d8bbwe\Notepad",
    ));
    for line in [
        "every window of this program, new ones too",
        "it can read what the app shows, press its buttons, type in its fields and replace text",
        "what it reads goes to this chat's AI service",
        "it stops when this answer ends, after 10 min at most, when you work in the app, or when you press Stop",
    ] {
        lines.push(line.to_owned());
    }
    lines.extend(forge_core::surface::pc::goal_lines(
        "Write the release notes for 0.2.0 into the file you have open and leave the rest of the text as it is",
    ));
    let lines: Vec<&str> = lines.iter().map(String::as_str).collect();
    let mut card = sample_approval(
        9,
        1,
        None,
        forge_core::surface::Class::External,
        "Use Notepad on this PC for up to 10 min",
        &lines,
        None,
    );
    card.action = forge_core::surface::pc::PC_USE.to_owned();
    card.asker.title = "Blog pagination".to_owned();
    card.who = card.asker.label();
    card
}

pub fn sample_long_pair_approval() -> forge_core::surface::approval::ApprovalView {
    use forge_core::surface::Class;
    use forge_core::surface::approval::{ApprovalId, ApprovalView, Asker, Intent};
    let asker = Asker {
        session: SessionId(1),
        title: "Blog pagination".to_owned(),
        engine: "claude".to_owned(),
        model: None,
        head: None,
    };
    let targets = [
        "lead: claude opus high",
        "role planner: claude sonnet medium",
        "role worker: codex gpt-5-codex high",
        "role tester: codex gpt-5 medium",
        "role reviewer: claude opus high",
        "role docs: cursor auto",
        "role security: codex gpt-5 high with a very long model name that keeps going",
        "up to 6 heads at once",
    ];
    ApprovalView {
        exact: None,
        guarded: false,
        id: ApprovalId(7),
        project: ProjectId(1),
        who: asker.label(),
        waits: format!("waits until {}'s turn ends", asker.short()),
        asker,
        action: "pair.save".to_owned(),
        class: Class::Write,
        intent: Intent {
            what: "Save Hydra pair review-test-document-and-ship-squad \"Review, test, document and ship a pagination change end to end\"".to_owned(),
            targets: targets.iter().map(|target| (*target).to_owned()).collect(),
            undo: Some("Undo: pair.remove removes it".to_owned()),
        },
        created_ms: 1_760_000_000_007,
    }
}
