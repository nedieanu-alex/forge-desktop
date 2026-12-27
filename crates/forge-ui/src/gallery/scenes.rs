use egui::{Key, Modifiers};
use forge_core::agent::TurnId;
use forge_core::ipc_activity::{ActivityEnd, ProjectActivity};
use forge_core::{Project, ProjectId, SessionId};

use super::{Env, MAIN, ONE, Scene, Size, Step, THREE, Themes};
use super::{assistant, data, talk};
use crate::Shell;
use crate::agent::queue::QueuedMessage;
use crate::automations::{Dialog, Do, Mode};
use crate::ide::LayoutMode;
use crate::notify::{Notice, NoticeKind};
use crate::settings::Page;
use crate::shell::{CloseReport, RunningWork, UnsavedFile};

const CTRL: Modifiers = Modifiers::COMMAND;

const BRAIN_SIZES: &[Size] = &[MAIN, (960, 600)];
const BRAIN_NARROW: &[Size] = &[(960, 600)];

const BRAIN_EDIT: &[Step] = &[SETTLE, Step::Click("brain.lesson:2"), Step::Frames(6)];
const BRAIN_ADD: &[Step] = &[
    SETTLE,
    Step::Click("brain.add"),
    Step::Frames(4),
    Step::Text("Stop the dev server before the end to end tests."),
    Step::Frames(4),
];
const BRAIN_MORE: &[Step] = &[SETTLE, Step::Click("brain.more"), Step::Frames(6)];
const BRAIN_FORGET: &[Step] = &[
    SETTLE,
    Step::Click("brain.more"),
    Step::Frames(6),
    Step::Click("brain.forget"),
    Step::Frames(10),
];
const BRAIN_TAB: &[Step] = &[
    SETTLE,
    Step::Click("brain.lesson:2"),
    Step::Frames(6),
    Step::Key(Key::Tab, Modifiers::SHIFT),
    Step::Frames(4),
];
const BRAIN_DELETE_LINE: &[Step] = &[
    SETTLE,
    Step::Click("brain.lesson:2"),
    Step::Frames(6),
    Step::Click("brain.lesson.delete:2"),
    Step::Frames(10),
];
const BRAIN_DISCARD: &[Step] = &[
    SETTLE,
    Step::Click("brain.lesson:2"),
    Step::Frames(4),
    Step::Text(" Ask first."),
    Step::Frames(4),
    Step::Click("brain.lesson:1"),
    Step::Frames(10),
];
const BRAIN_CHAT_OPEN: &[Step] = &[SETTLE, Step::Click("transcript.lessons:1"), Step::Frames(6)];

const TEAM_SIZES: &[Size] = &[(1440, 900), MAIN];
const NARROW_SIZES: &[Size] = &[(760, 700), (960, 600)];

const TEAM: &[Step] = &[SETTLE, Step::Frames(10)];
const TEAM_LEAD: &[Step] = &[SETTLE, Step::Click("pairs.lead"), Step::Frames(10)];
const TEAM_ADD: &[Step] = &[
    SETTLE,
    Step::Click("pairs.add"),
    Step::Frames(6),
    Step::Hover("agents.add.screen-builder"),
    Step::Frames(6),
];
const TEAM_NEW: &[Step] = &[SETTLE, Step::Click("pairs.new"), Step::Frames(10)];
const TEAM_NEW_AGENT: &[Step] = &[
    SETTLE,
    Step::Click("pairs.add"),
    Step::Frames(6),
    Step::Click("agents.new"),
    Step::Frames(10),
];
const TEAM_ALL: &[Step] = &[SETTLE, Step::Click("agents.all"), Step::Frames(10)];
const TEAM_BUILT_IN: &[Step] = &[
    SETTLE,
    Step::Click("pairs.agent.architect"),
    Step::Frames(10),
];
const TEAM_BUILT_IN_PAIR: &[Step] = &[
    SETTLE,
    Step::Click("pairs.pick"),
    Step::Frames(6),
    Step::Click("pairs.pick.opus-codex"),
    Step::Frames(10),
];
const TEAM_SKILLS: &[Step] = &[
    SETTLE,
    Step::Click("agents.skills.choose"),
    Step::Frames(10),
];
const TEAM_PICK: &[Step] = &[SETTLE, Step::Click("pairs.pick"), Step::Frames(10)];
const TEAM_MENU: &[Step] = &[SETTLE, Step::Click("pairs.menu"), Step::Frames(10)];
const TEAM_MORE: &[Step] = &[SETTLE, Step::Click("agents.menu"), Step::Frames(10)];
const TEAM_DISCARD: &[Step] = &[
    SETTLE,
    Step::Click("agents.purpose"),
    Step::Frames(4),
    Step::Text(" Twice."),
    Step::Frames(4),
    Step::Click("pairs.agent.strict-checker"),
    Step::Frames(10),
];
const TEAM_OPEN: &[Step] = &[
    SETTLE,
    Step::Click("pairs.agent.careful-worker"),
    Step::Frames(10),
];

const fn scene(
    name: &'static str,
    sizes: &'static [Size],
    themes: Themes,
    setup: fn(&mut Shell, &Env, usize),
    steps: &'static [Step],
) -> Scene {
    Scene {
        name,
        sizes,
        themes,
        setup,
        steps,
        arg: 0,
        real: false,
    }
}

const fn real(mut scene: Scene) -> Scene {
    scene.real = true;
    scene
}

const fn arg(mut scene: Scene, arg: usize) -> Scene {
    scene.arg = arg;
    scene
}

fn agentic(shell: &mut Shell) {
    shell.set_layout_mode(LayoutMode::Agentic);
}

fn agent(shell: &mut Shell, _: &Env, _: usize) {
    agentic(shell);
    data::rich_transcript(shell.agent_state_mut());
}

fn agent_lead_chat(shell: &mut Shell, _: &Env, _: usize) {
    agentic(shell);
    data::lead_chat(shell.agent_state_mut());
    data::expand_delegations(shell.agent_state_mut());
}

fn ide_usage(shell: &mut Shell, env: &Env, arg: usize) {
    ide_panel_hidden(shell, env, arg);
    shell.open_sample_usage();
}

fn ide_usage_tokens(shell: &mut Shell, env: &Env, arg: usize) {
    ide_panel_hidden(shell, env, arg);
    shell.open_sample_usage_tokens();
}

fn ide_lead_chat(shell: &mut Shell, env: &Env, arg: usize) {
    ide(shell, env, arg);
    data::lead_chat(shell.agent_state_mut());
}

fn agent_composer(shell: &mut Shell, _: &Env, _: usize) {
    agentic(shell);
    data::rich_transcript(shell.agent_state_mut());
    let long = "Please rework the pagination so that the page number lives in the address bar, survives a reload, and is clamped to the last page. Keep the old query parameter working for a release. Add tests for the clamp and for the empty list, update the README section about routes, and do not touch the admin screens at all.\n\nAfter that, run the whole suite and tell me which tests were flaky.";
    shell.agent_state_mut().ui_for(SessionId(1)).draft = long.to_owned();
    let state = shell.agent_state_mut();
    let ui = state.ui_for(SessionId(1));
    ui.running_turn = Some(TurnId(9));
    ui.running_since_ms = Some(forge_core::now_ms().max(0) as u64 - 95_000);
    for prompt in [
        "And also update the changelog.",
        "Then bump the minor version and tag it, but only when the whole suite is green on a clean checkout of the branch.",
    ] {
        ui.queue.push(
            QueuedMessage {
                prompt: prompt.to_owned(),
                attachments: Vec::new(),
                spoken: false,
            },
            Some(TurnId(9)),
        );
    }
}

fn composer_cap(shell: &mut Shell, _: &Env, _: usize) {
    agentic(shell);
    data::rich_transcript(shell.agent_state_mut());
    shell.agent_state_mut().ui_for(SessionId(1)).draft = data::tall_draft();
}

