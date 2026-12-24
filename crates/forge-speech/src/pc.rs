use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{Data, Device, Error, ErrorKind, FromSample, Host, SampleFormat, SizedSample};
use forge_voice::talk::Microphone;

use crate::devices::{Devices, Hearing, Opened, Trouble};
use crate::mouth::Mouth;
use crate::resample::Resampler;
use crate::voice::VOICE_RATE;

const PATIENCE: Option<Duration> = Some(Duration::from_secs(3));
const ACCESS_DENIED: &str = "-2147024891";
const NO_SOUND: &str =
    "No loudspeaker or headphones could be used. Connect one and Forge will speak by itself.";

pub struct Pc(Host);

impl Default for Pc {
    fn default() -> Self {
        Self(cpal::default_host())
    }
}

impl Pc {
    fn microphone(&self, id: &str) -> Option<Device> {
        let id = id.parse().ok()?;
        catch_unwind(AssertUnwindSafe(|| self.0.device_by_id(&id)))
            .ok()
            .flatten()
    }
}

fn trouble(error: &Error) -> Trouble {
    match error.kind() {
        ErrorKind::PermissionDenied => Trouble::Refused,
        _ if error.to_string().contains(ACCESS_DENIED) => Trouble::Refused,
        ErrorKind::DeviceBusy => Trouble::Busy,
        ErrorKind::DeviceNotAvailable | ErrorKind::StreamInvalidated => Trouble::Unplugged,
        ErrorKind::HostUnavailable => Trouble::Missing,
        _ => Trouble::Other,
    }
}

fn is_minor(error: &Error) -> bool {
    matches!(
        error.kind(),
        ErrorKind::Xrun | ErrorKind::RealtimeDenied | ErrorKind::DeviceChanged
    )
}

fn once(work: impl Fn() + Send + 'static) -> impl Fn() + Send + 'static {
    let done = AtomicBool::new(false);
    move || {
        if !done.swap(true, Ordering::Relaxed) {
            work();
        }
    }
}

fn mono<T>(data: &Data, channels: usize) -> Vec<f32>
where
    T: SizedSample,
    f32: FromSample<T>,
{
    let share = 1.0 / channels as f32;
    data.as_slice::<T>()
        .unwrap_or_default()
        .chunks_exact(channels)
        .map(|moment| moment.iter().map(|v| v.to_sample::<f32>()).sum::<f32>() * share)
        .collect()
}

fn spread<T>(data: &mut Data, channels: usize, mono: &[f32])
where
    T: SizedSample + FromSample<f32>,
{
    let moments = data.as_slice_mut::<T>().unwrap_or_default();
    for (moment, v) in moments.chunks_exact_mut(channels).zip(mono) {
        moment.fill(T::from_sample(*v));
    }
}

type Read = fn(&Data, usize) -> Vec<f32>;
type Write = fn(&mut Data, usize, &[f32]);

fn ways(format: SampleFormat) -> Option<(Read, Write)> {
    Some(match format {
        SampleFormat::F32 => (mono::<f32>, spread::<f32>),
        SampleFormat::F64 => (mono::<f64>, spread::<f64>),
        SampleFormat::I8 => (mono::<i8>, spread::<i8>),
        SampleFormat::I16 => (mono::<i16>, spread::<i16>),
        SampleFormat::I24 => (mono::<cpal::I24>, spread::<cpal::I24>),
        SampleFormat::I32 => (mono::<i32>, spread::<i32>),
        SampleFormat::U8 => (mono::<u8>, spread::<u8>),
        SampleFormat::U16 => (mono::<u16>, spread::<u16>),
        SampleFormat::U32 => (mono::<u32>, spread::<u32>),
        _ => return None,
    })
}

impl Devices for Pc {
    fn microphones(&mut self) -> Vec<Microphone> {
        let list = || {
            let devices = self.0.input_devices().ok()?;
            let all = devices.filter_map(|device| {
                Some(Microphone {
                    id: device.id().ok()?.to_string(),
                    name: device.description().ok()?.name().to_owned(),
                })
            });
            Some(all.collect())
        };
        catch_unwind(AssertUnwindSafe(list))
            .ok()
            .flatten()
            .unwrap_or_default()
    }

    fn default_microphone(&mut self) -> Option<String> {
        Some(self.0.default_input_device()?.id().ok()?.to_string())
    }

    fn open_microphone(&mut self, id: &str, into: Hearing) -> Result<Opened, Trouble> {
        let device = self.microphone(id).ok_or(Trouble::Unplugged)?;
        let config = device.default_input_config().map_err(|e| trouble(&e))?;
        let channels = usize::from(config.channels()).max(1);
        let (read, _) = ways(config.sample_format()).ok_or(Trouble::Other)?;
        into.starts(config.sample_rate());
        let failing = into.clone();
        let stream = device
            .build_input_stream_raw(
                config.config(),
                config.sample_format(),
                move |data, _| into.hears(read(data, channels)),
                move |error| {
                    if !is_minor(&error) {
                        failing.fails(trouble(&error));
                    }
                },
                PATIENCE,
            )
            .map_err(|e| trouble(&e))?;
        stream.play().map_err(|e| trouble(&e))?;
        Ok(Box::new(stream))
    }

    fn open_loudspeaker(
        &mut self,
        mouth: Arc<Mouth>,
        lost: Box<dyn Fn() + Send>,
    ) -> Result<Opened, String> {
        let failed = |_| NO_SOUND.to_owned();
        let device = self.0.default_output_device().ok_or(NO_SOUND)?;
        let config = device.default_output_config().map_err(failed)?;
        let channels = usize::from(config.channels()).max(1);
        let (_, write) = ways(config.sample_format()).ok_or(NO_SOUND)?;
        let mut rate = Resampler::new(VOICE_RATE as u32, config.sample_rate());
        let mut ready = Vec::new();
        let lost = once(lost);
        let stream = device
            .build_output_stream_raw(
                config.config(),
                config.sample_format(),
                move |data, _| {
                    let need = data.len() / channels;
                    while ready.len() < need {
                        let mut piece = [0.0; VOICE_RATE / 200];
                        mouth.take(&mut piece);
                        rate.push(&piece, &mut ready);
                    }
                    write(data, channels, &ready[..need]);
                    ready.drain(..need);
                },
                move |error| {
                    if !is_minor(&error) {
                        lost();
                    }
                },
                PATIENCE,
            )
            .map_err(failed)?;
        stream.play().map_err(failed)?;
        Ok(Box::new(stream))
    }
}
