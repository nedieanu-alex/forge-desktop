use std::collections::BTreeMap;

use crate::load::Problem;
use crate::model::InputSpec;

pub const VALUE_RULE: &str = "[A-Za-z0-9._-]{1,64}";
pub const VALUE_MAX: usize = 64;
pub const NAME_RULE: &str = "[a-z][a-z0-9_]{0,31}";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Placeholder {
    Input(String),
    RunN,
}

pub fn unsafe_why(value: &str) -> String {
    if value.starts_with('-') {
        "must not start with `-`, so it never reads as an option".to_owned()
    } else {
        format!("must match {VALUE_RULE}")
    }
}

pub fn safe_value(value: &str) -> bool {
    !value.is_empty()
        && !value.starts_with('-')
        && value.len() <= VALUE_MAX
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

pub fn input_name_ok(name: &str) -> bool {
    let mut bytes = name.bytes();
    name.len() <= 32
        && bytes.next().is_some_and(|b| b.is_ascii_lowercase())
        && bytes.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

fn parts(template: &str) -> Result<Vec<Result<&str, Placeholder>>, String> {
    let mut out = Vec::new();
    let mut rest = template;
    while let Some(start) = rest.find("{{") {
        out.push(Ok(&rest[..start]));
        let after = &rest[start + 2..];
        let Some(end) = after.find("}}") else {
            return Err("a `{{` has no closing `}}`".to_owned());
        };
        let inner = after[..end].trim();
        let placeholder = if inner == "run.n" {
            Placeholder::RunN
        } else if let Some(name) = inner.strip_prefix("inputs.")
            && input_name_ok(name)
        {
            Placeholder::Input(name.to_owned())
        } else {
            return Err(format!(
                "`{{{{ {} }}}}` is not expanded; use {{{{ inputs.<name> }}}} or {{{{ run.n }}}}",
                inner.chars().take(40).collect::<String>()
            ));
        };
        out.push(Err(placeholder));
        rest = &after[end + 2..];
    }
    out.push(Ok(rest));
    Ok(out)
}

pub fn placeholders(template: &str) -> Result<Vec<Placeholder>, String> {
    Ok(parts(template)?
        .into_iter()
        .filter_map(Result::err)
        .collect())
}

pub fn expand(
    template: &str,
    inputs: &BTreeMap<String, String>,
    run: u32,
) -> Result<String, Problem> {
    let mut out = String::with_capacity(template.len());
    for part in parts(template).map_err(|why| Problem::new("", why))? {
        match part {
            Ok(text) => out.push_str(text),
            Err(Placeholder::RunN) => out.push_str(&run.to_string()),
            Err(Placeholder::Input(name)) => {
                let path = format!("inputs.{name}");
                let Some(value) = inputs.get(&name) else {
                    return Err(Problem::new(path, "has no value in this run"));
                };
                if !safe_value(value) {
                    return Err(Problem::new(path, unsafe_why(value)));
                }
                out.push_str(value);
            }
        }
    }
    Ok(out)
}

pub fn check_inputs(
    spec: &[InputSpec],
    given: &BTreeMap<String, String>,
) -> Result<BTreeMap<String, String>, Problem> {
    for name in given.keys() {
        if !spec.iter().any(|input| input.name == *name) {
            let declared: Vec<&str> = spec.iter().map(|input| input.name.as_str()).collect();
            let why = if declared.is_empty() {
                "is not declared; this workflow takes no inputs".to_owned()
            } else {
                format!("is not declared; declared: {}", declared.join(", "))
            };
            let shown: String = name.chars().take(32).collect();
            return Err(Problem::new(format!("inputs.{shown}"), why));
        }
    }
    let mut out = BTreeMap::new();
    for input in spec {
        let path = format!("inputs.{}", input.name);
        let value = match (given.get(&input.name), &input.default) {
            (Some(value), _) => value.clone(),
            (None, Some(default)) => default.clone(),
            (None, None) if input.required => return Err(Problem::new(path, "is required")),
            (None, None) => continue,
        };
        if !safe_value(&value) {
            return Err(Problem::new(path, unsafe_why(&value)));
        }
        out.insert(input.name.clone(), value);
    }
    Ok(out)
}
