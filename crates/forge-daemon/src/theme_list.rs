//! The short list of themes Forge offers. Each one downloads from its author's own GitHub
//! repository, at one fixed commit, and only when someone asks to install it.

use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use forge_canvas::content_hash;
use forge_core::ipc_m8::ThemeKind;
use forge_core::views_m8::StoreRow;
use forge_themes::MAX_THEME_BYTES;

const HOST: &str = "https://raw.githubusercontent.com";
const FILE_WAIT: Duration = Duration::from_secs(10);

pub(crate) type SourceFuture<'a, T> =
    Pin<Box<dyn Future<Output = Result<T, SourceError>> + Send + 'a>>;

#[derive(Debug, thiserror::Error)]
pub(crate) enum SourceError {
    #[error("no theme `{0}` in the list; theme.search shows the ids")]
    Unknown(String),
    #[error("the list has colour themes only; import an icon set folder instead")]
    NoIcons,
    #[error("the download failed ({0}); check the connection and try again")]
    Download(String),
    #[error("the file at the author's page is not the one Forge knows, so nothing was saved")]
    Changed,
}

#[cfg_attr(not(test), allow(dead_code))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Download {
    Themes(Vec<Vec<u8>>),
    Icons {
        manifest: Vec<u8>,
        files: Vec<(String, Vec<u8>)>,
    },
}

impl Download {
    pub(crate) fn bytes(&self) -> usize {
        match self {
            Download::Themes(files) => files.iter().map(Vec::len).sum(),
            Download::Icons { manifest, files } => {
                manifest.len() + files.iter().map(|(_, bytes)| bytes.len()).sum::<usize>()
            }
        }
    }
}

pub(crate) trait ThemeSource: Send + Sync {
    fn search<'a>(&'a self, query: &'a str) -> SourceFuture<'a, Vec<StoreRow>>;

    fn download<'a>(&'a self, id: &'a str, kind: ThemeKind) -> SourceFuture<'a, Download>;
}

struct Listed {
    id: &'static str,
    /// The family name inside the theme file.
    name: &'static str,
    author: &'static str,
    licence: &'static str,
    repo: &'static str,
    commit: &'static str,
    /// (path in the repository, SHA-256 of the file)
    files: &'static [(&'static str, &'static str)],
}

const LISTED: &[Listed] = &[
    Listed {
        id: "dracula",
        name: "Dracula",
        author: "Dracula Theme",
        licence: "MIT",
        repo: "dracula/zed",
        commit: "c419d710e77f22ec4e4e8481324b93ef0916d368",
        files: &[(
            "themes/dracula.json",
            "6ae73b6dc4a7cb1c2264c36fe7238cc63e9e8e5d2ab6cecd661f288400b49fb0",
        )],
    },
    Listed {
        id: "catppuccin",
        name: "Catppuccin",
        author: "Catppuccin",
        licence: "MIT",
        repo: "catppuccin/zed",
        commit: "4314cb05c74d141b7962290a41d6087e8c0ad02f",
        files: &[(
            "themes/catppuccin-mauve.json",
            "b8f13dcb1e914f559666ccf0c39fa22d9d08aebb8461d75f88e05a03bb9ec1b1",
        )],
    },
    Listed {
        id: "tokyo-night",
        name: "Tokyo Night",
        author: "Austin Saunders",
        licence: "MIT",
        repo: "ssaunderss/zed-tokyo-night",
        commit: "43d436251e5246647d3a0da0d710c04df9cd68f7",
        files: &[(
            "themes/tokyo-night.json",
            "aeff0e3eb4dacca42eff24ad9d6950a7fb4d164b4caa273164c5ff01525b213b",
        )],
    },
    Listed {
        id: "github",
        name: "GitHub Theme",
        author: "Pyae Sone Aung",
        licence: "MIT",
        repo: "PyaeSoneAungRgn/github-zed-theme",
        commit: "e76635cac62edaa1c66070e46f8a393008f2869a",
        files: &[(
            "themes/github_theme.json",
            "8c9bcb404e1450379a6eb9b4306bf347d9480d9a049311c3db522bf714e4c06f",
        )],
    },
    Listed {
        id: "nord",
        name: "Nord",
        author: "Sergei Metlenkin",
        licence: "MIT",
        repo: "mikasius/zed-nord-theme",
        commit: "d0b459c49797aec598622bed992537e4a83688da",
        files: &[(
            "themes/nord.json",
            "08e36f091ab7e5b41ed08410c8c5a8f732a57988ea38025cba8bd2a906e9ba11",
        )],
    },
    Listed {
        id: "rose-pine",
        name: "Rosé Pine",
        author: "Rosé Pine",
        licence: "MIT",
        repo: "rose-pine/zed",
        commit: "1446d31a2eec6bee627883d523ec63ef5c78ec9b",
        files: &[
            (
                "themes/rose-pine.json",
                "a4ee7760db7934844a1416b43f28507f696d7a1ecf616b751be11c89eb8c1fbc",
            ),
            (
                "themes/rose-pine-moon.json",
                "f7b50cc8e5b70dc8dcaeefd9be5ed07e9293f9ed204f580c96520c9582912040",
            ),
            (
                "themes/rose-pine-dawn.json",
                "facbb655ef885fe78287448db2e677a9161e1284050647ae3b36d71553a51a2a",
            ),
        ],
    },
    Listed {
        id: "gruvbox-material",
        name: "Gruvbox Material",
        author: "Daniil Shilo",
        licence: "MIT",
        repo: "tokiory/zed-gruvbox-material",
        commit: "45664f74f891b134af0509d329bd2ef597fb743a",
        files: &[(
            "themes/gruvbox-material.json",
            "cbc20403f52bcf788d924593555caae350cd8bf6f4060ebf29994791b49026a3",
        )],
    },
    Listed {
        id: "kanagawa",
        name: "Kanagawa",
        author: "Ethan Gilmore",
        licence: "MIT",
        repo: "ethangilmore/zed-kanagawa",
        commit: "e844633f3e64d208459d65f246190491ad0a61df",
        files: &[(
            "themes/Kanagawa.json",
            "f805d1f5b074f7381991a75b418c01c545a0590a42cdc9b98f2d035cca2e1933",
        )],
    },
    Listed {
        id: "vesper",
        name: "Vesper",
        author: "Igor Bedesqui",
        licence: "MIT",
        repo: "bdsqqq/vesper-zed",
        commit: "a99fa48e91067a5a803ff736d82191cdd903f09f",
        files: &[(
            "themes/vesper-dark.json",
            "35effa2819ea2f85e8e16d3f42ab932b627a0df9ec57deb02f141c58db3f663d",
        )],
    },
    Listed {
        id: "macos-classic",
        name: "macOS Classic",
        author: "Jason Lee",
        licence: "MIT",
        repo: "huacnlee/zed-theme-macos-classic",
        commit: "22266e11c4b8962be2e259011251b4016ff00552",
        files: &[(
            "themes/macos-classic.json",
            "04a8f55a46b1efa986ab83c8023fdffaa5d767c011543f11b675c12f9e91b30c",
        )],
    },
];

