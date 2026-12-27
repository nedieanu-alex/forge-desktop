//! Sample content for the gallery scenes. All of it is made up.

use std::fmt::Write as _;
use std::path::Path;

use forge_core::agent::{
    AgentEvent, AgentMode, ModelId, SessionRow, SessionSettings, SessionStatus, TurnId,
};
use forge_core::engine::{
    EngineErrorKind, EngineEvent, EngineKind, TokenUsage, ToolSummary, TurnEnd,
};
use forge_core::ipc_m8::SKILLS_MISSING_KIND;
use forge_core::{Event, EventSeq, ProjectId, Session, SessionId, Topic};

use crate::agent::port::PortEvent;
use crate::agent::state::{AgentState, TranscriptLoad};

pub const LONG_PROJECT: &str =
    "acmeweb-v2-customer-portal-redesign-with-an-unreasonably-long-project-name";
pub const LONG_BRANCH: &str =
    "feature/APP-48213-rework-the-pagination-component-and-its-url-state-handling";
pub const LONG_MODEL: &str =
    "claude-opus-4-5-20251101-extended-thinking-preview-with-a-very-long-suffix";
pub const LONG_TITLE: &str = "Rework the blog pagination so that the page number lives in the address bar and survives a reload";
pub const NO_SPACES: &str = "Averyveryverylongunbrokenmessagewithoutanyspacesatalltoseehowtranscriptbubblesandcomposerswrapitwithoutbleedingoutofthewindowedge0123456789abcdefghijklmnopqrstuvwxyz";
pub const ROMANIAN: &str =
    "Cineva întreabă: țările își păstrează ăștia învățați? Ă Â Î Ș Ț ă â î ș ț";
pub const CJK: &str =
    "日本語のテキスト：ページ分割を追加してください。 中文测试：添加分页组件。 한국어 텍스트 확인";
pub const EMOJI: &str = "Shipped \u{1F680} tests green \u{2705} \u{274C} one flaky \u{26A0}\u{FE0F} \u{1F527} \u{1F4DD} \u{2728} \u{1F44D} \u{2192} \u{2190} \u{2713} \u{2717} \u{2022} \u{2026} \u{1F9EA} \u{1F41B} \u{1F4E6} \u{1F525} \u{1F4A1} \u{27A1}\u{FE0F} 1\u{FE0F}\u{20E3} \u{1F44D}\u{1F3FD} \u{1F1F7}\u{1F1F4} \u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}";
pub const BOXES: &str = "\u{250C}\u{2500}\u{252C}\u{2500}\u{2510}\n\u{2502} \u{2502} \u{2502}\n\u{251C}\u{2500}\u{253C}\u{2500}\u{2524}\n\u{2514}\u{2500}\u{2534}\u{2500}\u{2518}";
pub const LONG_PATH: &str = "src/features/customer-portal/components/billing/invoices/history/InvoiceHistoryTableRowActionsMenu.tsx";

/// The chat of a team whose agents started short of a skill: one still to answer, one that
/// was turned on.
pub fn skills_chat(state: &mut AgentState) {
    let session = SessionId(1);
    state.ui_for(session).model = crate::transcript::TranscriptModel::default();
    let note = |name: &str, skill: &str| {
        serde_json::json!({
            "session": session, "head": 1, "agent": "worker", "name": name, "listed": 4,
            "missing": [{"name": skill, "why": "off"}],
        })
    };
    let mut feed = Feed::new(session, 4000);
    feed.start(
        1,
        AgentMode::Build,
        Some("opus"),
        "Use the pair. Slow down repeated wrong passwords, with tests.",
    );
    feed.text("Architect plans the limit first, then Careful worker builds it with tests.");
    feed.raw(SKILLS_MISSING_KIND, note("Strict checker", "tdd"));
    feed.raw(
        SKILLS_MISSING_KIND,
        note("Careful worker", "typescript-best-practices"),
    );
    feed.end(1, TurnEnd::Completed { exit_code: Some(0) });
    feed.apply(state);
    let usable = ["tdd".to_owned()].into_iter().collect();
    state.ui_for(session).model.refresh_skills(&usable);
}

pub fn stress_text() -> String {
    format!("{ROMANIAN}\n{CJK}\n{EMOJI}\n{NO_SPACES}")
}

fn event(seq: u64, topic: Topic, kind: &str, payload: serde_json::Value) -> PortEvent {
    PortEvent::Daemon(Event {
        seq: EventSeq(seq),
        at_ms: 1_760_000_300_000 + seq as i64,
        topic,
        kind: kind.to_owned(),
        payload,
    })
}

pub struct Feed {
    seq: u64,
    session: SessionId,
    out: Vec<PortEvent>,
}

impl Feed {
    pub fn new(session: SessionId, first_seq: u64) -> Self {
        Feed {
            seq: first_seq,
            session,
            out: Vec::new(),
        }
    }

