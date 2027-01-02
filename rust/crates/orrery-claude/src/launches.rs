//! Which processes on this machine belong to one local Claude Code launch, and what a daemon that crashed
//! left running (#1954, #1953). Linux only: everything here is read from `/proc`, and on any other system
//! nothing is marked, recorded or swept.
//!
//! **The marker.** Claude Code runs every Bash command in a session and process group of its own, so killing
//! Claude Code's group ends Claude Code and leaves its commands. Each launch therefore carries a random token
//! in its environment ([`CLAUDE_SDK_LAUNCH_VARIABLE`], as on an SSH host, `remote`), which what it starts
//! inherits: a stop that takes everything signals each process whose environment holds that token, read again
//! right before the signal. A process that was given another environment is not found.
//!
//! **Not permitted to read.** Linux refuses the environment of another user's process, and of one of Orrery's
//! own user that is protected (some sandbox helpers are). Such a process counts as outside the launch only on
//! other evidence ([`outside`]); without it, it may be one of the launch's, and the launch is not confirmed
//! gone.
//!
//! **Unknown is not gone.** A read that fails for any other reason (no file descriptor left, an I/O error)
//! says nothing about the process. It is reported as unknown: nothing is signalled, nothing is confirmed as
//! stopped, and the record is kept for the next start.
//!
//! **Pids.** Orrery reads a process's identity and then signals its pid, as two operations. Reading right
//! before the signal leaves very little time for the process to exit and its pid to be given to another one,
//! but does not rule that out.
//!
//! **The record.** Nothing ends Claude Code when Orrery's own process dies without closing it. One file per
//! running launch, `<token>.json`, names Claude Code's process and Orrery's, each by pid and start time, with
//! the boot and pid namespace they were read in. It is removed once the process has exited.
//! [`stop_left_claude_code`] reads them when a daemon starts: where Orrery's process is gone and Claude Code's
//! is still that very process, carrying that token, Claude Code is stopped as a normal close stops it (#1951):
//! what it started is not signalled.

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::Duration;

use futures_util::future::join_all;
use orrery_base::child_process::Signal;
use orrery_base::{Json, Logger, json, node_path};
use orrery_js::json;
use orrery_sys::fs::{WriteOptions, sync};
use orrery_sys::{NodeError, SysResult, process};
use tokio::time::{Instant, sleep};

use crate::remote::CLAUDE_SDK_LAUNCH_VARIABLE;

/// How long a leftover Claude Code gets to exit after SIGTERM, and again after SIGKILL.
const LEFT_STOP: Duration = Duration::from_secs(2);
const LEFT_POLL: Duration = Duration::from_millis(25);
/// How often a kill reads the processes of a launch again, at most.
const PASSES: usize = 10;
/// The most readings of the process list one look takes. Who waits for an answer looks again
/// (`host_grants::confirm_claude_sdk_stopped`).
const READINGS: usize = 20;

/// Whether processes can be told apart by what `/proc` says of them.
const READABLE: bool = cfg!(target_os = "linux");

/// One process: its pid and its start time in clock ticks since boot, so a reused pid is another process.
#[derive(Clone, Debug, PartialEq)]
struct ProcessId {
    pid: i64,
    start: String,
}

/// `/^\d+$/`
fn is_digits(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit())
}

/// A fresh launch token, or `None` where nothing could read it back.
pub fn claude_launch_token() -> Option<String> {
    READABLE.then(crate::remote::claude_sdk_remote_token)
}

/// What reading a `/proc/<pid>` file says once that process is gone.
fn is_gone(error: &NodeError) -> bool {
    error.is("ENOENT") || error.is("ESRCH")
}

/// `process.kill`: a number that is no pid is an error of the call and names nobody.
fn signal(pid: i64, signal: i32) -> SysResult<()> {
    let Ok(pid) = i32::try_from(pid) else {
        return Err(NodeError::of("ERR_INVALID_ARG_TYPE", "kill"));
    };
    process::kill(pid, signal)
}

struct Stat {
    /// A zombie: it has exited, and only its parent has not read that yet.
    exited: bool,
    parent: i64,
    /// In clock ticks since boot.
    start: String,
    kernel_thread: bool,
    /// Whether it was started with an empty environment, which is not the same as having none at the moment.
    bare: bool,
}
/// `PF_KTHREAD` in the kernel's `include/linux/sched.h`.
const KERNEL_THREAD: u64 = 0x0020_0000;

fn read_proc(pid: i64, file: &str) -> SysResult<Vec<u8>> {
    #[cfg(test)]
    if let Some(given) = tests::invented(pid, file) {
        return given;
    }
    sync::read_file(format!("/proc/{pid}/{file}"))
}

