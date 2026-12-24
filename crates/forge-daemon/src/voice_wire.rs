use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use forge_core::ipc::{IpcError, IpcErrorCode, Reply};
use forge_core::settings::ASSISTANT_NAME;
use forge_core::voice_pack::{
    TalkState, VOICE_PACK_CHANGED, VoicePackCall, VoicePackState, VoicePackView, VoicePart,
    VoicePartView, VoiceStatus,
};
use forge_core::{NewEvent, Topic};
use forge_install::{Pack, PackFile, download_pack, pack_preflight, pack_state, remove_pack};
use forge_paths::DataDir;
use forge_paths::os::available_space;
use forge_paths::resolve::reaches_system_drive;

use crate::hub::{EventHub, blocking};
use crate::server::{Shared, store_error};
use crate::surface_wire::{current_actor, current_device, current_workflow};
use crate::ui_wire::UiHosts;

pub(crate) const PACK_NAME: &str = "voice-pack";
const FOLDER_KEY: &str = "voice.folder";
const TICK: Duration = Duration::from_millis(250);
const PROGRESS_STEPS: u64 = 200;

const HF: &str = "https://huggingface.co";
const WORDS_REPO: &str =
    "nvidia/nemotron-3.5-asr-streaming-0.6b/resolve/ea30d66debe3740a08b573244286791d423d6b3e";
const VOICE_REPO: &str = "kyutai/pocket-tts-without-voice-cloning/resolve/0fc18535ef60b43603130f82832a2b6dbbe6b04b/languages/english";
const SILERO: &str = "https://raw.githubusercontent.com/snakers4/silero-vad/446da2ad95fc90d67a3b12e12ea3f5410b9b3ec4/src/silero_vad/data/silero_vad_16k.safetensors";
const SMART_TURN: &str = "pipecat-ai/smart-turn-v3/resolve/f766f81d3cfdf7737ac64aad813d91bbfd56bf93/smart-turn-v3.2-cpu.onnx";

const VOICES: [(&str, u64, &str); 12] = [
    (
        "anna",
        7_620_408,
        "626a19a37e3cbf5cac1e6893748c3f0dd2081b26b1ce787ae0deb42cb1ddb7f6",
    ),
    (
        "charles",
        6_195_000,
        "007c66f069aa3a564139974e5d4e1e1902ae95d91e76963bee64f4309a75cf8f",
    ),
    (
        "eponine",
        6_932_280,
        "ea923ff050147966af1c7ebd0978fd16f099ead813dfcd1fd2f927d709307f50",
    ),
    (
        "fantine",
        6_440_760,
        "2c3cde0d2324a9bf4d77dc28f9bfb9fe78e8e1f8c29a412f035fb4855b09fda3",
    ),
    (
        "george",
        5_900_088,
        "566330f66e20f95efd4fbea1e399e26dd84cf8e3ab1606e0114604e473dbc9fd",
    ),
    (
        "jane",
        7_325_496,
        "f802b7b0ce91578dc5448e1cdf4827695e64a34cc6b2f95989dc335082522887",
    ),
    (
        "mary",
        5_949_240,
        "fc75f7c7cefa8c0b1957ac564037dfaac053dd067ceeffff27982f87314b5a35",
    ),
    (
        "michael",
        7_128_888,
        "9f6538650ed3b664ab847d05244f51f04db22ce7ea00e2b285f51d91d6308ce0",
    ),
    (
        "paul",
        6_833_976,
        "940ebd4c051aec0a9f7802f5ba36f3265be68029f5ae01c4b1322d50cfb4e03d",
    ),
    (
        "peter_yearsley",
        3_639_088,
        "f0eb3f23bb8e2ce5203a27ee4369ebeba07eda564cecebd84ccbdb4d9507cbca",
    ),
    (
        "stuart_bell",
        5_064_504,
        "5f1131db588c711127179a65f9eaaeb23b1ff0f5d460352e066c447858abdeb8",
    ),
    (
        "vera",
        6_686_520,
        "fe136ebb9c88b65803e73ab8fc04fcc7faaa5aa790559bdab3d2382826eea44a",
    ),
];

