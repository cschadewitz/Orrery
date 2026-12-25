//! The process an agent runs as Orrery's pre-tool hook (#704, #705): the daemon's own program, started
//! as `<daemon> __claude-pre-tool-hook [--codex] <context file>`, with the tool call on stdin; and, when
//! a Claude session starts, as its runtime attestation:
//! `<daemon> __claude-pre-tool-hook --attest <context file>`.
//!
//! Everything it decides is in [`run_claude_pre_tool_hook`]; this only moves bytes. Every way it can
//! go wrong ends in exit 2, which Claude Code treats as a block: stdin larger than the limit
//! (refused as soon as the count passes it, before anything is parsed), a read error, or a panic.
//!
//! [`OutputGuard`] comes first, before anything else runs: it keeps everything but the answer off
//! stdout, and makes every way out other than the answer exit 2.
//!
//! When the agent keeps tool-call telemetry (#1000), the line that records the answer is not
//! written by this process at all. Once the answer has been handed to the OS, the hook hands the line
//! to a detached recorder (this same program, run as `--record-telemetry`, with the line on its
//! stdin and no other stream of the hook's) and leaves without waiting for it: a stalled spool
//! holds only the recorder, never the hook or whatever waits for it to exit. Whether the line was
//! written changes nothing about the answer.
//!
//! In the TypeScript this is packages/agents/src/bin/claude-pre-tool-hook.ts, a Node program beside the
//! daemon, and bin/hook-output-guard.ts. Orrery installs the hook only on Linux
//! (`native_tool_hook_session`), so on Windows it does nothing but block.

use crate::claude_pre_tool_hook::ClaudePreToolHookResult;

/// The daemon's hidden first argument that makes it the hook.
pub const PRE_TOOL_HOOK_ENTRY: &str = "__claude-pre-tool-hook";

/// After [`PRE_TOOL_HOOK_ENTRY`] and before a name from [`FAIL_CLOSED_CHECKS`]: fail that way.
pub(crate) const FAIL: &str = "--fail";

/// How much of the program's output the fail-closed line around it reads (`codex_fail_closed_line`), in
/// bytes. Orrery's answers are far shorter; anything longer is cut there, and a cut answer is never an
/// allow.
pub const CODEX_HOOK_OUTPUT_LIMIT: usize = 4096;

/// One way for a program to fail that the fail-closed line must block (`check_codex_fail_closed_line`).
#[cfg_attr(
    not(unix),
    expect(dead_code, reason = "only a hook program that decides can fail these ways")
)]
pub(crate) struct FailClosedCheck {
    pub name: &'static str,
    exit_code: i32,
    stdout: &'static str,
    stderr: &'static str,
}

const fn check(name: &'static str, exit_code: i32, stdout: &'static str, stderr: &'static str) -> FailClosedCheck {
    FailClosedCheck {
        name,
        exit_code,
        stdout,
        stderr,
    }
}

const PAST_THE_LIMIT: [u8; 2 * CODEX_HOOK_OUTPUT_LIMIT] = [b'x'; 2 * CODEX_HOOK_OUTPUT_LIMIT];

pub(crate) const FAIL_CLOSED_CHECKS: [FailClosedCheck; 5] = [
    check("crash", 1, "", "TypeError: x\n"),
    check("quiet exit 2", 2, "", ""),
    check("exit 0 with output", 0, "{}\n", ""),
    check("a block in another form", 2, "", "Denied by Orrery: x\nmore\n"),
    check("output past the limit", 0, PAST_THE_LIMIT_TEXT, ""),
];

const PAST_THE_LIMIT_TEXT: &str = match std::str::from_utf8(&PAST_THE_LIMIT) {
    Ok(text) => text,
    Err(_) => "",
};

/// Be the hook and leave, when this process was started as one. The first thing `main` does.
pub fn run_if_asked() {
    let mut args = std::env::args_os().skip(1);
    if args.next().is_some_and(|entry| entry == PRE_TOOL_HOOK_ENTRY) {
        run(&args.map(|arg| arg.to_string_lossy().into_owned()).collect::<Vec<_>>())
    }
}

#[cfg(unix)]
pub use unix::OutputGuard;
#[cfg(unix)]
use unix::run;

#[cfg(not(unix))]
fn run(_: &[String]) -> ! {
    use std::io::Write as _;
    let refused = blocked("the hook does not run on this system");
    let _ = std::io::stderr().write_all(refused.stderr.as_bytes());
    std::process::exit(refused.exit_code)
}

fn blocked(why: &str) -> ClaudePreToolHookResult {
    ClaudePreToolHookResult::block(format!("Blocked by Orrery: {why}.\n"))
}

#[cfg(unix)]
mod unix {
    use std::io::{self, Read as _, Write as _};
    use std::os::fd::{AsFd, OwnedFd};
    use std::panic;
    use std::process::exit;
    use std::sync::atomic::{AtomicI32, Ordering};
    use std::thread;
    use std::time::Duration;

