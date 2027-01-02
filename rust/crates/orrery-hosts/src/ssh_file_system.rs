//! The files of an SSH host, from packages/agents/src/hosts/ssh-host.ts: over one persistent SFTP
//! session, or by a short-lived `ssh` command for each call.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use async_trait::async_trait;
use futures_util::future::join_all;
use orrery_base::child_process::read_text;
use orrery_base::node_path::posix;
use orrery_base::{AbortSignal, LocalBoxFuture, OrreryError, Promise, Result, Signal, Timeout, finish, system_clock};
use orrery_contracts::agents::{
    BytePieces, ExecOptions, ExecResult, HostFileSystem, HostFileTooLarge, OwnedFsFailedWithoutEffect,
    OwnedFsNotDispatched, ReadBytesOptions, RemoteOwnedTarget, StderrTail, WriteBytesSource, is_host_file_missing,
    mark_host_file_missing, shell_quote,
};
use orrery_js::string;
use orrery_sys::fs::sync::to_text;

use crate::sftp::{
    MAX_READ_BYTES, REQUEST_TIMEOUT_MS, SSH_FX_NO_SUCH_FILE, SSH_FXF_CREAT, SSH_FXF_TRUNC, SSH_FXF_WRITE, SftpClient,
    SftpClientOptions, SftpError, read_all, read_exact, write_all,
};
use crate::ssh_file_bytes::shell_file_bytes;
use crate::ssh_host::Connection;
use crate::ssh_owned_fs::{sftp_owned_read, sftp_owned_target, sftp_owned_write};
use crate::ssh_write_bytes::shell_write_bytes;
use crate::until_aborted::until_aborted;

/// Whether a failed byte read is told as it is: the file is too large, or its caller stopped it.
fn passes(error: &OrreryError, options: &ReadBytesOptions) -> bool {
    error.downcast_ref::<HostFileTooLarge>().is_some() || options.signal.as_ref().is_some_and(AbortSignal::aborted)
}

/// A source's pieces, and the failure it ended with.
struct Noted {
    pieces: Box<dyn BytePieces>,
    failed: Rc<RefCell<Option<OrreryError>>>,
}

#[async_trait(?Send)]
impl BytePieces for Noted {
    async fn next(&mut self) -> Result<Option<Vec<u8>>> {
        let next = self.pieces.next().await;
        if let Err(error) = &next {
            self.failed.replace(Some(error.clone()));
        }
        next
    }
}

/// A command per call.
pub(crate) struct SshFileSystem(pub Rc<Connection>);

impl SshFileSystem {
    async fn exec(&self, command: String, stdin: Option<&str>) -> Result<ExecResult> {
        let options = ExecOptions {
            stdin: stdin.map(str::to_owned),
            ..ExecOptions::default()
        };
        self.0.exec(&command, options).await
    }

    fn succeeded(&self, op: &str, path: &str, result: ExecResult) -> Result<ExecResult> {
        if result.code == Some(0) {
            return Ok(result);
        }
        let message = format!("ssh {op} failed for {path}: {}", string::trim(&result.stderr));
        Err(self.0.failed_on(path, message))
    }
}

#[async_trait(?Send)]
impl HostFileSystem for SshFileSystem {
    async fn read_file(&self, path: &str) -> Result<String> {
        let read = self.exec(format!("cat {}", shell_quote(path)), None).await?;
        Ok(self.succeeded("read", path, read)?.stdout)
    }

    async fn read_file_bytes(&self, path: &str, options: ReadBytesOptions) -> Result<Vec<u8>> {
        // Without a byte it waits as long as SFTP waits for one answer.
        let idle_ms = self.0.options.request_timeout_ms.unwrap_or(REQUEST_TIMEOUT_MS);
        let read = shell_file_bytes(|script| self.0.spawn_ssh(script), path, &options, idle_ms);
        read.await.map_err(|error| {
            if passes(&error, &options) {
                error
            } else {
                self.0.transport_error("read", path, error)
            }
        })
    }

