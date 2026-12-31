//! The first-run lifetime fence: while the desktop app's first-run daemon lives, no other writer enters its
//! workspace. From `packages/protocol/src/first-run-fence.ts`.
//!
//! The fence is a socket on a port that the workspace's identity gives, held until the kernel takes the
//! process down, and on Windows a locked file as well.

use std::io::Write;
use std::mem::ManuallyDrop;
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

use orrery_base::{OrreryError, Result};
use orrery_js::json as js_json;
use orrery_js::{regexp, string};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::io::AsyncReadExt;

use orrery_base::node_error::{NodeError, code_of, message_of};
use orrery_sys::crypto::is_uuid;
use orrery_sys::first_run_windows::{
    WindowsDirectory, WindowsDirectoryMode, WindowsLock, WindowsStart, windows_directory, windows_lock,
    windows_private_child, windows_read, windows_start, windows_write,
};
use orrery_sys::fs::OpenFlags;
use orrery_sys::fs::sync as fs;
use orrery_sys::path::{dirname, join};
use orrery_sys::{crypto, process};

pub use crate::generated::first_run_fence::*;

pub fn fence_hash(text: &str) -> String {
    crypto::sha256_hex(text)
}

fn unavailable(message: &str) -> OrreryError {
    OrreryError::plain(message)
}

/// `/^[a-f0-9]{64}$/`
fn is_digest(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|byte| matches!(byte, b'a'..=b'f' | b'0'..=b'9'))
}

fn is_boot(boot: &FenceBoot) -> bool {
    is_uuid(&boot.boot_id) && is_digest(&boot.host_hash) && !boot.kernel_domain.is_empty()
}

fn checked(boot: FenceBoot) -> Result<FenceBoot> {
    if is_boot(&boot) {
        Ok(boot)
    } else {
        Err(unavailable("First-run fence boot unavailable"))
    }
}

/// The ownership anchor beside the journal.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FirstRunAnchor {
    pub version: u32,
    pub workspace: FenceDirectory,
    pub journal: FenceDirectory,
}

/// `claim.json`: what the app reserved for the daemon it is about to start.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FirstRunClaim {
    pub version: u32,
    pub reservation_id: String,
    pub workspace: FenceDirectory,
    pub config_hash: String,
    #[serde(deserialize_with = "nullable")]
    pub previous: Option<String>,
    pub launch_hash: String,
    pub fence: String,
    pub boot: FenceBoot,
    #[serde(deserialize_with = "nullable")]
    pub store: Option<FenceDirectory>,
}

/// A field that may be null but must be there.
fn nullable<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(
    from: D,
) -> std::result::Result<Option<T>, D::Error> {
    Option::deserialize(from)
}

/// Reads one of these records. TypeScript refused with the parser's list of issues, this with one line.
fn record<T: Serialize + DeserializeOwned>(text: &str, what: &str, valid: impl FnOnce(&T) -> bool) -> Result<T> {
    let refused = || OrreryError::plain(format!("First-run {what} is not valid"));
    let value = js_json::parse(text).map_err(OrreryError::foreign)?;
    let record: T = js_json::from_value(value.clone()).map_err(|_| refused())?;
    // Strict: whatever the record does not hold shows as a difference, a literal with another value too.
    if valid(&record) && js_json::to_value(&record) == value {
        Ok(record)
    } else {
        Err(refused())
    }
}

impl FirstRunWriter {
    pub fn parse(text: &str) -> Result<Self> {
        record(text, "writer", |writer: &Self| {
            is_uuid(&writer.reservation_id)
                && is_digest(&writer.claim_hash)
                && writer.process_id > 0
                && is_uuid(&writer.generation)
                && is_uuid(&writer.boot_id)
                && is_digest(&writer.host_hash)
                && !writer.kernel_domain.is_empty()
        })
    }
}

impl FirstRunAnchor {
    pub fn parse(text: &str) -> Result<Self> {
        record(text, "anchor", |anchor: &Self| anchor.version == 1)
    }
}

