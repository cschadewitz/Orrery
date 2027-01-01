//! Writes a file's exact bytes over one `ssh` command (#2543): the reverse of `ssh_file_bytes`.
//!
//! The remote shell takes the bytes on its stdin into a staging file beside the target, made for
//! this one write (`set -C`: never one that is already there) and readable by its own account only.
//! It counts what came, and only when that is the size it was told gives the file its name. So a
//! connection that drops, a source that fails and a cancel before the last piece leave the target as
//! it was. The staging file is removed by the shell that made it; one is left behind only when that
//! shell is killed or its machine stops.
//!
//! It gives the name with `rename(2)` and nothing else. A plain `mv` would put the file inside a folder,
//! or a link to one, that stands there by then. So a folder fails the write and a link is replaced.
//!
//! The command is started once the first piece is in hand, so a source that fails at once never
//! reaches the host. A host that takes nothing for `idle_ms` ends the write; waiting for the source is
//! not counted, since the source has its own bound.

use std::cell::RefCell;
use std::future::Future;
use std::rc::Rc;
use std::time::Duration;

use orrery_base::child_process::{read_chunks, read_text};
use orrery_base::node_path::posix;
use orrery_base::{AbortSignal, ChildProcess, OrreryError, Promise, Result, SpawnError};
use orrery_contracts::agents::{BytePieces, StderrTail, WriteBytesSource, shell_quote};
use orrery_js::{buffer, string};
use orrery_sys::crypto::random_bytes;
use tokio::io::AsyncWriteExt;
use tokio::time::timeout;

use crate::ssh_file_bytes::Running;
use crate::until_aborted::until_aborted;

/// The name of a file that is being written, until it is whole.
pub(crate) fn staging_name() -> String {
    format!(".orrery-{}.part", buffer::to_hex(&random_bytes::<12>()))
}

/// `$t` gets exactly the name `$f`. POSIX has no command for that: `mv -T` is GNU's and BusyBox's, and is first
/// tried on the staging file's own name, since a `mv` without it does nothing then. macOS has Perl.
const RENAME: &str = concat!(
    r#"if mv -fT "$t" "$t.n" 2>/dev/null; then mv -fT "$t.n" "$f"; "#,
    r#"elif perl -e 1 2>/dev/null; then perl -e 'rename($ARGV[0], $ARGV[1]) or die "$!\n"' "$t" "$f"; "#,
    r#"elif python3 -c 1 2>/dev/null; then "#,
    r#"python3 -c 'import os, sys; os.rename(sys.argv[1], sys.argv[2])' "$t" "$f"; "#,
    r#"else echo "this host has no mv -T, perl or python3 to give the file its name with" >&2; false; "#,
    "fi || exit 1",
);

