//! Host abstraction: where an agent process runs and how Orrery reaches its files.
//!
//! ACP's stdio transport is newline-delimited JSON-RPC over a child process's stdin/stdout. That
//! is exactly what `ssh -T host command` gives us, so a remote agent is "just" a differently
//! spawned process. The only other thing the orchestrator needs from a host is file access, to
//! pick up artifacts the agent wrote and to serve ACP `fs/*` requests.
//!
//! As in TypeScript, work that was started is not stopped by its caller going away: dropping the
//! future of a `spawn_agent`, an `exec` or a write leaves it running to its end.

use std::fmt;
use std::rc::Rc;

use async_trait::async_trait;
use indexmap::IndexMap;
use orrery_base::{AbortSignal, OrreryError, Promise, Result};
pub use orrery_base::{ProcessExit, Signal};
use tokio::io::{AsyncRead, AsyncWrite};

use super::model::{AgentSpec, HostSpec, SecretSource};
use super::owned_fs::{OwnedFsBinding, OwnedFsTarget};
use crate::acp::MessageStream;

/// A process's stdin and stdout as they are.
pub struct AgentStdio {
    pub stdin: Box<dyn AsyncWrite + Unpin>,
    pub stdout: Box<dyn AsyncRead + Unpin>,
}

/// One running agent process.
pub trait AgentProcessHandle {
    /// The ndjson ACP stream bound to the process's stdio. It is made when it is taken, and can
    /// be taken once; a process whose stdio was taken with `stdio` has none.
    fn stream(&self) -> Result<MessageStream>;

    /// The process's stdin and stdout as they are, for an agent that does not speak ACP (the
    /// Codex app-server driver, #1157). Taking them means the ACP `stream` is never made, and
    /// making the stream first means they cannot be taken: one reader per stdout. `None` on a
    /// handle that cannot give them.
    fn stdio(&self) -> Option<Result<AgentStdio>> {
        None
    }

    fn pid(&self) -> Option<u32>;

    /// Settles once the process is gone. An error means its exit cannot be observed, which is not
    /// evidence that it is gone.
    fn exited(&self) -> Promise<Result<ProcessExit>>;

    /// Last lines of stderr, for diagnostics when a handshake fails.
    fn stderr_tail(&self) -> String;

    /// Send `signal`, unless the process has already exited. An error means it could not be sent.
    fn kill(&self, signal: Signal) -> Result<()>;

    /// Each delivered secret's value by id, as the host read it to start this process (#336).
    fn secret_values(&self) -> Option<Rc<IndexMap<String, String>>> {
        None
    }
}

/// One secret a host reads and delivers when it starts an agent (#336).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SecretDelivery {
    pub id: String,
    pub source: SecretSource,
    /// Agent environment variables it fills; may be empty when only MCP servers use it.
    pub env: Vec<String>,
}

#[derive(Clone, Debug, Default)]
pub struct SpawnAgentOptions {
    pub cwd: String,
    pub env: Option<IndexMap<String, String>>,
    /// Secrets to read and deliver as part of starting the agent (#336). The host reads each one
    /// where the agent will run, immediately before starting it, and returns the values on the
    /// handle. A value is never put in a process argument list on either machine.
    pub secrets: Option<Vec<SecretDelivery>>,
    /// Variables the agent must not inherit from the host's environment (#336).
    pub withheld_env: Option<Vec<String>>,
}

