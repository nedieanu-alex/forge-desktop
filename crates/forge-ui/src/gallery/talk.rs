use forge_core::voice_pack::{VoicePackState, VoicePackView, VoicePart, VoicePartView};
use forge_voice::VoiceState;
use forge_voice::talk::{Ear, FakeTalk, Microphone};

use super::{Env, Step, assistant};
use crate::Shell;
use crate::ide::LayoutMode;
use crate::shell::talk::{SamplePage, SampleTalk};

pub(super) const MENU: &[Step] = &[
    Step::Frames(60),
    Step::Click("assistant.menu"),
    Step::Frames(60),
];
pub(super) const MICROPHONES: &[Step] = &[
    Step::Frames(60),
    Step::Click("assistant.menu"),
    Step::Frames(30),
    Step::Click("assistant.menu.microphone"),
    Step::Frames(60),
];
pub(super) const TYPE: &[Step] = &[
    Step::Frames(60),
    Step::Click("assistant.type"),
    Step::Frames(200),
];
pub(super) const COMPUTER: &[Step] = &[
    Step::Frames(60),
    Step::Click("assistant.voice.computer"),
    Step::Frames(30),
    Step::Scroll(20_000.0),
    Step::Frames(60),
];

const ASKED: &str = "Add pagination to the blog list, with tests.";
const LONG_NAME: &str = "Maximiliana Wolkenstein";
const LONG_ASKED: &str = "Add pagination to the blog list with tests, and while you are there look at why the first page takes so long on a phone, because my sister said it needs almost ten seconds before she can tap anything, and tell me first if that means changing the pictures.";

fn on_it() -> Vec<String> {
    [
        "On it.",
        "I put a team on that: one writes the code, one tests it, and a third checks both.",
    ]
    .map(str::to_owned)
    .into()
}

fn part(part: VoicePart, bytes: u64, have: u64) -> VoicePartView {
    VoicePartView {
        part,
        bytes,
        have,
        ready: bytes == have,
    }
}

fn pack(state: VoicePackState, have: u64, free: u64) -> VoicePackView {
    let words = 742_090_464;
    let voice = 294_989_104;
    let turns = 9_918_922;
    VoicePackView {
        state,
        parts: vec![
            part(VoicePart::Words, words, have.min(words)),
            part(
                VoicePart::Voice,
                voice,
                have.saturating_sub(words).min(voice),
            ),
            part(VoicePart::Turns, turns, 0),
        ],
        folder: "D:\\Forge data\\voice".into(),
        free_bytes: Some(free),
    }
}

const FREE: u64 = 212_000_000_000;

