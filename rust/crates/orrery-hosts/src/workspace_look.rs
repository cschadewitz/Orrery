//! Which of some paths are files of a run's workspace that may be served (#2544, incubating flag
//! `remote-files`): how the daemon's own host answers for a listing. `ssh_workspace_look` is the same
//! for an SSH host.
//!
//! It is the lookup of `workspace_read` without the read: the same folder, the same containment, the
//! same `refuse` locations, for a batch of paths at once. No file is opened for reading, so nothing
//! here says anything about contents. What it answers is as old as the look: a file that is asked for
//! later is judged again, on the file that is opened then. Where no file is served
//! ([`unsupported_but_on_linux`]) none is listed either.

use orrery_base::Result;
use orrery_contracts::agents::{WorkspaceLook, WorkspaceLookRequest};

use crate::workspace_read::unsupported_but_on_linux;

/// `platform` answers as on another one (`process.platform`), for a test.
#[cfg_attr(not(target_os = "linux"), allow(unused_variables))]
pub async fn look_at_workspace_files(request: &WorkspaceLookRequest, platform: Option<&str>) -> Result<WorkspaceLook> {
    if let Some(detail) = unsupported_but_on_linux(platform) {
        return Ok(WorkspaceLook::Unsupported { detail });
    }
    #[cfg(target_os = "linux")]
    return on_linux::look(request.clone()).await;
    #[cfg(not(target_os = "linux"))]
    unreachable!("a test can name another platform than its own, but not Linux on one that is not");
}

#[cfg(target_os = "linux")]
mod on_linux {
    use orrery_base::OrreryError;
    use orrery_contracts::agents::WorkspaceEntry;
    use orrery_sys::fs::{Access, blocking, sync};

    use super::*;
    use crate::workspace_read::WorkspaceReadSeam;
    use crate::workspace_read::on_linux::{Located, Looked, OpenFolder, SCAN_LIMIT, Stop, refused_locations};

    /// All of it on one blocking thread, each file let go before the next is looked up.
    pub(super) async fn look(request: WorkspaceLookRequest) -> Result<WorkspaceLook> {
        let looked = blocking(move || {
            let folder = OpenFolder::open(&request.root, request.root_may_be_link)?;
            let found = request.paths.iter().map(|path| look_up(&folder, path));
            let found: Vec<Option<Located>> = found.collect::<Looked<_>>()?;
            let is_found: Vec<bool> = found.iter().map(Option::is_some).collect();
            let known: Vec<Located> = found.into_iter().flatten().collect();
            let refused = refused_locations(&known, &request.refuse, SCAN_LIMIT);
            let mut answers =
                std::iter::zip(&known, refused).map(|(file, refused)| (!refused).then(|| entry_of(file))?);
            let files = is_found
                .into_iter()
                .map(|found| found.then(|| answers.next()).flatten().flatten());
            Ok::<_, Stop>(files.collect())
        });
        match looked.await {
            Ok(files) => Ok(WorkspaceLook::Looked { files }),
            Err(Stop::Gone) => Ok(WorkspaceLook::Gone),
            Err(Stop::Unsupported(detail)) => {
                let detail = detail.to_owned();
                Ok(WorkspaceLook::Unsupported { detail })
            }
            Err(Stop::Failed(error)) => Err(OrreryError::from(error)),
            Err(Stop::Refused(_)) => unreachable!("a path that is refused is not listed"),
        }
    }

    /// The file `path` leads to. `None` for one that is refused, went, or may not be read; any other
    /// failure ends the look.
    fn look_up(folder: &OpenFolder, path: &str) -> Looked<Option<Located>> {
        let found = folder.locate(path, &WorkspaceReadSeam::default());
        let readable = found.and_then(|(file, held)| {
            sync::access(&held.at, Access::R_OK)?;
            Ok(file)
        });
        match readable {
            Ok(file) => Ok(Some(file)),
            Err(Stop::Refused(_)) => Ok(None),
            Err(Stop::Failed(error)) if is_not_served(error.code) => Ok(None),
            Err(other) => Err(other),
        }
    }

    fn is_not_served(code: &str) -> bool {
        matches!(code, "ENOENT" | "ENOTDIR" | "EACCES" | "EPERM")
    }

    fn entry_of(file: &Located) -> Option<WorkspaceEntry> {
        // A name that is not text cannot be asked for by path.
        let path = std::str::from_utf8(file.path()).ok()?.to_owned();
        // A time past what 64 bits hold stays past what a date holds.
        let changed_at = (file.stat.mtime_ns / 1_000_000).clamp(i64::MIN.into(), i64::MAX.into());
        Some(WorkspaceEntry {
            path,
            size: file.stat.size,
            changed_at: changed_at as i64,
        })
    }
}