#[derive(Clone, Debug, Default)]
pub struct ExecOptions {
    pub cwd: Option<String>,
    pub stdin: Option<String>,
    pub timeout_ms: Option<i64>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ExecResult {
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

#[async_trait(?Send)]
pub trait AgentHost {
    fn id(&self) -> &str;
    fn spec(&self) -> &HostSpec;
    fn fs(&self) -> Rc<dyn HostFileSystem>;

    async fn spawn_agent(&self, agent: &AgentSpec, options: SpawnAgentOptions) -> Result<Rc<dyn AgentProcessHandle>>;

    /// Run a shell command on the host (used by workspace providers, e.g. `git worktree add`).
    async fn exec(&self, command: &str, options: ExecOptions) -> Result<ExecResult>;

    /// See [`ExecStatus`].
    fn exec_status(&self) -> Option<&dyn ExecStatus> {
        None
    }

    /// Join path segments using the host's conventions.
    fn join_path(&self, parts: &[&str]) -> String;

    /// True when `spawn_agent` honours `secrets` and `withheld_env` (#336). A host without it
    /// cannot run a session that uses a secret reference.
    fn delivers_secrets(&self) -> bool {
        false
    }

    /// Whether this is Orrery's own host for this machine (`host instanceof LocalHost`), or a layer
    /// over one. The spec does not say it: a host that a plugin made can have a `local` one too.
    fn is_local_host(&self) -> bool {
        false
    }

    /// How this host's `ssh` is run, when it is one of Orrery's own SSH hosts
    /// (`host instanceof SshHost`), or a layer over one.
    fn ssh_transport(&self) -> Option<Rc<dyn SshTransport>> {
        None
    }
}

/// What a driver that starts its own `ssh` on an SSH host needs of it (the Codex app-server's
/// launch, #1166).
pub trait SshTransport {
    /// The host's id.
    fn id(&self) -> &str;
    fn ssh_binary(&self) -> &str;
    fn connect_timeout_ms(&self) -> i64;
    /// `ssh`'s arguments up to (not including) the remote command.
    fn base_args(&self) -> Vec<String>;
    /// The words that have the host's login shell run `script`.
    fn remote_command(&self, script: &str) -> Vec<String>;
}

#[async_trait(?Send)]
pub trait ExecStatus {
    /// Run a shell command on the host for its exit status alone: its output is discarded rather
    /// than collected, and it is killed at `timeout_ms`. `None` when it was killed or did not exit
    /// normally. For probes that need only an answer (#336).
    async fn exec_status(&self, command: &str, timeout_ms: i64) -> Result<Option<i32>>;
}

/// A `read_file_bytes` of a file larger than its `max_bytes` (#2535): nothing of the file is returned.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HostFileTooLarge {
    pub max_bytes: u64,
    /// The size the host reported, when that is how it was found out.
    pub size: Option<u64>,
}

impl fmt::Display for HostFileTooLarge {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the file is ")?;
        if let Some(size) = self.size {
            write!(f, "{size} bytes, ")?;
        }
        write!(f, "over the {}-byte read limit", self.max_bytes)
    }
}

impl std::error::Error for HostFileTooLarge {}

impl From<HostFileTooLarge> for OrreryError {
    fn from(error: HostFileTooLarge) -> Self {
        OrreryError::foreign(error)
    }
}

#[derive(Clone, Debug)]
pub struct ReadBytesOptions {
    pub max_bytes: u64,
    pub signal: Option<AbortSignal>,
}

/// The pieces of a file that is written, one after the other (`AsyncIterable<Uint8Array>`).
#[async_trait(?Send)]
pub trait BytePieces {
    /// The next piece, which may be empty; `None` after the last one.
    async fn next(&mut self) -> Result<Option<Vec<u8>>>;
}

/// What `write_file_bytes` writes: `pieces` in order, `size` bytes together.
pub struct WriteBytesSource {
    pub size: u64,
    pub pieces: Box<dyn BytePieces>,
    pub signal: Option<AbortSignal>,
}

#[async_trait(?Send)]
pub trait HostFileSystem {
    /// The file's text. A host that can tell the file does not exist marks the error with
    /// `mark_host_file_missing`; any other failure, including one it cannot classify, is unmarked.
    async fn read_file(&self, path: &str) -> Result<String>;

    /// The bytes of the file `read_file` would read, exactly and never decoded as text (#2535).
    /// Whole or not at all: a file over `max_bytes` fails with [`HostFileTooLarge`], and one that
    /// gave more or fewer bytes than the size the host reported for it (a cut transfer, a file still
    /// being written) is an error. A missing file is marked as for `read_file`.
    ///
    /// A host that stops sending is an error too, after a time without a byte; a slow one that keeps
    /// sending is not. Once `signal` aborts the read fails with its reason, whatever the host does.
    async fn read_file_bytes(&self, path: &str, options: ReadBytesOptions) -> Result<Vec<u8>>;