    pub fn agent(&mut self, ev: &AgentEvent) -> &mut Self {
        self.seq += 1;
        let topic = Topic::session(self.session);
        self.out.push(event(
            self.seq,
            topic,
            ev.store_kind(),
            serde_json::to_value(ev).unwrap_or_default(),
        ));
        self
    }

    pub fn raw(&mut self, kind: &str, payload: serde_json::Value) -> &mut Self {
        self.seq += 1;
        let topic = Topic::session(self.session);
        self.out.push(event(self.seq, topic, kind, payload));
        self
    }

    pub fn engine(&mut self, ev: &EngineEvent) -> &mut Self {
        self.seq += 1;
        let topic = Topic::session(self.session);
        self.out.push(event(
            self.seq,
            topic,
            ev.store_kind(),
            serde_json::to_value(ev).unwrap_or_default(),
        ));
        self
    }

    pub fn start(
        &mut self,
        n: u32,
        mode: AgentMode,
        model: Option<&str>,
        prompt: &str,
    ) -> &mut Self {
        self.agent(&AgentEvent::TurnStarted {
            turn: TurnId(i64::from(n)),
            n,
            mode,
            engine: EngineKind::Claude,
            model: model.and_then(|m| ModelId::try_from(m.to_owned()).ok()),
            effort: None,
            prompt: prompt.to_owned(),
            attachments: Vec::new(),
            approves_plan: None,
            agent: None,
        })
    }

    pub fn tool(&mut self, id: &str, name: &str, input: &str, error: Option<&str>) -> &mut Self {
        self.engine(&EngineEvent::ToolCallStarted {
            id: id.to_owned(),
            name: name.to_owned(),
            input_summary: ToolSummary::truncate(input),
        });
        self.engine(&EngineEvent::ToolCallEnded {
            id: id.to_owned(),
            is_error: error.is_some(),
            output_summary: error.map(ToolSummary::truncate),
        })
    }

    pub fn text(&mut self, text: &str) -> &mut Self {
        self.engine(&EngineEvent::TextFinal {
            text: text.to_owned(),
        })
    }

    pub fn end(&mut self, n: u32, end: TurnEnd) -> &mut Self {
        self.agent(&AgentEvent::TurnEnded {
            turn: TurnId(i64::from(n)),
            end,
            usage: TokenUsage {
                input_tokens: Some(18_200),
                output_tokens: Some(1_340),
                cache_read_tokens: None,
                cache_write_tokens: None,
                cost_usd_micros: Some(52_000),
            },
        })
    }

    pub fn after(&mut self, ms: u64) -> &mut Self {
        self.seq += ms;
        self
    }

    pub fn apply(self, state: &mut AgentState) {
        for ev in &self.out {
            state.apply(ev);
        }
    }
}

const CODE_REPLY: &str = "I added the paged query and wired the page number into the URL.

## What changed

- `getPosts()` now takes `{ page, perPage }` and returns `{ posts, total }`
- The list route reads `?page=` and clamps it to the last page
- A **Pager** component renders the numbered links

```ts
export async function getPosts({ page = 1, perPage = 10 }: Paging) {
  const all = await loadAll();
  const start = (Math.max(page, 1) - 1) * perPage;
  return { posts: all.slice(start, start + perPage), total: all.length };
}
```

```rust
fn clamp_page(page: usize, total: usize, per_page: usize) -> usize {
    let last = total.div_ceil(per_page).max(1);
    page.clamp(1, last)
}
```

| Case | Result |
| --- | --- |
| `?page=0` | page 1 |
| `?page=999` | last page |

> Tests for both helpers are in `src/lib/posts.test.ts`.

See https://example.com/docs/pagination/with/a/very/long/link/that/does/not/break/anywhere/at/all for the design notes.";

pub fn rich_transcript(state: &mut AgentState) {
    let mut feed = Feed::new(SessionId(1), 100);
    feed.start(
        2,
        AgentMode::Build,
        Some("opus"),
        "Build it. Keep the URL shareable and add tests for the clamp.",
    );
    feed.engine(&EngineEvent::ThinkingFinal {
        text: "The page param must clamp to the last page, and page 0 should read as 1.".to_owned(),
    });
    feed.tool("t2", "Read", "src/lib/posts.ts", None);
    feed.tool(
        "t3",
        "Grep",
        "pattern: getPosts  path: src  glob: **/*.{ts,tsx}",
        None,
    );
    feed.tool(
        "t4",
        "Edit",
        &format!("{LONG_PATH} (3 hunks, +41 -7)"),
        None,
    );
    feed.tool(
        "t5",
        "Bash",
        "npm run test -- --run src/lib/posts.test.ts src/components/Pager.test.tsx",
        Some("exit 1: 2 tests failed, see output above"),
    );
    feed.text(CODE_REPLY);
    feed.end(2, TurnEnd::Completed { exit_code: Some(0) });
    feed.start(
        3,
        AgentMode::Build,
        Some("opus"),
        "Now run the whole suite and fix whatever fails.",
    );
    feed.tool("t6", "Bash", "npm test", None);
    feed.text("Running the suite now. Two tests in the pager still fail on the empty list.");
    feed.engine(&EngineEvent::Error {
        kind: EngineErrorKind::RateLimited,
        message:
            "Rate limit reached. Try again in 4 minutes, or switch the engine in the composer."
                .to_owned(),
        recoverable: false,
    });
    feed.end(
        3,
        TurnEnd::Failed {
            kind: EngineErrorKind::RateLimited,
        },
    );
    feed.apply(state);
}