/// What `/proc/<pid>/stat` says of a process.
enum StatFound {
    Stat(Stat),
    /// There is none that runs.
    Gone,
    Unknown,
}

fn stat_of(pid: i64) -> StatFound {
    match read_stat(pid) {
        StatFound::Stat(stat) if stat.exited => StatFound::Gone,
        found => found,
    }
}

/// The same, with a zombie as the process it was. `Gone` is then only a pid that no process has.
fn read_stat(pid: i64) -> StatFound {
    let stat = match read_proc(pid, "stat") {
        Ok(stat) => stat,
        Err(error) if !is_gone(&error) => return StatFound::Unknown,
        // `/proc` can hide other users' processes, so the kernel is asked as well.
        Err(_) => {
            return match signal(pid, 0) {
                Err(error) if error.is("ESRCH") => StatFound::Gone,
                _ => StatFound::Unknown,
            };
        }
    };
    parsed_stat(&stat)
}

fn parsed_stat(stat: &[u8]) -> StatFound {
    // The command name can hold anything, a closing bracket included: fields count from the last one.
    let name_end = stat.iter().rposition(|byte| *byte == b')').map_or(1, |at| at + 2);
    let rest = String::from_utf8_lossy(stat.get(name_end..).unwrap_or_default());
    let fields: Vec<&str> = rest.split(' ').collect();
    let number = |at: usize| fields.get(at).copied().filter(|field| is_digits(field));
    let (Some(parent), Some(flags), Some(start)) = (number(1), number(6), number(19)) else {
        return StatFound::Unknown;
    };
    let (Ok(parent), Ok(flags)) = (parent.parse(), flags.parse::<u64>()) else {
        return StatFound::Unknown;
    };
    StatFound::Stat(Stat {
        exited: matches!(fields.first(), Some(&"Z" | &"X")),
        parent,
        start: start.to_owned(),
        kernel_thread: flags & KERNEL_THREAD != 0,
        // `env_start` and `env_end`, where its environment is in memory: both 0 while it has none.
        bare: number(48).is_some_and(|end| end != "0" && number(47) == Some(end)),
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Looked {
    Runs,
    Gone,
    Unknown,
}

/// Whether that very process still runs. Its pid with another start time is another process.
fn look(p: &ProcessId) -> Looked {
    match stat_of(p.pid) {
        StatFound::Gone => Looked::Gone,
        StatFound::Unknown => Looked::Unknown,
        StatFound::Stat(now) if now.start == p.start => Looked::Runs,
        StatFound::Stat(_) => Looked::Gone,
    }
}

/// The launch token in a process's environment.
enum TokenFound {
    Token(Vec<u8>),
    None,
    /// It exited.
    Gone,
    /// It has no environment now: it is starting another program, whose environment can hold the token, or is
    /// exiting.
    Between,
    /// Orrery may not read it.
    Denied,
    Unknown,
}

fn token_of(pid: i64) -> TokenFound {
    match read_proc(pid, "environ") {
        Ok(environment) if environment.is_empty() => match stat_of(pid) {
            StatFound::Gone => TokenFound::Gone,
            StatFound::Unknown => TokenFound::Unknown,
            StatFound::Stat(stat) if stat.kernel_thread || stat.bare => TokenFound::None,
            StatFound::Stat(_) => TokenFound::Between,
        },
        Ok(environment) => {
            let prefix = format!("{CLAUDE_SDK_LAUNCH_VARIABLE}=");
            let mut entries = environment.split(|byte| *byte == 0);
            let token = entries.find_map(|entry| entry.strip_prefix(prefix.as_bytes()));
            token.map_or(TokenFound::None, |token| TokenFound::Token(token.to_owned()))
        }
        Err(error) if is_gone(&error) => TokenFound::Gone,
        Err(error) if error.is("EACCES") || error.is("EPERM") => TokenFound::Denied,
        Err(_) => TokenFound::Unknown,
    }
}

fn carries(pid: i64, token: &str) -> bool {
    matches!(token_of(pid), TokenFound::Token(found) if found == token.as_bytes())
}

/// One launch: its token, and when its Claude Code started, where that could be read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClaudeLaunch {
    pub token: String,
    pub start: Option<String>,
}

/// When a process just started began, for [`ClaudeLaunch`].
pub fn claude_launch_start(pid: u32) -> Option<String> {
    if !READABLE {
        return None;
    }
    match stat_of(i64::from(pid)) {
        StatFound::Stat(stat) => Some(stat.start),
        StatFound::Gone | StatFound::Unknown => None,
    }
}

/// Orrery's process, its ancestors and init. When a parent exits, Linux gives its children to one of their
/// own ancestors, or to init. So the parent of a process of the launch is another process of the launch or one
/// of these. `None` when a read failed.
fn adopters() -> Option<HashSet<i64>> {
    let mut found = HashSet::from([1]);
    let mut pid = i64::from(process::pid());
    while pid > 1 && found.insert(pid) {
        let StatFound::Stat(stat) = stat_of(pid) else {
            return None;
        };
        pid = stat.parent;
    }
    Some(found)
}

/// Whether the first of two start times is earlier. The kernel writes them as 64-bit numbers.
fn earlier(start: &str, than: &str) -> bool {
    matches!((start.parse::<u64>(), than.parse::<u64>()), (Ok(start), Ok(than)) if start < than)
}

/// Whether there is evidence, without its environment, that a process is none of this launch's: it has
/// exited; it is a kernel thread; it started before the launch's Claude Code; or its parent is not one a
/// process of the launch can have, and is itself outside, or belongs to another launch.
fn outside(pid: i64, launch: &ClaudeLaunch, adopting: Option<&HashSet<i64>>, depth: usize) -> bool {
    let stat = match stat_of(pid) {
        StatFound::Gone => return true,
        StatFound::Unknown => return false,
        StatFound::Stat(stat) => stat,
    };
    if stat.kernel_thread || launch.start.as_ref().is_some_and(|start| earlier(&stat.start, start)) {
        return true;
    }
    // 0 is a parent in another pid namespace, which says nothing here.
    if adopting.is_none_or(|adopting| adopting.contains(&stat.parent)) || stat.parent == 0 || depth >= 64 {
        return false;
    }
    match token_of(stat.parent) {
        TokenFound::Token(token) if token == launch.token.as_bytes() => return false,
        TokenFound::Token(_) => {}
        _ if !outside(stat.parent, launch, adopting, depth + 1) => return false,
        _ => {}
    }
    // Still its parent, so what was read above was that process, and not another one given its pid.
    match stat_of(pid) {
        StatFound::Gone => true,
        StatFound::Unknown => false,
        StatFound::Stat(again) => again.start == stat.start && again.parent == stat.parent,
    }
}

/// The processes of a launch that a reading of the process list found.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ClaudeLaunchProcesses {
    pub pids: Vec<i64>,
    /// False when there may be others.
    pub complete: bool,
}

/// What one listed process is to a launch.
enum Listed {
    OfLaunch,
    Other,
    /// It exited, or its pid changed hands, while it was read, so that this listing may lack something it
    /// started.
    Again,
    Unknown,
}

/// Reads one listed process. `known` has the processes an earlier reading ruled out, and the zombies it met,
/// whose children were all there before this listing. Each is there by pid and start time, and read again: a
/// pid alone may be another process's by now.
fn reading(
    pid: i64,
    launch: &ClaudeLaunch,
    adopting: &mut Option<Option<HashSet<i64>>>,
    known: &mut HashMap<i64, String>,
) -> Listed {
    let before = match read_stat(pid) {
        StatFound::Gone => return Listed::Again,
        StatFound::Unknown => return Listed::Unknown,
        StatFound::Stat(stat) => stat,
    };
    if before.kernel_thread || known.get(&pid) == Some(&before.start) {
        return Listed::Other;
    }
    if before.exited {
        known.insert(pid, before.start);
        return Listed::Again;
    }
    match token_of(pid) {
        // No second look at whose environment that was: only finding none has to be proved, and a kill reads
        // it again.
        TokenFound::Token(token) if token == launch.token.as_bytes() => return Listed::OfLaunch,
        TokenFound::Token(_) | TokenFound::None => {}
        TokenFound::Gone | TokenFound::Between => return Listed::Again,
        TokenFound::Denied if outside(pid, launch, adopting.get_or_insert_with(adopters).as_ref(), 0) => {}
        TokenFound::Denied | TokenFound::Unknown => return Listed::Unknown,
    }
    // Still the same process, so what was read above was its own, not that of another one given its pid.
    match read_stat(pid) {
        StatFound::Stat(after) if after.start == before.start => {
            known.insert(pid, before.start);
            // One that exited meanwhile may have started something after the listing.
            if after.exited { Listed::Again } else { Listed::Other }
        }
        StatFound::Stat(_) | StatFound::Gone => Listed::Again,
        StatFound::Unknown => Listed::Unknown,
    }
}

/// The processes running now that carry this launch's token; Orrery's own is never one of them. `complete` is
/// false when there may be others: a read failed, or was refused for a process that nothing shows to be
/// outside the launch.
///
/// A process that exits between the listing and its read can leave a child that is not in that listing.
/// Finding none therefore counts only for a listing of which every process was still there when it was read.
/// So that a reading can succeed on a machine where processes start and exit all the time, it begins with
/// those that the last listing did not have, which are the likeliest to exit soon.
pub fn claude_launch_processes(launch: &ClaudeLaunch) -> ClaudeLaunchProcesses {
    listed_launch_processes(|| sync::readdir("/proc"), launch)
}

fn listed_launch_processes(list: impl Fn() -> SysResult<Vec<String>>, launch: &ClaudeLaunch) -> ClaudeLaunchProcesses {
    let own = i64::from(process::pid());
    let mut known = HashMap::new();
    let mut last = HashSet::new();
    for _ in 0..READINGS {
        let Ok(names) = list() else { break };
        let pids = names.iter().rev().filter(|name| is_digits(name));
        let listed: Vec<i64> = pids
            .filter_map(|name| name.parse().ok())
            .filter(|pid| *pid != own)
            .collect();
        let mut found = ClaudeLaunchProcesses {
            pids: Vec::new(),
            // Init is always there: one that is not listed means that `/proc` hides other users' processes.
            complete: names.iter().any(|name| name == "1"),
        };
        let mut again = false;
        let mut adopting = None;
        // Only an order: each one listed is read.
        let (before, new): (Vec<i64>, Vec<i64>) = listed.iter().partition(|pid| last.contains(*pid));
        for pid in new.into_iter().chain(before) {
            match reading(pid, launch, &mut adopting, &mut known) {
                Listed::OfLaunch => found.pids.push(pid),
                Listed::Other => {}
                Listed::Again => again = true,
                Listed::Unknown => found.complete = false,
            }
        }
        if !found.pids.is_empty() || !found.complete || !again {
            return found;
        }
        last = listed.into_iter().collect();
    }
    ClaudeLaunchProcesses::default()
}

/// SIGKILL every process of this launch. A process can start another while the list is read, so it is read
/// again until a pass finds none, for a bounded number of passes; one with a failed read is tried once more.
pub fn kill_claude_launch(launch: &ClaudeLaunch) {
    for pass in 0..PASSES {
        let found = claude_launch_processes(launch);
        if found.pids.is_empty() && (found.complete || pass > 0) {
            return;
        }
        for pid in found.pids {
            if carries(pid, &launch.token) {
                // An error: gone in the meantime, or not Orrery's to signal.
                let _ = send(pid, Signal::KILL);
            }
        }
    }
}

fn send(pid: i64, sent: Signal) -> SysResult<()> {
    match sent.number() {
        Some(number) => signal(pid, number),
        None => Err(NodeError::of("ERR_UNKNOWN_SIGNAL", "kill")),
    }
}

/// Where a pid means something: this boot, and this pid namespace.
#[derive(PartialEq)]
struct Place {
    boot: String,
    pid_namespace: String,
}

fn here() -> Option<Place> {
    let boot = sync::read_text("/proc/sys/kernel/random/boot_id").ok()?;
    Some(Place {
        boot: orrery_js::string::trim(&boot).to_owned(),
        pid_namespace: sync::readlink("/proc/self/ns/pid").ok()?,
    })
}

/// A launch that was just started.
pub struct StartedClaudeLaunch<'a> {
    pub token: &'a str,
    pub pid: u32,
    pub agent_id: &'a str,
}

