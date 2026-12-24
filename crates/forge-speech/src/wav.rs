use std::io;
use std::path::Path;

pub fn read(path: &Path) -> io::Result<(u32, Vec<f32>)> {
    let bytes = std::fs::read(path)?;
    parse(&bytes).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "only 16-bit mono WAV files can be read",
        )
    })
}

fn parse(bytes: &[u8]) -> Option<(u32, Vec<f32>)> {
    let long = |at: usize| Some(u32::from_le_bytes(*bytes.get(at..)?.first_chunk()?));
    let short = |at: usize| Some(u16::from_le_bytes(*bytes.get(at..)?.first_chunk()?));
    let mut rate = None;
    let mut at = 12;
    loop {
        let id = bytes.get(at..at + 4)?;
        let size = long(at + 4)? as usize;
        let body = at + 8;
        if id == b"fmt " {
            if (short(body)?, short(body + 2)?, short(body + 14)?) != (1, 1, 16) {
                return None;
            }
            rate = long(body + 4);
        } else if id == b"data" {
            let end = body.saturating_add(size).min(bytes.len());
            let (samples, _) = bytes[body..end].as_chunks::<2>();
            let sound = samples
                .iter()
                .map(|s| f32::from(i16::from_le_bytes(*s)) / 32_768.0)
                .collect();
            return Some((rate?, sound));
        }
        at = body.checked_add(size)?.checked_add(size % 2)?;
    }
}

pub fn write(path: &Path, rate: u32, sound: &[f32]) -> io::Result<()> {
    let size = (sound.len() * 2) as u32;
    let mut out = Vec::with_capacity(44 + sound.len() * 2);
    out.extend(b"RIFF");
    out.extend((36 + size).to_le_bytes());
    out.extend(b"WAVEfmt ");
    out.extend(16u32.to_le_bytes());
    out.extend([1, 0, 1, 0]);
    out.extend(rate.to_le_bytes());
    out.extend((rate * 2).to_le_bytes());
    out.extend([2, 0, 16, 0]);
    out.extend(b"data");
    out.extend(size.to_le_bytes());
    for v in sound {
        out.extend(((v * 32_768.0).round().clamp(-32_768.0, 32_767.0) as i16).to_le_bytes());
    }
    std::fs::write(path, out)
}