    async fn write_file(&self, path: &str, content: &str) -> Result<()>;

    /// Writes a file's exact bytes a piece at a time, whole or not at all (#2543): into a staging file
    /// beside `path` that only the host's account can read, which gets the name `path` once all of
    /// `size` came. When the pieces fail, come short or are too many, or `signal` aborts before the
    /// last one, it is an error and what was at `path` stays. The parent folder is made when missing. A
    /// link at `path` is replaced, not followed.
    async fn write_file_bytes(&self, path: &str, source: WriteBytesSource) -> Result<()>;

    async fn exists(&self, path: &str) -> Result<bool>;

    /// Existence of several paths at once, index-aligned with `paths`.
    ///
    /// Remote hosts pay a process (and a TCP handshake) per file-system call, so anything that
    /// checks a set of paths repeatedly - the `artifact-present` watcher above all - should ask
    /// once instead of once per path.
    async fn exists_many(&self, paths: &[String]) -> Result<Vec<bool>>;

    async fn mkdirp(&self, path: &str) -> Result<()>;

    /// Reads and writes bound to a file's identity (#703): only a host whose files are this
    /// machine's has them. Orrery's own file executor uses them for a local host and refuses a
    /// local `fs/*` request on a host without them, since the binding cannot be established.
    fn bound(&self) -> Option<&dyn BoundFs> {
        None
    }

    /// Orrery's own `fs/*` I/O on a remote host, checked on that host (#1032): the path resolved
    /// physically and contained in the session roots, and only an ordinary file read or written.
    /// Not bound to a file's identity.
    fn remote_owned(&self) -> Option<&dyn RemoteOwnedFs> {
        None
    }

