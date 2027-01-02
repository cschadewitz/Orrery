//! A file's exact bytes over one `ssh` command, for a host with no SFTP subsystem (#2535).
//!
//! The remote shell says the file's size, then sends the file with `cat`, then says it is done.
//! Its stdout is never decoded as text. Both lines carry a token made for this one read, so what
//! a login profile prints before or after is not taken for part of the file. The file is taken
//! only when exactly the reported number of bytes came and the last line stands right after them:
//! a connection that dropped, a file cut or grown meanwhile, or a channel that rewrites line ends
//! (a forced terminal) is an error, never a short or damaged file.
//!
//! Memory holds one buffer of the reported size, which is refused first when it is over the
//! limit. A file that keeps growing is not followed: the command is killed once more came than
//! was reported.
//!
//! ssh's connect timeout says nothing about a command that is running. So the command is also killed
//! when nothing at all came for `idle_ms`, and when the caller's signal aborts. Every byte starts the
//! wait again: a slow connection that keeps sending is never cut.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use orrery_base::child_process::{end_stdin, read_text};
use orrery_base::{ChildProcess, OrreryError, Result, Signal, SpawnError};
use orrery_contracts::agents::{HostFileTooLarge, ReadBytesOptions, StderrTail, shell_quote};
use orrery_js::{buffer, string};
use orrery_sys::crypto::random_bytes;
use tokio::io::AsyncReadExt;
use tokio::time::timeout;

use crate::until_aborted::until_aborted;

/// Most bytes a login profile may print before the size line.
const MAX_PREAMBLE_BYTES: usize = 1024 * 1024;
/// Whole numbers up to here are exact in the TypeScript, which refuses a larger size.
const MAX_SAFE_INTEGER: u64 = (1 << 53) - 1;

