//! An ssh that a test plays: what it prints, when it exits, and what it was given to carry.

use std::cell::{Cell, RefCell};
use std::io;
use std::pin::Pin;
use std::rc::Rc;
use std::task::{Context, Poll, Waker};

use orrery_base::child_process::ChildParts;
use orrery_base::{ChildProcess, ProcessExit, Promise, Resolver, SpawnError};
use orrery_testkit::TempWorkspace;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

use super::*;

/// What ssh prints once the server is authenticated against its pin.
pub const AUTHED: &str =
    "debug1: Server host key: ssh-ed25519 SHA256:abcDEF123+/=\ndebug1: Entering interactive session.";
/// A jump host's ssh once its forward is bound.
pub const LISTENING: &str =
    "debug1: Local forwarding listening on 127.0.0.1 port 41999.\ndebug1: Entering interactive session.";
pub const PIN: &str = "orca-lab ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOMqqnkVzrm0SdG6\n"; // rename-keep: the ssh alias existing pins use
pub const PIN_KEYS: &str = r#"["ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOMqqnkVzrm0SdG6",null]"#;

/// One of ssh's streams, in memory.
#[derive(Clone, Default)]
pub struct Pipe(Rc<PipeState>);

#[derive(Default)]
struct PipeState {
    bytes: RefCell<Vec<u8>>,
    ended: Cell<bool>,
    reader: RefCell<Option<Waker>>,
}

impl Pipe {
    pub fn send(&self, bytes: &[u8]) {
        self.0.bytes.borrow_mut().extend_from_slice(bytes);
        self.wake();
    }

    pub fn end(&self) {
        self.0.ended.set(true);
        self.wake();
    }

    pub fn is_ended(&self) -> bool {
        self.0.ended.get()
    }

    pub fn text(&self) -> String {
        String::from_utf8(self.0.bytes.borrow().clone()).unwrap()
    }

    fn wake(&self) {
        if let Some(reader) = self.0.reader.take() {
            reader.wake();
        }
    }
}

impl AsyncRead for Pipe {
    fn poll_read(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        let mut bytes = self.0.bytes.borrow_mut();
        if bytes.is_empty() && !self.0.ended.get() {
            self.0.reader.replace(Some(cx.waker().clone()));
            return Poll::Pending;
        }
        let read = bytes.len().min(buf.remaining());
        buf.put_slice(&bytes[..read]);
        bytes.drain(..read);
        Poll::Ready(Ok(()))
    }
}

/// ssh's standard input as Orrery holds it: dropping it ends it.
struct Input(Pipe);

impl AsyncWrite for Input {
    fn poll_write(self: Pin<&mut Self>, _: &mut Context<'_>, buf: &[u8]) -> Poll<io::Result<usize>> {
        if self.0.is_ended() {
            return Poll::Ready(Err(io::ErrorKind::BrokenPipe.into()));
        }
        self.0.send(buf);
        Poll::Ready(Ok(buf.len()))
    }

    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.0.end();
        Poll::Ready(Ok(()))
    }
}

impl Drop for Input {
    fn drop(&mut self) {
        self.0.end();
    }
}

#[derive(Clone)]
pub struct FakeSsh {
    pub args: Vec<String>,
    pub stdin_mode: SshStdin,
    /// Every byte a client handed this ssh to carry.
    pub received: Pipe,
    pub stdout: Pipe,
    pub stderr: Pipe,
    pub killed: Rc<Cell<bool>>,
    exited: Resolver<ProcessExit>,
}

impl FakeSsh {
    fn new(args: &[String], stdin_mode: SshStdin) -> Self {
        FakeSsh {
            args: args.to_vec(),
            stdin_mode,
            received: Pipe::default(),
            stdout: Pipe::default(),
            stderr: Pipe::default(),
            killed: Rc::default(),
            exited: Promise::with_resolver().1,
        }
    }

    fn child(&self) -> ChildProcess {
        let ssh = self.clone();
        ChildProcess::from_parts(ChildParts {
            pid: None,
            stdin: (self.stdin_mode == SshStdin::Pipe).then(|| Box::new(Input(self.received.clone())) as _),
            stdout: Some(Box::new(self.stdout.clone())),
            stderr: Some(Box::new(self.stderr.clone())),
            exited: self.exited.promise(),
            kill: Box::new(move |signal| {
                ssh.killed.set(true);
                ssh.end(ProcessExit::signal(signal));
            }),
        })
    }

