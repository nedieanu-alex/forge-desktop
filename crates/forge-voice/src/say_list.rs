use crate::speaker::VoiceInfo;

#[cfg_attr(target_os = "linux", allow(dead_code))]
pub(crate) fn parse(listing: &str) -> Vec<VoiceInfo> {
    listing
        .lines()
        .filter_map(|line| {
            let line = line.split_once(" # ").map_or(line, |(left, _)| left);
            let (name, language) = line.trim_end().rsplit_once(char::is_whitespace)?;
            let name = name.trim();
            let (short, region) = language.split_once(['_', '-'])?;
            let looks_right = (2..=3).contains(&short.len())
                && short.chars().all(|c| c.is_ascii_lowercase())
                && region.chars().all(|c| c.is_ascii_alphanumeric());
            (looks_right && !name.is_empty() && !name.starts_with('-')).then(|| VoiceInfo {
                id: name.to_owned(),
                name: name.to_owned(),
                language: language.replace('_', "-"),
            })
        })
        .collect()
}

pub(crate) fn plain(text: &str) -> String {
    text.chars()
        .map(|c| match c {
            '[' | ']' => ' ',
            c if c.is_control() => ' ',
            c => c,
        })
        .collect()
}

pub(crate) fn words_per_minute(rate_pct: u16) -> u32 {
    175 * u32::from(rate_pct) / 100
}