/// The built-in list. Searching it stays on this computer.
pub(crate) struct AuthorPages;

impl ThemeSource for AuthorPages {
    fn search<'a>(&'a self, query: &'a str) -> SourceFuture<'a, Vec<StoreRow>> {
        let needle = query.trim().to_lowercase();
        let rows = LISTED
            .iter()
            .filter(|theme| {
                [theme.id, theme.name, theme.author]
                    .iter()
                    .any(|text| text.to_lowercase().contains(&needle))
            })
            .map(|theme| StoreRow {
                id: theme.id.to_owned(),
                name: theme.name.to_owned(),
                kind: ThemeKind::Theme,
                author: Some(theme.author.to_owned()),
                description: format!("{} licence · github.com/{}", theme.licence, theme.repo),
                downloads: None,
            })
            .collect();
        Box::pin(async move { Ok(rows) })
    }

    fn download<'a>(&'a self, id: &'a str, kind: ThemeKind) -> SourceFuture<'a, Download> {
        Box::pin(async move {
            if kind == ThemeKind::Icons {
                return Err(SourceError::NoIcons);
            }
            let theme = LISTED
                .iter()
                .find(|theme| theme.id == id)
                .ok_or_else(|| SourceError::Unknown(id.to_owned()))?;
            let client = reqwest::Client::builder()
                .https_only(true)
                .redirect(reqwest::redirect::Policy::none())
                .timeout(FILE_WAIT)
                .user_agent("Forge")
                .build()
                .map_err(|err| SourceError::Download(err.to_string()))?;
            let mut files = Vec::with_capacity(theme.files.len());
            for (path, sha256) in theme.files {
                let url = format!("{HOST}/{}/{}/{path}", theme.repo, theme.commit);
                files.push(checked(fetch(&client, &url).await?, sha256)?);
            }
            Ok(Download::Themes(files))
        })
    }
}

fn checked(bytes: Vec<u8>, sha256: &str) -> Result<Vec<u8>, SourceError> {
    if content_hash(&bytes) == sha256 {
        Ok(bytes)
    } else {
        Err(SourceError::Changed)
    }
}

async fn fetch(client: &reqwest::Client, url: &str) -> Result<Vec<u8>, SourceError> {
    let failed = |err: reqwest::Error| SourceError::Download(err.without_url().to_string());
    let mut response = client
        .get(url)
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(failed)?;
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(failed)? {
        if body.len() + chunk.len() > MAX_THEME_BYTES {
            return Err(SourceError::Changed);
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}
