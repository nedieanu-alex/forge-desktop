const LOC_MAX: usize = 2_048;

pub fn sitemap_urls(xml: &str, cap: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut at = 0;
    while out.len() < cap {
        let Some(open) = find_ci(&xml[at..], "<loc>") else {
            break;
        };
        let start = at + open + "<loc>".len();
        let Some(close) = find_ci(&xml[start..], "</loc>") else {
            break;
        };
        let raw = xml[start..start + close].trim();
        let raw = raw
            .strip_prefix("<![CDATA[")
            .and_then(|inner| inner.strip_suffix("]]>"))
            .unwrap_or(raw)
            .trim();
        let loc = forge_canvas::scan::decode_entities(raw);
        if !loc.is_empty() && loc.len() <= LOC_MAX {
            out.push(loc);
        }
        at = start + close + "</loc>".len();
    }
    out
}

pub fn is_index(xml: &str) -> bool {
    find_ci(xml, "<sitemapindex").is_some()
}

fn find_ci(haystack: &str, needle: &str) -> Option<usize> {
    let needle = needle.as_bytes();
    haystack
        .as_bytes()
        .windows(needle.len())
        .position(|window| window.eq_ignore_ascii_case(needle))
}
