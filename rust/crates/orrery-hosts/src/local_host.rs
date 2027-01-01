//! LocalHost - runs ACP agents as child processes of this one, against the local filesystem.

use std::rc::Rc;

use async_trait::async_trait;
use futures_util::future::join_all;
use indexmap::IndexMap;
use orrery_base::{
    ChildProcess, ErrorCode, NodeError, OrreryError, Result, SpawnOptions, finish, json, node_path, process_env,
};
use orrery_contracts::agents::model::{
    AgentSpec, HostSpec, LocalHost as LocalSpec, SecretSource, SecretSourceEnv, SecretSourceFile,
};
use orrery_contracts::agents::{
    AgentHost, AgentProcess, AgentProcessHandle, BoundFs, BoundReadOptions, ExecOptions, ExecResult, HostFileSystem,
    HostFileTooLarge, OwnedFsBinding, ReadBytesOptions, SpawnAgentOptions, WorkspaceChanges, WorkspaceChangesRequest,
    WorkspaceCopy, WorkspaceCopyRequest, WorkspaceLook, WorkspaceLookRequest, WorkspacePieces, WorkspaceReads,
    WriteBytesSource, collect_child_process, mark_host_file_missing,
};
use orrery_guards::owned_fs_io::{read_bound, write_bound, write_compatibility};
use orrery_js::string;
use orrery_sys::fs::{self, FileHandle, OpenFlags, RmOptions};

use orrery_guards::secrets::{secret_text, source_missing, source_not_text, trim_secret, without_withheld};
use orrery_model::secrets::literal_env;

use crate::ssh_write_bytes::staging_name;
use crate::until_aborted::until_aborted;
use crate::workspace_changes::{self, workspace_changes};
use crate::workspace_look::look_at_workspace_files;
use crate::workspace_read::{WorkspaceReadSeam, copy_workspace_file};

/// `error`, marked as a missing file when opening `path` itself said there is nothing there.
fn open_failure(error: NodeError, path: &str) -> OrreryError {
    let absent = error.is("ENOENT") && error.syscall == "open" && error.path.as_deref() == Some(path);
    let error = OrreryError::from(error);
    if absent { mark_host_file_missing(error) } else { error }
}

/// Every byte of `path`, from one open file (#2535). Its size decides the limit and how much is asked
/// for; a byte past it, or an end before it, means the file changed under the read. Opened without
/// waiting, so a FIFO at the path is refused as not an ordinary file instead of holding the read.
async fn read_local_bytes(path: &str, options: &ReadBytesOptions) -> Result<Vec<u8>> {
    let flags = OpenFlags::RDONLY | OpenFlags::NONBLOCK | OpenFlags::NOCTTY;
    let file = fs::open(path, flags).await.map_err(|error| open_failure(error, path))?;
    let bytes = read_opened_bytes(&file, path, options).await;
    file.close().await?;
    bytes
}

async fn read_opened_bytes(file: &FileHandle, path: &str, options: &ReadBytesOptions) -> Result<Vec<u8>> {
    let stats = file.stat().await?;
    if !stats.is_file() {
        return Err(OrreryError::plain(format!(
            "cannot read {path}: it is not an ordinary file"
        )));
    }
    let size = stats.size;
    if size > options.max_bytes {
        let max_bytes = options.max_bytes;
        return Err(HostFileTooLarge {
            max_bytes,
            size: Some(size),
        }
        .into());
    }
    let changed = || OrreryError::plain(format!("cannot read {path}: the file changed while it was read"));
    let mut bytes = Vec::new();
    loop {
        if let Some(signal) = &options.signal {
            signal.check()?;
        }
        let filled = bytes.len() as u64;
        if filled > size {
            return Err(changed());
        }
        let left = usize::try_from(size - filled + 1).unwrap_or(usize::MAX);
        let read = file.read(left, Some(filled)).await?;
        if read.is_empty() {
            return if filled == size { Ok(bytes) } else { Err(changed()) };
        }
        // Nearly always the whole file at once: it is then not copied.
        if bytes.is_empty() {
            bytes = read;
        } else {
            bytes.extend_from_slice(&read);
        }
    }
}