    use orrery_js::json::{from_value, parse, stringify};
    use orrery_model::HookTelemetryLine;
    use orrery_sys::spawn::{ChildStream, SpawnOptions, spawn};
    use rustix::fs::{OFlags, fcntl_getfl, fcntl_setfl};
    use rustix::io::{FdFlags, fcntl_dupfd_cloexec, fcntl_setfd};
    use rustix::pipe::pipe;
    use rustix::process::getppid;
    use rustix::stdio;
    use serde::{Deserialize, Serialize};
    use tokio::io::AsyncWriteExt as _;
    use tokio::task::LocalSet;

    use super::{FAIL, FAIL_CLOSED_CHECKS, PRE_TOOL_HOOK_ENTRY, blocked};
    use crate::claude_pre_tool_hook::{
        CLAUDE_PRE_TOOL_FRAME_LIMIT, ClaudePreToolHookResult, HookError, claude_pre_tool_hook_failure,
        run_claude_pre_tool_hook, run_claude_runtime_attestation,
    };
    use crate::hook_telemetry::{HookTelemetryTarget, record_hook_telemetry};

    /// The longest a detached recorder lives: a spool that never answers holds it no longer.
    const RECORDER_DEADLINE: Duration = Duration::from_secs(2);
    /// The most a recorder reads: one target and one line, which is at most 8 KiB.
    const RECORDER_INPUT_LIMIT: usize = 64 * 1024;
    const RECORD_TELEMETRY: &str = "--record-telemetry";

    pub fn run(args: &[String]) -> ! {
        match args {
            [flag, ..] if flag == RECORD_TELEMETRY => record_telemetry(),
            [flag, name] if flag == FAIL => fail(name),
            _ => {}
        }
        let Ok(guard) = OutputGuard::install() else { exit(BLOCK) };
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build();
        let result = match (&runtime, read_input()) {
            (_, Ok(None)) => blocked("tool call is too large to check"),
            (Ok(runtime), Ok(Some(input))) => LocalSet::new().block_on(runtime, answer_to(args, &input)),
            (Err(_), _) | (_, Err(_)) => claude_pre_tool_hook_failure(&HookError::Internal),
        };
        // The answer first, whole: nothing below starts until both of its streams have been handed
        // to the OS.
        guard.answer(&result);
        // Only then the telemetry line, handed off: this process does not wait for it to be written.
        if let (Ok(runtime), Some((target, line))) = (&runtime, result.telemetry) {
            LocalSet::new().block_on(runtime, hand_off_telemetry(Record { target, line }));
        }
        exit(result.exit_code)
    }

    async fn answer_to(args: &[String], input: &str) -> ClaudePreToolHookResult {
        if args.first().is_some_and(|flag| flag == "--attest") {
            // The hook's parent is the Claude Code process that ran it.
            let parent = getppid().map_or(0, |pid| pid.as_raw_nonzero().get().unsigned_abs());
            return run_claude_runtime_attestation(args, input, parent).await;
        }
        run_claude_pre_tool_hook(args, input).await
    }

    /// Stdin, or `None` the moment it passes the limit: a partial frame is never decided.
    fn read_input() -> io::Result<Option<String>> {
        read_up_to(CLAUDE_PRE_TOOL_FRAME_LIMIT)
    }

    fn read_up_to(limit: usize) -> io::Result<Option<String>> {
        let mut input = Vec::new();
        io::stdin().lock().take(limit as u64 + 1).read_to_end(&mut input)?;
        Ok((input.len() <= limit).then(|| String::from_utf8_lossy(&input).into_owned()))
    }

    #[derive(Serialize, Deserialize)]
    struct Record {
        target: HookTelemetryTarget,
        line: HookTelemetryLine,
    }

    /// The recorder: writes the one line it is given and leaves, by `RECORDER_DEADLINE` at the
    /// latest. Nobody reads its output or exit code; a bad input is dropped.
    fn record_telemetry() -> ! {
        let watchdog = thread::Builder::new().spawn(|| {
            thread::sleep(RECORDER_DEADLINE);
            exit(0)
        });
        if watchdog.is_ok()
            && let Ok(Some(input)) = read_up_to(RECORDER_INPUT_LIMIT)
            && let Some(record) = parse(&input).ok().and_then(|input| from_value::<Record>(input).ok())
        {
            record_hook_telemetry(&record.target, &record.line);
        }
        exit(0)
    }

    /// Hand the line to a detached recorder and do not wait for it: it shares none of the hook's
    /// streams, is not waited on, and the line (at most 8 KiB, far under a pipe's buffer) is in the
    /// pipe before this returns.
    async fn hand_off_telemetry(record: Record) {
        let Ok(program) = std::env::current_exe() else { return };
        let options = SpawnOptions {
            stdin: ChildStream::Pipe,
            stdout: ChildStream::Ignore,
            stderr: ChildStream::Ignore,
            detached: true,
            ..SpawnOptions::default()
        };
        // Any failure to start it drops the line.
        let recorder = spawn(program, [PRE_TOOL_HOOK_ENTRY, RECORD_TELEMETRY], options);
        if let Some(mut stdin) = recorder.ok().and_then(|recorder| recorder.stdin) {
            let _ = stdin.write_all(stringify(&record).as_bytes()).await;
        }
    }