pub fn head_transcript(state: &mut AgentState, session: SessionId) {
    state.ui_for(session).transcript_load = TranscriptLoad::Loaded;
    let mut feed = Feed::new(session, 400);
    feed.start(
        1,
        AgentMode::Build,
        None,
        "Add a paged query for posts and read ?page= in the list route. Own worktree, do not touch the Pager.",
    );
    feed.engine(&EngineEvent::ThinkingFinal {
        text: "Clamp the page to the last page, and read page 0 as 1.".to_owned(),
    });
    feed.tool("h1", "Read", "src/lib/posts.ts", None);
    feed.tool("h2", "Grep", "pattern: getPosts  path: src", None);
    feed.tool("h3", "Edit", "src/lib/posts.ts (2 hunks, +31 -4)", None);
    feed.text(
        "The query now takes a page number and returns ten posts. Next I am wiring `?page=` into the list route.",
    );
    feed.tool("h4", "Edit", "src/app/blog/page.tsx (1 hunk, +7 -2)", None);
    feed.apply(state);
    for model in state.heads.values_mut() {
        if let Some(head) = model.rows_mut().find(|head| head.row.session == session) {
            head.row.now = Some("editing src/lib/posts.ts".to_owned());
        }
    }
}

pub fn lead_chat(state: &mut AgentState) {
    let lead = SessionId(1);
    state.ui_for(lead).model = crate::transcript::TranscriptModel::default();
    let mut feed = Feed::new(lead, 1000);
    feed.start(
        1,
        AgentMode::Build,
        Some("opus"),
        "Add pagination to the blog list, 10 posts per page, with tests.",
    );
    feed.tool(
        "e1",
        "mcp__forge__codegraph_search",
        "getPosts callers",
        None,
    );
    feed.after(1_500);
    feed.tool("e2", "Read", "src/lib/posts.ts", None);
    feed.after(1_500);
    feed.tool("e3", "Read", "src/app/blog/page.tsx", None);
    feed.after(500);
    feed.text(
        "The list comes from getPosts() in `src/lib/posts.ts`. I split the work into three parts. Two heads start now; the reviewer starts after they merge.",
    );
    feed.tool(
        "d1",
        "mcp__forge__subagent_create",
        r#"{"role":"worker","task":"Paged query and ?page= param"}"#,
        None,
    );
    feed.after(1_000);
    feed.tool(
        "d2",
        "mcp__forge__subagent_create",
        r#"{"role":"tester","task":"Pager component and tests"}"#,
        None,
    );
    feed.apply(state);
    let ui = state.ui_for(lead);
    ui.running_since_ms = Some(forge_core::now_ms().max(0) as u64 - 4 * 60_000);
    ui.input_tokens = 78_000;
    ui.output_tokens = 4_000;
}

pub fn context(state: &mut AgentState) {
    use crate::composer::context::{Reading, ReadingTurn};

    state.ui_for(SessionId(1)).context.set_reading(Reading {
        window: Some(200_000),
        used: Some(52_000),
        turns: [44_600, 48_300, 52_000]
            .map(|size| ReadingTurn {
                context: Some(size),
            })
            .to_vec(),
        compact_at_pct: 70,
        compact_pending: false,
    });
}

pub fn expand_delegations(state: &mut AgentState) {
    for block in state.ui_for(SessionId(1)).model.blocks_mut() {
        if let crate::transcript::Block::ToolGroup { group, .. } = block
            && group.is_delegation()
        {
            group.expanded = true;
        }
    }
}

pub fn question_sample(state: &mut AgentState) {
    state.apply(&event(
        310,
        Topic::session(SessionId(1)),
        forge_core::question::QUESTION_ASKED,
        serde_json::json!({
            "session": SessionId(1),
            "question": {
                "id": 1,
                "asker": "Lead",
                "text": "How many posts per page? (sample data)",
                "options": [
                    {"label": "10 everywhere (recommended)", "hint": "Blog, tags and search all use 10"},
                    {"label": "10 on /blog only", "hint": "Other lists stay as they are"},
                    {"label": "Let me set it per list", "hint": "The lead asks again for each list"}
                ],
                "free_text": true
            }
        }),
    ));
}

pub const GOAL_SAMPLE: &str = "Every test in the pagination module passes on a clean checkout, the page number survives a reload, and the README documents the new query parameter";

