use std::path::Path;
use std::sync::Arc;

use half::f16;
use xn::quantized::{GgmlDType, QTensor};

use crate::fault::Result;
use crate::gguf::Gguf;
use crate::maths::{dot, sigmoid, softmax};
use crate::sound::{BINS, Band, HOP, MELS, Mels};

const WIDTH: usize = 1024;
const HEADS: usize = 8;
const HEAD: usize = WIDTH / HEADS;
const LAYERS: usize = 24;
const LEFT: usize = 56;
const KERNEL: usize = 9;
const CHANNELS: usize = 256;
const PREDICT: usize = 640;
const PROMPTS: usize = 128;
const FRAME: usize = 8;
const MOST_PER_FRAME: usize = 10;
const ONE_WORD: usize = 60;
const SILENCE_COSTS: f32 = 2.0;
const ENGLISH: usize = 0;
const CHUNK: usize = 4;
pub const STEP: usize = CHUNK * FRAME * HOP;
const OFFSETS: usize = LEFT + 2 * CHUNK - 1;

struct Linear {
    weight: QTensor,
    bias: Option<Vec<f32>>,
    from: usize,
    to: usize,
}

impl Linear {
    fn run(&self, x: &[f32]) -> Result<Vec<f32>> {
        let rows = x.len() / self.from;
        let mut out = vec![0.0; rows * self.to];
        self.weight
            .matmul_t((rows, self.from, self.to), x, &mut out)?;
        if let Some(bias) = &self.bias {
            for row in out.chunks_exact_mut(self.to) {
                add(row, bias);
            }
        }
        Ok(out)
    }
}

struct Norm {
    weight: Vec<f32>,
    bias: Vec<f32>,
}

impl Norm {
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

fn add(to: &mut [f32], from: &[f32]) {
    for (a, b) in to.iter_mut().zip(from) {
        *a += b;
    }
}

fn swish(x: &mut [f32]) {
    for v in x {
        *v *= sigmoid(*v);
    }
}

fn relu(x: &mut [f32]) {
    for v in x {
        *v = v.max(0.0);
    }
}

fn floats(file: &mut Gguf, name: &str, dims: &[usize]) -> Result<Vec<f32>> {
    Ok(file.tensor(name, dims)?.dequantize()?)
}

fn linear(file: &mut Gguf, name: &str, from: usize, to: usize, bias: bool) -> Result<Linear> {
    let mut weight = file.tensor(&format!("{name}.weight"), &[to, from])?;
    if weight.dtype() == GgmlDType::F32 {
        weight = QTensor::quantize_f32(&weight.dequantize()?, weight.shape(), GgmlDType::Q8_0)?;
    }
    let bias = bias
        .then(|| floats(file, &format!("{name}.bias"), &[to]))
        .transpose()?;
    Ok(Linear {
        weight,
        bias,
        from,
        to,
    })
}

fn norm(file: &mut Gguf, name: &str) -> Result<Norm> {
    Ok(Norm {
        weight: floats(file, &format!("{name}.weight"), &[WIDTH])?,
        bias: floats(file, &format!("{name}.bias"), &[WIDTH])?,
    })
}

struct Feed {
    norm: Norm,
    up: Linear,
    down: Linear,
}

impl Feed {
    fn load(file: &mut Gguf, at: &str, which: u8) -> Result<Self> {
        let name = format!("{at}.feed_forward{which}");
        Ok(Self {
            norm: norm(file, &format!("{at}.norm_feed_forward{which}"))?,
            up: linear(file, &format!("{name}.linear1"), WIDTH, 4 * WIDTH, false)?,
            down: linear(file, &format!("{name}.linear2"), 4 * WIDTH, WIDTH, false)?,
        })
    }

