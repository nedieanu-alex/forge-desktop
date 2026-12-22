pub fn asset(path: &str) -> Option<(&'static [u8], &'static str)> {
    match path {
        "/" | "/pair" | "/index.html" => Some((
            include_bytes!("../assets/index.html"),
            "text/html; charset=utf-8",
        )),
        "/assets/app.css" => Some((
            include_bytes!("../assets/app.css"),
            "text/css; charset=utf-8",
        )),
        "/assets/app.js" => Some((
            include_bytes!("../assets/app.js"),
            "text/javascript; charset=utf-8",
        )),
        "/assets/icon.svg" => Some((include_bytes!("../assets/icon.svg"), "image/svg+xml")),
        "/assets/inter-400.ttf" => Some((
            include_bytes!("../../forge-ui/assets/fonts/Inter-Regular.ttf"),
            "font/ttf",
        )),
        "/assets/inter-600.ttf" => Some((
            include_bytes!("../../forge-ui/assets/fonts/Inter-SemiBold.ttf"),
            "font/ttf",
        )),
        _ => None,
    }
}

pub fn etag(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(bytes);
    let hex: String = digest
        .iter()
        .take(12)
        .map(|byte| format!("{byte:02x}"))
        .collect();
    format!("\"{hex}\"")
}
