use std::collections::BTreeMap;

use yaml_serde::Value;

use crate::form::{Doc, StepDoc};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NeedKind {
    Text,
    Command,
    Site,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Need {
    pub key: &'static str,
    pub label: &'static str,
    pub hint: &'static str,
    pub default: &'static str,
    pub kind: NeedKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Template {
    pub id: &'static str,
    pub title: &'static str,
    pub blurb: &'static str,
    pub needs: &'static [Need],
    yaml: &'static str,
}

const MAIN_BRANCH: Need = Need {
    key: "branch",
    label: "Main branch",
    hint: "main",
    default: "main",
    kind: NeedKind::Text,
};

const TEST_COMMAND: Need = Need {
    key: "test",
    label: "Command that runs the tests",
    hint: "like npm test or cargo test",
    default: "",
    kind: NeedKind::Command,
};

pub const TEMPLATES: &[Template] = &[
    Template {
        id: "update-packages",
        title: "Nightly package update",
        blurb: "Update, test, ask before merging",
        needs: &[TEST_COMMAND, MAIN_BRANCH],
        yaml: include_str!("../templates/update-packages.yaml"),
    },
    Template {
        id: "branch-review",
        title: "Branch review",
        blurb: "A second pair of eyes on each change",
        needs: &[Need {
            key: "branch",
            label: "Branch to watch",
            hint: "main",
            default: "main",
            kind: NeedKind::Text,
        }],
        yaml: include_str!("../templates/branch-review.yaml"),
    },
    Template {
        id: "site-audit",
        title: "Site audit and fixes",
        blurb: "Find problems, open a branch",
        needs: &[
            Need {
                key: "site",
                label: "Website",
                hint: "a website added in SEO",
                default: "",
                kind: NeedKind::Site,
            },
            MAIN_BRANCH,
        ],
        yaml: include_str!("../templates/site-audit.yaml"),
    },
    Template {
        id: "release-approval",
        title: "Release with approval",
        blurb: "Checks, notes, your OK, publish",
        needs: &[
            TEST_COMMAND,
            Need {
                key: "from",
                label: "Branch to release from",
                hint: "dev",
                default: "dev",
                kind: NeedKind::Text,
            },
            MAIN_BRANCH,
        ],
        yaml: include_str!("../templates/release-approval.yaml"),
    },
];

pub type Values = BTreeMap<String, String>;

pub fn find(id: &str) -> Option<&'static Template> {
    TEMPLATES.iter().find(|template| template.id == id)
}

impl Template {
    pub fn defaults(&self) -> Values {
        self.needs
            .iter()
            .map(|need| (need.key.to_owned(), need.default.to_owned()))
            .collect()
    }

    pub fn render(&self, values: &Values) -> Result<Doc, String> {
        let mut value: Value =
            yaml_serde::from_str(self.yaml).map_err(|err| format!("template: {err}"))?;
        let mut full = self.defaults();
        full.extend(values.clone());
        substitute(&mut value, &full);
        let text = yaml_serde::to_string(&value).map_err(|err| format!("template: {err}"))?;
        Doc::read(&text).map(|(doc, _)| doc)
    }

    pub fn refill(&self, doc: &mut Doc, old: &Values, new: &Values) -> Result<(), String> {
        let before = self.render(old)?;
        let after = self.render(new)?;
        if doc.triggers == before.triggers {
            doc.triggers = after.triggers.clone();
        }
        if doc.touches == before.touches {
            doc.touches = after.touches.clone();
        }
        retarget(&mut doc.steps, &before.steps, &after.steps);
        if let (Some(doc), Some(before), Some(after)) =
            (&mut doc.rollback, &before.rollback, &after.rollback)
        {
            retarget(&mut doc.steps, &before.steps, &after.steps);
        }
        doc.link();
        Ok(())
    }
}

fn retarget(steps: &mut [StepDoc], before: &[StepDoc], after: &[StepDoc]) {
    for step in steps {
        let found = before.iter().zip(after).find(|(old, _)| old.id == step.id);
        if let Some((old, new)) = found
            && step.body == old.body
        {
            step.body = new.body.clone();
        }
    }
}

fn substitute(value: &mut Value, values: &Values) {
    match value {
        Value::String(text) => {
            for (key, with) in values {
                let mark = format!("{{{key}}}");
                if text.contains(&mark) {
                    *text = text.replace(&mark, with);
                }
            }
        }
        Value::Sequence(items) => {
            for item in items {
                substitute(item, values);
            }
        }
        Value::Mapping(map) => {
            for (_, item) in map.iter_mut() {
                substitute(item, values);
            }
        }
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::Tagged(_) => {}
    }
}