    fn add_to(&self, x: &mut [f32]) -> Result<()> {
        let mut inner = self.up.run(&self.norm.run(x))?;
        swish(&mut inner);
        for (x, y) in x.iter_mut().zip(self.down.run(&inner)?) {
            *x += 0.5 * y;
        }
        Ok(())
    }
}

struct Layer {
    first: Feed,
    attention_norm: Norm,
    query: Linear,
    key: Linear,
    value: Linear,
    out: Linear,
    near: Vec<f32>,
    places: Vec<f32>,
    conv_norm: Norm,
    widen: Linear,
    depth: Vec<f32>,
    depth_norm: Norm,
    narrow: Linear,
    second: Feed,
    last_norm: Norm,
}

#[derive(Clone, Default)]
struct LayerMemory {
    keys: Vec<f32>,
    values: Vec<f32>,
    conv: Vec<f32>,
}

impl Layer {
    fn load(file: &mut Gguf, index: usize, places: &[f32]) -> Result<Self> {
        let at = format!("encoder.layers.{index}");
        let wide = |file: &mut Gguf, name: &str| {
            linear(file, &format!("{at}.self_attn.{name}"), WIDTH, WIDTH, false)
        };
        let heads = [HEADS, HEAD];
        let far = floats(file, &format!("{at}.self_attn.pos_bias_v"), &heads)?;
        let mut table = wide(file, "linear_pos")?.run(places)?;
        let constant: Vec<f32> = table
            .as_chunks::<WIDTH>()
            .0
            .iter()
            .flat_map(|row| {
                row.as_chunks::<HEAD>()
                    .0
                    .iter()
                    .zip(far.as_chunks::<HEAD>().0.iter())
                    .map(|(place, bias)| dot(place, bias))
            })
            .collect();
        table.extend(constant);
        let depth = floats(
            file,
            &format!("{at}.conv.depthwise_conv.weight"),
            &[WIDTH, 1, KERNEL],
        )?;
        Ok(Self {
            first: Feed::load(file, &at, 1)?,
            attention_norm: norm(file, &format!("{at}.norm_self_att"))?,
            query: wide(file, "linear_q")?,
            key: wide(file, "linear_k")?,
            value: wide(file, "linear_v")?,
            out: wide(file, "linear_out")?,
            near: floats(file, &format!("{at}.self_attn.pos_bias_u"), &heads)?,
            places: table,
            conv_norm: norm(file, &format!("{at}.norm_conv"))?,
            widen: linear(
                file,
                &format!("{at}.conv.pointwise_conv1"),
                WIDTH,
                2 * WIDTH,
                false,
            )?,
            depth: (0..KERNEL)
                .flat_map(|k| (0..WIDTH).map(move |c| (c, k)))
                .map(|(c, k)| depth[c * KERNEL + k])
                .collect(),
            depth_norm: norm(file, &format!("{at}.conv.batch_norm"))?,
            narrow: linear(
                file,
                &format!("{at}.conv.pointwise_conv2"),
                WIDTH,
                WIDTH,
                false,
            )?,
            second: Feed::load(file, &at, 2)?,
            last_norm: norm(file, &format!("{at}.norm_out"))?,
        })
    }

    fn attend(&self, x: &[f32], memory: &mut LayerMemory) -> Result<Vec<f32>> {
        let x = self.attention_norm.run(x);
        let frames = x.len() / WIDTH;
        let queries = self.query.run(&x)?;
        memory.keys.extend(self.key.run(&x)?);
        memory.values.extend(self.value.run(&x)?);
        let seen = memory.keys.len() / WIDTH;
        let (table, constant) = self.places.split_at(OFFSETS * WIDTH);
        let mut mixed = vec![0.0; x.len()];
        let mut scores = vec![0f32; seen];
        for t in 0..frames {
            let now = seen - frames + t;
            for h in 0..HEADS {
                let q = &queries[t * WIDTH + h * HEAD..][..HEAD];
                let mut near = [0f32; HEAD];
                for ((n, q), u) in near.iter_mut().zip(q).zip(&self.near[h * HEAD..]) {
                    *n = q + u;
                }
                for (s, score) in scores.iter_mut().enumerate() {
                    let offset = now + CHUNK - 1 - s;
                    let place = &table[offset * WIDTH + h * HEAD..][..HEAD];
                    let key = &memory.keys[s * WIDTH + h * HEAD..][..HEAD];
                    *score = (dot(&near, key) + dot(q, place) + constant[offset * HEADS + h])
                        / (HEAD as f32).sqrt();
                }
                softmax(&mut scores);
                let out = &mut mixed[t * WIDTH + h * HEAD..][..HEAD];
                for (s, share) in scores.iter().enumerate() {
                    for (o, v) in out.iter_mut().zip(&memory.values[s * WIDTH + h * HEAD..]) {
                        *o += share * v;
                    }
                }
            }
        }
        let old = seen.saturating_sub(LEFT) * WIDTH;
        memory.keys.drain(..old);
        memory.values.drain(..old);
        self.out.run(&mixed)
    }