impl FirstRunClaim {
    pub fn parse(text: &str) -> Result<Self> {
        record(text, "claim", |claim: &Self| {
            claim.version == 2
                && is_uuid(&claim.reservation_id)
                && is_digest(&claim.config_hash)
                && claim.previous.as_deref().is_none_or(is_digest)
                && is_digest(&claim.launch_hash)
                && claim.fence == FirstRunWriter::CONTRACT
                && is_boot(&claim.boot)
        })
    }
}

fn from_windows(directory: WindowsDirectory) -> FenceDirectory {
    let WindowsDirectory { path, dev, ino, uid } = directory;
    FenceDirectory { path, dev, ino, uid }
}

fn to_windows(directory: &FenceDirectory) -> WindowsDirectory {
    let FenceDirectory { path, dev, ino, uid } = directory.clone();
    WindowsDirectory { path, dev, ino, uid }
}

/// Identifies a directory that is this user's and that `path` names without any link.
pub fn fence_directory(path: &str) -> Result<FenceDirectory> {
    if cfg!(windows) {
        return windows_directory(path, WindowsDirectoryMode::Directory).map(from_windows);
    }
    let stat = fs::lstat(path)?;
    // Node's numbers are signed.
    let (dev, ino) = (stat.dev as i64, stat.ino as i64);
    if !stat.is_directory() || fs::realpath(path)? != path || process::getuid() != Some(stat.uid) || ino <= 0 {
        return Err(unavailable("First-run fence directory unavailable"));
    }
    Ok(FenceDirectory {
        path: path.to_owned(),
        dev: dev.to_string(),
        ino: ino.to_string(),
        uid: stat.uid.to_string(),
    })
}

/// The limit that [`fence_read`] has when nothing else is said.
pub const FENCE_READ_LIMIT: u64 = 4096;

/// Reads a file of at most `limit` bytes that is this user's, has one name and is no link.
pub fn fence_read(path: &str, limit: u64) -> Result<String> {
    if cfg!(windows) {
        return windows_read(path, u32::try_from(limit).unwrap_or(u32::MAX));
    }
    let file = fs::open(path, OpenFlags::RDONLY | OpenFlags::NOFOLLOW)?;
    let stat = file.stat()?;
    if !stat.is_file() || stat.nlink != 1 || stat.size > limit || process::getuid() != Some(stat.uid) {
        return Err(unavailable("First-run fence evidence unavailable"));
    }
    let text = fs::to_text(file.read_file()?);
    file.close()?;
    Ok(text)
}

/// Writes a new file with `value` as a line of JSON, and flushes it and its directory.
pub fn fence_write(path: &str, value: &impl Serialize) -> Result<()> {
    let text = js_json::stringify(value) + "\n";
    if cfg!(windows) {
        return windows_write(path, &text, false);
    }
    let flags = OpenFlags::WRONLY | OpenFlags::CREAT | OpenFlags::EXCL | OpenFlags::NOFOLLOW;
    let file = fs::open_mode(path, flags, 0o600)?;
    file.write_all(text.as_bytes())?;
    file.sync()?;
    file.close()?;
    sync_directory(dirname(path), OpenFlags::NOFOLLOW)
}

fn sync_directory(path: &str, flags: OpenFlags) -> Result<()> {
    let directory = fs::open(path, OpenFlags::RDONLY | OpenFlags::DIRECTORY | flags)?;
    directory.sync()?;
    Ok(directory.close()?)
}

/// Windows' restart identity for the fence (#1768): a UUID named by this installation's `MachineGuid` and
/// Windows' boot counter `BootId`, which grows on every start. Version 8 (RFC 9562, custom), so it is never
/// mistaken for the boot environment GUID the fence recorded before, which is a version 1 GUID and stayed the
/// same across a real restart (#947, #1768).
pub fn windows_fence_boot_id(machine: &str, boot_count: u64) -> String {
    let hex = crypto::sha256_hex(format!("orrery-win32-start\n{machine}\n{boot_count}"));
    let variant = match hex.as_bytes()[16] {
        b'0' | b'4' | b'8' | b'c' => '8',
        b'1' | b'5' | b'9' | b'd' => '9',
        b'2' | b'6' | b'a' | b'e' => 'a',
        _ => 'b',
    };
    format!(
        "{}-{}-8{}-{variant}{}-{}",
        &hex[..8],
        &hex[8..12],
        &hex[13..16],
        &hex[17..20],
        &hex[20..32]
    )
}

