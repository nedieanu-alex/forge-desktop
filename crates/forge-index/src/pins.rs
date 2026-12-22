//! Reviewed CodeGraph release pins. Updating any value here is a deliberate reviewed change;
//! the installer never follows `latest`.

pub const CODEGRAPH_VERSION: &str = "1.6.7";

pub const CODEGRAPH_NODE_ARGS: &[&str] = &[
    "--liftoff-only",
    "--disable-warning=ExperimentalWarning",
    "--max-semi-space-size=16",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TargetPin {
    /// Rust target os/arch pair in CodeGraph asset naming.
    pub target: &'static str,
    pub file: &'static str,
    pub size: u64,
    /// Lowercase hex SHA-256 from the release's `SHA256SUMS`.
    pub sha256: &'static str,
}

/// All v1.6.7 asset pins. Values match the release `SHA256SUMS` and GitHub asset metadata.
pub const PINS: &[TargetPin] = &[
    TargetPin {
        target: "darwin-arm64",
        file: "codegraph-darwin-arm64.tar.gz",
        size: 59_998_893,
        sha256: "76ed0835ec605ee7c3542325c33af358e53f75db9280eae1eea6636f62f7542e",
    },
    TargetPin {
        target: "darwin-x64",
        file: "codegraph-darwin-x64.tar.gz",
        size: 61_239_860,
        sha256: "7948dfea4a74d63bfb68c700091de89dbd372e76c47ba9ce56fecb021afa430e",
    },
    TargetPin {
        target: "linux-arm64",
        file: "codegraph-linux-arm64.tar.gz",
        size: 64_799_670,
        sha256: "bc1628a1c1aed58db08976fcbf7f297c9a166b6a112c09ca08c588549c4e4dec",
    },
    TargetPin {
        target: "linux-x64",
        file: "codegraph-linux-x64.tar.gz",
        size: 65_245_706,
        sha256: "55910bef8053997c5ffd0224e87d6543a498f0ad7ac320458fb33df662217a16",
    },
    TargetPin {
        target: "win32-arm64",
        file: "codegraph-win32-arm64.zip",
        size: 51_781_124,
        sha256: "dedf14412c1c19827bbc75391c2f1f522410b9bab4596d2139c5a94b1f11e68f",
    },
    TargetPin {
        target: "win32-x64",
        file: "codegraph-win32-x64.zip",
        size: 56_032_608,
        sha256: "b2c7c9d71ecb7616103f50b9592e15cbc21877667d3c4f530a48ed354060ad2c",
    },
];

/// Pin for the current compilation target.
pub fn current_pin() -> Option<&'static TargetPin> {
    let target = if cfg!(all(target_os = "windows", target_arch = "x86_64")) {
        "win32-x64"
    } else if cfg!(all(target_os = "windows", target_arch = "aarch64")) {
        "win32-arm64"
    } else if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        "darwin-arm64"
    } else if cfg!(all(target_os = "macos", target_arch = "x86_64")) {
        "darwin-x64"
    } else if cfg!(all(target_os = "linux", target_arch = "aarch64")) {
        "linux-arm64"
    } else if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        "linux-x64"
    } else {
        return None;
    };
    PINS.iter().find(|pin| pin.target == target)
}
