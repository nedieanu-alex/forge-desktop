use std::time::Duration;

pub(crate) const POINTS_PER_SECOND: u32 = 30;
const QUIETEST_REFERENCE: f32 = 0.05;
const FALL_PER_POINT: f32 = 0.25;

#[derive(Debug, Clone, PartialEq)]
pub struct Loudness {
    points: Vec<f32>,
    length: Duration,
}

impl Loudness {
    pub fn points(&self) -> &[f32] {
        &self.points
    }

    pub fn length(&self) -> Duration {
        self.length
    }

    pub fn at(&self, position: Duration) -> f32 {
        if position >= self.length || self.points.is_empty() {
            return 0.0;
        }
        let place = position.as_secs_f32() * POINTS_PER_SECOND as f32 - 0.5;
        let before = place.floor();
        let mix = place - before;
        let point = |index: f32| -> f32 {
            if index < 0.0 {
                return 0.0;
            }
            self.points.get(index as usize).copied().unwrap_or(0.0)
        };
        point(before) * (1.0 - mix) + point(before + 1.0) * mix
    }
}

struct Pcm<'a> {
    channels: usize,
    rate: u32,
    samples: &'a [u8],
}

fn u16_at(bytes: &[u8], at: usize) -> Option<u16> {
    let pair = bytes.get(at..at.checked_add(2)?)?;
    Some(u16::from_le_bytes([pair[0], pair[1]]))
}

fn u32_at(bytes: &[u8], at: usize) -> Option<u32> {
    let four = bytes.get(at..at.checked_add(4)?)?;
    Some(u32::from_le_bytes([four[0], four[1], four[2], four[3]]))
}

fn pcm(wav: &[u8]) -> Option<Pcm<'_>> {
    const PLAIN: u16 = 1;
    const EXTENSIBLE: u16 = 0xFFFE;
    if wav.get(..4)? != b"RIFF" || wav.get(8..12)? != b"WAVE" {
        return None;
    }
    let mut format = None;
    let mut at = 12;
    loop {
        let id = wav.get(at..at + 4)?;
        let size = u32_at(wav, at + 4)? as usize;
        let body = at + 8;
        if id == b"fmt " {
            let tag = u16_at(wav, body)?;
            let channels = usize::from(u16_at(wav, body + 2)?);
            let rate = u32_at(wav, body + 4)?;
            let bits = u16_at(wav, body + 14)?;
            if !matches!(tag, PLAIN | EXTENSIBLE) || bits != 16 || channels == 0 || rate == 0 {
                return None;
            }
            format = Some((channels, rate));
        } else if id == b"data" {
            let (channels, rate) = format?;
            let end = body.saturating_add(size).min(wav.len());
            return Some(Pcm {
                channels,
                rate,
                samples: wav.get(body..end)?,
            });
        }
        at = body.checked_add(size)?.checked_add(size % 2)?;
    }
}

pub fn curve(wav: &[u8]) -> Option<Loudness> {
    let pcm = pcm(wav)?;
    let frame = pcm.channels * 2;
    let frames = pcm.samples.len() / frame;
    if frames == 0 {
        return None;
    }
    let length = Duration::from_secs_f64(frames as f64 / f64::from(pcm.rate));
    let per_point = (pcm.rate / POINTS_PER_SECOND).max(1) as usize;
    let mut points: Vec<f32> = pcm.samples[..frames * frame]
        .chunks(per_point * frame)
        .map(|chunk| {
            let (pairs, _) = chunk.as_chunks::<2>();
            let sum: f64 = pairs
                .iter()
                .map(|pair| f64::from(i16::from_le_bytes(*pair)) / 32768.0)
                .map(|sample| sample * sample)
                .sum();
            (sum / pairs.len().max(1) as f64).sqrt() as f32
        })
        .collect();
    let loudest = points
        .iter()
        .copied()
        .fold(QUIETEST_REFERENCE, |most, point| most.max(point));
    let mut last = 0.0f32;
    for point in &mut points {
        let level = (*point / loudest).clamp(0.0, 1.0).powf(0.7);
        *point = level.max(last - FALL_PER_POINT).max(0.0);
        last = *point;
    }
    Some(Loudness { points, length })
}
