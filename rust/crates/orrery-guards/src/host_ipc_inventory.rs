//! The Codex IPC caveat (#1026): potential host communication endpoints, **observed from the Orrery
//! daemon** once when an opted-in Codex session opens, so that Orrery can say so beside the opt-in.
//! **It is a diagnostic, not a control or a proof.** Every read and permission check runs in the
//! daemon, not inside Codex's command sandbox, so it says nothing about what that sandbox lets a
//! command reach: sandbox reachability is not tested. It changes nothing about what the agent may
//! do, it can miss a connection the agent inherited and an endpoint made after it ran, and an empty
//! answer says only that none was found where it looked: "None detected at startup; isolation has
//! not been verified."
//!
//! Where it looks, and nothing else:
//!
//! - **Unix sockets** listening in the daemon's network namespace (`/proc/net/unix`): one with a
//!   path when the daemon's user may open it for writing, and every abstract one.
//! - **TCP** listening in that namespace (`/proc/net/tcp`, `/proc/net/tcp6`), on any address.
//! - **Named pipes** the daemon's user may write, under the per-user runtime directory, `/tmp`,
//!   `/var/tmp`, `/dev/shm` and the home directory, [`HOST_IPC_PIPE_DEPTH`] levels down and
//!   [`HOST_IPC_PIPE_ENTRIES`] entries at most.
//!
//! Not looked for: named pipes anywhere else, UDP, and connections the agent inherited. Whatever
//! in its scope could not be read (a table, a directory at any depth), was cut short by the entry
//! cap, or was left when the deadline passed, is named as incomplete. All of it is asynchronous,
//! one directory entry at a time, and stops at its deadline or when its signal aborts.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::pin::pin;
use std::rc::Rc;
use std::time::Duration;

use async_trait::async_trait;
use orrery_base::node_path::join;
use orrery_base::{AbortSignal, LocalBoxFuture, NodeError, OrreryError, Result};
use orrery_sys::fs::{Access, access, blocking, read_text};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostIpcKind {
    UnixSocket,
    AbstractSocket,
    Tcp,
    NamedPipe,
}

impl HostIpcKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::UnixSocket => "unix-socket",
            Self::AbstractSocket => "abstract-socket",
            Self::Tcp => "tcp",
            Self::NamedPipe => "named-pipe",
        }
    }
}

/// One endpoint found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostIpcEndpoint {
    pub kind: HostIpcKind,
    /// A path, `@name` for an abstract socket, or `address:port` for TCP.
    pub name: String,
}

/// What was found, where pipes were looked for, and what could not be checked.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HostIpcInventory {
    pub endpoints: Vec<HostIpcEndpoint>,
    pub pipes_searched: Vec<String>,
    pub incomplete: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostIpcEntryType {
    Dir,
    Fifo,
    Other,
}

/// One entry of a directory. A link is `Other`: links are not followed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostIpcEntry {
    pub name: String,
    pub r#type: HostIpcEntryType,
}

/// A directory's entries, one at a time.
#[async_trait(?Send)]
pub trait HostIpcEntries {
    async fn next(&mut self) -> Result<Option<HostIpcEntry>>;
}

/// How the inventory reads the host; [`HostIpcHostReads`] unless a test gives another.
#[async_trait(?Send)]
pub trait HostIpcReads {
    async fn read_file(&self, path: &str) -> Result<String>;
    fn readdir(&self, path: &str) -> Box<dyn HostIpcEntries>;
    /// Whether the daemon's user may open the path for writing (connect to it, for a socket).
    async fn writable(&self, path: &str) -> Result<bool>;
}

/// How the inventory reads the host when no other reads are given: the real file system. Public so
/// a test can run these same reads over a fixture, without the rest of the host in the answer.
#[derive(Clone, Copy, Debug, Default)]
pub struct HostIpcHostReads;

#[async_trait(?Send)]
impl HostIpcReads for HostIpcHostReads {
    async fn read_file(&self, path: &str) -> Result<String> {
        Ok(read_text(path).await?)
    }

