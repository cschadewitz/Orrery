//! SshHost - runs ACP agents on another machine over SSH.
//!
//! No daemon is needed on the remote side: `ssh -T user@host -- bash -lc 'cd <cwd> && exec <agent>'`
//! gives us the agent's stdin/stdout, which *is* the ACP stdio transport. File access for artifact
//! pickup and ACP `fs/*` goes over one persistent SFTP session per host (`ssh -s <host> sftp`, see
//! [`sftp`](crate::sftp)): requests are pipelined on that one connection instead of paying an ssh
//! process per call. A session that drops is re-established once before the call fails. If the remote
//! refuses the SFTP subsystem (ssh reports "subsystem request failed": no `sftp-server` configured),
//! calls fall back to short-lived `ssh` commands (`cat`, `test -e`, `mkdir -p`) and SFTP is tried
//! again after [`SFTP_RETRY_MS`]. Any other failure to open the session (ssh cannot connect or
//! authenticate, the handshake times out or does not validate) fails the call with `AGENT_TRANSPORT`
//! instead.
//!
//! Requirements: key-based auth (BatchMode=yes, no password prompts), the agent binary on the remote
//! PATH for a login shell, and the workspace already present on the remote (see docs/INTEGRATIONS.md
//! for syncing strategies).

use std::io::Cursor;
use std::rc::Rc;
use std::time::Duration;

use async_trait::async_trait;
use indexmap::IndexMap;
use orrery_base::node_path::posix;
use orrery_base::{ChildProcess, ErrorCode, OrreryError, Result, SpawnError, SpawnOptions, Stdio, finish, json};
use orrery_contracts::agents::model::{
    AgentSpec, HostSpec, SecretSource, SecretSourceEnv, SecretSourceFile, SshHost as SshSpec,
};
use orrery_contracts::agents::{
    AgentHost, AgentProcess, AgentProcessHandle, BoundReadOptions, ExecOptions, ExecResult, ExecStatus, HostFileSystem,
    OwnedFsBinding, OwnedFsFailedWithoutEffect, OwnedFsNotDispatched, OwnedFsTarget, OwnedFsTooLarge, ReadBytesOptions,
    RemoteBoundFs, RemoteOwnedFs, RemoteOwnedTarget, SecretDelivery, SpawnAgentOptions, SshTransport, WorkspaceChanges,
    WorkspaceChangesRequest, WorkspaceCopy, WorkspaceCopyRequest, WorkspaceLook, WorkspaceLookRequest, WorkspacePieces,
    WorkspaceReads, WriteBytesSource, child_exit_status, collect_child_process, is_host_file_missing, shell_quote,
};
use orrery_js::{buffer, number, regexp, string};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::sftp::REQUEST_TIMEOUT_MS;
use crate::ssh_file_system::{SftpFileSystem, SshFileSystem};
use crate::ssh_owned_helper::{
    OwnedHelper, OwnedHelperError, OwnedHelperOptions, helper_read, helper_resolve, helper_still_bound, helper_write,
    owned_helper_command,
};
use crate::ssh_workspace_look::helper_workspace_look;
use crate::ssh_workspace_read::{CopyFailure, helper_workspace_copy};
use crate::workspace_changes::workspace_changes;
use orrery_guards::secrets::{secret_text, source_missing};
use orrery_model::secrets::literal_env;

/// How long to stay on the per-command path after the SFTP subsystem could not be started.
pub const SFTP_RETRY_MS: i64 = 60_000;
/// An SFTP session with nothing in flight for this long is closed (its ssh process exits).
pub const SFTP_IDLE_MS: u64 = 30_000;

/// Starts a process that carries a session.
pub type OpenChannel = Rc<dyn Fn() -> std::result::Result<ChildProcess, SpawnError>>;

