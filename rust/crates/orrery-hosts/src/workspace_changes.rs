//! Which files of a run's workspace git calls changed or untracked since a commit (#2544, incubating
//! flag `remote-files`), asked on the host the workspace is on. Names only.
//!
//! **The repository is not trusted.** An agent can write `.git/config`, and git runs programs that a
//! configuration names: a file system monitor, hooks, a diff, textconv or filter driver, a pager, a
//! credential helper. Orrery's other git calls switch those off by name (`CONTAINED` in the engine).
//! Here the repository's configuration is not loaded at all: git is given a folder of its own as
//! `GIT_DIR`, made for this one call, with a configuration that names no program, and only the
//! repository's index and objects. Of its configuration two switches are read as true or false
//! (`core.fileMode`, `core.symlinks`), from that one file, without includes. The person's own ignore
//! file is honored; nothing else of the machine's or the person's configuration is.
//!
//! - Submodules are not looked into: git would load their configuration.
//! - No lock is taken and the index is not refreshed. So a file whose size or time differs from the
//!   index is listed without a look at its contents, and one rewritten with the same bytes is listed
//!   too. For a file as new as the index git itself reads it, to tell.
//! - A renamed file is listed under its new name, and a deleted one is not listed.
//!
//! - Unless `root_may_be_link`, a folder that is a link is `Gone`, as it is for a look. The shell can only
//!   ask for the folder by name, so this is checked once the script is in it and is best effort: who
//!   replaces the folder at that moment can have names from elsewhere listed. Names are all there is
//!   here, and whoever lists them looks at each (`workspace_look.rs`) before it says anything of it.
//!
//! The same `sh` script runs on this machine and over SSH. Its input stays open while it is wanted:
//! when that ends, because of a limit here or a lost connection, it stops git and removes its folder.

use std::time::Duration;

use orrery_base::child_process::{ChildStdin, SpawnError, read_chunks};
use orrery_base::{ChildProcess, Result, Signal, SpawnOptions};
use orrery_contracts::agents::{ChangesGap, WorkspaceChanges, WorkspaceChangesRequest};
use tokio::io::AsyncReadExt as _;
use tokio::time::{Instant, sleep, timeout};

use crate::ssh_file_bytes::position;

/// Starts the script with these arguments on the host, with its input and output here.
pub type StartScript<'a> = &'a dyn Fn(&str, &[&str]) -> std::result::Result<ChildProcess, SpawnError>;

const TIMEOUT_MS: u64 = 20_000;
const MAX_BYTES: u64 = 64 * 1024 * 1024;
/// How long the script has to clean up after its input ended.
const STOP: Duration = Duration::from_secs(2);
const MARK: &[u8] = b"\norrery-changes\n";

/// Writes `MARK`, so that whatever a login shell printed before is passed over; then names, each
/// ended by NUL, and between them words, each written as an empty name and then the word.
const SCRIPT: &str = include_str!("workspace_changes.sh");

/// On this machine.
pub fn here(script: &str, args: &[&str]) -> std::result::Result<ChildProcess, SpawnError> {
    let args = [&["-c", script, "orrery"], args].concat();
    ChildProcess::spawn("sh", &args, &SpawnOptions::default())
}

/// The script while it runs. Let go of early, it is stopped as at a limit: its input ends, and it has
/// a moment to clean up.
struct Running {
    child: ChildProcess,
    stdin: Option<ChildStdin>,
}

impl Drop for Running {
    fn drop(&mut self) {
        self.stdin = None;
        if self.child.is_running() {
            let child = self.child.clone();
            orrery_base::async_local::spawn(async move {
                if timeout(STOP, child.exited()).await.is_err() {
                    child.kill(Signal::KILL);
                }
            });
        }
    }
}

