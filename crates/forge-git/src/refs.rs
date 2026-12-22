use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::Path;

use crate::{GitError, Repo};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RefTips {
    pub branches: BTreeMap<String, String>,
    pub tags: BTreeMap<String, String>,
}

impl Repo {
    pub async fn ref_tips(&self, repo: &Path) -> Result<RefTips, GitError> {
        self.require_repo(repo).await?;
        let text = self
            .runner
            .stdout(
                repo,
                &[
                    OsString::from("for-each-ref"),
                    OsString::from("--format=%(refname) %(objectname)"),
                    OsString::from("refs/heads"),
                    OsString::from("refs/tags"),
                ],
                None,
            )
            .await?;
        Ok(parse_tips(&text))
    }
}

fn parse_tips(text: &str) -> RefTips {
    let mut tips = RefTips::default();
    for line in text.lines() {
        let Some((name, sha)) = line.trim().rsplit_once(' ') else {
            continue;
        };
        if let Some(branch) = name.strip_prefix("refs/heads/") {
            tips.branches.insert(branch.to_owned(), sha.to_owned());
        } else if let Some(tag) = name.strip_prefix("refs/tags/") {
            tips.tags.insert(tag.to_owned(), sha.to_owned());
        }
    }
    tips
}
