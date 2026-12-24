use std::path::Path;
use std::sync::Arc;

use crate::fault::Result;
use crate::maths::{dot, sigmoid};
use crate::tensors::Tensors;

pub const WINDOW: usize = 512;
const CONTEXT: usize = 64;
const MIRRORED: usize = 64;
const KERNEL: usize = 256;
const HOP: usize = 128;
const BINS: usize = KERNEL / 2 + 1;
const FRAMES: usize = (CONTEXT + WINDOW + MIRRORED - KERNEL) / HOP + 1;
const HIDDEN: usize = 128;

struct Conv {
    weight: Vec<f32>,
    bias: Vec<f32>,
    from: usize,
    stride: usize,
}

impl Conv {
    fn load(file: &Tensors, name: &str, from: usize, to: usize, stride: usize) -> Result<Self> {
        Ok(Self {
            weight: file.floats(&format!("{name}.weight"), &[to, from, 3])?,
            bias: file.floats(&format!("{name}.bias"), &[to])?,
            from,
            stride,
        })
    }

    fn run(&self, x: &[f32]) -> Vec<f32> {
        let frames = x.len() / self.from;
        let mut out = Vec::new();
        for (kernels, bias) in self.weight.chunks_exact(self.from * 3).zip(&self.bias) {
            for at in (0..frames).step_by(self.stride) {
                let mut sum = *bias;
                for (kernel, row) in kernels
                    .as_chunks::<3>()
                    .0
                    .iter()
                    .zip(x.chunks_exact(frames))
                {
                    for (k, weight) in kernel.iter().enumerate() {
                        if let Some(value) = (at + k).checked_sub(1).and_then(|t| row.get(t)) {
                            sum += weight * value;
                        }
                    }
                }
                out.push(sum.max(0.0));
            }
        }
        out
    }
}

pub struct SpeechModel {
    waves: Vec<f32>,
    convs: [Conv; 4],
    input: Vec<f32>,
    input_bias: Vec<f32>,
    state: Vec<f32>,
    state_bias: Vec<f32>,
    out: Vec<f32>,
    out_bias: f32,
}

impl SpeechModel {
    pub fn load(path: &Path) -> Result<Self> {
        let file = Tensors::open(path)?;
        Ok(Self {
            waves: file.floats("stft_conv.weight", &[2 * BINS, 1, KERNEL])?,
            convs: [
                Conv::load(&file, "conv1", BINS, 128, 1)?,
                Conv::load(&file, "conv2", 128, 64, 2)?,
                Conv::load(&file, "conv3", 64, 64, 2)?,
                Conv::load(&file, "conv4", 64, HIDDEN, 1)?,
            ],
            input: file.floats("lstm_cell.weight_ih", &[4 * HIDDEN, HIDDEN])?,
            input_bias: file.floats("lstm_cell.bias_ih", &[4 * HIDDEN])?,
            state: file.floats("lstm_cell.weight_hh", &[4 * HIDDEN, HIDDEN])?,
            state_bias: file.floats("lstm_cell.bias_hh", &[4 * HIDDEN])?,
            out: file.floats("final_conv.weight", &[1, HIDDEN, 1])?,
            out_bias: file.floats("final_conv.bias", &[1])?[0],
        })
    }
}

pub struct SpeechChance {
    model: Arc<SpeechModel>,
    context: [f32; CONTEXT],
    hidden: Vec<f32>,
    cell: Vec<f32>,
}

impl SpeechChance {
    pub fn new(model: Arc<SpeechModel>) -> Self {
        Self {
            model,
            context: [0.0; CONTEXT],
            hidden: vec![0.0; HIDDEN],
            cell: vec![0.0; HIDDEN],
        }
    }

    pub fn hear(&mut self, window: &[f32; WINDOW]) -> f32 {
        let model = &self.model;
        let mut sound = Vec::with_capacity(CONTEXT + WINDOW + MIRRORED);
        sound.extend(self.context);
        sound.extend(window);
        sound.extend(window.iter().rev().skip(1).take(MIRRORED));
        self.context.copy_from_slice(&window[WINDOW - CONTEXT..]);

        let mut x = vec![0.0; BINS * FRAMES];
        for frame in 0..FRAMES {
            let piece = &sound[frame * HOP..][..KERNEL];
            for bin in 0..BINS {
                let wave = |row: usize| dot(&model.waves[row * KERNEL..][..KERNEL], piece);
                x[bin * FRAMES + frame] = wave(bin).hypot(wave(BINS + bin));
            }
        }
        for conv in &model.convs {
            x = conv.run(&x);
        }
        let gates: Vec<f32> = (0..4 * HIDDEN)
            .map(|row| {
                dot(&model.input[row * HIDDEN..][..HIDDEN], &x)
                    + dot(&model.state[row * HIDDEN..][..HIDDEN], &self.hidden)
                    + model.input_bias[row]
                    + model.state_bias[row]
            })
            .collect();
        for k in 0..HIDDEN {
            let [i, f, g, o] = [0, 1, 2, 3].map(|gate| gates[gate * HIDDEN + k]);
            self.cell[k] = sigmoid(f) * self.cell[k] + sigmoid(i) * g.tanh();
            self.hidden[k] = sigmoid(o) * self.cell[k].tanh();
        }
        let sum: f32 = self
            .hidden
            .iter()
            .zip(&model.out)
            .map(|(h, w)| h.max(0.0) * w)
            .sum();
        sigmoid(sum + model.out_bias)
    }
}