#[derive(Clone)]
pub struct SshHostOptions {
    /// Starts the process that carries the SFTP session. The default is
    /// `ssh <base_args> -s <host> sftp`; tests inject a local SFTP server.
    pub open_sftp_channel: Option<OpenChannel>,
    /// `false` keeps every file call on the per-command path.
    pub sftp: bool,
    pub idle_ms: u64,
    pub retry_ms: i64,
    /// Deadline for each SFTP request; a miss drops the session (then one retry). Default 60 s. A
    /// byte read by one command (#2535) waits as long without a byte.
    pub request_timeout_ms: Option<u64>,
    /// Largest file `read_file` buffers over SFTP. The default is V8's string limit, as on the
    /// per-command path.
    pub max_read_bytes: Option<u64>,
    /// Starts the process that carries the `python3` helper for Orrery's own `fs/*` I/O (#1032).
    /// The default is `ssh <base_args> <remote shell> 'exec python3 -I -u -c …'`; tests run it
    /// locally.
    pub open_owned_helper: Option<OpenChannel>,
    /// `false` never starts the helper: `fs/*` I/O is only path-checked over SFTP.
    pub owned_helper: bool,
    /// Tests: runs a command in place of `exec`.
    #[cfg(test)]
    pub exec: Option<Rc<dyn Fn(String, ExecOptions) -> orrery_base::LocalBoxFuture<'static, Result<ExecResult>>>>,
}

impl Default for SshHostOptions {
    fn default() -> Self {
        SshHostOptions {
            open_sftp_channel: None,
            sftp: true,
            idle_ms: SFTP_IDLE_MS,
            retry_ms: SFTP_RETRY_MS,
            request_timeout_ms: None,
            max_read_bytes: None,
            open_owned_helper: None,
            owned_helper: true,
            #[cfg(test)]
            exec: None,
        }
    }
}

/// How this host is reached: its spec, and the `ssh` commands made from it.
pub(crate) struct Connection {
    pub spec: HostSpec,
    pub ssh: SshSpec,
    pub options: SshHostOptions,
}

impl Connection {
    fn base_args(&self) -> Vec<String> {
        let ssh = &self.ssh;
        let timeout = (ssh.connect_timeout_ms as f64 / 1000.0).ceil();
        let mut args = vec!["-T".to_owned(), "-o".to_owned(), "BatchMode=yes".to_owned()];
        args.extend(["-o".to_owned(), format!("ConnectTimeout={timeout}")]);
        args.extend(ssh.ssh_args.iter().cloned());
        if let Some(port) = ssh.port {
            args.extend(["-p".to_owned(), port.to_string()]);
        }
        if let Some(file) = ssh.identity_file.as_ref().filter(|file| !file.is_empty()) {
            args.extend(["-i".to_owned(), file.clone()]);
        }
        args.push(match ssh.user.as_deref().unwrap_or("") {
            "" => ssh.host.clone(),
            user => format!("{user}@{}", ssh.host),
        });
        args
    }

    fn sftp_args(&self) -> Vec<String> {
        let mut args = self.base_args();
        let destination = args.pop();
        args.push("-s".to_owned());
        args.extend(destination);
        args.extend(["--".to_owned(), "sftp".to_owned()]);
        args
    }

    fn remote_command(&self, script: &str) -> Vec<String> {
        let mut command: Vec<String> = regexp!(r"\s+")
            .split(&self.ssh.remote_shell)
            .into_iter()
            .flatten()
            .collect();
        command.push(shell_quote(script));
        command
    }

    /// `ssh <args> -- <remote shell> <script>`.
    fn command_args(&self, script: &str) -> Vec<String> {
        let mut args = self.base_args();
        args.push("--".to_owned());
        args.extend(self.remote_command(script));
        args
    }

    /// Run `script` through the remote login shell; stdin/stdout carry the payload.
    pub fn spawn_ssh(&self, script: &str) -> std::result::Result<ChildProcess, SpawnError> {
        ChildProcess::spawn(
            &self.ssh.ssh_binary,
            &self.command_args(script),
            &SpawnOptions::default(),
        )
    }

    pub fn open_sftp(&self) -> std::result::Result<ChildProcess, SpawnError> {
        match &self.options.open_sftp_channel {
            Some(open) => open(),
            None => ChildProcess::spawn(&self.ssh.ssh_binary, &self.sftp_args(), &SpawnOptions::default()),
        }
    }

    fn open_helper(&self) -> std::result::Result<ChildProcess, SpawnError> {
        if let Some(open) = &self.options.open_owned_helper {
            return open();
        }
        let mut args = self.base_args();
        args.extend(self.remote_command(&owned_helper_command(shell_quote)));
        ChildProcess::spawn(&self.ssh.ssh_binary, &args, &SpawnOptions::default())
    }

    pub async fn exec(&self, command: &str, options: ExecOptions) -> Result<ExecResult> {
        #[cfg(test)]
        if let Some(exec) = &self.options.exec {
            return exec(command.to_owned(), options).await;
        }
        let child = match options.cwd.as_deref() {
            Some(cwd) if !cwd.is_empty() => self.spawn_ssh(&format!("cd {} && {command}", shell_quote(cwd)))?,
            _ => self.spawn_ssh(command)?,
        };
        Ok(finish(async move { collect_child_process(&child, options.stdin, options.timeout_ms).await }).await)
    }