fn agent_sessions(shell: &mut Shell, _: &Env, _: usize) {
    agentic(shell);
    data::many_sessions(shell.agent_state_mut(), 60);
}

fn agent_heads_diff(shell: &mut Shell, _: &Env, _: usize) {
    agentic(shell);
    shell.open_sample_heads_diff();
}

fn agent_head(shell: &mut Shell, _: &Env, _: usize) {
    agentic(shell);
    shell.open_sample_head();
    data::head_transcript(shell.agent_state_mut(), SessionId(21));
}

fn agent_head_diff(shell: &mut Shell, _: &Env, _: usize) {
    agentic(shell);
    shell.open_sample_heads_diff();
    data::head_transcript(shell.agent_state_mut(), SessionId(21));
}

fn ide_team(shell: &mut Shell, _: &Env, _: usize) {
    shell.set_layout_mode(LayoutMode::Ide);
    shell.set_right_tab_for_test(crate::ide::right::RightTab::Team);
}

fn agent_approvals(shell: &mut Shell, _: &Env, _: usize) {
    agentic(shell);
    shell.open_sample_approvals();
}

fn agent_approvals_rule(shell: &mut Shell, env: &Env, step: usize) {
    agent_approvals(shell, env, step);
    let approvals = &mut shell.agent_state_mut().approvals;
    if let Some(id) = approvals.rows().first().map(|row| row.view.id) {
        approvals.toggle_rule(id);
    }
}

fn pc_approval(shell: &mut Shell, _: &Env, _: usize) {
    agentic(shell);
    shell.open_sample_approval_list(vec![crate::sample::sample_pc_approval()]);
}

fn pc_use(shell: &mut Shell, env: &Env, at: usize) {
    let mut lease = crate::sample::sample_pc_use(SessionId(1));
    match at {
        0 => agent(shell, env, 0),
        1 => ide(shell, env, 0),
        2 => {
            assistant::state(shell, env, assistant::WORKING);
            lease.session = assistant::CHAT;
        }
        3 => shell.open_settings(Page::General),
        4 => shell.open_sample_seo(),
        _ => {
            agent(shell, env, 0);
            lease.app = "Paint and photo studio for the whole family 2027".to_owned();
            if let Some(row) = shell.agent_state_mut().sessions.first_mut() {
                lease.session = row.session.id;
                row.session.title = "Move the pager into the shared kit, keep the old links, and tell me which pages still use the first version".to_owned();
            }
        }
    }
    shell.open_sample_pc_use(lease);
}

fn stand(shell: &mut Shell, action: &str) {
    let state = shell.agent_state_mut();
    let (Some(project), Some(session)) = (state.project.as_ref(), state.selected) else {
        return;
    };
    let rule = forge_core::views_m8::RuleRow {
        id: forge_core::ipc_m8::RuleId(1),
        action: action.to_owned(),
        project: project.id,
        role: None,
        session: Some(session),
        expires_ms: None,
        created_ms: 0,
        created_by: "user".to_owned(),
    };
    state.approvals.allow.add(rule);
}

fn agent_allow_all(shell: &mut Shell, _: &Env, _: usize) {
    agentic(shell);
    stand(shell, forge_core::surface::approval::FULL);
}

fn agent_auto(shell: &mut Shell, _: &Env, _: usize) {
    agentic(shell);
    stand(shell, forge_core::surface::approval::AUTO);
}

fn agent_context(shell: &mut Shell, _: &Env, _: usize) {
    agentic(shell);
    data::context(shell.agent_state_mut());
}

fn ide_allow_all(shell: &mut Shell, env: &Env, arg: usize) {
    ide(shell, env, arg);
    stand(shell, forge_core::surface::approval::FULL);
}

fn ide(shell: &mut Shell, env: &Env, _: usize) {
    let root = env.project();
    if let Some(project) = shell.agent_state_mut().project.as_mut() {
        project.root = root;
    }
    shell.set_layout_mode(LayoutMode::Ide);
}

fn ide_panel_hidden(shell: &mut Shell, env: &Env, arg: usize) {
    ide(shell, env, arg);
    shell.set_left_panel_visible(false);
}

fn ide_sessions(shell: &mut Shell, env: &Env, arg: usize) {
    ide(shell, env, arg);
    shell.set_side_item(Some(crate::rail::RailItem::Sessions));
}

fn ide_stress(shell: &mut Shell, env: &Env, arg: usize) {
    ide(shell, env, arg);
    if let Some(project) = shell.agent_state_mut().project.as_mut() {
        project.name = data::LONG_PROJECT.to_owned();
    }
    shell.agent_state_mut().branch = Some(data::LONG_BRANCH.to_owned());
}

fn open(shell: &mut Shell, env: &Env, names: &[&str]) {
    let root = env.project();
    for name in names {
        let _ = shell.open_ide_file_for_test(root.join(name));
    }
}

fn open_two(shell: &mut Shell, env: &Env) {
    open(shell, env, &["README.md", "src/lib/posts.ts"]);
}

fn open_many(shell: &mut Shell, env: &Env) {
    let names: Vec<String> = (1..=24)
        .map(|n| format!("src/components/Item{n:02}.tsx"))
        .collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    open(shell, env, &names);
    open(shell, env, &["src/lib/posts.ts"]);
}

fn open_stress(shell: &mut Shell, env: &Env) {
    let _ = std::fs::write(
        env.project().join("src/emoji-notes.md"),
        format!(
            "# {}\n\nlet ship = \"{}\"; // {}\n",
            data::EMOJI,
            data::EMOJI,
            data::EMOJI
        ),
    );
    open(
        shell,
        env,
        &[
            "src/日本語のファイル.ts",
            "src/Știri-țară.md",
            "src/a-very-long-file-name-that-keeps-going-for-the-tab-bar-and-the-explorer.ts",
            "src/lib/posts.ts",
            "src/emoji-notes.md",
        ],
    );
}

fn open_conflict(shell: &mut Shell, env: &Env) {
    let _ = std::fs::write(
        env.project().join("src/conflict.ts"),
        "export const first = 1;\nexport const second = 2;\n",
    );
    open(shell, env, &["src/conflict.ts"]);
}

fn change_on_disk(_: &mut Shell, env: &Env) {
    let _ = std::fs::write(
        env.project().join("src/conflict.ts"),
        "// changed on disk by someone else\n",
    );
}

fn browser(shell: &mut Shell, _: &Env, _: usize) {
    agentic(shell);
    shell.open_sample_browser();
    shell.set_browser_port(Box::new(crate::browser::FakeBrowserPort::sample()));
}

fn browser_empty(shell: &mut Shell, _: &Env, _: usize) {
    agentic(shell);
    shell.open_sample_browser_empty();
    shell.set_browser_port(Box::new(crate::browser::FakeBrowserPort::new()));
}

fn artifacts(shell: &mut Shell, _: &Env, _: usize) {
    shell.open_artifacts();
    shell.artifacts_mut().loaded = true;
}

fn planner(shell: &mut Shell, env: &Env, stress: usize) {
    shell.set_port(Box::new(
        env.fake_port()
            .with_engines(crate::sample::engines())
            .with_read("planner.cards", data::planner_cards(stress == 1))
            .with_read("planner.card", data::planner_card()),
    ));
    shell.open_planner();
}

fn planner_done(shell: &mut Shell, env: &Env, _: usize) {
    shell.set_port(Box::new(
        env.fake_port()
            .with_engines(crate::sample::engines())
            .with_read("planner.cards", data::planner_cards(false))
            .with_read("planner.card", data::planner_done_card()),
    ));
    shell.open_planner();
}

fn seo(shell: &mut Shell, _: &Env, _: usize) {
    shell.open_sample_seo();
}

const DEEP_SIZES: &[Size] = &[(1280, 720), (1024, 640), (1920, 1080)];

