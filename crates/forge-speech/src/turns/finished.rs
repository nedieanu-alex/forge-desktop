use std::path::Path;
use std::sync::Arc;

use realfft::{RealFftPlanner, RealToComplex};
use xn::{CPU, CpuDevice, Tensor};

use crate::fault::Result;
use crate::maths::{exp, sigmoid, softmax};
use crate::onnx::Onnx;
use crate::sound::{Band, HOP, RATE, mel_bank};

pub const HEARD: usize = 8 * RATE;
const FFT: usize = 400;
const MELS: usize = 80;
const FRAMES: usize = HEARD / HOP;
const STEPS: usize = FRAMES / 2;
const WIDTH: usize = 384;
const HEADS: usize = 6;
const HEAD: usize = WIDTH / HEADS;

type Grid = Tensor<f32, CpuDevice>;

struct Names {
    weights: [&'static str; 6],
    places: [&'static str; 16],
}

const LAYERS: [Names; 4] = [
    Names {
        weights: ["val_17", "val_25", "val_32", "val_75", "val_79", "val_88"],
        places: [
            "layer_norm",
            "val_18",
            "linear_1",
            "val_33",
            "transpose_2",
            "val_64",
            "val_67",
            "val_68",
            "val_69",
            "scaled_dot_product_attention",
            "_unsafe_view",
            "val_76",
            "layer_norm_1",
            "val_80",
            "gelu_2",
            "val_89",
        ],
    },
    Names {
        weights: [
            "val_92", "val_100", "val_107", "val_148", "val_152", "val_161",
        ],
        places: [
            "layer_norm_2",
            "val_93",
            "linear_7",
            "val_108",
            "transpose_6",
            "val_137",
            "val_140",
            "val_141",
            "val_142",
            "scaled_dot_product_attention_1",
            "_unsafe_view_1",
            "val_149",
            "layer_norm_3",
            "val_153",
            "gelu_3",
            "val_162",
        ],
    },
    Names {
        weights: [
            "val_165", "val_173", "val_180", "val_221", "val_225", "val_234",
        ],
        places: [
            "layer_norm_4",
            "val_166",
            "linear_13",
            "val_181",
            "transpose_10",
            "val_210",
            "val_213",
            "val_214",
            "val_215",
            "scaled_dot_product_attention_2",
            "_unsafe_view_2",
            "val_222",
            "layer_norm_5",
            "val_226",
            "gelu_4",
            "val_235",
        ],
    },
    Names {
        weights: [
            "val_238", "val_246", "val_253", "val_294", "val_298", "val_307",
        ],
        places: [
            "layer_norm_6",
            "val_239",
            "linear_19",
            "val_254",
            "transpose_14",
            "val_283",
            "val_286",
            "val_287",
            "val_288",
            "scaled_dot_product_attention_3",
            "_unsafe_view_3",
            "val_295",
            "layer_norm_7",
            "val_299",
            "gelu_5",
            "val_308",
        ],
    },
];

#[derive(Clone, Copy)]
struct Steps {
    scale: f32,
    zero: f32,
}

impl Steps {
    fn load(file: &Onnx, name: &str) -> Result<Self> {
        Ok(Self {
            scale: file.number(&format!("{name}_scale"))?,
            zero: file.number(&format!("{name}_zero_point"))?,
        })
    }

    fn round(self, x: &mut [f32]) {
        for v in x {
            let step = ((*v / self.scale).round_ties_even() + self.zero).clamp(0.0, 255.0);
            *v = (step - self.zero) * self.scale;
        }
    }
}

struct Norm {
    weight: Vec<f32>,
    bias: Vec<f32>,
}

impl Norm {
    fn load(file: &Onnx, name: &str, width: usize) -> Result<Self> {
        Ok(Self {
            weight: file.floats(&format!("{name}.weight"), &[width])?,
            bias: file.floats(&format!("{name}.bias"), &[width])?,
        })
    }

    fn run(&self, x: &[f32]) -> Vec<f32> {
        let mut out = x.to_vec();
        for row in out.chunks_exact_mut(self.weight.len()) {
            let n = row.len() as f32;
            let mean = row.iter().sum::<f32>() / n;
            let var = row.iter().map(|v| (v - mean) * (v - mean)).sum::<f32>() / n;
            let scale = 1.0 / (var + 1e-5).sqrt();
            for ((v, w), b) in row.iter_mut().zip(&self.weight).zip(&self.bias) {
                *v = (*v - mean) * scale * w + b;
            }
        }
        out
    }
}

fn grid(values: Vec<f32>, dims: (usize, usize)) -> xn::Result<Grid> {
    Tensor::from_vec(values, dims, &CPU)
}

fn add_bias(x: &mut [f32], bias: &[f32]) {
    for row in x.chunks_exact_mut(bias.len()) {
        for (v, b) in row.iter_mut().zip(bias) {
            *v += b;
        }
    }
}

#[inline(always)]
fn erf(x: f32) -> f32 {
    let t = 1.0 / (1.0 + 0.5 * x.abs());
    let tail = [
        0.170_872_77,
        -0.822_152_23,
        1.488_515_9,
        -1.135_204,
        0.278_868_07,
        -0.186_288_06,
        0.096_784_18,
        0.374_091_96,
        1.000_023_7,
    ]
    .iter()
    .fold(0.0, |sum: f32, c| sum * t + c);
    let rest = t * exp(-x * x - 1.265_512_2 + t * tail);
    if x >= 0.0 { 1.0 - rest } else { rest - 1.0 }
}

fn gelu(x: &mut [f32]) {
    for v in x {
        *v *= 0.5 * (1.0 + erf(*v * std::f32::consts::FRAC_1_SQRT_2));
    }
}

fn heads(x: &[f32], split: bool) -> Vec<f32> {
    let time = x.len() / WIDTH;
    let mut out = vec![0.0; x.len()];
    for t in 0..time {
        for h in 0..HEADS {
            let (flat, deep) = (t * WIDTH + h * HEAD, (h * time + t) * HEAD);
            let (from, to) = if split { (flat, deep) } else { (deep, flat) };
            out[to..to + HEAD].copy_from_slice(&x[from..from + HEAD]);
        }
    }
    out
}

struct Layer {
    attention_norm: Norm,
    feed_norm: Norm,
    weights: [Grid; 6],
    query_bias: Vec<f32>,
    value_bias: Vec<f32>,
    out_bias: Vec<f32>,
    up_bias: Vec<f32>,
    down_bias: Vec<f32>,
    places: [Steps; 16],
}

impl Layer {
    fn load(file: &Onnx, index: usize, names: &Names) -> Result<Self> {
        let at = format!("inner.encoder.layers.{index}");
        let weight = |which: usize| -> Result<Grid> {
            let dims = match which {
                4 => (WIDTH, 4 * WIDTH),
                5 => (4 * WIDTH, WIDTH),
                _ => (WIDTH, WIDTH),
            };
            let values = file.quantized(names.weights[which], &[dims.0, dims.1], false)?;
            Ok(grid(values, dims)?)
        };
        let bias = |name: &str, width| file.floats(&format!("{at}.{name}.bias"), &[width]);
        let mut places = [Steps {
            scale: 1.0,
            zero: 0.0,
        }; 16];
        for (place, name) in places.iter_mut().zip(names.places) {
            *place = Steps::load(file, name)?;
        }
        Ok(Self {
            attention_norm: Norm::load(file, &format!("{at}.self_attn_layer_norm"), WIDTH)?,
            feed_norm: Norm::load(file, &format!("{at}.final_layer_norm"), WIDTH)?,
            weights: [
                weight(0)?,
                weight(1)?,
                weight(2)?,
                weight(3)?,
                weight(4)?,
                weight(5)?,
            ],
            query_bias: bias("self_attn.q_proj", WIDTH)?,
            value_bias: bias("self_attn.v_proj", WIDTH)?,
            out_bias: bias("self_attn.out_proj", WIDTH)?,
            up_bias: bias("fc1", 4 * WIDTH)?,
            down_bias: bias("fc2", WIDTH)?,
            places,
        })
    }

    fn times(&self, x: &Grid, which: usize) -> xn::Result<Vec<f32>> {
        x.matmul(&self.weights[which])?.to_vec()
    }

    fn run(&self, x: &mut [f32]) -> xn::Result<()> {
        let place = &self.places;
        let calm = 1.0 / (HEAD as f32).sqrt().sqrt();

        let mut normed = self.attention_norm.run(x);
        place[0].round(&mut normed);
        let normed = grid(normed, (STEPS, WIDTH))?;
        let mut query = self.times(&normed, 0)?;
        place[1].round(&mut query);
        add_bias(&mut query, &self.query_bias);
        query.iter_mut().for_each(|v| *v *= calm);
        place[5].round(&mut query);
        let mut key = self.times(&normed, 1)?;
        place[2].round(&mut key);
        key.iter_mut().for_each(|v| *v *= calm);
        place[6].round(&mut key);
        let mut value = self.times(&normed, 2)?;
        place[3].round(&mut value);
        add_bias(&mut value, &self.value_bias);
        place[4].round(&mut value);

        let deep = (HEADS, STEPS, HEAD);
        let query = Tensor::from_vec(heads(&query, true), deep, &CPU)?;
        let key = Tensor::from_vec(heads(&key, true), deep, &CPU)?;
        let value = Tensor::from_vec(heads(&value, true), deep, &CPU)?;
        let mut scores = query.matmul_t(&key)?.to_vec()?;
        place[7].round(&mut scores);
        scores
            .as_chunks_mut::<STEPS>()
            .0
            .iter_mut()
            .for_each(|row| softmax(row));
        place[8].round(&mut scores);
        let scores = Tensor::from_vec(scores, (HEADS, STEPS, STEPS), &CPU)?;
        let mut mixed = scores.matmul(&value)?.to_vec()?;
        place[9].round(&mut mixed);
        let mut mixed = heads(&mixed, false);
        place[10].round(&mut mixed);
        let mut out = self.times(&grid(mixed, (STEPS, WIDTH))?, 3)?;
        place[11].round(&mut out);
        add_bias(&mut out, &self.out_bias);
        x.iter_mut().zip(&out).for_each(|(x, y)| *x += y);

        let mut normed = self.feed_norm.run(x);
        place[12].round(&mut normed);
        let mut inner = self.times(&grid(normed, (STEPS, WIDTH))?, 4)?;
        place[13].round(&mut inner);
        add_bias(&mut inner, &self.up_bias);
        gelu(&mut inner);
        place[14].round(&mut inner);
        let mut out = self.times(&grid(inner, (STEPS, 4 * WIDTH))?, 5)?;
        place[15].round(&mut out);
        add_bias(&mut out, &self.down_bias);
        x.iter_mut().zip(&out).for_each(|(x, y)| *x += y);
        Ok(())
    }
}

struct Conv {
    weight: Grid,
    bias: Vec<f32>,
    from: usize,
    stride: usize,
}

impl Conv {
    fn load(file: &Onnx, name: &str, from: usize, stride: usize) -> Result<Self> {
        let stored = file.quantized(&format!("{name}.weight"), &[WIDTH, from, 3], true)?;
        let mut weight = vec![0.0; stored.len()];
        for (i, value) in stored.into_iter().enumerate() {
            weight[(i % (3 * from)) * WIDTH + i / (3 * from)] = value;
        }
        Ok(Self {
            weight: grid(weight, (3 * from, WIDTH))?,
            bias: file.quantized(&format!("{name}.bias"), &[WIDTH], true)?,
            from,
            stride,
        })
    }

    fn run(&self, x: &[f32]) -> xn::Result<Vec<f32>> {
        let time = x.len() / self.from;
        let out = time / self.stride;
        let mut spread = vec![0.0; out * 3 * self.from];
        for (t, row) in spread.chunks_exact_mut(3 * self.from).enumerate() {
            for c in 0..self.from {
                for k in 0..3 {
                    if let Some(at) = (t * self.stride + k).checked_sub(1)
                        && at < time
                    {
                        row[c * 3 + k] = x[at * self.from + c];
                    }
                }
            }
        }
        let mut out = grid(spread, (out, 3 * self.from))?
            .matmul(&self.weight)?
            .to_vec()?;
        add_bias(&mut out, &self.bias);
        Ok(out)
    }
}

struct Flat {
    weight: Vec<f32>,
    bias: Vec<f32>,
}

impl Flat {
    fn load(file: &Onnx, name: &str, from: usize, to: usize) -> Result<Self> {
        Ok(Self {
            weight: file.quantized(&format!("{name}.weight"), &[to, from], true)?,
            bias: file.quantized(&format!("{name}.bias"), &[to], true)?,
        })
    }

    fn run(&self, x: &[f32]) -> Vec<f32> {
        self.weight
            .chunks_exact(x.len())
            .zip(&self.bias)
            .map(|(row, bias)| row.iter().zip(x).map(|(w, v)| w * v).sum::<f32>() + bias)
            .collect()
    }
}

pub struct FinishedModel {
    fft: Arc<dyn RealToComplex<f32>>,
    window: Vec<f32>,
    bank: Vec<Band>,
    features: Steps,
    convs: [Conv; 2],
    conv_places: [Steps; 3],
    positions: Vec<f32>,
    layers: Vec<Layer>,
    norm: Norm,
    pool: [Grid; 2],
    pool_bias: [Vec<f32>; 2],
    pool_places: [Steps; 5],
    judge: [Flat; 3],
    judge_norm: Norm,
    judge_places: [Steps; 5],
}

impl FinishedModel {
    pub fn load(path: &Path) -> Result<Self> {
        let file = &Onnx::open(path)?;
        let steps = |name: &str| Steps::load(file, name);
        let pooled = 256;
        Ok(Self {
            fft: RealFftPlanner::<f32>::new().plan_fft_forward(FFT),
            window: (0..FFT)
                .map(|i| 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / FFT as f32).cos())
                .collect(),
            bank: mel_bank(MELS, FFT).iter().map(|r| Band::new(r)).collect(),
            features: steps("input_features")?,
            convs: [
                Conv::load(file, "inner.encoder.conv1", MELS, 1)?,
                Conv::load(file, "inner.encoder.conv2", WIDTH, 2)?,
            ],
            conv_places: [steps("conv1d")?, steps("gelu")?, steps("conv1d_1")?],
            positions: file.floats("inner.encoder.embed_positions.weight", &[STEPS, WIDTH])?,
            layers: LAYERS
                .iter()
                .enumerate()
                .map(|(index, names)| Layer::load(file, index, names))
                .collect::<Result<_>>()?,
            norm: Norm::load(file, "inner.encoder.layer_norm", WIDTH)?,
            pool: [
                grid(
                    file.quantized("val_311", &[WIDTH, pooled], false)?,
                    (WIDTH, pooled),
                )?,
                grid(file.quantized("val_313", &[pooled, 1], false)?, (pooled, 1))?,
            ],
            pool_bias: [
                file.floats("inner.pool_attention.0.bias", &[pooled])?,
                file.floats("inner.pool_attention.2.bias", &[1])?,
            ],
            pool_places: [
                steps("layer_norm_8")?,
                steps("val_312")?,
                steps("tanh")?,
                steps("val_314")?,
                steps("sum_1")?,
            ],
            judge: [
                Flat::load(file, "inner.classifier.0", WIDTH, 256)?,
                Flat::load(file, "inner.classifier.4", 256, 64)?,
                Flat::load(file, "inner.classifier.6", 64, 1)?,
            ],
            judge_norm: Norm::load(file, "inner.classifier.1", 256)?,
            judge_places: [
                steps("linear_26")?,
                steps("gelu_6")?,
                steps("linear_27")?,
                steps("gelu_7")?,
                steps("linear_28")?,
            ],
        })
    }

    pub fn chance(&self, sound: &[f32]) -> Result<f32> {
        Ok(self.run(self.features(sound))?)
    }

    fn features(&self, sound: &[f32]) -> Vec<f32> {
        let sound = &sound[sound.len().saturating_sub(HEARD)..];
        let mean = sound.iter().sum::<f32>() / HEARD as f32;
        let power = sound.iter().map(|v| v * v).sum::<f32>() / HEARD as f32;
        let scale = 1.0 / (power - mean * mean + 1e-7).sqrt();

        let half = FFT / 2;
        let mut padded = vec![-mean * scale; HEARD + FFT];
        let from = half + HEARD - sound.len();
        for (out, v) in padded[from..].iter_mut().zip(sound) {
            *out = (v - mean) * scale;
        }
        for i in 0..half {
            padded[i] = padded[FFT - i];
            padded[half + HEARD + i] = padded[half + HEARD - 2 - i];
        }

        let mut input = self.fft.make_input_vec();
        let mut spectrum = self.fft.make_output_vec();
        let mut out = Vec::with_capacity(FRAMES * MELS);
        for frame in 0..FRAMES {
            for ((x, v), w) in input
                .iter_mut()
                .zip(&padded[frame * HOP..])
                .zip(&self.window)
            {
                *x = v * w;
            }
            let done = self.fft.process(&mut input, &mut spectrum).is_ok();
            out.extend(self.bank.iter().map(|band| {
                let energy = if done { band.energy(&spectrum) } else { 0.0 };
                energy.max(1e-10).log10()
            }));
        }
        let top = out.iter().copied().fold(f32::MIN, f32::max);
        for v in &mut out {
            *v = (v.max(top - 8.0) + 4.0) / 4.0;
        }
        out
    }

    fn run(&self, mut x: Vec<f32>) -> xn::Result<f32> {
        self.features.round(&mut x);
        let mut x = self.convs[0].run(&x)?;
        self.conv_places[0].round(&mut x);
        gelu(&mut x);
        self.conv_places[1].round(&mut x);
        let mut x = self.convs[1].run(&x)?;
        self.conv_places[2].round(&mut x);
        gelu(&mut x);
        x.iter_mut().zip(&self.positions).for_each(|(x, p)| *x += p);
        for layer in &self.layers {
            layer.run(&mut x)?;
        }

        let mut x = self.norm.run(&x);
        self.pool_places[0].round(&mut x);
        let mut inner = grid(x.clone(), (STEPS, WIDTH))?
            .matmul(&self.pool[0])?
            .to_vec()?;
        self.pool_places[1].round(&mut inner);
        add_bias(&mut inner, &self.pool_bias[0]);
        inner.iter_mut().for_each(|v| *v = v.tanh());
        self.pool_places[2].round(&mut inner);
        let width = self.pool_bias[0].len();
        let mut shares = grid(inner, (STEPS, width))?
            .matmul(&self.pool[1])?
            .to_vec()?;
        self.pool_places[3].round(&mut shares);
        add_bias(&mut shares, &self.pool_bias[1]);
        softmax(&mut shares);
        let mut sum = vec![0.0; WIDTH];
        for (row, share) in x.as_chunks::<WIDTH>().0.iter().zip(&shares) {
            for (s, v) in sum.iter_mut().zip(row) {
                *s += v * share;
            }
        }
        self.pool_places[4].round(&mut sum);

        let place = &self.judge_places;
        let mut x = self.judge[0].run(&sum);
        place[0].round(&mut x);
        let mut x = self.judge_norm.run(&x);
        gelu(&mut x);
        place[1].round(&mut x);
        let mut x = self.judge[1].run(&x);
        place[2].round(&mut x);
        gelu(&mut x);
        place[3].round(&mut x);
        let mut x = self.judge[2].run(&x);
        place[4].round(&mut x);
        Ok(sigmoid(x[0]))
    }
}