    fn convolve(&self, x: &[f32], memory: &mut LayerMemory) -> Result<Vec<f32>> {
        let wide = self.widen.run(&self.conv_norm.run(x))?;
        if memory.conv.is_empty() {
            memory.conv = vec![0.0; (KERNEL - 1) * WIDTH];
        }
        for row in wide.as_chunks::<{ 2 * WIDTH }>().0.iter() {
            let (value, gate) = row.split_at(WIDTH);
            memory
                .conv
                .extend(value.iter().zip(gate).map(|(v, g)| v * sigmoid(*g)));
        }
        let mut out = vec![0.0; x.len()];
        for (t, row) in out.as_chunks_mut::<WIDTH>().0.iter_mut().enumerate() {
            for k in 0..KERNEL {
                let from = &memory.conv[(t + k) * WIDTH..][..WIDTH];
                for ((o, v), w) in row.iter_mut().zip(from).zip(&self.depth[k * WIDTH..]) {
                    *o += v * w;
                }
            }
        }
        memory.conv.drain(..x.len());
        let mut out = self.depth_norm.run(&out);
        swish(&mut out);
        self.narrow.run(&out)
    }

    fn run(&self, x: &mut Vec<f32>, memory: &mut LayerMemory) -> Result<()> {
        self.first.add_to(x)?;
        let attended = self.attend(x, memory)?;
        add(x, &attended);
        let convolved = self.convolve(x, memory)?;
        add(x, &convolved);
        self.second.add_to(x)?;
        *x = self.last_norm.run(x);
        Ok(())
    }
}

struct Shrink {
    weight: Vec<f32>,
    bias: Vec<f32>,
    grouped: bool,
}

impl Shrink {
    fn load(file: &mut Gguf, index: usize, grouped: bool) -> Result<Self> {
        let at = format!("encoder.pre_encode.conv.{index}");
        Ok(Self {
            weight: floats(file, &format!("{at}.weight"), &[CHANNELS, 1, 3, 3])?,
            bias: floats(file, &format!("{at}.bias"), &[CHANNELS])?,
            grouped,
        })
    }

    fn run(&self, rows: [&[f32]; 3], width: usize) -> Vec<f32> {
        let wide = width.div_ceil(2) + usize::from(width.is_multiple_of(2));
        let mut out = vec![0.0; CHANNELS * wide];
        for (channel, out) in out.chunks_exact_mut(wide).enumerate() {
            let from = if self.grouped { channel * width } else { 0 };
            let kernel = &self.weight[channel * 9..][..9];
            for (f, o) in out.iter_mut().enumerate() {
                let mut sum = self.bias[channel];
                for (row, weights) in rows.iter().zip(kernel.as_chunks::<3>().0.iter()) {
                    for (k, w) in weights.iter().enumerate() {
                        let at = 2 * f + k;
                        if at >= 2 && at - 2 < width {
                            sum += row[from + at - 2] * w;
                        }
                    }
                }
                *o = sum;
            }
        }
        out
    }
}

struct Mix {
    weight: Vec<f32>,
    bias: Vec<f32>,
}

impl Mix {
    fn load(file: &mut Gguf, index: usize) -> Result<Self> {
        let at = format!("encoder.pre_encode.conv.{index}");
        Ok(Self {
            weight: floats(file, &format!("{at}.weight"), &[CHANNELS, CHANNELS, 1, 1])?,
            bias: floats(file, &format!("{at}.bias"), &[CHANNELS])?,
        })
    }

