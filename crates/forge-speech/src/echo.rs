use sonora::config::{EchoCanceller, EchoCanceller3Config};
use sonora::{AudioProcessing, Config, StreamConfig};

use crate::mouth::Mouth;
use crate::resample::Resampler;
use crate::sound::RATE;
use crate::voice::VOICE_RATE;

pub const PIECE: usize = RATE / 100;
const PLAYED: usize = VOICE_RATE / 100;

pub struct EchoRemover {
    canceller: AudioProcessing,
    played: Resampler,
    reference: Vec<f32>,
}

impl EchoRemover {
    pub fn new() -> Self {
        let config = Config {
            echo_canceller: Some(EchoCanceller::default()),
            ..Config::default()
        };
        let mut quick = EchoCanceller3Config::default();
        quick.ep_strength.default_gain = 0.6;
        quick
            .suppressor
            .dominant_nearend_detection
            .trigger_threshold = 4;
        let mono = StreamConfig::new(RATE as u32, 1);
        Self {
            canceller: AudioProcessing::builder()
                .config(config)
                .capture_config(mono)
                .render_config(mono)
                .echo_canceller3_config(quick)
                .build(),
            played: Resampler::new(VOICE_RATE as u32, RATE as u32),
            reference: Vec::new(),
        }
    }

    pub fn clean(&mut self, sound: &mut [f32; PIECE], mouth: &Mouth) {
        let mut played = [0.0; PLAYED];
        mouth.just_played(&mut played);
        self.played.push(&played, &mut self.reference);
        if self.reference.len() < PIECE {
            self.reference.resize(PIECE, 0.0);
        }
        let mut unused = [0.0; PIECE];
        let rendered = self
            .canceller
            .process_render_f32(&[&self.reference[..PIECE]], &mut [&mut unused]);
        self.reference.drain(..PIECE);
        let mut clean = [0.0; PIECE];
        let captured = self
            .canceller
            .process_capture_f32(&[&sound[..]], &mut [&mut clean]);
        if rendered.is_ok() && captured.is_ok() {
            *sound = clean;
        }
    }
}
