use forge_core::engine::EngineEvent;

pub const HEAD_LINE_CAP: usize = 120;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HeadLineKind {
    Thinking,
    Tool,
    Success,
    Error,
    Notice,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HeadLine {
    pub kind: HeadLineKind,
    pub text: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HeadLines {
    lines: Vec<HeadLine>,
}

impl HeadLines {
    pub fn push(&mut self, kind: HeadLineKind, text: impl Into<String>) {
        let text = one_line(text.into());
        if text.is_empty() {
            return;
        }
        self.lines.push(HeadLine { kind, text });
        if self.lines.len() > HEAD_LINE_CAP {
            let extra = self.lines.len() - HEAD_LINE_CAP;
            self.lines.drain(..extra);
        }
    }

    /// Append or extend the current thinking line. Engines stream thinking in small deltas;
    /// folding those deltas keeps the card readable without losing the event order of tools.
    pub fn thinking(&mut self, delta: &str) {
        let delta = one_line(delta.to_owned());
        if delta.is_empty() {
            return;
        }
        if let Some(last) = self.lines.last_mut()
            && last.kind == HeadLineKind::Thinking
        {
            last.text.push_str(&delta);
            if last.text.chars().count() > 240 {
                last.text = last.text.chars().take(240).collect();
            }
            return;
        }
        self.push(HeadLineKind::Thinking, format!("thinking: {delta}"));
    }

    pub fn lines(&self) -> &[HeadLine] {
        &self.lines
    }

    pub fn text(&self) -> impl Iterator<Item = &str> {
        self.lines.iter().map(|line| line.text.as_str())
    }

    pub fn apply_engine_event(&mut self, event: &EngineEvent) -> bool {
        match event {
            EngineEvent::ThinkingDelta { text } => {
                self.thinking(text);
                true
            }
            EngineEvent::ThinkingFinal { text } => {
                self.push(HeadLineKind::Thinking, format!("thinking: {text}"));
                true
            }
            EngineEvent::ToolCallStarted {
                name,
                input_summary,
                ..
            } => {
                let input = input_summary.as_str();
                let text = if input.is_empty() {
                    format!("→ {name}")
                } else {
                    format!("→ {name} {input}")
                };
                self.push(HeadLineKind::Tool, text);
                true
            }
            EngineEvent::ToolCallEnded {
                is_error,
                output_summary,
                ..
            } => {
                let summary = output_summary
                    .as_ref()
                    .map(|summary| summary.as_str())
                    .unwrap_or_default();
                let text = if *is_error {
                    format!("× tool failed {summary}")
                } else if summary.is_empty() {
                    "✓ tool result".to_owned()
                } else {
                    format!("✓ {summary}")
                };
                self.push(
                    if *is_error {
                        HeadLineKind::Error
                    } else {
                        HeadLineKind::Success
                    },
                    text,
                );
                true
            }
            EngineEvent::Error { message, .. } => {
                self.push(HeadLineKind::Error, format!("× {message}"));
                true
            }
            _ => false,
        }
    }
}

fn one_line(text: String) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub fn activity_for_event(event: &EngineEvent) -> Option<String> {
    let activity = match event {
        EngineEvent::ToolCallStarted {
            name,
            input_summary,
            ..
        } => {
            if input_summary.as_str().is_empty() {
                name.clone()
            } else {
                format!("{} {}", name, input_summary.as_str())
            }
        }
        EngineEvent::ToolCallEnded { is_error, .. } => {
            if *is_error {
                "tool failed".to_owned()
            } else {
                "tool result".to_owned()
            }
        }
        EngineEvent::ThinkingDelta { .. } | EngineEvent::ThinkingFinal { .. } => {
            "thinking".to_owned()
        }
        EngineEvent::TextDelta { .. } | EngineEvent::TextFinal { .. } => "writing".to_owned(),
        _ => return None,
    };
    Some(activity.chars().take(160).collect())
}