fn seo_deep(shell: &mut Shell, _: &Env, shown: usize) {
    use crate::seo::sample::DeepSample;
    shell.open_sample_seo();
    shell.seo_mut().show_sample_deep(match shown {
        1 => DeepSample::Empty,
        2 => DeepSample::Running,
        3 => DeepSample::Compare,
        _ => DeepSample::Report,
    });
}

fn automations(shell: &mut Shell, _: &Env, _: usize) {
    shell.open_sample_automations();
    let order = [
        crate::automations::sample::UPDATE,
        "review-prs",
        "weekly-audit",
        crate::automations::sample::RELEASE,
    ];
    let state = shell.automations_mut();
    state
        .entries
        .retain(|entry| order.contains(&entry.row.slug.as_str()));
    state.entries.sort_by_key(|entry| {
        order
            .iter()
            .position(|slug| *slug == entry.row.slug.as_str())
    });
}

fn automations_empty(shell: &mut Shell, _: &Env, _: usize) {
    shell.open_sample_automations();
    let state = shell.automations_mut();
    state.entries.clear();
    state.open = None;
    state.view = None;
}

fn editor_on(shell: &mut Shell, slug: &str) {
    shell.open_sample_automations();
    let state = shell.automations_mut();
    state.select(
        crate::automations::sample::PROJECT,
        crate::automations::sample::slug(slug),
    );
    state.page = crate::automations::Page::Editor;
}

fn automations_edit(shell: &mut Shell, _: &Env, _: usize) {
    editor_on(shell, crate::automations::sample::UPDATE);
    shell.automations_mut().step = Some(2);
}

fn automations_release(shell: &mut Shell, _: &Env, _: usize) {
    editor_on(shell, crate::automations::sample::RELEASE);
}

fn automations_yaml(shell: &mut Shell, env: &Env, at: usize) {
    automations_edit(shell, env, at);
    shell.automations_mut().mode = crate::automations::Mode::Yaml;
}

fn evidence(shell: &mut Shell, _: &Env, _: usize) {
    shell.open_sample_evidence();
}

fn brain_shows(shell: &mut Shell, page: forge_core::ipc_brain::BrainPage) {
    let project = Some((data::brain::PROJECT, "acmeweb-v2".to_owned()));
    shell.open_sample_brain(project, page);
}

fn brain(shell: &mut Shell, _: &Env, _: usize) {
    brain_shows(shell, data::brain::project_page());
}

fn brain_forge(shell: &mut Shell, _: &Env, _: usize) {
    brain_shows(shell, data::brain::forge_page());
}

fn brain_off(shell: &mut Shell, _: &Env, _: usize) {
    let mut page = data::brain::project_page();
    page.learning = false;
    brain_shows(shell, page);
}

fn brain_long(shell: &mut Shell, _: &Env, _: usize) {
    brain_shows(shell, data::brain::long_page());
}

fn brain_empty(shell: &mut Shell, _: &Env, _: usize) {
    brain_shows(shell, data::brain::empty_page());
}

fn brain_no_project(shell: &mut Shell, _: &Env, _: usize) {
    shell.open_sample_brain(None, data::brain::forge_page());
}

/// The page before its first answer (`arg` 0), and after a refused one (`arg` 1).
fn brain_waits(shell: &mut Shell, env: &Env, arg: usize) {
    let port = env.fake_port();
    let log = port.log();
    if arg == 0 {
        log.hold_replies(crate::agent::port::PortOperation::Brain);
    } else {
        log.push_brain_reply(Err("the daemon did not answer in time".to_owned()));
    }
    shell.set_port(Box::new(port));
    shell.open_brain();
}

fn brain_chat(shell: &mut Shell, _: &Env, _: usize) {
    agentic(shell);
    data::brain::chat(shell.agent_state_mut());
    let answered = data::brain::chat_answered();
    let model = &mut shell
        .agent_state_mut()
        .ui_for(forge_core::SessionId(1))
        .model;
    model.refresh_lessons(&[answered[0].lesson.id, answered[1].lesson.id], &answered);
}

fn kit_sheet(shell: &mut Shell, _: &Env, _: usize) {
    shell.open_kit_sheet();
}

fn settings(shell: &mut Shell, env: &Env, index: usize) {
    shell.set_port(Box::new(super::seed::settings_port(
        &env.work,
        env.fake_port(),
    )));
    shell.open_settings(Page::ALL[index]);
}

fn team(shell: &mut Shell, env: &Env, _: usize) {
    shell.set_port(Box::new(super::seed::team_port(&env.work, env.fake_port())));
    shell.open_settings(Page::Agents);
}

fn team_empty(shell: &mut Shell, env: &Env, _: usize) {
    let none = forge_core::surface::ReadOutcome {
        text: String::new(),
        data: serde_json::json!({"pairs": []}),
        rev: 1,
        more: None,
    };
    let port = super::seed::team_port(&env.work, env.fake_port()).with_read("pairs", none);
    shell.set_port(Box::new(port));
    shell.open_settings(Page::Agents);
}

fn team_error(shell: &mut Shell, env: &Env, _: usize) {
    let port = super::seed::team_port(&env.work, env.fake_port()).with_read_failure(
        "pairs",
        "The saved pairs could not be read. Check that the Forge data folder is there.",
    );
    shell.set_port(Box::new(port));
    shell.open_settings(Page::Agents);
}

fn team_no_project(shell: &mut Shell, env: &Env, index: usize) {
    shell.agent_state_mut().project = None;
    team(shell, env, index);
}

fn skills_missing(shell: &mut Shell, _: &Env, _: usize) {
    agentic(shell);
    data::skills_chat(shell.agent_state_mut());
}

fn settings_search(shell: &mut Shell, env: &Env, _: usize) {
    shell.set_port(Box::new(super::seed::settings_port(
        &env.work,
        env.fake_port(),
    )));
    shell.open_settings_at(Some("engines".to_owned()), Some("model".to_owned()));
}

fn settings_themes(shell: &mut Shell, env: &Env, index: usize) {
    settings(shell, env, index);
    shell.open_sample_theme_list();
}

fn index_popup(shell: &mut Shell, _: &Env, _: usize) {
    shell.open_sample_index_popup();
}

fn toast(shell: &mut Shell, _: &Env, _: usize) {
    shell.set_toast(crate::shell::Toast {
        tone: crate::shell::ToastTone::Changed,
        title: "Mode set to Plan".to_owned(),
        sub: "Applies to the next message in Blog pagination".to_owned(),
        undo: Some(crate::shell::ToastUndo {
            action: "session.mode".to_owned(),
            input: serde_json::Value::Null,
        }),
    });
}

fn nothing(shell: &mut Shell, _: &Env, _: usize) {
    agentic(shell);
    *shell.agent_state_mut() = crate::agent::state::AgentState::default();
}

fn needs_you(shell: &mut Shell) {
    shell.show_sample_notice(&Notice {
        project: ProjectId(2),
        name: "docs-site".to_owned(),
        kind: NoticeKind::NeedsYou,
        workflow: None,
    });
}

fn toast_over_chat(shell: &mut Shell, env: &Env, arg: usize) {
    approvals_pair(shell, env, arg);
    needs_you(shell);
}

fn toast_over_assistant(shell: &mut Shell, env: &Env, _: usize) {
    assistant::state(shell, env, assistant::NEEDS_YOU);
    needs_you(shell);
}

const LOW: &[Size] = &[(960, 600)];
const HIDE_SESSIONS: &[Step] = &[SETTLE, Step::Click("rail.sessions"), Step::Frames(30)];

fn stress_agent(shell: &mut Shell, _: &Env, _: usize) {
    agentic(shell);
    let state = shell.agent_state_mut();
    if let Some(project) = state.project.as_mut() {
        project.name = data::LONG_PROJECT.to_owned();
    }
    state.branch = Some(data::LONG_BRANCH.to_owned());
    data::stress_sessions(state);
    data::stress_transcript(state);
    shell.agent_state_mut().ui_for(SessionId(1)).draft = data::stress_text();
}