    async fn write_file(&self, path: &str, content: &str) -> Result<()> {
        let dir = shell_quote(posix::dirname(path));
        let command = format!("mkdir -p {dir} && cat > {}", shell_quote(path));
        let written = self.exec(command, Some(content)).await?;
        self.succeeded("write", path, written).map(drop)
    }

    async fn write_file_bytes(&self, path: &str, source: WriteBytesSource) -> Result<()> {
        let (host, path) = (self.0.clone(), path.to_owned());
        finish(async move {
            let idle_ms = host.options.request_timeout_ms.unwrap_or(REQUEST_TIMEOUT_MS);
            // What the source fails with is its own failure, not the host's.
            let own = Rc::new(RefCell::new(None));
            let signal = source.signal.clone();
            let pieces = Box::new(Noted {
                pieces: source.pieces,
                failed: own.clone(),
            });
            let source = WriteBytesSource { pieces, ..source };
            let written = shell_write_bytes(|script| host.spawn_ssh(script), &path, source, idle_ms).await;
            written.map_err(|error| match own.take() {
                Some(own) => own,
                None if signal.is_some_and(|signal| signal.aborted()) => error,
                None => host.transport_error("write", &path, error),
            })
        })
        .await
    }

    async fn exists(&self, path: &str) -> Result<bool> {
        let test = self.exec(format!("test -e {}", shell_quote(path)), None).await?;
        Ok(test.code == Some(0))
    }

    /// One ssh process for the whole set: the remote shell prints `1`/`0` per path, in order. A
    /// malformed reply (truncated output, a shell that failed to start) is reported as "nothing
    /// exists yet" rather than as a spurious hit, so a poller keeps waiting instead of concluding an
    /// artifact has landed.
    async fn exists_many(&self, paths: &[String]) -> Result<Vec<bool>> {
        if paths.is_empty() {
            return Ok(Vec::new());
        }
        let quoted: Vec<String> = paths.iter().map(|path| shell_quote(path)).collect();
        let script = format!(
            r#"for p in {}; do if test -e "$p"; then echo 1; else echo 0; fi; done"#,
            quoted.join(" ")
        );
        let answer = self.exec(script, None).await?;
        let lines = answer.stdout.split('\n').map(string::trim);
        let found: Vec<bool> = lines.filter(|line| !line.is_empty()).map(|line| line == "1").collect();
        if found.len() == paths.len() {
            Ok(found)
        } else {
            Ok(vec![false; paths.len()])
        }
    }

    async fn mkdirp(&self, path: &str) -> Result<()> {
        let made = self.exec(format!("mkdir -p {}", shell_quote(path)), None).await?;
        self.succeeded("mkdir", path, made).map(drop)
    }
}

type Opened = std::result::Result<SftpClient, SftpError>;

struct Session {
    /// `None` when ssh could not be started.
    client: Option<SftpClient>,
    ready: Promise<Opened>,
}

struct State {
    connection: Rc<Connection>,
    fallback: Rc<SshFileSystem>,
    session: RefCell<Option<Rc<Session>>>,
    unavailable_until: Cell<i64>,
    active: Cell<usize>,
    idle: RefCell<Option<Timeout>>,
}

/// `HostFileSystem` over one persistent SFTP session per host.
///
/// Errors keep the per-command path's shape: `AGENT_TRANSPORT` with `{ hostId, path }` and "ssh <op>
/// failed for <path>: <reason>", and `exists`/`exists_many` answer `false` rather than fail.
#[derive(Clone)]
pub(crate) struct SftpFileSystem(Rc<State>);

/// One operation under way. The idle time counts from the end of the last one.
struct Active<'a>(&'a SftpFileSystem);

