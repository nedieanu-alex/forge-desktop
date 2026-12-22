use serde::{Deserialize, Serialize};

use crate::SessionId;

pub const QUESTION_ASKED: &str = "session.question";
pub const QUESTION_ANSWERED: &str = "session.question.answered";
pub const OPTIONS_MAX: usize = 6;
pub const TEXT_CHARS: usize = 2_000;
pub const LABEL_CHARS: usize = 80;
pub const HINT_CHARS: usize = 200;
pub const ANSWER_CHARS: usize = 8_000;

pub fn question_key(session: SessionId) -> String {
    format!("question:{}", session.0)
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum QuestionError {
    #[error("a question needs some text; pass text with what to ask the person")]
    Empty,
    #[error(
        "a question is at most {TEXT_CHARS} characters; shorten it and put the detail in your own reply"
    )]
    TooLong,
    #[error("at most {OPTIONS_MAX} options; keep the {OPTIONS_MAX} that matter")]
    TooManyOptions,
    #[error(
        "an option label needs 1 to {LABEL_CHARS} characters and its hint at most {HINT_CHARS}"
    )]
    BadOption,
    #[error("an answer needs some text, at most {ANSWER_CHARS} characters")]
    BadAnswer,
    #[error("this session has no question waiting; the person may have answered it already")]
    NoQuestion,
    #[error("the question changed; read session.question for the current one")]
    Stale,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuestionOption {
    pub label: String,
    #[serde(default)]
    pub hint: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Question {
    pub id: u64,
    #[serde(default)]
    pub asker: String,
    pub text: String,
    pub options: Vec<QuestionOption>,
    #[serde(default = "free_text_default")]
    pub free_text: bool,
}

fn free_text_default() -> bool {
    true
}

impl Question {
    pub fn new(
        id: u64,
        asker: String,
        text: &str,
        options: Vec<QuestionOption>,
        free_text: bool,
    ) -> Result<Question, QuestionError> {
        let text = text.trim();
        if text.is_empty() {
            return Err(QuestionError::Empty);
        }
        if text.chars().count() > TEXT_CHARS {
            return Err(QuestionError::TooLong);
        }
        if options.len() > OPTIONS_MAX {
            return Err(QuestionError::TooManyOptions);
        }
        let options = options
            .into_iter()
            .map(|option| QuestionOption {
                label: option.label.trim().to_owned(),
                hint: option.hint.trim().to_owned(),
            })
            .collect::<Vec<_>>();
        if options.iter().any(|option| {
            option.label.is_empty()
                || option.label.chars().count() > LABEL_CHARS
                || option.hint.chars().count() > HINT_CHARS
        }) {
            return Err(QuestionError::BadOption);
        }
        Ok(Question {
            id,
            asker,
            text: text.to_owned(),
            options,
            free_text,
        })
    }

    pub fn trimmed(mut self) -> Self {
        self.options.truncate(OPTIONS_MAX);
        self
    }
}

pub fn question_of_event(kind: &str, payload: &serde_json::Value) -> Option<Question> {
    if kind != QUESTION_ASKED {
        return None;
    }
    let question = payload.get("question")?.clone();
    serde_json::from_value::<Question>(question)
        .ok()
        .map(Question::trimmed)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolQuestion {
    pub asked: String,
    pub text: String,
    pub options: Vec<QuestionOption>,
    labels: Vec<String>,
}

impl ToolQuestion {
    pub fn full_answer(&self, answer: &str) -> String {
        self.options
            .iter()
            .zip(&self.labels)
            .find(|(option, _)| option.label == answer)
            .map_or_else(|| answer.to_owned(), |(_, label)| label.clone())
    }
}

pub fn of_tool_input(input: &serde_json::Value) -> Option<Vec<ToolQuestion>> {
    let field = |value: &serde_json::Value, name: &str| {
        value
            .get(name)
            .and_then(serde_json::Value::as_str)
            .map(|text| text.trim().to_owned())
            .unwrap_or_default()
    };
    let list = input.get("questions")?.as_array()?;
    let several = list.len() > 1;
    let questions = list
        .iter()
        .enumerate()
        .map(|(at, one)| {
            let asked = one.get("question")?.as_str()?.to_owned();
            if asked.trim().is_empty() {
                return None;
            }
            let mut labels = Vec::new();
            let mut options = Vec::new();
            for option in one
                .get("options")
                .and_then(serde_json::Value::as_array)
                .into_iter()
                .flatten()
            {
                let label = field(option, "label");
                if label.is_empty() || labels.len() == OPTIONS_MAX {
                    return None;
                }
                options.push(QuestionOption {
                    label: cut(&label, LABEL_CHARS),
                    hint: cut(&field(option, "description"), HINT_CHARS),
                });
                labels.push(label);
            }
            let mut text = cut(asked.trim(), TEXT_CHARS - 80);
            if one.get("multiSelect").and_then(serde_json::Value::as_bool) == Some(true) {
                text.push_str(" (to pick more than one, type them)");
            }
            if several {
                text.push_str(&format!(" ({} of {})", at + 1, list.len()));
            }
            Some(ToolQuestion {
                asked,
                text,
                options,
                labels,
            })
        })
        .collect::<Option<Vec<_>>>()?;
    (!questions.is_empty()).then_some(questions)
}

fn cut(text: &str, chars: usize) -> String {
    if text.chars().count() <= chars {
        return text.to_owned();
    }
    let kept: String = text.chars().take(chars - 1).collect();
    format!("{}\u{2026}", kept.trim_end())
}

pub fn answer_text(answer: &str) -> Result<&str, QuestionError> {
    let answer = answer.trim();
    if answer.is_empty() || answer.chars().count() > ANSWER_CHARS {
        return Err(QuestionError::BadAnswer);
    }
    Ok(answer)
}
