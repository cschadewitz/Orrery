//! Claude Code's pipes, carried between its process and the SDK in the adapter.

use std::cell::Cell;
use std::rc::Rc;

use orrery_base::child_process::{ChildOutput, ChildStdin, ProcessExit, Signal};
use orrery_base::{Promise, json, spawn};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::{Notify, mpsc};

use super::client::Outbox;
use super::frames;
use crate::process::{ClaudePipes, exit_code};

/// How much of Claude Code's output may be on its way to the SDK at once: past it, Claude Code's
/// own pipe fills and it waits, as it would for a slow reader.
const WINDOW_BYTES: usize = 256 * 1024;
const CHUNK_BYTES: usize = 64 * 1024;

pub(super) struct ClaudeRelay {
    /// Bytes for Claude Code's stdin; dropped to end it.
    input: Cell<Option<mpsc::UnboundedSender<Vec<u8>>>>,
    pace: Rc<Pace>,
}

#[derive(Default)]
struct Pace {
    on_the_way: Cell<usize>,
    taken: Notify,
}

impl ClaudeRelay {
    pub(super) fn start(pipes: ClaudePipes, out: Outbox) -> Self {
        let pace = Rc::new(Pace::default());
        let (input, queued) = mpsc::unbounded_channel();
        spawn(write_input(pipes.stdin, queued, out.clone()));
        spawn(read_output(pipes.stdout, pace.clone(), out.clone()));
        spawn(report_exit(pipes.exit, out));
        Self {
            input: Cell::new(Some(input)),
            pace,
        }
    }

    pub(super) fn input(&self, bytes: Vec<u8>) {
        let input = self.input.take();
        if let Some(input) = &input {
            let _ = input.send(bytes);
        }
        self.input.set(input);
    }

    pub(super) fn end_input(&self) {
        self.input.take();
    }

    /// The SDK took `bytes` of the output.
    pub(super) fn taken(&self, bytes: usize) {
        self.pace
            .on_the_way
            .set(self.pace.on_the_way.get().saturating_sub(bytes));
        self.pace.taken.notify_one();
    }
}

/// The adapter is gone: Claude Code's output is read to its end, so that nothing it writes blocks it.
impl Drop for ClaudeRelay {
    fn drop(&mut self) {
        self.pace.taken.notify_one();
    }
}

async fn write_input(mut stdin: ChildStdin, mut queued: mpsc::UnboundedReceiver<Vec<u8>>, out: Outbox) {
    while let Some(bytes) = queued.recv().await {
        let written = async {
            stdin.write_all(&bytes).await?;
            stdin.flush().await
        };
        let op = if written.await.is_ok() {
            "stdinWritten"
        } else {
            "stdinFailed"
        };
        out.message(&json!({ "op": op }));
    }
    let _ = stdin.shutdown().await;
}

async fn read_output(mut stdout: ChildOutput, pace: Rc<Pace>, out: Outbox) {
    let mut chunk = vec![0u8; CHUNK_BYTES];
    // A read that fails is the end of what Claude Code will say.
    while let Ok(n @ 1..) = stdout.read(&mut chunk).await {
        out.frame(frames::BYTES, chunk.get(..n).unwrap_or_default());
        pace.on_the_way.set(pace.on_the_way.get() + n);
        while pace.on_the_way.get() >= WINDOW_BYTES && !out.is_closed() {
            pace.taken.notified().await;
        }
    }
    out.message(&json!({ "op": "stdoutEnd" }));
}

async fn report_exit(exit: Promise<ProcessExit>, out: Outbox) {
    let ProcessExit { code, signal } = exit.await;
    out.message(&json!({ "op": "childExit", "code": code.map(exit_code), "signal": signal.map(Signal::as_str) }));
}
