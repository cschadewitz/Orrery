//! Regular expressions over text an agent wrote (#2467). One that backtracks badly can run for years,
//! and no thread can be stopped from outside, so each test runs in a process of its own that is ended
//! when its time is up: Orrery's program under a hidden argument ([`EVAL_PATTERNS_ARGUMENT`]), in an
//! empty environment. Where Node has a worker thread, this has that process.
//!
//! It is asked over its standard input, one pattern at a time, and answers with one byte each. It ends
//! when that input does, also in the middle of a pattern, so nothing is left behind by a daemon that
//! was killed.

use std::io::{Read, Write};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::process::ExitCode;
use std::sync::mpsc::sync_channel;
use std::time::Duration;

use orrery_base::child_process::{ChildOutput, ChildProcess, ChildStdin, Signal, SpawnOptions, Stdio};
use orrery_js::regexp::RegExp;
use orrery_js::string;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::time::{Instant, timeout, timeout_at};

/// What the patterns of one grader may use. An expression can ask for many, so each has a bound and so
/// has the sum.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EvalPatternLimits {
    /// One pattern over one text.
    pub timeout_ms: u64,
    /// All of a grader's patterns, starting the process and what the grader does between them included.
    /// It is checked before each pattern: evaluating an expression is synchronous and is not interrupted.
    pub total_ms: u64,
    /// Patterns tried.
    pub tests: usize,
    /// Characters of text and pattern, over every test.
    pub chars: usize,
}

pub const EVAL_PATTERN_LIMITS: EvalPatternLimits = EvalPatternLimits {
    timeout_ms: 2_000,
    total_ms: 5_000,
    tests: 100,
    chars: 32 * 1024 * 1024,
};

/// Why a pattern gave no answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PatternProblem {
    TimedOut,
    TooMuch,
    Invalid,
    Failed,
}

/// The argument that makes Orrery's program try patterns. `main` hands over to [`eval_patterns_main`] on
/// it before it does anything else.
pub const EVAL_PATTERNS_ARGUMENT: &str = "__eval-patterns";

/// The program that tries the patterns, and the arguments that make it do so.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EvalPatternProgram {
    pub file: String,
    pub args: Vec<String>,
}

impl EvalPatternProgram {
    /// This very program, whose file `exec_path` is (`orrery_sys::process::exec_path`).
    pub fn own(exec_path: &str) -> Self {
        EvalPatternProgram {
            file: exec_path.to_owned(),
            args: vec![EVAL_PATTERNS_ARGUMENT.to_owned()],
        }
    }
}

/// Said once the process runs.
const READY: u8 = b'r';
const MATCHES: u8 = b'y';
const DOES_NOT_MATCH: u8 = b'n';
const INVALID: u8 = b'i';
const FAILED: u8 = b'f';

/// The most memory the process may take, where the system can be told. A matcher that backtracks keeps
/// each place it may have to go back to.
#[cfg(target_os = "linux")]
const MEMORY_BYTES: u64 = 512 * 1024 * 1024;

/// The process that is running, between two patterns.
struct Worker {
    child: ChildProcess,
    input: ChildStdin,
    output: ChildOutput,
}

impl Worker {
    async fn stop(self) {
        self.child.kill(Signal::KILL);
        self.child.exited().await;
    }

    async fn answer(&mut self) -> std::io::Result<u8> {
        self.output.read_u8().await
    }

    async fn ask(&mut self, pattern: &str, text: &str, ignore_case: bool) -> std::io::Result<u8> {
        let mut head = [0; HEAD_BYTES];
        head[0] = ignore_case.into();
        head[1..5].copy_from_slice(&(pattern.len() as u32).to_le_bytes());
        head[5..].copy_from_slice(&(text.len() as u32).to_le_bytes());
        self.input.write_all(&head).await?;
        self.input.write_all(pattern.as_bytes()).await?;
        self.input.write_all(text.as_bytes()).await?;
        self.input.flush().await?;
        self.answer().await
    }
}

/// Tests patterns one at a time, for one grader after another. The process starts with the first one;
/// [`close`](Self::close) ends it.
pub struct PatternTester {
    program: Option<EvalPatternProgram>,
    limits: EvalPatternLimits,
    worker: Option<Worker>,
    deadline: Instant,
    tests: usize,
    chars: usize,
}

impl PatternTester {
    /// Without a `program` no pattern can be tried.
    pub fn new(program: Option<EvalPatternProgram>, limits: EvalPatternLimits) -> Self {
        PatternTester {
            program,
            limits,
            worker: None,
            deadline: Instant::now() + Duration::from_millis(limits.total_ms),
            tests: 0,
            chars: 0,
        }
    }

    /// Start the next grader's allowance.
    pub fn next_grader(&mut self) {
        self.deadline = Instant::now() + Duration::from_millis(self.limits.total_ms);
        self.tests = 0;
        self.chars = 0;
    }