fn agent_queue(shell: &mut Shell, _: &Env, _: usize) {
    agentic(shell);
    data::rich_transcript(shell.agent_state_mut());
    let ui = shell.agent_state_mut().ui_for(SessionId(1));
    ui.running_turn = Some(TurnId(9));
    ui.running_since_ms = Some(forge_core::now_ms().max(0) as u64 - 40_000);
    for prompt in [
        "And also update the changelog.",
        "Then bump the minor version and tag it, but only when the whole suite is green on a clean checkout of the branch.",
        "Check the README for the old query parameter.",
        data::NO_SPACES,
        "Last one: summarise what changed in three lines.\nKeep it plain.",
    ] {
        ui.queue.push(
            QueuedMessage {
                prompt: prompt.to_owned(),
                attachments: Vec::new(),
                spoken: false,
            },
            Some(TurnId(9)),
        );
    }
}

fn agent_queue_edit(shell: &mut Shell, env: &Env, index: usize) {
    agent_queue(shell, env, index);
    let ui = shell.agent_state_mut().ui_for(SessionId(1));
    if let Some(message) = ui.queue.messages().first() {
        ui.queue_edit = Some(crate::agent::state::QueueEdit {
            index: 0,
            original: message.prompt.clone(),
            text: message.prompt.clone(),
            fresh: false,
        });
    }
}

fn agent_question(shell: &mut Shell, _: &Env, _: usize) {
    agentic(shell);
    data::rich_transcript(shell.agent_state_mut());
    data::question_sample(shell.agent_state_mut());
}

fn agent_goal(shell: &mut Shell, _: &Env, _: usize) {
    agentic(shell);
    data::goal_sample(shell.agent_state_mut(), None);
}

fn agent_goal_paused(shell: &mut Shell, _: &Env, _: usize) {
    agentic(shell);
    data::goal_sample(
        shell.agent_state_mut(),
        Some("the engine hit a usage limit"),
    );
}

fn close_dialog(shell: &mut Shell, _: &Env, _: usize) {
    agentic(shell);
    let file = |project: &str, path: &str| UnsavedFile {
        project: project.to_owned(),
        path: path.into(),
        why: None,
    };
    shell.show_sample_close(CloseReport {
        unsaved: vec![
            file("acmeweb-v2", "src/lib/posts.ts"),
            file("acmeweb-v2", data::LONG_PATH),
            file("acmeweb-v2", "README.md"),
            file("acmeweb-v2-customer-portal-redesign", "src/main.rs"),
            file(
                "acmeweb-v2-customer-portal-redesign",
                "notes/release-checklist.md",
            ),
        ],
        drafts: Vec::new(),
        running: vec![
            RunningWork {
                project: "acmeweb-v2".to_owned(),
                running: 2,
                needs_you: 1,
            },
            RunningWork {
                project: "docs-site".to_owned(),
                running: 0,
                needs_you: 3,
            },
        ],
    });
}

fn discard_dialog(shell: &mut Shell, _: &Env, _: usize) {
    shell.open_sample_automations();
    shell.automations_mut().dialog = Some(Dialog::Discard {
        then: Box::new(Do::SetMode(Mode::Flow)),
    });
}

fn project_dots(shell: &mut Shell, _: &Env, _: usize) {
    agentic(shell);
    let now = forge_core::now_ms();
    let names = [
        "acmeweb-v2",
        "docs-site",
        "billing-api",
        "mobile-app",
        "scratch",
    ];
    let state = shell.agent_state_mut();
    state.recent_projects = names
        .iter()
        .enumerate()
        .map(|(n, name)| Project {
            id: ProjectId(n as i64 + 1),
            root: format!("D:/work/{name}").into(),
            name: (*name).to_owned(),
            created_at_ms: 0,
        })
        .collect();
    state.activity.load_seen(None);
    let row =
        |project: i64, running: u32, needs_you: u32, end: Option<ActivityEnd>| ProjectActivity {
            project: ProjectId(project),
            running,
            needs_you,
            last_end_ms: end.map(|_| now + 60_000),
            last_end: end,
        };
    let rows = [
        row(1, 2, 0, None),
        row(2, 0, 1, None),
        row(3, 0, 0, Some(ActivityEnd::Completed)),
        row(4, 0, 0, Some(ActivityEnd::Failed)),
    ];
    let named: Vec<_> = state
        .recent_projects
        .iter()
        .map(|project| (project.id, project.name.clone()))
        .collect();
    state.activity.apply_snapshot(&rows, &named);
}

fn notice_toast(shell: &mut Shell, env: &Env, arg: usize) {
    project_dots(shell, env, arg);
    shell.show_sample_notice(&Notice {
        project: ProjectId(2),
        name: "docs-site".to_owned(),
        kind: NoticeKind::NeedsYou,
        workflow: None,
    });
}

fn run_failed_toast(shell: &mut Shell, env: &Env, arg: usize) {
    project_dots(shell, env, arg);
    shell.show_sample_notice(&Notice {
        project: ProjectId(2),
        name: "docs-site".to_owned(),
        kind: NoticeKind::RunFailed,
        workflow: "morning-tests".try_into().ok(),
    });
}

fn approvals_pair(shell: &mut Shell, _: &Env, _: usize) {
    agentic(shell);
    shell.open_sample_approval_list(vec![crate::sample::sample_long_pair_approval()]);
}

fn ide_git_open(shell: &mut Shell, _: &Env) {
    shell
        .ide_for_test()
        .open_diff(crate::ide::diff_tab::DiffSource::checkout(
            "src/lib/posts.ts",
            true,
        ));
}

fn ide_git_graph_open(shell: &mut Shell, env: &Env) {
    ide_git_open(shell, env);
    shell.ide_for_test().bottom_tab = crate::ide::bottom::BottomTab::GitGraph;
}

fn ide_git_head_open(shell: &mut Shell, _: &Env) {
    use forge_core::hydra::HeadId;
    use forge_core::ipc_repo::{DiffSide, RepoAt, RepoStatus, StatusEntry, StatusState};
    let head = HeadId(1);
    let ide = shell.ide_for_test();
    let entry = |path: &str, index, worktree| StatusEntry {
        path: path.to_owned(),
        index,
        worktree,
        orig_path: None,
    };
    ide.scm.seed_head_status_for_test(
        head,
        RepoStatus {
            branch: Some("forge/head/1-h1-worker".to_owned()),
            head: Some("7be2d100000000000000000000000000000000aa".to_owned()),
            ahead: 0,
            behind: 0,
            fetched_ms: None,
            has_remote: false,
            entries: vec![
                entry(
                    "src/app/blog/page.tsx",
                    StatusState::Unmodified,
                    StatusState::Modified,
                ),
                entry(
                    "src/ui/Pager.tsx",
                    StatusState::Unmodified,
                    StatusState::Modified,
                ),
            ],
        },
    );
    for (path, adds) in [("src/app/blog/page.tsx", 9), ("src/ui/Pager.tsx", 14)] {
        let diff = crate::ide::scm::sample_diff(path, DiffSide::Unstaged, adds);
        ide.scm.seed_rows_for_test(RepoAt::Head(head), &diff);
    }
    ide.scm.set_scope(crate::ide::scm::ScmScope::Head(head));
    ide.open_diff(crate::ide::diff_tab::DiffSource::head(
        head,
        "src/app/blog/page.tsx",
        false,
    ));
}

fn open_head_page(shell: &mut Shell, _: &Env) {
    shell.open_sample_head_page();
    data::head_transcript(shell.agent_state_mut(), SessionId(21));
}

fn open_sample_browser_step(shell: &mut Shell, _: &Env) {
    shell.open_sample_browser();
}