/// True for a boot a Windows build before #1768 recorded: the boot environment GUID, which stays the same
/// across a restart, so it shows neither a restart nor its absence. Every Windows boot recorded since is a
/// version 8 UUID ([`windows_fence_boot_id`]). A format check, the same on every platform.
pub fn legacy_windows_fence_boot(boot: &FenceBoot) -> bool {
    boot.kernel_domain == WINDOWS_DOMAIN && !(is_uuid(&boot.boot_id) && boot.boot_id.as_bytes()[14] == b'8')
}

const WINDOWS_DOMAIN: &str = "win32:host";

fn windows_fence_boot(start: &WindowsStart) -> Result<FenceBoot> {
    checked(FenceBoot {
        boot_id: windows_fence_boot_id(&start.machine, start.boot_count),
        host_hash: fence_hash(&start.machine),
        kernel_domain: WINDOWS_DOMAIN.to_owned(),
    })
}

pub fn fence_boot() -> Result<FenceBoot> {
    if cfg!(windows) {
        return windows_fence_boot(&windows_start()?);
    }
    if cfg!(target_os = "linux") {
        let namespace = fs::stat("/proc/self/ns/net")?;
        let machine = fs::read_text("/etc/machine-id")?;
        let machine = machine.trim();
        let named = machine.len() == 32 && machine.bytes().all(|byte| matches!(byte, b'a'..=b'f' | b'0'..=b'9'));
        if !named || machine.bytes().all(|byte| byte == b'0') {
            return Err(unavailable("Host identity unavailable"));
        }
        return checked(FenceBoot {
            kernel_domain: format!("{}:{}", namespace.dev as i64, namespace.ino as i64),
            boot_id: fs::read_text("/proc/sys/kernel/random/boot_id")?.trim().to_owned(),
            host_hash: fence_hash(machine),
        });
    }
    if cfg!(target_os = "macos") {
        let registry = macos_command("/usr/sbin/ioreg", &["-rd1", "-c", "IOPlatformExpertDevice"])?;
        let session = macos_command("/usr/sbin/sysctl", &["-n", "kern.bootsessionuuid"])?;
        let machine = macos_machine(registry.trim())
            .map(str::to_lowercase)
            .filter(|machine| is_uuid(machine))
            .ok_or_else(|| unavailable("Host identity unavailable"))?;
        return checked(FenceBoot {
            kernel_domain: "host".to_owned(),
            boot_id: session.trim().to_lowercase(),
            host_hash: fence_hash(&machine),
        });
    }
    Err(unavailable("First-run fence platform unavailable"))
}

/// `/"IOPlatformUUID"\s*=\s*"([0-9a-f-]{36})"/i`
fn macos_machine(registry: &str) -> Option<&str> {
    let lower = registry.to_ascii_lowercase();
    let name = "\"ioplatformuuid\"";
    lower.match_indices(name).find_map(|(at, _)| {
        let rest = registry[at + name.len()..].trim_start().strip_prefix('=')?;
        let rest = rest.trim_start().strip_prefix('"')?;
        let (uuid, end) = (rest.get(..36)?, rest.get(36..)?);
        let named = uuid.bytes().all(|byte| byte.is_ascii_hexdigit() || byte == b'-');
        (named && end.starts_with('"')).then_some(uuid)
    })
}

/// Runs one of the system's own programs with no environment, for at most two seconds.
fn macos_command(file: &str, arguments: &[&str]) -> Result<String> {
    use std::process::{Command, Stdio};
    let failed = |what: &str| OrreryError::plain(format!("Command failed: {file} {}{what}", arguments.join(" ")));
    let mut child = Command::new(file)
        .args(arguments)
        .env_clear()
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| {
            NodeError::with_message(
                code_of(&error),
                "spawnSync",
                format!("spawnSync {file} {}", code_of(&error)),
            )
        })?;
    let output = child.stdout.take();
    let read = std::thread::spawn(move || {
        let mut text = Vec::new();
        if let Some(output) = output {
            let _ = std::io::Read::read_to_end(&mut std::io::Read::take(output, 65_537), &mut text);
        }
        text
    });
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    let status = loop {
        if let Some(status) = child.try_wait().ok().flatten() {
            break Some(status);
        }
        if std::time::Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            break None;
        }
        std::thread::sleep(Duration::from_millis(2));
    };
    let text = read.join().unwrap_or_default();
    match status {
        Some(status) if status.success() && text.len() <= 65_536 => Ok(fs::to_text(text)),
        Some(_) => Err(failed("")),
        None => Err(failed(" (ETIMEDOUT)")),
    }
}

