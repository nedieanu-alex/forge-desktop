use std::sync::atomic::{AtomicU32, Ordering};

use egui::{Align2, pos2, vec2};
use forge_core::agent::{AgentMode, SessionStatus, TurnId};
use forge_core::alone::{Alone, AloneEnd, AloneReport, SetAside};
use forge_core::engine::{EngineErrorKind, EngineEvent, ToolSummary, TurnEnd};
use forge_core::ipc_session::{ASSISTANT_TITLE, AssistantDay, AssistantView, AssistantWork};
use forge_core::{ProjectId, SessionId, now_ms};
use forge_voice::{FakeSpeaker, Speaker, VoiceChoice, VoiceInfo, VoiceState};

use super::data::{Feed, row};
use super::{Env, Size, Step};
use crate::Shell;
use crate::agent::state::TranscriptLoad;
use crate::assistant::shape::{Place, REACH, Shape};
use crate::assistant::{Mood, VoicePrefs};
use crate::theme::{Theme, font_regular};

pub(super) const SIZES: &[Size] = &[(1440, 900), (760, 700)];
pub(super) const SETTLE: &[Step] = &[Step::Frames(260)];
pub(super) const THINKING: usize = 2;
pub(super) const WORKING: usize = 3;
pub(super) const NEEDS_YOU: usize = 7;
pub(super) const EMPTY: usize = 10;
pub(super) const DONE_WORK: usize = 15;
pub(super) const LONG_SPOKEN: [&str; 7] = [
    "The audit is back.",
    "The site is healthy overall, with three things worth fixing first.",
    "Four pages share one title, the sitemap lists twelve pages that are gone, and the picture on the first page is almost two megabytes.",
    "I started one chat that writes a title for each of the four pages.",
    "A second one removes the dead links from the sitemap and checks the rest.",
    "I left the picture alone, because a smaller one changes how the page looks.",
    "Both work in their own copy of the project, so nothing you have open changes, and I will ask before anything is merged.",
];
pub(super) const CHAT: SessionId = SessionId(90);
const NIGHT: i64 = 1_797_289_800_000;
const NOTES: &str = "# Notes

- Wants short answers.
- Pushes are fine after the tests pass.

## Not finished

- The picture on the first page is still 1.8 MB.";
const EARLIER: [(&str, &str); 2] = [
    (
        "What is on the board today?",
        "Three cards. Two are in progress: the login page and the sitemap. One waits for you, because it needs a decision about the picture on the first page.",
    ),
    (
        "Start the login page and tell me when it is done",
        "I started a chat for the login page in the shop project. It works in its own copy, so your files stay as they are until you merge.",
    ),
];
const ASKED: &str = "Check the site and fix the title tags";
const ANSWER: &str = "I started a quick audit of example.com and a chat that fixes the title tags. I will tell you when they are done.";
const LONG: &str = "The audit is back. The site is healthy overall, with three things worth fixing first.

## Fix first

- **Four pages share one title.** `/pricing`, `/plans`, `/teams` and `/enterprise` all say \"Acme\".
- **The sitemap lists 12 removed pages.** Search engines still visit them and get a 404.
- **The hero image is 1.8 MB.** It is the slowest part of the first view on a phone.

## What I did

1. Started **Fix the title tags**, which writes a title for each of the four pages.
2. Started **Clean the sitemap**, which removes the dead links and checks the rest.
3. Left the hero image alone, because it changes how the page looks.

```html
<title>Pricing for small teams | Acme</title>
```

Both chats work in their own copy of the project, so nothing you have open changes. I will tell you when they end, and I will ask before anything is merged.

If you want the hero image done too, say so and I will start a third chat for it.";

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum State {
    Resting,
    Listening,
    Thinking,
    Working,
    Quiet,
    Middle,
    Loud,
    NeedsYou,
    Failed,
    NoProject,
    Empty,
    NoEngine,
    Full,
    NoVoice,
    Stopped,
    Done,
    Days,
    Alone,
    Report,
}

