#[derive(Debug, PartialEq, Eq)]
pub struct PackFile {
    pub name: &'static str,
    pub text: &'static str,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Pack {
    pub id: &'static str,
    pub label: &'static str,
    pub description: &'static str,
    pub source: &'static str,
    pub url: &'static str,
    pub licence: &'static str,
    pub version: &'static str,
    pub note: &'static str,
    pub icon: &'static str,
    pub licence_text: &'static str,
    pub skills: &'static [PackFile],
    pub roles: &'static [PackFile],
}

static PACKS: &[Pack] = include!(concat!(env!("OUT_DIR"), "/packs.rs"));

pub fn packs() -> &'static [Pack] {
    PACKS
}

pub fn pack(id: &str) -> Option<&'static Pack> {
    PACKS.iter().find(|pack| pack.id == id)
}