    /// `AGENT_TRANSPORT` in the words every failed file operation uses. An Orrery error is itself.
    pub fn transport_error(&self, op: &str, path: &str, error: OrreryError) -> OrreryError {
        if error.is_orrery() {
            return error;
        }
        let reason = string::trim(error.message()).to_owned();
        self.failed_on(path, format!("ssh {op} failed for {path}: {reason}"))
            .with_cause(error)
    }

    pub fn failed_on(&self, path: &str, message: String) -> OrreryError {
        OrreryError::new(ErrorCode::AgentTransport, message)
            .with_details(json!({ "hostId": self.ssh.id, "path": path }))
    }

    fn failed(&self, message: String) -> OrreryError {
        OrreryError::new(ErrorCode::AgentTransport, message).with_details(json!({ "hostId": self.ssh.id }))
    }

    /// Consume the preamble's report from stdout, leaving the rest of it for ACP.
    async fn read_reported(
        &self,
        child: &ChildProcess,
        deliveries: &[SecretDelivery],
    ) -> Result<IndexMap<String, String>> {
        let id = &self.ssh.id;
        let limit = u64::try_from(self.ssh.connect_timeout_ms).unwrap_or(0) + 15_000;
        let late = || self.failed(format!("host '{id}' did not start the agent in time"));
        let reported = self.await_report(child, deliveries);
        tokio::time::timeout(Duration::from_millis(limit), reported)
            .await
            .unwrap_or_else(|_| Err(late()))
    }

    async fn await_report(
        &self,
        child: &ChildProcess,
        deliveries: &[SecretDelivery],
    ) -> Result<IndexMap<String, String>> {
        let id = &self.ssh.id;
        let ready = format!("\n{READY}\n").into_bytes();
        let Some(mut stdout) = child.take_stdout() else {
            return Err(self.failed(format!("host '{id}' has no output to read")));
        };
        let exited = child.exited();
        let mut buffered: Vec<u8> = Vec::new();
        let mut chunk = vec![0; 16 * 1024];
        let mut ended = false;
        let exit = loop {
            let read = tokio::select! {
                biased;
                read = stdout.read(&mut chunk), if !ended => read,
                exit = exited.clone() => break exit,
            };
            match read {
                Ok(n) if n > 0 => buffered.extend_from_slice(&chunk[..n]),
                _ => {
                    ended = true;
                    continue;
                }
            }
            let Some(at) = buffered.windows(ready.len()).position(|bytes| bytes == ready) else {
                continue;
            };
            let report = Report::parse(&buffer::to_utf8(&buffered[..at]), deliveries);
            let complete = deliveries
                .iter()
                .all(|delivery| report.values.contains_key(&delivery.id));
            if report.failed || report.malformed || !complete {
                // No go: the remote shell is still waiting, so the agent never starts.
                let message = format!("host '{id}' did not report every secret it read; the agent was not started");
                return Err(self
                    .failed(message)
                    .with_details(json!({ "hostId": id, "reason": "report" })));
            }
            if let Some(mut stdin) = child.take_stdin() {
                // A pipe that broke is the process's exit, which its handle reports.
                let _ = stdin.write_all(format!("{GO}\n").as_bytes()).await;
                child.put_stdin(stdin);
            }
            let rest = buffered.split_off(at + ready.len());
            child.put_stdout(Box::new(AsyncReadExt::chain(Cursor::new(rest), stdout)));
            return Ok(report.values);
        };
        // Its last words may still be in the pipe. Something it left behind can hold the pipe open,
        // so they are waited for only a moment.
        if !ended {
            let rest = stdout.read_to_end(&mut buffered);
            let _ = tokio::time::timeout(Duration::from_secs(1), rest).await;
        }
        let report = Report::parse(&buffer::to_utf8(&buffered), deliveries);
        if let Some(missing) = report.missing {
            return Err(source_missing(&missing.id, &missing.source, id));
        }
        if report.failed {
            let message = format!(
                "host '{id}' could not withhold or set the agent's environment, or report a secret it read; the agent was not started"
            );
            return Err(self
                .failed(message)
                .with_details(json!({ "hostId": id, "reason": "environment" })));
        }
        let code = exit.code.map_or_else(|| "null".to_owned(), |code| code.to_string());
        let message = format!("the connection to host '{id}' ended (exit {code}) before the agent started");
        Err(self.failed(message))
    }
}