impl Drop for Active<'_> {
    fn drop(&mut self) {
        let active = &self.0.0.active;
        active.set(active.get() - 1);
        if active.get() == 0 {
            self.0.arm_idle();
        }
    }
}

fn sftp_error(error: &OrreryError) -> Option<&SftpError> {
    error.downcast_ref()
}

impl SftpFileSystem {
    pub fn new(connection: Rc<Connection>, fallback: Rc<SshFileSystem>) -> Self {
        SftpFileSystem(Rc::new(State {
            connection,
            fallback,
            session: RefCell::default(),
            unavailable_until: Cell::new(0),
            active: Cell::new(0),
            idle: RefCell::default(),
        }))
    }

    /// Close the session. Calls in flight on it are cancelled with the typed error, not retried.
    pub fn close(&self) {
        let session = self.0.session.take();
        if let Some(client) = session.and_then(|session| session.client.clone()) {
            client.fail(SftpError::Closed);
        }
    }

    fn failed(&self, op: &str, path: &str) -> impl FnOnce(OrreryError) -> OrreryError {
        move |error| self.0.connection.transport_error(op, path, error)
    }

    /// What a failed read fails with. Only the server's own "no such file" status for it is marked as
    /// a missing file; a lost session, a failed ssh or any other status stays a transport error. The
    /// per-command fallback cannot tell a missing file from a failed `cat`, so it never marks one.
    fn read_error(&self, path: &str, error: OrreryError) -> OrreryError {
        let missing = sftp_error(&error).is_some_and(SftpError::is_missing);
        let error = self.failed("read", path)(error);
        if missing { mark_host_file_missing(error) } else { error }
    }

    // Orrery's own `fs/*` I/O, path-checked on the host over SFTP (#1032, `ssh_owned_fs`).

    pub async fn owned_target(&self, path: &str, roots: &[String]) -> Result<Option<RemoteOwnedTarget>> {
        let resolved = self.run(
            async |c| {
                let target = sftp_owned_target(c, path, roots).await?;
                Ok(Some(RemoteOwnedTarget { target, bound: None }))
            },
            async |_| Ok(None),
            true,
        );
        resolved.await.map_err(self.failed("resolve", path))
    }

    pub async fn owned_read(&self, io: &str) -> Result<String> {
        let max = self.0.connection.options.max_read_bytes;
        let read = self.run(
            async |c| sftp_owned_read(c, io, max).await,
            async |fallback| fallback.read_file(io).await,
            true,
        );
        read.await.map_err(|error| {
            if error.downcast_ref::<OwnedFsNotDispatched>().is_some() || is_host_file_missing(&error) {
                error
            } else {
                self.failed("read", io)(error)
            }
        })
    }

    pub async fn owned_write(&self, io: &str, content: &str) -> Result<()> {
        let (fs, io, content) = (self.clone(), io.to_owned(), content.to_owned());
        finish(async move {
            // Never retried on a new session: a write that was under way when one dropped may have
            // changed the file, and is not run again as if it had not.
            let written = fs.run(
                async |c| sftp_owned_write(c, &io, &content).await,
                async |fallback| fallback.write_file(&io, &content).await,
                false,
            );
            written.await.map_err(|error| {
                let nothing_changed = error.downcast_ref::<OwnedFsNotDispatched>().is_some()
                    || error.downcast_ref::<OwnedFsFailedWithoutEffect>().is_some();
                if nothing_changed {
                    error
                } else {
                    fs.failed("write", &io)(error)
                }
            })
        })
        .await
    }

