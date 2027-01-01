//! `child_process.spawn`: a program started directly from an argument list, with pipes on its standard
//! streams and on the descriptors after them, and its own session when asked for.
//!
//! What Node does to a child and the standard library does not:
//!
//! - every signal has its default action, so a daemon started with `nohup` does not hand its ignored
//!   SIGHUP on;
//! - `detached` is `setsid`, not only a new process group;
//! - `stdio` may go past standard error. Such a pipe is a socket, open both ways;
//! - on Windows a child that is not `detached` ends with this process.
//!
//! [`everywhere`] has every other start of the daemon do the same but for the further pipes.
//!
//! The child's own descriptors above those are all closed at `exec`, because everything the daemon opens
//! is close-on-exec.

use std::cell::Cell;
use std::ffi::{OsStr, OsString};
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::rc::Rc;

use orrery_base::child_process::{NativeStart, required_env, start_natively};
use orrery_base::child_program::{ChildProgram, path_of};
use orrery_base::{InFlight, Promise};
use tokio::process::{ChildStderr, ChildStdin, ChildStdout};

#[cfg(unix)]
pub use tokio::net::UnixStream;

use crate::error::NodeError;

/// What one of the child's standard streams is.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ChildStream {
    #[default]
    Pipe,
    /// `/dev/null`.
    Ignore,
    Inherit,
}