/// What the preamble said about each delivery.
#[derive(Default)]
struct Report<'a> {
    values: IndexMap<String, String>,
    missing: Option<&'a SecretDelivery>,
    failed: bool,
    malformed: bool,
}

impl<'a> Report<'a> {
    fn parse(text: &str, deliveries: &'a [SecretDelivery]) -> Self {
        let mut report = Report::default();
        for line in text.split('\n') {
            let words: Vec<&str> = string::trim_end(line).split(' ').collect();
            // The environment failure carries no index: read it before the indexed markers.
            if words[0] == FAILED_MARKER {
                report.failed = true;
                continue;
            }
            let index = words.get(1).map_or(f64::NAN, |index| number::from_string(index));
            let named = number::is_integer(index) && index >= 0.0 && index < deliveries.len() as f64;
            let Some(delivery) = named.then(|| &deliveries[index as usize]) else {
                continue;
            };
            if words[0] == MISSING_MARKER {
                report.missing = Some(delivery);
            } else if words[0] == VALUE_MARKER {
                // A report the wrapper cannot use to redact is no report: the agent must not start.
                match words[2..] {
                    [encoded] if !report.values.contains_key(&delivery.id) => match reported_value(encoded) {
                        Some(value) => drop(report.values.insert(delivery.id.clone(), value)),
                        None => report.malformed = true,
                    },
                    _ => report.malformed = true,
                }
            }
        }
        report
    }
}

/// The report must be canonical base64 of UTF-8 text that round-trips exactly (`secret_text`): what
/// is redacted is then byte-for-byte what the agent gets.
fn reported_value(encoded: &str) -> Option<String> {
    let bytes = buffer::from_base64(encoded);
    if buffer::to_base64(&bytes) != encoded {
        return None;
    }
    secret_text(&bytes).filter(|value| !value.is_empty()).map(str::to_owned)
}

impl SshTransport for Connection {
    fn id(&self) -> &str {
        self.spec.id()
    }
    fn ssh_binary(&self) -> &str {
        &self.ssh.ssh_binary
    }
    fn connect_timeout_ms(&self) -> i64 {
        self.ssh.connect_timeout_ms
    }
    fn base_args(&self) -> Vec<String> {
        Connection::base_args(self)
    }
    fn remote_command(&self, script: &str) -> Vec<String> {
        Connection::remote_command(self, script)
    }
}

/// Runs agents on another machine over SSH.
pub struct SshHost {
    connection: Rc<Connection>,
    fs: Rc<SshHostFs>,
    exec_fs: Rc<SshFileSystem>,
}

impl SshHost {
    pub fn new(spec: SshSpec, options: SshHostOptions) -> Self {
        let connection = Rc::new(Connection {
            spec: HostSpec::Ssh(spec.clone()),
            ssh: spec,
            options,
        });
        let options = &connection.options;
        let exec_fs = Rc::new(SshFileSystem(connection.clone()));
        let sftp = options
            .sftp
            .then(|| SftpFileSystem::new(connection.clone(), exec_fs.clone()));
        let helper = options.owned_helper.then(|| {
            OwnedHelper::new(OwnedHelperOptions {
                start: Rc::new({
                    let connection = connection.clone();
                    move || connection.open_helper()
                }),
                request_timeout_ms: options.request_timeout_ms.unwrap_or(REQUEST_TIMEOUT_MS),
                idle_ms: options.idle_ms,
                retry_ms: options.retry_ms,
            })
        });
        SshHost {
            fs: Rc::new(SshHostFs {
                connection: connection.clone(),
                helper,
                sftp,
                exec: exec_fs.clone(),
            }),
            exec_fs,
            connection,
        }
    }

    /// The per-command file system: the fallback, and the baseline for benchmarks.
    pub fn exec_fs(&self) -> Rc<dyn HostFileSystem> {
        self.exec_fs.clone()
    }

    pub fn ssh_spec(&self) -> &SshSpec {
        &self.connection.ssh
    }

    /// Close the SFTP and helper sessions, if open. The next file call opens new ones.
    pub fn close(&self) {
        if let Some(sftp) = &self.fs.sftp {
            sftp.close();
        }
        if let Some(helper) = &self.fs.helper {
            helper.close();
        }
    }

