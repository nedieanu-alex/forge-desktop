use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::sync_channel;

use ptts::Tokenizer;
use ptts::flow_lm::{FlowLMState, NormalRng, StepInput};
use ptts::tok::Tok;
use ptts::transformer::{LayerAttentionState, StreamingMHAState, StreamingTransformerState};
use ptts::tts_model::{TTSConfig, TTSModel, TTSState};
use xn::nn::VB;
use xn::{CPU, CpuDevice, Tensor, Unquantized};

use crate::fault::{Fault, Result};
use crate::tensors::Tensors;
use crate::text::pieces;

pub const VOICE_RATE: usize = 24_000;
pub const FRAME: usize = 1_920;

const LAYERS: usize = 6;
const HEADS: usize = 16;
const HEAD: usize = 64;
const TEMPERATURE: f32 = 0.3;
const MOST_TOKENS: usize = 50;
const FRAMES_A_SECOND: f32 = 12.5;
const SOONEST_END: usize = 6;
const AHEAD: usize = 8;
const FADE_IN: usize = VOICE_RATE / 200;

const CONFIG: &str = r#"{
  "flow_lm": {
    "d_model": 1024, "num_heads": 16, "num_layers": 6, "dim_feedforward": 4096,
    "max_period": 10000.0, "n_bins": 4000, "lut_dim": 1024, "flow_dim": 512,
    "flow_depth": 6, "ldim": 32
  },
  "mimi": {
    "channels": 1, "sample_rate": 24000, "frame_rate": 12.5, "dimension": 512,
    "quantizer_dimension": 32, "quantizer_output_dimension": 512, "n_filters": 64,
    "n_residual_layers": 1, "ratios": [6, 5, 4], "kernel_size": 7, "last_kernel_size": 3,
    "residual_kernel_size": 3, "dilation_base": 2, "compress": 2,
    "transformer_d_model": 512, "transformer_num_heads": 8, "transformer_num_layers": 2,
    "transformer_layer_scale": 0.01, "transformer_context": 249,
    "transformer_max_period": 10000.0, "transformer_dim_feedforward": 2048,
    "downsample_channel_wise": false, "inner_dim": 32
  },
  "lsd_decode_steps": 1, "eos_threshold": -4.0, "model_id": null,
  "prefix_sinks": {"speaker_wavs": {}}, "cfg_null_audio_empty": true
}"#;

type Q = Unquantized<f32, CpuDevice>;

pub struct VoiceModel {
    folder: PathBuf,
    model: TTSModel<Q>,
    tokenizer: Tok,
}

pub struct Voice {
    memory: StreamingTransformerState<f32, CpuDevice>,
    length: usize,
    gain: f32,
}

fn gain(name: &str) -> f32 {
    match name {
        "anna" => 0.90,
        "charles" => 1.14,
        "eponine" | "george" => 0.96,
        "jane" => 1.05,
        "mary" => 0.93,
        "michael" => 1.08,
        "paul" => 0.89,
        "peter_yearsley" => 2.63,
        "stuart_bell" => 4.26,
        "vera" => 0.91,
        _ => 1.0,
    }
}

impl VoiceModel {
    pub fn load(folder: &Path) -> Result<Self> {
        let weights = folder.join("model.safetensors");
        let words = folder.join("tokenizer.json");
        for file in [&weights, &words] {
            std::fs::File::open(file).map_err(|e| Fault::unreadable(file, e))?;
        }
        let damaged = |file: &PathBuf| {
            let file = file.clone();
            move |why: xn::Error| Fault::damaged(&file, why)
        };
        let tokenizer = Tok::open(&words).map_err(damaged(&words))?;
        let config: TTSConfig = serde_json::from_str(CONFIG).map_err(xn::Error::wrap)?;
        let names = |name: &str| {
            Some(ptts::loader::remap_key(name)?.replace(
                "flow_lm.bos_before_voice",
                "flow_lm.condition_provider.conditioners.speaker_wavs.sink",
            ))
        };
        let builder = VB::load_with_key_map(&[&weights], CPU, names).map_err(damaged(&weights))?;
        let inner = Tok::open(&words).map_err(damaged(&words))?;
        let model = TTSModel::load(&builder.root(), Box::new(inner), &config, &HashMap::new())
            .map_err(damaged(&weights))?;
        Ok(Self {
            folder: folder.to_path_buf(),
            model,
            tokenizer,
        })
    }

