use serde::{Deserialize, Serialize};

use super::schema::{Schema, SchemaViolation};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SurfaceErrorCode {
    UnknownAction,
    UnknownResource,
    UnknownTopic,
    BadInput,
    NotAllowed,
    NeedsGrant,
    NeedsApproval,
    NotFound,
    Stale,
    Busy,
    NoWindow,
    Unavailable,
    Internal,
}

impl SurfaceErrorCode {
    pub fn as_str(self) -> &'static str {
        match self {
            SurfaceErrorCode::UnknownAction => "unknown_action",
            SurfaceErrorCode::UnknownResource => "unknown_resource",
            SurfaceErrorCode::UnknownTopic => "unknown_topic",
            SurfaceErrorCode::BadInput => "bad_input",
            SurfaceErrorCode::NotAllowed => "not_allowed",
            SurfaceErrorCode::NeedsGrant => "needs_grant",
            SurfaceErrorCode::NeedsApproval => "needs_approval",
            SurfaceErrorCode::NotFound => "not_found",
            SurfaceErrorCode::Stale => "stale",
            SurfaceErrorCode::Busy => "busy",
            SurfaceErrorCode::NoWindow => "no_window",
            SurfaceErrorCode::Unavailable => "unavailable",
            SurfaceErrorCode::Internal => "internal",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
#[error("{}: {message}", .code.as_str())]
pub struct SurfaceError {
    pub code: SurfaceErrorCode,
    pub message: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub valid: Vec<String>,
    pub example: Option<String>,
    pub next: Option<String>,
}

impl SurfaceError {
    pub fn to_text(&self) -> String {
        let mut text = self.to_string();
        if !self.valid.is_empty() {
            text.push_str("\nvalid: ");
            text.push_str(&self.valid.join(", "));
        }
        if let Some(example) = &self.example {
            text.push_str("\nexample: ");
            text.push_str(example);
        }
        if let Some(next) = &self.next {
            text.push_str("\nnext: ");
            text.push_str(next);
        }
        text
    }

    pub fn bad_input(
        id: &str,
        violation: &SchemaViolation,
        schema: &Schema,
        example: &str,
    ) -> Self {
        let names: Vec<&str> = schema.props.iter().map(|p| p.name).collect();
        let (valid, next) = match violation {
            SchemaViolation::Unknown { field } => {
                let hint = nearest(field, &names, 1)
                    .first()
                    .map(|best| format!("did you mean `{best}`?"));
                (names.iter().map(|n| (*n).to_owned()).collect(), hint)
            }
            SchemaViolation::NotInEnum { allowed, .. } => (allowed.clone(), None),
            SchemaViolation::NotObject
            | SchemaViolation::Missing { .. }
            | SchemaViolation::WrongType { .. }
            | SchemaViolation::OutOfRange { .. }
            | SchemaViolation::TooLong { .. }
            | SchemaViolation::TooMany { .. } => (Vec::new(), None),
        };
        let signature = schema.signature();
        SurfaceError {
            code: SurfaceErrorCode::BadInput,
            message: format!("`{id}`: {violation}"),
            valid,
            example: Some(example.to_owned()),
            next: next.or_else(|| (!signature.is_empty()).then(|| format!("input: {signature}"))),
        }
    }

    pub fn unknown(code: SurfaceErrorCode, asked: &str, known: &[&str]) -> Self {
        let kind = match code {
            SurfaceErrorCode::UnknownAction => "action",
            SurfaceErrorCode::UnknownResource => "resource",
            SurfaceErrorCode::UnknownTopic => "topic",
            _ => "name",
        };
        SurfaceError {
            code,
            message: format!("no {kind} `{asked}`"),
            valid: nearest(asked, known, 3)
                .into_iter()
                .map(str::to_owned)
                .collect(),
            example: None,
            next: Some("call forge_find to list ids".to_owned()),
        }
    }
}

pub fn other_tool(code: SurfaceErrorCode, asked: &str, is: &str, call: String) -> SurfaceError {
    refusal(code, format!("`{asked}` is {is}"), Some(call))
}

pub fn refusal(code: SurfaceErrorCode, message: String, next: Option<String>) -> SurfaceError {
    SurfaceError {
        code,
        message,
        valid: Vec::new(),
        example: None,
        next,
    }
}

pub fn nearest<'a>(asked: &str, known: &[&'a str], n: usize) -> Vec<&'a str> {
    let mut scored: Vec<(usize, &'a str)> = known
        .iter()
        .map(|&candidate| (levenshtein(asked, candidate), candidate))
        .collect();
    scored.sort_by_key(|&(distance, _)| distance);
    scored
        .into_iter()
        .take(n)
        .map(|(_, candidate)| candidate)
        .collect()
}

fn levenshtein(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut diagonal = row[0];
        row[0] = i + 1;
        for (j, &cb) in b.iter().enumerate() {
            let above = row[j + 1];
            row[j + 1] = (above + 1)
                .min(row[j] + 1)
                .min(diagonal + usize::from(ca != cb));
            diagonal = above;
        }
    }
    row[b.len()]
}