    fn readdir(&self, path: &str) -> Box<dyn HostIpcEntries> {
        Box::new(HostDirectory::Unopened(path.to_owned()))
    }

    async fn writable(&self, path: &str) -> Result<bool> {
        // A socket's path that is gone (the table keeps the name it was bound to) is not counted.
        Ok(access(path, Access::W_OK).await.is_ok())
    }
}

/// A directory read a batch at a time, so a huge one is not read whole first.
enum HostDirectory {
    Unopened(String),
    Open {
        rest: Option<(String, Box<std::fs::ReadDir>)>,
        batch: VecDeque<HostIpcEntry>,
    },
}

/// How many entries are read at once.
const BATCH: usize = 64;

#[async_trait(?Send)]
impl HostIpcEntries for HostDirectory {
    async fn next(&mut self) -> Result<Option<HostIpcEntry>> {
        if let Self::Unopened(path) = self {
            let path = std::mem::take(path);
            let opened = blocking(move || match std::fs::read_dir(&path) {
                Ok(entries) => Ok((path, Box::new(entries))),
                Err(error) => Err(NodeError::new(&error, "opendir").on(path)),
            });
            *self = Self::Open {
                rest: Some(opened.await?),
                batch: VecDeque::new(),
            };
        }
        let Self::Open { rest, batch } = self else {
            return Ok(None);
        };
        if batch.is_empty()
            && let Some((path, mut entries)) = rest.take()
        {
            let read = blocking(move || {
                let mut found = VecDeque::new();
                for entry in entries.by_ref().take(BATCH) {
                    let entry = entry.and_then(|entry| {
                        Ok(HostIpcEntry {
                            name: entry.file_name().to_string_lossy().into_owned(),
                            r#type: type_of(entry.file_type()?),
                        })
                    });
                    found.push_back(entry.map_err(|error| NodeError::new(&error, "scandir").on(path.clone()))?);
                }
                Ok::<_, OrreryError>((found, (path, entries)))
            });
            let (found, more) = read.await?;
            if !found.is_empty() {
                *rest = Some(more);
            }
            *batch = found;
        }
        Ok(batch.pop_front())
    }
}

fn type_of(kind: std::fs::FileType) -> HostIpcEntryType {
    #[cfg(unix)]
    if std::os::unix::fs::FileTypeExt::is_fifo(&kind) {
        return HostIpcEntryType::Fifo;
    }
    if kind.is_dir() {
        HostIpcEntryType::Dir
    } else {
        HostIpcEntryType::Other
    }
}

/// How deep under each directory named pipes are looked for, and how many entries at most.
pub const HOST_IPC_PIPE_DEPTH: usize = 3;
pub const HOST_IPC_PIPE_ENTRIES: usize = 20_000;
/// How long the whole inventory may take before what is left is named incomplete.
pub const HOST_IPC_DEADLINE_MS: u64 = 5_000;
/// How many unlistable directories are named before a count.
const UNLISTED_NAMED: usize = 5;

/// `__SO_ACCEPTCON` in `/proc/net/unix`'s flags: the socket listens.
const LISTENING: u64 = 0x10000;

#[derive(Clone, Default)]
pub struct HostIpcInventoryOptions {
    pub reads: Option<Rc<dyn HostIpcReads>>,
    /// [`HOST_IPC_DEADLINE_MS`] unless given.
    pub deadline_ms: Option<u64>,
    /// Stops the inventory early (the session closed); what is left is named incomplete.
    pub signal: Option<AbortSignal>,
}