/// The remote command: POSIX shell, `mkdir`, `cat`, `wc`, `rm` and what [`RENAME`] takes; `sync` of the file where
/// the host has it.
pub(crate) fn write_bytes_script(path: &str, staging: &str, size: u64) -> String {
    [
        &format!("mkdir -p {} || exit 1", shell_quote(posix::dirname(path))),
        &format!("f={}", shell_quote(path)),
        &format!("t={}", shell_quote(staging)),
        "umask 077",
        "set -C",
        r#": > "$t" || exit 1"#,
        r#"trap 'rm -f "$t" "$t.n"' EXIT"#,
        "trap 'exit 1' HUP INT TERM",
        r#"cat >> "$t" || exit 1"#,
        r#"s=$(wc -c < "$t") || exit 1"#,
        &format!(r#"if [ "$((s))" -ne {size} ]; then echo "got $((s)) of {size} bytes" >&2; exit 1; fi"#),
        r#"sync "$t" 2>/dev/null || :"#,
        r#"if [ -d "$f" ] && [ ! -h "$f" ]; then echo "a folder is in its place" >&2; exit 1; fi"#,
        RENAME,
        "trap - EXIT",
    ]
    .join("; ")
}

/// Write `path` with the command `start` runs, as `HostFileSystem::write_file_bytes` promises.
pub(crate) async fn shell_write_bytes(
    start: impl FnOnce(&str) -> std::result::Result<ChildProcess, SpawnError>,
    path: &str,
    source: WriteBytesSource,
    idle_ms: u64,
) -> Result<()> {
    let WriteBytesSource { size, pieces, signal } = source;
    until_aborted(signal.as_ref(), async || {
        let mut source = Following {
            pieces,
            signal: signal.as_ref(),
        };
        let mut next = source.next().await?;
        let staging = posix::join(&[posix::dirname(path), &staging_name()]);
        // Killed when this ends before it does. The command's stdin ends with it, short of the size: the
        // remote shell clears up and names nothing.
        let running = Running(start(&write_bytes_script(path, &staging, size))?);
        let host = Host::new(&running.0, idle_ms);
        let mut stdin = running.0.take_stdin();
        let mut sent = 0;
        while running.0.is_running()
            && let Some(piece) = next
        {
            // Sent only once the source has gone past it, so a source that fails, or has more than it
            // promised, always leaves the host short of the size.
            next = source.next().await?;
            sent += piece.len() as u64;
            if sent > size || (sent == size && next.is_some()) {
                return Err(OrreryError::plain(format!(
                    "more than the {size} bytes of the file came"
                )));
            }
            let Some(stdin) = &mut stdin else { continue };
            // A command that ended early says why on stderr and in its exit code, not in this pipe.
            if host.within(stdin.write_all(&piece)).await?.is_err() {
                host.within(host.ended.clone()).await?;
            }
        }
        if running.0.is_running() && sent != size {
            return Err(OrreryError::plain(format!(
                "got {sent} of the {size} bytes of the file"
            )));
        }
        if let Some(stdin) = &mut stdin {
            let _ = host.within(stdin.shutdown()).await?;
        }
        drop(stdin);
        match host.within(host.ended.clone()).await? {
            Some(0) if sent == size => Ok(()),
            Some(0) => Err(OrreryError::plain("the command ended before it had the whole file")),
            code => Err(host.failure(code)),
        }
    })
    .await
}

/// The source's pieces that have anything in them.
struct Following<'a> {
    pieces: Box<dyn BytePieces>,
    signal: Option<&'a AbortSignal>,
}

impl Following<'_> {
    async fn next(&mut self) -> Result<Option<Vec<u8>>> {
        loop {
            let next = self.pieces.next().await?;
            // A source that stops the write itself may have its next piece ready at once.
            if let Some(signal) = self.signal {
                signal.check()?;
            }
            if next.as_ref().is_none_or(|piece| !piece.is_empty()) {
                return Ok(next);
            }
        }
    }
}

/// The command that writes, as it goes on.
struct Host {
    idle_ms: u64,
    said: Rc<RefCell<StderrTail>>,
    /// Its exit code, once all it said has been read.
    ended: Promise<Option<i64>>,
}

impl Host {
    fn new(child: &ChildProcess, idle_ms: u64) -> Self {
        let said = Rc::new(RefCell::new(StderrTail::new(10)));
        let stderr = read_text(child.take_stderr(), {
            let said = said.clone();
            move |text| said.borrow_mut().push(text)
        });
        let stdout = read_chunks(child.take_stdout(), |_| ());
        let exited = child.exited();
        let ended = Promise::spawn(async move {
            stderr.await;
            stdout.await;
            exited.await.exit_code()
        });
        Host { idle_ms, said, ended }
    }

    /// What `step` gives, unless the host does nothing for `idle_ms`.
    async fn within<T>(&self, step: impl Future<Output = T>) -> Result<T> {
        let idle_ms = self.idle_ms;
        let step = timeout(Duration::from_millis(idle_ms), step);
        step.await
            .map_err(|_| OrreryError::plain(format!("the host took nothing for {idle_ms} ms")))
    }

    fn failure(&self, code: Option<i64>) -> OrreryError {
        let said = self.said.borrow().text();
        OrreryError::plain(match (string::trim(&said), code) {
            ("", Some(code)) => format!("exit {code}"),
            ("", None) => "exit null".to_owned(),
            (said, _) => said.to_owned(),
        })
    }
}