pub fn goal_sample(state: &mut AgentState, paused: Option<&str>) {
    rich_transcript(state);
    let mut feed = Feed::new(SessionId(1), 200);
    feed.start(
        4,
        AgentMode::Build,
        Some("opus"),
        &forge_core::goal::check_prompt(GOAL_SAMPLE),
    );
    feed.text("Two tests in the pager still fail on the empty list, so the goal is not met yet.");
    feed.end(4, TurnEnd::Completed { exit_code: Some(0) });
    feed.apply(state);
    let mut goal = forge_core::goal::Goal {
        text: GOAL_SAMPLE.to_owned(),
        state: forge_core::goal::GoalState::Running,
        checks: 3,
        reason: None,
    };
    let kind = match paused {
        Some(reason) => {
            goal.pause(reason);
            forge_core::goal::GOAL_PAUSED
        }
        None => forge_core::goal::GOAL_CHECKED,
    };
    state.apply(&event(
        300,
        Topic::session(SessionId(1)),
        kind,
        serde_json::json!({ "session": SessionId(1), "goal": goal }),
    ));
}

pub fn stress_transcript(state: &mut AgentState) {
    let mut feed = Feed::new(SessionId(1), 100);
    feed.start(2, AgentMode::Build, Some(LONG_MODEL), &stress_text());
    feed.tool("s1", "Read", LONG_PATH, None);
    feed.tool("s2", "Bash", &format!("echo {NO_SPACES}"), Some(NO_SPACES));
    feed.text(&format!(
        "{}\n\n`{NO_SPACES}`\n\n```\n{NO_SPACES}\n{BOXES}\n```\n\n- {CJK}\n- {ROMANIAN}\n- {EMOJI}",
        stress_text()
    ));
    feed.end(2, TurnEnd::Completed { exit_code: Some(0) });
    feed.apply(state);
}

pub fn row(id: i64, title: &str, status: SessionStatus, hours: u64) -> SessionRow {
    let now = forge_core::now_ms().max(0) as u64;
    SessionRow {
        session: Session {
            id: SessionId(id),
            project: ProjectId(1),
            title: title.to_owned(),
            created_at_ms: now.saturating_sub(40 * 86_400_000) as i64,
        },
        status,
        last_active_ms: now.saturating_sub(hours * 3_600_000 + 60_000) as i64,
        checkpoint: None,
        settings: SessionSettings::default(),
    }
}

pub fn many_sessions(state: &mut AgentState, count: i64) {
    let titles = [
        "Blog pagination",
        "Fix the flaky checkout test",
        "Migrate the build to Vite",
        "Dark mode for the dashboard",
        "Why does the pager show page 0?",
        "Upgrade dependencies",
        "Sitemap and robots.txt",
    ];
    let mut rows = state.sessions.clone();
    for n in 0..count {
        let title = format!("{} {}", titles[(n as usize) % titles.len()], n + 1);
        let status = match n % 9 {
            0 => SessionStatus::Running,
            4 => SessionStatus::PlanWaiting,
            _ => SessionStatus::Idle,
        };
        rows.push(row(100 + n, &title, status, (n as u64) * 7 + 3));
    }
    state.sessions = rows;
}

pub fn stress_sessions(state: &mut AgentState) {
    let titles = [LONG_TITLE, NO_SPACES, ROMANIAN, CJK, EMOJI, "", "   ", "a"];
    let mut rows = state.sessions.clone();
    for (n, title) in titles.iter().enumerate() {
        let status = if n % 3 == 0 {
            SessionStatus::Running
        } else {
            SessionStatus::Idle
        };
        rows.push(row(200 + n as i64, title, status, n as u64 + 1));
    }
    state.sessions = rows;
}

fn long_ts() -> String {
    let mut text = String::from(
        "import { loadAll } from './store';\n\nexport interface Paging {\n  page?: number;\n  perPage?: number;\n}\n\n",
    );
    for n in 1..=160 {
        let _ = write!(
            text,
            "export function helper{n}(input: string, count = {n}): string {{\n  const padded = input.padEnd(count, '-');\n  // Line {n}: the value is clamped before it is used as an offset into the list of posts.\n  return padded.slice(0, count) + '{n}';\n}}\n\n"
        );
    }
    text.push_str(&format!("export const longest = '{}';\n", "x".repeat(260)));
    text
}

fn long_rs() -> String {
    let mut text = String::from("//! Sample module.\n\nuse std::collections::HashMap;\n\n");
    for n in 1..=120 {
        let _ = write!(
            text,
            "pub fn step_{n}(map: &mut HashMap<String, usize>, key: &str) -> usize {{\n    let entry = map.entry(key.to_owned()).or_insert({n});\n    *entry += {n};\n    *entry\n}}\n\n"
        );
    }
    text
}