    /// ssh CLI arguments up to (not including) the remote command.
    pub fn base_args(&self) -> Vec<String> {
        self.connection.base_args()
    }

    /// ssh CLI arguments that start the remote `sftp` subsystem instead of a shell command.
    pub fn sftp_args(&self) -> Vec<String> {
        self.connection.sftp_args()
    }

    /// Wrap a shell snippet for the remote login shell.
    pub fn remote_command(&self, script: &str) -> Vec<String> {
        self.connection.remote_command(script)
    }
}

#[async_trait(?Send)]
impl AgentHost for SshHost {
    fn id(&self) -> &str {
        self.connection.spec.id()
    }

    fn spec(&self) -> &HostSpec {
        &self.connection.spec
    }

    fn fs(&self) -> Rc<dyn HostFileSystem> {
        self.fs.clone()
    }

    fn join_path(&self, parts: &[&str]) -> String {
        posix::join(parts)
    }

    fn delivers_secrets(&self) -> bool {
        true
    }

    fn ssh_transport(&self) -> Option<Rc<dyn SshTransport>> {
        Some(self.connection.clone())
    }

    /// Secrets (#336) are read by the same remote shell that then execs the agent, over this one SSH
    /// connection: the machine that read a value is the machine the agent runs on, whatever a host
    /// label resolves to at another moment. The shell reads each source, removes every variable a
    /// secret on this host is read from, exports the agent's own, reports the values back on stdout
    /// (base64, after a marker) for redaction, and execs the agent, whose stdout is ACP from then on.
    /// Values go through shell variables and builtins only, never an argument list, on either
    /// machine.
    async fn spawn_agent(&self, agent: &AgentSpec, options: SpawnAgentOptions) -> Result<Rc<dyn AgentProcessHandle>> {
        let mut env = literal_env(&agent.env);
        env.extend(options.env.unwrap_or_default());
        let deliveries = options.secrets.unwrap_or_default();
        let withheld = options.withheld_env.unwrap_or_default();
        let mut names = Vec::new();
        for delivery in &deliveries {
            names.extend(&delivery.env);
            if let SecretSource::Env(SecretSourceEnv { name }) = &delivery.source {
                names.push(name);
            }
        }
        names.extend(&withheld);
        if let Some(name) = names.into_iter().find(|name| !is_variable(name)) {
            let message = format!("environment variable name '{name}' cannot carry a secret");
            return Err(
                OrreryError::new(ErrorCode::ConfigInvalid, message).with_details(json!({ "hostId": self.id() }))
            );
        }
        let mut command = String::new();
        if !env.is_empty() {
            let env: Vec<String> = env
                .iter()
                .map(|(name, value)| format!("{name}={}", shell_quote(value)))
                .collect();
            command = format!("env {} ", env.join(" "));
        }
        let args: Vec<String> = agent.args.iter().map(|arg| shell_quote(arg)).collect();
        let script = format!(
            "{}cd {} && exec {command}{} {}",
            secret_preamble(&deliveries, &withheld),
            shell_quote(&options.cwd),
            shell_quote(&agent.command),
            args.join(" ")
        );
        let child = self.connection.spawn_ssh(string::trim(&script)).map_err(|error| {
            let message = format!("cannot start ssh for host '{}': {error}", self.id());
            self.connection.failed(message).with_cause(error)
        })?;
        let connection = self.connection.clone();
        let handle = finish(async move {
            let mut values = IndexMap::new();
            let handle = AgentProcess::wrap(child, async |child| {
                if !deliveries.is_empty() {
                    values = connection.read_reported(child, &deliveries).await?;
                }
                Ok::<_, OrreryError>(())
            })
            .await?;
            if !values.is_empty() {
                handle.set_secret_values(values);
            }
            Ok::<_, OrreryError>(Rc::new(handle))
        });
        Ok(handle.await?)
    }

    async fn exec(&self, command: &str, options: ExecOptions) -> Result<ExecResult> {
        self.connection.exec(command, options).await
    }

    fn exec_status(&self) -> Option<&dyn ExecStatus> {
        Some(self)
    }
}