const STATES: [State; 19] = [
    State::Resting,
    State::Listening,
    State::Thinking,
    State::Working,
    State::Quiet,
    State::Middle,
    State::Loud,
    State::NeedsYou,
    State::Failed,
    State::NoProject,
    State::Empty,
    State::NoEngine,
    State::Full,
    State::NoVoice,
    State::Stopped,
    State::Done,
    State::Days,
    State::Alone,
    State::Report,
];

fn work(session: i64, title: &str, outcome: Option<TurnEnd>, minutes: i64) -> AssistantWork {
    AssistantWork {
        session: SessionId(session),
        project: ProjectId(1),
        title: title.to_owned(),
        running: outcome.is_none(),
        ended_ms: outcome.is_some().then(|| now_ms() - minutes * 60_000),
        outcome,
    }
}

fn some_work() -> Vec<AssistantWork> {
    let done = TurnEnd::Completed { exit_code: Some(0) };
    vec![
        work(1, "Fix the title tags", None, 0),
        work(11, "Remove dead links from the sitemap", None, 0),
        work(12, "Update the changelog", Some(done), 4),
    ]
}

fn much_work() -> Vec<AssistantWork> {
    let mut rows = some_work();
    rows.push(work(
        13,
        "Move the pager into the shared kit and keep the old links",
        None,
        0,
    ));
    rows.push(work(
        14,
        "Upgrade dependencies",
        Some(TurnEnd::Failed {
            kind: EngineErrorKind::BackendUnavailable,
        }),
        12,
    ));
    rows.push(work(15, "Dark mode", Some(TurnEnd::Interrupted), 55));
    for n in 0..34 {
        rows.push(work(
            20 + n,
            &format!("Clean page {} of the sitemap", n + 1),
            Some(TurnEnd::Completed { exit_code: Some(0) }),
            70 + 9 * n,
        ));
    }
    rows
}

pub(super) fn state(shell: &mut Shell, _: &Env, index: usize) {
    let at = STATES[index];
    let speaker = FakeSpeaker::new();
    speaker.set_voices(
        [
            ("david", "Microsoft David", "en-US"),
            ("zira", "Microsoft Zira", "en-US"),
            ("mark", "Microsoft Mark", "en-US"),
            ("hazel", "Microsoft Hazel", "en-GB"),
            ("george", "Microsoft George", "en-GB"),
        ]
        .map(|(id, name, language)| VoiceInfo {
            id: id.to_owned(),
            name: name.to_owned(),
            language: language.to_owned(),
        })
        .into(),
    );
    if at == State::NoVoice {
        speaker.set_state(VoiceState::Unavailable(
            "No sound output was found. Connect speakers or headphones, then try again.".to_owned(),
        ));
    }
    let loudest = match at {
        State::Quiet => Some(0.25),
        State::Middle => Some(0.6),
        State::Loud => Some(1.0),
        _ => None,
    };
    match loudest {
        Some(loudest) => shell.set_speaker(Box::new(Talking {
            loudest,
            asked: AtomicU32::new(0),
        })),
        None => shell.set_speaker(Box::new(speaker)),
    }
    chat(shell, at);
    let work = match at {
        State::Working | State::Middle | State::NeedsYou | State::Done => some_work(),
        State::Full => much_work(),
        State::Alone => some_work(),
        _ => Vec::new(),
    };
    let session = (at != State::NoProject && at != State::Empty).then_some(CHAT);
    shell.open_sample_assistant(
        AssistantView {
            session,
            running: false,
            work,
            days: (1..12)
                .map(|day| AssistantDay {
                    session: SessionId(CHAT.0 - day),
                    started_ms: NIGHT - day * 86_400_000,
                })
                .collect(),
            alone: (at == State::Alone).then(|| {
                let mut alone = Alone::new(NIGHT, 80, Some(12));
                alone.put_aside(aside("Buy the domain acme.dev"));
                Box::new(alone)
            }),
            report: (at == State::Report).then(|| Box::new(report())),
            ..AssistantView::default()
        },
        VoicePrefs::default(),
        (at == State::Stopped).then_some("Stopped"),
    );
}

