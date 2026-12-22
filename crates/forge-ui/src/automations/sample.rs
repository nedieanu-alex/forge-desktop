use forge_auto::form::Doc;
use forge_auto::{ValidateCtx, plain, validate};
use forge_core::ipc_m8::VaultName;
use forge_core::ipc_seo::SiteId;
use forge_core::ipc_workflow::{
    GateView, LogPage, Phase, RunNo, RunState, RunStepRow, RunSummary, RunView, ServerTouch,
    StepId, StepKind, StepRow, StepState, Touches, TriggerKind, WaitingGate, WfBy, WfState,
    WorkflowRow, WorkflowSlug, WorkflowView,
};
use forge_core::surface::Class;
use forge_core::{ProjectId, SessionId, now_ms};

pub const PROJECT: ProjectId = ProjectId(1);
pub const SITE: SiteId = SiteId(3);
pub const PROJECT_NAME: &str = "acmeweb-v2";
pub const SITE_NAME: &str = "acmeweb.example";
pub const UPDATE: &str = "update-packages";
pub const RELEASE: &str = "release";
pub const DRAFT: &str = "rollback-5xx";
pub const GATE_STEP: &str = "approve";
const MINUTE: i64 = 60_000;
const HOUR: i64 = 60 * MINUTE;
const DAY: i64 = 24 * HOUR;

pub fn slug(text: &str) -> WorkflowSlug {
    WorkflowSlug::try_from(text).unwrap_or_else(|err| unreachable!("{err}"))
}

fn step_id(text: &str) -> StepId {
    StepId::try_from(text).unwrap_or_else(|err| unreachable!("{err}"))
}

fn touches(code: bool, seo: bool, server: bool) -> Touches {
    Touches {
        projects: if code { vec![PROJECT] } else { Vec::new() },
        sites: if seo { vec![SITE] } else { Vec::new() },
        servers: if server {
            vec![ServerTouch {
                name: "vps-1".to_owned(),
                ssh: Some("deploy@vps-1".to_owned()),
                url: Some("https://acmeweb.example".to_owned()),
            }]
        } else {
            Vec::new()
        },
        vault: if server {
            VaultName::try_from("vps-deploy-key").into_iter().collect()
        } else {
            Vec::new()
        },
    }
}

fn summary(n: u32, state: RunState, ago: i64, took: i64, at: Option<&str>) -> RunSummary {
    let started = now_ms() - ago;
    RunSummary {
        n: RunNo(n),
        state,
        trigger: TriggerKind::Manual,
        by: WfBy::You,
        started_ms: started,
        finished_ms: state.is_finished().then_some(started + took),
        at_step: at.map(step_id),
    }
}

#[allow(clippy::too_many_arguments)]
fn row(
    text: &str,
    name: &str,
    state: WfState,
    class: Class,
    triggers: &[TriggerKind],
    touch: Touches,
    by: WfBy,
    last: Option<RunSummary>,
) -> WorkflowRow {
    let (about, kinds, inputs) = read(text);
    let waiting = last
        .as_ref()
        .filter(|run| run.state == RunState::Waiting)
        .map(|run| WaitingGate {
            run: run.n,
            step: step_id(GATE_STEP),
            message: GATE_MESSAGE.to_owned(),
            since_ms: run.started_ms,
            notes: Some(step_id("review")),
        });
    WorkflowRow {
        about,
        kinds,
        problem: None,
        inputs,
        waiting,
        slug: slug(text),
        name: name.to_owned(),
        state,
        class,
        triggers: triggers.to_vec(),
        touches: touch,
        by,
        hash: format!("{:08x}", text.len() * 2_654_435),
        last_run: last,
        next_at: None,
    }
}

fn read(text: &str) -> (Vec<String>, Vec<StepKind>, Vec<(String, bool)>) {
    let ctx = ValidateCtx {
        own: PROJECT,
        projects: &[PROJECT],
        sites: &[SITE],
    };
    match validate(yaml_of(text), &slug(text), &ctx) {
        Ok(wf) => (
            plain::sentence(&wf, &|_| Some(SITE_NAME.to_owned())),
            wf.steps.iter().map(|step| step.kind()).collect(),
            wf.inputs
                .iter()
                .map(|input| (input.name.clone(), input.required))
                .collect(),
        ),
        Err(_) => (Vec::new(), Vec::new(), Vec::new()),
    }
}