/// The record of a running launch.
#[must_use = "the record stays until it is told to go"]
#[derive(Default)]
pub struct RecordedClaudeLaunch {
    file: Option<String>,
}

impl RecordedClaudeLaunch {
    /// Remove the record.
    pub fn forget(&self) {
        let Some(file) = &self.file else { return };
        remove(file);
        remove(&format!("{file}.new"));
    }
}

/// `rmSync(path, { force: true })`. A record that stays, of a process that is gone, is dropped by the next sweep.
fn remove(path: &str) {
    let _ = sync::unlink(path);
}

/// Record a launch in `dir`, before anything else runs once it is started. The answer removes the record. A
/// record that cannot be written costs only the cleanup after a crash, never the launch: it is logged.
pub fn record_claude_launch(dir: &str, launch: &StartedClaudeLaunch<'_>, logger: &dyn Logger) -> RecordedClaudeLaunch {
    let unrecorded = |error: &str| {
        logger.warn(
            "Orrery could not record this Claude Code; if Orrery crashes, it is not stopped at the next start",
            json!({ "agentId": launch.agent_id, "error": error }),
        );
    };
    let place = here();
    let claude = stat_of(i64::from(launch.pid));
    let owner = stat_of(i64::from(process::pid()));
    let (Some(place), StatFound::Stat(claude), StatFound::Stat(owner)) = (place, &claude, owner) else {
        // Exited already: there is nothing to leave behind.
        if !matches!(claude, StatFound::Gone) {
            unrecorded("a read of /proc failed");
        }
        return RecordedClaudeLaunch::default();
    };
    let record = json!({
        "version": 1,
        "agentId": launch.agent_id,
        "boot": place.boot,
        "pidNamespace": place.pid_namespace,
        "claude": { "pid": launch.pid, "start": claude.start },
        "owner": { "pid": process::pid(), "start": owner.start },
    });
    let file = node_path::join(&[dir, &format!("{}.json", launch.token)]);
    let written = || -> SysResult<()> {
        let partial = format!("{file}.new");
        sync::mkdir_all_mode(dir, 0o700)?;
        let private = WriteOptions {
            mode: 0o600,
            ..WriteOptions::default()
        };
        sync::write_file_with(&partial, json::stringify(&record), private)?;
        sync::rename(&partial, &file)
    };
    if let Err(error) = written() {
        unrecorded(error.code);
    }
    RecordedClaudeLaunch { file: Some(file) }
}