    /// Reads one file of a run's workspace whole, and shows it to be in that workspace (#2539). A
    /// host without it has no contained read, and none is served from it.
    fn workspace(&self) -> Option<&dyn WorkspaceReads> {
        None
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BoundReadOptions {
    /// The opened file must have one hard link before it is read (a judged read, #701).
    pub single_link: bool,
    /// Never more than this many bytes are read; a larger file fails with `OwnedFsTooLarge`.
    pub max_bytes: Option<i64>,
}

#[async_trait(?Send)]
pub trait BoundFs {
    async fn read(&self, binding: &OwnedFsBinding, options: BoundReadOptions) -> Result<String>;
    /// Strict: an existing file, or a new one created bound to its checked directory.
    async fn write(&self, binding: &OwnedFsBinding, content: &str) -> Result<()>;
    /// Compatibility, best effort and outside the guarantee: a new file `write` cannot bind.
    async fn write_compatibility(&self, binding: &OwnedFsBinding, content: &str) -> Result<()>;
}

/// Why a path is not served. For the daemon's audit log only: a caller is told one thing for all.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorkspaceRefusal {
    /// The path, or what it leads to, is not in the workspace.
    Outside,
    /// One of the `refuse` locations, or what cannot be shown not to be one.
    Protected,
    /// A folder, FIFO, socket or device.
    NotAFile,
    /// Nothing there.
    Missing,
    /// There, and the daemon's account may not read it.
    Unreadable,
    /// The path came to lead elsewhere while it was opened.
    Swapped,
    /// Another daemon ran the step, and does not serve it (#2543).
    Remote,
}

impl WorkspaceRefusal {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Outside => "outside",
            Self::Protected => "protected",
            Self::NotAFile => "not-a-file",
            Self::Missing => "missing",
            Self::Unreadable => "unreadable",
            Self::Swapped => "swapped",
            Self::Remote => "remote",
        }
    }

    pub fn parse(reason: &str) -> Option<Self> {
        let known = [
            Self::Outside,
            Self::Protected,
            Self::NotAFile,
            Self::Missing,
            Self::Unreadable,
            Self::Swapped,
            Self::Remote,
        ];
        known.into_iter().find(|refusal| refusal.as_str() == reason)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceCopyRequest {
    /// The workspace's folder, absolute on the host.
    pub root: String,
    /// Whether `root` may itself be a link, as a folder a person configured may be. One Orrery made
    /// for the run may not: a link in its place is not the folder that was made, and is answered `Gone`.
    pub root_may_be_link: bool,
    /// Relative to the workspace, or absolute and inside it.
    pub path: String,
    /// Files and folders never served, absolute on the host. One that is not there is passed over.
    pub refuse: Vec<String>,
    pub max_bytes: u64,
    /// The `version` of a copy the caller still has. While the file is that version nothing is copied.
    pub known: Option<String>,
}

/// What another daemon's rules keep back of a file it has.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorkspaceWithheld {
    Protected,
    TooLarge,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WorkspaceCopy {
    Copied {
        size: u64,
        /// Device, inode, size, and times in ns.
        version: String,
        /// Where the file is, relative to the workspace, with links followed and `/` between names.
        path: String,
        /// Another daemon sent it with its run's protected values taken out (#2543).
        redacted: bool,
    },
    Unchanged {
        path: String,
    },
    Refused {
        reason: WorkspaceRefusal,
    },
    TooLarge {
        size: u64,
    },
    /// It changed while it was copied. What was given to `write` is not a version of the file.
    Changed,
    /// The workspace's folder is not there.
    Gone,
    /// Another daemon ran the step and does not send the file (#2543); `detail` says why.
    Withheld {
        reason: WorkspaceWithheld,
        detail: String,
    },
    /// This host cannot show for any path that what it opens is in the workspace, so it opens none.
    /// `detail` says why, and says nothing about the path.
    Unsupported {
        detail: String,
    },
}

/// Which of some paths may be served (#2544). `root`, `root_may_be_link` and `refuse` are as in a
/// [`WorkspaceCopyRequest`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceLookRequest {
    pub root: String,
    pub root_may_be_link: bool,
    /// Each relative to the workspace, or absolute and inside it.
    pub paths: Vec<String>,
    pub refuse: Vec<String>,
}

/// An ordinary file of the workspace that this account may read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceEntry {
    /// Where it is, relative to the workspace, with links followed and `/` between names.
    pub path: String,
    pub size: u64,
    /// When it last changed, in ms since 1970.
    pub changed_at: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WorkspaceLook {
    /// One answer for each path, in order: `None` for what is not served, and nobody is told why.
    Looked { files: Vec<Option<WorkspaceEntry>> },
    /// The workspace's folder is not there.
    Gone,
    /// This host cannot do it for any path; `detail` says why, and says nothing about a path.
    Unsupported { detail: String },
}

/// Which files git calls changed or untracked since a commit (#2544).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WorkspaceChangesRequest {
    /// The workspace's folder, absolute on the host: the top of a git checkout.
    pub root: String,
    /// As in a look: whether `root` itself may be a link to the folder.
    pub root_may_be_link: bool,
    /// The full id of the commit to compare with.
    pub base: String,
    pub timeout_ms: Option<u64>,
    pub max_bytes: Option<u64>,
}

/// What the names given do not cover.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChangesGap {
    /// git could not compare with the commit.
    Changed,
    /// git could not say what is untracked.
    Untracked,
    /// There are submodules or repositories in the folder.
    Nested,
    /// Stopped at the time limit.
    Time,
    /// Stopped at the output limit.
    Size,
}