    fn run(&self, x: &[f32], width: usize) -> Vec<f32> {
        let mut out = vec![0.0; CHANNELS * width];
        for (c, out) in out.chunks_exact_mut(width).enumerate() {
            out.fill(self.bias[c]);
            for (w, row) in self.weight[c * CHANNELS..][..CHANNELS]
                .iter()
                .zip(x.chunks_exact(width))
            {
                for (o, v) in out.iter_mut().zip(row) {
                    *o += w * v;
                }
            }
        }
        out
    }
}

struct Front {
    shrink: [Shrink; 3],
    mix: [Mix; 2],
    out: Linear,
}

struct FrontMemory([[Vec<f32>; 2]; 3]);

const WIDTHS: [usize; 4] = [MELS, 65, 33, 17];

impl FrontMemory {
    fn new() -> Self {
        let zero = |channels: usize, width: usize| {
            [vec![0.0; channels * width], vec![0.0; channels * width]]
        };
        FrontMemory([
            zero(1, WIDTHS[0]),
            zero(CHANNELS, WIDTHS[1]),
            zero(CHANNELS, WIDTHS[2]),
        ])
    }

    fn step(&mut self, front: &Front, stage: usize, now: Vec<f32>) -> Vec<f32> {
        let [older, old] = &mut self.0[stage];
        let out = front.shrink[stage].run([older, old, &now], WIDTHS[stage]);
        *older = std::mem::take(old);
        *old = now;
        out
    }

    fn keep(&mut self, stage: usize, now: Vec<f32>) {
        let [older, old] = &mut self.0[stage];
        *older = std::mem::replace(old, now);
    }
}

impl Front {
    fn run(&self, mels: &[[f32; MELS]], memory: &mut FrontMemory) -> Result<Vec<f32>> {
        let mut result = Vec::new();
        for (i, mel) in mels.iter().enumerate() {
            if !(i + 1).is_multiple_of(2) {
                memory.keep(0, mel.to_vec());
                continue;
            }
            let mut a = memory.step(self, 0, mel.to_vec());
            relu(&mut a);
            if !(i + 1).is_multiple_of(4) {
                memory.keep(1, a);
                continue;
            }
            let mut b = self.mix[0].run(&memory.step(self, 1, a), WIDTHS[2]);
            relu(&mut b);
            if !(i + 1).is_multiple_of(8) {
                memory.keep(2, b);
                continue;
            }
            let mut c = self.mix[1].run(&memory.step(self, 2, b), WIDTHS[3]);
            relu(&mut c);
            result = c;
        }
        self.out.run(&result)
    }
}

struct Lstm {
    input: Linear,
    state: Linear,
}

impl Lstm {
    fn load(file: &mut Gguf, layer: usize) -> Result<Self> {
        let mut part = |part: &str| -> Result<Linear> {
            let at = "decoder.prediction.dec_rnn.lstm";
            let gates = 4 * PREDICT;
            Ok(Linear {
                weight: file.tensor(&format!("{at}.{part}_l{layer}.weight"), &[gates, PREDICT])?,
                bias: Some(floats(
                    file,
                    &format!("{at}.{part}_l{layer}.bias"),
                    &[gates],
                )?),
                from: PREDICT,
                to: gates,
            })
        };
        Ok(Self {
            input: part("ih")?,
            state: part("hh")?,
        })
    }

