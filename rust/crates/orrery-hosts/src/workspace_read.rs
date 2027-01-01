//! Reading one file of a run's workspace, whole and contained in it (#2539, incubating flag
//! `remote-files`): how the daemon's own host does it. `ssh_workspace_read` is the same for an SSH
//! host, and what every kind of host answers is in `orrery-contracts` ([`WorkspaceReads`]).
//!
//! The caller names a file, and a name can be pointed somewhere else at any moment, so no decision
//! here rests on one that was looked at earlier:
//!
//! - The workspace's folder is opened first. When it is not there the answer is `Gone`, whatever the
//!   path was.
//! - The path is looked up from that open folder with `O_PATH`, which finds a file without opening
//!   it: nothing is read, no FIFO is woken and no device is touched, wherever a link leads.
//! - The kernel is asked where the file found is and where the folder is (`/proc/self/fd`). The file
//!   must be below the folder, be that very file by device and inode, and be an ordinary one.
//! - It must not be one of the caller's `refuse` locations or be inside one ([`refused_locations`]).
//! - That same file, not its name, is then opened for reading and copied.
//!
//! So a link swapped at any point changes nothing after the lookup, and before it only what is
//! found, which is then judged.
//!
//! **Linux only.** On macOS and Windows the TypeScript daemon has no such lookup: there a file can be
//! opened by its path only, and a folder swapped for a link and back within the open would not be
//! seen. No file is served on a check that can be passed that way, so on any other system every path
//! is `Unsupported`, before anything is looked at, until there is a native lookup that binds the file
//! there.
//!
//! A copy is of one version. The file's size and times are read before and after, and must be the
//! same. A time says something only once the clock has moved past it, so a file changed a moment ago
//! is first left to settle (`SETTLE_MS`). What this cannot see: a program that writes through a
//! memory map it had already written to (the times move only when the kernel next writes it out), a
//! clock set back, and a network file system that reports times late.

use std::sync::Arc;

use orrery_base::Result;
use orrery_base::node_path::posix;
use orrery_contracts::agents::{WorkspaceCopy, WorkspaceCopyRequest, WorkspacePieces, WorkspaceReads};

#[cfg(target_os = "linux")]
pub(crate) mod on_linux;

/// What a test does at a moment of the lookup. Called on the thread that makes it.
pub type SeamCall = Arc<dyn Fn() + Send + Sync>;

/// Moments a test can act in, to make a race happen every time.
#[derive(Clone, Default)]
pub struct WorkspaceReadSeam {
    /// The workspace is open, and the file has not been looked up.
    pub before_lookup: Option<SeamCall>,
    /// The file is found, and has not been judged.
    pub found: Option<SeamCall>,
    /// Answers as on another platform (`process.platform`).
    pub platform: Option<&'static str>,
    /// How many entries `refuse` folders may hold together before a hard link is not looked for.
    pub scan_limit: Option<usize>,
}

/// `path` relative to one of `roots` (the folder as recorded, and as the host resolves it), or `None`.
pub fn posix_workspace_path(roots: &[&str], path: &str) -> Option<String> {
    let climbs = |path: &str| path == ".." || path.starts_with("../");
    if !posix::is_absolute(path) {
        let name = posix::normalize(path);
        return (!climbs(&name)).then_some(name);
    }
    let path = posix::normalize(path);
    roots
        .iter()
        .map(|root| posix::relative(&posix::normalize(root), &path))
        .find(|name| !climbs(name))
        .map(|name| if name.is_empty() { ".".to_owned() } else { name })
}

/// What every path is answered with on a system that is not Linux.
pub(crate) fn unsupported_but_on_linux(platform: Option<&str>) -> Option<String> {
    let linux = platform.map_or(cfg!(target_os = "linux"), |platform| platform == "linux");
    let detail = "files of a workspace are read only on Linux, where the file opened can be shown to be in it";
    (!linux).then(|| detail.to_owned())
}

/// Gives the file to `pieces` a piece at a time, from its start. An error of `write` ends the copy.
#[cfg_attr(not(target_os = "linux"), allow(unused_variables))]
pub async fn copy_workspace_file(
    request: &WorkspaceCopyRequest,
    pieces: &dyn WorkspacePieces,
    seam: &WorkspaceReadSeam,
) -> Result<WorkspaceCopy> {
    if let Some(detail) = unsupported_but_on_linux(seam.platform) {
        return Ok(WorkspaceCopy::Unsupported { detail });
    }
    #[cfg(target_os = "linux")]
    return on_linux::copy(request, pieces, seam).await;
    #[cfg(not(target_os = "linux"))]
    unreachable!("a test can name another platform than its own, but not Linux on one that is not");
}

#[async_trait::async_trait(?Send)]
impl WorkspaceReads for crate::LocalFileSystem {
    async fn copy(&self, request: &WorkspaceCopyRequest, pieces: &dyn WorkspacePieces) -> Result<WorkspaceCopy> {
        copy_workspace_file(request, pieces, &WorkspaceReadSeam::default()).await
    }
}