impl ChangesGap {
    pub fn parse(gap: &str) -> Option<Self> {
        Some(match gap {
            "changed" => Self::Changed,
            "untracked" => Self::Untracked,
            "nested" => Self::Nested,
            "time" => Self::Time,
            "size" => Self::Size,
            _ => return None,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WorkspaceChanges {
    /// Each gap once.
    Listed { gaps: Vec<ChangesGap> },
    /// The folder is not there.
    Gone,
    /// The folder is not the top of a git checkout.
    NoGit,
    /// Nothing on the host answered. `detail` is for a log.
    Failed { detail: String },
}

/// Where the pieces of a copy go, one after the other.
#[async_trait(?Send)]
pub trait WorkspacePieces {
    async fn write(&self, piece: &[u8]) -> Result<()>;
}

#[async_trait(?Send)]
pub trait WorkspaceReads {
    /// Gives the file to `pieces` a piece at a time, from its start. An error of `write` ends the copy.
    async fn copy(&self, request: &WorkspaceCopyRequest, pieces: &dyn WorkspacePieces) -> Result<WorkspaceCopy>;

    /// Whether the host has `look`, without which none of its files are listed.
    fn has_look(&self) -> bool {
        true
    }

    /// Whether the host has `changes`, without which no folder in git is listed.
    fn has_changes(&self) -> bool {
        true
    }

    /// For a listing (#2544): which of some paths may be served. A host without it lists none.
    async fn look(&self, _request: &WorkspaceLookRequest) -> Result<WorkspaceLook> {
        let detail = "this host does not list the files of a workspace".to_owned();
        Ok(WorkspaceLook::Unsupported { detail })
    }

    /// For a listing (#2544): which files git calls changed. Each file's name goes to `name`, in no
    /// order and possibly twice; `None` for one that is not text.
    async fn changes(
        &self,
        _request: &WorkspaceChangesRequest,
        _name: &dyn for<'n> Fn(Option<&'n str>),
    ) -> Result<WorkspaceChanges> {
        let detail = "this host does not list the files of a workspace".to_owned();
        Ok(WorkspaceChanges::Failed { detail })
    }
}

/// A remote target. `bound` is set when the host's helper resolved it (#1032): the I/O is then
/// bound to its binding, as on a local host, or refused when nothing could be bound (`Some(None)`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteOwnedTarget {
    pub target: OwnedFsTarget,
    pub bound: Option<Option<OwnedFsBinding>>,
}

#[async_trait(?Send)]
pub trait RemoteOwnedFs {
    /// Where `path` lands on the host, as `resolve_owned_fs_target` does locally. `None` when it
    /// cannot be resolved there at all (a host with no SFTP subsystem and no helper): the path is
    /// then used as written, as before #1032.
    async fn resolve(&self, path: &str, roots: &[String]) -> Result<Option<RemoteOwnedTarget>>;

    /// What a host with a helper adds.
    fn helper(&self) -> Option<&dyn RemoteBoundFs> {
        None
    }

    /// Read the resolved file; a missing one is marked with `mark_host_file_missing`.
    async fn read(&self, io: &str) -> Result<String>;

    /// Write the resolved file. `OwnedFsNotDispatched` and `OwnedFsFailedWithoutEffect` say
    /// nothing changed; any other failure may have changed something.
    async fn write(&self, io: &str, content: &str) -> Result<()>;
}

/// Bound I/O on a remote host, through a helper that runs there (#1032).
#[async_trait(?Send)]
pub trait RemoteBoundFs {
    /// Whether `path` still reaches exactly what `binding` was made for.
    async fn still_bound(&self, path: &str, binding: &OwnedFsBinding) -> Result<bool>;
    async fn read_bound(&self, binding: &OwnedFsBinding, options: BoundReadOptions) -> Result<String>;
    /// A new file is created through the checked directory.
    async fn write_bound(&self, binding: &OwnedFsBinding, content: &str) -> Result<()>;
}

/// Attached to a `read_file` failure that means the file is positively not there. Each host
/// decides that at its own file-system boundary and marks the error it already returns, so the
/// error keeps its shape and nothing else (a failed spawn, a lost connection, a refused read) can
/// be mistaken for absence by inspecting codes after the fact.
#[derive(Clone, Copy, Debug)]
struct HostFileMissing;

/// Mark `error` as "this file does not exist", and return it.
pub fn mark_host_file_missing(error: OrreryError) -> OrreryError {
    error.attach(HostFileMissing)
}

/// Whether a host file-system call failed because the file is positively absent.
pub fn is_host_file_missing(error: &OrreryError) -> bool {
    error.attached::<HostFileMissing>().is_some()
}

impl fmt::Debug for dyn AgentHost {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("AgentHost").field(&self.id()).finish()
    }
}

/// A host that is another host with some of it changed (`Object.create(host)`): implement what
/// differs, and the rest is the inner host's. Every `HostLayer` is an [`AgentHost`].
#[async_trait(?Send)]
pub trait HostLayer {
    fn inner(&self) -> &Rc<dyn AgentHost>;

