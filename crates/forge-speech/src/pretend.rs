use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::brain::{Brain, Hears, Sense, Speaks};
use crate::fault::{Fault, Result};
use crate::sound::RATE;
use crate::turns::speech::WINDOW;
use crate::voice::{FRAME, VOICE_RATE};

pub const TONE: f32 = 0.3;
pub const LETTER: usize = VOICE_RATE / 20;
const LOUD: f32 = 0.02;
const WORD: usize = RATE / 4;

struct Loud;

impl Sense for Loud {
    fn speech(&mut self, window: &[f32; WINDOW]) -> f32 {
        let power = window.iter().map(|v| v * v).sum::<f32>() / WINDOW as f32;
        if power.sqrt() > LOUD { 0.95 } else { 0.02 }
    }

    fn rest(&mut self) {}
}

struct Counts {
    loud: usize,
    finished: Arc<AtomicBool>,
}

impl Hears for Counts {
    fn begin(&mut self) -> Result<()> {
        self.loud = 0;
        Ok(())
    }

    fn hear(&mut self, sound: &[f32]) -> Result<String> {
        self.loud += sound.iter().filter(|v| v.abs() > LOUD).count();
        Ok(vec!["word"; self.loud / WORD].join(" "))
    }

    fn finish(&mut self) -> Result<String> {
        self.hear(&[])
    }

    fn is_finished(&mut self, _sound: &[f32]) -> Result<bool> {
        Ok(self.finished.load(Ordering::Relaxed))
    }
}

struct Hums;

impl Speaks for Hums {
    fn choose(&mut self, _voice: &str) -> Result<()> {
        Ok(())
    }

    fn say(&mut self, text: &str, out: &mut (dyn FnMut(&[f32]) -> bool + Send)) -> Result<()> {
        if text == "fail" {
            return Err(Fault::Thread("the voice"));
        }
        let sound: Vec<f32> = (0..text.len() * LETTER)
            .map(|i| (std::f32::consts::TAU * 200.0 * i as f32 / VOICE_RATE as f32).sin() * TONE)
            .collect();
        for frame in sound.chunks(FRAME) {
            if !out(frame) {
                break;
            }
        }
        Ok(())
    }
}

pub fn brain(finished: Arc<AtomicBool>) -> impl FnOnce(&Path, &str) -> Result<Brain> {
    |_, _| {
        Ok(Brain {
            sense: Box::new(Loud),
            hears: Box::new(Counts { loud: 0, finished }),
            speaks: Box::new(Hums),
        })
    }
}