pub fn write_project(root: &Path) {
    let files: Vec<(String, String)> = {
        let mut files = vec![
            ("README.md".to_owned(), "# acmeweb-v2\n\nA sample project for screenshots.\n".to_owned()),
            ("package.json".to_owned(), "{\n  \"name\": \"acmeweb-v2\",\n  \"scripts\": { \"test\": \"vitest\" }\n}\n".to_owned()),
            ("src/lib/posts.ts".to_owned(), long_ts()),
            ("src/main.rs".to_owned(), long_rs()),
            (
                "src/components/Pager.tsx".to_owned(),
                "export function Pager({ page, last }: { page: number; last: number }) {\n  return <nav>{page} / {last}</nav>;\n}\n".to_owned(),
            ),
            (
                "src/日本語のファイル.ts".to_owned(),
                "export const title = '日本語';\n".to_owned(),
            ),
            (
                "src/Știri-țară.md".to_owned(),
                format!("# {ROMANIAN}\n"),
            ),
            (
                format!(
                    "src/{}.ts",
                    "a-very-long-file-name-that-keeps-going-for-the-tab-bar-and-the-explorer"
                ),
                "export {};\n".to_owned(),
            ),
        ];
        for n in 1..=24 {
            files.push((
                format!("src/components/Item{n:02}.tsx"),
                format!("export const Item{n:02} = () => <li>{n}</li>;\n"),
            ));
        }
        files
    };
    for (name, body) in files {
        let path = root.join(&name);
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::write(path, body);
    }
}

fn card(
    session: i64,
    title: &str,
    column: forge_core::ipc_m8::Column,
) -> forge_core::views_m8::CardRow {
    forge_core::views_m8::CardRow {
        session: SessionId(session),
        project: ProjectId(1),
        title: title.to_owned(),
        column,
        rank: session * 1_024,
        agent: "Sonnet".to_owned(),
        worktree: None,
        heads: (0, 0),
        meta: "build · 2 turns".to_owned(),
        tokens: 19_400,
        ask: None,
        claim: None,
        checks: None,
        days_left: None,
        brief: false,
        steps: (0, 0),
        next: None,
        result: None,
    }
}

const BRIEF: &str = "Add a login page for /admin. One admin account, password kept in the Vault. \
Slow down repeated wrong tries. Do not touch the public pages.";
const NOTE: &str = "Work is on branch admin-login. The form posts to src/admin/login.ts. \
Run the login tests before you finish.";

fn steps() -> Vec<forge_core::ledger::Step> {
    [
        "done: Login page and form",
        "done: Check the password against the Vault",
        "now: Rate limit on /admin/login",
        "Tests for wrong password and lockout",
    ]
    .iter()
    .map(|line| forge_core::ledger::Step::parse(line))
    .collect()
}

fn detail(card: forge_core::views_m8::CardRow) -> forge_core::surface::ReadOutcome {
    use forge_core::views_m8::{CardDetail, TreeNode};
    let session = card.session.0;
    let detail = CardDetail {
        card,
        tree: vec![
            TreeNode {
                depth: 0,
                label: format!("lead #{session}"),
                phase: "running".to_owned(),
            },
            TreeNode {
                depth: 1,
                label: "head 1, build".to_owned(),
                phase: "idle".to_owned(),
            },
        ],
        timeline: Vec::new(),
        log: Vec::new(),
        brief: Some(BRIEF.to_owned()),
        steps: steps(),
        note: NOTE.to_owned(),
        updated_ms: Some(forge_core::now_ms() - 240_000),
    };
    forge_core::surface::ReadOutcome {
        text: String::new(),
        data: serde_json::to_value(&detail).unwrap_or_default(),
        rev: 1,
        more: None,
    }
}

fn admin_login() -> forge_core::views_m8::CardRow {
    let mut needs = card(30, "Admin login flow", forge_core::ipc_m8::Column::NeedsYou);
    needs.heads = (0, 1);
    needs.brief = true;
    needs.steps = (2, 4);
    needs.next = Some("rate limit on /admin/login".to_owned());
    needs.ask = Some(forge_core::views_m8::Ask {
        approval: forge_core::surface::approval::ApprovalId(9),
        what: "Lock the account after 5 tries, or just slow it down?".to_owned(),
    });
    needs
}

pub fn planner_card() -> forge_core::surface::ReadOutcome {
    detail(admin_login())
}

pub fn planner_done_card() -> forge_core::surface::ReadOutcome {
    let mut done = card(50, "Hero redesign", forge_core::ipc_m8::Column::Done);
    done.days_left = Some(2);
    done.result = Some("New hero on all three landing pages".to_owned());
    detail(done)
}