    /// Whether `pattern` matches somewhere in `text`, or why that cannot be told.
    pub async fn test(&mut self, pattern: &str, text: &str, ignore_case: bool) -> Result<bool, PatternProblem> {
        self.tests += 1;
        self.chars = self
            .chars
            .saturating_add(string::len(pattern))
            .saturating_add(string::len(text));
        // A length has to fit where it is sent.
        let sent = u32::try_from(pattern.len()).and(u32::try_from(text.len()));
        if self.tests > self.limits.tests || self.chars > self.limits.chars || sent.is_err() {
            return Err(PatternProblem::TooMuch);
        }
        // Not kept while it is asked: whoever stops waiting for the answer leaves nothing for the next one.
        let mut worker = match self.worker.take() {
            Some(worker) => worker,
            None => self.start().await?,
        };
        let one = Duration::from_millis(self.limits.timeout_ms);
        let left = one.min(self.deadline.saturating_duration_since(Instant::now()));
        if left.is_zero() {
            self.worker = Some(worker);
            return Err(PatternProblem::TimedOut);
        }
        let problem = match timeout(left, worker.ask(pattern, text, ignore_case)).await {
            Ok(Ok(answer @ (MATCHES | DOES_NOT_MATCH))) => {
                self.worker = Some(worker);
                return Ok(answer == MATCHES);
            }
            Ok(Ok(INVALID)) => {
                self.worker = Some(worker);
                return Err(PatternProblem::Invalid);
            }
            Ok(_) => PatternProblem::Failed,
            Err(_) => PatternProblem::TimedOut,
        };
        // One that is still busy, or gone, is of no use to the next pattern.
        worker.stop().await;
        Err(problem)
    }

    pub async fn close(&mut self) {
        if let Some(worker) = self.worker.take() {
            worker.stop().await;
        }
    }

    /// The process once it runs, so a slow start counts against the grader and not the pattern.
    async fn start(&self) -> Result<Worker, PatternProblem> {
        let program = self.program.as_ref().ok_or(PatternProblem::Failed)?;
        let options = SpawnOptions {
            env: Some(Vec::new()),
            stderr: Stdio::Ignore,
            windows_hide: true,
            ..SpawnOptions::default()
        };
        let child = ChildProcess::spawn(&program.file, &program.args, &options).map_err(|_| PatternProblem::Failed)?;
        let (Some(input), Some(output)) = (child.take_stdin(), child.take_stdout()) else {
            child.kill(Signal::KILL);
            return Err(PatternProblem::Failed);
        };
        let mut worker = Worker { child, input, output };
        let problem = match timeout_at(self.deadline, worker.answer()).await {
            Ok(Ok(READY)) => return Ok(worker),
            Ok(_) => PatternProblem::Failed,
            Err(_) => PatternProblem::TimedOut,
        };
        worker.stop().await;
        Err(problem)
    }
}

// --------------------------------------------------------- in the process

/// The flags, and how many bytes the pattern and the text take.
const HEAD_BYTES: usize = 9;

struct Ask {
    pattern: String,
    text: String,
    ignore_case: bool,
}

impl Ask {
    fn read(input: &mut impl Read) -> Option<Ask> {
        let mut head = [0; HEAD_BYTES];
        input.read_exact(&mut head).ok()?;
        let [flags, a, b, c, d, rest @ ..] = head;
        let mut string = |length: [u8; 4]| {
            let mut bytes = vec![0; u32::from_le_bytes(length) as usize];
            input.read_exact(&mut bytes).ok()?;
            String::from_utf8(bytes).ok()
        };
        Some(Ask {
            pattern: string([a, b, c, d])?,
            text: string(rest)?,
            ignore_case: flags != 0,
        })
    }

    fn answer(&self) -> u8 {
        let tried = catch_unwind(AssertUnwindSafe(|| {
            match RegExp::new(&self.pattern, if self.ignore_case { "i" } else { "" }) {
                Ok(pattern) if pattern.test(&self.text) => MATCHES,
                Ok(_) => DOES_NOT_MATCH,
                Err(_) => INVALID,
            }
        }));
        tried.unwrap_or(FAILED)
    }
}

/// The `main` of the process.
pub fn eval_patterns_main() -> ExitCode {
    std::panic::set_hook(Box::new(|_| {}));
    #[cfg(target_os = "linux")]
    {
        use rustix::process::{Resource, Rlimit, setrlimit};
        let limit = Rlimit {
            current: Some(MEMORY_BYTES),
            maximum: Some(MEMORY_BYTES),
        };
        // Without it the time limit still holds.
        let _ = setrlimit(Resource::Data, limit);
    }
    let (asks, asked) = sync_channel::<Ask>(0);
    std::thread::spawn(move || {
        let mut input = std::io::stdin().lock();
        while let Some(ask) = Ask::read(&mut input)
            && asks.send(ask).is_ok()
        {}
        // Nobody waits any more for what is being matched.
        std::process::exit(0)
    });
    let mut output = std::io::stdout().lock();
    let mut say = |answer: u8| output.write_all(&[answer]).and_then(|()| output.flush()).is_ok();
    if say(READY) {
        while let Ok(ask) = asked.recv()
            && say(ask.answer())
        {}
    }
    ExitCode::SUCCESS
}