pub fn voice_pack() -> Pack {
    let file = |path: String, url: String, size: u64, sha256: &str| PackFile {
        path,
        url,
        size,
        sha256: sha256.to_owned(),
    };
    let gguf = "nemotron-3.5-asr-streaming-0.6b.q8_0.gguf";
    let mut files = vec![
        file(
            format!("words/{gguf}"),
            format!("{HF}/{WORDS_REPO}/{gguf}"),
            742_090_464,
            "3fc991d3badad7277c11030a7519832cddaf2057aafed6d4b25147e953a070b1",
        ),
        file(
            "voice/model.safetensors".to_owned(),
            format!("{HF}/{VOICE_REPO}/model.safetensors"),
            219_029_196,
            "4c56cbd171c63e8a26ea61f5d48b8a0cd8f3c51f4652c0ab9a19bfcced8c931d",
        ),
        file(
            "voice/tokenizer.json".to_owned(),
            format!("{HF}/{VOICE_REPO}/tokenizer.json"),
            245_020,
            "f498428e1eafee50492f7be13dc9bfafcfc12e508cd0eb1b01c92ecd5d8c6687",
        ),
    ];
    files.extend(VOICES.iter().map(|(name, size, sha256)| {
        file(
            format!("voice/voices/{name}.safetensors"),
            format!("{HF}/{VOICE_REPO}/embeddings/{name}.safetensors"),
            *size,
            sha256,
        )
    }));
    files.push(file(
        "turns/silero_vad_16k.safetensors".to_owned(),
        SILERO.to_owned(),
        1_239_740,
        "64cf7fecff23d5f1c4053940a94290b21959efae78b32b6e535f69758591797d",
    ));
    files.push(file(
        "turns/smart-turn-v3.2-cpu.onnx".to_owned(),
        format!("{HF}/{SMART_TURN}"),
        8_679_182,
        "2bb026316b14a660486a75b1733cd3fbab8c2fd0314dc9af7be49f8cca967e4f",
    ));
    Pack {
        name: PACK_NAME.to_owned(),
        version: "1".to_owned(),
        files,
    }
}

struct Files {
    pack: Pack,
    data: DataDir,
    failed: Mutex<Option<String>>,
    downloading: AtomicBool,
}

pub(crate) struct Voice {
    files: Arc<Files>,
    job: tokio::sync::Mutex<Option<tokio::task::JoinHandle<()>>>,
    talk: Mutex<TalkState>,
}

impl std::fmt::Debug for Voice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Voice").finish_non_exhaustive()
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl Voice {
    pub(crate) fn new(data: DataDir, pack: Pack) -> Self {
        Voice {
            files: Arc::new(Files {
                pack,
                data,
                failed: Mutex::new(None),
                downloading: AtomicBool::new(false),
            }),
            job: tokio::sync::Mutex::default(),
            talk: Mutex::default(),
        }
    }

    pub(crate) async fn stop(&self) {
        let mut job = self.job.lock().await;
        self.stop_job(&mut job).await;
    }

    async fn stop_job(&self, job: &mut Option<tokio::task::JoinHandle<()>>) {
        if let Some(task) = job.take() {
            task.abort();
            let _ = task.await;
        }
        self.files.downloading.store(false, Ordering::SeqCst);
    }
}

fn part_of(path: &str) -> VoicePart {
    match path.split('/').next() {
        Some("words") => VoicePart::Words,
        Some("turns") => VoicePart::Turns,
        _ => VoicePart::Voice,
    }
}

impl Files {
    fn view(&self, folder: &Path) -> VoicePackView {
        let states = pack_state(folder, &self.pack);
        let parts: Vec<VoicePartView> = [VoicePart::Words, VoicePart::Voice, VoicePart::Turns]
            .into_iter()
            .map(|part| {
                let mut row = VoicePartView {
                    part,
                    bytes: 0,
                    have: 0,
                    ready: true,
                };
                for (file, state) in self.pack.files.iter().zip(&states) {
                    if part_of(&file.path) == part {
                        row.bytes += file.size;
                        row.have += state.have;
                        row.ready &= state.ready;
                    }
                }
                row
            })
            .collect();
        let state = if self.downloading.load(Ordering::SeqCst) {
            VoicePackState::Downloading
        } else if parts.iter().all(|p| p.ready) {
            VoicePackState::Ready
        } else if let Some(why) = lock(&self.failed).clone() {
            VoicePackState::Failed(why)
        } else if parts.iter().any(|p| p.have > 0) {
            VoicePackState::Stopped
        } else {
            VoicePackState::Missing
        };
        let free_bytes = folder
            .ancestors()
            .find(|at| at.is_dir())
            .and_then(|at| available_space(at).ok());
        VoicePackView {
            state,
            parts,
            folder: folder.to_path_buf(),
            free_bytes,
        }
    }
}