    /// Run `op` on the session. A remote that refuses the SFTP subsystem sends this call (and the
    /// next ones, for `retry_ms`) down the per-command path; any other failure to start the session
    /// is this call's error. A session that drops under `op` is re-established once and `op`
    /// retried; a second loss is the error the caller turns into `AGENT_TRANSPORT`.
    ///
    /// Only a lost session (`is_connection`: the channel closed, a request passed its deadline, a
    /// malformed reply) is retried; a status from the server (no such file, permission denied, disk
    /// full) is final. A lost session leaves the op's outcome ambiguous - a write may have landed in
    /// part - so every op here is one that is safe to repeat from the start: reads, stats, mkdir -p,
    /// and whole-file writes that reopen with TRUNC and rewrite from offset 0. If the retry is lost
    /// too, the caller gets `AGENT_TRANSPORT` and a written file's content is unspecified, as it is
    /// when `cat > file` dies mid-stream on the per-command path.
    async fn run<T>(
        &self,
        op: impl AsyncFn(&SftpClient) -> Result<T>,
        fallback: impl AsyncFnOnce(&SshFileSystem) -> Result<T>,
        retry: bool,
    ) -> Result<T> {
        let state = &self.0;
        if system_clock().now() < state.unavailable_until.get() {
            return fallback(&state.fallback).await;
        }
        state.active.set(state.active.get() + 1);
        state.idle.take();
        let _active = Active(self);
        let client = match self.client().await {
            Ok(client) => client,
            // Only a positive "no sftp subsystem here" falls back. A timeout, a refused or failed
            // ssh, or a handshake that does not validate is a transport failure, reported as one.
            Err(SftpError::Unavailable(_)) => {
                let until = system_clock().now() + state.connection.options.retry_ms;
                state.unavailable_until.set(until);
                return fallback(&state.fallback).await;
            }
            Err(error) => return Err(error.into()),
        };
        match op(&client).await {
            Err(error) if retry && sftp_error(&error).is_some_and(|e| e.is_connection() && *e != SftpError::Closed) => {
                op(&self.client().await?).await
            }
            done => done,
        }
    }

    fn arm_idle(&self) {
        if self.0.session.borrow().is_none() {
            return;
        }
        let fs = self.clone();
        let idle = Timeout::new(self.0.connection.options.idle_ms, move || {
            if fs.0.active.get() == 0 {
                fs.close();
            }
        });
        *self.0.idle.borrow_mut() = Some(idle);
    }

    /// The live session, or a new one.
    fn client(&self) -> Promise<Opened> {
        if let Some(session) = &*self.0.session.borrow()
            && !session.client.as_ref().is_some_and(SftpClient::is_closed)
        {
            return session.ready.clone();
        }
        let (client, opened) = match self.connect() {
            Ok((client, opened)) => (Some(client), opened),
            Err(error) => (None, Promise::resolved(Err(error))),
        };
        let ready = opened.clone();
        let session = Rc::new(Session { client, ready });
        *self.0.session.borrow_mut() = Some(session.clone());
        let fs = self.clone();
        Promise::spawn(async move {
            let opened = opened.await;
            let current =
                fs.0.session
                    .borrow()
                    .as_ref()
                    .is_some_and(|own| Rc::ptr_eq(own, &session));
            if opened.is_err() && current {
                fs.0.session.take();
            }
            opened
        })
    }

