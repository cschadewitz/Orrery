//! The app-owned ssh connection to a profile's daemon.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use async_trait::async_trait;
use futures_util::future::join_all;
use orrery_base::{
    ChildProcess, LocalBoxFuture, OrreryError, Promise, Result, SpawnError, SpawnOptions, Stdio, Timeout, finish,
    node_path, spawn,
};
use orrery_js::buffer;
use orrery_js::regexp;
use orrery_js::string;
use orrery_sys::crypto::random_bytes;
use orrery_sys::fs::{RmOptions, WriteOptions, sync as fs};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite};

use super::hops::{
    HopSpec, TunnelHops, command_args, ephemeral_loopback_port, hop_args, is_destination, tunnel_hops, user_of,
};
use super::login::{Login, Outcome, is_session, read_lines, stop, until_drained};
use super::pins::{PinState, identity, key_identity_of, mark_pin_enrolled, pin_state, pinned};
use super::refusal::{TunnelRefusal, TunnelRefusalCode};
use super::server_command::RemoteResult;
use super::stream::{Stream, TunnelStream};
use crate::generated::remote_access::{ConnectionProfile, TAILSCALE_LOGIN_ORIGINS};

/// The most a remote command may print: Orrery's CLI prints one small JSON record.
const REMOTE_OUTPUT_LIMIT: usize = 64 * 1024;

/// What ssh's standard input is. A `-W` stream carries the connection on it, and a command reads its
/// input from it, so both get a pipe that Orrery writes and closes: a command must never inherit
/// "nothing" instead, which on Windows is an input that never ends (#881). A forwarding ssh (`-N`)
/// reads nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SshStdin {
    Pipe,
    Ignore,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TunnelState {
    Starting,
    Open,
    Reconnecting { attempt: u32, refusal: TunnelRefusalCode },
    Failed { refusal: TunnelRefusalCode },
    Closed,
}

/// Starts ssh with these arguments.
pub type SpawnSsh = Rc<dyn Fn(&str, &[String], SshStdin) -> std::result::Result<ChildProcess, SpawnError>>;

/// Finds the host to dial now, or refuses with a `tailnet-*` refusal.
pub type ResolveHost = Rc<dyn Fn() -> LocalBoxFuture<'static, std::result::Result<String, TunnelRefusal>>>;

/// How long to wait before an ssh that ended is started again: `initial_ms`, doubling to `max_ms`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Backoff {
    pub initial_ms: u64,
    pub max_ms: u64,
}

#[derive(Clone)]
pub struct SshTunnelOptions {
    pub profile: ConnectionProfile,
    /// The per-profile pin file for the daemon's server. Missing: the first connect pins
    /// (accept-new). A jump host has its own beside it, `<file>.jump`.
    pub known_hosts_file: String,
    /// Never trust a key on first use: every hop must already be pinned, or the tunnel refuses
    /// `host-key-missing` before that hop's ssh starts.
    pub pinned_only: bool,
    /// The keys ([`tunnel_key_identity`](super::tunnel_key_identity)) the tunnel must be sealed with.
    /// Pins that vouch for any other keys refuse `host-key-changed` before a stream or command is
    /// carried.
    pub expect_keys: Option<String>,
    /// Records that a pin file was enrolled. `None` is [`mark_pin_enrolled`].
    pub mark_enrolled: Option<Rc<dyn Fn(&str) -> Result<()>>>,
    /// For a profile bound to a tailnet node (#1226): the host to dial now, looked up from the
    /// node's stable ID. A tailnet profile without it refuses `tailnet-unavailable`.
    pub resolve_host: Option<ResolveHost>,
    /// The control planes whose approval pages are recognized, as https origins (Tailscale SSH check
    /// mode, #1228). A banner naming any other origin is the server's untrusted text, never an
    /// approval link.
    pub approval_origins: Vec<String>,
    /// How long each ssh may take to authenticate and bind.
    pub ready_timeout_ms: u64,
    /// Restart backoff after the tunnel was open.
    pub backoff: Backoff,
    /// Test seam. The default runs `ssh` from PATH.
    pub spawn: SpawnSsh,
}