impl From<ChildStream> for Stdio {
    fn from(stream: ChildStream) -> Stdio {
        match stream {
            ChildStream::Pipe => Stdio::piped(),
            ChildStream::Ignore => Stdio::null(),
            ChildStream::Inherit => Stdio::inherit(),
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct SpawnOptions {
    /// Default: this process's own.
    pub cwd: Option<PathBuf>,
    /// The whole environment of the child, which gets it sorted by name. Default: this process's own.
    pub env: Option<Vec<(OsString, OsString)>>,
    pub stdin: ChildStream,
    pub stdout: ChildStream,
    pub stderr: ChildStream,
    /// How many further pipes to give the child, on descriptors 3, 4 and so on. Unix only.
    pub extra_pipes: usize,
    /// Its own session and process group (`setsid`); on Windows its own console group.
    pub detached: bool,
    /// Show no console window on Windows.
    pub windows_hide: bool,
    /// On Windows join the arguments as they are, each already quoted as the program reads it.
    pub windows_verbatim_arguments: bool,
    /// Start it stopped before its first instruction, and in no job of this process's: the caller places
    /// it and then has it run (`hook_job`).
    #[cfg(windows)]
    pub suspended: bool,
}

/// How a child ended: `exit`'s `code` and `signal`. Both are `None` only if the system could not say.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChildExit {
    pub code: Option<i32>,
    pub signal: Option<i32>,
}

impl From<ExitStatus> for ChildExit {
    fn from(status: ExitStatus) -> Self {
        #[cfg(unix)]
        let signal = std::os::unix::process::ExitStatusExt::signal(&status);
        #[cfg(not(unix))]
        let signal = None;
        ChildExit {
            code: status.code(),
            signal,
        }
    }
}

/// A started child: its pipes, to be taken out, and its handle. Dropping it leaves the child running.
#[derive(Debug)]
pub struct ChildProcess {
    pub handle: ChildHandle,
    pub stdin: Option<ChildStdin>,
    pub stdout: Option<ChildStdout>,
    pub stderr: Option<ChildStderr>,
    /// The parent's ends of `extra_pipes`, descriptor 3 first.
    #[cfg(unix)]
    pub extra: Vec<UnixStream>,
}

/// The child itself, for whoever signals it or waits for it.
#[derive(Debug, Clone)]
pub struct ChildHandle {
    pid: u32,
    running: Rc<Cell<bool>>,
    exited: Promise<ChildExit>,
}

impl ChildHandle {
    pub fn pid(&self) -> u32 {
        self.pid
    }

    /// Resolves when the child has ended and been waited for. Its pipes may still hold output.
    pub fn exited(&self) -> Promise<ChildExit> {
        self.exited.clone()
    }

    /// How it ended, once it has.
    pub fn exit(&self) -> Option<ChildExit> {
        self.exited.peek()
    }

    /// `child.kill(signal)`: whether the signal was sent. Never signals another process that got the
    /// same id: the id is this child's until it has been waited for, and that is when `running` ends.
    pub fn kill(&self, signal: i32) -> bool {
        self.running.get() && crate::process::kill(self.pid as i32, signal).is_ok()
    }

    /// `process.kill(-child.pid, signal)`: the same to the process group a detached child leads. The
    /// caller decides when that is safe after the child has ended: while a member of the group lives, the
    /// id is not given out again.
    #[cfg(unix)]
    pub fn kill_group(&self, signal: i32) -> bool {
        crate::process::kill(-(self.pid as i32), signal).is_ok()
    }
}

/// Have `orrery_base`'s [`ChildProcess`](orrery_base::ChildProcess) and [`ExecFile`](orrery_base::ExecFile)
/// start their children with Node's signals and sessions too, and end them with this process on Windows.
/// The first thing the program does.
pub fn everywhere() {
    start_natively(NativeStart {
        before: prepare,
        after: |child| {
            #[cfg(windows)]
            end_with_this_process(child);
            #[cfg(unix)]
            let _ = child;
        },
    });
}

/// Start `file` with `args`. A bare name is looked up on the `PATH` of the child's environment. The error
/// is Node's: `spawn <file> ENOENT`.
pub fn spawn<A: AsRef<OsStr>>(
    file: impl AsRef<OsStr>,
    args: impl IntoIterator<Item = A>,
    options: SpawnOptions,
) -> Result<ChildProcess, NodeError> {
    let file = file.as_ref();
    let args: Vec<OsString> = args.into_iter().map(|arg| arg.as_ref().to_owned()).collect();
    refuse_nul(file, &args)?;
    let env = options.env.iter().flatten();
    let path = path_of(env.map(|(name, value)| (name.as_os_str(), value.as_os_str())));
    let cwd = options.cwd.as_deref().map(Path::as_os_str);
    let program = ChildProgram::find(file, cwd, path).map_err(|error| spawn_error(file, &error))?;
    let build = || {
        let mut command = command_of(&program, &args, &options);
        command
            .stdin(options.stdin)
            .stdout(options.stdout)
            .stderr(options.stderr);
        if let Some(cwd) = &options.cwd {
            command.current_dir(cwd);
        }
        if let Some(env) = &options.env {
            command
                .env_clear()
                .envs(required_env(env.iter().map(|(name, _)| name.as_os_str())))
                .envs(env.iter().map(|(name, value)| (name, value)));
        }
        command
    };
    let started = start(build, &options).map_err(|error| spawn_error(file, &error))?;
    let mut child = started.child;
    let pid = child.id().unwrap_or_default();
    let (stdin, stdout, stderr) = (child.stdin.take(), child.stdout.take(), child.stderr.take());
    let running = Rc::new(Cell::new(true));
    let alive = running.clone();
    let in_flight = InFlight::new();
    let exited = Promise::spawn(async move {
        let status = child.wait().await;
        drop(in_flight);
        // Still in the poll that reaped the child, so no signal can reach whoever gets its id next.
        alive.set(false);
        status.map_or(
            ChildExit {
                code: None,
                signal: None,
            },
            ChildExit::from,
        )
    });
    Ok(ChildProcess {
        handle: ChildHandle { pid, running, exited },
        stdin,
        stdout,
        stderr,
        #[cfg(unix)]
        extra: started.extra,
    })
}

/// The command that starts `program` with `args`. It writes them as Node does, but for those that on Windows are
/// written already.
#[cfg_attr(
    unix,
    expect(unused_variables, reason = "a program gets its arguments one by one here")
)]
fn command_of(program: &ChildProgram<'_>, args: &[OsString], options: &SpawnOptions) -> Command {
    #[cfg(windows)]
    if options.windows_verbatim_arguments {
        use std::os::windows::process::CommandExt;
        let mut command = program.command(std::iter::empty::<&OsStr>());
        for arg in args {
            command.raw_arg(arg);
        }
        return command;
    }
    program.command(args)
}