pub fn yaml_of(text: &str) -> &'static str {
    match text {
        "release" => RELEASE_YAML,
        "update-packages" => UPDATE_YAML,
        "review-prs" => {
            "name: Review every change\ntriggers:\n  - git: {branch: main}\nsteps:\n  - id: review\n    name: Review what changed\n    agent: Review what changed on main and report problems.\n  - id: approve\n    name: Ask me\n    gate: Read the review.\n"
        }
        "nightly-deps" => {
            "name: Nightly dependency update\ntriggers:\n  - schedule: {at: \"03:00\"}\nsteps:\n  - id: update\n    name: Update the packages\n    agent: Update the packages.\n"
        }
        "rollback-5xx" => {
            "name: Roll back on 5xx spike\ntriggers:\n  - manual\nsteps:\n  - id: approve\n    name: Ask me\n    gate: Roll back the last release?\n  - id: revert\n    name: Roll back\n    run: [./rollback.sh]\n    class: external\n"
        }
        "weekly-audit" => {
            "name: Weekly site audit\ntriggers:\n  - schedule: {at: \"08:00\", days: [mon]}\ntouches:\n  sites: [3]\nsteps:\n  - id: audit\n    seo: {site: 3, max_errors: 1000000}\n  - id: fix\n    name: Fix with agent\n    agent: Fix what the audit found.\n  - id: approve\n    name: Ask me\n    gate: Look at the fixes.\n"
        }
        "rank-tracker" => {
            "name: Daily rank tracker\ntriggers:\n  - schedule: {at: \"07:00\"}\ntouches:\n  sites: [3]\nsteps:\n  - id: ranks\n    name: Check the rankings\n    agent: Check the rankings and note what moved.\n"
        }
        "meta-fixer" => {
            "name: Meta and schema fixer\ntriggers:\n  - seo: {site: 3, on: audit_finished, min_errors: 1}\ntouches:\n  sites: [3]\nsteps:\n  - id: fix\n    name: Fix meta and schema\n    agent: Fix the meta and schema problems.\n"
        }
        "blog-post" => {
            "name: Publish a blog post\ntriggers:\n  - manual\nsteps:\n  - id: write\n    name: Write the post\n    agent: Write the post.\n  - id: approve\n    name: Ask me\n    gate: Publish it?\n  - id: publish\n    name: Publish\n    run: [npm, run, publish]\n    class: external\n"
        }
        "fix-audit" => {
            "name: Fix what the audit finds\ntriggers:\n  - seo: {site: 3, on: audit_finished}\ntouches:\n  sites: [3]\nsteps:\n  - id: fix\n    name: Fix the findings\n    agent: Fix the findings.\n"
        }
        _ => "name: Sample\nsteps:\n  - id: run\n    run: [echo, sample]\n",
    }
}

pub fn rows() -> Vec<(ProjectId, WorkflowRow)> {
    use TriggerKind::{Git, Manual, Schedule, Seo};
    let on = WfState::On;
    let off = WfState::Off;
    let passed = |n, ago| Some(summary(n, RunState::Passed, ago, 4 * MINUTE, None));
    let mut rows = vec![
        row(
            UPDATE,
            "Update packages",
            on,
            Class::Write,
            &[Schedule],
            touches(true, false, false),
            WfBy::You,
            passed(27, 9 * HOUR),
        ),
        row(
            RELEASE,
            "Release to production",
            on,
            Class::External,
            &[Manual, Git],
            touches(true, true, true),
            WfBy::You,
            Some(summary(
                15,
                RunState::Waiting,
                6 * MINUTE,
                0,
                Some(GATE_STEP),
            )),
        ),
        row(
            "review-prs",
            "Review every change",
            on,
            Class::Write,
            &[Git],
            touches(true, false, false),
            WfBy::You,
            passed(31, HOUR),
        ),
        row(
            "nightly-deps",
            "Nightly dependency update",
            off,
            Class::Write,
            &[Schedule],
            touches(true, false, false),
            WfBy::You,
            None,
        ),
        row(
            DRAFT,
            "Roll back on 5xx spike",
            off,
            Class::External,
            &[Manual],
            touches(true, false, true),
            WfBy::Session(SessionId(42)),
            None,
        ),
        row(
            "weekly-audit",
            "Weekly site audit",
            on,
            Class::Write,
            &[Schedule],
            touches(false, true, false),
            WfBy::You,
            passed(9, 2 * DAY),
        ),
        row(
            "rank-tracker",
            "Daily rank tracker",
            on,
            Class::Write,
            &[Schedule],
            touches(false, true, false),
            WfBy::You,
            passed(40, 5 * HOUR),
        ),
        row(
            "meta-fixer",
            "Meta and schema fixer",
            off,
            Class::Write,
            &[Seo],
            touches(false, true, false),
            WfBy::You,
            None,
        ),
        row(
            "blog-post",
            "Publish a blog post",
            on,
            Class::External,
            &[Manual],
            touches(true, true, false),
            WfBy::You,
            passed(6, 3 * DAY),
        ),
        row(
            "fix-audit",
            "Fix what the audit finds",
            off,
            Class::Write,
            &[Seo],
            touches(true, true, false),
            WfBy::You,
            None,
        ),
    ];
    if let Some(audit) = rows
        .iter_mut()
        .find(|row| row.slug.as_str() == "weekly-audit")
    {
        audit.next_at = Some(now_ms() + 3 * DAY);
    }
    rows.into_iter().map(|row| (PROJECT, row)).collect()
}