/// Gives each file's name to `name`, in no order and possibly twice; `None` for one that is not text.
pub async fn workspace_changes(
    request: &WorkspaceChangesRequest,
    name: &dyn Fn(Option<&str>),
    start: StartScript<'_>,
) -> Result<WorkspaceChanges> {
    if !is_commit_id(&request.base) {
        let detail = "not a commit id".to_owned();
        return Ok(WorkspaceChanges::Failed { detail });
    }
    let link = if request.root_may_be_link { "link" } else { "" };
    let child = match start(SCRIPT, &[&request.root, &request.base, link]) {
        Ok(child) => child,
        Err(error) if error.is_event() => {
            let detail = error.to_string();
            return Ok(WorkspaceChanges::Failed { detail });
        }
        Err(error) => return Err(error.into()),
    };
    let stdin = child.take_stdin();
    let mut running = Running { child, stdin };
    let stderr_ended = read_chunks(running.child.take_stderr(), |_| {});
    let exited = running.child.exited();
    // Its `close`, not only its exit.
    let closed = async {
        stderr_ended.await;
        exited.await
    };
    tokio::pin!(closed);
    let limit = sleep(Duration::from_millis(request.timeout_ms.unwrap_or(TIMEOUT_MS)));
    tokio::pin!(limit);

    let mut stdout = running.child.take_stdout();
    let mut open = stdout.is_some();
    let mut chunk = vec![0; 64 * 1024];
    let mut said = Said::to(name);
    let mut bytes = 0;
    let mut stopped = None;
    let mut killed = false;
    let exit = loop {
        let next = async {
            match &mut stdout {
                Some(stdout) if open => stdout.read(&mut chunk).await,
                _ => std::future::pending().await,
            }
        };
        let stop = tokio::select! {
            read = next => match read {
                Ok(0) | Err(_) => {
                    open = false;
                    None
                }
                Ok(_) if stopped.is_some() => None,
                Ok(n) => {
                    bytes += n as u64;
                    let too_much = bytes > request.max_bytes.unwrap_or(MAX_BYTES);
                    if !too_much {
                        said.take(&chunk[..n]);
                    }
                    too_much.then_some(ChangesGap::Size)
                }
            },
            exit = &mut closed, if !open => break exit,
            () = &mut limit, if !killed => {
                if stopped.is_some() {
                    running.child.kill(Signal::KILL);
                    killed = true;
                }
                Some(ChangesGap::Time)
            }
        };
        if let Some(why) = stop.filter(|_| stopped.is_none()) {
            stopped = Some(why);
            running.stdin = None;
            limit.as_mut().reset(Instant::now() + STOP);
        }
    };
    if let Some(why) = stopped {
        return Ok(WorkspaceChanges::Listed { gaps: vec![why] });
    }
    let last = said.words.last().map(Vec::as_slice);
    Ok(match last {
        Some(b"gone") => WorkspaceChanges::Gone,
        Some(b"no-git") => WorkspaceChanges::NoGit,
        Some(b"end") => WorkspaceChanges::Listed { gaps: said.gaps() },
        _ => {
            let code = exit
                .exit_code()
                .map_or_else(|| "null".to_owned(), |code| code.to_string());
            let detail = format!("the script ended with {code}");
            WorkspaceChanges::Failed { detail }
        }
    })
}

fn is_commit_id(text: &str) -> bool {
    matches!(text.len(), 40 | 64) && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// The script's output, taken a piece at a time. Holds no more of it than one unfinished name.
struct Said<'a> {
    name: &'a dyn Fn(Option<&str>),
    rest: Vec<u8>,
    marked: bool,
    is_word: bool,
    words: Vec<Vec<u8>>,
    /// A name was a repository's.
    nested: bool,
}

impl<'a> Said<'a> {
    fn to(name: &'a dyn Fn(Option<&str>)) -> Self {
        Said {
            name,
            rest: Vec::new(),
            marked: false,
            is_word: false,
            words: Vec::new(),
            nested: false,
        }
    }

    fn take(&mut self, chunk: &[u8]) {
        let mut data = std::mem::take(&mut self.rest);
        // An unfinished name has no NUL, so only what is new is searched for one.
        let mut searched = data.len();
        data.extend_from_slice(chunk);
        let mut from = 0;
        if !self.marked {
            let Some(at) = position(&data, MARK) else {
                self.rest = data.split_off(data.len().saturating_sub(MARK.len()));
                return;
            };
            self.marked = true;
            from = at + MARK.len();
            searched = from;
        }
        while let Some(length) = data[searched..].iter().position(|byte| *byte == 0) {
            let to = searched + length;
            self.part(&data[from..to]);
            from = to + 1;
            searched = from;
        }
        self.rest = data.split_off(from);
    }

    fn part(&mut self, part: &[u8]) {
        if self.is_word {
            self.words.push(part.to_owned());
            self.is_word = false;
        } else if part.is_empty() {
            self.is_word = true;
        } else if part.ends_with(b"/") && std::str::from_utf8(part).is_ok() {
            // git names a repository in an untracked folder by that folder, and looks no further.
            self.nested = true;
        } else {
            (self.name)(std::str::from_utf8(part).ok());
        }
    }

    fn gaps(&self) -> Vec<ChangesGap> {
        let mut gaps = Vec::new();
        let worded = self.words.iter().filter_map(|word| match word.as_slice() {
            b"changed" => Some(ChangesGap::Changed),
            b"untracked" => Some(ChangesGap::Untracked),
            b"nested" => Some(ChangesGap::Nested),
            _ => None,
        });
        for gap in self.nested.then_some(ChangesGap::Nested).into_iter().chain(worded) {
            if !gaps.contains(&gap) {
                gaps.push(gap);
            }
        }
        gaps
    }
}