pub fn planner_cards(stress: bool) -> forge_core::surface::ReadOutcome {
    use forge_core::ipc_m8::Column;
    use forge_core::views_m8::{CardsPage, Claim};
    let mut cards = Vec::new();
    for (session, title) in [
        (10, "Dark mode switch"),
        (11, "Sitemap for the blog"),
        (12, "Try the new hero copy"),
        (13, "Check the mobile menu"),
        (14, "Rename the settings page"),
        (15, "Update the privacy page"),
        (16, "Shorten the sign-up form"),
    ] {
        let mut queued = card(session, title, Column::Queued);
        queued.brief = true;
        cards.push(queued);
    }
    let mut running = card(20, "Blog pagination", Column::Running);
    running.agent = "Opus".to_owned();
    running.heads = (1, 2);
    running.tokens = 41_000;
    running.steps = (1, 3);
    running.next = Some("previous and next links".to_owned());
    cards.push(running);
    let mut vite = card(21, "Migrate the build to Vite", Column::Running);
    vite.steps = (3, 5);
    vite.next = Some("fix the two failing tests".to_owned());
    cards.push(vite);
    cards.push(admin_login());
    let mut review = card(40, "Contact form validation", Column::Review);
    review.steps = (4, 4);
    review.claim = Some(Claim {
        at_ms: 2_000,
        by: "session #40".to_owned(),
    });
    review.checks = Some(forge_core::views_m8::ChecksLine {
        run: forge_core::ipc_m8::RunId(1),
        passed: 9,
        failed: 0,
        total: 9,
        finished_ms: Some(3_000),
    });
    cards.push(review);
    for (session, title, agent, result, days) in [
        (
            50,
            "Hero redesign",
            "Sonnet",
            "New hero on all three landing pages",
            2,
        ),
        (
            51,
            "Fix the footer links",
            "Codex",
            "Four dead links replaced",
            5,
        ),
    ] {
        let mut done = card(session, title, Column::Done);
        done.agent = agent.to_owned();
        done.result = Some(result.to_owned());
        done.days_left = Some(days);
        cards.push(done);
    }
    if stress {
        let mut long = card(60, LONG_TITLE, Column::Running);
        long.agent = LONG_MODEL.to_owned();
        long.steps = (1, 12);
        long.next = Some(NO_SPACES.to_owned());
        cards.push(long);
        cards.push(card(61, NO_SPACES, Column::Queued));
        cards.push(card(62, CJK, Column::Review));
        cards.push(card(63, ROMANIAN, Column::Done));
    }
    let page = CardsPage {
        cards,
        hidden_done: 0,
        cursor: None,
    };
    forge_core::surface::ReadOutcome {
        text: String::new(),
        data: serde_json::to_value(&page).unwrap_or_default(),
        rev: 1,
        more: None,
    }
}