/// Look now, from the daemon. `env` answers for the environment the agent is started with. Never
/// fails: a failure, the deadline and an abort each come back as an incomplete result.
pub async fn host_ipc_inventory(
    env: impl Fn(&str) -> Option<String>,
    options: HostIpcInventoryOptions,
) -> HostIpcInventory {
    let deadline_ms = options.deadline_ms.unwrap_or(HOST_IPC_DEADLINE_MS);
    let deadline = AbortSignal::timeout(Duration::from_millis(deadline_ms));
    let mut roots: Vec<String> = Vec::new();
    let own = |name: &str| env(name).filter(|dir| dir.starts_with('/'));
    let shared = ["/tmp", "/var/tmp", "/dev/shm"].map(|dir| Some(dir.to_owned()));
    for root in [own("XDG_RUNTIME_DIR")]
        .into_iter()
        .chain(shared)
        .chain([own("HOME")])
        .flatten()
    {
        if !roots.contains(&root) {
            roots.push(root);
        }
    }
    let looking = Looking {
        reads: options.reads.unwrap_or_else(|| Rc::new(HostIpcHostReads)),
        stop: AbortSignal::any(std::iter::once(&deadline).chain(&options.signal)),
        signal: options.signal,
        deadline_ms,
        found: RefCell::default(),
    };
    {
        let mut work = pin!(looking.look(&roots));
        // The work stops itself at the deadline; this keeps a read that never returns from holding
        // the answer past it.
        if looking.stop.race(work.as_mut()).await.is_err() {
            // One turn for the work to notice the stop and say where it was, if it is not stuck in a read.
            tokio::select! {
                biased;
                () = work => {}
                () = tokio::task::yield_now() => {}
            }
            let stopped = |entry: &String| entry.starts_with("stopped:");
            if !looking.found.borrow().incomplete.iter().any(stopped) {
                let why = looking.why();
                looking.incomplete(format!("stopped: {why} before the inventory finished"));
            }
        }
    }
    looking.found.into_inner()
}

/// One inventory under way. What it found so far is there whenever its caller stops waiting.
struct Looking {
    reads: Rc<dyn HostIpcReads>,
    stop: AbortSignal,
    signal: Option<AbortSignal>,
    deadline_ms: u64,
    found: RefCell<HostIpcInventory>,
}

impl Looking {
    fn why(&self) -> String {
        if self.signal.as_ref().is_some_and(AbortSignal::aborted) {
            return "the session ended first".to_owned();
        }
        format!("the inventory's {} ms deadline passed", self.deadline_ms)
    }

    fn add(&self, kind: HostIpcKind, name: String) {
        let endpoint = HostIpcEndpoint { kind, name };
        // A directory under two roots (one inside `/tmp`, say) is looked through twice: one entry each.
        let mut found = self.found.borrow_mut();
        if !found.endpoints.contains(&endpoint) {
            found.endpoints.push(endpoint);
        }
    }

    fn incomplete(&self, what: String) {
        self.found.borrow_mut().incomplete.push(what);
    }

    async fn look(&self, roots: &[String]) {
        let looked = async {
            self.unix_sockets().await?;
            self.tcp_listeners().await;
            self.named_pipes(roots).await;
            Ok::<_, OrreryError>(())
        };
        if let Err(error) = looked.await {
            self.incomplete(format!("the inventory failed ({})", error.message()));
        }
    }

    async fn unix_sockets(&self) -> Result<()> {
        let table = match self.reads.read_file("/proc/net/unix").await {
            Ok(table) => table,
            Err(error) => {
                let code = code(&error);
                self.incomplete(format!("unix sockets: /proc/net/unix could not be read ({code})"));
                return Ok(());
            }
        };
        for line in table.split('\n').skip(1) {
            if self.stop.aborted() {
                self.incomplete(format!("stopped: {} while unix sockets were checked", self.why()));
                return Ok(());
            }
            // Num RefCount Protocol Flags Type St Inode [Path]; a path may hold spaces.
            let fields = fields(line);
            let (Some(flags), Some(path @ [_, ..])) = (fields.get(3), fields.get(7..)) else {
                continue;
            };
            if u64::from_str_radix(flags, 16).unwrap_or(0) & LISTENING == 0 {
                continue;
            }
            let path = path.join(" ");
            if path.starts_with('@') {
                self.add(HostIpcKind::AbstractSocket, path);
            } else if path.starts_with('/') && self.reads.writable(&path).await? {
                self.add(HostIpcKind::UnixSocket, path);
            }
        }
        Ok(())
    }

