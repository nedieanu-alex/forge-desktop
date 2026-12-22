//! Browser safety policy in one table-driven module.

use forge_core::browser::HttpUrl;

/// Whether a top-level navigation is allowed. `HttpUrl` already accepts only http/https;
/// this function is the policy boundary used before every navigation.
pub fn top_level_url_allowed(url: &HttpUrl) -> bool {
    url.as_str().starts_with("http://") || url.as_str().starts_with("https://")
}

/// Download behavior sent to Chrome. Downloads are denied so Chrome cannot write to the
/// user's default Downloads folder.
pub fn download_behavior() -> &'static str {
    "deny"
}

/// JavaScript dialogs are auto-dismissed and logged by the service.
pub fn dialog_action() -> &'static str {
    "dismiss"
}

/// File chooser requests are intercepted and refused.
pub fn file_chooser_action() -> &'static str {
    "refuse"
}

/// Mask common credential-bearing query values in a network-log URL. Headers and bodies are
/// never logged at all.
pub fn mask_url_secrets(url: &str) -> String {
    const KEYS: &[&str] = &[
        "token",
        "access_token",
        "auth",
        "key",
        "api_key",
        "apikey",
        "password",
        "secret",
        "session",
        "signature",
    ];
    let Some((base, query)) = url.split_once('?') else {
        return url.to_owned();
    };
    let mut parts = Vec::new();
    for pair in query.split('&') {
        let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
        if KEYS.iter().any(|secret| name.eq_ignore_ascii_case(secret)) && !value.is_empty() {
            parts.push(format!("{name}=<redacted>"));
        } else {
            parts.push(pair.to_owned());
        }
    }
    format!("{base}?{}", parts.join("&"))
}