fn step(
    id: &str,
    name: &str,
    kind: StepKind,
    class: Class,
    what: &str,
    details: &[(&str, &str)],
) -> StepRow {
    StepRow {
        id: step_id(id),
        name: name.to_owned(),
        kind,
        class,
        what: what.to_owned(),
        details: details
            .iter()
            .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
            .collect(),
    }
}

fn steps_of(doc: &Doc) -> Vec<StepRow> {
    doc.steps
        .iter()
        .map(|found| {
            let (kind, class) = kind_of(&found.body);
            step(
                &found.id,
                &super::look::step_title(found),
                kind,
                class,
                &found.what,
                &[],
            )
        })
        .collect()
}

fn kind_of(body: &forge_auto::form::BodyDoc) -> (StepKind, Class) {
    use forge_auto::form::BodyDoc;
    match body {
        BodyDoc::Script { .. } => (StepKind::Script, Class::Write),
        BodyDoc::Do { .. } => (StepKind::Do, Class::Write),
        BodyDoc::Agent { .. } => (StepKind::Agent, Class::Write),
        BodyDoc::Gate { .. } => (StepKind::Gate, Class::Read),
        BodyDoc::Merge { .. }
        | BodyDoc::Tag { .. }
        | BodyDoc::Push { .. }
        | BodyDoc::Branch { .. }
        | BodyDoc::Back => (StepKind::Git, Class::Write),
        BodyDoc::Deploy { .. } => (StepKind::Deploy, Class::External),
        BodyDoc::Browser { .. } => (StepKind::Browser, Class::Read),
        BodyDoc::Seo { .. } => (StepKind::Seo, Class::Write),
    }
}

pub fn view(text: &str) -> Option<WorkflowView> {
    let (_, found) = rows()
        .into_iter()
        .find(|(_, row)| row.slug.as_str() == text)?;
    let yaml = yaml_of(text).to_owned();
    let doc = Doc::read(&yaml).map(|(doc, _)| doc).unwrap_or_default();
    let steps = steps_of(&doc);
    let rollback = doc.rollback.as_ref().map(|rollback| {
        let inner = Doc {
            steps: rollback.steps.clone(),
            ..Doc::default()
        };
        (step_id(&rollback.after), steps_of(&inner))
    });
    let inputs = found.inputs.clone();
    Some(WorkflowView {
        row: found,
        steps,
        rollback,
        inputs,
        problems: Vec::new(),
        warnings: Vec::new(),
        yaml,
    })
}

pub fn runs(text: &str) -> Vec<RunSummary> {
    if text == UPDATE {
        return vec![
            summary(27, RunState::Passed, 9 * HOUR, 4 * MINUTE, None),
            summary(26, RunState::Passed, 33 * HOUR, 3 * MINUTE, None),
            summary(25, RunState::Failed, 57 * HOUR, 2 * MINUTE, Some("tests")),
            summary(24, RunState::Passed, 81 * HOUR, 4 * MINUTE, None),
            summary(23, RunState::Passed, 105 * HOUR, 4 * MINUTE, None),
            summary(22, RunState::Passed, 129 * HOUR, 5 * MINUTE, None),
        ];
    }
    if text != RELEASE {
        return Vec::new();
    }
    vec![
        summary(15, RunState::Waiting, 6 * MINUTE, 0, Some(GATE_STEP)),
        summary(14, RunState::Passed, 9 * HOUR, 4 * MINUTE + 12_000, None),
        summary(13, RunState::RolledBack, 2 * DAY, 5 * MINUTE, Some("smoke")),
        summary(12, RunState::Passed, 9 * DAY, 4 * MINUTE, None),
        summary(11, RunState::Stopped, 10 * DAY, MINUTE, Some("review")),
    ]
}

fn run_step(id: &str, kind: StepKind, state: StepState, ms: Option<u64>) -> RunStepRow {
    RunStepRow {
        phase: Phase::Main,
        id: step_id(id),
        kind,
        state,
        note: String::new(),
        ms,
        decided_by: None,
    }
}

