//! Forge's own file icons: white outlines on a 15 unit box, coloured from the theme when painted.

use egui::Color32;

use crate::theme::Theme;

#[derive(Clone, Copy)]
enum Role {
    Blue,
    Green,
    Cyan,
    Number,
    Function,
    String,
    Keyword,
    Plain,
    Error,
    Muted,
}

macro_rules! glyphs {
    ($($glyph:ident => $file:literal, $role:ident;)*) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub enum Glyph {
            $($glyph),*
        }

        impl Glyph {
            pub const ALL: &[Glyph] = &[$(Glyph::$glyph),*];

            pub fn svg(self) -> &'static [u8] {
                match self {
                    $(Glyph::$glyph => {
                        include_bytes!(concat!("../../../assets/file-icons/", $file, ".svg"))
                    })*
                }
            }

            fn role(self) -> Role {
                match self {
                    $(Glyph::$glyph => Role::$role),*
                }
            }
        }
    };
}

glyphs! {
    TypeScript => "typescript", Blue;
    JavaScript => "javascript", Number;
    Tsx => "tsx", Blue;
    Jsx => "jsx", Number;
    Rust => "rust", Function;
    Python => "python", Cyan;
    Html => "html", Function;
    Css => "css", Blue;
    Scss => "css", Keyword;
    Json => "json", Number;
    Toml => "toml", Muted;
    Yaml => "yaml", Keyword;
    Markdown => "markdown", Plain;
    Text => "text", Muted;
    Image => "image", Keyword;
    Svg => "svg", Number;
    Font => "font", Error;
    Shell => "shell", Green;
    Sql => "sql", String;
    Lock => "lock", Muted;
    Git => "git", Function;
    Config => "config", Muted;
    Licence => "licence", Number;
    Container => "container", Blue;
    Archive => "archive", Number;
    Audio => "audio", Keyword;
    Video => "video", Keyword;
    Pdf => "pdf", Error;
    Database => "database", String;
    C => "c", Blue;
    Header => "header", Keyword;
    Cpp => "cpp", Blue;
    CSharp => "csharp", Green;
    Go => "go", Cyan;
    Java => "java", Error;
    File => "file", Muted;
    Folder => "folder", Muted;
    FolderOpen => "folder-open", Muted;
}

const NAMES: &[(Glyph, &[&str])] = &[
    (
        Glyph::Lock,
        &[
            "package-lock.json",
            "npm-shrinkwrap.json",
            "pnpm-lock.yaml",
            "bun.lockb",
            "go.sum",
        ],
    ),
    (
        Glyph::Git,
        &[
            ".gitignore",
            ".gitattributes",
            ".gitmodules",
            ".gitkeep",
            ".gitconfig",
            ".mailmap",
        ],
    ),
    (
        Glyph::Container,
        &[
            "dockerfile",
            "containerfile",
            ".dockerignore",
            "docker-compose.yml",
            "docker-compose.yaml",
            "compose.yml",
            "compose.yaml",
        ],
    ),
    (
        Glyph::Config,
        &[
            ".editorconfig",
            ".npmrc",
            ".nvmrc",
            ".yarnrc",
            ".prettierrc",
            ".eslintrc",
            ".babelrc",
            ".flake8",
            ".htaccess",
            "cmakelists.txt",
        ],
    ),
    (
        Glyph::Shell,
        &["makefile", ".bashrc", ".bash_profile", ".zshrc", ".profile"],
    ),
    (Glyph::Go, &["go.mod"]),
];