/// ext2, ext3 and ext4, XFS, Btrfs, and overlay.
const LOCAL_VOLUMES: [u64; 4] = [0xef53, 0x5846_5342, 0x9123_683e, 0x794c_7630];

/// Whether the file system that `statfs` calls `kind` is a local, persistent one.
fn is_local(kind: u64) -> bool {
    LOCAL_VOLUMES.contains(&kind)
}

/// The device in `df -P`'s answer for one path. `diskutil info` takes a disk, a device or a mount point and
/// refuses any other folder, so the folder's own device has to be found first. A network share or an automount
/// has no `/dev/disk` and is refused.
fn fence_device(df: &str) -> Result<String> {
    let line = string::trim_end(df).rsplit('\n').next().unwrap_or_default();
    let found = regexp!(r"^(\/dev\/disk\d+(?:s\d+)*)\s").exec(line);
    let device = found.as_ref().and_then(|found| found.get(1));
    device
        .map(str::to_owned)
        .ok_or_else(|| unavailable("First-run fence volume unavailable"))
}

/// Local single-host volumes only. Overlay permits disposable Linux reference tests.
pub fn assert_fence_volume(path: &str) -> Result<()> {
    if cfg!(windows) {
        return windows_directory(path, WindowsDirectoryMode::Directory).map(drop);
    }
    let local = if cfg!(target_os = "linux") {
        is_local(fs::statfs(path)?.kind)
    } else if cfg!(target_os = "macos") {
        let device = fence_device(&macos_command("/bin/df", &["-P", path])?)?;
        is_internal_apfs(&macos_command("/usr/sbin/diskutil", &["info", "-plist", &device])?)
    } else {
        false
    };
    if local {
        Ok(())
    } else {
        Err(unavailable("First-run fence volume unavailable"))
    }
}

/// `/<key>Internal<\/key>\s*<true\s*\/>/` and `/<key>FilesystemType<\/key>\s*<string>apfs<\/string>/`
fn is_internal_apfs(plist: &str) -> bool {
    let follows = |key: &str, then: &dyn Fn(&str) -> bool| {
        plist
            .match_indices(key)
            .any(|(at, _)| then(plist[at + key.len()..].trim_start()))
    };
    follows("<key>Internal</key>", &|rest| {
        rest.strip_prefix("<true")
            .is_some_and(|rest| rest.trim_start().starts_with("/>"))
    }) && follows("<key>FilesystemType</key>", &|rest| {
        rest.starts_with("<string>apfs</string>")
    })
}

/// Hash collisions only refuse another store. No random alternate port or namespace fallback.
pub fn fence_port(workspace: &FenceDirectory) -> u16 {
    let hash = crypto::sha256(js_json::stringify(workspace));
    let number = u32::from_be_bytes([hash[0], hash[1], hash[2], hash[3]]);
    (20_000 + number % 40_000) as u16
}

/// What the fence tells a process that asks it, from whichever thread. `None` is nothing yet.
pub type Observation = Box<dyn Fn() -> Option<Value> + Send>;

/// The held fence. It stays when this is dropped: only [`close`](Self::close) or the end of the process gives
/// it up.
#[derive(Debug)]
pub struct FirstRunFence {
    port: u16,
    closing: Arc<AtomicBool>,
    server: Option<JoinHandle<()>>,
    /// Not closed when this is dropped, as the socket is not.
    lock: ManuallyDrop<Option<WindowsLock>>,
}