pub fn run(text: &str) -> Option<RunView> {
    if text == UPDATE {
        let mut approved = run_step(GATE_STEP, StepKind::Gate, StepState::Passed, None);
        approved.decided_by = Some(WfBy::You);
        return Some(RunView {
            summary: summary(27, RunState::Passed, 9 * HOUR, 4 * MINUTE, None),
            note: String::new(),
            session: Some(SessionId(44)),
            steps: vec![
                run_step("start", StepKind::Git, StepState::Passed, Some(1_000)),
                run_step("update", StepKind::Agent, StepState::Passed, Some(100_000)),
                run_step("tests", StepKind::Script, StepState::Passed, Some(58_000)),
                approved,
                run_step("merge", StepKind::Git, StepState::Passed, Some(2_000)),
            ],
            gate: None,
            log: None,
        });
    }
    if text != RELEASE {
        return None;
    }
    let steps = vec![
        run_step("checks", StepKind::Script, StepState::Passed, Some(58_000)),
        run_step("review", StepKind::Agent, StepState::Passed, Some(100_000)),
        run_step(GATE_STEP, StepKind::Gate, StepState::Waiting, None),
        run_step("merge", StepKind::Git, StepState::Pending, None),
        run_step("build", StepKind::Script, StepState::Pending, None),
        run_step("deploy", StepKind::Deploy, StepState::Pending, None),
        run_step("smoke", StepKind::Browser, StepState::Pending, None),
        run_step("after", StepKind::Seo, StepState::Pending, None),
    ];
    Some(RunView {
        summary: summary(15, RunState::Waiting, 6 * MINUTE, 0, Some(GATE_STEP)),
        note: String::new(),
        session: Some(SessionId(43)),
        steps,
        gate: Some(GateView {
            step: step_id(GATE_STEP),
            message: GATE_MESSAGE.to_owned(),
            since_ms: now_ms() - 6 * MINUTE,
        }),
        log: None,
    })
}

pub fn log(step: &StepId) -> LogPage {
    LogPage {
        step: step.clone(),
        text: if step.as_str() == "tests" {
            "42 tests passed\n0 failed\n58 s\n".to_owned()
        } else {
            "1 file changed\n0 high, 2 low findings\n".to_owned()
        },
        more: None,
    }
}

const GATE_MESSAGE: &str = "6 changes, checks passed, the review found 2 small issues. Approve to merge and publish v1.4.1.";

const RELEASE_YAML: &str = r#"name: Release to production
triggers:
  - manual
  - git: {tag: "v*"}
inputs:
  version: {required: true}
touches:
  sites: [3]
  servers:
    vps-1: {ssh: deploy@vps-1, url: "https://acmeweb.example"}
  vault: [vps-deploy-key]
steps:
  - id: checks
    name: Checks
    what: typecheck, lint, unit tests
    run: [npm, run, check]
  - id: review
    name: Release notes
    what: Reviewer reads the diff and writes the notes
    agent: Review the diff for bugs, security and missing tests, then write the release notes.
  - id: approve
    name: My OK
    gate: Release notes for v1.4.1 are ready. Approve to merge and publish.
  - id: merge
    name: Merge the release
    git: {merge: {from: release, into: main}}
  - id: build
    name: Build
    run: [docker, compose, build]
  - id: deploy
    name: Publish
    deploy: {ssh: {server: vps-1, command: docker compose up -d}}
    env:
      SSH_KEY: {vault: vps-deploy-key}
  - id: smoke
    name: Check the pages
    browser: {server: vps-1, pages: [/, /blog, /contact]}
  - id: after
    name: Audit the site
    seo: {site: 3}
rollback:
  after: deploy
  steps:
    - id: revert
      name: Put the previous release back
      deploy: {ssh: {server: vps-1, command: ./rollback.sh}}
"#;

const UPDATE_YAML: &str = r#"name: Update packages
triggers:
  - schedule: {at: "02:00"}
steps:
  - id: start
    name: Start an update branch
    what: Needs everything committed
    git: {branch: {name: forge/package-update, from: main}}
  - id: update
    name: Update the packages
    agent: Update the packages to their newest compatible versions and commit on this branch.
    engine: codex
    mode: build
  - id: tests
    name: Run the tests
    run: [npm, test]
  - id: approve
    name: Ask me
    what: Shows the changes and waits for your OK
    gate: The tests passed. Approve to merge the update into main.
  - id: merge
    name: Merge into main
    what: On this computer. Nothing is pushed.
    git: {merge: {from: forge/package-update, into: main}}
"#;