impl SshTunnelOptions {
    pub fn new(profile: ConnectionProfile, known_hosts_file: impl Into<String>) -> Self {
        SshTunnelOptions {
            profile,
            known_hosts_file: known_hosts_file.into(),
            pinned_only: false,
            expect_keys: None,
            mark_enrolled: None,
            resolve_host: None,
            approval_origins: TAILSCALE_LOGIN_ORIGINS
                .iter()
                .map(|&origin| origin.to_owned())
                .collect(),
            ready_timeout_ms: 30_000,
            backoff: Backoff {
                initial_ms: 1_000,
                max_ms: 30_000,
            },
            spawn: Rc::new(spawn_ssh),
        }
    }
}

fn spawn_ssh(file: &str, args: &[String], stdin: SshStdin) -> std::result::Result<ChildProcess, SpawnError> {
    let options = SpawnOptions {
        stdin: match stdin {
            SshStdin::Pipe => Stdio::Pipe,
            SshStdin::Ignore => Stdio::Ignore,
        },
        windows_hide: true,
        ..SpawnOptions::default()
    };
    ChildProcess::spawn(file, args, &options)
}

/// A connection some tunnel carries.
pub trait Connection: AsyncRead + AsyncWrite + Unpin {}

impl<T: AsyncRead + AsyncWrite + Unpin> Connection for T {}

/// What this daemon uses of a tunnel to another one: [`SshTunnel`], or a test's stand-in. Its errors
/// hold the [`TunnelRefusal`] when the tunnel refused.
#[async_trait(?Send)]
pub trait RemoteTunnel {
    fn state(&self) -> TunnelState;
    /// The keys ([`tunnel_key_identity`](super::tunnel_key_identity)) every stream and command of this
    /// tunnel is verified against, once its hops are pinned. `None` until then.
    fn pinned_keys(&self) -> Option<String>;
    /// Establish the tunnel once, without retries.
    async fn open(&self) -> Result<()>;
    /// A new connection to the daemon.
    fn connect(&self) -> Result<Box<dyn Connection>>;
    /// Run a command on the server of the open tunnel, with an empty standard input.
    async fn exec(&self, command: &[String], timeout_ms: u64) -> Result<RemoteResult>;
    async fn close(&self);
}

/// One app-owned ssh connection to a profile's daemon.
///
/// **Credential-bearing traffic never crosses an unauthenticated hop.** Each connection to the daemon
/// is its own `ssh -W 127.0.0.1:<daemon port>` process: ssh authenticates the server against its pin
/// and the person's key, then carries that connection's bytes over its own stdio.
/// [`connect`](Self::connect) returns that stream, so a client that sends through it is bound to the
/// exact authenticated channel, and the bytes go nowhere if ssh fails first. When the stream's ssh
/// ends, so does the connection; nothing is redialled under it. No local port forward to the daemon
/// exists that another local process could take over while ssh is down.
///
/// Behind a jump host, a persistent app-owned ssh forwards a private loopback port to the server's
/// sshd (with its own pin), restarted with backoff while the tunnel lives. Each daemon stream connects
/// through that port and authenticates the *server* end to end, so a process that took the private
/// port could not impersonate it; a jump loss still ends every stream at once.
///
/// [`open`](Self::open) establishes it once. A stream that cannot authenticate afterwards turns the
/// state to `Reconnecting` (or `Failed` for what only the person can fix: changed or missing host key,
/// failed auth, no ssh), and the next successful stream turns it back to `Open`.
#[derive(Clone)]
pub struct SshTunnel(Rc<Inner>);