/// Takes the workspace's fence, or fails when another writer has it.
pub async fn acquire_first_run_fence(workspace: &FenceDirectory, observation: Observation) -> Result<FirstRunFence> {
    let lock = if cfg!(windows) {
        Some(windows_lock(&to_windows(workspace))?)
    } else {
        None
    };
    let port = fence_port(workspace);
    // The lock, when there is one, goes with this function if the port is taken.
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port)).map_err(|error| {
        let code = code_of(&error);
        let reason = message_of(code);
        NodeError::with_message(code, "listen", format!("listen {code}: {reason} 127.0.0.1:{port}"))
    })?;
    let closing = Arc::new(AtomicBool::new(false));
    // A thread of its own, which the runtime cannot take down while the last writes are still landing. The
    // kernel closes the socket when the process ends, and not before.
    let server = {
        let closing = closing.clone();
        std::thread::Builder::new()
            .name("first-run-fence".to_owned())
            .spawn(move || serve(&listener, &closing, &observation))
            .map_err(|error| NodeError::new(&error, "listen"))?
    };
    Ok(FirstRunFence {
        port,
        closing,
        server: Some(server),
        lock: ManuallyDrop::new(lock),
    })
}

fn serve(listener: &TcpListener, closing: &AtomicBool, observation: &Observation) {
    loop {
        let connection = listener.accept();
        if closing.load(Ordering::SeqCst) {
            return;
        }
        match connection {
            Ok((mut socket, _)) => {
                let answer = observation().map_or("undefined".to_owned(), |value| js_json::stringify(&value));
                let _ = socket.set_write_timeout(Some(Duration::from_secs(1)));
                let _ = socket.write_all((answer + "\n").as_bytes());
                let _ = socket.shutdown(std::net::Shutdown::Write);
            }
            // Too many open files, most likely. The fence stands whether or not it can answer.
            Err(_) => std::thread::sleep(Duration::from_millis(50)),
        }
    }
}

impl FirstRunFence {
    pub fn listening(&self) -> bool {
        !self.closing.load(Ordering::SeqCst) && self.server.as_ref().is_some_and(|server| !server.is_finished())
    }

    /// Keeps the Windows lock to the end of the process, as the socket is.
    pub fn retain_lifetime(&mut self) -> Result<()> {
        self.lock.as_mut().map_or(Ok(()), WindowsLock::retain)
    }

    /// Gives the fence up. Once this returns the port is free.
    pub async fn close(mut self) -> Result<()> {
        self.closing.store(true, Ordering::SeqCst);
        let (port, server) = (self.port, self.server.take());
        let ended = tokio::task::spawn_blocking(move || {
            // The thread waits for a connection, and this is one.
            let _ = TcpStream::connect_timeout(&SocketAddr::from((Ipv4Addr::LOCALHOST, port)), Duration::from_secs(1));
            if let Some(server) = server {
                let _ = server.join();
            }
        });
        let _ = ended.await;
        self.lock.take().map_or(Ok(()), |mut lock| lock.release())
    }
}

/// What the holder of a workspace's fence says about itself, or `None` when nothing sensible answers.
pub async fn observe_first_run_fence(workspace: &FenceDirectory) -> Option<Value> {
    const QUIET: Duration = Duration::from_secs(1);
    let connecting = tokio::net::TcpStream::connect((Ipv4Addr::LOCALHOST, fence_port(workspace)));
    let mut socket = tokio::time::timeout(QUIET, connecting).await.ok()?.ok()?;
    let mut data = Vec::new();
    let mut chunk = [0; 4096];
    loop {
        let read = tokio::time::timeout(QUIET, socket.read(&mut chunk)).await.ok()?.ok()?;
        if read == 0 {
            return js_json::parse(&fs::to_text(data)).ok();
        }
        data.extend_from_slice(&chunk[..read]);
        if data.len() > 4096 {
            return None;
        }
    }
}

/// `name` as `prefix`, six digits and `suffix`.
fn six_digits<'a>(name: &'a str, prefix: &str, suffix: &str) -> Option<&'a str> {
    let digits = name.strip_prefix(prefix)?.strip_suffix(suffix)?;
    (digits.len() == 6 && digits.bytes().all(|byte| byte.is_ascii_digit())).then_some(digits)
}

