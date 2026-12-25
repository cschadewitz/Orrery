//! One connection to the daemon, over an ssh's standard input and output.

use std::cell::Cell;
use std::io;
use std::pin::Pin;
use std::rc::Rc;
use std::task::{Context, Poll, ready};

use orrery_base::child_process::{ChildOutput, ChildStdin};
use orrery_base::{ChildProcess, Promise, Resolver, Signal};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

use super::login::{Login, Outcome};
use super::refusal::{TunnelRefusal, TunnelRefusalCode};

/// One `ssh -W` to the daemon: one TCP connection's worth of authenticated channel.
pub(super) struct Stream {
    pub login: Rc<Login<()>>,
    /// ssh authenticated the server against its pin.
    pub authenticated: Cell<bool>,
    /// Refused after ssh authenticated (the pin could not be recorded): already reported.
    pub refused: Cell<bool>,
    /// The connection was ended here, and why.
    ended: Resolver<Option<TunnelRefusal>>,
}

impl Stream {
    pub fn new(login: Rc<Login<()>>) -> Self {
        Stream {
            login,
            authenticated: Cell::new(false),
            refused: Cell::new(false),
            ended: Promise::with_resolver().1,
        }
    }

    pub fn child(&self) -> &ChildProcess {
        &self.login.child
    }

    /// End the connection: whoever reads or writes it fails from now on, and its ssh goes.
    pub fn destroy(&self, refusal: Option<TunnelRefusal>) {
        self.ended.resolve(refusal);
        kill(self.child());
    }

    /// The connection itself, once.
    pub fn connection(&self) -> Result<TunnelStream, TunnelRefusal> {
        let child = self.child().clone();
        let (Some(stdin), Some(stdout)) = (child.take_stdin(), child.take_stdout()) else {
            kill(&child);
            return Err(TunnelRefusalCode::SshFailed.into());
        };
        let half = || Half {
            login: self.login.outcome(),
            ended: self.ended.promise(),
        };
        Ok(TunnelStream {
            child,
            stdin: Some(stdin),
            stdout,
            reading: half(),
            writing: half(),
        })
    }
}

fn kill(child: &ChildProcess) {
    if child.is_running() {
        child.kill(Signal::TERM);
    }
}

/// What ends a connection, as its reader or its writer waits for it.
struct Half {
    login: Promise<Outcome<()>>,
    ended: Promise<Option<TunnelRefusal>>,
}

impl Half {
    /// Fails once the connection was ended, or ssh refused.
    fn check(&mut self, cx: &mut Context<'_>) -> io::Result<()> {
        if let Poll::Ready(refusal) = Pin::new(&mut self.ended).poll(cx) {
            return Err(gone(refusal));
        }
        match Pin::new(&mut self.login).poll(cx) {
            Poll::Ready(Err(refusal)) => Err(gone(Some(refusal))),
            Poll::Ready(Ok(())) | Poll::Pending => Ok(()),
        }
    }
}

fn gone(refusal: Option<TunnelRefusal>) -> io::Error {
    match refusal {
        Some(refusal) => io::Error::other(refusal),
        None => io::Error::new(io::ErrorKind::ConnectionReset, "the connection was closed"),
    }
}

/// A connection to the daemon over its own authenticated ssh. Bytes written before ssh has
/// authenticated wait in ssh, and are discarded if it fails: then reading and writing fail with the
/// [`TunnelRefusal`], as the source of the `io::Error`. Dropping it ends its ssh.
pub struct TunnelStream {
    child: ChildProcess,
    /// `None` once this end was shut down.
    stdin: Option<ChildStdin>,
    stdout: ChildOutput,
    reading: Half,
    writing: Half,
}

impl Drop for TunnelStream {
    fn drop(&mut self) {
        kill(&self.child);
    }
}

impl AsyncRead for TunnelStream {
    fn poll_read(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        this.reading.check(cx)?;
        let before = buf.filled().len();
        let read = ready!(Pin::new(&mut this.stdout).poll_read(cx, buf));
        if buf.filled().len() > before || buf.remaining() == 0 {
            return Poll::Ready(read);
        }
        // The end. When ssh never authenticated, its refusal is the answer, once it is known.
        ready!(Pin::new(&mut this.reading.login).poll(cx)).map_err(|refusal| gone(Some(refusal)))?;
        Poll::Ready(read)
    }
}

impl TunnelStream {
    /// A write that failed because ssh is going: its refusal, once it is known, says why.
    fn failed(&mut self, cx: &mut Context<'_>, error: io::Error) -> Poll<io::Error> {
        Poll::Ready(match ready!(Pin::new(&mut self.writing.login).poll(cx)) {
            Err(refusal) => gone(Some(refusal)),
            Ok(()) => error,
        })
    }

    fn poll_stdin<T>(
        &mut self,
        cx: &mut Context<'_>,
        poll: impl FnOnce(Pin<&mut ChildStdin>, &mut Context<'_>) -> Poll<io::Result<T>>,
    ) -> Poll<io::Result<T>> {
        self.writing.check(cx)?;
        let Some(stdin) = &mut self.stdin else {
            return Poll::Ready(Err(io::ErrorKind::BrokenPipe.into()));
        };
        match ready!(poll(Pin::new(stdin), cx)) {
            Ok(value) => Poll::Ready(Ok(value)),
            Err(error) => self.failed(cx, error).map(Err),
        }
    }
}

impl AsyncWrite for TunnelStream {
    fn poll_write(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<io::Result<usize>> {
        self.get_mut().poll_stdin(cx, |stdin, cx| stdin.poll_write(cx, buf))
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.get_mut().poll_stdin(cx, |stdin, cx| stdin.poll_flush(cx))
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        if this.stdin.is_none() {
            return Poll::Ready(Ok(()));
        }
        ready!(this.poll_stdin(cx, |stdin, cx| stdin.poll_shutdown(cx)))?;
        this.stdin = None;
        Poll::Ready(Ok(()))
    }
}