/// `HostFileSystem::write_file_bytes` here: staged beside the target, flushed, then renamed onto it.
async fn write_local_bytes(path: &str, source: WriteBytesSource) -> Result<()> {
    if let Some(signal) = &source.signal {
        signal.check()?;
    }
    let folder = node_path::dirname(path);
    fs::mkdir_all(folder).await?;
    let staging = node_path::join(&[folder, &staging_name()]);
    let file = fs::open_mode(&staging, OpenFlags::WX, 0o600).await?;
    let staged = async {
        let written = write_pieces(&file, source).await;
        file.close().await?;
        written?;
        Ok(fs::rename(&staging, path).await?)
    };
    let staged = staged.await;
    if staged.is_err() {
        let _ = fs::rm(&staging, RmOptions::force()).await;
    }
    staged
}

async fn write_pieces(file: &FileHandle, source: WriteBytesSource) -> Result<()> {
    let WriteBytesSource {
        size,
        mut pieces,
        signal,
    } = source;
    let mut written = 0;
    while let Some(piece) = pieces.next().await? {
        if let Some(signal) = &signal {
            signal.check()?;
        }
        written += piece.len() as u64;
        if written > size {
            return Err(OrreryError::plain(format!(
                "more than the {size} bytes of the file came"
            )));
        }
        file.write_file(piece).await?;
    }
    if written != size {
        return Err(OrreryError::plain(format!(
            "got {written} of the {size} bytes of the file"
        )));
    }
    Ok(file.sync().await?)
}

/// The file system of this machine.
#[derive(Clone, Copy, Debug, Default)]
pub struct LocalFileSystem;

#[async_trait(?Send)]
impl HostFileSystem for LocalFileSystem {
    async fn read_file(&self, path: &str) -> Result<String> {
        fs::read_text(path).await.map_err(|error| open_failure(error, path))
    }

    async fn read_file_bytes(&self, path: &str, options: ReadBytesOptions) -> Result<Vec<u8>> {
        until_aborted(options.signal.as_ref(), async || read_local_bytes(path, &options).await).await
    }

    async fn write_file(&self, path: &str, content: &str) -> Result<()> {
        let (path, content) = (path.to_owned(), string::to_utf8(content).into_owned());
        finish(async move {
            fs::mkdir_all(node_path::join(&[&path, ".."])).await?;
            fs::write_file(&path, content).await?;
            Ok(())
        })
        .await
    }

    async fn write_file_bytes(&self, path: &str, source: WriteBytesSource) -> Result<()> {
        let path = path.to_owned();
        finish(async move { write_local_bytes(&path, source).await }).await
    }

    async fn exists(&self, path: &str) -> Result<bool> {
        Ok(fs::exists(path).await)
    }

    /// Local stats are cheap; there is nothing to batch beyond issuing them together.
    async fn exists_many(&self, paths: &[String]) -> Result<Vec<bool>> {
        Ok(join_all(paths.iter().map(fs::exists)).await)
    }

    async fn mkdirp(&self, path: &str) -> Result<()> {
        let path = path.to_owned();
        finish(async move { Ok(fs::mkdir_all(path).await.map(drop)?) }).await
    }

    fn bound(&self) -> Option<&dyn BoundFs> {
        Some(self)
    }

    fn workspace(&self) -> Option<&dyn WorkspaceReads> {
        Some(self)
    }
}

#[async_trait(?Send)]
impl WorkspaceReads for LocalFileSystem {
    async fn copy(&self, request: &WorkspaceCopyRequest, pieces: &dyn WorkspacePieces) -> Result<WorkspaceCopy> {
        copy_workspace_file(request, pieces, &WorkspaceReadSeam::default()).await
    }

    async fn look(&self, request: &WorkspaceLookRequest) -> Result<WorkspaceLook> {
        look_at_workspace_files(request, None).await
    }

    async fn changes(
        &self,
        request: &WorkspaceChangesRequest,
        name: &dyn for<'n> Fn(Option<&'n str>),
    ) -> Result<WorkspaceChanges> {
        workspace_changes(request, name, &workspace_changes::here).await
    }
}

#[async_trait(?Send)]
impl BoundFs for LocalFileSystem {
    async fn read(&self, binding: &OwnedFsBinding, options: BoundReadOptions) -> Result<String> {
        read_bound(binding, options).await
    }