fn aside(what: &str) -> SetAside {
    SetAside {
        session: SessionId(1),
        title: "Fix the title tags".to_owned(),
        what: what.to_owned(),
        at_ms: NIGHT + what.len() as i64,
    }
}

fn report() -> AloneReport {
    AloneReport {
        since_ms: NIGHT,
        ended_ms: NIGHT + 28_500_000,
        end: AloneEnd::Finished,
        words: "The four pages have their own titles now, and the sitemap has no dead links left. The changelog has both. I could not make the picture smaller without changing how the page looks, so I left it for you.".to_owned(),
        work: much_work().into_iter().filter(|work| !work.running).take(5).collect(),
        aside: vec![
            aside("git push origin main"),
            aside("Should the picture on the first page get smaller, even if it looks a little softer on large screens?"),
        ],
        more: 0,
        usage_from: Some(12),
        usage_to: Some(64),
        pauses: 1,
    }
}

pub(super) fn notes(shell: &mut Shell, _: &Env) {
    shell.open_sample_notes(NOTES);
}

fn chat(shell: &mut Shell, at: State) {
    if at == State::NeedsYou {
        shell.open_sample_approvals();
    }
    let state = shell.agent_state_mut();
    let mut own = row(CHAT.0, ASSISTANT_TITLE, SessionStatus::Idle, 0);
    own.checkpoint = None;
    state.sessions.push(own);
    match at {
        State::NoProject => {
            let open = state.project.take();
            state.recent_projects = open.into_iter().collect();
            return;
        }
        State::NoEngine => {
            for engine in &mut state.engines {
                engine.installed = false;
            }
        }
        State::Empty => return,
        _ => {}
    }
    let own = state.ui_for(CHAT);
    own.transcript_load = TranscriptLoad::Loaded;
    if at == State::Listening {
        own.draft = "And add a note about it to the changelog".to_owned();
    }
    let mut feed = Feed::new(CHAT, 4_000);
    if at == State::Days {
        for (turn, (asked, answer)) in EARLIER.into_iter().enumerate() {
            let turn = 10 + turn as u32;
            feed.start(turn, AgentMode::Build, None, asked);
            feed.engine(&EngineEvent::ToolCallStarted {
                id: format!("t{turn}"),
                name: "mcp__forge__forge_do".to_owned(),
                input_summary: ToolSummary::truncate("{\"action\":\"planner.task.create\"}"),
            });
            feed.text(answer);
            feed.end(turn, TurnEnd::Completed { exit_code: Some(0) });
        }
    }
    feed.start(1, AgentMode::Build, None, ASKED);
    match at {
        State::Thinking => {}
        State::Working => {
            feed.text("I will look at the pages first, then start the work.");
            feed.engine(&EngineEvent::ToolCallStarted {
                id: "a".to_owned(),
                name: "mcp__forge__forge_do".to_owned(),
                input_summary: ToolSummary::truncate("{\"action\":\"seo.audit.run\",\"input\":{}}"),
            });
        }
        State::Failed => {
            feed.text("I could not reach the site.");
            feed.end(
                1,
                TurnEnd::Failed {
                    kind: EngineErrorKind::BackendUnavailable,
                },
            );
        }
        State::Stopped => {
            feed.text("I will look at the pages first, then start the work.");
            feed.end(1, TurnEnd::Interrupted);
        }
        State::Full => {
            feed.text(LONG);
            feed.end(1, TurnEnd::Completed { exit_code: Some(0) });
        }
        _ => {
            feed.text(ANSWER);
            feed.end(1, TurnEnd::Completed { exit_code: Some(0) });
        }
    }
    feed.apply(state);
    let own = state.ui_for(CHAT);
    match at {
        State::Thinking | State::Working => {
            own.running_turn = Some(TurnId(1));
            own.running_since_ms = Some(now_ms().max(0) as u64 - 12_000);
        }
        State::Failed => {
            own.last_error =
                Some("The network did not answer. Check it, then send again.".to_owned());
        }
        _ => {}
    }
}

