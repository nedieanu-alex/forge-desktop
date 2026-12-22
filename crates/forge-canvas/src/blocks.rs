use crate::CanvasError;

pub const KINDS: &[&str] = &[
    "hero",
    "heading",
    "text",
    "button",
    "image",
    "section",
    "card-grid",
    "nav",
    "footer",
];

pub const BLOCKS_MAX: usize = 20;
pub const GRID_MAX: usize = 6;
const GRID_DEFAULT: usize = 3;
const TEXT_MAX: usize = 400;

const CENTER: &str = "text-align:center";
const BUTTON: &str = "display:inline-block;padding:12px 28px;border-radius:8px;background:var(--accent,#2f5bea);color:var(--on-accent,#fff);font-size:16px;text-decoration:none";

struct Slots<'a> {
    texts: &'a [String],
    next: usize,
}

impl Slots<'_> {
    fn take(&mut self, fallback: &str) -> String {
        let text = self.texts.get(self.next).map_or(fallback, String::as_str);
        self.next += 1;
        escape(text)
    }
}

fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars().take(TEXT_MAX) {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            other if other.is_control() && other != '\n' => {}
            other => out.push(other),
        }
    }
    out
}

fn kind_list() -> Vec<String> {
    KINDS.iter().map(|kind| (*kind).to_owned()).collect()
}

fn split_kind(kind: &str) -> Result<(&str, Option<usize>), CanvasError> {
    let (name, count) = match kind.split_once(':') {
        Some((name, count)) => (name, Some(count)),
        None => (kind, None),
    };
    if !KINDS.contains(&name) {
        return Err(CanvasError::NotFound {
            what: format!("block kind `{kind}`"),
            valid: kind_list(),
        });
    }
    let Some(count) = count else {
        return Ok((name, None));
    };
    let number = count
        .parse::<usize>()
        .ok()
        .filter(|n| (1..=GRID_MAX).contains(n));
    match (name, number) {
        ("card-grid", Some(number)) => Ok((name, Some(number))),
        ("card-grid", None) => Err(CanvasError::Invalid {
            field: "blocks".to_owned(),
            why: format!("`{kind}`: the card count must be 1 to {GRID_MAX}, as card-grid:3"),
        }),
        _ => Err(CanvasError::Invalid {
            field: "blocks".to_owned(),
            why: format!("`{kind}`: only card-grid takes a count"),
        }),
    }
}

