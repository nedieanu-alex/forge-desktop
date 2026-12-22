pub const CSP: &str = "default-src 'none'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; font-src 'self' data:; script-src 'none'; frame-src 'self'; connect-src 'none'; form-action 'none'";
pub const HOST_CSP: &str = "default-src 'none'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; font-src 'self' data:; script-src 'self'; frame-src 'self'; connect-src 'none'; form-action 'none'";

fn escape_attr(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '"' => out.push_str("&quot;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            other => out.push(other),
        }
    }
    out
}

fn neutralise_style_end(css: &str) -> String {
    let mut out = String::with_capacity(css.len());
    let lower = css.to_ascii_lowercase();
    let mut at = 0;
    while let Some(found) = lower[at..].find("</style") {
        let cut = at + found;
        out.push_str(&css[at..cut]);
        out.push_str("<\\/style");
        at = cut + "</style".len();
    }
    out.push_str(&css[at..]);
    out
}

pub fn board_document(fragment: &str, canvas_css: Option<&str>, base_url: &str) -> String {
    let mut out = String::with_capacity(fragment.len() + 512);
    out.push_str("<!doctype html><html><head><meta charset=\"utf-8\">");
    out.push_str("<meta http-equiv=\"Content-Security-Policy\" content=\"");
    out.push_str(&escape_attr(CSP));
    out.push_str("\"><base href=\"");
    out.push_str(&escape_attr(base_url));
    out.push_str("\"><style>body{margin:0;font-family:system-ui,sans-serif}</style>");
    if let Some(css) = canvas_css {
        out.push_str("<style>");
        out.push_str(&neutralise_style_end(css));
        out.push_str("</style>");
    }
    out.push_str("</head><body>");
    out.push_str(fragment);
    out.push_str("</body></html>");
    out
}
