use forge_core::browser::BrowserError;
use serde::{Deserialize, Serialize};

pub const CAPTURE_SCRIPT: &str = include_str!("../assets/capture.js");
pub const HTML_MAX: usize = 2 * 1024 * 1024;
pub const AX_MAX: usize = 512 * 1024;
pub const STYLE_ROWS_MAX: usize = 2_000;
pub const ASSETS_MAX: usize = 500;
pub const PNG_MAX: usize = 8 * 1024 * 1024;
pub const EVAL_REPLY_MAX: usize = 16 * 1024 * 1024;
pub const CAPTURE_WORLD: &str = "forge-capture";
const URL_MAX: usize = 2_048;
const TITLE_MAX: usize = 300;
const STYLE_TEXT_MAX: usize = 200;
const KIND_MAX: usize = 32;

pub fn cut(text: &mut String, max: usize) -> bool {
    if text.len() <= max {
        return false;
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text.truncate(end);
    true
}

impl PageRaw {
    pub fn from_eval(reply: &serde_json::Value) -> Result<PageRaw, BrowserError> {
        if reply.get("exceptionDetails").is_some() {
            return Err(BrowserError::Backend(
                "the capture script failed on this page".into(),
            ));
        }
        let text = reply
            .get("result")
            .and_then(|result| result.get("value"))
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| BrowserError::Backend("the capture script returned nothing".into()))?;
        if text.len() > EVAL_REPLY_MAX {
            return Err(BrowserError::Backend(format!(
                "the capture script reply is over {} MiB; the page is too large to capture",
                EVAL_REPLY_MAX / (1024 * 1024)
            )));
        }
        let raw: PageRaw = serde_json::from_str(text)
            .map_err(|err| BrowserError::Backend(format!("the capture script reply: {err}")))?;
        Ok(raw.capped())
    }

    pub fn capped(mut self) -> PageRaw {
        cut(&mut self.url, URL_MAX);
        cut(&mut self.title, TITLE_MAX);
        cut(&mut self.html, HTML_MAX);
        self.styles.truncate(STYLE_ROWS_MAX);
        for row in &mut self.styles {
            cut(&mut row.property, STYLE_TEXT_MAX);
            cut(&mut row.value, STYLE_TEXT_MAX);
        }
        self.assets.truncate(ASSETS_MAX);
        for row in &mut self.assets {
            cut(&mut row.kind, KIND_MAX);
            cut(&mut row.url, URL_MAX);
        }
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StyleTally {
    pub property: String,
    pub value: String,
    pub count: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AssetRow {
    pub kind: String,
    pub url: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PageRaw {
    pub url: String,
    pub title: String,
    pub html: String,
    pub styles: Vec<StyleTally>,
    pub assets: Vec<AssetRow>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageCapture {
    pub raw: PageRaw,
    pub ax_text: String,
    pub png: Vec<u8>,
    pub status: Option<u16>,
    pub console_errors: Vec<String>,
}