async fn publish(hub: &EventHub, view: &VoicePackView) {
    let payload = match serde_json::to_value(view) {
        Ok(payload) => payload,
        Err(err) => {
            tracing::warn!(%err, "the voice download state could not be encoded");
            return;
        }
    };
    let event = NewEvent {
        topic: Topic::daemon(),
        kind: VOICE_PACK_CHANGED.to_owned(),
        payload,
    };
    if let Err(err) = hub.publish(event).await {
        tracing::warn!(%err, "the voice download event could not be published");
    }
}

async fn folder(shared: &Shared) -> Result<(PathBuf, bool), IpcError> {
    let kept = blocking(&shared.store, |s| s.kv_get(FOLDER_KEY))
        .await
        .map_err(|err| store_error(&err))?
        .filter(|kept| !kept.is_empty());
    Ok(match kept {
        Some(kept) => (PathBuf::from(kept), true),
        None => (shared.data.voice_path(), false),
    })
}

async fn view(voice: &Voice, folder: PathBuf) -> Result<VoicePackView, IpcError> {
    let files = Arc::clone(&voice.files);
    tokio::task::spawn_blocking(move || files.view(&folder))
        .await
        .map_err(|err| IpcError {
            code: IpcErrorCode::Internal,
            message: err.to_string(),
        })
}

fn only_the_person(what: &str) -> Result<(), IpcError> {
    if current_actor().is_some() || current_workflow().is_some() || current_device().is_some() {
        return Err(IpcError {
            code: IpcErrorCode::HeadRefused,
            message: format!("only the person {what}, in the Forge window"),
        });
    }
    Ok(())
}

async fn run(files: Arc<Files>, hub: Arc<EventHub>, ui: Arc<UiHosts>, dir: PathBuf, chosen: bool) {
    let had_window = ui.hosted();
    let download = download_pack(&files.data, &dir, &files.pack, chosen);
    tokio::pin!(download);
    let mut tick = tokio::time::interval(TICK);
    let total: u64 = files.pack.files.iter().map(|f| f.size).sum();
    let mut told = None;
    let result = loop {
        tokio::select! {
            done = &mut download => break done,
            _ = tick.tick() => {
                if had_window && !ui.hosted() {
                    break Ok(());
                }
                let (files, dir) = (Arc::clone(&files), dir.clone());
                let Ok(view) = tokio::task::spawn_blocking(move || files.view(&dir)).await else {
                    continue;
                };
                let step = view.have() / (total / PROGRESS_STEPS).max(1);
                if told != Some(step) {
                    told = Some(step);
                    publish(&hub, &view).await;
                }
            }
        }
    };
    *lock(&files.failed) = result.err().map(|err| {
        tracing::warn!(%err, "the voice download did not finish");
        err.to_string()
    });
    files.downloading.store(false, Ordering::SeqCst);
    let after = Arc::clone(&files);
    let at = dir.clone();
    if let Ok(view) = tokio::task::spawn_blocking(move || after.view(&at)).await {
        publish(&hub, &view).await;
    }
}

