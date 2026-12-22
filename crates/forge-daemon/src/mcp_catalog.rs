use std::path::PathBuf;

use forge_core::views_m8::CatalogKind;
use forge_install::{ArchiveKind, PinnedArchive};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogEntry {
    pub entry: String,
    pub name: String,
    pub description: String,
    pub vault_env: Vec<(String, String)>,
    pub install: Install,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Install {
    Archive {
        base_url: String,
        archive: PinnedArchive,
        args: Vec<String>,
    },
    Command {
        program: String,
        args: Vec<String>,
    },
}

impl CatalogEntry {
    pub fn kind(&self) -> CatalogKind {
        match self.install {
            Install::Archive { .. } => CatalogKind::Binary,
            Install::Command { .. } => CatalogKind::Command,
        }
    }
}

struct ArchivePin {
    os: &'static str,
    arch: &'static str,
    file: &'static str,
    size: u64,
    sha256: Option<&'static str>,
}

const GITHUB_VERSION: &str = "0.20.2";
const GITHUB_UNPACKED_MAX: u64 = 128 * 1024 * 1024;
const GITHUB_PINS: &[ArchivePin] = &[
    ArchivePin {
        os: "windows",
        arch: "x86_64",
        file: "github-mcp-server_Windows_x86_64.zip",
        size: 0,
        sha256: None,
    },
    ArchivePin {
        os: "macos",
        arch: "aarch64",
        file: "github-mcp-server_Darwin_arm64.tar.gz",
        size: 0,
        sha256: None,
    },
    ArchivePin {
        os: "macos",
        arch: "x86_64",
        file: "github-mcp-server_Darwin_x86_64.tar.gz",
        size: 0,
        sha256: None,
    },
];

const FETCH_PACKAGE: &str = "mcp-server-fetch==2025.4.7";

fn github() -> Option<CatalogEntry> {
    let pin = GITHUB_PINS
        .iter()
        .find(|pin| pin.os == std::env::consts::OS && pin.arch == std::env::consts::ARCH)?;
    Some(CatalogEntry {
        entry: "github".into(),
        name: "github".into(),
        description:
            "GitHub's own server: issues, pull requests, code search (needs a token in the Vault)"
                .into(),
        vault_env: vec![("GITHUB_PERSONAL_ACCESS_TOKEN".into(), "github-token".into())],
        install: Install::Archive {
            base_url: format!(
                "https://github.com/github/github-mcp-server/releases/download/v{GITHUB_VERSION}"
            ),
            archive: PinnedArchive {
                name: "mcp-github".into(),
                version: GITHUB_VERSION.into(),
                file: pin.file.into(),
                size: pin.size,
                sha256: pin.sha256.map(str::to_owned),
                unpacked_max: GITHUB_UNPACKED_MAX,
                kind: if pin.file.ends_with(".zip") {
                    ArchiveKind::Zip
                } else {
                    ArchiveKind::TarGz
                },
                binary_rel: PathBuf::from(format!(
                    "github-mcp-server{}",
                    std::env::consts::EXE_SUFFIX
                )),
            },
            args: vec!["stdio".into()],
        },
    })
}

fn fetch() -> CatalogEntry {
    CatalogEntry {
        entry: "fetch".into(),
        name: "fetch".into(),
        description:
            "Reference server that reads web pages as text; runs with uv, which you install".into(),
        vault_env: Vec::new(),
        install: Install::Command {
            program: "uvx".into(),
            args: vec![FETCH_PACKAGE.into()],
        },
    }
}

fn built_in() -> Vec<CatalogEntry> {
    github().into_iter().chain([fetch()]).collect()
}

#[cfg(debug_assertions)]
static TEST_ENTRIES: std::sync::Mutex<Option<Vec<CatalogEntry>>> = std::sync::Mutex::new(None);

#[cfg(debug_assertions)]
fn overridden() -> Option<Vec<CatalogEntry>> {
    TEST_ENTRIES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
}

#[cfg(not(debug_assertions))]
fn overridden() -> Option<Vec<CatalogEntry>> {
    None
}

#[cfg(debug_assertions)]
#[doc(hidden)]
pub fn set_test_entries(entries: Option<Vec<CatalogEntry>>) {
    *TEST_ENTRIES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = entries;
}

pub fn entries() -> Vec<CatalogEntry> {
    overridden().unwrap_or_else(built_in)
}

pub fn find(entry: &str) -> Option<CatalogEntry> {
    entries()
        .into_iter()
        .find(|candidate| candidate.entry == entry)
}
