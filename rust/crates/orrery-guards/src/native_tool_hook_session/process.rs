//! Orrery's own evidence about the processes under an agent it started, read from `/proc` (Linux).

use std::collections::BTreeMap;

use indexmap::IndexMap;
use orrery_base::NodeError;
use orrery_base::node_path::{dirname, join};
use orrery_sys::fs::{blocking, read_file, readlink, stat, sync};

use crate::codex_image::{proc_image_sha256, proc_stat};

/// An environment, in the order it was given. Of two entries with one name the last counts.
pub type HookEnvironment = IndexMap<String, String>;

struct Process {
    parent: u32,
    args: Vec<String>,
}

/// Reads `/proc` (Linux): each process's parent and argument list.
async fn process_table() -> Result<BTreeMap<u32, Process>, NodeError> {
    blocking(|| {
        let text = |path: String| Some(String::from_utf8_lossy(&sync::read_file(path).ok()?).into_owned());
        let process = |pid: u32| {
            let stat = text(format!("/proc/{pid}/stat"))?;
            // After the name: state, ppid.
            let parent = stat.get(stat.rfind(')')? + 2..)?.split(' ').nth(1)?.parse().ok()?;
            let args = text(format!("/proc/{pid}/cmdline"))?;
            let args = args.split('\0').filter(|arg| !arg.is_empty()).map(str::to_owned);
            Some(Process {
                parent,
                args: args.collect(),
            })
        };
        // One that cannot be read is gone, or not ours to read.
        let pids = sync::readdir("/proc")?.into_iter().filter_map(|name| name.parse().ok());
        Ok(pids.filter_map(|pid| Some((pid, process(pid)?))).collect())
    })
    .await
}

/// The Codex process the adapter (process `agent_pid`) actually runs: its descendant started
/// with `app-server` that has no such descendant of its own (the native binary, under the Node
/// wrapper when the adapter uses its bundled Codex). Only the pid is found here; the image it
/// runs is attested by [`process_image_digest`], which is Orrery's own evidence. Linux only, which is
/// the only platform the hook is installed on.
pub async fn codex_runtime_process(agent_pid: Option<u32>) -> Result<u32, String> {
    let agent = agent_pid.ok_or("the agent's process id is unknown")?;
    let table = process_table()
        .await
        .map_err(|error| format!("the processes cannot be listed ({})", error.code))?;
    let parent = |pid: &u32| table.get(pid).map(|process| process.parent);
    let below = |pid: u32, root: u32| {
        let mut above = std::iter::successors(parent(&pid), |pid| parent(pid)).take(64);
        above.any(|pid| pid == root)
    };
    let is_server = |(pid, process): (&u32, &Process)| {
        let server = process.args.iter().any(|arg| arg == "app-server") && below(*pid, agent);
        server.then_some(*pid)
    };
    let servers: Vec<u32> = table.iter().filter_map(is_server).collect();
    let is_leaf = |pid: &u32| !servers.iter().any(|other| other != pid && below(*other, *pid));
    let leaves: Vec<u32> = servers.iter().copied().filter(is_leaf).collect();
    match leaves.as_slice() {
        [pid] => Ok(*pid),
        [] => Err("no Codex app-server runs under the adapter".to_owned()),
        _ => Err("several Codex app-servers run under the adapter".to_owned()),
    }
}

/// The environment Codex runs its hooks in, read from the Codex process itself (#705): Codex
/// starts a hook from an empty environment and replays its own, with the directory of its
/// helper programs (`codex-path`, beside its `bin`) put first on `PATH`. Reading the process
/// rather than rebuilding what Orrery meant to give it keeps the probe to exactly what the hook
/// will see: the variables Orrery withheld are absent, the secrets it delivered are present, and
/// whatever the adapter changed on the way is included.
pub async fn codex_hook_environment(pid: u32) -> Result<HookEnvironment, String> {
    let read = tokio::try_join!(
        read_file(format!("/proc/{pid}/environ")),
        readlink(format!("/proc/{pid}/exe"))
    );
    let (raw, exe) =
        read.map_err(|error| format!("the Codex process's environment cannot be read ({})", error.code))?;
    let raw = String::from_utf8_lossy(&raw);
    let mut env = HookEnvironment::new();
    for (name, value) in raw.split('\0').filter_map(|entry| entry.split_once('=')) {
        if !name.is_empty() {
            env.insert(name.to_owned(), value.to_owned());
        }
    }
    let helpers = join(&[dirname(dirname(&exe)), "codex-path"]);
    if stat(&helpers).await.is_ok_and(|found| found.is_directory()) {
        let path = match env.get("PATH").filter(|path| !path.is_empty()) {
            Some(path) => format!("{helpers}:{path}"),
            None => helpers,
        };
        env.insert("PATH".to_owned(), path);
    }
    Ok(env)
}

/// Orrery's own evidence for the image a process runs (Linux): the process must be a live
/// descendant of `agent_pid`, the agent process Orrery started, and the same process (same start
/// time) before and after its image is read; the digest is of `/proc/<pid>/exe`, which opens
/// the file the kernel is running for it, wherever that is now and whatever is at its old
/// path. Nothing is executed. The answer is its SHA-256, or why there is none.
pub async fn process_image_digest(pid: u32, agent_pid: Option<u32>) -> Result<String, String> {
    let agent = agent_pid.ok_or("the agent's process id is unknown")?;
    if pid <= 1 || pid == agent {
        return Err(not_the_runtime(pid));
    }
    let before = started_under(pid, agent)
        .await
        .ok_or_else(|| format!("process {pid} is not running under the agent Orrery started"))?;
    let image = proc_image_sha256(pid).await?;
    if started_under(pid, agent).await != Some(before) {
        return Err(format!("process {pid} changed while its image was read"));
    }
    Ok(image)
}

pub(super) fn not_the_runtime(pid: impl std::fmt::Display) -> String {
    format!("process {pid} is not the runtime")
}

/// When a process started, if it is a live descendant of `agent`.
async fn started_under(pid: u32, agent: u32) -> Option<String> {
    let own = proc_stat(pid).await?;
    let mut above = own.ppid;
    for _ in 0..64 {
        if above <= 1 {
            return None;
        }
        if above == agent {
            return Some(own.start);
        }
        above = proc_stat(above).await?.ppid;
    }
    None
}
