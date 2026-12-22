use crate::model::StepBody;
use crate::redact::cap_head;
use crate::runner::StepResult;

pub const NOTE_MAX: usize = 600;
pub const NOT_CHECKED: &str = "not checked";
pub const NO_STATUS: &str = "the browser gave no HTTP status, so the page is not known to work; add `contains: {<page>: <text it must show>}` to this step, or a `health:` HTTP check on the deploy step";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SmokePage {
    pub status: Option<u16>,
    pub console_errors: Option<Vec<String>>,
    pub text: String,
}

fn unchecked(pages: &[(String, Result<SmokePage, String>)]) -> Vec<&'static str> {
    let found = || pages.iter().filter_map(|(_, page)| page.as_ref().ok());
    let mut out = Vec::new();
    if found().any(|page| page.status.is_none()) {
        out.push("status");
    }
    if found().any(|page| page.console_errors.is_none()) {
        out.push("console errors");
    }
    out
}

pub fn judge(step: &StepBody, pages: &[(String, Result<SmokePage, String>)]) -> StepResult {
    let StepBody::Browser {
        contains,
        console_errors,
        ..
    } = step
    else {
        return StepResult::Failed {
            note: "only a browser step has a smoke test".to_owned(),
        };
    };
    let mut problems: Vec<String> = Vec::new();
    for (page, result) in pages {
        match result {
            Err(why) => problems.push(format!("{page}: {why}")),
            Ok(SmokePage {
                status: Some(status),
                ..
            }) if *status >= 400 || *status < 100 => {
                problems.push(format!("{page} answered {status}"));
            }
            Ok(SmokePage { status: None, .. })
                if !contains.iter().any(|(checked, _)| checked == page) =>
            {
                problems.push(format!("{page}: {NO_STATUS}"));
            }
            Ok(found) => {
                let errors = found
                    .console_errors
                    .as_ref()
                    .map_or(0, |errors| u32::try_from(errors.len()).unwrap_or(u32::MAX));
                if errors > *console_errors {
                    problems.push(format!(
                        "{page} logged {errors} console errors (at most {console_errors} allowed)"
                    ));
                }
            }
        }
    }
    for (page, text) in contains {
        match pages.iter().find(|(checked, _)| checked == page) {
            Some((_, Ok(found))) if !found.text.contains(text.as_str()) => {
                problems.push(format!("{page} does not show \"{text}\""));
            }
            Some(_) => {}
            None => problems.push(format!("{page} was not checked")),
        }
    }
    if pages.is_empty() {
        problems.push("no pages to check".to_owned());
    }
    let skipped = unchecked(pages);
    if problems.is_empty() {
        let mut note = format!("{} pages fine", pages.len());
        if !skipped.is_empty() {
            note.push_str(&format!(" · {}: {NOT_CHECKED}", skipped.join(" and ")));
        }
        StepResult::Passed { note }
    } else {
        StepResult::Failed {
            note: cap_head(&problems.join("; "), NOTE_MAX).to_owned(),
        }
    }
}