/// The journal's attempt directories, oldest first, or `None` when its layout is not one the app writes. The
/// app folds settled history into a checkpoint, so numbering may start after 000001 once one exists;
/// checkpoint and folded-attempt entries are compaction state, never an attempt. The app's inspection verifies
/// the chain itself.
pub fn first_run_attempts(journal: &str) -> Result<Option<Vec<String>>> {
    let mut names = fs::readdir(journal)?;
    names.sort_by(|a, b| orrery_js::string::compare(a, b));
    let is_checkpoint = |name: &str| six_digits(name, "checkpoint-", ".json").is_some();
    let is_known = |name: &str| {
        six_digits(name, "", "").is_some()
            || is_checkpoint(name)
            || six_digits(name, "checkpoint-", ".pending").is_some()
            || six_digits(name, "discarded-", "").is_some()
    };
    let attempts: Vec<String> = names
        .iter()
        .filter(|name| six_digits(name, "", "").is_some())
        .cloned()
        .collect();
    let Some(start) = attempts.first().and_then(|name| name.parse::<usize>().ok()) else {
        return Ok(None);
    };
    let unknown = names.len() >= 256
        || !names.iter().all(|name| is_known(name))
        || (start != 1 && !names.iter().any(|name| is_checkpoint(name)))
        || attempts
            .iter()
            .enumerate()
            .any(|(index, name)| *name != format!("{:06}", start + index));
    Ok((!unknown).then_some(attempts))
}

/// What a first-run writer holds once [`enter_first_run_writer`] admits it, for checks only: it has no release
/// or close capability.
#[derive(Clone)]
pub struct FirstRunWriterHold {
    pub workspace: FenceDirectory,
    pub store: FenceDirectory,
    pub store_dir: String,
    pub reservation_id: String,
    /// This writer's own claim.
    pub claim_hash: String,
    /// The claim immediately before it in the journal, `None` for the first.
    pub previous: Option<String>,
    /// What [`check`](Self::check) asks.
    pub held: Rc<dyn Fn() -> bool>,
}

impl FirstRunWriterHold {
    /// True only while this process still holds the workspace's kernel-lifetime fence (no other participating
    /// writer can enter), its attempt is still the journal's latest with this writer recorded, and the store is
    /// the same directory the claim bound. Store carryover (#897) requires it to hold before, during and after
    /// the copy.
    pub fn check(&self) -> bool {
        (self.held)()
    }
}

/// Whether `path` or a directory above it holds a first run's ownership: the nearest one.
fn owned_root(path: &str) -> Result<Option<String>> {
    let mut path = fs::realpath(path)?;
    for _ in 0..256 {
        if holds_first_run_ownership(&path)? {
            return Ok(Some(path));
        }
        let parent = dirname(&path).to_owned();
        if parent == path {
            break;
        }
        path = parent;
    }
    Ok(None)
}

/// The nearest path at or above `path` that is there.
fn nearest_existing(path: &str) -> Result<String> {
    let mut path = path.to_owned();
    while !exists(&path)? {
        let parent = dirname(&path).to_owned();
        if parent == path {
            break;
        }
        path = parent;
    }
    Ok(path)
}

/// All CLI and bootstrap routes refuse first-run stores without the main-only launch capability. Returns the
/// writer's hold for a first-run store, `None` for any other store.
pub async fn enter_first_run_writer(
    config_dir: &str,
    store_dir: &str,
    token: Option<&str>,
) -> Result<Option<FirstRunWriterHold>> {
    let Some(root) = owned_root(config_dir)? else {
        // A programmatic/store alias outside the config root cannot bypass the journal.
        return match owned_root(&nearest_existing(store_dir)?)? {
            Some(_) => Err(unavailable("First-run writer requires the selected configuration")),
            None => Ok(None),
        };
    };
    let layout = first_run_layout(&root)?;
    let token = token.filter(|token| !token.is_empty());
    let Some(token) = token.filter(|_| root == config_dir && store_dir == layout.store) else {
        return Err(unavailable("First-run writer requires an owned launch capability"));
    };
    let workspace = fence_directory(&root)?;
    assert_fence_volume(&root)?;
    let writer: Arc<std::sync::OnceLock<String>> = Arc::default();
    let observed = writer.clone();
    let mut fence = acquire_first_run_fence(
        &workspace,
        Box::new(move || observed.get().map(|hash| Value::String(hash.clone()))),
    )
    .await?;
    let admission = Admission {
        root,
        store_dir: store_dir.to_owned(),
        layout,
        workspace,
    };
    // Read after acquiring: a delayed pre-recovery child cannot enter the retired attempt.
    let admitted = admission.admit(token, &writer).and_then(|admitted| {
        fence.retain_lifetime()?;
        Ok(admitted)
    });
    match admitted {
        Ok(admitted) => Ok(Some(admission.hold(fence, admitted))),
        Err(error) => {
            let _ = fence.close().await;
            Err(error)
        }
    }
}