#[async_trait(?Send)]
impl ExecStatus for SshHost {
    /// `command` for its exit status alone: no stdin, and stdout and stderr go nowhere (#336).
    async fn exec_status(&self, command: &str, timeout_ms: i64) -> Result<Option<i32>> {
        let nowhere = SpawnOptions {
            stdin: Stdio::Ignore,
            stdout: Stdio::Ignore,
            stderr: Stdio::Ignore,
            ..SpawnOptions::default()
        };
        let args = self.connection.command_args(command);
        let child = ChildProcess::spawn(&self.connection.ssh.ssh_binary, &args, &nowhere)?;
        let timeout = u64::try_from(timeout_ms).unwrap_or(0);
        Ok(finish(async move { child_exit_status(&child, timeout).await }).await)
    }
}

/// A host's files: over SFTP, or by a command each when it is off. `remote_owned` is Orrery's own
/// `fs/*` I/O on this host (#1032): bound through the `python3` helper where it runs, else
/// path-checked over SFTP, else (no SFTP subsystem) the path as written.
struct SshHostFs {
    connection: Rc<Connection>,
    helper: Option<OwnedHelper>,
    sftp: Option<SftpFileSystem>,
    exec: Rc<SshFileSystem>,
}

impl SshHostFs {
    fn files(&self) -> &dyn HostFileSystem {
        match &self.sftp {
            Some(sftp) => sftp,
            None => &*self.exec,
        }
    }

    /// The error of a bound operation: what it says about the file is passed on, and anything else
    /// is a failure of the connection.
    fn bound_error(&self, op: &str, path: &str, error: OrreryError) -> OrreryError {
        let passes = error.downcast_ref::<OwnedFsNotDispatched>().is_some()
            || error.downcast_ref::<OwnedFsFailedWithoutEffect>().is_some()
            || error.downcast_ref::<OwnedFsTooLarge>().is_some()
            || is_host_file_missing(&error);
        if passes {
            error
        } else {
            self.connection.transport_error(op, path, error)
        }
    }

    /// Only a host with a helper gives out its [`RemoteBoundFs`].
    fn bound_helper(&self) -> Result<OwnedHelper> {
        let helper = self.helper.clone();
        helper.ok_or_else(|| OrreryError::plain("this host has no helper"))
    }
}

#[async_trait(?Send)]
impl HostFileSystem for SshHostFs {
    async fn read_file(&self, path: &str) -> Result<String> {
        self.files().read_file(path).await
    }
    async fn read_file_bytes(&self, path: &str, options: ReadBytesOptions) -> Result<Vec<u8>> {
        self.files().read_file_bytes(path, options).await
    }
    async fn write_file(&self, path: &str, content: &str) -> Result<()> {
        self.files().write_file(path, content).await
    }
    async fn write_file_bytes(&self, path: &str, source: WriteBytesSource) -> Result<()> {
        self.files().write_file_bytes(path, source).await
    }
    async fn exists(&self, path: &str) -> Result<bool> {
        self.files().exists(path).await
    }
    async fn exists_many(&self, paths: &[String]) -> Result<Vec<bool>> {
        self.files().exists_many(paths).await
    }
    async fn mkdirp(&self, path: &str) -> Result<()> {
        self.files().mkdirp(path).await
    }
    fn remote_owned(&self) -> Option<&dyn RemoteOwnedFs> {
        Some(self)
    }
    fn workspace(&self) -> Option<&dyn WorkspaceReads> {
        Some(self)
    }
}

/// A run's workspace files on this host (#2539): through the helper, and not at all where it cannot run.
#[async_trait(?Send)]
impl WorkspaceReads for SshHostFs {
    async fn copy(&self, request: &WorkspaceCopyRequest, pieces: &dyn WorkspacePieces) -> Result<WorkspaceCopy> {
        let copied = self.by_helper(async |helper| helper_workspace_copy(helper, request, pieces).await);
        Ok(copied
            .await?
            .unwrap_or_else(|| WorkspaceCopy::Unsupported { detail: no_way() }))
    }

    async fn look(&self, request: &WorkspaceLookRequest) -> Result<WorkspaceLook> {
        let looked = self.by_helper(async |helper| {
            let looked = helper_workspace_look(helper, request).await;
            looked.map_err(CopyFailure::Host)
        });
        Ok(looked
            .await?
            .unwrap_or_else(|| WorkspaceLook::Unsupported { detail: no_way() }))
    }

    async fn changes(
        &self,
        request: &WorkspaceChangesRequest,
        name: &dyn for<'n> Fn(Option<&'n str>),
    ) -> Result<WorkspaceChanges> {
        let start = |script: &str, args: &[&str]| {
            let args: Vec<String> = args.iter().map(|arg| shell_quote(arg)).collect();
            let command = format!("exec sh -c {} orrery {}", shell_quote(script), args.join(" "));
            self.connection.spawn_ssh(&command)
        };
        workspace_changes(request, name, &start).await
    }
}

