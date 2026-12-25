//! What the provider guards share: how a start is described and checked, and whose files a
//! profile may hold.

use std::collections::HashSet;
use std::rc::Rc;

use async_trait::async_trait;
use indexmap::IndexMap;
use orrery_base::child_process::process_env;
use orrery_base::node_path::{self, win32};
use orrery_base::{LocalBoxFuture, Result};
use orrery_contracts::acp::RequestPermissionRequest;
use orrery_contracts::agents::{
    AgentHost, AgentProcessHandle, AskPermission, HostLayer, SecretDelivery, SpawnAgentOptions,
};
use orrery_guards::secrets::without_withheld;
use orrery_js::{regexp, string};
use orrery_model::{AgentSpec, HostSpec};
use orrery_sys::fs::{self, OpenFlags, Stat, sync};
use orrery_sys::process;
use sha2::{Digest as _, Sha256};

/// An environment's variables by name.
pub type Variables = IndexMap<String, String>;

/// The daemon's environment, which a local agent inherits, as it is now.
pub type Environment = Rc<dyn Fn() -> Variables>;

/// Hashes the file at a path.
pub type FileDigest = Rc<dyn Fn(String) -> LocalBoxFuture<'static, Result<String>>>;

pub fn daemon_environment() -> Environment {
    Rc::new(|| process_env().into_iter().collect())
}

/// What a local agent inherits: the daemon's own environment, less what Orrery withholds.
pub fn inherited(environment: Variables, withheld: Option<&[String]>) -> Variables {
    without_withheld(environment, withheld).into_iter().collect()
}

/// SHA-256 of a file, read off this thread.
pub async fn sha256_file(path: String) -> Result<String> {
    fs::blocking(move || {
        let file = sync::open(&path, OpenFlags::RDONLY)?;
        let mut hash = Sha256::new();
        let mut chunk = vec![0; 64 * 1024];
        loop {
            match file.read(&mut chunk, None)? {
                0 => return Ok(hex::encode(hash.finalize())),
                read => hash.update(&chunk[..read]),
            }
        }
    })
    .await
}

pub fn sha256_digest() -> FileDigest {
    Rc::new(|path| Box::pin(sha256_file(path)))
}

/// `process.platform`.
pub fn node_platform() -> &'static str {
    match std::env::consts::OS {
        "macos" => "darwin",
        "windows" => "win32",
        other => other,
    }
}

/// `process.arch`.
pub fn node_arch() -> &'static str {
    match std::env::consts::ARCH {
        "x86_64" => "x64",
        "aarch64" => "arm64",
        "x86" => "ia32",
        other => other,
    }
}

/// The name of the program a command starts, whichever system's path it is.
pub fn program_name(command: &str) -> String {
    let name = win32::basename(command);
    regexp!(r"\.exe$", "i").replace(name, "").to_lowercase()
}

/// A package runner, which would fetch the agent at launch.
pub fn is_package_runner(name: &str) -> bool {
    ["npx", "pnpx", "bunx", "npm", "pnpm"].contains(&name)
}

/// `arg` without `=value`.
pub fn flag_name(arg: &str) -> &str {
    arg.split_once('=').map_or(arg, |(name, _)| name)
}

/// An absolute path here or on Windows.
pub fn is_absolute_anywhere(path: &str) -> bool {
    node_path::is_absolute(path) || win32::is_absolute(path)
}

/// The names `deliveries` fill, which a host sets last, so their values are never known here.
pub fn delivered(deliveries: Option<&[SecretDelivery]>) -> HashSet<String> {
    deliveries
        .unwrap_or_default()
        .iter()
        .flat_map(|delivery| delivery.env.iter().cloned())
        .collect()
}

pub fn is_local(host: &HostSpec) -> bool {
    matches!(host, HostSpec::Local(_))
}

/// `[...names].sort()`.
pub fn sorted(mut names: Vec<String>) -> Vec<String> {
    names.sort_by(|a, b| string::compare(a, b));
    names
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntryKind {
    File,
    Directory,
}

impl EntryKind {
    pub fn as_str(self) -> &'static str {
        match self {
            EntryKind::File => "file",
            EntryKind::Directory => "directory",
        }
    }

    pub fn is(self, info: &Stat) -> bool {
        match self {
            EntryKind::File => info.is_file(),
            EntryKind::Directory => info.is_directory(),
        }
    }
}

/// Whether somebody other than the owner may write to it.
pub fn others_can_write(info: &Stat) -> bool {
    info.mode & 0o022 != 0
}

/// Not a link, the expected type, the user's own and not writable by anybody else.
pub fn ownership(what: &str, info: &Stat, kind: EntryKind) -> Vec<String> {
    if info.is_symbolic_link() {
        return vec![format!("{what} is a symbolic link")];
    }
    if !kind.is(info) {
        return vec![format!("{what} is not a {}", kind.as_str())];
    }
    let mut problems = Vec::new();
    if !cfg!(windows) {
        if process::getuid().is_some_and(|uid| uid != info.uid) {
            problems.push(format!("{what} belongs to another user"));
        }
        if others_can_write(info) {
            problems.push(format!("{what} can be written by other users"));
        }
    }
    problems
}

/// Why the directory at `info` could be swapped for another by somebody else: it must belong to the
/// user or to root and be closed to other writers. A root-owned sticky directory such as /tmp counts
/// as closed, because no one else can replace an entry in it.
pub fn custody_problem(info: &Stat) -> Option<&'static str> {
    if info.uid != 0 && Some(info.uid) != process::getuid() {
        return Some("belongs to another user");
    }
    let root_sticky = info.uid == 0 && info.mode & 0o1000 != 0;
    (others_can_write(info) && !root_sticky).then_some("can be changed by other users")
}

/// The check a guard makes again on the start itself, with what the host is given.
pub type StartCheck = Box<dyn Fn(AgentSpec, SpawnAgentOptions) -> LocalBoxFuture<'static, Result<()>>>;

/// `host`, whose start is refused unless `check` passes on it.
pub struct CheckedHost {
    pub host: Rc<dyn AgentHost>,
    pub check: StartCheck,
}

#[async_trait(?Send)]
impl HostLayer for CheckedHost {
    fn inner(&self) -> &Rc<dyn AgentHost> {
        &self.host
    }

    async fn spawn_agent(&self, agent: &AgentSpec, options: SpawnAgentOptions) -> Result<Rc<dyn AgentProcessHandle>> {
        (self.check)(agent.clone(), options.clone()).await?;
        self.host.spawn_agent(agent, options).await
    }
}

/// `ask`, with its answer narrowed by `bound` before the agent gets it.
pub fn bounded_ask(
    ask: AskPermission,
    bound: fn(&RequestPermissionRequest, Option<&str>) -> Option<String>,
) -> AskPermission {
    Rc::new(move |request, invocation, _judged| {
        let ask = Rc::clone(&ask);
        Box::pin(async move {
            let chosen = ask(request.clone(), invocation, None).await?;
            Ok(bound(&request, chosen.as_deref()))
        })
    })
}