pub fn tall_draft() -> String {
    (1..=14)
        .map(|n| format!("LINE {n:02} of a draft that is longer than the input is tall"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Lesson rows and changes as the `brain/B` board draws them.
pub mod brain {
    use forge_core::brain::{
        Author, BrainScope, Change, ChangeKind, Lesson, LessonId, LessonKind, LessonSource,
        LessonState, LessonWhen, WaitReason,
    };
    use forge_core::ipc_brain::{
        BrainCounts, BrainPage, GIVEN_KIND, GivenEvent, LEARNED_KIND, LearnedEvent, LessonCard,
        LessonView, WeekTotals,
    };
    use forge_core::{ProjectId, SessionId};

    use super::{AgentState, Feed};
    use forge_core::agent::AgentMode;
    use forge_core::engine::{EngineEvent, TurnEnd};

    const HOUR: i64 = 3_600_000;
    const DAY: i64 = 24 * HOUR;
    pub const PROJECT: ProjectId = ProjectId(1);

    struct Sample {
        id: i64,
        kind: LessonKind,
        state: LessonState,
        text: &'static str,
        why: &'static str,
        helped: u32,
        reported: u32,
        given: u32,
        new: bool,
    }

    fn view(scope: BrainScope, sample: &Sample) -> LessonView {
        let now = forge_core::now_ms();
        LessonView {
            lesson: Lesson {
                id: LessonId(sample.id),
                scope,
                kind: sample.kind,
                text: sample.text.to_owned(),
                why: sample.why.to_owned(),
                when: LessonWhen::default(),
                source: LessonSource {
                    by: Author::Agent,
                    session: Some(SessionId(2)),
                    title: Some("Blog pagination".to_owned()),
                    turn: Some(3),
                    commit: None,
                },
                state: sample.state,
                waits: (sample.state == LessonState::Waiting).then_some(WaitReason::Suggestion),
                replaces: None,
                given: sample.given,
                helped: sample.helped,
                wrong: 0,
                seen: if sample.state == LessonState::Waiting {
                    11
                } else {
                    1
                },
                projects: vec![ProjectId(1), ProjectId(2), ProjectId(3)],
                created_ms: now - 3 * DAY,
                updated_ms: now - DAY,
                used_ms: now - HOUR,
            },
            session_title: Some("Blog pagination".to_owned()),
            reported: sample.reported,
            new: sample.new,
        }
    }

    fn lesson(
        id: i64,
        kind: LessonKind,
        text: &'static str,
        why: &'static str,
        helped: u32,
        of: u32,
    ) -> Sample {
        Sample {
            id,
            kind,
            state: LessonState::Active,
            text,
            why,
            helped,
            reported: of,
            given: of,
            new: false,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn change(
        id: i64,
        lesson: i64,
        scope: BrainScope,
        kind: ChangeKind,
        text: &str,
        detail: Option<&str>,
        title: Option<&str>,
        ago: i64,
    ) -> Change {
        Change {
            id,
            lesson: LessonId(lesson),
            scope,
            kind,
            text: text.to_owned(),
            detail: detail.map(str::to_owned),
            by: Author::Agent,
            session: None,
            title: title.map(str::to_owned),
            at_ms: forge_core::now_ms() - ago,
        }
    }

    fn counts() -> BrainCounts {
        BrainCounts {
            project: 7,
            forge: 5,
            project_waiting: 0,
            forge_waiting: 0,
        }
    }

    pub fn project_page() -> BrainPage {
        let scope = BrainScope::Project(PROJECT);
        let mut newest = lesson(
            4,
            LessonKind::Trap,
            "Blog dates are kept in UTC, show them in local time.",
            "Posts showed up one day early.",
            0,
            0,
        );
        newest.new = true;
        let mut asleep = lesson(
            7,
            LessonKind::Trap,
            "Pin the old image package.",
            "The new one dropped the resize call.",
            1,
            1,
        );
        asleep.state = LessonState::Asleep;
        let samples = [
            lesson(
                1,
                LessonKind::Start,
                "Seed the database before the login tests.",
                "Otherwise they fail with \u{201c}no such user\u{201d}.",
                9,
                9,
            ),
            lesson(
                2,
                LessonKind::Start,
                "The dev server needs port 4000. Port 3000 is taken by the admin.",
                "Two agents started it on the wrong one.",
                4,
                4,
            ),
            lesson(
                3,
                LessonKind::Trap,
                "Do not edit src/generated, the build writes it again.",
                "A change was lost this way in Blog pagination.",
                6,
                6,
            ),
            newest,
            lesson(
                5,
                LessonKind::Preference,
                "Use the Button that exists, do not make a new one.",
                "You sent it back twice.",
                7,
                8,
            ),
            lesson(
                6,
                LessonKind::Preference,
                "Short commit messages, no list of files.",
                "You changed three of them by hand.",
                12,
                12,
            ),
            asleep,
        ];
        BrainPage {
            scope,
            learning: true,
            forge_learning: true,
            lessons: samples.iter().map(|s| view(scope, s)).collect(),
            changes: vec![
                change(
                    5,
                    4,
                    scope,
                    ChangeKind::Learned,
                    "Blog dates are kept in UTC, show them in local time.",
                    None,
                    Some("Blog pagination"),
                    HOUR,
                ),
                change(
                    4,
                    1,
                    scope,
                    ChangeKind::Helped,
                    "Seed the database before the login tests.",
                    None,
                    Some("Admin login flow"),
                    2 * HOUR,
                ),
                change(
                    3,
                    2,
                    scope,
                    ChangeKind::Corrected,
                    "The dev server needs port 4000.",
                    Some("port 4001"),
                    Some("Vite move"),
                    DAY,
                ),
                change(
                    2,
                    9,
                    scope,
                    ChangeKind::Dropped,
                    "clear the cache first",
                    Some("wrong twice"),
                    None,
                    3 * DAY,
                ),
                change(
                    1,
                    7,
                    scope,
                    ChangeKind::Asleep,
                    "pin the old image package",
                    None,
                    None,
                    5 * DAY,
                ),
            ],
            week: WeekTotals {
                given: 41,
                helped: 38,
            },
            counts: counts(),
        }
    }

    /// All of Forge with two suggestions waiting on top.
    pub fn forge_page() -> BrainPage {
        let scope = BrainScope::Forge;
        let mut tests = lesson(
            21,
            LessonKind::Strength,
            "Tests go to Codex, screens go to Claude",
            "",
            0,
            0,
        );
        tests.state = LessonState::Waiting;
        let mut picture = lesson(
            22,
            LessonKind::Preference,
            "Show me a picture before you change a screen",
            "",
            0,
            0,
        );
        picture.state = LessonState::Waiting;
        let mut samples = [
            tests,
            picture,
            lesson(
                23,
                LessonKind::Preference,
                "Plain words, short answers",
                "You wrote this",
                0,
                0,
            ),
            lesson(
                24,
                LessonKind::Preference,
                "Never open a window while I work",
                "Kept 6 days ago",
                20,
                21,
            ),
            lesson(
                25,
                LessonKind::Strength,
                "Give long searches to a cheaper model",
                "Seen in 9 tasks, 4 projects",
                0,
                0,
            ),
            lesson(
                26,
                LessonKind::Idea,
                "Open the changed file from the chat with one click",
                "Noted by an agent in Planner work",
                0,
                0,
            ),
            lesson(
                27,
                LessonKind::Idea,
                "A quieter sound when an agent is done",
                "You said it in a chat",
                0,
                0,
            ),
        ];
        samples[2].given = 48;
        samples[4].given = 17;
        let mut lessons: Vec<LessonView> = samples.iter().map(|s| view(scope, s)).collect();
        // One suggestion says why and takes the place of a kept line, so Keep shows both.
        lessons[0].lesson.why = "Codex wrote the last eight test files with no rework.".to_owned();
        lessons[0].lesson.replaces = Some(LessonId(25));
        BrainPage {
            scope,
            learning: true,
            forge_learning: true,
            lessons,
            changes: vec![change(
                8,
                24,
                scope,
                ChangeKind::Kept,
                "Never open a window while I work",
                None,
                None,
                6 * DAY,
            )],
            week: WeekTotals {
                given: 86,
                helped: 1,
            },
            counts: BrainCounts {
                forge_waiting: 2,
                ..counts()
            },
        }
    }

    /// A long list with texts at the longest the brain keeps.
    pub fn long_page() -> BrainPage {
        let mut page = project_page();
        const LONG_TEXT: &str = "Run the database migrations against a fresh copy before the end to end tests, then seed the admin user, or the login tests fail in a way that looks like a wrong password every time.";
        const LONG_WHY: &str = "Three agents spent most of a turn on this: the error says wrong password, the real cause is that the table is one column behind, and the seed script skips users when it cannot write the new column at all.";
        let scope = page.scope;
        let long = lesson(40, LessonKind::Start, LONG_TEXT, LONG_WHY, 123, 140);
        page.lessons.insert(0, view(scope, &long));
        let unbroken = lesson(
            41,
            LessonKind::Trap,
            "src/generated/api/clients/administration/authentication/session-refresh-token-rotation.generated.ts is written again by every build.",
            "",
            0,
            0,
        );
        page.lessons.insert(3, view(scope, &unbroken));
        page.learning = true;
        page.forge_learning = false;
        page
    }

    pub fn empty_page() -> BrainPage {
        BrainPage {
            scope: BrainScope::Project(PROJECT),
            learning: true,
            forge_learning: true,
            lessons: Vec::new(),
            changes: Vec::new(),
            week: WeekTotals::default(),
            counts: BrainCounts {
                project: 0,
                ..counts()
            },
        }
    }

    fn card(id: i64, text: &str) -> LessonCard {
        LessonCard {
            id: LessonId(id),
            scope: BrainScope::Project(PROJECT),
            kind: LessonKind::Start,
            text: text.to_owned(),
        }
    }

    const WAITING_WHY: &str = "The error told a stranger which addresses have an account.";

    /// What the brain answers later about the waiting row of [`chat`]: it takes the place
    /// of an older lesson.
    pub fn chat_answered() -> [LessonView; 2] {
        let scope = BrainScope::Project(PROJECT);
        let held = |id, state, text| {
            let sample = Sample {
                state,
                ..lesson(id, LessonKind::Start, text, WAITING_WHY, 0, 0)
            };
            view(scope, &sample)
        };
        let mut waiting = held(
            9,
            LessonState::Waiting,
            "Login errors must not say whether the address exists",
        );
        waiting.lesson.replaces = Some(LessonId(10));
        let old = held(
            10,
            LessonState::Active,
            "Say which part of the login was wrong",
        );
        [waiting, old]
    }

    /// The chat of the `brain/Chat` board, with one lesson kept at once and one waiting.
    pub fn chat(state: &mut AgentState) {
        let session = SessionId(1);
        state.ui_for(session).model = crate::transcript::TranscriptModel::default();
        let mut feed = Feed::new(session, 4000);
        feed.start(
            1,
            AgentMode::Build,
            Some("opus"),
            "Slow down repeated wrong passwords, with tests.",
        );
        feed.raw(
            GIVEN_KIND,
            serde_json::to_value(GivenEvent {
                session,
                turn: 1,
                lessons: vec![
                    card(1, "Seed the database before the login tests"),
                    card(6, "Short commit messages, no list of files"),
                ],
            })
            .unwrap_or_default(),
        );
        feed.engine(&EngineEvent::TextFinal {
            text: "I added the limit in `src/admin/login.ts`. My first test run failed, because all tests came from the same address and blocked each other. They use a new address now.\n\nWrong passwords now get slower after five tries.".to_owned(),
        });
        for (id, text, waiting) in [
            (
                8,
                "The rate limit counts per address, so tests must use a new address each time",
                false,
            ),
            (
                9,
                "Login errors must not say whether the address exists",
                true,
            ),
        ] {
            feed.raw(
                LEARNED_KIND,
                serde_json::to_value(LearnedEvent {
                    session,
                    turn: 1,
                    lesson: card(id, text),
                    why: if waiting { WAITING_WHY } else { "" }.to_owned(),
                    waiting,
                })
                .unwrap_or_default(),
            );
        }
        feed.end(1, TurnEnd::Completed { exit_code: Some(0) });
        feed.apply(state);
    }
}
