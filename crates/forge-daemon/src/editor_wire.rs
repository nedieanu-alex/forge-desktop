use std::path::{Path, PathBuf};

use forge_core::editor_files::{self, FileError, FileErrorKind};
use forge_core::ipc::{IpcError, IpcErrorCode, Reply};
use forge_core::ipc_editor::{EditorReply, FileOp};
use forge_core::surface::editor::{EVENT_KIND, FILE_EVENT_KIND, MAX_LINE, project_relative};
use forge_core::{NewEvent, ProjectId, Topic};

use crate::hub::blocking;
use crate::server::Shared;

fn refused(code: IpcErrorCode, message: impl Into<String>) -> IpcError {
    IpcError {
        code,
        message: message.into(),
    }
}

fn confine(root: &Path, relative: &str) -> Result<(), IpcError> {
    let outside = || {
        refused(
            IpcErrorCode::HeadRefused,
            "path is outside the project; give a path relative to the project root",
        )
    };
    let canonical_root = root
        .canonicalize()
        .map_err(|_| refused(IpcErrorCode::BadInput, "the project folder is not readable"))?;
    let joined: PathBuf = root.join(relative);
    let canonical = joined.canonicalize().map_err(|_| {
        refused(
            IpcErrorCode::BadInput,
            format!("no such file in the project: {relative}"),
        )
    })?;
    if !canonical.starts_with(&canonical_root) {
        return Err(outside());
    }
    if !canonical.is_file() {
        return Err(refused(
            IpcErrorCode::BadInput,
            format!("not a file: {relative}"),
        ));
    }
    Ok(())
}

pub(crate) async fn open(
    shared: &Shared,
    project: ProjectId,
    path: String,
    line: Option<u32>,
) -> Result<Reply, IpcError> {
    let relative =
        project_relative(&path).map_err(|err| refused(IpcErrorCode::HeadRefused, err.message))?;
    if line.is_some_and(|n| n == 0 || i64::from(n) > MAX_LINE) {
        return Err(refused(IpcErrorCode::BadInput, "line is out of range"));
    }
    let projects = blocking(&shared.store, |s| s.projects())
        .await
        .map_err(|err| refused(IpcErrorCode::Store, err.to_string()))?;
    let root = projects
        .into_iter()
        .find(|p| p.id == project)
        .map(|p| p.root)
        .ok_or_else(|| refused(IpcErrorCode::BadInput, "no such project"))?;
    let check = relative.clone();
    tokio::task::spawn_blocking(move || confine(&root, &check))
        .await
        .map_err(|err| refused(IpcErrorCode::Internal, err.to_string()))??;
    let event = shared
        .hub
        .publish(NewEvent {
            topic: Topic::project(project),
            kind: EVENT_KIND.into(),
            payload: serde_json::json!({
                "project": project,
                "path": relative,
                "line": line,
            }),
        })
        .await
        .map_err(|err| refused(IpcErrorCode::Store, err.to_string()))?;
    Ok(Reply::Editor {
        reply: EditorReply::Asked { event: event.seq },
    })
}

#[cfg(debug_assertions)]
type TrashHook = fn(&Path) -> std::io::Result<()>;

#[cfg(debug_assertions)]
static TRASH_TEST_HOOK: std::sync::Mutex<Option<TrashHook>> = std::sync::Mutex::new(None);

#[cfg(debug_assertions)]
pub fn set_trash_test_hook(hook: Option<TrashHook>) {
    *TRASH_TEST_HOOK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = hook;
}

fn move_to_trash(path: &Path) -> std::io::Result<()> {
    #[cfg(debug_assertions)]
    {
        let hook = *TRASH_TEST_HOOK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(hook) = hook {
            return hook(path);
        }
    }
    forge_paths::os::move_to_trash(path)
}

fn file_refusal(err: FileError) -> IpcError {
    let code = match err.kind {
        FileErrorKind::Outside => IpcErrorCode::HeadRefused,
        FileErrorKind::BadInput
        | FileErrorKind::Exists
        | FileErrorKind::NotFound
        | FileErrorKind::NoTrash => IpcErrorCode::BadInput,
        FileErrorKind::Io => IpcErrorCode::Internal,
    };
    let message = match err.next {
        Some(next) => format!("{}; {next}", err.message),
        None => err.message,
    };
    refused(code, message)
}

pub(crate) async fn file(
    shared: &Shared,
    project: ProjectId,
    op: FileOp,
) -> Result<Reply, IpcError> {
    let projects = blocking(&shared.store, |s| s.projects())
        .await
        .map_err(|err| refused(IpcErrorCode::Store, err.to_string()))?;
    let root = projects
        .into_iter()
        .find(|p| p.id == project)
        .map(|p| p.root)
        .ok_or_else(|| refused(IpcErrorCode::BadInput, "no such project"))?;
    let change =
        tokio::task::spawn_blocking(move || editor_files::apply(&root, &op, &move_to_trash))
            .await
            .map_err(|err| refused(IpcErrorCode::Internal, err.to_string()))?
            .map_err(file_refusal)?;
    let event = shared
        .hub
        .publish(NewEvent {
            topic: Topic::project(project),
            kind: FILE_EVENT_KIND.into(),
            payload: serde_json::json!({
                "project": project,
                "op": change.op,
                "path": change.path,
                "to": change.to,
                "folder": change.folder,
            }),
        })
        .await
        .map_err(|err| refused(IpcErrorCode::Store, err.to_string()))?;
    Ok(Reply::Editor {
        reply: EditorReply::FileDone { event: event.seq },
    })
}