fn open_sample_browser_empty_step(shell: &mut Shell, _: &Env) {
    shell.open_sample_browser_empty();
}

fn open_browser_drawers_step(shell: &mut Shell, _: &Env) {
    shell.set_browser_drawers(true, true);
}

fn ide_scm_status(shell: &mut Shell, _: &Env, _: usize) {
    shell.set_layout_mode(LayoutMode::Ide);
    shell.show_source_control();
}

const SEE_PACK: &[Step] = &[SETTLE, Step::Click("skills.pack.seo.open"), Step::Frames(6)];
const SEE_PACK_END: &[Step] = &[
    SETTLE,
    Step::Click("skills.pack.seo.open"),
    Step::Frames(6),
    Step::Scroll(20_000.0),
];
const IMPORT_SKILLS: &[Step] = &[
    SETTLE,
    Step::Click("skills.import"),
    Step::Click("skills.import.path"),
    Step::Text("D:/Downloads/skills"),
    Step::Click("skills.import.find"),
    Step::Frames(6),
];
const CLICK_PROJECT: &[Step] = &[Step::Click("title.project"), Step::Frames(12)];
const CLICK_BRANCH: &[Step] = &[SETTLE, Step::Click("scm.branch.menu"), Step::Frames(12)];
const CLICK_INDEX: &[Step] = &[Step::Click("index.chip"), Step::Frames(12)];
const CLICK_MENU: &[Step] = &[Step::Click("composer.menu"), Step::Frames(12)];
const CLICK_ALLOW: &[Step] = &[SETTLE, Step::Click("composer.allow"), Step::Frames(12)];
const CLICK_CONTEXT: &[Step] = &[SETTLE, Step::Click("composer.context"), Step::Frames(12)];
const CLICK_AGENT: &[Step] = &[Step::Click("composer.agent"), Step::Frames(12)];
const CLICK_PLUS: &[Step] = &[Step::Click("composer.plus"), Step::Frames(12)];
const CLICK_RIGHT_PANEL: &[Step] = &[Step::Click("title.right_panel"), Step::Frames(16)];
const PALETTE: &[Step] = &[Step::Key(Key::K, CTRL), Step::Text("sess")];
const SETTLE: Step = Step::Frames(4);
const KEYBOARD: &[Step] = &[
    SETTLE,
    Step::Key(Key::Tab, Modifiers::NONE),
    Step::Key(Key::Tab, Modifiers::NONE),
    Step::Key(Key::Tab, Modifiers::NONE),
    Step::Key(Key::Tab, Modifiers::NONE),
    Step::Frames(4),
];
macro_rules! state {
    ($name:literal, $setup:ident, $($step:expr),+) => {
        scene(
            concat!("state-", $name),
            ONE,
            Themes::Both,
            $setup,
            &[SETTLE, $($step,)+ Step::Frames(16)],
        )
    };
}

const FADE: &[Step] = &[Step::Frames(12)];
const PLANNER_SELECT: &[Step] = &[
    Step::Frames(30),
    Step::Click("planner.card:30"),
    Step::Frames(12),
];
const PLANNER_EDIT: &[Step] = &[
    Step::Frames(30),
    Step::Click("planner.card:30"),
    Step::Frames(30),
    Step::Click("planner.side.brief.edit"),
    Step::Frames(12),
];
const PLANNER_DONE: &[Step] = &[
    Step::Frames(30),
    Step::Click("planner.card:50"),
    Step::Frames(30),
];
const FOCUS_FIELD: &[Step] = &[SETTLE, Step::Click("sheet.focus"), Step::Frames(3)];
const TYPE_AT_END: &[Step] = &[
    SETTLE,
    Step::Click("composer.input"),
    Step::Key(Key::End, CTRL),
    Step::Text(" end"),
];
const TWO: &[Step] = &[SETTLE, Step::Call(open_two)];
const GIT_DIFF: &[Step] = &[SETTLE, Step::Call(ide_git_open), Step::Frames(3)];
const GIT_GRAPH: &[Step] = &[SETTLE, Step::Call(ide_git_graph_open), Step::Frames(3)];
const HEAD_PAGE: &[Step] = &[SETTLE, Step::Call(open_head_page), Step::Frames(6)];
const HEAD_CHANGES: &[Step] = &[
    SETTLE,
    Step::Call(open_head_page),
    Step::Frames(3),
    Step::Click("head.tab.diff:1"),
    Step::Frames(6),
];
const HEAD_FILES: &[Step] = &[
    SETTLE,
    Step::Call(open_head_page),
    Step::Frames(3),
    Step::Click("head.tab.files:1"),
    Step::Frames(6),
];
const HEAD_INFO: &[Step] = &[
    SETTLE,
    Step::Call(open_head_page),
    Step::Frames(3),
    Step::Click("head.tab.info:1"),
    Step::Frames(6),
];
const TEAM_REPLY: &[Step] = &[
    SETTLE,
    Step::Call(open_head_page),
    Step::Frames(3),
    Step::Click("team.head.followup:2"),
    Step::Frames(3),
    Step::Text("also cover page=0"),
    Step::Frames(3),
];
const GIT_HEAD: &[Step] = &[SETTLE, Step::Call(ide_git_head_open), Step::Frames(3)];
const BROWSER_TAB: &[Step] = &[
    SETTLE,
    Step::Call(open_two),
    Step::Call(open_sample_browser_step),
    Step::Frames(3),
];
const BROWSER_EMPTY: &[Step] = &[
    SETTLE,
    Step::Call(open_two),
    Step::Call(open_sample_browser_empty_step),
    Step::Frames(3),
];
const BROWSER_DRAWERS: &[Step] = &[
    SETTLE,
    Step::Call(open_two),
    Step::Call(open_sample_browser_step),
    Step::Call(open_browser_drawers_step),
    Step::Frames(3),
];
const MANY: &[Step] = &[SETTLE, Step::Call(open_many)];
const STRESS_FILES: &[Step] = &[SETTLE, Step::Call(open_stress)];
const FIND: &[Step] = &[
    SETTLE,
    Step::Call(open_two),
    Step::Frames(3),
    Step::Click("editor.text"),
    Step::Key(Key::F, CTRL),
    Step::Text("posts"),
];
const CONFLICT: &[Step] = &[
    SETTLE,
    Step::Call(open_conflict),
    Step::Frames(3),
    Step::Click("editor.text"),
    Step::Text("x"),
    Step::Frames(3),
    Step::Call(change_on_disk),
    Step::Key(Key::S, CTRL),
];

macro_rules! settings_page {
    ($name:literal, $index:literal) => {
        real(arg(scene($name, ONE, Themes::Dark, settings, &[]), $index))
    };
}

const GOAL_SIZES: &[Size] = &[(1280, 720), (960, 600)];

macro_rules! assistant_state {
    ($name:literal, $state:expr, $steps:expr) => {
        arg(
            scene(
                $name,
                assistant::SIZES,
                Themes::Every,
                assistant::state,
                $steps,
            ),
            $state,
        )
    };
}

macro_rules! talk_state {
    ($name:literal, $state:expr, $steps:expr) => {
        arg(
            scene($name, assistant::SIZES, Themes::Every, talk::state, $steps),
            $state,
        )
    };
}

const SEE_END: &[Step] = &[SETTLE, Step::Scroll(20_000.0), Step::Frames(6)];

const PC_SIZES: &[Size] = &[(1440, 900), (960, 600)];

macro_rules! pc_scene {
    ($name:literal, $at:literal, $sizes:expr, $steps:expr) => {
        arg(scene($name, $sizes, Themes::Every, pc_use, $steps), $at)
    };
}