    /// Start ssh, and the handshake.
    fn connect(&self) -> std::result::Result<(SftpClient, Promise<Opened>), SftpError> {
        let connection = &self.0.connection;
        let id = &connection.ssh.id;
        let child = connection
            .open_sftp()
            .map_err(|error| SftpError::Lost(format!("cannot start ssh for host '{id}': {error}")))?;
        let tail = Rc::new(RefCell::new(StderrTail::new(10)));
        let stderr_ended = read_text(child.take_stderr(), {
            let tail = tail.clone();
            move |text| tail.borrow_mut().push(text)
        });
        let (Some(stdout), Some(stdin)) = (child.take_stdout(), child.take_stdin()) else {
            return Err(SftpError::Lost(format!("ssh for host '{id}' has no input or output")));
        };
        let request_timeout_ms = connection.options.request_timeout_ms;
        let client = SftpClient::new(stdout, stdin, SftpClientOptions { request_timeout_ms });
        let lost = {
            let tail = tail.clone();
            move |what: String| match tail.borrow().text() {
                diag if diag.is_empty() => what,
                diag => format!("{what}: {diag}"),
            }
        };
        let handshaken = Rc::new(Cell::new(false));
        orrery_base::spawn({
            let (client, child, lost, handshaken) = (client.clone(), child.clone(), lost.clone(), handshaken.clone());
            async move {
                // The end of its output, not only its exit: by then stderr has been read, so the
                // reason makes it into the error.
                let exit = child.exited().await;
                stderr_ended.await;
                client.input_ended().await;
                let message = lost(format!("sftp session ended ({})", exit.describe()));
                // OpenSSH's own words when the server has no (or refuses the) sftp subsystem.
                let refused = tail.borrow().text().to_lowercase().contains("subsystem request failed");
                client.fail(if refused && !handshaken.get() {
                    SftpError::Unavailable(message)
                } else {
                    SftpError::Lost(message)
                });
            }
        });
        let closed = client.closed();
        orrery_base::spawn(async move {
            closed.await;
            child.kill(Signal::TERM);
        });
        // ssh's own connect timeout, then one request deadline (at most 5 s) for VERSION.
        let connect_ms = u64::try_from(connection.ssh.connect_timeout_ms).unwrap_or(0);
        let handshake_ms = connect_ms + request_timeout_ms.unwrap_or(5_000).min(5_000);
        let timer = Timeout::new(handshake_ms, {
            let client = client.clone();
            move || {
                let message = lost(format!("sftp handshake timed out after {handshake_ms} ms"));
                client.fail(SftpError::Lost(message));
            }
        });
        let version = client.init();
        let opened = client.clone();
        let ready = Promise::spawn(async move {
            let version = version.await;
            drop(timer);
            version?;
            handshaken.set(true);
            Ok(opened)
        });
        Ok((client, ready))
    }
}

/// `mkdir -p`: try the leaf first (one round trip when only it is missing), then recurse upward.
fn mkdirp_with<'a>(c: &'a SftpClient, path: &'a str) -> LocalBoxFuture<'a, std::result::Result<(), SftpError>> {
    Box::pin(async move {
        match c.mkdir(path).await {
            Err(error) if error.is_connection() => return Err(error),
            Err(_) => {}
            made => return made,
        }
        match c.stat(path).await {
            Ok(attrs) if attrs.is_directory() => return Ok(()),
            Ok(_) => {
                let message = format!("{path} exists and is not a directory");
                return Err(SftpError::status(SSH_FX_NO_SUCH_FILE, message));
            }
            Err(error) if error.is_connection() => return Err(error),
            Err(_) => {}
        }
        let parent = posix::dirname(path);
        if parent == path {
            return Err(SftpError::status(SSH_FX_NO_SUCH_FILE, format!("cannot create {path}")));
        }
        mkdirp_with(c, parent).await?;
        match c.mkdir(path).await {
            Err(error) if !error.is_connection() => {
                let there = c.stat(path).await.is_ok_and(|attrs| attrs.is_directory());
                if there { Ok(()) } else { Err(error) }
            }
            made => made,
        }
    })
}

/// Write the whole of a file, making its directory when it is not there.
async fn write_whole(c: &SftpClient, path: &str, data: &[u8]) -> std::result::Result<(), SftpError> {
    const FLAGS: u32 = SSH_FXF_WRITE | SSH_FXF_CREAT | SSH_FXF_TRUNC;
    // Open first: the parent usually exists, so the common case is one round trip.
    let handle = match c.open(path, FLAGS).await {
        Err(error) if error.is_missing() => {
            mkdirp_with(c, posix::dirname(path)).await?;
            c.open(path, FLAGS).await?
        }
        opened => opened?,
    };
    if let Err(error) = write_all(c, &handle, data).await {
        c.close_later(&handle);
        return Err(error);
    }
    // Awaited: a server may only report a failed flush (a full disk) on close.
    c.close(&handle).await
}

