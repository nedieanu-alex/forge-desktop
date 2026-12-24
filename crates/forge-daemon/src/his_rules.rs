use std::path::{Component, Path, PathBuf};
use std::time::{Duration, SystemTime};

use forge_core::settings::{ASSISTANT_ASKS, ASSISTANT_FULL, ASSISTANT_PERMISSIONS};
use forge_core::surface::Class;
use forge_core::surface::approval::{FULL, HIS_PERMISSIONS, full_covers};
use forge_core::surface::careful::{
    Careful, DELETES, Doomed, HIS_ADMIN, OUTSIDE, careful, careful_covers, loosens_agents,
};
use forge_core::surface::catalogue::catalogue;
use forge_core::surface::engine_permission::{PermissionAsk, is_engine_action};
use forge_core::surface::plugins::is_dynamic_id;
use forge_core::views_m8::RuleRow;
use forge_core::{ProjectId, SessionId, UnixMs};
use forge_store::{Store, StoreError};

use crate::hub::blocking;
use crate::server::Shared;

pub(crate) const CAREFUL: &str = "careful";
pub(crate) const LINKS: usize = 4;
const ENTRIES: usize = 2_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Standing {
    Asks,
    Careful,
    Full,
}

pub(crate) fn master_of(
    s: &dyn Store,
    session: SessionId,
) -> Result<Option<SessionId>, StoreError> {
    let Some(home) = crate::assistant_wire::home(s)? else {
        return Ok(None);
    };
    let mut at = session;
    let mut born = UnixMs::MAX;
    for _ in 0..=LINKS {
        let row = match s.session_row(at) {
            Ok(row) => row.session,
            Err(StoreError::NotFound(_)) => return Ok(None),
            Err(err) => return Err(err),
        };
        if row.created_at_ms > born {
            return Ok(None);
        }
        if row.project == home {
            return Ok(Some(at));
        }
        born = row.created_at_ms;
        at = match s.head_by_session(at)? {
            Some(head) => head.lead,
            None => {
                let origin = s.session_origin(at)?;
                let from = origin
                    .as_deref()
                    .and_then(|origin| origin.strip_prefix("agent:"))
                    .and_then(|id| id.parse().ok());
                match from {
                    Some(id) => SessionId(id),
                    None => return Ok(None),
                }
            }
        };
    }
    Ok(None)
}

pub(crate) fn chosen(s: &dyn Store) -> Result<Standing, StoreError> {
    let value = crate::settings_wire::app_value(s, ASSISTANT_PERMISSIONS)?;
    Ok(match value.as_str() {
        Some(ASSISTANT_ASKS) => Standing::Asks,
        Some(ASSISTANT_FULL) => Standing::Full,
        _ => Standing::Careful,
    })
}

pub(crate) fn standing(s: &dyn Store, me: SessionId) -> Result<Option<Standing>, StoreError> {
    match master_of(s, me)? {
        Some(_) => chosen(s).map(Some),
        None => Ok(None),
    }
}

pub(crate) fn rule(project: ProjectId, action: &str) -> RuleRow {
    RuleRow {
        id: HIS_PERMISSIONS,
        action: action.to_owned(),
        project,
        role: None,
        session: None,
        expires_ms: None,
        created_ms: 0,
        created_by: "user".to_owned(),
    }
}

pub(crate) fn full_rule(
    s: &dyn Store,
    project: ProjectId,
    me: SessionId,
) -> Result<Option<RuleRow>, StoreError> {
    Ok((standing(s, me)? == Some(Standing::Full)).then(|| rule(project, FULL)))
}

