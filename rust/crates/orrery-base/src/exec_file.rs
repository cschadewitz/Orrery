//! `promisify(execFile)`: run a program without a shell and collect what it prints.

use std::ffi::OsStr;
use std::fmt;
use std::future::Future;
use std::io;
use std::process::Stdio;
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWriteExt as _};
use tokio::process::Command;

use crate::child_process::{SpawnError, required_env, start};
use crate::child_program::{ChildProgram, path_of};
use crate::error::{OrreryError, Result};
use crate::in_flight::InFlight;

/// Node's `maxBuffer`: at most this many bytes on each of standard output and standard error.
const MAX_BUFFER: usize = 1024 * 1024;

/// A program to run. It sees this process's environment with `env` on top, and has no standard
/// input unless `stdin` gives it some.
#[derive(Clone, Debug)]
pub struct ExecFile {
    file: String,
    args: Vec<String>,
    cwd: Option<String>,
    clear_env: bool,
    env: Vec<(String, String)>,
    stdin: Option<Vec<u8>>,
    timeout: Option<Duration>,
    max_buffer: usize,
    windows_hide: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ExecOutput {
    pub stdout: String,
    pub stderr: String,
}

/// Why a program that `ExecFile` ran did not give a clean answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExecFailure {
    /// It ended with this code, which is not 0: `error.code`.
    Exited(i32),
    /// A signal ended it: `error.signal`.
    Signalled,
    /// It was still running at `timeout` and was killed: `error.killed`.
    TimedOut,
    /// It printed more than `maxBuffer` and was killed.
    TooLarge,
    /// It never started. The code is the system's, such as `ENOENT` for a missing program or a
    /// missing working directory.
    Spawn(&'static str),
}

/// The error `ExecFile::run` fails with: `error.downcast_ref::<ExecFileError>()`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExecFileError {
    pub failure: ExecFailure,
    pub message: String,
    /// What it printed before it failed.
    pub output: ExecOutput,
}

impl fmt::Display for ExecFileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ExecFileError {}

impl ExecFile {
    pub fn new(file: impl Into<String>, args: impl IntoIterator<Item = impl Into<String>>) -> Self {
        ExecFile {
            file: file.into(),
            args: args.into_iter().map(Into::into).collect(),
            cwd: None,
            clear_env: false,
            env: Vec::new(),
            stdin: None,
            timeout: None,
            max_buffer: MAX_BUFFER,
            windows_hide: false,
        }
    }

    #[must_use]
    pub fn cwd(mut self, cwd: impl Into<String>) -> Self {
        self.cwd = Some(cwd.into());
        self
    }

    /// Set one environment variable.
    #[must_use]
    pub fn env(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.env.push((name.into(), value.into()));
        self
    }

    /// Start from an empty environment instead of this process's own.
    #[must_use]
    pub fn clear_env(mut self) -> Self {
        self.clear_env = true;
        self
    }

    /// `child.stdin.end(input)`.
    #[must_use]
    pub fn stdin(mut self, input: impl Into<Vec<u8>>) -> Self {
        self.stdin = Some(input.into());
        self
    }

    /// Kill it when it runs longer. It gets SIGKILL, not Node's default SIGTERM: nobody reads what
    /// a program that ran out of time still does.
    #[must_use]
    pub fn timeout(mut self, after: Duration) -> Self {
        self.timeout = Some(after);
        self
    }

    #[must_use]
    pub fn max_buffer(mut self, bytes: usize) -> Self {
        self.max_buffer = bytes;
        self
    }

    /// `windowsHide: true`.
    #[must_use]
    pub fn windows_hide(mut self) -> Self {
        self.windows_hide = true;
        self
    }

    /// Run it to its end, whether or not the caller still waits. Fails with an
    /// [`ExecFileError`] unless it exits with code 0.
    pub fn run(self) -> impl Future<Output = Result<ExecOutput>> {
        crate::finish(async move { self.execute().await.map_err(OrreryError::foreign) })
    }

    async fn execute(self) -> std::result::Result<ExecOutput, ExecFileError> {
        let spawn_failed = |error: io::Error| {
            let error = SpawnError::new(&self.file, &error);
            ExecFileError {
                failure: ExecFailure::Spawn(error.code),
                message: error.to_string(),
                output: ExecOutput::default(),
            }
        };
        let _in_flight = InFlight::new();
        let started = self.command().and_then(|command| start(command, false));
        let mut child = started.map_err(spawn_failed)?;
        let (stdin, stdout, stderr) = (child.stdin.take(), child.stdout.take(), child.stderr.take());
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let write = async {
            if let (Some(mut stdin), Some(input)) = (stdin, &self.stdin) {
                // A program may end without reading its input.
                let _ = stdin.write_all(input).await;
                let _ = stdin.shutdown().await;
            }
            Ok(())
        };
        let read = async {
            tokio::try_join!(
                write,
                collect(stdout, &mut out, self.max_buffer, "stdout"),
                collect(stderr, &mut err, self.max_buffer, "stderr"),
            )?;
            Ok::<_, &'static str>(child.wait().await)
        };
        let ended = match self.timeout {
            Some(after) => tokio::time::timeout(after, read).await,
            None => Ok(read.await),
        };
        let output = |out: &[u8], err: &[u8]| ExecOutput {
            stdout: String::from_utf8_lossy(out).into_owned(),
            stderr: String::from_utf8_lossy(err).into_owned(),
        };
        let failure = match ended {
            Ok(Ok(Ok(status))) if status.success() => return Ok(output(&out, &err)),
            Ok(Ok(Ok(status))) => status.code().map_or(ExecFailure::Signalled, ExecFailure::Exited),
            Ok(Ok(Err(error))) => return Err(spawn_failed(error)),
            Ok(Err(stream)) => {
                stop(&mut child).await;
                return Err(ExecFileError {
                    failure: ExecFailure::TooLarge,
                    message: format!("{stream} maxBuffer length exceeded"),
                    output: output(&out, &err),
                });
            }
            Err(_) => {
                stop(&mut child).await;
                ExecFailure::TimedOut
            }
        };
        let output = output(&out, &err);
        let command = std::iter::once(&self.file)
            .chain(&self.args)
            .map(String::as_str)
            .collect::<Vec<_>>()
            .join(" ");
        Err(ExecFileError {
            failure,
            message: format!("Command failed: {command}\n{}", output.stderr),
            output,
        })
    }