    async fn tcp_listeners(&self) {
        for (file, v6) in [("/proc/net/tcp", false), ("/proc/net/tcp6", true)] {
            if self.stop.aborted() {
                self.incomplete(format!("stopped: {} before TCP was checked", self.why()));
                return;
            }
            let table = match self.reads.read_file(file).await {
                Ok(table) => table,
                // A kernel without IPv6 has no tcp6 table, and so no IPv6 listener to miss.
                Err(error) if v6 && code(&error) == "ENOENT" => continue,
                Err(error) => {
                    self.incomplete(format!("TCP: {file} could not be read ({})", code(&error)));
                    continue;
                }
            };
            for line in table.split('\n').skip(1) {
                // sl local_address rem_address st ...; 0A is LISTEN.
                let fields = fields(line);
                let [_, local, _, "0A", ..] = fields.as_slice() else {
                    continue;
                };
                let Some((address, port)) = local.split_once(':') else {
                    continue;
                };
                let port = u32::from_str_radix(port, 16).map_or_else(|_| "NaN".to_owned(), |port| port.to_string());
                let address = if v6 { ipv6(address) } else { ipv4(address) };
                self.add(HostIpcKind::Tcp, format!("{address}:{port}"));
            }
        }
    }

    async fn named_pipes(&self, roots: &[String]) {
        let mut search = PipeSearch::default();
        for root in roots {
            if search.ended.is_some() {
                break;
            }
            self.found.borrow_mut().pipes_searched.push(root.clone());
            self.walk(&mut search, root.clone(), 0).await;
        }
        let unlisted = search.unlisted;
        if !unlisted.is_empty() {
            let count = unlisted.len();
            let directories = if count == 1 { "directory" } else { "directories" };
            let named = unlisted
                .iter()
                .take(UNLISTED_NAMED)
                .cloned()
                .collect::<Vec<_>>()
                .join(", ");
            let more = match count.saturating_sub(UNLISTED_NAMED) {
                0 => String::new(),
                more => format!(", and {more} more"),
            };
            self.incomplete(format!(
                "named pipes: {count} {directories} could not be listed: {named}{more}"
            ));
        }
        if let Some(ended) = search.ended {
            self.incomplete(ended);
        }
    }

    fn walk<'a>(&'a self, search: &'a mut PipeSearch, dir: String, depth: usize) -> LocalBoxFuture<'a, ()> {
        Box::pin(async move {
            // At any depth: a directory skipped is a part of the scope not looked through.
            if let Err(error) = self.walk_entries(search, &dir, depth).await {
                search.unlisted.push(format!("{dir} ({})", code(&error)));
            }
        })
    }

    async fn walk_entries(&self, search: &mut PipeSearch, dir: &str, depth: usize) -> Result<()> {
        let mut entries = self.reads.readdir(dir);
        while let Some(entry) = entries.next().await? {
            if self.stop.aborted() {
                search.ended = Some(format!(
                    "stopped: {} while named pipes were looked for, in {dir}",
                    self.why()
                ));
                return Ok(());
            }
            search.entries += 1;
            if search.entries > HOST_IPC_PIPE_ENTRIES {
                search.ended = Some(format!(
                    "named pipes: the search stopped after {HOST_IPC_PIPE_ENTRIES} entries, in {dir}"
                ));
                return Ok(());
            }
            let path = join(&[dir, &entry.name]);
            if entry.r#type == HostIpcEntryType::Fifo && self.reads.writable(&path).await? {
                self.add(HostIpcKind::NamedPipe, path);
            } else if entry.r#type == HostIpcEntryType::Dir && depth + 1 < HOST_IPC_PIPE_DEPTH {
                self.walk(search, path, depth + 1).await;
            }
            if search.ended.is_some() {
                return Ok(());
            }
        }
        Ok(())
    }
}