pub(crate) fn action_rule(
    s: &dyn Store,
    action: &str,
    dynamic: Option<Class>,
    project: ProjectId,
    me: SessionId,
) -> Result<Option<RuleRow>, StoreError> {
    if is_engine_action(action) {
        return Ok(None);
    }
    let class = if is_dynamic_id(action) {
        dynamic
    } else {
        catalogue().action(action).ok().map(|spec| spec.class)
    };
    let Some(class) = class else {
        return Ok(None);
    };
    Ok(match standing(s, me)? {
        Some(Standing::Full) if full_covers(action) || HIS_ADMIN.contains(&action) => {
            Some(rule(project, FULL))
        }
        Some(Standing::Careful) if careful_covers(action, class) => Some(rule(project, CAREFUL)),
        _ => None,
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Step {
    NotHis,
    Runs,
    Asks(&'static str),
}

struct Ground {
    base: PathBuf,
    own: Vec<PathBuf>,
    projects: Vec<PathBuf>,
    since: SystemTime,
}

pub(crate) async fn step(
    shared: &Shared,
    me: SessionId,
    ask: &PermissionAsk,
    base: &Path,
) -> Result<Step, StoreError> {
    let (ask, base) = (ask.clone(), base.to_path_buf());
    blocking(&shared.store, move |s| {
        if standing(s, me)? != Some(Standing::Careful) {
            return Ok(Step::NotHis);
        }
        let judged = careful(&ask);
        match &judged {
            Careful::Runs => return Ok(Step::Runs),
            Careful::Asks(why) => return Ok(Step::Asks(why)),
            Careful::Deletes(_) | Careful::Writes(_) => {}
        }
        let home = crate::assistant_wire::home(s)?;
        let mut own = vec![std::env::temp_dir()];
        let mut projects = Vec::new();
        for project in s.projects()? {
            if Some(project.id) == home {
                own.push(project.root);
            } else {
                projects.push(project.root);
            }
        }
        let started = s
            .open_turns()?
            .into_iter()
            .find(|turn| turn.session == me)
            .and_then(|turn| u64::try_from(turn.started_ms).ok());
        let since = started.map_or_else(SystemTime::now, |ms| {
            SystemTime::UNIX_EPOCH + Duration::from_millis(ms)
        });
        let real = |roots: Vec<PathBuf>| -> Vec<PathBuf> {
            roots
                .into_iter()
                .filter_map(|root| root.canonicalize().ok())
                .collect()
        };
        let ground = Ground {
            base,
            own: real(own),
            projects: real(projects),
            since,
        };
        Ok(match judged {
            Careful::Writes(path) if ground.may_write(&path) => Step::Runs,
            Careful::Writes(_) => Step::Asks(OUTSIDE),
            Careful::Deletes(doomed) if doomed.iter().all(|one| ground.made(one)) => Step::Runs,
            _ => Step::Asks(DELETES),
        })
    })
    .await
}

fn native(path: &str) -> PathBuf {
    #[cfg(windows)]
    {
        let bytes = path.as_bytes();
        if let Some(rest) = path.strip_prefix("/tmp") {
            return std::env::temp_dir().join(rest.trim_start_matches('/'));
        }
        if bytes.first() == Some(&b'/')
            && bytes.get(1).is_some_and(u8::is_ascii_alphabetic)
            && matches!(bytes.get(2), None | Some(b'/'))
        {
            let rest = path.get(2..).unwrap_or_default();
            return PathBuf::from(format!("{}:/{}", &path[1..2], rest.trim_start_matches('/')));
        }
    }
    PathBuf::from(path)
}

impl Ground {
    fn may_write(&self, path: &str) -> bool {
        let path = self.base.join(native(path));
        if path.components().any(|part| part == Component::ParentDir) {
            return false;
        }
        let Some((there, real)) = path
            .ancestors()
            .find(|up| up.exists())
            .and_then(|up| Some((up, up.canonicalize().ok()?)))
        else {
            return false;
        };
        let tail = path.strip_prefix(there).unwrap_or(&path);
        self.own.iter().any(|root| real.starts_with(root))
            || self.projects.iter().any(|root| {
                real.strip_prefix(root)
                    .is_ok_and(|inside| !kept(&inside.join(tail)))
            })
    }

    fn made(&self, doomed: &Doomed) -> bool {
        let base = match &doomed.from {
            Some(from) => self.base.join(native(from)),
            None => self.base.clone(),
        };
        let path = base.join(native(doomed.path.trim_end_matches(['/', '\\'])));
        let Some((parent, name)) = path.parent().zip(path.file_name()) else {
            return false;
        };
        let Ok(parent) = parent.canonicalize() else {
            return false;
        };
        let real = parent.join(name);
        let Ok(seen) = real.symlink_metadata() else {
            return false;
        };
        if self.own.iter().any(|root| parent.starts_with(root)) {
            return true;
        }
        let ours = |root: &PathBuf| real.strip_prefix(root).is_ok_and(|inside| !kept(inside));
        if !self.projects.iter().any(ours) {
            return false;
        }
        new_since(&real, &seen, self.since, &mut { ENTRIES })
    }
}

fn kept(inside: &Path) -> bool {
    let mut parts = inside.components();
    let in_worktree = [".forge", "worktrees"]
        .iter()
        .all(|name| parts.next().is_some_and(|part| part.as_os_str() == *name))
        && parts.next().is_some();
    let rest = if in_worktree { parts.as_path() } else { inside };
    loosens_agents(&rest.to_string_lossy())
        || rest.components().any(|part| {
            let name = part.as_os_str();
            name.eq_ignore_ascii_case(".git") || name.eq_ignore_ascii_case(".forge")
        })
}

fn new_since(path: &Path, seen: &std::fs::Metadata, since: SystemTime, left: &mut usize) -> bool {
    if *left == 0 || !seen.created().is_ok_and(|at| at >= since) {
        return false;
    }
    *left -= 1;
    if !seen.is_dir() {
        return true;
    }
    let Ok(entries) = std::fs::read_dir(path) else {
        return false;
    };
    entries.into_iter().all(|entry| {
        entry.is_ok_and(|entry| {
            entry
                .path()
                .symlink_metadata()
                .is_ok_and(|inner| new_since(&entry.path(), &inner, since, left))
        })
    })
}

pub(crate) fn climbs_out(text: &str, base: &Path, data: &Path) -> bool {
    if !base.starts_with(data) {
        return false;
    }
    let stay = base
        .strip_prefix(data)
        .map_or(0, |inside| inside.components().count());
    text.split(|c: char| c.is_whitespace() || "\"'`;|&()<>=,".contains(c))
        .any(|word| {
            let mut deep = stay;
            let mut fell = false;
            for part in word.split(['/', '\\']) {
                match part {
                    ".." if deep == 0 => return false,
                    ".." => {
                        deep -= 1;
                        fell |= deep == 0;
                    }
                    "" | "." => {}
                    _ => deep += 1,
                }
            }
            fell
        })
}