    fn step(&self, x: &[f32], hidden: &mut [f32], cell: &mut [f32]) -> Result<()> {
        let mut gates = self.input.run(x)?;
        add(&mut gates, &self.state.run(hidden)?);
        let (i, rest) = gates.split_at(PREDICT);
        let (f, rest) = rest.split_at(PREDICT);
        let (g, o) = rest.split_at(PREDICT);
        for k in 0..PREDICT {
            cell[k] = sigmoid(f[k]) * cell[k] + sigmoid(i[k]) * g[k].tanh();
            hidden[k] = sigmoid(o[k]) * cell[k].tanh();
        }
        Ok(())
    }
}

pub struct WordModel {
    front: Front,
    layers: Vec<Layer>,
    prompt: [Linear; 2],
    embed: Vec<f16>,
    lstm: [Lstm; 2],
    from_sound: Linear,
    from_words: Linear,
    pick: Linear,
    vocabulary: Vec<String>,
    bank: Arc<[Band]>,
}

impl WordModel {
    pub fn load(path: &Path) -> Result<Self> {
        let file = &mut Gguf::open(path)?;
        let vocabulary = file.vocabulary();
        if vocabulary.is_empty() {
            return Err(file.damaged("it has no word list"));
        }
        let picks = vocabulary.len() + 1;

        let known = match file.dims("encoder.pos_enc.pe") {
            Some([known, WIDTH]) => *known,
            _ => return Err(file.damaged("it has no table of places")),
        };
        let all = floats(file, "encoder.pos_enc.pe", &[known, WIDTH])?;
        let newest = known / 2 + CHUNK - 1;
        if newest >= known || newest + 1 < OFFSETS {
            return Err(file.damaged("its table of places is too short"));
        }
        let places: Vec<f32> = (0..OFFSETS)
            .flat_map(|offset| all[(newest - offset) * WIDTH..][..WIDTH].iter().copied())
            .collect();

        let embed = file.tensor("decoder.prediction.embed.weight", &[picks, PREDICT])?;
        let embed = match embed.dtype() {
            GgmlDType::F16 => {
                let data = embed.data()?;
                let (pairs, _) = data.as_chunks::<2>();
                pairs.iter().map(|half| f16::from_le_bytes(*half)).collect()
            }
            _ => return Err(file.damaged("its words have another number format")),
        };
        let bank = floats(file, "preprocessor.fb", &[MELS, BINS])?;
        Ok(Self {
            front: Front {
                shrink: [
                    Shrink::load(file, 0, false)?,
                    Shrink::load(file, 2, true)?,
                    Shrink::load(file, 5, true)?,
                ],
                mix: [Mix::load(file, 3)?, Mix::load(file, 6)?],
                out: linear(
                    file,
                    "encoder.pre_encode.out",
                    CHANNELS * WIDTHS[3],
                    WIDTH,
                    true,
                )?,
            },
            layers: (0..LAYERS)
                .map(|index| Layer::load(file, index, &places))
                .collect::<Result<_>>()?,
            prompt: [
                linear(file, "prompt_kernel.0", WIDTH + PROMPTS, 2 * WIDTH, true)?,
                linear(file, "prompt_kernel.2", 2 * WIDTH, WIDTH, true)?,
            ],
            embed,
            lstm: [Lstm::load(file, 0)?, Lstm::load(file, 1)?],
            from_sound: linear(file, "joint.enc", WIDTH, PREDICT, true)?,
            from_words: linear(file, "joint.pred", PREDICT, PREDICT, true)?,
            pick: linear(file, "joint.joint_net.2", PREDICT, picks, true)?,
            bank: bank
                .as_chunks::<BINS>()
                .0
                .iter()
                .map(|row| Band::new(row))
                .collect(),
            vocabulary,
        })
    }

    fn no_words(&self) -> Result<Words> {
        let mut words = Words {
            hidden: [vec![0.0; PREDICT], vec![0.0; PREDICT]],
            cell: [vec![0.0; PREDICT], vec![0.0; PREDICT]],
            said: Vec::new(),
        };
        words.said = self.said(None, &mut words.hidden, &mut words.cell)?;
        Ok(words)
    }

    pub fn listen(self: &Arc<Self>) -> Result<Listening> {
        Ok(Listening {
            model: Arc::clone(self),
            mels: Mels::new(Arc::clone(&self.bank)),
            waiting: Vec::new(),
            front: FrontMemory::new(),
            layers: vec![LayerMemory::default(); LAYERS],
            words: self.no_words()?,
            heard: Vec::new(),
        })
    }

    fn pick_words(
        &self,
        frame: &[f32; PREDICT],
        silence_costs: f32,
        words: &mut Words,
        text: &mut String,
    ) -> Result<()> {
        for _ in 0..MOST_PER_FRAME {
            let mut both: Vec<f32> = frame.iter().zip(&words.said).map(|(a, b)| a + b).collect();
            relu(&mut both);
            let mut scores = self.pick.run(&both)?;
            scores[self.blank()] -= silence_costs;
            let best = scores
                .iter()
                .enumerate()
                .max_by(|a, b| a.1.total_cmp(b.1))
                .map_or(0, |b| b.0);
            if best == self.blank() {
                break;
            }
            text.push_str(&self.vocabulary[best].replace('▁', " "));
            words.said = self.said(Some(best), &mut words.hidden, &mut words.cell)?;
        }
        Ok(())
    }