    /// Fail the way the named check does, for `check_codex_fail_closed_line`. The guard is not
    /// installed: the line around this program is what is checked.
    fn fail(name: &str) -> ! {
        let Some(check) = FAIL_CLOSED_CHECKS.iter().find(|check| check.name == name) else {
            exit(1)
        };
        write_whole(stdio::stdout(), check.stdout);
        write_whole(stdio::stderr(), check.stderr);
        exit(check.exit_code)
    }

    /// All of `text`, or as much as the reader takes: a write that fails cannot be retried, and the
    /// exit code already says what the answer was.
    fn write_whole(to: impl AsFd, text: &str) {
        let mut left = text.as_bytes();
        while !left.is_empty() {
            match rustix::io::write(&to, left) {
                Ok(0) => break,
                Ok(written) => left = left.get(written..).unwrap_or_default(),
                Err(rustix::io::Errno::INTR) => {}
                Err(_) => break,
            }
        }
    }

    const BLOCK: i32 = 2;
    const UNANSWERED: i32 = -1;
    /// The answer's exit code, once there is one.
    static ANSWER: AtomicI32 = AtomicI32::new(UNANSWERED);

    /// The hook process's only way out (#704). Installed first, before anything else runs, so that
    /// nothing but the hook's own answer can reach the agent:
    ///
    /// - A write to stdout from anywhere else (a dependency's `println!`, a stray debug line)
    ///   is kept off stdout and turns the answer into a block. Claude Code reads stdout that is
    ///   not JSON, with exit 0, as plain text and lets the call through, so text the hook did not
    ///   mean to print must never get there.
    /// - Leaving by any other road than `answer` (an `exit(0)` somewhere, a panic, running out of
    ///   work) exits 2 with a reason on stderr, which blocks. An exit 0 with nothing printed is an
    ///   allow, so it must only ever come from `answer`; and Codex lets an exit 2 with an empty
    ///   stderr through, so a block always says why.
    pub struct OutputGuard {
        /// The process's real stdout. Descriptor 1 is the pipe `strays` reads.
        stdout: OwnedFd,
        strays: OwnedFd,
    }

    impl OutputGuard {
        pub fn install() -> io::Result<Self> {
            orrery_sys::process::answer_at_exit(leave);
            let told = panic::take_hook();
            panic::set_hook(Box::new(move |info| {
                told(info);
                exit(BLOCK)
            }));
            // As Node opens them: whoever started the hook may have left its ends non-blocking.
            wait_on(stdio::stdin());
            wait_on(stdio::stdout());
            wait_on(stdio::stderr());
            let stdout = fcntl_dupfd_cloexec(stdio::stdout(), 3)?;
            let (strays, sink) = pipe()?;
            for end in [&strays, &sink] {
                fcntl_setfd(end, FdFlags::CLOEXEC)?;
                // A write past the pipe's room fails, which for `println!` is a panic, and so a block.
                fcntl_setfl(end, fcntl_getfl(end)? | OFlags::NONBLOCK)?;
            }
            stdio::dup2_stdout(&sink)?;
            Ok(Self { stdout, strays })
        }

        /// Answer the agent: the one road out that can exit 0. The exit code is set at once, and both
        /// answers have been handed to the OS when this returns, so whatever runs after it, and
        /// however the process then ends, cannot cut the answer short.
        pub fn answer(self, result: &ClaudePreToolHookResult) {
            // What was printed without a newline is still in this process.
            let flushed = io::stdout().flush();
            let mut stray = [0];
            // Nothing there is EAGAIN: the pipe's writing end, descriptor 1, is open.
            let nothing = rustix::io::read(&self.strays, &mut stray) == Err(rustix::io::Errno::AGAIN);
            if flushed.is_err() || !nothing {
                ANSWER.store(BLOCK, Ordering::SeqCst);
                let untrusted = blocked("the hook printed something besides its answer, so its answer is not trusted");
                return write_whole(stdio::stderr(), &untrusted.stderr);
            }
            ANSWER.store(result.exit_code, Ordering::SeqCst);
            write_whole(&self.stdout, &result.stdout);
            write_whole(stdio::stderr(), &result.stderr);
        }
    }

    fn wait_on(stream: impl AsFd) {
        if let Ok(flags) = fcntl_getfl(&stream)
            && flags.contains(OFlags::NONBLOCK)
        {
            let _ = fcntl_setfl(&stream, flags - OFlags::NONBLOCK);
        }
    }

    /// The code the process ends with, whatever ended it.
    fn leave() -> i32 {
        match ANSWER.load(Ordering::SeqCst) {
            UNANSWERED => {
                // Codex lets a call through on an exit 2 with nothing on stderr, so a block always says why.
                write_whole(stdio::stderr(), &blocked("the hook stopped before it answered").stderr);
                BLOCK
            }
            code => code,
        }
    }
}
