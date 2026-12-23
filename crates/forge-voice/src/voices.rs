use crate::speaker::VoiceInfo;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct SystemVoice {
    pub id: Option<String>,
    pub language: Option<String>,
}

fn parts(tag: &str) -> (String, String) {
    let tag = tag.replace('_', "-").to_lowercase();
    match tag.split_once('-') {
        Some((language, region)) => (language.to_owned(), region.to_owned()),
        None => (tag, String::new()),
    }
}

fn sounds_natural(name: &str) -> bool {
    let name = name.to_lowercase();
    ["natural", "premium", "enhanced"]
        .iter()
        .any(|word| name.contains(word))
}

pub(crate) fn pick<'a>(
    voices: &'a [VoiceInfo],
    saved: Option<&str>,
    system: &SystemVoice,
) -> Option<&'a VoiceInfo> {
    if let Some(voice) = saved.and_then(|id| voices.iter().find(|voice| voice.id == id)) {
        return Some(voice);
    }
    let own = voices
        .iter()
        .find(|voice| Some(&voice.id) == system.id.as_ref());
    let wanted = own
        .map(|voice| voice.language.as_str())
        .or(system.language.as_deref())
        .map(parts);
    let Some((language, region)) = wanted else {
        return own;
    };
    voices
        .iter()
        .filter(|voice| sounds_natural(&voice.name))
        .filter(|voice| parts(&voice.language).0 == language)
        .rev()
        .max_by_key(|voice| {
            (
                parts(&voice.language).1 == region,
                voice.name.to_lowercase().contains("premium"),
            )
        })
        .or(own)
}