/// The workspace a writer asks to enter.
struct Admission {
    root: String,
    store_dir: String,
    layout: FirstRunLayout,
    workspace: FenceDirectory,
}

struct Admitted {
    attempts_last: String,
    attempt: String,
    claim: FirstRunClaim,
    claim_text: String,
    writer_text: String,
    store: FenceDirectory,
}

impl Admission {
    fn admit(&self, token: &str, observed: &std::sync::OnceLock<String>) -> Result<Admitted> {
        let layout = &self.layout;
        let anchor = FirstRunAnchor::parse(&fence_read(&layout.anchor, FENCE_READ_LIMIT)?)?;
        if anchor.workspace != self.workspace || anchor.journal != fence_directory(&layout.journal)? {
            return Err(unavailable("First-run anchor changed"));
        }
        let last = first_run_attempts(&layout.journal)?.and_then(|names| names.last().cloned());
        let attempts_last = last.ok_or_else(|| unavailable("First-run attempt unavailable"))?;
        let attempt = join(&[&layout.journal, &attempts_last]);
        fence_directory(&attempt)?;
        let claim_text = fence_read(&join(&[&attempt, "claim.json"]), FENCE_READ_LIMIT)?;
        let claim = FirstRunClaim::parse(&claim_text)?;
        let entries = fs::readdir(&attempt)?;
        if entries != ["claim.json"]
            || claim.launch_hash != fence_hash(token)
            || claim.config_hash != fence_hash(&fence_read(&layout.config, 1024 * 1024)?)
            || claim.workspace != self.workspace
            || claim.boot != fence_boot()?
        {
            return Err(unavailable("First-run launch no longer authorized"));
        }
        if claim.store.is_none() == exists(&self.store_dir)? {
            return Err(unavailable("First-run store changed before launch"));
        }
        if let Some(store) = &claim.store
            && *store != fence_directory(&self.store_dir)?
        {
            return Err(unavailable("First-run store identity changed"));
        }
        if !exists(&self.store_dir)? {
            if cfg!(windows) {
                windows_private_child(&self.store_dir, None)?;
            } else {
                fs::mkdir_mode(&self.store_dir, 0o700)?;
                sync_directory(&self.root, OpenFlags::RDONLY)?;
            }
        }
        let store = fence_directory(&self.store_dir)?;
        if store.dev != self.workspace.dev {
            return Err(unavailable("First-run store volume changed"));
        }
        let boot = fence_boot()?;
        let writer = FirstRunWriter {
            reservation_id: claim.reservation_id.clone(),
            claim_hash: fence_hash(&claim_text),
            workspace: self.workspace.clone(),
            store: store.clone(),
            process_id: i64::from(process::pid()),
            generation: crypto::random_uuid(),
            boot_id: boot.boot_id,
            host_hash: boot.host_hash,
            kernel_domain: boot.kernel_domain,
        };
        let writer_text = js_json::stringify(&writer);
        fence_write(&join(&[&attempt, "writer.json"]), &writer)?;
        // The fence answers from a thread of its own: it may name the writer only once the record is durable.
        let _ = observed.set(fence_hash(&writer_text));
        Ok(Admitted {
            attempts_last,
            attempt,
            claim,
            claim_text,
            writer_text: writer_text + "\n",
            store,
        })
    }