struct Inner {
    options: SshTunnelOptions,
    hops: RefCell<Option<TunnelHops>>,
    jump: RefCell<Option<Rc<Jump>>>,
    streams: RefCell<Vec<Rc<Stream>>>,
    /// Commands running on the server, stopped with the tunnel.
    commands: RefCell<Vec<ChildProcess>>,
    opened: Cell<bool>,
    closed: Cell<bool>,
    restart: RefCell<Option<Timeout>>,
    attempt: Cell<u32>,
    state: Cell<TunnelState>,
    /// The keys of the pins this tunnel sealed.
    sealed_keys: RefCell<Option<String>>,
    /// This tunnel's private copies of its pins, removed when it closes.
    session_pins: RefCell<Vec<String>>,
}

/// The jump host's ssh, one start of it: whether it is bound and still alive.
#[derive(Default)]
struct Jump {
    child: RefCell<Option<ChildProcess>>,
    ready: Cell<bool>,
    lost: Cell<bool>,
}

impl Jump {
    fn is_up(&self) -> bool {
        let running = || self.child.borrow().as_ref().is_some_and(ChildProcess::is_running);
        self.ready.get() && !self.lost.get() && running()
    }
}

fn spawn_refusal(error: &SpawnError) -> TunnelRefusalCode {
    if error.not_found() {
        TunnelRefusalCode::SshMissing
    } else {
        TunnelRefusalCode::SshFailed
    }
}

/// Whether ssh, started with these arguments, trusts only a key that is already pinned.
fn strict(args: &[String]) -> bool {
    args.iter().any(|arg| arg == "StrictHostKeyChecking=yes")
}

impl SshTunnel {
    pub fn new(options: SshTunnelOptions) -> Self {
        SshTunnel(Rc::new(Inner {
            options,
            hops: RefCell::new(None),
            jump: RefCell::new(None),
            streams: RefCell::new(Vec::new()),
            commands: RefCell::new(Vec::new()),
            opened: Cell::new(false),
            closed: Cell::new(false),
            restart: RefCell::new(None),
            attempt: Cell::new(0),
            state: Cell::new(TunnelState::Starting),
            sealed_keys: RefCell::new(None),
            session_pins: RefCell::new(Vec::new()),
        }))
    }
}

#[async_trait(?Send)]
impl RemoteTunnel for SshTunnel {
    fn state(&self) -> TunnelState {
        self.0.state.get()
    }

    /// The tunnel seals its pins once its hops are pinned: it copies them into files of its own and
    /// checks every later ssh against those copies, so a pin file changed while the tunnel lives
    /// changes nothing it carries.
    fn pinned_keys(&self) -> Option<String> {
        self.0.sealed_keys.borrow().clone()
    }

    async fn open(&self) -> Result<()> {
        let inner = self.0.clone();
        if inner.closed.get() {
            return Err(TunnelRefusal(TunnelRefusalCode::Closed).into());
        }
        if inner.opened.replace(true) {
            return Err(OrreryError::plain("Tunnel already open"));
        }
        Ok(finish(async move { inner.open().await }).await?)
    }

    /// Throws a [`TunnelRefusal`] when the tunnel is closed, failed, or its jump host is down.
    fn connect(&self) -> Result<Box<dyn Connection>> {
        Ok(Box::new(self.0.connect()?))
    }

    /// Orrery's own CLI there, for credential setup (#875). A command administers the server's
    /// credentials, so it only ever runs on a server, and behind a jump host, whose pins this tunnel
    /// sealed. The command's words must mean the same to every shell. ssh's own failures are a
    /// [`TunnelRefusal`]; a command that ran gives its exit code, standard output, and the server's
    /// error lines.
    async fn exec(&self, command: &[String], timeout_ms: u64) -> Result<RemoteResult> {
        let running = self.0.exec(command, timeout_ms)?;
        Ok(running.await?)
    }

    async fn close(&self) {
        let inner = self.0.clone();
        finish(async move { inner.close().await }).await;
    }
}