struct LaunchRecord {
    agent_id: String,
    place: Place,
    /// Claude Code's own process, never one it started.
    claude: ProcessId,
    /// The Orrery process that started it.
    owner: ProcessId,
}

/// `Number.MAX_SAFE_INTEGER`
const MAX_SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;

fn process_id(value: Option<&Json>) -> Option<ProcessId> {
    let value = value?;
    let pid = value.get("pid")?.as_f64()?;
    let start = value.get("start")?.as_str()?;
    // Never 0, 1 or a negative number, which would name a group or everything.
    let valid = pid.fract() == 0.0 && pid > 1.0 && pid <= MAX_SAFE_INTEGER && is_digits(start);
    valid.then(|| ProcessId {
        pid: pid as i64,
        start: start.to_owned(),
    })
}

fn launch_record(text: &str) -> Option<LaunchRecord> {
    let record = json::parse(text).ok()?;
    let text = |name: &str| record.get(name).and_then(Json::as_str).map(str::to_owned);
    if record.get("version")?.as_f64() != Some(1.0) {
        return None;
    }
    Some(LaunchRecord {
        agent_id: text("agentId")?,
        place: Place {
            boot: text("boot")?,
            pid_namespace: text("pidNamespace")?,
        },
        claude: process_id(record.get("claude"))?,
        owner: process_id(record.get("owner"))?,
    })
}