    fn blank(&self) -> usize {
        self.vocabulary.len()
    }

    fn said(
        &self,
        word: Option<usize>,
        hidden: &mut [Vec<f32>; 2],
        cell: &mut [Vec<f32>; 2],
    ) -> Result<Vec<f32>> {
        let mut x = vec![0.0; PREDICT];
        if let Some(word) = word {
            for (x, half) in x.iter_mut().zip(&self.embed[word * PREDICT..]) {
                *x = half.to_f32();
            }
        }
        self.lstm[0].step(&x, &mut hidden[0], &mut cell[0])?;
        let (first, second) = hidden.split_at_mut(1);
        self.lstm[1].step(&first[0], &mut second[0], &mut cell[1])?;
        self.from_words.run(&second[0])
    }
}

struct Words {
    hidden: [Vec<f32>; 2],
    cell: [Vec<f32>; 2],
    said: Vec<f32>,
}

pub struct Listening {
    model: Arc<WordModel>,
    mels: Mels,
    waiting: Vec<[f32; MELS]>,
    front: FrontMemory,
    layers: Vec<LayerMemory>,
    words: Words,
    heard: Vec<[f32; PREDICT]>,
}

impl Listening {
    pub fn push(&mut self, sound: &[f32], text: &mut String) -> Result<()> {
        self.mels.push(sound, &mut self.waiting);
        let need = CHUNK * FRAME;
        while self.waiting.len() >= need {
            let mels: Vec<_> = self.waiting.drain(..need).collect();
            let mut x = Vec::with_capacity(CHUNK * WIDTH);
            for group in mels.as_chunks::<FRAME>().0.iter() {
                x.extend(self.model.front.run(group, &mut self.front)?);
            }
            for (layer, memory) in self.model.layers.iter().zip(&mut self.layers) {
                layer.run(&mut x, memory)?;
            }
            self.write(&x, text)?;
        }
        Ok(())
    }

    fn write(&mut self, x: &[f32], text: &mut String) -> Result<()> {
        let model = &self.model;
        let mut prompted = Vec::with_capacity(x.len() / WIDTH * (WIDTH + PROMPTS));
        for row in x.as_chunks::<WIDTH>().0.iter() {
            prompted.extend_from_slice(row);
            prompted.extend((0..PROMPTS).map(|i| f32::from(u8::from(i == ENGLISH))));
        }
        let mut inner = model.prompt[0].run(&prompted)?;
        relu(&mut inner);
        let heard = model.from_sound.run(&model.prompt[1].run(&inner)?)?;
        for frame in heard.as_chunks::<PREDICT>().0 {
            model.pick_words(frame, 0.0, &mut self.words, text)?;
            if self.heard.len() <= ONE_WORD {
                self.heard.push(*frame);
            }
        }
        Ok(())
    }

    pub fn listen_closer(&self) -> Result<String> {
        let (mut words, mut text) = (self.model.no_words()?, String::new());
        if self.heard.len() > ONE_WORD {
            return Ok(text);
        }
        for frame in &self.heard {
            self.model
                .pick_words(frame, SILENCE_COSTS, &mut words, &mut text)?;
        }
        Ok(text)
    }
}

pub fn without_marks(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(at) = rest.find('<') {
        let (before, mark) = rest.split_at(at);
        out.push_str(before);
        let inside = mark.find('>').map(|end| &mark[1..end]);
        let is_mark = inside.is_some_and(|name| {
            (2..=8).contains(&name.len())
                && name.chars().all(|c| c.is_ascii_alphabetic() || c == '-')
        });
        let used = if is_mark {
            inside.map_or(1, str::len) + 2
        } else {
            1
        };
        out.push_str(if is_mark { " " } else { "<" });
        rest = &mark[used..];
    }
    out.push_str(rest);
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}