impl Inner {
    async fn open(self: Rc<Self>) -> Outcome<()> {
        self.state.set(TunnelState::Starting);
        match self.establish().await {
            Ok(()) => {
                self.attempt.set(0);
                self.state.set(TunnelState::Open);
                Ok(())
            }
            Err(refusal) => {
                self.shutdown().await;
                self.state.set(TunnelState::Failed { refusal: refusal.0 });
                Err(refusal)
            }
        }
    }

    async fn establish(self: &Rc<Self>) -> Outcome<()> {
        self.prepare().await?;
        self.probe().await?;
        // Closed since the probe ended: `shutdown` is over, and nobody would remove what is sealed now.
        if self.closed.get() {
            return Err(TunnelRefusalCode::Closed.into());
        }
        // Pinned on first use by the probe: sealed now, before anything is carried.
        if self.pins_complete() {
            self.seal()?;
        }
        Ok(())
    }

    async fn close(self: Rc<Self>) {
        if self.closed.replace(true) && self.jump.borrow().is_none() && self.streams.borrow().is_empty() {
            return;
        }
        self.shutdown().await;
        self.state.set(TunnelState::Closed);
    }

    /// Work out the hops and start the jump host, if any: what every stream and command needs.
    async fn prepare(self: &Rc<Self>) -> Outcome<()> {
        let options = &self.options;
        let profile = self.dial_profile().await?;
        if self.closed.get() {
            return Err(TunnelRefusalCode::Closed.into());
        }
        let failed = |_| TunnelRefusal(TunnelRefusalCode::SshFailed);
        fs::mkdir_all(node_path::dirname(&options.known_hosts_file)).map_err(|_| TunnelRefusalCode::SshFailed)?;
        let jump_port = match profile.jump {
            Some(_) => ephemeral_loopback_port().map_err(failed)?,
            None => 0,
        };
        let hops = tunnel_hops(&profile, &options.known_hosts_file, jump_port);
        self.hops.replace(Some(hops));
        // Already pinned: sealed before any ssh starts, so even the first one checks the copies.
        if self.pins_complete() {
            self.seal()?;
        } else if options.expect_keys.is_some() || options.pinned_only {
            return Err(TunnelRefusalCode::HostKeyMissing.into());
        }
        if self.jump_hop().is_some() {
            self.launch_jump().await?;
        }
        Ok(())
    }

    /// The profile as ssh dials it: unchanged, or for a tailnet profile, with the host replaced by the
    /// node's current address. The pin is recorded under the profile's alias, so it is checked the
    /// same whichever address is dialled.
    async fn dial_profile(&self) -> Outcome<ConnectionProfile> {
        let profile = &self.options.profile;
        if profile.tailnet.is_none() {
            return Ok(profile.clone());
        }
        let unavailable = TunnelRefusal(TunnelRefusalCode::TailnetUnavailable);
        let (None, Some(resolve)) = (&profile.jump, &self.options.resolve_host) else {
            return Err(unavailable);
        };
        let host = resolve().await?;
        let destination = match user_of(&profile.destination) {
            Some(user) if !user.is_empty() => format!("{user}@{host}"),
            _ => host,
        };
        if !is_destination(&destination) {
            return Err(unavailable);
        }
        Ok(ConnectionProfile {
            destination,
            ..profile.clone()
        })
    }

    fn daemon_hop(&self) -> Option<HopSpec> {
        self.hops.borrow().as_ref().map(|hops| hops.daemon.clone())
    }

    fn jump_hop(&self) -> Option<HopSpec> {
        self.hops.borrow().as_ref().and_then(|hops| hops.jump.clone())
    }

    fn pins_complete(&self) -> bool {
        let hops = self.hops.borrow();
        hops.as_ref().is_some_and(|hops| {
            let mut all = [Some(&hops.daemon), hops.jump.as_ref()].into_iter().flatten();
            all.all(|hop| pinned(&hop.known_hosts_file))
        })
    }