/// The token a record's file is named for.
fn recorded_token(name: &str) -> Option<&str> {
    let token = name.strip_suffix(".json")?;
    let hex = |byte: u8| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte);
    (token.len() == 32 && token.bytes().all(hex)).then_some(token)
}

/// Whether that very process is seen to be gone in time; not being able to tell is not that.
async fn gone_in_time(p: &ProcessId) -> bool {
    let end = Instant::now() + LEFT_STOP;
    while look(p) != Looked::Gone {
        if Instant::now() >= end {
            return false;
        }
        sleep(LEFT_POLL).await;
    }
    true
}

/// What a sweep did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LeftClaudeCode {
    pub stopped: usize,
    pub left: usize,
}

struct Sweep {
    dir: String,
    logger: Rc<dyn Logger>,
    stopped: Cell<usize>,
    left: Cell<usize>,
}

impl Sweep {
    fn untold(&self, about: Json) {
        self.left.set(self.left.get() + 1);
        self.logger.warn(
            "Orrery could not tell whether an Orrery process left a Claude Code running; it stopped nothing",
            about,
        );
    }

    async fn look_at(&self, name: &str, token: &str, place: &Place) {
        let path = node_path::join(&[&self.dir, name]);
        let text = match sync::read_text(&path) {
            Ok(text) => text,
            Err(error) if error.is("ENOENT") => return remove(&path),
            Err(_) => return self.untold(json!({ "records": 1 })),
        };
        // Another boot's processes are all gone; a file that is no record names none.
        let record = match launch_record(&text) {
            Some(record) if record.place.boot == place.boot => record,
            _ => return remove(&path),
        };
        // Pids mean something else in another container that shares this store.
        if record.place.pid_namespace != place.pid_namespace {
            return;
        }
        let claude = &record.claude;
        let about = || json!({ "agentId": record.agent_id, "pid": claude.pid });
        match look(&record.owner) {
            Looked::Runs => return,
            Looked::Unknown => return self.untold(about()),
            Looked::Gone => {}
        }
        // Read right before the signal; see "Pids" above for what that leaves.
        let stop =
            |sent: Signal| look(claude) == Looked::Runs && carries(claude.pid, token) && send(claude.pid, sent).is_ok();
        if !stop(Signal::TERM) {
            return match look(claude) {
                Looked::Gone => remove(&path),
                Looked::Runs | Looked::Unknown => self.untold(about()),
            };
        }
        if !gone_in_time(claude).await {
            stop(Signal::KILL);
        }
        if gone_in_time(claude).await {
            remove(&path);
            self.stopped.set(self.stopped.get() + 1);
            self.logger.warn(
                "stopped a Claude Code that an Orrery process left running when it ended without closing it",
                about(),
            );
        } else {
            self.left.set(self.left.get() + 1);
            self.logger.warn(
                "Orrery could not stop a Claude Code left running by an Orrery process that ended",
                about(),
            );
        }
    }
}