/// Why nothing is served from a host where the helper cannot run.
fn no_way() -> String {
    "files of a workspace are read only from an SSH host that is Linux and has python3".to_owned()
}

impl SshHostFs {
    /// What the helper answers about a workspace, or `None` where it cannot run or cannot do this.
    async fn by_helper<T>(
        &self,
        ask: impl AsyncFnOnce(&OwnedHelper) -> std::result::Result<Option<T>, CopyFailure>,
    ) -> Result<Option<T>> {
        let Some(helper) = self.helper.as_ref().filter(|helper| !helper.unavailable()) else {
            return Ok(None);
        };
        match ask(helper).await {
            Ok(answer) => Ok(answer),
            Err(CopyFailure::Own(error)) => Err(error),
            Err(CopyFailure::Host(error)) => match error.downcast_ref() {
                Some(OwnedHelperError::Unavailable(_)) => Ok(None),
                // Without the path: where it leads on the host is not the caller's to learn.
                _ => {
                    let message = "the SSH host did not answer a read of the workspace";
                    Err(self.connection.failed(message.to_owned()).with_cause(error))
                }
            },
        }
    }
}

#[async_trait(?Send)]
impl RemoteOwnedFs for SshHostFs {
    async fn resolve(&self, path: &str, roots: &[String]) -> Result<Option<RemoteOwnedTarget>> {
        if let Some(helper) = &self.helper
            && !helper.unavailable()
        {
            match helper_resolve(helper, path, roots).await {
                Ok((target, binding)) => {
                    let inside = matches!(target, OwnedFsTarget::Inside { .. });
                    let bound = inside.then_some(binding);
                    return Ok(Some(RemoteOwnedTarget { target, bound }));
                }
                Err(error) => match error.downcast_ref() {
                    Some(OwnedHelperError::Unavailable(_)) => {}
                    _ => return Err(self.connection.transport_error("resolve", path, error)),
                },
            }
        }
        match &self.sftp {
            Some(sftp) => sftp.owned_target(path, roots).await,
            None => Ok(None),
        }
    }

    fn helper(&self) -> Option<&dyn RemoteBoundFs> {
        self.helper.is_some().then_some(self)
    }

    async fn read(&self, io: &str) -> Result<String> {
        match &self.sftp {
            Some(sftp) => sftp.owned_read(io).await,
            None => self.exec.read_file(io).await,
        }
    }

    async fn write(&self, io: &str, content: &str) -> Result<()> {
        match &self.sftp {
            Some(sftp) => sftp.owned_write(io, content).await,
            None => self.exec.write_file(io, content).await,
        }
    }
}

#[async_trait(?Send)]
impl RemoteBoundFs for SshHostFs {
    async fn still_bound(&self, path: &str, binding: &OwnedFsBinding) -> Result<bool> {
        let bound = helper_still_bound(&self.bound_helper()?, path, binding).await;
        bound.map_err(|error| self.bound_error("check", path, error))
    }

    async fn read_bound(&self, binding: &OwnedFsBinding, options: BoundReadOptions) -> Result<String> {
        let content = helper_read(&self.bound_helper()?, binding, options).await;
        content.map_err(|error| self.bound_error("read", &binding.io, error))
    }

    async fn write_bound(&self, binding: &OwnedFsBinding, content: &str) -> Result<()> {
        let written = finish({
            let (helper, binding, content) = (self.bound_helper()?, binding.clone(), content.to_owned());
            async move { helper_write(&helper, &binding, &content).await }
        });
        written
            .await
            .map_err(|error| self.bound_error("write", &binding.io, error))
    }
}