    async fn write(&self, binding: &OwnedFsBinding, content: &str) -> Result<()> {
        write_bound(binding, content).await
    }

    async fn write_compatibility(&self, binding: &OwnedFsBinding, content: &str) -> Result<()> {
        write_compatibility(binding, content).await
    }
}

/// Runs agents as child processes on this machine.
pub struct LocalHost {
    spec: HostSpec,
    fs: Rc<LocalFileSystem>,
}

impl LocalHost {
    pub fn new(spec: LocalSpec) -> Self {
        LocalHost {
            spec: HostSpec::Local(spec),
            fs: Rc::new(LocalFileSystem),
        }
    }
}

#[async_trait(?Send)]
impl AgentHost for LocalHost {
    fn id(&self) -> &str {
        self.spec.id()
    }

    fn spec(&self) -> &HostSpec {
        &self.spec
    }

    fn fs(&self) -> Rc<dyn HostFileSystem> {
        self.fs.clone()
    }

    fn join_path(&self, parts: &[&str]) -> String {
        node_path::join(parts)
    }

    fn delivers_secrets(&self) -> bool {
        true
    }

    fn is_local_host(&self) -> bool {
        true
    }

    async fn spawn_agent(&self, agent: &AgentSpec, options: SpawnAgentOptions) -> Result<Rc<dyn AgentProcessHandle>> {
        // Secrets (#336) are read here, immediately before the spawn, and only reach the child
        // through the variables its references name: every variable a secret on this host is read
        // from is removed from what it inherits.
        let mut values = IndexMap::new();
        let mut secret_env = Vec::new();
        for delivery in options.secrets.unwrap_or_default() {
            let value = read_local_secret(&delivery.id, &delivery.source, self.id()).await?;
            secret_env.extend(delivery.env.into_iter().map(|name| (name, value.clone())));
            values.insert(delivery.id, value);
        }
        let mut env = without_withheld(process_env(), options.withheld_env.as_deref());
        env.extend(literal_env(&agent.env));
        env.extend(options.env.unwrap_or_default());
        env.extend(secret_env);
        let spawn = SpawnOptions {
            cwd: Some(options.cwd),
            env: Some(env),
            ..SpawnOptions::default()
        };
        let child = ChildProcess::spawn(&agent.command, &agent.args, &spawn).map_err(|error| {
            // `spawn` itself throws this one, before anything listens for it.
            if !error.is_event() {
                return error.into();
            }
            OrreryError::new(
                ErrorCode::AgentTransport,
                format!("cannot spawn agent '{}' ({}): {error}", agent.id, agent.command),
            )
            .with_details(json!({ "agentId": agent.id }))
            .with_cause(error)
        })?;
        let handle = AgentProcess::wrap(child, async |_| Ok::<_, OrreryError>(())).await?;
        if !values.is_empty() {
            handle.set_secret_values(values);
        }
        Ok(Rc::new(handle))
    }

    async fn exec(&self, command: &str, options: ExecOptions) -> Result<ExecResult> {
        let spawn = SpawnOptions {
            cwd: options.cwd.filter(|cwd| !cwd.is_empty()),
            ..SpawnOptions::default()
        };
        let child = ChildProcess::spawn_shell(command, &spawn)?;
        Ok(finish(async move { collect_child_process(&child, options.stdin, options.timeout_ms).await }).await)
    }
}

/// Read one secret on this machine (#336): the daemon's own environment, or a file. The error for a
/// missing or non-text value names where it was looked for, never a value.
pub async fn read_local_secret(id: &str, source: &SecretSource, host_id: &str) -> Result<String> {
    let missing = || source_missing(id, source, host_id);
    let path = match source {
        SecretSource::Env(SecretSourceEnv { name }) => {
            let value = std::env::var_os(name).filter(|value| !value.is_empty());
            return value
                .map(|value| value.to_string_lossy().into_owned())
                .ok_or_else(missing);
        }
        SecretSource::File(SecretSourceFile { path }) => path,
    };
    let bytes = fs::read_file(path).await.map_err(|_| missing())?;
    let text = secret_text(&bytes).ok_or_else(|| source_not_text(id, source, host_id))?;
    match trim_secret(text) {
        "" => Err(missing()),
        value => Ok(value.to_owned()),
    }
}