struct Started {
    child: tokio::process::Child,
    #[cfg(unix)]
    extra: Vec<UnixStream>,
}

/// Node's check of what C strings cannot hold, before it calls the system.
fn refuse_nul(file: &OsStr, args: &[OsString]) -> Result<(), NodeError> {
    let held = |text: &OsStr| text.as_encoded_bytes().contains(&0);
    let name = if held(file) {
        "file".to_owned()
    } else if let Some(at) = args.iter().position(|arg| held(arg)) {
        format!("args[{at}]")
    } else {
        return Ok(());
    };
    Err(NodeError::with_message(
        "ERR_INVALID_ARG_VALUE",
        "spawn",
        format!("The argument '{name}' must be a string without null bytes."),
    ))
}

/// Node names the file only for the failures it reports as an `error` event; it throws the others.
fn spawn_error(file: &OsStr, error: &io::Error) -> NodeError {
    let file = file.to_string_lossy();
    let code = crate::error::code_of(error);
    let syscall = match code {
        "EACCES" | "EAGAIN" | "EMFILE" | "ENFILE" | "ENOENT" => format!("spawn {file}"),
        _ => "spawn".to_owned(),
    };
    NodeError::with_message(code, &syscall, format!("{syscall} {code}")).on(file)
}

#[cfg(windows)]
fn start(build: impl Fn() -> Command, options: &SpawnOptions) -> io::Result<Started> {
    use std::os::windows::process::CommandExt;
    const DETACHED_PROCESS: u32 = 0x8;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x200;
    const CREATE_SUSPENDED: u32 = 0x4;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    if options.extra_pipes > 0 {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "pipes past standard error are for POSIX systems",
        ));
    }
    let mut command = build();
    let mut flags = 0;
    if options.detached {
        flags |= DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP;
    }
    if options.windows_hide {
        flags |= CREATE_NO_WINDOW;
    }
    if options.suspended {
        flags |= CREATE_SUSPENDED;
    }
    command.creation_flags(flags);
    let child = tokio::process::Command::from(command).spawn()?;
    if !options.detached && !options.suspended {
        end_with_this_process(&child);
    }
    Ok(Started { child })
}

#[cfg(windows)]
fn end_with_this_process(child: &tokio::process::Child) {
    if let Some(handle) = child.raw_handle() {
        // SAFETY: `child` keeps the handle open past this borrow.
        let handle = unsafe { std::os::windows::io::BorrowedHandle::borrow_raw(handle) };
        crate::windows::job::ends_with_this_process(&handle);
    }
}

/// The caller has set the flags of a detached child, and there are no signals.
#[cfg(windows)]
fn prepare(_: &mut Command, _detached: bool) {}

#[cfg(unix)]
use unix::{prepare, start};

#[cfg(unix)]
mod unix {
    use super::*;
    use std::fs::File;
    use std::os::fd::{AsFd, AsRawFd, OwnedFd, RawFd};
    use std::os::unix::net::UnixStream as StdUnixStream;
    use std::os::unix::process::CommandExt;

    /// The first descriptor after standard error.
    const FIRST: RawFd = 3;
    /// How the child says that one of its descriptors was taken while it was being started. `exec` and
    /// what comes before it never fail with it.
    const TAKEN: i32 = libc::EDEADLK;