    pub fn has(&self, arg: &str) -> bool {
        self.args.iter().any(|other| other == arg)
    }

    pub fn say(&self, text: &str) {
        self.stderr.send(format!("{text}\n").as_bytes());
    }

    pub fn exit(&self, code: i32) {
        self.end(ProcessExit::code(code));
    }

    /// Exit, with output that keeps flowing.
    pub fn exit_talking(&self, code: i32) {
        self.exited.resolve(ProcessExit::code(code));
    }

    fn end(&self, exit: ProcessExit) {
        self.exited.resolve(exit);
        self.received.end();
        self.stdout.end();
        self.stderr.end();
    }
}

/// A tunnel whose ssh processes a script plays, and all it started.
pub struct Bed {
    pub dir: TempWorkspace,
    pub pins: String,
    pub tunnel: SshTunnel,
    spawned: Rc<RefCell<Vec<FakeSsh>>>,
}

pub fn profile() -> ConnectionProfile {
    ConnectionProfile::new("lab".to_owned(), "Lab".to_owned(), "casey@lab.example".to_owned())
}

pub fn jumping() -> ConnectionProfile {
    ConnectionProfile {
        jump: Some(ConnectionProfileJump::new("j@bastion".to_owned())),
        ..profile()
    }
}

impl Bed {
    /// `script` is called with each ssh once it runs, and how many there were.
    pub fn new(change: impl FnOnce(&mut SshTunnelOptions), script: impl Fn(&FakeSsh, usize) + 'static) -> Self {
        Self::in_dir(TempWorkspace::new(), change, script)
    }

    /// With a pin file holding a key, as an earlier connect left it.
    pub fn pinned(change: impl FnOnce(&mut SshTunnelOptions), script: impl Fn(&FakeSsh, usize) + 'static) -> Self {
        let dir = TempWorkspace::new();
        dir.write("lab.known_hosts", PIN);
        Self::in_dir(dir, change, script)
    }

    pub fn in_dir(
        dir: TempWorkspace,
        change: impl FnOnce(&mut SshTunnelOptions),
        script: impl Fn(&FakeSsh, usize) + 'static,
    ) -> Self {
        let pins = dir.join("lab.known_hosts").to_str().unwrap().to_owned();
        let spawned: Rc<RefCell<Vec<FakeSsh>>> = Rc::default();
        let mut options = SshTunnelOptions::new(profile(), &pins);
        options.backoff = Backoff {
            initial_ms: 5,
            max_ms: 20,
        };
        options.ready_timeout_ms = 1_000;
        let script = Rc::new(script);
        options.spawn = Rc::new({
            let spawned = spawned.clone();
            move |_, args, stdin| {
                let ssh = FakeSsh::new(args, stdin);
                let mut spawned = spawned.borrow_mut();
                spawned.push(ssh.clone());
                let (script, n) = (script.clone(), spawned.len());
                let child = ssh.child();
                orrery_base::spawn(async move { script(&ssh, n) });
                Ok(child)
            }
        });
        change(&mut options);
        Bed {
            dir,
            pins,
            tunnel: SshTunnel::new(options),
            spawned,
        }
    }

    /// The `n`th ssh started, from 0.
    pub fn ssh(&self, n: usize) -> FakeSsh {
        self.spawned.borrow()[n].clone()
    }

    pub fn started(&self) -> usize {
        self.spawned.borrow().len()
    }

    pub async fn open(&self) {
        self.tunnel.open().await.unwrap();
    }

    pub async fn refused(&self) -> TunnelRefusalCode {
        refusal(self.tunnel.open().await)
    }
}

/// Every ssh authenticates at once.
pub fn authenticates(ssh: &FakeSsh, _: usize) {
    ssh.say(if ssh.has("-W") { AUTHED } else { LISTENING });
}

pub fn no_ssh(_: &str, _: &[String], _: SshStdin) -> Result<ChildProcess, SpawnError> {
    Err(SpawnError::new("ssh", &io::ErrorKind::NotFound.into()))
}

#[track_caller]
pub fn refusal<T>(result: orrery_base::Result<T>) -> TunnelRefusalCode {
    let error = result.err().expect("a refusal");
    error
        .downcast_ref::<TunnelRefusal>()
        .unwrap_or_else(|| panic!("{error:?}"))
        .0
}

/// The refusal in what reading or writing a connection failed with.
pub fn io_refusal(error: &io::Error) -> Option<TunnelRefusalCode> {
    Some(error.get_ref()?.downcast_ref::<TunnelRefusal>()?.0)
}