/// The remote command: POSIX shell, `wc` and `cat` only. The size goes through `$(( ))` because some
/// `wc` pad it.
pub(crate) fn file_bytes_script(path: &str, token: &str, max_bytes: u64) -> String {
    [
        &format!("f={}", shell_quote(path)),
        r#"if [ -e "$f" ] && [ ! -f "$f" ]; then echo "not an ordinary file" >&2; exit 1; fi"#,
        r#"s=$(wc -c < "$f") || exit 1"#,
        "s=$((s))",
        &format!(r#"printf '\n%s %s\n' {token} "$s""#),
        &format!(r#"if [ "$s" -gt {max_bytes} ]; then exit 0; fi"#),
        r#"cat < "$f" || exit 1"#,
        &format!(r"printf '\n%s end\n' {token}"),
    ]
    .join("; ")
}

/// Kills the command when what it is run for ends before it does.
pub(crate) struct Running(pub(crate) ChildProcess);

impl Drop for Running {
    fn drop(&mut self) {
        if self.0.is_running() {
            self.0.kill(Signal::KILL);
        }
    }
}

/// What came of the command's output so far.
struct Received {
    opening: Vec<u8>,
    closing: Vec<u8>,
    max_bytes: u64,
    /// What came before the size line was whole.
    preamble: Vec<u8>,
    /// The file and its reported size, once that is known.
    file: Option<(Vec<u8>, usize)>,
    /// What came after the file's reported size, up to the length of the closing line.
    after: Vec<u8>,
}

impl Received {
    fn take(&mut self, chunk: &[u8]) -> Result<()> {
        if self.file.is_some() {
            return self.take_body(chunk);
        }
        self.preamble.extend_from_slice(chunk);
        let unknown = || OrreryError::plain("the host did not report the file's size");
        let opened = position(&self.preamble, &self.opening).map(|at| at + self.opening.len());
        let line = opened.and_then(|start| Some((start, start + position(&self.preamble[start..], b"\n")?)));
        let Some((start, end)) = line else {
            return if self.preamble.len() > MAX_PREAMBLE_BYTES {
                Err(unknown())
            } else {
                Ok(())
            };
        };
        let size = reported_size(&self.preamble[start..end]).ok_or_else(unknown)?;
        if size > self.max_bytes {
            let max_bytes = self.max_bytes;
            return Err(HostFileTooLarge {
                max_bytes,
                size: Some(size),
            }
            .into());
        }
        let size = usize::try_from(size).map_err(|_| unknown())?;
        self.file = Some((Vec::with_capacity(size), size));
        let rest = std::mem::take(&mut self.preamble);
        self.take_body(&rest[end + 1..])
    }

    fn take_body(&mut self, chunk: &[u8]) -> Result<()> {
        let Some((file, size)) = &mut self.file else {
            return Ok(());
        };
        let (own, rest) = chunk.split_at(chunk.len().min(*size - file.len()));
        file.extend_from_slice(own);
        let room = self.closing.len() - self.after.len();
        self.after.extend_from_slice(&rest[..rest.len().min(room)]);
        if self.closing.starts_with(&self.after) {
            return Ok(());
        }
        let message = format!("more than the {size} bytes the host reported came; the file changed");
        Err(OrreryError::plain(message))
    }

    /// The file, or what was wrong with the way the command ended.
    fn end(self, code: Option<i64>) -> std::result::Result<Vec<u8>, String> {
        let exit = code.map_or_else(|| "null".to_owned(), |code| code.to_string());
        match self.file {
            None => Err(format!("exit {exit}")),
            Some((file, size)) if file.len() < size => {
                let got = file.len();
                Err(format!("got {got} of the {size} bytes the host reported"))
            }
            Some((file, _)) if self.after == self.closing && code == Some(0) => Ok(file),
            Some(_) => Err(format!(
                "the connection ended (exit {exit}) before the host said that was all of it"
            )),
        }
    }
}

pub(crate) fn position(bytes: &[u8], wanted: &[u8]) -> Option<usize> {
    bytes.windows(wanted.len()).position(|window| window == wanted)
}

/// `/^\d+$/`, as a number that is exact.
fn reported_size(digits: &[u8]) -> Option<u64> {
    if !digits.iter().all(u8::is_ascii_digit) {
        return None;
    }
    let size: u64 = std::str::from_utf8(digits).ok()?.parse().ok()?;
    (size <= MAX_SAFE_INTEGER).then_some(size)
}

/// Read `path` with the command `start` runs, as `HostFileSystem::read_file_bytes` promises.
pub(crate) async fn shell_file_bytes(
    start: impl FnOnce(&str) -> std::result::Result<ChildProcess, SpawnError>,
    path: &str,
    options: &ReadBytesOptions,
    idle_ms: u64,
) -> Result<Vec<u8>> {
    until_aborted(options.signal.as_ref(), async || {
        let token = buffer::to_hex(&random_bytes::<16>());
        let running = Running(start(&file_bytes_script(path, &token, options.max_bytes))?);
        let received = Received {
            opening: format!("\n{token} ").into_bytes(),
            closing: format!("\n{token} end\n").into_bytes(),
            max_bytes: options.max_bytes,
            preamble: Vec::new(),
            file: None,
            after: Vec::new(),
        };
        receive(&running.0, received, idle_ms).await
    })
    .await
}

async fn receive(child: &ChildProcess, mut received: Received, idle_ms: u64) -> Result<Vec<u8>> {
    let silent = |_| OrreryError::plain(format!("the host sent nothing for {idle_ms} ms"));
    let idle = Duration::from_millis(idle_ms);
    let stderr = Rc::new(RefCell::new(StderrTail::new(10)));
    let stderr_ended = read_text(child.take_stderr(), {
        let stderr = stderr.clone();
        move |text| stderr.borrow_mut().push(text)
    });
    end_stdin(child.take_stdin(), Vec::new());
    if let Some(mut stdout) = child.take_stdout() {
        let mut chunk = vec![0; 64 * 1024];
        while let Ok(n @ 1..) = timeout(idle, stdout.read(&mut chunk)).await.map_err(silent)? {
            received.take(&chunk[..n])?;
        }
    }
    // Its `close`, not only its exit: every byte sent has been read by then.
    let closed = async {
        stderr_ended.await;
        child.exited().await
    };
    let exit = timeout(idle, closed).await.map_err(silent)?;
    received.end(exit.exit_code()).map_err(|got| {
        let said = stderr.borrow().text();
        OrreryError::plain(match string::trim(&said) {
            "" => got,
            said => format!("{got}: {said}"),
        })
    })
}