/// `/^[A-Za-z_][A-Za-z0-9_]*$/`: what a POSIX shell takes as a variable's name.
fn is_variable(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

const VALUE_MARKER: &str = "__orrery_secret_value__";
const MISSING_MARKER: &str = "__orrery_secret_missing__";
const READY: &str = "__orrery_ready__";
const FAILED_MARKER: &str = "__orrery_secret_failed__";
/// What the wrapper writes to the remote shell once every report checked out.
const GO: &str = "__orrery_go__";

/// The remote half of secret delivery (#336), in POSIX sh. Each source is read into a shell variable
/// (the `x` sentinel keeps trailing newlines, so exactly one is dropped, as a local host does); a
/// missing or empty one reports its index and exits. Then every withheld variable is removed, the
/// agent's own are exported, and each value is reported in base64. Leading newlines keep each marker
/// at the start of a line whatever a login profile printed.
///
/// The boundary is controlled and fails closed: tracing is switched off and the shell's stderr goes
/// to /dev/null while values are in variables, so no diagnostic (an `xtrace` a profile turned on, a
/// readonly variable's error) can carry a value or its encoding; every withholding and every export
/// is checked afterwards, and any that did not take reports a failure and exits before the agent
/// starts. Stderr is restored only for the agent itself.
pub fn secret_preamble(deliveries: &[SecretDelivery], withheld: &[String]) -> String {
    if deliveries.is_empty() && withheld.is_empty() {
        return String::new();
    }
    let mut parts: Vec<String> = Vec::new();
    let mut add = |part: &str| parts.push(part.to_owned());
    let failed = format!(r"{{ printf '\n{FAILED_MARKER}\n'; exit 96; }}");
    add("set +xv");
    add("exec 3>&2 2>/dev/null");
    if !deliveries.is_empty() {
        add("__orrery_nl='\n'");
        add(r"__orrery_cr=$(printf '\r')");
    }
    for (i, delivery) in deliveries.iter().enumerate() {
        let missing = format!(r"{{ printf '\n{MISSING_MARKER} {i}\n'; exit 97; }}");
        let (read, trim) = match &delivery.source {
            SecretSource::Env(SecretSourceEnv { name }) => (
                format!("printenv {name} && printf x"),
                r#"__orrery_v=${__orrery_v%"$__orrery_nl"}"#,
            ),
            SecretSource::File(SecretSourceFile { path }) => (
                format!("cat -- {} && printf x", shell_quote(path)),
                r#"case $__orrery_v in *"$__orrery_cr$__orrery_nl") __orrery_v=${__orrery_v%??};; *"$__orrery_nl") __orrery_v=${__orrery_v%?};; esac"#,
            ),
        };
        add(&format!("__orrery_v=$({read}) || {missing}"));
        add("__orrery_v=${__orrery_v%x}");
        add(trim);
        add(&format!(r#"[ -n "$__orrery_v" ] || {missing}"#));
        add(&format!("__orrery_s{i}=$__orrery_v"));
    }
    for name in withheld {
        add(&format!("unset {name}"));
        add(&format!(r#"[ -z "${{{name}+x}}" ] || {failed}"#));
    }
    for (i, delivery) in deliveries.iter().enumerate() {
        for name in &delivery.env {
            add(&format!(r#"export {name}="$__orrery_s{i}" || {failed}"#));
            add(&format!(r#"[ "${{{name}-}}" = "$__orrery_s{i}" ] || {failed}"#));
        }
        // An encoder that is missing or fails, whatever it printed, leaves nothing trustworthy to
        // report: stop rather than start an agent whose value the wrapper could not redact.
        // Encode, then normalize, as two steps: a pipeline's status is its last command's, so the
        // encoder's own failure is only seen when it is the last command.
        add(&format!(
            r#"__orrery_e=$(printf '%s' "$__orrery_s{i}" | base64) || {failed}"#
        ));
        add(&format!(
            r#"__orrery_e=$(printf '%s' "$__orrery_e" | tr -d '\n') || {failed}"#
        ));
        add(&format!(r#"[ -n "$__orrery_e" ] || {failed}"#));
        add(&format!(r#"printf '\n{VALUE_MARKER} {i} %s\n' "$__orrery_e""#));
    }
    if !deliveries.is_empty() {
        let copies: Vec<String> = (0..deliveries.len()).map(|i| format!("__orrery_s{i}")).collect();
        add(&format!(
            "unset __orrery_v __orrery_e __orrery_nl __orrery_cr {}",
            copies.join(" ")
        ));
        add(&format!(r"printf '\n{READY}\n'"));
        // The agent starts only once the wrapper has checked every report and says so.
        add("IFS= read -r __orrery_go || exit 95");
        add(&format!(r#"[ "$__orrery_go" = {GO} ] || exit 95"#));
        add("unset __orrery_go");
    }
    add("exec 2>&3 3>&-");
    parts.iter().map(|part| format!("{part}; ")).collect()
}

#[cfg(test)]
#[path = "ssh_host_tests.rs"]
mod tests;