    fn command(&self) -> io::Result<Command> {
        let path = path_of(self.env.iter().map(|(name, value)| (name.as_ref(), value.as_ref())));
        let cwd = self.cwd.as_deref().map(OsStr::new);
        let program = ChildProgram::find(self.file.as_ref(), cwd, path)?;
        let mut command = Command::from(program.command());
        command.args(&self.args);
        // An empty one is this process's own.
        if let Some(cwd) = self.cwd.as_ref().filter(|cwd| !cwd.is_empty()) {
            command.current_dir(cwd);
        }
        if self.clear_env {
            command.env_clear();
            command.envs(required_env(self.env.iter().map(|(name, _)| name.as_ref())));
        }
        command.envs(self.env.iter().map(|(name, value)| (name, value)));
        command.stdin(if self.stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        });
        command.stdout(Stdio::piped()).stderr(Stdio::piped());
        #[cfg(windows)]
        if self.windows_hide {
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            command.creation_flags(CREATE_NO_WINDOW);
        }
        Ok(command)
    }
}

async fn stop(child: &mut tokio::process::Child) {
    // It may have ended by itself in the meantime.
    let _ = child.start_kill();
    let _ = child.wait().await;
}

/// Read to the end, or fail with the stream's name once it holds more than `max` bytes.
async fn collect(
    stream: Option<impl AsyncRead + Unpin>,
    into: &mut Vec<u8>,
    max: usize,
    name: &'static str,
) -> std::result::Result<(), &'static str> {
    let Some(mut stream) = stream else { return Ok(()) };
    let mut chunk = vec![0; 64 * 1024];
    loop {
        // A pipe that cannot be read has ended, as for Node.
        let read = stream.read(&mut chunk).await.unwrap_or(0);
        if read == 0 {
            return Ok(());
        }
        into.extend_from_slice(&chunk[..read]);
        if into.len() > max {
            into.truncate(max);
            return Err(name);
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    fn sh(script: &str) -> ExecFile {
        ExecFile::new("sh", ["-c", script])
    }

    async fn fail(program: ExecFile) -> ExecFileError {
        let error = program.run().await.unwrap_err();
        error.downcast_ref::<ExecFileError>().unwrap().clone()
    }

    #[tokio::test]
    async fn gives_what_the_program_printed() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let output = sh("cat; pwd; echo \"$ONE${HOME-none}\" >&2")
                    .cwd("/")
                    .clear_env()
                    .env("ONE", "1")
                    .stdin("in ")
                    .run()
                    .await
                    .unwrap();
                assert_eq!((&*output.stdout, &*output.stderr), ("in /\n", "1none\n"));
                assert_eq!(
                    sh("printf 1234567890").max_buffer(10).run().await.unwrap().stdout,
                    "1234567890"
                );
            })
            .await;
    }

    /// The messages are what Node 22 gives for the same programs.
    #[tokio::test]
    async fn fails_as_exec_file_does() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let error = fail(sh("echo out; echo no >&2; exit 3")).await;
                assert_eq!(error.failure, ExecFailure::Exited(3));
                assert_eq!(
                    error.message,
                    "Command failed: sh -c echo out; echo no >&2; exit 3\nno\n"
                );
                assert_eq!(error.output.stdout, "out\n");
                let missing = ExecFile::new("orrery-no-such-program", ["a"]);
                assert_eq!(fail(missing).await.message, "spawn orrery-no-such-program ENOENT");
                let nowhere = fail(sh("true").cwd("/no/such/directory")).await;
                assert_eq!(
                    (nowhere.failure, &*nowhere.message),
                    (ExecFailure::Spawn("ENOENT"), "spawn sh ENOENT")
                );
                let killed = fail(sh("kill -9 $$")).await;
                assert_eq!(
                    (killed.failure, &*killed.message),
                    (ExecFailure::Signalled, "Command failed: sh -c kill -9 $$\n")
                );
                let large = fail(sh("yes").max_buffer(10)).await;
                assert_eq!(large.failure, ExecFailure::TooLarge);
                assert_eq!(large.message, "stdout maxBuffer length exceeded");
                assert_eq!(large.output.stdout, "y\ny\ny\ny\ny\n");
            })
            .await;
    }

    #[tokio::test]
    async fn does_not_wait_past_the_timeout_for_what_the_program_started() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let started = std::time::Instant::now();
                let slow = fail(sh("echo hi; sleep 20 & sleep 20").timeout(Duration::from_millis(100))).await;
                assert_eq!(slow.failure, ExecFailure::TimedOut);
                assert_eq!(slow.output.stdout, "hi\n");
                assert!(started.elapsed() < Duration::from_secs(10));
            })
            .await;
    }
}