#[derive(Default)]
struct PipeSearch {
    entries: usize,
    /// Why it stopped early.
    ended: Option<String>,
    unlisted: Vec<String>,
}

/// How many endpoints the caveat names before it gives a count.
const NAMED: usize = 8;

/// The caveat Orrery says beside the opt-in, from an inventory.
pub fn host_ipc_caveat(inventory: &HostIpcInventory) -> String {
    let searched = match inventory.pipes_searched.as_slice() {
        [] => "no directory".to_owned(),
        searched => searched.join(", "),
    };
    let scope = format!(
        "Searched from the Orrery daemon: unix sockets (abstract ones, and path ones the daemon's user may open \
         for writing) and TCP listeners in the daemon's network namespace, and named pipes the daemon's user \
         may write under {searched} ({HOST_IPC_PIPE_DEPTH} levels, \
         {HOST_IPC_PIPE_ENTRIES} entries at most). Not searched: named pipes elsewhere, UDP, and connections the \
         agent inherited."
    );
    let unfinished = match inventory.incomplete.as_slice() {
        [] => String::new(),
        incomplete => format!(" The check was incomplete: {}.", incomplete.join("; ")),
    };
    let count = inventory.endpoints.len();
    if count == 0 {
        return format!(
            "None detected at startup; isolation has not been verified. No potential host communication endpoint was \
             observed from the Orrery daemon where it looked; sandbox reachability was not tested. {scope}{unfinished}"
        );
    }
    let named = inventory.endpoints.iter().take(NAMED);
    let named = named.map(|endpoint| format!("{} {}", endpoint.kind.as_str(), endpoint.name));
    let named = named.collect::<Vec<_>>().join(", ");
    let more = match count.saturating_sub(NAMED) {
        0 => String::new(),
        more => format!(", and {more} more"),
    };
    let s = if count == 1 { "" } else { "s" };
    format!(
        "{count} potential host communication endpoint{s} \
         observed from the Orrery daemon at startup; sandbox reachability was not tested: {named}\
         {more}. A command Codex runs may be able to use them without a tool \
         call Orrery's hook sees. This is an inventory, not isolation: it can miss inherited connections and \
         endpoints made later. {scope}{unfinished}"
    )
}

fn code(error: &OrreryError) -> &str {
    match error.errno() {
        Some(code) => code,
        None if error.is_orrery() => error.code().as_str(),
        None => "error",
    }
}

/// `line.trim().split(/\s+/)`.
fn fields(line: &str) -> Vec<&str> {
    line.split(orrery_js::string::is_space)
        .filter(|field| !field.is_empty())
        .collect()
}

/// `/proc/net/tcp`'s address: four bytes in host order (little-endian on x64).
fn ipv4(hex: &str) -> String {
    let byte = |pair: &str| u8::from_str_radix(pair, 16).map_or_else(|_| "NaN".to_owned(), |byte| byte.to_string());
    let mut bytes: Vec<_> = pairs(hex).into_iter().map(byte).collect();
    bytes.reverse();
    bytes.join(".")
}

/// `/proc/net/tcp6`'s address: four 32-bit words, each in host order.
fn ipv6(hex: &str) -> String {
    let pairs = pairs(hex);
    let (words, _) = pairs.as_chunks::<4>();
    let group = |high: &str, low: &str| {
        let group = format!("{high}{low}");
        let zeros = group.bytes().take(3).take_while(|digit| *digit == b'0').count();
        group.get(zeros..).unwrap_or_default().to_owned()
    };
    let groups = words.iter().flat_map(|[a, b, c, d]| [group(d, c), group(b, a)]);
    format!("[{}]", groups.collect::<Vec<_>>().join(":"))
}

/// `hex.match(/../g)`.
fn pairs(hex: &str) -> Vec<&str> {
    (0..hex.len() / 2)
        .filter_map(|at| hex.get(at * 2..at * 2 + 2))
        .collect()
}