    pub(super) fn start(build: impl Fn() -> Command, options: &SpawnOptions) -> io::Result<Started> {
        // One attempt is enough unless another thread closes and opens descriptors at the same moment.
        for _ in 0..1_000 {
            match attempt(build(), options) {
                Err(error) if error.raw_os_error() == Some(TAKEN) => std::thread::yield_now(),
                result => return result,
            }
        }
        attempt(build(), options)
    }

    /// The standard library would only take the child out of this process's group.
    pub(super) fn prepare(command: &mut Command, detached: bool) {
        let in_child = move || {
            reset_signals();
            if detached { own_session() } else { Ok(()) }
        };
        // SAFETY: the closure runs in the child between `fork` and `exec`. It calls only `sigaction` and
        // `setsid`, both async-signal-safe, and allocates nothing: an `io::Error` from an errno is an integer.
        unsafe { command.pre_exec(in_child) };
    }

    fn own_session() -> io::Result<()> {
        // SAFETY: takes no argument; async-signal-safe.
        let session = unsafe { libc::setsid() };
        if session < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    fn attempt(mut command: Command, options: &SpawnOptions) -> io::Result<Started> {
        let end = FIRST + options.extra_pipes as RawFd;
        let mut ours = Vec::with_capacity(options.extra_pipes);
        let mut theirs: Vec<OwnedFd> = Vec::with_capacity(options.extra_pipes);
        for _ in 0..options.extra_pipes {
            let (parent, child) = StdUnixStream::pair()?;
            parent.set_nonblocking(true)?;
            ours.push(parent);
            // Out of the way of the numbers they are copied to, so that no copy overwrites a source.
            theirs.push(rustix::io::fcntl_dupfd_cloexec(&child, end)?);
        }
        // The standard library learns that `exec` failed over a pipe of its own. Were that pipe on a number
        // the child copies onto, a failure would look like a start. So those numbers are all in use before
        // the pipe is made, and the child checks that nothing else has come there since.
        let _held = hold(end)?;
        let before: Option<Vec<Identity>> = (FIRST..end).map(identity).collect();
        let before = before.ok_or_else(|| io::Error::from_raw_os_error(TAKEN))?;
        let copies: Vec<(RawFd, RawFd)> = theirs.iter().map(AsRawFd::as_raw_fd).zip(FIRST..end).collect();
        let detached = options.detached;
        let prepare = move || {
            reset_signals();
            if detached {
                own_session()?;
            }
            for ((_, to), held) in copies.iter().zip(&before) {
                // Nothing there is as good as what was: the pipe is not. A kqueue, such as Tokio's, is not
                // inherited over `fork` on macOS, and it is often one of these numbers.
                if identity(*to).is_some_and(|now| now != *held) {
                    return Err(io::Error::from_raw_os_error(TAKEN));
                }
            }
            for (from, to) in &copies {
                // SAFETY: takes two integers; async-signal-safe. `to` holds nothing this child still uses:
                // it is free, or what the parent had there, which `exec` would close, and never the pipe
                // the standard library reports over, as just checked.
                let copied = unsafe { libc::dup2(*from, *to) };
                if copied < 0 {
                    return Err(io::Error::last_os_error());
                }
            }
            Ok(())
        };
        // SAFETY: the closure runs in the child between `fork` and `exec`. It calls only `sigaction`,
        // `setsid`, `fstat` and `dup2`, all async-signal-safe, reads memory it owns, and allocates nothing:
        // an `io::Error` from an errno is an integer.
        unsafe { command.pre_exec(prepare) };
        let child = tokio::process::Command::from(command).spawn()?;
        let extra = ours
            .into_iter()
            .map(UnixStream::from_std)
            .collect::<io::Result<Vec<_>>>()?;
        Ok(Started { child, extra })
    }

    /// Descriptors on every number from 3 up to `end` that was free.
    fn hold(end: RawFd) -> io::Result<Vec<OwnedFd>> {
        let mut held = Vec::new();
        if end == FIRST {
            return Ok(held);
        }
        let null = File::open("/dev/null")?;
        loop {
            let fd = rustix::io::fcntl_dupfd_cloexec(null.as_fd(), FIRST)?;
            if fd.as_raw_fd() >= end {
                return Ok(held);
            }
            held.push(fd);
        }
    }

    type Identity = (u64, u64);

    /// What an open descriptor is: its device and inode.
    fn identity(fd: RawFd) -> Option<Identity> {
        let mut stat = std::mem::MaybeUninit::<libc::stat>::uninit();
        // SAFETY: `stat` is writable memory of the size `fstat` fills in, and is read only when it said it did.
        let stat = unsafe {
            if libc::fstat(fd, stat.as_mut_ptr()) != 0 {
                return None;
            }
            stat.assume_init()
        };
        #[allow(clippy::unnecessary_cast)]
        Some((stat.st_dev as u64, stat.st_ino as u64))
    }

    /// Give every signal its default action, as libuv does. The standard library empties the mask.
    fn reset_signals() {
        for signal in 1..32 {
            if signal == libc::SIGKILL || signal == libc::SIGSTOP {
                continue;
            }
            // SAFETY: a zeroed `sigaction` with `SIG_DFL` is a valid action; async-signal-safe. An error
            // means that the number is no signal here, and there is nothing to reset.
            unsafe {
                let mut action: libc::sigaction = std::mem::zeroed();
                action.sa_sigaction = libc::SIG_DFL;
                libc::sigaction(signal, &action, std::ptr::null_mut());
            }
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::process::CommandExt;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    async fn local<T>(work: impl Future<Output = T>) -> T {
        tokio::task::LocalSet::new().run_until(work).await
    }

    fn sh(script: &str, options: SpawnOptions) -> ChildProcess {
        spawn("/bin/sh", ["-c", script], options).unwrap()
    }

    async fn text(mut from: impl tokio::io::AsyncRead + Unpin) -> String {
        let mut text = String::new();
        from.read_to_string(&mut text).await.unwrap();
        text
    }

    #[tokio::test]
    async fn pipes_past_standard_error_are_open_both_ways() {
        local(async {
            let mut child = sh(
                "read line <&3; echo \"3 $line\" >&3; read line <&4; echo \"4 $line\" >&4; exit 7",
                SpawnOptions {
                    extra_pipes: 2,
                    ..Default::default()
                },
            );
            let mut four = child.extra.pop().unwrap();
            let mut three = child.extra.pop().unwrap();
            four.write_all(b"b\n").await.unwrap();
            three.write_all(b"a\n").await.unwrap();
            assert_eq!(text(three).await, "3 a\n");
            assert_eq!(text(four).await, "4 b\n");
            assert_eq!(
                child.handle.exited().await,
                ChildExit {
                    code: Some(7),
                    signal: None
                }
            );
        })
        .await;
    }

    /// On macOS a kqueue is not inherited over `fork`, and Tokio's has one of these numbers: every start with
    /// such a pipe failed there. Here a step before ours leaves the numbers empty.
    #[tokio::test]
    async fn a_number_that_fork_leaves_empty_takes_its_pipe() {
        local(async {
            let options = SpawnOptions {
                extra_pipes: 2,
                ..Default::default()
            };
            let build = || {
                let mut command = Command::new("/bin/sh");
                command.args(["-c", "read line <&4; echo \"$line\" >&3"]);
                let empty = || {
                    for fd in [3, 4] {
                        // SAFETY: takes an integer; async-signal-safe. The numbers were in use when the standard
                        // library made its own pipe, so they are not that.
                        unsafe { libc::close(fd) };
                    }
                    Ok(())
                };
                // SAFETY: the closure calls only `close` and allocates nothing.
                unsafe { command.pre_exec(empty) };
                command
            };
            let mut started = start(build, &options).unwrap();
            let mut four = started.extra.pop().unwrap();
            four.write_all(b"through\n").await.unwrap();
            assert_eq!(text(started.extra.pop().unwrap()).await, "through\n");
            assert!(started.child.wait().await.unwrap().success());
        })
        .await;
    }

    #[tokio::test]
    async fn a_child_gets_no_other_descriptor() {
        local(async {
            let _open = std::fs::File::open("/dev/null").unwrap();
            let child = sh(
                "for fd in /dev/fd/*; do echo ${fd##*/}; done",
                SpawnOptions {
                    extra_pipes: 1,
                    ..Default::default()
                },
            );
            let listed = text(child.stdout.unwrap()).await;
            let mut listed: Vec<i32> = listed.split_whitespace().map(|fd| fd.parse().unwrap()).collect();
            // What the test program itself was handed goes on to a child, as from Node: the machines of GitHub
            // Actions start theirs with two such descriptors.
            // SAFETY: takes two integers.
            let handed = |fd: &i32| *fd > 3 && matches!(unsafe { libc::fcntl(*fd, libc::F_GETFD) }, 0);
            listed.retain(|fd| !handed(fd));
            listed.sort_unstable();
            assert_eq!(listed.iter().take(4).copied().collect::<Vec<_>>(), [0, 1, 2, 3]);
            // The one after them is the directory the shell reads.
            assert!(listed.len() <= 5, "{listed:?}");
        })
        .await;
    }

    #[tokio::test]
    async fn a_detached_child_leads_its_own_session_and_group() {
        local(async {
            let mut child = sh(
                "echo started; sleep 60 & wait",
                SpawnOptions {
                    detached: true,
                    ..Default::default()
                },
            );
            let mut line = [0; 64];
            let read = child.stdout.as_mut().unwrap().read(&mut line).await.unwrap();
            assert_eq!(&line[..read], b"started\n");
            let pid = rustix::process::Pid::from_raw(child.handle.pid() as i32);
            assert_eq!(rustix::process::getpgid(pid).ok(), pid);
            assert_eq!(rustix::process::getsid(pid).ok(), pid);
            assert!(child.handle.kill_group(libc::SIGKILL));
            assert_eq!(
                child.handle.exited().await,
                ChildExit {
                    code: None,
                    signal: Some(libc::SIGKILL)
                }
            );
            // `sleep` held the pipe too, and died with the group.
            assert_eq!(text(child.stdout.unwrap()).await, "");
        })
        .await;
    }

    /// The same for the starts of `orrery_base`, which has no such calls of its own.
    #[tokio::test]
    async fn every_other_start_is_as_nodes_once_told_so() {
        use orrery_base::{ChildProcess, ExecFailure, ExecFile, ExecFileError, SpawnOptions as BaseOptions};
        local(async {
            everywhere();
            crate::process::survive_file_limits();
            #[cfg(target_os = "linux")]
            for detached in [true, false] {
                let ids = "read _ _ _ _ group session _ < /proc/$$/stat; test $group = $$ && test $session = $$";
                let options = BaseOptions {
                    detached,
                    ..BaseOptions::default()
                };
                let child = ChildProcess::spawn("/bin/sh", &["-c", ids], &options).unwrap();
                assert_eq!(child.exited().await.code, Some(i32::from(!detached)));
            }
            // `execvp` gives a file without `#!` to the shell, which `posix_spawn` does not.
            let dir = std::env::temp_dir().join(format!("orrery-plain-{}", crate::crypto::random_uuid()));
            std::fs::create_dir(&dir).unwrap();
            // This process ignores the signal of a file that may not grow, and the child does not.
            let grows = format!("ulimit -f 0; echo x > {}/file; echo went on", dir.display());
            let error = ExecFile::new("/bin/bash", ["-c", &grows]).run().await.unwrap_err();
            assert_eq!(
                error.downcast_ref::<ExecFileError>().unwrap().failure,
                ExecFailure::Signalled
            );
            let script = dir.join("script");
            let script = script.to_str().unwrap();
            // Another process writes it, so that no child of another test holds it open for writing as it starts.
            let write = r#"echo 'echo "ran $1"' > "$0" && chmod 755 "$0""#;
            ExecFile::new("/bin/sh", ["-c", write, script]).run().await.unwrap();
            assert_eq!(
                ExecFile::new(script, ["here"]).run().await.unwrap().stdout,
                "ran here\n"
            );
            let child = ChildProcess::spawn(script, &["there"], &BaseOptions::default()).unwrap();
            assert_eq!(text(child.take_stdout().unwrap()).await, "ran there\n");
            std::fs::remove_dir_all(dir).unwrap();
        })
        .await;
    }

    #[tokio::test]
    async fn a_program_that_cannot_start_is_nodes_error_with_or_without_extra_pipes() {
        local(async {
            for extra_pipes in [0, 1, 4] {
                let options = SpawnOptions {
                    extra_pipes,
                    detached: true,
                    ..Default::default()
                };
                let error = spawn("no-such-program", ["x"], options.clone()).unwrap_err();
                assert_eq!(error.to_string(), "spawn no-such-program ENOENT");
                assert_eq!(error.code, "ENOENT");
                let error = spawn("/etc/passwd", [""; 0], options.clone()).unwrap_err();
                assert_eq!(error.to_string(), "spawn /etc/passwd EACCES");
                let error = spawn(
                    "/bin/sh",
                    [""; 0],
                    SpawnOptions {
                        cwd: Some("/no/such/directory".into()),
                        ..options
                    },
                )
                .unwrap_err();
                assert_eq!(error.to_string(), "spawn /bin/sh ENOENT");
            }
        })
        .await;
    }

    #[tokio::test]
    async fn the_environment_is_the_one_given_and_names_the_path() {
        local(async {
            let env = vec![("PATH".into(), "/usr/bin:/bin".into()), ("A".into(), "b c".into())];
            let child = spawn(
                "env",
                [""; 0],
                SpawnOptions {
                    env: Some(env),
                    ..Default::default()
                },
            )
            .unwrap();
            // The standard library sorts it.
            assert_eq!(text(child.stdout.unwrap()).await, "A=b c\nPATH=/usr/bin:/bin\n");
            let nowhere = SpawnOptions {
                env: Some(vec![("PATH".into(), "/nowhere".into())]),
                ..Default::default()
            };
            assert!(spawn("env", [""; 0], nowhere).is_err());
        })
        .await;
    }

    #[tokio::test]
    async fn an_ended_child_is_not_signalled_and_nul_is_refused() {
        local(async {
            let child = sh("exit 0", SpawnOptions::default());
            assert_eq!(child.handle.exit(), None);
            child.handle.exited().await;
            assert!(!child.handle.kill(0));
            assert!(child.handle.exit().is_some());
            let error = spawn("sh", ["a", "b\0"], SpawnOptions::default()).unwrap_err();
            assert_eq!(error.code, "ERR_INVALID_ARG_VALUE");
        })
        .await;
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_failed_start_is_seen_while_other_threads_open_and_close_files() {
        local(async {
            let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let busy: Vec<_> = (0..3)
                .map(|_| {
                    let stop = stop.clone();
                    std::thread::spawn(move || {
                        while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                            let files: Vec<_> = (0..4).map(|_| std::fs::File::open("/dev/null").unwrap()).collect();
                            drop(files);
                        }
                    })
                })
                .collect();
            for _ in 0..200 {
                let options = SpawnOptions {
                    extra_pipes: 3,
                    ..Default::default()
                };
                assert!(spawn("no-such-program", [""; 0], options.clone()).is_err());
            }
            stop.store(true, std::sync::atomic::Ordering::Relaxed);
            for thread in busy {
                thread.join().unwrap();
            }
        })
        .await;
    }
}