    pub fn voice(&self, name: &str) -> Result<Voice> {
        let file = Tensors::open(
            &self
                .folder
                .join("voices")
                .join(format!("{name}.safetensors")),
        )?;
        let mut layer_states = Vec::with_capacity(LAYERS);
        let mut length = 0;
        for layer in 0..LAYERS {
            let at = format!("transformer.layers.{layer}.self_attn");
            let cache = format!("{at}/cache");
            let room = match file.dims(&cache).as_deref() {
                Some([2, 1, room, HEADS, HEAD]) => *room,
                _ => return Err(file.damaged(format!("{cache} has another shape"))),
            };
            let values = file.floats(&cache, &[2, 1, room, HEADS, HEAD])?;
            length = file
                .whole(&format!("{at}/offset"))
                .and_then(|used| usize::try_from(used).ok())
                .filter(|used| (1..=room).contains(used))
                .ok_or_else(|| file.damaged("its length is wrong"))?;
            let (keys, seen) = values.split_at(values.len() / 2);
            let plane = |values: &[f32]| {
                let used = values[..length * HEADS * HEAD].to_vec();
                Tensor::from_vec(used, (1, length, HEADS, HEAD), &CPU)
            };
            layer_states.push(LayerAttentionState::FlowLm(StreamingMHAState {
                k_cache: plane(keys)?,
                v_cache: plane(seen)?,
                current_end: length,
                ring: None,
            }));
        }
        Ok(Voice {
            memory: StreamingTransformerState { layer_states },
            length,
            gain: gain(name),
        })
    }

    pub fn say(
        &self,
        voice: &Voice,
        text: &str,
        mut out: impl FnMut(&[f32]) -> bool + Send,
    ) -> Result<()> {
        let count = |piece: &str| self.tokenizer.encode(piece).map_or(0, |ids| ids.len());
        for piece in pieces(text, MOST_TOKENS, count) {
            if !self.say_piece(voice, &piece, &mut out)? {
                break;
            }
        }
        Ok(())
    }

    fn say_piece(
        &self,
        voice: &Voice,
        text: &str,
        out: &mut (impl FnMut(&[f32]) -> bool + Send),
    ) -> Result<bool> {
        let tokens = self.tokenizer.encode(text)?;
        let most = ((tokens.len() as f32 / 3.0 + 2.0) * FRAMES_A_SECOND).ceil() as usize;
        let after = if text.split(' ').count() <= 4 { 5 } else { 3 };
        let (give, take) = sync_channel::<Tensor<f32, CpuDevice>>(AHEAD);
        std::thread::scope(|scope| {
            let decoder = std::thread::Builder::new()
                .name("voice-sound".to_owned())
                .spawn_scoped(scope, move || -> Result<bool> {
                    let mut state = self.model.init_mimi_state(1)?;
                    let mut made = 0;
                    while let Ok(latent) = take.recv() {
                        let sound = self.model.decode_latent(&latent, &mut state)?;
                        let mut sound = sound.to_vec()?;
                        for v in &mut sound {
                            let fade = (made as f32 / FADE_IN as f32).min(1.0);
                            *v = limit(*v * voice.gain * fade);
                            made += 1;
                        }
                        if !out(&sound) {
                            return Ok(false);
                        }
                    }
                    Ok(true)
                })
                .map_err(|_| Fault::Thread("the voice"))?;

            let memory = voice
                .memory
                .with_seq_budget(voice.length + tokens.len() + most + 8)?;
            let mut state = TTSState {
                flow_lm_state: FlowLMState::new(memory, None),
            };
            self.model.prompt_text_and_bos(&mut state, &tokens)?;
            let mut chance = NormalRng::new(TEMPERATURE, 0)?;
            let mut last: Option<Tensor<f32, CpuDevice>> = None;
            let mut end = most;
            let mut frame = 0;
            while frame < end {
                let input = match &last {
                    None => StepInput::Bos { batch: 1 },
                    Some(latent) => StepInput::Latent(latent),
                };
                let (latent, over) = self.model.generate_step(&mut state, input, &mut chance)?;
                if over && frame >= SOONEST_END {
                    end = end.min(frame + after);
                }
                if give.send(latent.clone()).is_err() {
                    break;
                }
                last = Some(latent);
                frame += 1;
            }
            drop(give);
            decoder
                .join()
                .map_err(|_| Fault::Thread("the voice"))
                .flatten()
        })
    }
}

fn limit(v: f32) -> f32 {
    const KNEE: f32 = 0.7;
    if v.abs() <= KNEE {
        return v;
    }
    let over = (v.abs() - KNEE) / (1.0 - KNEE);
    (KNEE + (1.0 - KNEE) * over / (1.0 + over)).copysign(v)
}