pub const SCENES: &[Scene] = &[
    pc_scene!("pc-bar-agent", 0, PC_SIZES, &[]),
    pc_scene!("pc-bar-ide", 1, PC_SIZES, &[]),
    pc_scene!("pc-bar-assistant", 2, assistant::SIZES, assistant::SETTLE),
    pc_scene!("pc-bar-settings", 3, PC_SIZES, &[]),
    pc_scene!("pc-bar-seo", 4, PC_SIZES, &[]),
    pc_scene!("pc-bar-long", 5, PC_SIZES, &[]),
    scene("pc-approval", PC_SIZES, Themes::Every, pc_approval, &[]),
    real(arg(
        scene("pc-switch", PC_SIZES, Themes::Every, settings, SEE_END),
        8,
    )),
    scene("kit-sheet", ONE, Themes::Both, kit_sheet, FOCUS_FIELD),
    state!("rest-sheet", kit_sheet, SETTLE),
    state!("primary-hover", kit_sheet, Step::Hover("sheet.primary")),
    state!("primary-press", kit_sheet, Step::Press("sheet.primary")),
    state!("normal-hover", kit_sheet, Step::Hover("sheet.secondary")),
    state!("normal-press", kit_sheet, Step::Press("sheet.secondary")),
    state!("quiet-hover", kit_sheet, Step::Hover("sheet.quiet")),
    state!("quiet-press", kit_sheet, Step::Press("sheet.quiet")),
    state!("danger-hover", kit_sheet, Step::Hover("sheet.stop_all")),
    state!("danger-press", kit_sheet, Step::Press("sheet.stop_all")),
    state!("segment-hover", kit_sheet, Step::Hover("sheet.mode.plan")),
    state!("segment-press", kit_sheet, Step::Press("sheet.mode.plan")),
    state!("toggle-hover", kit_sheet, Step::Hover("sheet.switch_off")),
    state!("toggle-press", kit_sheet, Step::Press("sheet.switch_off")),
    state!("dropdown-hover", kit_sheet, Step::Hover("sheet.engine")),
    state!("dropdown-press", kit_sheet, Step::Press("sheet.engine")),
    state!("field-hover", kit_sheet, Step::Hover("sheet.filter")),
    state!("field-press", kit_sheet, Step::Press("sheet.filter")),
    state!("rest-agent", agent, SETTLE),
    state!("icon-hover", agent, Step::Hover("title.right_panel")),
    state!("icon-press", agent, Step::Press("title.right_panel")),
    state!("row-hover", agent, Step::Hover("session.row:2")),
    state!("row-press", agent, Step::Press("session.row:2")),
    state!("rest-evidence", evidence, SETTLE),
    state!("tab-hover", evidence, Step::Hover("evidence.tab.captures")),
    state!("tab-press", evidence, Step::Press("evidence.tab.captures")),
    state!(
        "checkbox-hover",
        evidence,
        Step::Hover("evidence.finding.check:3")
    ),
    state!(
        "checkbox-press",
        evidence,
        Step::Press("evidence.finding.check:3")
    ),
    state!(
        "rest-menu",
        automations_release,
        Step::Click("automations.menu"),
        Step::Frames(8)
    ),
    state!(
        "menu-hover",
        automations_release,
        Step::Click("automations.menu"),
        Step::Frames(8),
        Step::Hover("automations.menu.turn_off")
    ),
    state!(
        "menu-press",
        automations_release,
        Step::Click("automations.menu"),
        Step::Frames(8),
        Step::Press("automations.menu.turn_off")
    ),
    real(state!("rest-planner", planner, SETTLE)),
    real(state!(
        "card-hover",
        planner,
        Step::Hover("planner.card:30")
    )),
    real(state!(
        "card-press",
        planner,
        Step::Press("planner.card:30")
    )),
    scene("agent", THREE, Themes::Both, agent, &[]),
    scene(
        "agent-right-hidden",
        ONE,
        Themes::Dark,
        agent,
        CLICK_RIGHT_PANEL,
    ),
    scene("agent-lead-chat", ONE, Themes::Both, agent_lead_chat, &[]),
    scene("ide-lead-chat", ONE, Themes::Dark, ide_lead_chat, &[]),
    scene("ide-usage", ONE, Themes::Dark, ide_usage, &[]),
    scene("ide-usage-tokens", ONE, Themes::Dark, ide_usage_tokens, &[]),
    scene("agent-composer", ONE, Themes::Dark, agent_composer, &[]),
    scene("agent-sessions", ONE, Themes::Dark, agent_sessions, &[]),
    scene(
        "agent-composer-cap",
        ONE,
        Themes::Dark,
        composer_cap,
        TYPE_AT_END,
    ),
    scene("agent-heads-diff", ONE, Themes::Dark, agent_heads_diff, &[]),
    scene("agent-head", ONE, Themes::Both, agent_head, &[]),
    scene("agent-head-diff", ONE, Themes::Both, agent_head_diff, &[]),
    scene("ide-team", ONE, Themes::Both, ide_team, TEAM_REPLY),
    scene("agent-approvals", ONE, Themes::Both, agent_approvals, &[]),
    scene(
        "agent-approvals-rule",
        GOAL_SIZES,
        Themes::Both,
        agent_approvals_rule,
        &[],
    ),
    scene(
        "agent-allow-menu",
        ONE,
        Themes::Both,
        agent_auto,
        CLICK_ALLOW,
    ),
    scene(
        "agent-context",
        THREE,
        Themes::Both,
        agent_context,
        CLICK_CONTEXT,
    ),
    scene("agent-allow-on", ONE, Themes::Both, agent_allow_all, &[]),
    scene(
        "ide-allow-on",
        ONE,
        Themes::Dark,
        ide_allow_all,
        CLICK_ALLOW,
    ),
    scene(
        "agent-approvals-pair",
        ONE,
        Themes::Both,
        approvals_pair,
        &[],
    ),
    scene("agent-queue", ONE, Themes::Dark, agent_queue, &[]),
    scene(
        "agent-queue-edit",
        GOAL_SIZES,
        Themes::Dark,
        agent_queue_edit,
        &[],
    ),
    scene(
        "agent-question",
        GOAL_SIZES,
        Themes::Both,
        agent_question,
        &[],
    ),
    scene("agent-goal", GOAL_SIZES, Themes::Dark, agent_goal, &[]),
    scene(
        "agent-goal-paused",
        GOAL_SIZES,
        Themes::Dark,
        agent_goal_paused,
        &[],
    ),
    scene("close-dialog", ONE, Themes::Dark, close_dialog, FADE),
    scene("discard-dialog", ONE, Themes::Dark, discard_dialog, FADE),
    scene(
        "project-menu-dots",
        ONE,
        Themes::Dark,
        project_dots,
        CLICK_PROJECT,
    ),
    scene("toast-notice", ONE, Themes::Dark, notice_toast, FADE),
    scene(
        "toast-run-failed",
        ONE,
        Themes::Both,
        run_failed_toast,
        FADE,
    ),
    scene("ide-scm-status", ONE, Themes::Dark, ide_scm_status, &[]),
    scene("agent-session-menu", ONE, Themes::Dark, agent, CLICK_MENU),
    scene("agent-engine-menu", ONE, Themes::Dark, agent, CLICK_AGENT),
    scene("agent-plus-menu", ONE, Themes::Dark, agent, CLICK_PLUS),
    scene("agent-keyboard-focus", ONE, Themes::Both, agent, KEYBOARD),
    real(scene("ide", THREE, Themes::Both, ide, TWO)),
    real(scene(
        "ide-panel-hidden",
        THREE,
        Themes::Both,
        ide_panel_hidden,
        TWO,
    )),
    real(scene(
        "ide-sessions",
        THREE,
        Themes::Both,
        ide_sessions,
        TWO,
    )),
    real(scene("ide-tabs", ONE, Themes::Dark, ide, MANY)),
    real(scene("ide-find", ONE, Themes::Dark, ide, FIND)),
    real(scene("ide-conflict", ONE, Themes::Dark, ide, CONFLICT)),
    scene("ide-scm", ONE, Themes::Both, ide_scm_status, &[]),
    scene("ide-git", ONE, Themes::Dark, ide_scm_status, GIT_DIFF),
    scene(
        "ide-git-graph",
        ONE,
        Themes::Dark,
        ide_scm_status,
        GIT_GRAPH,
    ),
    scene("ide-git-head", ONE, Themes::Dark, ide_scm_status, GIT_HEAD),
    scene("ide-head-page", THREE, Themes::Both, ide, HEAD_PAGE),
    scene("ide-head-changes", THREE, Themes::Both, ide, HEAD_CHANGES),
    scene("ide-head-files", ONE, Themes::Both, ide, HEAD_FILES),
    scene("ide-head-info", ONE, Themes::Both, ide, HEAD_INFO),
    scene("ide-browser-tab", THREE, Themes::Both, ide, BROWSER_TAB),
    scene(
        "ide-browser-drawers",
        ONE,
        Themes::Dark,
        ide,
        BROWSER_DRAWERS,
    ),
    scene("ide-browser-empty", ONE, Themes::Dark, ide, BROWSER_EMPTY),
    scene("browser", THREE, Themes::Both, browser, &[]),
    scene("browser-empty", ONE, Themes::Dark, browser_empty, &[]),
    scene("artifacts", ONE, Themes::Both, artifacts, &[]),
    real(scene("planner", THREE, Themes::Both, planner, &[])),
    real(scene(
        "planner-selected",
        THREE,
        Themes::Both,
        planner,
        PLANNER_SELECT,
    )),
    real(scene(
        "planner-brief-edit",
        THREE,
        Themes::Both,
        planner,
        PLANNER_EDIT,
    )),
    real(scene(
        "planner-done",
        THREE,
        Themes::Both,
        planner_done,
        PLANNER_DONE,
    )),
    scene("seo", THREE, Themes::Both, seo, &[]),
    scene("seo-deep", DEEP_SIZES, Themes::Both, seo_deep, &[]),
    arg(scene("seo-deep-empty", ONE, Themes::Both, seo_deep, &[]), 1),
    arg(
        scene("seo-deep-running", ONE, Themes::Both, seo_deep, &[]),
        2,
    ),
    arg(
        scene("seo-deep-compare", ONE, Themes::Both, seo_deep, &[]),
        3,
    ),
    scene("automations", THREE, Themes::Both, automations, &[]),
    scene(
        "automations-empty",
        THREE,
        Themes::Dark,
        automations_empty,
        &[],
    ),
    scene(
        "automations-edit",
        THREE,
        Themes::Both,
        automations_edit,
        &[],
    ),
    scene(
        "automations-yaml",
        THREE,
        Themes::Dark,
        automations_yaml,
        &[],
    ),
    scene("evidence", THREE, Themes::Both, evidence, &[]),
    scene("brain", BRAIN_SIZES, Themes::Both, brain, &[]),
    scene("brain_forge", ONE, Themes::Both, brain_forge, &[]),
    scene("brain_off", ONE, Themes::Dark, brain_off, &[]),
    scene("brain_long", BRAIN_NARROW, Themes::Dark, brain_long, &[]),
    scene("brain_empty", ONE, Themes::Both, brain_empty, &[]),
    scene("brain_no_project", ONE, Themes::Dark, brain_no_project, &[]),
    real(arg(
        scene("brain_loading", ONE, Themes::Dark, brain_waits, &[]),
        0,
    )),
    real(arg(
        scene("brain_error", ONE, Themes::Dark, brain_waits, &[]),
        1,
    )),
    scene("brain_edit", ONE, Themes::Both, brain, BRAIN_EDIT),
    scene("brain_delete", ONE, Themes::Dark, brain, BRAIN_DELETE_LINE),
    scene("brain_discard", ONE, Themes::Dark, brain, BRAIN_DISCARD),
    scene("brain_new", BRAIN_NARROW, Themes::Dark, brain, BRAIN_ADD),
    scene("brain_forget", ONE, Themes::Both, brain, BRAIN_FORGET),
    scene("brain_more", ONE, Themes::Dark, brain, BRAIN_MORE),
    scene("brain_focus", ONE, Themes::Both, brain, BRAIN_TAB),
    scene("brain_chat", BRAIN_SIZES, Themes::Both, brain_chat, &[]),
    scene(
        "brain_chat_open",
        ONE,
        Themes::Dark,
        brain_chat,
        BRAIN_CHAT_OPEN,
    ),
    settings_page!("settings-general", 0),
    settings_page!("settings-appearance", 1),
    arg(
        scene("settings-themes", ONE, Themes::Both, settings_themes, &[]),
        1,
    ),
    real(arg(
        scene("settings-engines", ONE, Themes::Both, settings, &[]),
        2,
    )),
    real(scene(
        "settings-search",
        ONE,
        Themes::Both,
        settings_search,
        &[],
    )),
    real(scene(
        "settings-agents",
        TEAM_SIZES,
        Themes::Both,
        team,
        TEAM,
    )),
    real(scene(
        "settings-agents-lead",
        TEAM_SIZES,
        Themes::Dark,
        team,
        TEAM_LEAD,
    )),
    real(scene(
        "settings-agents-add",
        TEAM_SIZES,
        Themes::Dark,
        team,
        TEAM_ADD,
    )),
    real(scene(
        "settings-agents-new",
        TEAM_SIZES,
        Themes::Dark,
        team,
        TEAM_NEW,
    )),
    real(scene(
        "settings-agents-new-agent",
        TEAM_SIZES,
        Themes::Dark,
        team,
        TEAM_NEW_AGENT,
    )),
    real(scene(
        "settings-agents-all",
        TEAM_SIZES,
        Themes::Dark,
        team,
        TEAM_ALL,
    )),
    real(scene(
        "settings-agents-built-in",
        TEAM_SIZES,
        Themes::Dark,
        team,
        TEAM_BUILT_IN,
    )),
    real(scene(
        "settings-agents-built-in-pair",
        TEAM_SIZES,
        Themes::Dark,
        team,
        TEAM_BUILT_IN_PAIR,
    )),
    real(scene(
        "settings-agents-skills",
        TEAM_SIZES,
        Themes::Both,
        team,
        TEAM_SKILLS,
    )),
    real(scene(
        "settings-agents-pairs",
        TEAM_SIZES,
        Themes::Dark,
        team,
        TEAM_PICK,
    )),
    real(scene(
        "settings-agents-menu",
        TEAM_SIZES,
        Themes::Dark,
        team,
        TEAM_MENU,
    )),
    real(scene(
        "settings-agents-more",
        TEAM_SIZES,
        Themes::Dark,
        team,
        TEAM_MORE,
    )),
    real(scene(
        "settings-agents-discard",
        TEAM_SIZES,
        Themes::Dark,
        team,
        TEAM_DISCARD,
    )),
    real(scene(
        "settings-agents-narrow",
        NARROW_SIZES,
        Themes::Dark,
        team,
        TEAM,
    )),
    real(scene(
        "settings-agents-cover",
        NARROW_SIZES,
        Themes::Dark,
        team,
        TEAM_OPEN,
    )),
    real(scene(
        "settings-agents-empty",
        ONE,
        Themes::Dark,
        team_empty,
        TEAM,
    )),
    real(scene(
        "settings-agents-error",
        ONE,
        Themes::Dark,
        team_error,
        TEAM,
    )),
    real(scene(
        "settings-agents-no-project",
        ONE,
        Themes::Dark,
        team_no_project,
        TEAM,
    )),
    scene(
        "transcript-skills-missing",
        ONE,
        Themes::Dark,
        skills_missing,
        &[],
    ),
    real(arg(
        scene("settings-skills", GOAL_SIZES, Themes::Both, settings, &[]),
        4,
    )),
    real(arg(
        scene(
            "settings-skills-pack",
            GOAL_SIZES,
            Themes::Both,
            settings,
            SEE_PACK,
        ),
        4,
    )),
    real(arg(
        scene(
            "settings-skills-pack-end",
            GOAL_SIZES,
            Themes::Both,
            settings,
            SEE_PACK_END,
        ),
        4,
    )),
    real(arg(
        scene(
            "settings-skills-import",
            GOAL_SIZES,
            Themes::Both,
            settings,
            IMPORT_SKILLS,
        ),
        4,
    )),
    settings_page!("settings-mcp", 5),
    real(arg(
        scene(
            "settings-mcp-wide",
            &[(1920, 1080)],
            Themes::Dark,
            settings,
            &[],
        ),
        5,
    )),
    settings_page!("settings-plugins", 6),
    settings_page!("settings-permissions", 7),
    settings_page!("settings-code-index", 8),
    settings_page!("settings-agent-tools", 9),
    settings_page!("settings-vault", 10),
    settings_page!("settings-plan-usage", 11),
    settings_page!("settings-install-map", 12),
    settings_page!("settings-automations", 13),
    settings_page!("settings-remote", 14),
    settings_page!("settings-updates", 15),
    real(scene("palette", ONE, Themes::Dark, ide, PALETTE)),
    scene("project-menu", ONE, Themes::Both, agent, CLICK_PROJECT),
    scene(
        "branch-menu",
        ONE,
        Themes::Dark,
        ide_scm_status,
        CLICK_BRANCH,
    ),
    scene("index-chip", ONE, Themes::Dark, agent, CLICK_INDEX),
    scene("index-popup", ONE, Themes::Dark, index_popup, &[]),
    scene("toast", ONE, Themes::Dark, toast, &[]),
    scene("stress-agent", THREE, Themes::Dark, stress_agent, &[]),
    real(scene(
        "stress-ide",
        ONE,
        Themes::Dark,
        ide_stress,
        STRESS_FILES,
    )),
    arg(
        real(scene("stress-planner", ONE, Themes::Dark, planner, &[])),
        1,
    ),
    assistant_state!("assistant-resting", 0, assistant::SETTLE),
    assistant_state!("assistant-listening", 1, assistant::SETTLE),
    assistant_state!("assistant-thinking", 2, assistant::SETTLE),
    assistant_state!("assistant-working", 3, assistant::SETTLE),
    assistant_state!("assistant-speaking-quiet", 4, assistant::SETTLE),
    assistant_state!("assistant-speaking", 5, assistant::SETTLE),
    assistant_state!("assistant-speaking-loud", 6, assistant::SETTLE),
    assistant_state!("assistant-needs-you", 7, assistant::SETTLE),
    assistant_state!("assistant-failed", 8, assistant::SETTLE),
    assistant_state!("assistant-no-project", 9, assistant::SETTLE),
    assistant_state!("assistant-empty", 10, assistant::SETTLE),
    assistant_state!("assistant-no-engine", 11, assistant::SETTLE),
    assistant_state!("assistant-full", 12, assistant::SETTLE),
    assistant_state!("assistant-no-voice", 13, assistant::SETTLE),
    assistant_state!("assistant-stopped", 14, assistant::SETTLE),
    assistant_state!("assistant-last-answer", 16, assistant::SETTLE),
    assistant_state!(
        "assistant-whole-chat",
        16,
        &[
            Step::Frames(60),
            Step::Click("assistant.whole_chat"),
            Step::Frames(120),
        ]
    ),
    assistant_state!(
        "assistant-chat-hidden",
        16,
        &[
            Step::Frames(60),
            Step::Click("assistant.show_chat"),
            Step::Frames(120),
        ]
    ),
    assistant_state!("assistant-alone", 17, assistant::SETTLE),
    assistant_state!("assistant-report", 18, assistant::SETTLE),
    assistant_state!(
        "assistant-menu",
        17,
        &[
            Step::Frames(60),
            Step::Click("assistant.menu"),
            Step::Frames(30),
        ]
    ),
    assistant_state!(
        "assistant-days",
        16,
        &[
            Step::Frames(60),
            Step::Click("assistant.menu"),
            Step::Frames(20),
            Step::Click("assistant.menu.days"),
            Step::Frames(30),
        ]
    ),
    assistant_state!(
        "assistant-notes",
        16,
        &[
            Step::Frames(20),
            Step::Call(assistant::notes),
            Step::Frames(30)
        ]
    ),
    arg(
        scene(
            "talk-low-needs-you",
            LOW,
            Themes::Dark,
            talk::state,
            assistant::SETTLE,
        ),
        6,
    ),
    arg(
        scene(
            "talk-low-download-failed",
            LOW,
            Themes::Dark,
            talk::state,
            assistant::SETTLE,
        ),
        14,
    ),
    arg(
        scene(
            "talk-low-speaking",
            LOW,
            Themes::Dark,
            talk::state,
            assistant::SETTLE,
        ),
        3,
    ),
    talk_state!("talk-listening", 0, assistant::SETTLE),
    talk_state!("talk-waiting", 1, assistant::SETTLE),
    talk_state!("talk-thinking", 2, assistant::SETTLE),
    talk_state!("talk-speaking", 3, assistant::SETTLE),
    talk_state!("talk-long-answer", 19, assistant::SETTLE),
    talk_state!("talk-long-name", 9, assistant::SETTLE),
    talk_state!("talk-muted", 4, assistant::SETTLE),
    talk_state!("talk-no-microphone", 20, assistant::SETTLE),
    talk_state!("talk-no-loudspeaker", 24, assistant::SETTLE),
    talk_state!("talk-bar-no-loudspeaker", 25, assistant::SETTLE),
    talk_state!("talk-ended", 5, assistant::SETTLE),
    talk_state!("talk-failed", 17, assistant::SETTLE),
    talk_state!("talk-needs-you", 6, assistant::SETTLE),
    talk_state!("talk-for-others", 26, assistant::SETTLE),
    talk_state!("talk-typing", 3, talk::TYPE),
    talk_state!("talk-bar-agent", 7, assistant::SETTLE),
    arg(
        scene(
            "talk-bar-ide",
            &[(1440, 900), (960, 600)],
            Themes::Every,
            talk::state,
            assistant::SETTLE,
        ),
        8,
    ),
    talk_state!("talk-bar-muted", 12, assistant::SETTLE),
    talk_state!("talk-bar-settings", 21, assistant::SETTLE),
    talk_state!("talk-menu", 0, talk::MENU),
    talk_state!("talk-menu-microphones", 0, talk::MICROPHONES),
    talk_state!("talk-voices", 11, assistant::SETTLE),
    talk_state!("talk-voices-computer", 11, talk::COMPUTER),
    talk_state!("talk-voices-no-download", 18, assistant::SETTLE),
    talk_state!("talk-download", 10, assistant::SETTLE),
    talk_state!("talk-download-system-drive", 22, assistant::SETTLE),
    talk_state!("talk-download-running", 13, assistant::SETTLE),
    talk_state!("talk-download-stopped", 16, assistant::SETTLE),
    talk_state!("talk-download-failed", 14, assistant::SETTLE),
    talk_state!("talk-download-no-space", 15, assistant::SETTLE),
    talk_state!("talk-download-old-processor", 23, assistant::SETTLE),
    scene(
        "assistant-sheet",
        assistant::SHEET,
        Themes::Every,
        assistant::sheet,
        &[],
    ),
    scene("empty", GOAL_SIZES, Themes::Both, nothing, &[]),
    scene("seo-low", LOW, Themes::Both, seo_deep, &[]),
    scene(
        "toast-over-chat",
        GOAL_SIZES,
        Themes::Both,
        toast_over_chat,
        HIDE_SESSIONS,
    ),
    scene(
        "toast-over-assistant",
        assistant::SIZES,
        Themes::Both,
        toast_over_assistant,
        assistant::SETTLE,
    ),
];