const EXTENSIONS: &[(Glyph, &[&str])] = &[
    (Glyph::TypeScript, &["ts", "mts", "cts"]),
    (Glyph::JavaScript, &["js", "mjs", "cjs"]),
    (Glyph::Tsx, &["tsx"]),
    (Glyph::Jsx, &["jsx"]),
    (Glyph::Rust, &["rs"]),
    (Glyph::Python, &["py", "pyi", "pyw"]),
    (
        Glyph::Html,
        &["html", "htm", "xhtml", "xml", "vue", "svelte", "astro"],
    ),
    (Glyph::Css, &["css"]),
    (Glyph::Scss, &["scss", "sass", "less"]),
    (Glyph::Json, &["json", "jsonc", "json5", "jsonl"]),
    (Glyph::Toml, &["toml"]),
    (Glyph::Yaml, &["yaml", "yml"]),
    (Glyph::Markdown, &["md", "markdown", "mdx"]),
    (Glyph::Text, &["txt", "text", "log", "rst", "csv", "tsv"]),
    (
        Glyph::Image,
        &[
            "png", "jpg", "jpeg", "gif", "webp", "bmp", "ico", "icns", "tif", "tiff", "avif",
            "heic",
        ],
    ),
    (Glyph::Svg, &["svg"]),
    (Glyph::Font, &["ttf", "otf", "woff", "woff2", "eot"]),
    (
        Glyph::Shell,
        &[
            "sh", "bash", "zsh", "fish", "ps1", "psm1", "psd1", "bat", "cmd",
        ],
    ),
    (Glyph::Sql, &["sql"]),
    (Glyph::Lock, &["lock"]),
    (Glyph::Config, &["ini", "cfg", "conf", "properties", "env"]),
    (Glyph::Container, &["dockerfile"]),
    (
        Glyph::Archive,
        &[
            "zip", "tar", "gz", "tgz", "bz2", "xz", "zst", "7z", "rar", "jar",
        ],
    ),
    (
        Glyph::Audio,
        &["mp3", "wav", "flac", "ogg", "m4a", "aac", "opus"],
    ),
    (Glyph::Video, &["mp4", "mov", "webm", "mkv", "avi", "m4v"]),
    (Glyph::Pdf, &["pdf"]),
    (Glyph::Database, &["db", "sqlite", "sqlite3", "mdb"]),
    (Glyph::C, &["c"]),
    (Glyph::Header, &["h"]),
    (Glyph::Cpp, &["cpp", "cc", "cxx", "hpp", "hh", "hxx"]),
    (Glyph::CSharp, &["cs"]),
    (Glyph::Go, &["go"]),
    (Glyph::Java, &["java"]),
];

fn lookup(table: &[(Glyph, &[&str])], text: &str) -> Option<Glyph> {
    table
        .iter()
        .find(|(_, known)| known.iter().any(|one| one.eq_ignore_ascii_case(text)))
        .map(|(glyph, _)| *glyph)
}

/// `name` is `word`, or `word` followed by one of `after`.
fn starts(name: &str, word: &str, after: &[char]) -> bool {
    name.get(..word.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(word))
        && name[word.len()..]
            .chars()
            .next()
            .is_none_or(|next| after.contains(&next))
}

impl Glyph {
    /// Called for every visible row on every frame, so it does not allocate.
    pub fn for_file(name: &str) -> Glyph {
        if let Some(glyph) = lookup(NAMES, name) {
            return glyph;
        }
        if ["license", "licence", "copying", "unlicense"]
            .iter()
            .any(|word| starts(name, word, &['.', '-']))
        {
            return Glyph::Licence;
        }
        if starts(name, ".env", &['.']) {
            return Glyph::Config;
        }
        if starts(name, "dockerfile", &['.']) {
            return Glyph::Container;
        }
        name.rsplit_once('.')
            .and_then(|(_, extension)| lookup(EXTENSIONS, extension))
            .unwrap_or(Glyph::File)
    }

    pub fn tint(self, theme: &Theme) -> Color32 {
        match self.role() {
            Role::Blue => theme.ansi.blue,
            Role::Green => theme.ansi.green,
            Role::Cyan => theme.ansi.cyan,
            Role::Number => theme.syntax.number,
            Role::Function => theme.syntax.function,
            Role::String => theme.syntax.string,
            Role::Keyword => theme.syntax.keyword,
            Role::Plain => theme.colors.text_2,
            Role::Error => theme.colors.error,
            Role::Muted => theme.colors.text_muted,
        }
    }
}