fn block(name: &str, count: Option<usize>, slots: &mut Slots<'_>) -> String {
    match name {
        "hero" => {
            let headline = slots.take("Headline that says what this is");
            let sub = slots.take("One short line that explains it");
            let label = slots.take("Get started");
            format!(
                "<section class=\"blk-hero\" style=\"padding:96px 64px;{CENTER};background:var(--hero-bg,#f4f4f6);color:var(--fg,#111)\"><h1 style=\"margin:0 0 16px;font-size:56px;line-height:1.1\">{headline}</h1><p style=\"margin:0 auto 32px;max-width:640px;font-size:20px;line-height:1.5\">{sub}</p><a class=\"blk-button\" href=\"#\" style=\"{BUTTON}\">{label}</a></section>"
            )
        }
        "heading" => {
            let text = slots.take("Section heading");
            format!(
                "<h2 class=\"blk-heading\" style=\"margin:48px 64px 16px;font-size:36px;line-height:1.2;color:var(--fg,#111)\">{text}</h2>"
            )
        }
        "text" => {
            let text = slots.take("A paragraph of body text.");
            format!(
                "<p class=\"blk-text\" style=\"margin:0 64px 16px;max-width:720px;font-size:18px;line-height:1.6;color:var(--fg,#111)\">{text}</p>"
            )
        }
        "button" => {
            let label = slots.take("Button");
            format!(
                "<div class=\"blk-button-row\" style=\"margin:16px 64px\"><a class=\"blk-button\" href=\"#\" style=\"{BUTTON}\">{label}</a></div>"
            )
        }
        "image" => {
            let alt = slots.take("Image");
            format!(
                "<div class=\"blk-image\" role=\"img\" aria-label=\"{alt}\" style=\"margin:16px 64px;height:320px;border-radius:12px;background:linear-gradient(135deg,#dfe3ea,#c3cad6)\"></div>"
            )
        }
        "section" => {
            let title = slots.take("Section title");
            let body = slots.take("What this section is about, in a sentence or two.");
            format!(
                "<section class=\"blk-section\" style=\"padding:64px;color:var(--fg,#111)\"><h2 style=\"margin:0 0 12px;font-size:32px\">{title}</h2><p style=\"margin:0;max-width:720px;font-size:18px;line-height:1.6\">{body}</p></section>"
            )
        }
        "card-grid" => {
            let cards = count.unwrap_or(GRID_DEFAULT);
            let mut out = format!(
                "<section class=\"blk-card-grid\" style=\"display:grid;grid-template-columns:repeat({cards},1fr);gap:24px;padding:48px 64px\">"
            );
            for _ in 0..cards {
                let title = slots.take("Card title");
                let body = slots.take("A short description for this card.");
                out.push_str(&format!(
                    "<article class=\"blk-card\" style=\"padding:24px;border-radius:12px;background:var(--card-bg,#fff);border:1px solid #e1e4ea;color:var(--fg,#111)\"><h3 style=\"margin:0 0 8px;font-size:20px\">{title}</h3><p style=\"margin:0;font-size:16px;line-height:1.5\">{body}</p></article>"
                ));
            }
            out.push_str("</section>");
            out
        }
        "nav" => {
            let brand = slots.take("Brand");
            let links = [
                slots.take("Product"),
                slots.take("Pricing"),
                slots.take("Contact"),
            ];
            let mut out = format!(
                "<nav class=\"blk-nav\" style=\"display:flex;align-items:center;justify-content:space-between;padding:20px 64px;color:var(--fg,#111)\"><strong style=\"font-size:20px\">{brand}</strong><div style=\"display:flex;gap:24px\">"
            );
            for link in links {
                out.push_str(&format!(
                    "<a href=\"#\" style=\"color:inherit;text-decoration:none\">{link}</a>"
                ));
            }
            out.push_str("</div></nav>");
            out
        }
        _ => {
            let text = slots.take("Copyright and contact line");
            format!(
                "<footer class=\"blk-footer\" style=\"padding:32px 64px;{CENTER};font-size:14px;background:var(--footer-bg,#f4f4f6);color:var(--fg,#111)\">{text}</footer>"
            )
        }
    }
}

pub fn render(kinds: &[String], texts: &[String]) -> Result<String, CanvasError> {
    if kinds.is_empty() {
        return Err(CanvasError::Invalid {
            field: "blocks".to_owned(),
            why: format!("name at least one block kind: {}", KINDS.join(", ")),
        });
    }
    if kinds.len() > BLOCKS_MAX {
        return Err(CanvasError::Invalid {
            field: "blocks".to_owned(),
            why: format!(
                "{} blocks sent; insert at most {BLOCKS_MAX} at a time",
                kinds.len()
            ),
        });
    }
    let parsed = kinds
        .iter()
        .map(|kind| split_kind(kind))
        .collect::<Result<Vec<_>, _>>()?;
    let mut slots = Slots { texts, next: 0 };
    let out: String = parsed
        .into_iter()
        .map(|(name, count)| block(name, count, &mut slots))
        .collect();
    if slots.next < texts.len() {
        return Err(CanvasError::Invalid {
            field: "texts".to_owned(),
            why: format!(
                "these blocks take {} texts in order, {} sent; send fewer or add blocks",
                slots.next,
                texts.len()
            ),
        });
    }
    Ok(out)
}