    /// Copy the pins into this tunnel's own files and point every hop at them. Each pin is read once,
    /// and the keys reported are the keys of exactly what was copied.
    fn seal(&self) -> Outcome<()> {
        if self.sealed_keys.borrow().is_some() {
            return Ok(());
        }
        let missing = TunnelRefusal(TunnelRefusalCode::HostKeyMissing);
        let copy = |hop: &HopSpec| -> Outcome<(HopSpec, String)> {
            let text = fs::read_text(&hop.known_hosts_file).map_err(|_| missing)?;
            let session = format!(
                "{}.session-{}",
                hop.known_hosts_file,
                buffer::to_hex(&random_bytes::<8>())
            );
            fs::write_file_with(&session, &text, WriteOptions::new_file(0o600))
                .map_err(|_| TunnelRefusalCode::PinWriteFailed)?;
            self.session_pins.borrow_mut().push(session.clone());
            let sealed = HopSpec {
                known_hosts_file: session,
                ..hop.clone()
            };
            Ok((sealed, key_identity_of(&text).ok_or(missing)?))
        };
        let hops = self.hops.borrow().clone().ok_or(missing)?;
        let (daemon, daemon_keys) = copy(&hops.daemon)?;
        let (jump, jump_keys) = hops.jump.as_ref().map(copy).transpose()?.unzip();
        let keys = identity(Some(&daemon_keys), jump_keys.as_deref());
        if self
            .options
            .expect_keys
            .as_ref()
            .is_some_and(|expected| *expected != keys)
        {
            return Err(TunnelRefusalCode::HostKeyChanged.into());
        }
        self.hops.replace(Some(TunnelHops { jump, daemon }));
        self.sealed_keys.replace(Some(keys));
        Ok(())
    }

    async fn shutdown(&self) {
        self.closed.set(true);
        self.restart.take();
        let streams = self.streams.take();
        for stream in &streams {
            stream.destroy(None);
        }
        let jump = self.jump.take();
        if let Some(jump) = &jump {
            jump.lost.set(true);
        }
        let mut children: Vec<ChildProcess> = streams.iter().map(|stream| stream.child().clone()).collect();
        children.extend(self.commands.take());
        children.extend(jump.and_then(|jump| jump.child.borrow().clone()));
        join_all(children.into_iter().map(stop)).await;
        for file in self.session_pins.take() {
            let _ = fs::rm(file, RmOptions::force());
        }
    }

    /// Record a pin's enrollment before anything uses the connection.
    fn enroll(&self, known_hosts_file: &str) -> Outcome<()> {
        // A sealed tunnel checks its own copies, which are pinned by construction.
        if self.sealed_keys.borrow().is_some() {
            return Ok(());
        }
        let marked = match &self.options.mark_enrolled {
            Some(mark) => mark(known_hosts_file),
            None => mark_pin_enrolled(known_hosts_file).map_err(OrreryError::from),
        };
        marked.map_err(|_| TunnelRefusalCode::PinWriteFailed.into())
    }

    fn jump_up(&self) -> bool {
        let behind_jump = self.hops.borrow().as_ref().is_some_and(|hops| hops.jump.is_some());
        !behind_jump || self.jump.borrow().as_ref().is_some_and(|jump| jump.is_up())
    }