#[async_trait(?Send)]
impl HostFileSystem for SftpFileSystem {
    async fn read_file(&self, path: &str) -> Result<String> {
        let max = self.0.connection.options.max_read_bytes;
        let read = self.run(
            async |c| Ok(to_text(read_all(c, path, max).await?)),
            async |fallback| fallback.read_file(path).await,
            true,
        );
        read.await.map_err(|error| self.read_error(path, error))
    }

    async fn read_file_bytes(&self, path: &str, options: ReadBytesOptions) -> Result<Vec<u8>> {
        // `max_read_bytes` caps every read over SFTP, so it still holds here when it is the smaller one.
        let own_max = self.0.connection.options.max_read_bytes.unwrap_or(MAX_READ_BYTES);
        let max_bytes = options.max_bytes.min(own_max);
        // A request the server never answers is given up on by the client's own timeout. A read whose
        // caller has gone runs on to its next piece, so that its handle is closed.
        let read = until_aborted(options.signal.as_ref(), async || {
            let (fs, path, options) = (self.clone(), path.to_owned(), options.clone());
            finish(async move {
                fs.run(
                    async |c| Ok(read_exact(c, &path, max_bytes, options.signal.as_ref()).await?),
                    async |fallback| fallback.read_file_bytes(&path, options.clone()).await,
                    true,
                )
                .await
            })
            .await
        });
        read.await.map_err(|error| {
            if passes(&error, &options) {
                return error;
            }
            match sftp_error(&error) {
                Some(&SftpError::ReadLimit { size, .. }) => HostFileTooLarge { max_bytes, size }.into(),
                _ => self.read_error(path, error),
            }
        })
    }

    async fn write_file(&self, path: &str, content: &str) -> Result<()> {
        let (fs, path, content) = (self.clone(), path.to_owned(), content.to_owned());
        finish(async move {
            let data = string::to_utf8(&content);
            let written = fs.run(
                async |c| Ok(write_whole(c, &path, data.as_bytes()).await?),
                async |fallback| fallback.write_file(&path, &content).await,
                true,
            );
            written.await.map_err(fs.failed("write", &path))
        })
        .await
    }

    /// Through a command, also where there is SFTP: its rename does not replace a file on every server.
    async fn write_file_bytes(&self, path: &str, source: WriteBytesSource) -> Result<()> {
        self.0.fallback.write_file_bytes(path, source).await
    }

    async fn exists(&self, path: &str) -> Result<bool> {
        Ok(self.exists_many(&[path.to_owned()]).await? == [true])
    }

    /// Every stat in flight at once on the one session; a lost session answers "nothing exists yet".
    async fn exists_many(&self, paths: &[String]) -> Result<Vec<bool>> {
        if paths.is_empty() {
            return Ok(Vec::new());
        }
        let found = self.run(
            async |c| {
                let stats: Vec<_> = paths.iter().map(|path| c.stat(path)).collect();
                let there = join_all(stats).await.into_iter().map(|stat| match stat {
                    Err(error) if error.is_connection() => Err(error.into()),
                    stat => Ok(stat.is_ok()),
                });
                there.collect()
            },
            async |fallback| match paths {
                [path] => Ok(vec![fallback.exists(path).await?]),
                _ => fallback.exists_many(paths).await,
            },
            true,
        );
        Ok(found.await.unwrap_or_else(|_: OrreryError| vec![false; paths.len()]))
    }

    async fn mkdirp(&self, path: &str) -> Result<()> {
        let (fs, path) = (self.clone(), path.to_owned());
        finish(async move {
            let made = fs.run(
                async |c| Ok(mkdirp_with(c, &path).await?),
                async |fallback| fallback.mkdirp(&path).await,
                true,
            );
            made.await.map_err(fs.failed("mkdir", &path))
        })
        .await
    }
}