struct Talking {
    loudest: f32,
    asked: AtomicU32,
}

impl Speaker for Talking {
    fn say(&mut self, _: String) {}

    fn stop(&mut self) {}

    fn choose(&mut self, _: VoiceChoice) {}

    fn voices(&self) -> Vec<VoiceInfo> {
        Vec::new()
    }

    fn state(&self) -> VoiceState {
        VoiceState::Speaking
    }

    fn level(&self) -> f32 {
        let asked = self.asked.fetch_add(1, Ordering::Relaxed);
        self.loudest * voice(f64::from(asked) / 240.0)
    }
}

pub(super) const SHEET: &[Size] = &[(1440, 900)];
const FRAMES: usize = 8;
const FRAME_GAP: f64 = 1.0 / 15.0;

pub(super) fn sheet(shell: &mut Shell, _: &Env, _: usize) {
    shell.open_shape_sheet();
}

fn voice(at: f64) -> f32 {
    let word = (at * 1.9).fract();
    if word > 0.82 {
        return 0.0;
    }
    let syllable = (at * 5.2 * std::f64::consts::TAU / 2.0).sin().abs();
    (0.06 + 0.94 * syllable * (0.72 + 0.28 * (at * 2.3).sin())) as f32
}

pub(crate) fn show_sheet(ui: &egui::Ui, theme: &Theme) {
    let area = ui.max_rect();
    let columns = 4;
    let cell = vec2(area.width() / columns as f32, area.height() / 4.0);
    let place = |column: usize, line: usize, columns: usize| Place {
        centre: pos2(
            area.left() + area.width() / columns as f32 * (column as f32 + 0.5),
            area.top() + cell.y * (line as f32 + 0.5),
        ),
        radius: (cell.y / (2.0 * REACH) - theme.space.s6)
            .min(area.width() / columns as f32 / (2.0 * REACH) - theme.space.s6),
    };
    let label = |at: Place, text: &str| {
        ui.painter().text(
            at.centre + vec2(0.0, at.radius * REACH),
            Align2::CENTER_CENTER,
            text,
            font_regular(theme.text.small),
            theme.colors.text_muted,
        );
    };
    let play = |shape: &mut Shape, until: f64, mood: &dyn Fn(f64) -> Mood| {
        let mut at = 0.0;
        while at < until {
            shape.advance(mood(at), at, false);
            at += 1.0 / 60.0;
        }
    };
    for frame in 0..FRAMES {
        let at = 2.0 + frame as f64 * FRAME_GAP;
        let mut shape = Shape::default();
        play(&mut shape, at, &|now| Mood::Speaking { level: voice(now) });
        let spot = place(frame % columns, frame / columns, columns);
        shape.paint(ui.painter(), spot, theme);
        label(
            spot,
            &format!("{} ms", (frame as f64 * FRAME_GAP * 1000.0).round()),
        );
    }
    let moods = [
        ("Resting", Mood::Resting),
        ("Listening", Mood::Listening { level: 0.0 }),
        ("Thinking", Mood::Thinking),
        (
            "Working, 1",
            Mood::Working {
                running: 1,
                own_turn: true,
            },
        ),
        (
            "Working, 3",
            Mood::Working {
                running: 3,
                own_turn: true,
            },
        ),
        (
            "Working, chats only",
            Mood::Working {
                running: 3,
                own_turn: false,
            },
        ),
        ("Needs you", Mood::NeedsYou),
        ("Failed", Mood::Failed),
    ];
    for (index, (name, mood)) in moods.into_iter().enumerate() {
        let mut shape = Shape::default();
        play(&mut shape, 2.0, &|_| mood);
        let spot = place(index % columns, 2 + index / columns, columns);
        shape.paint(ui.painter(), spot, theme);
        label(spot, name);
    }
}