    fn start<T: Clone + 'static>(
        &self,
        args: &[String],
        stdin: SshStdin,
        timeout_ms: u64,
    ) -> std::result::Result<Rc<Login<T>>, TunnelRefusalCode> {
        let child = (self.options.spawn)("ssh", args, stdin).map_err(|error| spawn_refusal(&error))?;
        Ok(Login::new(child, timeout_ms, self.options.approval_origins.clone()))
    }

    // Streams

    /// The first stream: authenticates (and on first use pins) the server, then ends.
    async fn probe(self: &Rc<Self>) -> Outcome<()> {
        let stream = self.spawn_stream()?;
        let child = stream.child().clone();
        // EOF at once: ssh opens the channel, the daemon sees an empty connection, and ssh exits.
        drop(child.take_stdin());
        stream.login.outcome().await.inspect_err(|_| stream.destroy(None))?;
        spawn(async move {
            let linger = Timeout::new(10_000, move || stream.destroy(None));
            child.exited().await;
            drop(linger);
        });
        Ok(())
    }

    fn connect(self: &Rc<Self>) -> Outcome<TunnelStream> {
        self.usable()?;
        self.spawn_stream()?.connection()
    }

    /// Refuses when the tunnel is closed, failed, or its jump host is down.
    fn usable(&self) -> Outcome<()> {
        if self.closed.get() || self.hops.borrow().is_none() {
            return Err(TunnelRefusalCode::Closed.into());
        }
        if let TunnelState::Failed { refusal } = self.state.get() {
            return Err(refusal.into());
        }
        if !self.jump_up() {
            return Err(TunnelRefusalCode::Unreachable.into());
        }
        Ok(())
    }

    /// Start one `ssh -W` to the daemon. Refuses `host-key-missing` without starting it.
    fn spawn_stream(self: &Rc<Self>) -> Outcome<Rc<Stream>> {
        let hop = self.daemon_hop().ok_or(TunnelRefusalCode::Closed)?;
        if pin_state(&hop.known_hosts_file) == PinState::Broken {
            return Err(TunnelRefusalCode::HostKeyMissing.into());
        }
        let args = hop_args(&hop).map_err(|_| TunnelRefusalCode::SshMissing)?;
        let login = self
            .start(&args, SshStdin::Pipe, self.options.ready_timeout_ms)
            .inspect_err(|refusal| self.stream_failed(*refusal))?;
        let stream = Rc::new(Stream::new(login));
        self.streams.borrow_mut().push(stream.clone());
        spawn(self.clone().follow_stream(stream.clone(), hop.known_hosts_file));
        Ok(stream)
    }

    async fn follow_stream(self: Rc<Self>, stream: Rc<Stream>, known_hosts_file: String) {
        let login = &stream.login;
        let reading = read_lines(&login.child, |line| {
            self.stream_line(&stream, &known_hosts_file, line);
        });
        let forget = || self.streams.borrow_mut().retain(|other| !Rc::ptr_eq(other, &stream));
        until_drained(&login.child, reading, forget).await;
        if stream.authenticated.get() || stream.refused.get() {
            return;
        }
        let refusal = login.failure();
        login.settle(Err(refusal.into()));
        self.stream_failed(refusal);
    }

    fn stream_line(&self, stream: &Stream, known_hosts_file: &str, line: &str) {
        let login = &stream.login;
        login.heard(line);
        let waiting = !stream.authenticated.get() && !stream.refused.get();
        if !waiting || login.asks_approval(line) || !is_session(line) {
            return;
        }
        // The pin is recorded before the connection is used. If it cannot be, the stream is refused
        // here: never ready, closed, and reported like any other refusal.
        if let Err(refusal) = self.enroll(known_hosts_file) {
            stream.refused.set(true);
            login.settle(Err(refusal));
            stream.destroy(Some(refusal));
            self.stream_failed(refusal.0);
            return;
        }
        stream.authenticated.set(true);
        login.settle(Ok(()));
        let reconnecting = matches!(self.state.get(), TunnelState::Reconnecting { .. });
        if !self.closed.get() && reconnecting && self.jump_up() {
            self.attempt.set(0);
            self.state.set(TunnelState::Open);
        }
    }

    /// A stream after `open()` could not authenticate: show it, and stop for good if it must.
    fn stream_failed(&self, refusal: TunnelRefusalCode) {
        let state = self.state.get();
        if self.closed.get() || matches!(state, TunnelState::Starting | TunnelState::Failed { .. }) {
            return;
        }
        if refusal.permanent() {
            self.fail(refusal);
        } else if state == TunnelState::Open {
            self.reconnecting(refusal);
        }
    }

    fn reconnecting(&self, refusal: TunnelRefusalCode) {
        let attempt = self.attempt.get() + 1;
        self.attempt.set(attempt);
        self.state.set(TunnelState::Reconnecting { attempt, refusal });
    }

    fn fail(&self, refusal: TunnelRefusalCode) {
        self.state.set(TunnelState::Failed { refusal });
        self.end_streams();
    }

    fn end_streams(&self) {
        let streams = self.streams.borrow().clone();
        for stream in streams {
            stream.destroy(None);
        }
    }

    // The jump host

    /// Start the jump host's ssh; ready once its forward is bound.
    async fn launch_jump(self: &Rc<Self>) -> Outcome<()> {
        let hop = self.jump_hop().ok_or(TunnelRefusalCode::Closed)?;
        let jump = Rc::new(Jump::default());
        self.jump.replace(Some(jump.clone()));
        let started = self.start_jump(&jump, &hop).await;
        if let Err(refusal) = started {
            jump.lost.set(true);
            let child = jump.child.borrow().clone();
            if let Some(child) = child {
                stop(child).await;
            }
            return Err(refusal);
        }
        jump.ready.set(true);
        Ok(())
    }

    async fn start_jump(self: &Rc<Self>, jump: &Rc<Jump>, hop: &HopSpec) -> Outcome<()> {
        let state = pin_state(&hop.known_hosts_file);
        if state == PinState::Broken || (self.options.pinned_only && state != PinState::Pinned) {
            return Err(TunnelRefusalCode::HostKeyMissing.into());
        }
        let args = hop_args(hop).map_err(|_| TunnelRefusalCode::SshFailed)?;
        if self.options.pinned_only && !strict(&args) {
            return Err(TunnelRefusalCode::HostKeyMissing.into());
        }
        let login = self.start(&args, SshStdin::Ignore, self.options.ready_timeout_ms)?;
        jump.child.replace(Some(login.child.clone()));
        spawn(self.clone().follow_jump(jump.clone(), login.clone()));
        login.outcome().await?;
        if jump.lost.get() || !self.is_current(jump) {
            return Err(TunnelRefusalCode::SshFailed.into());
        }
        self.enroll(&hop.known_hosts_file)
    }

    fn is_current(&self, jump: &Rc<Jump>) -> bool {
        self.jump.borrow().as_ref().is_some_and(|now| Rc::ptr_eq(now, jump))
    }

    async fn follow_jump(self: Rc<Self>, jump: Rc<Jump>, login: Rc<Login<()>>) {
        let reading = read_lines(&login.child, |line| {
            login.heard(line);
            if !login.is_settled() && !login.asks_approval(line) && is_session(line) {
                login.settle(Ok(()));
            }
        });
        let was_ready = Cell::new(false);
        until_drained(&login.child, reading, || was_ready.set(self.lose_jump(&jump))).await;
        let refusal = login.failure();
        login.settle(Err(refusal.into()));
        if was_ready.get() && self.is_current(&jump) && !self.closed.get() {
            self.schedule_restart(refusal);
        }
    }

    /// The jump's ssh ended: every daemon stream through it ends now. Whether it was up before.
    fn lose_jump(&self, jump: &Jump) -> bool {
        if jump.lost.replace(true) {
            return false;
        }
        let was_ready = jump.ready.replace(false);
        self.end_streams();
        was_ready
    }

    fn schedule_restart(self: &Rc<Self>, refusal: TunnelRefusalCode) {
        if refusal.permanent() {
            self.fail(refusal);
            return;
        }
        self.reconnecting(refusal);
        let Backoff { initial_ms, max_ms } = self.options.backoff;
        let doublings = (self.attempt.get() - 1).min(16);
        let delay = initial_ms.saturating_mul(1 << doublings).min(max_ms);
        let inner = self.clone();
        let restart = Timeout::new(delay, move || {
            spawn(inner.restart_jump());
        });
        self.restart.replace(Some(restart));
    }

    async fn restart_jump(self: Rc<Self>) {
        if self.closed.get() {
            return;
        }
        let launched = self.launch_jump().await;
        if self.closed.get() {
            return;
        }
        match launched {
            Ok(()) => {
                self.attempt.set(0);
                self.state.set(TunnelState::Open);
            }
            // It failed before its forward was bound; nothing of it is left running.
            Err(refusal) => self.schedule_restart(refusal.0),
        }
    }

    // Commands

    fn exec(self: &Rc<Self>, command: &[String], timeout_ms: u64) -> Result<Promise<Outcome<RemoteResult>>> {
        let refuse = |code: TunnelRefusalCode| OrreryError::from(TunnelRefusal(code));
        let hop = self.daemon_hop().filter(|_| !self.closed.get());
        let hop = hop.ok_or_else(|| refuse(TunnelRefusalCode::Closed))?;
        if !self.jump_up() {
            return Err(refuse(TunnelRefusalCode::Unreachable));
        }
        // Only through sealed pins: every hop pinned, and checked against the tunnel's own copies.
        if self.sealed_keys.borrow().is_none() {
            return Err(refuse(TunnelRefusalCode::HostKeyMissing));
        }
        let args = command_args(&hop, command)?;
        if !strict(&args) {
            return Err(refuse(TunnelRefusalCode::HostKeyMissing));
        }
        let login = self.start(&args, SshStdin::Pipe, timeout_ms).map_err(refuse)?;
        drop(login.child.take_stdin());
        self.commands.borrow_mut().push(login.child.clone());
        spawn(self.clone().follow_command(login.clone()));
        Ok(login.outcome())
    }

    async fn follow_command(self: Rc<Self>, login: Rc<Login<RemoteResult>>) {
        let child = &login.child;
        let authenticated = Cell::new(false);
        let mut server_lines: Vec<String> = Vec::new();
        let lines = read_lines(child, |line| {
            login.heard(line);
            if authenticated.get() {
                // After authentication, what is not ssh's own debug output is the command's.
                if !regexp!(r"^debug\d:").test(line) && server_lines.len() < 64 {
                    server_lines.push(string::slice(line, 0, Some(512)));
                }
            } else if !login.asks_approval(line) && is_session(line) {
                authenticated.set(true);
            }
        });
        let mut stdout: Vec<u8> = Vec::new();
        let output = async {
            let Some(mut source) = child.take_stdout() else { return };
            let mut chunk = vec![0; 16 * 1024];
            while let Ok(read @ 1..) = source.read(&mut chunk).await {
                // One byte past the limit is enough to know there was more.
                let room = (REMOTE_OUTPUT_LIMIT + 1).saturating_sub(stdout.len());
                stdout.extend_from_slice(&chunk[..read.min(room)]);
            }
        };
        let reading = async {
            futures_util::future::join(lines, output).await;
        };
        let ended = until_drained(child, reading, || {
            login.clear_deadline();
            self.commands.borrow_mut().retain(|other| !other.same_as(child));
        })
        .await;
        // A result is read only once ssh has exited and its output is drained: output that never ends
        // is a failure, not a partial result.
        login.settle(match ended {
            None => Err(TunnelRefusalCode::SshFailed.into()),
            Some(_) if !authenticated.get() => Err(login.failure().into()),
            Some(_) if stdout.len() > REMOTE_OUTPUT_LIMIT => Err(TunnelRefusalCode::SshFailed.into()),
            Some(exit) => Ok(RemoteResult {
                code: exit.code.unwrap_or(255),
                stdout: fs::to_text(stdout),
                server_lines,
                ran_as: None,
            }),
        });
    }
}