async fn download(shared: &Shared, asked: Option<PathBuf>) -> Result<VoicePackView, IpcError> {
    let voice = &shared.voice;
    let mut job = voice.job.lock().await;
    let (current, chosen) = folder(shared).await?;
    if voice.files.downloading.load(Ordering::SeqCst) {
        return view(voice, current).await;
    }
    voice.stop_job(&mut job).await;
    *lock(&voice.files.failed) = None;
    let target = asked.clone().unwrap_or_else(|| current.clone());
    let chosen = chosen || asked.is_some();
    let files = Arc::clone(&voice.files);
    let (at, from) = (target.clone(), current.clone());
    let refusal = tokio::task::spawn_blocking(move || {
        if at != from && pack_state(&from, &files.pack).iter().any(|f| f.have > 0) {
            return Some(format!(
                "The voice files are already in {}. Press Remove first, then download to the new folder.",
                from.display()
            ));
        }
        if !chosen && reaches_system_drive(&at) {
            return Some(format!(
                "{} is on the system drive. Press Choose folder and pick where the voice files go.",
                at.display()
            ));
        }
        pack_preflight(&at, &files.pack, chosen)
            .err()
            .map(|err| err.to_string())
    })
    .await
    .map_err(|err| IpcError {
        code: IpcErrorCode::Internal,
        message: err.to_string(),
    })?;
    if let Some(why) = refusal {
        *lock(&voice.files.failed) = Some(why);
        let view = view(voice, current).await?;
        publish(&shared.hub, &view).await;
        return Ok(view);
    }
    if let Some(asked) = asked {
        let kept = asked.to_string_lossy().into_owned();
        blocking(&shared.store, move |s| s.kv_set(FOLDER_KEY, &kept))
            .await
            .map_err(|err| store_error(&err))?;
    }
    voice.files.downloading.store(true, Ordering::SeqCst);
    *job = Some(tokio::spawn(run(
        Arc::clone(&voice.files),
        Arc::clone(&shared.hub),
        Arc::clone(&shared.ui),
        target.clone(),
        chosen,
    )));
    view(voice, target).await
}

pub(crate) async fn remove(shared: &Shared) -> Result<VoicePackView, IpcError> {
    only_the_person("removes the voice download")?;
    let voice = &shared.voice;
    let mut job = voice.job.lock().await;
    voice.stop_job(&mut job).await;
    let (dir, _) = folder(shared).await?;
    let (files, at) = (Arc::clone(&voice.files), dir.clone());
    let failed =
        tokio::task::spawn_blocking(move || remove_pack(&files.data, &at, &files.pack).err())
            .await
            .map_err(|err| IpcError {
                code: IpcErrorCode::Internal,
                message: err.to_string(),
            })?;
    *lock(&voice.files.failed) = failed.map(|err| err.to_string());
    let view = view(voice, dir).await?;
    publish(&shared.hub, &view).await;
    Ok(view)
}

pub(crate) async fn call(shared: &Shared, call: VoicePackCall) -> Result<Reply, IpcError> {
    let view = match call {
        VoicePackCall::Read => {
            let (dir, _) = folder(shared).await?;
            view(&shared.voice, dir).await?
        }
        VoicePackCall::Download { folder } => {
            only_the_person("starts the voice download")?;
            download(shared, folder).await?
        }
        VoicePackCall::Stop => {
            only_the_person("stops the voice download")?;
            shared.voice.stop().await;
            let (dir, _) = folder(shared).await?;
            let view = view(&shared.voice, dir).await?;
            publish(&shared.hub, &view).await;
            view
        }
        VoicePackCall::Remove => remove(shared).await?,
    };
    Ok(Reply::VoicePack { view })
}

pub(crate) fn talking(shared: &Shared, talk: TalkState) -> Result<Reply, IpcError> {
    only_the_person("says whether a conversation is on")?;
    *lock(&shared.voice.talk) = talk;
    Ok(Reply::TalkNoted)
}

pub(crate) async fn status(shared: &Shared) -> Result<Reply, IpcError> {
    let (dir, _) = folder(shared).await?;
    let pack = view(&shared.voice, dir).await?;
    let name = blocking(&shared.store, |s| {
        crate::settings_wire::app_value(s, ASSISTANT_NAME)
    })
    .await
    .map_err(|err| store_error(&err))?;
    let talk = if shared.ui.hosted() {
        *lock(&shared.voice.talk)
    } else {
        TalkState::Off
    };
    Ok(Reply::VoiceState {
        voice: VoiceStatus {
            name: name.as_str().unwrap_or_default().to_owned(),
            talk,
            pack,
        },
    })
}