    fn fs(&self) -> Rc<dyn HostFileSystem> {
        self.inner().fs()
    }

    async fn spawn_agent(&self, agent: &AgentSpec, options: SpawnAgentOptions) -> Result<Rc<dyn AgentProcessHandle>> {
        self.inner().spawn_agent(agent, options).await
    }

    async fn exec(&self, command: &str, options: ExecOptions) -> Result<ExecResult> {
        self.inner().exec(command, options).await
    }
}

#[async_trait(?Send)]
impl<T: HostLayer> AgentHost for T {
    fn id(&self) -> &str {
        self.inner().id()
    }
    fn spec(&self) -> &HostSpec {
        self.inner().spec()
    }
    fn fs(&self) -> Rc<dyn HostFileSystem> {
        HostLayer::fs(self)
    }
    async fn spawn_agent(&self, agent: &AgentSpec, options: SpawnAgentOptions) -> Result<Rc<dyn AgentProcessHandle>> {
        HostLayer::spawn_agent(self, agent, options).await
    }
    async fn exec(&self, command: &str, options: ExecOptions) -> Result<ExecResult> {
        HostLayer::exec(self, command, options).await
    }
    fn exec_status(&self) -> Option<&dyn ExecStatus> {
        self.inner().exec_status()
    }
    fn join_path(&self, parts: &[&str]) -> String {
        self.inner().join_path(parts)
    }
    fn delivers_secrets(&self) -> bool {
        self.inner().delivers_secrets()
    }
    fn is_local_host(&self) -> bool {
        self.inner().is_local_host()
    }
    fn ssh_transport(&self) -> Option<Rc<dyn SshTransport>> {
        self.inner().ssh_transport()
    }
}

/// A process handle that is another with some of it changed (`{ ...handle, stream }`): implement
/// what differs, and the rest is the inner handle's. Every `ProcessLayer` is an
/// [`AgentProcessHandle`].
pub trait ProcessLayer {
    fn inner(&self) -> &Rc<dyn AgentProcessHandle>;

    fn stream(&self) -> Result<MessageStream> {
        self.inner().stream()
    }
    fn stdio(&self) -> Option<Result<AgentStdio>> {
        self.inner().stdio()
    }
    fn kill(&self, signal: Signal) -> Result<()> {
        self.inner().kill(signal)
    }
}

impl<T: ProcessLayer> AgentProcessHandle for T {
    fn stream(&self) -> Result<MessageStream> {
        ProcessLayer::stream(self)
    }
    fn stdio(&self) -> Option<Result<AgentStdio>> {
        ProcessLayer::stdio(self)
    }
    fn pid(&self) -> Option<u32> {
        self.inner().pid()
    }
    fn exited(&self) -> Promise<Result<ProcessExit>> {
        self.inner().exited()
    }
    fn stderr_tail(&self) -> String {
        self.inner().stderr_tail()
    }
    fn kill(&self, signal: Signal) -> Result<()> {
        ProcessLayer::kill(self, signal)
    }
    fn secret_values(&self) -> Option<Rc<IndexMap<String, String>>> {
        self.inner().secret_values()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_marked_error_says_the_file_is_missing() {
        let error = OrreryError::plain("ENOENT: no such file or directory");
        assert!(!is_host_file_missing(&error));
        let marked = mark_host_file_missing(error);
        assert!(is_host_file_missing(&marked.clone()));
        assert_eq!(marked.message(), "ENOENT: no such file or directory");
    }
}