pub(super) fn state(shell: &mut Shell, env: &Env, index: usize) {
    let fake = FakeTalk::new();
    fake.set_microphones(
        [
            ("a", "Microphone (USB Audio Device)"),
            ("b", "Headset (WH-1000XM4 Hands-Free AG Audio)"),
        ]
        .map(|(id, name)| Microphone {
            id: id.to_owned(),
            name: name.to_owned(),
        })
        .into(),
    );
    let live = SampleTalk {
        ready: true,
        live: true,
        ..SampleTalk::default()
    };
    let base = |shell: &mut Shell, at: usize| assistant::state(shell, env, at);
    let speaking = |fake: &FakeTalk, begun: usize| {
        fake.voice.set_state(VoiceState::Speaking);
        fake.voice.set_level(0.7);
        fake.set_begun(begun);
    };
    let listening = |fake: &FakeTalk| fake.set_ear_level(0.6);
    let sample = match index {
        0 => {
            base(shell, assistant::DONE_WORK);
            listening(&fake);
            SampleTalk {
                hears: Some("Add pagination to the blog list, with".to_owned()),
                ..live
            }
        }
        1 => {
            base(shell, assistant::EMPTY);
            live
        }
        2 => {
            base(shell, assistant::THINKING);
            SampleTalk {
                asked: Some(ASKED.to_owned()),
                ..live
            }
        }
        3 => {
            base(shell, assistant::DONE_WORK);
            speaking(&fake, 1);
            SampleTalk {
                asked: Some(ASKED.to_owned()),
                says: on_it(),
                ..live
            }
        }
        4 => {
            base(shell, assistant::DONE_WORK);
            SampleTalk {
                muted: true,
                ..live
            }
        }
        5 => {
            base(shell, assistant::DONE_WORK);
            SampleTalk {
                ready: true,
                ended: true,
                ..SampleTalk::default()
            }
        }
        6 => {
            base(shell, assistant::NEEDS_YOU);
            speaking(&fake, 3);
            SampleTalk {
                says: [
                    "The tests pass.",
                    "I would like to push the branch to GitHub.",
                    "Can you check it?",
                ]
                .map(str::to_owned)
                .into(),
                ..live
            }
        }
        7 | 8 | 12 | 25 => {
            shell.set_layout_mode(if index == 8 {
                LayoutMode::Ide
            } else {
                LayoutMode::Agentic
            });
            base(shell, assistant::DONE_WORK);
            if index == 7 {
                speaking(&fake, 2);
            } else {
                listening(&fake);
            }
            SampleTalk {
                bar: true,
                muted: index == 12,
                hears: (index == 8).then(|| "Looks good. Call me when it is done".to_owned()),
                says: if index == 7 {
                    [
                        "Here it is.",
                        "Two of them are working.",
                        "I will stay down here, just talk to me.",
                    ]
                    .map(str::to_owned)
                    .into()
                } else {
                    Vec::new()
                },
                ..live
            }
        }
        9 => {
            base(shell, assistant::DONE_WORK);
            listening(&fake);
            SampleTalk {
                name: Some(LONG_NAME.to_owned()),
                hears: Some(LONG_ASKED.to_owned()),
                ..live
            }
        }
        10 | 13..=16 | 22 | 23 => {
            base(shell, assistant::EMPTY);
            shell.set_processor_too_old(index == 23);
            SampleTalk {
                page: SamplePage::Setup,
                system_drive: index == 22,
                pack: Some(match index {
                    10 | 23 => pack(VoicePackState::Missing, 0, FREE),
                    22 => VoicePackView {
                        folder: "C:\\Forge\\voice".into(),
                        ..pack(VoicePackState::Missing, 0, FREE)
                    },
                    13 => pack(VoicePackState::Downloading, 430_000_000, FREE),
                    14 => pack(
                        VoicePackState::Failed(
                            "The download was cut off. Press Download to continue.".to_owned(),
                        ),
                        430_000_000,
                        FREE,
                    ),
                    15 => pack(VoicePackState::Missing, 0, 310_000_000),
                    _ => pack(VoicePackState::Stopped, 801_000_000, FREE),
                }),
                ..SampleTalk::default()
            }
        }
        11 => {
            base(shell, assistant::DONE_WORK);
            speaking(&fake, 1);
            SampleTalk {
                page: SamplePage::Voices,
                ..live
            }
        }
        17 => {
            base(shell, assistant::DONE_WORK);
            SampleTalk {
                ended: true,
                ready: true,
                problem: Some(
                    "The part of Forge that listens and speaks stopped. Press the ball to start it again."
                        .to_owned(),
                ),
                ..SampleTalk::default()
            }
        }
        18 => {
            base(shell, assistant::DONE_WORK);
            SampleTalk {
                page: SamplePage::Voices,
                ..SampleTalk::default()
            }
        }
        26 => {
            base(shell, assistant::DONE_WORK);
            listening(&fake);
            SampleTalk {
                aside: true,
                ..live
            }
        }
        19 => {
            base(shell, assistant::DONE_WORK);
            speaking(&fake, 4);
            SampleTalk {
                asked: Some(LONG_ASKED.to_owned()),
                says: assistant::LONG_SPOKEN.map(str::to_owned).into(),
                ..live
            }
        }
        _ => {
            base(shell, assistant::DONE_WORK);
            live
        }
    };
    shell.open_sample_talk(sample, Box::new(fake.clone()));
    match index {
        20 => fake.set_ear(Ear::Trouble(
            "Windows does not let Forge use the microphone. Turn on Settings > Privacy > Microphone > \"Let desktop apps access your microphone\".".to_owned(),
        )),
        24 | 25 => fake.set_sound_trouble(Some(
            "No loudspeaker or headphones could be used. Connect one and Forge will speak by itself."
                .to_owned(),
        )),
        21 => shell.open_settings(crate::settings::Page::General),
        _ => {}
    }
}