    /// Does not give the runtime anything that closes or releases the fence.
    fn hold(self, fence: FirstRunFence, admitted: Admitted) -> FirstRunWriterHold {
        let (workspace, store, store_dir) = (self.workspace.clone(), admitted.store.clone(), self.store_dir.clone());
        let claim = admitted.claim.clone();
        let claim_hash = fence_hash(&admitted.claim_text);
        let still = move || -> Result<bool> {
            Ok(fence.listening()
                && fence_directory(&self.root)? == self.workspace
                && fence_directory(&self.store_dir)? == admitted.store
                && first_run_attempts(&self.layout.journal)?
                    .is_some_and(|names| names.last() == Some(&admitted.attempts_last))
                && fence_read(&join(&[&admitted.attempt, "claim.json"]), FENCE_READ_LIMIT)? == admitted.claim_text
                && fence_read(&join(&[&admitted.attempt, "writer.json"]), FENCE_READ_LIMIT)? == admitted.writer_text)
        };
        FirstRunWriterHold {
            workspace,
            store,
            store_dir,
            reservation_id: claim.reservation_id,
            claim_hash,
            previous: claim.previous,
            held: Rc::new(move || still().unwrap_or(false)),
        }
    }
}

fn exists(path: &str) -> Result<bool> {
    match fs::lstat(path) {
        Ok(_) => Ok(true),
        Err(error) if error.is("ENOENT") => Ok(false),
        Err(error) => Err(error.into()),
    }
}

// A first-run workspace's own names. One the app set up before the rename to Orrery holds them under the old
// names and keeps them: it is recognised under either name, and read under the names it was set up with.
// Nothing moves them: its receipt and native checks name these files.
const OWNERSHIP: &str = ".orrery-first-run-ownership";
const LEGACY_OWNERSHIP: &str = ".orca-first-run-ownership"; // rename-keep: app workspaces set up before the rename
const FIRST_RUN_STORE: &str = ".orrery";
const LEGACY_FIRST_RUN_STORE: &str = ".orca"; // rename-keep: app workspaces set up before the rename
const FIRST_RUN_CONFIG: &str = "orrery.config.yaml";
const LEGACY_FIRST_RUN_CONFIG: &str = "orca.config.yaml"; // rename-keep: app workspaces set up before the rename

fn owns_as(path: &str, name: &str) -> Result<bool> {
    Ok(exists(&join(&[path, name]))? || exists(&join(&[path, &format!("{name}.json")]))?)
}

/// Whether `path` holds a first-run ownership journal or anchor, under either name.
pub fn holds_first_run_ownership(path: &str) -> Result<bool> {
    Ok(owns_as(path, OWNERSHIP)? || owns_as(path, LEGACY_OWNERSHIP)?)
}

/// Where a first-run workspace keeps its things.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FirstRunLayout {
    pub journal: String,
    pub anchor: String,
    pub store: String,
    pub config: String,
}

/// Where the first-run workspace at `root` keeps its journal, anchor, store and config. It is one from before
/// the rename when it has no ownership under the current name and either has it under the old one, or has not
/// been started yet (no ownership at all) and holds only the old config.
pub fn first_run_layout(root: &str) -> Result<FirstRunLayout> {
    let legacy = !owns_as(root, OWNERSHIP)?
        && (owns_as(root, LEGACY_OWNERSHIP)?
            || (!exists(&join(&[root, FIRST_RUN_CONFIG]))? && exists(&join(&[root, LEGACY_FIRST_RUN_CONFIG]))?));
    let named = |name: &str, legacy_name: &str| join(&[root, if legacy { legacy_name } else { name }]);
    let journal = named(OWNERSHIP, LEGACY_OWNERSHIP);
    Ok(FirstRunLayout {
        anchor: format!("{journal}.json"),
        journal,
        store: named(FIRST_RUN_STORE, LEGACY_FIRST_RUN_STORE),
        config: named(FIRST_RUN_CONFIG, LEGACY_FIRST_RUN_CONFIG),
    })
}

/// Paths may be aliases or nested cwd values. Direct auth/demo mutations cannot bypass lifetime admission.
pub fn assert_no_unowned_first_run_mutation(input: &str) -> Result<()> {
    let mut path = fs::realpath(nearest_existing(input)?)?;
    for _ in 0..256 {
        if holds_first_run_ownership(&path)? {
            return Err(unavailable("First-run mutation requires owned daemon admission"));
        }
        let parent = dirname(&path).to_owned();
        if parent == path {
            return Ok(());
        }
        path = parent;
    }
    Err(unavailable("First-run mutation identity unavailable"))
}

#[cfg(test)]
#[path = "first_run_fence_tests.rs"]
mod tests;