/// Stop each Claude Code recorded in `dir` whose Orrery process is gone, and log what was stopped. A launch of
/// an Orrery process still running, or one recorded in another container, is left alone. So is one that Orrery
/// cannot tell about: it gets no signal, its record is kept, and that is logged.
pub async fn stop_left_claude_code(dir: &str, logger: Rc<dyn Logger>) -> LeftClaudeCode {
    if !READABLE {
        return LeftClaudeCode::default();
    }
    let names = match sync::readdir(dir) {
        Ok(names) => names,
        Err(error) => {
            // ENOENT: nothing was ever recorded.
            if !error.is("ENOENT") {
                logger.warn(
                    "Orrery could not look for a Claude Code left running by an Orrery process that ended",
                    json!({ "error": error.code }),
                );
            }
            return LeftClaudeCode::default();
        }
    };
    let records: Vec<(&str, &str)> = names
        .iter()
        .filter_map(|name| Some((name.as_str(), recorded_token(name)?)))
        .collect();
    if records.is_empty() {
        return LeftClaudeCode::default();
    }
    let sweep = Sweep {
        dir: dir.to_owned(),
        logger,
        stopped: Cell::new(0),
        left: Cell::new(0),
    };
    match here() {
        Some(place) => {
            join_all(records.iter().map(|(name, token)| sweep.look_at(name, token, &place))).await;
        }
        None => sweep.untold(json!({ "records": records.len() })),
    }
    LeftClaudeCode {
        stopped: sweep.stopped.get(),
        left: sweep.left.get(),
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;

    #[cfg(target_os = "linux")]
    #[test]
    fn does_not_take_a_proc_that_hides_other_users_processes_for_a_complete_list() {
        let launch = ClaudeLaunch {
            token: "b".repeat(32),
            start: None,
        };
        let hiding = || sync::readdir("/proc").map(|names| names.into_iter().filter(|name| name != "1").collect());
        assert_eq!(
            listed_launch_processes(hiding, &launch),
            ClaudeLaunchProcesses::default()
        );
    }

    /// A launch that is as old as this test, so that init is older.
    #[cfg(target_os = "linux")]
    fn launch() -> ClaudeLaunch {
        ClaudeLaunch {
            token: "d".repeat(32),
            start: claude_launch_start(std::process::id()),
        }
    }

    /// Above any pid that the kernel gives out.
    #[cfg(target_os = "linux")]
    const NO_PROCESS: i64 = 1 << 23;

    #[cfg(target_os = "linux")]
    fn waiting(marker: &str) -> std::process::Child {
        let mut command = std::process::Command::new("sleep");
        command.arg("600").env(CLAUDE_SDK_LAUNCH_VARIABLE, marker);
        let child = command.spawn().unwrap();
        // Until its environment is in place.
        while !carries(i64::from(child.id()), marker) {
            std::thread::yield_now();
        }
        child
    }

    type Given = Rc<dyn Fn() -> Option<SysResult<Vec<u8>>>>;
    thread_local! {
        /// What files of `/proc` hold for pids that are no process at all. `None` is no such file.
        static INVENTED: RefCell<HashMap<(i64, String), Given>> = RefCell::default();
    }

    pub(super) fn invented(pid: i64, file: &str) -> Option<SysResult<Vec<u8>>> {
        let given = INVENTED.with_borrow(|all| all.get(&(pid, file.to_owned())).cloned());
        given.and_then(|given| given())
    }

    #[cfg(target_os = "linux")]
    fn give(pid: i64, file: &str, given: impl Fn() -> Option<Vec<u8>> + 'static) {
        INVENTED.with_borrow_mut(|all| all.insert((pid, file.to_owned()), Rc::new(move || given().map(Ok))));
    }

    /// Orrery may not read its environment.
    #[cfg(target_os = "linux")]
    fn deny(pid: i64) {
        let given: Given = Rc::new(|| Some(Err(NodeError::of("EACCES", "open"))));
        INVENTED.with_borrow_mut(|all| all.insert((pid, "environ".to_owned()), given));
    }

    #[cfg(target_os = "linux")]
    fn stat_line(pid: i64, state: &str, start: u32) -> Vec<u8> {
        let (before, after) = (["0"; 17].join(" "), ["0"; 25].join(" "));
        format!(
            "{pid} (n) {state} {} {before} {start} {after} 7 9 0\n",
            std::process::id()
        )
        .into_bytes()
    }

    /// A process that runs, started then, with this token or none.
    #[cfg(target_os = "linux")]
    fn invent(pid: i64, start: u32, token: Option<&str>) {
        let environment = token.map_or("A=1\0".to_owned(), |token| {
            format!("{CLAUDE_SDK_LAUNCH_VARIABLE}={token}\0")
        });
        give(pid, "stat", move || Some(stat_line(pid, "S", start)));
        give(pid, "environ", move || Some(environment.clone().into_bytes()));
    }

    #[cfg(target_os = "linux")]
    fn listing(pids: &[i64]) -> SysResult<Vec<String>> {
        Ok([&[1], pids].concat().iter().map(ToString::to_string).collect())
    }

    #[cfg(target_os = "linux")]
    fn found(pids: &[i64]) -> ClaudeLaunchProcesses {
        ClaudeLaunchProcesses {
            pids: pids.to_vec(),
            complete: true,
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn reads_a_new_process_first_so_that_it_can_end_its_look_where_processes_keep_exiting() {
        let old: Vec<i64> = (0..30).map(|at| NO_PROCESS + 100 + at).collect();
        let others = Rc::new(Cell::new(0));
        for &pid in &old {
            let others = others.clone();
            invent(pid, 5, None);
            give(pid, "stat", move || {
                others.set(others.get() + 1);
                Some(stat_line(pid, "S", 5))
            });
        }
        let listings = Cell::new(0);
        // Every listing has a new process, which has exited by the time that the others were read. Its pid is
        // the lowest, as when the kernel has begun again from the start.
        let list = || {
            let (pid, others) = (NO_PROCESS + listings.replace(listings.get() + 1), others.clone());
            others.set(0);
            invent(pid, 6, None);
            give(pid, "stat", move || {
                (others.get() <= 10).then(|| stat_line(pid, "S", 6))
            });
            listing(&[&[pid], &old[..]].concat())
        };
        assert_eq!(listed_launch_processes(list, &launch()), found(&[]));
        // All were new to the first one.
        assert_eq!(listings.get(), 2);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn reads_a_pid_again_that_is_another_processs_by_the_next_listing() {
        let (reused, exited) = (NO_PROCESS + 1, NO_PROCESS + 2);
        // It was ruled out, or a zombie.
        for state in ["S", "Z"] {
            let (launch, first) = (launch(), Cell::new(true));
            let list = || {
                if first.replace(false) {
                    invent(reused, 5, None);
                    give(reused, "stat", move || Some(stat_line(reused, state, 5)));
                    // Makes the look go on: whoever was listed there has exited.
                    return listing(&[reused, exited]);
                }
                invent(reused, 6, Some(&launch.token));
                listing(&[reused])
            };
            assert_eq!(listed_launch_processes(list, &launch), found(&[reused]), "{state}");
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn looks_again_when_a_process_it_may_not_read_became_a_zombie_meanwhile() {
        let (parent, child) = (NO_PROCESS + 1, NO_PROCESS + 2);
        for left_a_child in [true, false] {
            let (launch, listings) = (launch(), Cell::new(0));
            let list = || {
                if listings.replace(listings.get() + 1) == 0 {
                    let state = Cell::new("S");
                    give(parent, "stat", move || Some(stat_line(parent, state.replace("Z"), 5)));
                    deny(parent);
                    return listing(&[parent]);
                }
                if !left_a_child {
                    return listing(&[parent]);
                }
                invent(child, 6, Some(&launch.token));
                listing(&[parent, child])
            };
            let expected = if left_a_child { found(&[child]) } else { found(&[]) };
            assert_eq!(listed_launch_processes(list, &launch), expected);
            // The zombie that stays is no reason to go on.
            assert_eq!(listings.get(), 2);
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn does_not_take_what_it_read_for_a_processs_own_when_its_pid_changed_hands_meanwhile() {
        let (pid, launch, first) = (NO_PROCESS + 1, launch(), Cell::new(true));
        let list = || {
            if first.replace(false) {
                let start = Cell::new(5);
                invent(pid, 5, None);
                give(pid, "stat", move || Some(stat_line(pid, "S", start.replace(6))));
            } else {
                invent(pid, 6, Some(&launch.token));
            }
            listing(&[pid])
        };
        assert_eq!(listed_launch_processes(list, &launch), found(&[pid]));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn finds_what_a_process_started_that_exited_before_it_was_read() {
        let launch = launch();
        let mut left = waiting(&launch.token);
        let pid = left.id();
        let first = Cell::new(true);
        // The first listing was made before the child was there.
        let list = || {
            let other = if first.replace(false) {
                NO_PROCESS.to_string()
            } else {
                pid.to_string()
            };
            Ok(vec!["1".to_owned(), other])
        };
        let found = listed_launch_processes(list, &launch);
        left.kill().unwrap();
        left.wait().unwrap();
        assert_eq!((found.pids, found.complete), (vec![i64::from(pid)], true));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn does_not_take_a_list_for_complete_in_which_a_new_process_had_exited_every_time() {
        let readings = Cell::new(0_i64);
        let list = || {
            let exited = NO_PROCESS + readings.replace(readings.get() + 1);
            Ok(vec!["1".to_owned(), exited.to_string()])
        };
        assert_eq!(
            listed_launch_processes(list, &launch()),
            ClaudeLaunchProcesses::default()
        );
        assert_eq!(usize::try_from(readings.get()), Ok(READINGS));
    }

    #[test]
    fn an_empty_environment_is_not_one_that_is_not_there_yet() {
        let bare = |start: &str, end: &str| {
            let (flags, memory) = ("0 0 0 0", ["0"; 27].join(" "));
            let line = format!(
                "7 (n) S 5 {flags} 0 {} 8123 {memory} {start} {end} 0\n",
                ["0"; 12].join(" ")
            );
            let StatFound::Stat(found) = parsed_stat(line.as_bytes()) else {
                panic!("{line} was not read")
            };
            found.bare
        };
        assert!(bare("140733", "140733"));
        // Starting another program, whose environment is not in place, or whose environment now is.
        assert!(!bare("0", "0"));
        assert!(!bare("140733", "0"));
        assert!(!bare("140733", "140799"));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn rules_out_a_process_that_was_started_with_an_empty_environment() {
        let mut command = std::process::Command::new("/bin/sleep");
        let mut child = command.arg("600").env_clear().spawn().unwrap();
        // Until its environment is in place.
        while !matches!(stat_of(i64::from(child.id())), StatFound::Stat(stat) if stat.bare) {
            std::thread::yield_now();
        }
        let readings = Cell::new(0);
        let list = || {
            readings.set(readings.get() + 1);
            Ok(vec!["1".to_owned(), child.id().to_string()])
        };
        let found = listed_launch_processes(list, &launch());
        child.kill().unwrap();
        child.wait().unwrap();
        assert_eq!((found.pids, found.complete), (vec![], true));
    }

    #[test]
    fn a_process_is_read_after_the_last_bracket_of_its_name() {
        let stat = |name: &str, state: &str| {
            let flags = "0 0 0 0";
            format!("7 ({name}) {state} 5 {flags} 4194560 {} 8123 0\n", ["0"; 12].join(" "))
        };
        for name in ["node", "a) Z 1 (b", ")"] {
            let StatFound::Stat(found) = parsed_stat(stat(name, "S").as_bytes()) else {
                panic!("{name} was not read")
            };
            assert_eq!(
                (found.parent, &*found.start, found.kernel_thread),
                (5, "8123", false),
                "{name}"
            );
        }
        assert!(matches!(parsed_stat(stat("node", "Z").as_bytes()), StatFound::Stat(found) if found.exited));
        for cut in ["", "7 (node", "7 (node) S 5 0"] {
            assert!(matches!(parsed_stat(cut.as_bytes()), StatFound::Unknown), "{cut}");
        }
    }

    #[test]
    fn only_a_whole_record_is_one() {
        let text = r#"{"version":1,"agentId":"a","boot":"b","pidNamespace":"n","claude":{"pid":7,"start":"9"},"owner":{"pid":8,"start":"10"}}"#;
        assert!(launch_record(text).is_some());
        for (from, to) in [
            (r#""version":1"#, r#""version":2"#),
            (r#""version":1"#, r#""version":"1""#),
            (r#""boot":"b","#, ""),
            (r#""agentId":"a""#, r#""agentId":7"#),
            (r#""pid":7"#, r#""pid":1"#),
            (r#""pid":7"#, r#""pid":0"#),
            (r#""pid":7"#, r#""pid":-7"#),
            (r#""pid":7"#, r#""pid":7.5"#),
            (r#""pid":7"#, r#""pid":"7""#),
            (r#""pid":7"#, r#""pid":9007199254740992"#),
            (r#""start":"10""#, r#""start":"""#),
            (r#""start":"10""#, r#""start":"1 0""#),
            (r#""start":"10""#, r#""start":10"#),
        ] {
            assert!(text.contains(from));
            assert!(launch_record(&text.replace(from, to)).is_none(), "{to}");
        }
        for none in ["", "{", "null", "[]", "1"] {
            assert!(launch_record(none).is_none(), "{none}");
        }
    }
}
