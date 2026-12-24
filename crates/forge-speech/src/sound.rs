use std::sync::Arc;

use realfft::num_complex::Complex32;
use realfft::{RealFftPlanner, RealToComplex};

pub const RATE: usize = 16_000;
pub const MELS: usize = 128;
pub const HOP: usize = 160;
pub const BINS: usize = FFT / 2 + 1;
const FFT: usize = 512;
const WINDOW: usize = 400;
const PREEMPHASIS: f32 = 0.97;

pub fn mel_bank(mels: usize, fft: usize) -> Vec<Vec<f32>> {
    let linear = 200.0 / 3.0;
    let step = 6.4f64.ln() / 27.0;
    let to_hz = |mel: f64| {
        if mel < 15.0 {
            mel * linear
        } else {
            1000.0 * ((mel - 15.0) * step).exp()
        }
    };
    let top = 15.0 + 8f64.ln() / step;
    let edges: Vec<f64> = (0..mels + 2)
        .map(|i| to_hz(top * i as f64 / (mels + 1) as f64))
        .collect();
    edges
        .windows(3)
        .map(|edge| {
            (0..=fft / 2)
                .map(|bin| {
                    let hz = bin as f64 * RATE as f64 / fft as f64;
                    let up = (hz - edge[0]) / (edge[1] - edge[0]);
                    let down = (edge[2] - hz) / (edge[2] - edge[1]);
                    (up.min(down).max(0.0) * 2.0 / (edge[2] - edge[0])) as f32
                })
                .collect()
        })
        .collect()
}

pub struct Band {
    from: usize,
    weights: Vec<f32>,
}

impl Band {
    pub fn new(row: &[f32]) -> Self {
        let from = row.iter().position(|w| *w != 0.0).unwrap_or(0);
        let to = row
            .iter()
            .rposition(|w| *w != 0.0)
            .map_or(from, |at| at + 1);
        Self {
            from,
            weights: row[from..to].to_vec(),
        }
    }

    pub fn energy(&self, spectrum: &[Complex32]) -> f32 {
        self.weights
            .iter()
            .zip(&spectrum[self.from..])
            .map(|(w, c)| w * c.norm_sqr())
            .sum()
    }
}

pub struct Mels {
    fft: Arc<dyn RealToComplex<f32>>,
    window: Vec<f32>,
    bank: Arc<[Band]>,
    held: Vec<f32>,
    last: f32,
    input: Vec<f32>,
    spectrum: Vec<Complex32>,
}

impl Mels {
    pub fn new(bank: Arc<[Band]>) -> Self {
        let fft = RealFftPlanner::<f32>::new().plan_fft_forward(FFT);
        let window = (0..WINDOW)
            .map(|i| 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / (WINDOW - 1) as f32).cos())
            .collect();
        let spectrum = fft.make_output_vec();
        Self {
            fft,
            window,
            bank,
            held: vec![0.0; WINDOW / 2],
            last: 0.0,
            input: vec![0.0; FFT],
            spectrum,
        }
    }

    pub fn push(&mut self, sound: &[f32], frames: &mut Vec<[f32; MELS]>) {
        for sample in sound {
            self.held.push(sample - PREEMPHASIS * self.last);
            self.last = *sample;
        }
        let pad = (FFT - WINDOW) / 2;
        let mut at = 0;
        while at + WINDOW <= self.held.len() {
            self.input.fill(0.0);
            for (i, w) in self.window.iter().enumerate() {
                self.input[pad + i] = self.held[at + i] * w;
            }
            let mut frame = [0.0; MELS];
            if self
                .fft
                .process(&mut self.input, &mut self.spectrum)
                .is_ok()
            {
                for (out, band) in frame.iter_mut().zip(self.bank.iter()) {
                    *out = (band.energy(&self.spectrum) + 2f32.powi(-24)).ln();
                }
            }
            frames.push(frame);
            at += HOP;
        }
        self.held.drain(..at);
    }
}
