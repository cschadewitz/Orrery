//! Whole copies of workspace files, kept for the pieces that are read of them (#2539).
//!
//! A file in a workspace may change between two pieces, so a piece is never read from it. The file is
//! copied once, whole, into a private folder of this daemon, and named by the SHA-256 of its bytes.
//! A copy is written under a staging name that is created exclusively (mode 0600), flushed to the disk
//! and then renamed to its hash. What is read back is hashed again, so a copy that was changed or cut
//! is not used.
//!
//! This holds bytes by their hash and decides nothing: which ref may be sent which copy is kept beside
//! the ref (`workspace.rs`), and a hash alone gets a caller nothing.
//!
//! At most `max_bytes` are on the disk, those being written included, the least recently used going
//! first, and each goes `idle_ms` after its last use, or `old_idle_ms` once there is a newer version of
//! its file (`old`, #2545). Whatever changes what is counted takes its turn (`in_turn`): room is looked
//! for and taken as one step, before a byte is written, and what is removed counts until it is off the
//! disk. The folder outlives a daemon that was killed, so the next one empties it before it uses it.
//! Only files this module names (a hash, or a staging name) are ever removed. Two daemons over one store
//! share the folder: a copy one of them removes is copied again by the other, or its piece is refused as
//! changed.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use async_trait::async_trait;
use indexmap::IndexMap;
use orrery_base::{Clock, ErrorCode, OrreryError, Promise, Result, Timeout, node_path, system_clock};
use orrery_contracts::agents::WorkspacePieces;
use orrery_core::util::hash::{sha256, sha256_bytes};
use orrery_js::buffer::to_hex;
use orrery_sys::durable_file::replace_file;
use orrery_sys::fs::{self, FileHandle, OpenFlags};
use orrery_sys::{crypto, os, process};
use sha2::{Digest as _, Sha256};
use tokio::sync::Mutex;

/// The most the folder holds. Four files of the largest size a daemon sends.
const MAX_BYTES: u64 = 1_073_741_824;
/// How long a copy is kept after it was last used.
const IDLE_MS: i64 = 30 * 60_000;
/// How long one that is not the newest version any more is kept after it was last used: a piece on a
/// slow line and the waits before it is asked for again fit in it.
const OLD_IDLE_MS: i64 = 2 * 60_000;
/// How many are kept, whatever their size.
const MAX_COPIES: usize = 4096;

fn lower_hex(text: &str, also: &[u8]) -> bool {
    let known = |byte: u8| matches!(byte, b'0'..=b'9' | b'a'..=b'f') || also.contains(&byte);
    text.bytes().all(known)
}

/// `/^[0-9a-f]{64}$/`: the name of a copy.
fn is_copy(name: &str) -> bool {
    name.len() == 64 && lower_hex(name, &[])
}

/// `/^staged-[0-9a-f-]{36}$/`: the name of one that is being written.
fn is_staged(name: &str) -> bool {
    name.strip_prefix("staged-")
        .is_some_and(|id| id.len() == 36 && lower_hex(id, b"-"))
}

/// Where a daemon over `store_dir` keeps its copies: a cache folder of this account, so that neither a
/// backup of the store nor one of the configuration takes them along. `cache` is what `XDG_CACHE_HOME`
/// says.
pub fn workspace_copies_dir(store_dir: &str, cache: Option<&str>) -> Result<String> {
    let base = match cache.filter(|cache| node_path::is_absolute(cache)) {
        Some(cache) => cache.to_owned(),
        None => node_path::join(&[&os::homedir()?, ".cache"]),
    };
    let store = sha256(store_dir);
    Ok(node_path::join(&[&base, "orrery", "workspace-files", &store[..32]]))
}

pub struct SnapshotOptions {
    pub max_bytes: u64,
    pub idle_ms: i64,
    /// No longer than `idle_ms`, whatever it says.
    pub old_idle_ms: i64,
    pub clock: Rc<dyn Clock>,
}

impl Default for SnapshotOptions {
    fn default() -> Self {
        SnapshotOptions {
            max_bytes: MAX_BYTES,
            idle_ms: IDLE_MS,
            old_idle_ms: OLD_IDLE_MS,
            clock: system_clock(),
        }
    }
}

struct Held {
    size: u64,
    used_at: Cell<i64>,
    /// There is a newer version of the file it is of.
    old: Cell<bool>,
}

/// Whether nothing is at `path` any more.
async fn removed(path: &str) -> bool {
    match fs::unlink(path).await {
        Ok(()) => true,
        Err(error) => error.is("ENOENT"),
    }
}

struct Folder {
    dir: String,
    options: SnapshotOptions,
    /// By hash, in the order they were last used, oldest first.
    held: RefCell<IndexMap<String, Rc<Held>>>,
    /// On the disk or about to be: what is held, being written, and being removed.
    bytes: Cell<u64>,
    turn: Mutex<()>,
    emptied: RefCell<Option<Promise<()>>>,
    timer: RefCell<Option<Timeout>>,
}

/// The copies in one folder.
pub struct Snapshots(Rc<Folder>);

impl Snapshots {
    pub fn new(dir: impl Into<String>, options: SnapshotOptions) -> Self {
        Snapshots(Rc::new(Folder {
            dir: dir.into(),
            options,
            held: RefCell::default(),
            bytes: Cell::new(0),
            turn: Mutex::new(()),
            emptied: RefCell::default(),
            timer: RefCell::default(),
        }))
    }

    pub fn dir(&self) -> &str {
        &self.0.dir
    }

    pub fn held_bytes(&self) -> u64 {
        self.0.bytes.get()
    }

    /// Whether the copy of `hash` is kept. One left alone for too long is not, also before it is removed.
    pub fn has(&self, hash: &str) -> bool {
        self.0.live(hash).is_some()
    }

    /// Whether the copy of `hash` is kept and still on the disk. If so, this is a use of it.
    pub async fn r#use(&self, hash: &str) -> bool {
        let folder = &self.0;
        // Looks again when the same bytes were kept anew meanwhile: that is another entry.
        while let Some(entry) = folder.live(hash) {
            if !folder.is_whole(hash, &entry).await {
                folder.in_turn(folder.release(hash, &entry)).await;
            } else if folder.used(hash, &entry) {
                return true;
            }
        }
        false
    }

    /// There is a newer version of the file it is of, so it goes sooner. Kept anew, it is not old.
    pub fn old(&self, hash: &str) {
        let Some(entry) = self.0.entry(hash) else { return };
        entry.old.set(true);
        self.0.wait();
    }

    /// Nobody can ask for it any more. It goes in its turn, whether or not anyone waits.
    pub fn drop(&self, hash: &str) {
        let Some(entry) = self.0.entry(hash) else { return };
        let (folder, hash) = (self.0.clone(), hash.to_owned());
        orrery_base::spawn(async move { folder.in_turn(folder.release(&hash, &entry)).await });
    }

    /// Removes what an earlier daemon left. Once; every other call here waits for it. It begins with this
    /// call, whether or not anyone waits.
    pub fn empty(&self) -> Promise<()> {
        let mut emptied = self.0.emptied.borrow_mut();
        emptied
            .get_or_insert_with(|| {
                let folder = self.0.clone();
                Promise::spawn(async move {
                    let names = match folder.own().await {
                        Ok(true) => fs::readdir(&folder.dir).await.unwrap_or_default(),
                        _ => Vec::new(),
                    };
                    for name in names.iter().filter(|name| is_copy(name) || is_staged(name)) {
                        // One that stays is in nobody's way: only its place on the disk is lost.
                        let _ = fs::unlink(folder.path(name)).await;
                    }
                })
            })
            .clone()
    }

    pub async fn stage(&self) -> Result<StagedSnapshot> {
        let folder = &self.0;
        self.empty().await;
        fs::mkdir_all_mode(&folder.dir, 0o700).await?;
        if !folder.own().await? {
            let message = "the folder for copies of workspace files is not private";
            return Err(OrreryError::new(ErrorCode::Internal, message));
        }
        let path = folder.path(&format!("staged-{}", crypto::random_uuid()));
        let file = fs::open_mode(&path, OpenFlags::WX, 0o600).await?;
        Ok(StagedSnapshot {
            folder: folder.clone(),
            path,
            file: RefCell::new(Some(file)),
            hash: RefCell::default(),
            size: Cell::new(0),
            ended: Cell::new(false),
        })
    }

    /// The copy of `hash`, or nothing when it is not kept any more or is not those bytes.
    pub async fn read(&self, hash: &str) -> Option<Vec<u8>> {
        let folder = &self.0;
        let entry = folder.live(hash)?;
        folder.used(hash, &entry);
        let (path, own) = (folder.path(hash), hash.to_owned());
        let bytes = fs::blocking(move || {
            let bytes = fs::sync::read_file(path)?;
            Ok::<_, OrreryError>((sha256_bytes(&bytes) == own).then_some(bytes))
        });
        if let Ok(Some(bytes)) = bytes.await {
            return Some(bytes);
        }
        folder.in_turn(folder.release(hash, &entry)).await;
        None
    }
}

impl Folder {
    fn path(&self, name: &str) -> String {
        node_path::join(&[&self.dir, name])
    }

    /// Whether the folder is there and is a folder of this account that no other may enter.
    async fn own(&self) -> Result<bool> {
        let stats = match fs::lstat(&self.dir).await {
            Ok(stats) => stats,
            Err(error) if error.is("ENOENT") => return Ok(false),
            Err(error) => return Err(error.into()),
        };
        if !stats.is_directory() {
            return Ok(false);
        }
        // Windows has neither: the folder is in the account's own profile there.
        let Some(account) = process::getuid() else {
            return Ok(true);
        };
        if stats.uid != account {
            return Ok(false);
        }
        if stats.mode & 0o077 != 0 {
            fs::chmod(&self.dir, 0o700).await?;
        }
        Ok(true)
    }

    /// Whether the copy is on the disk as a file of its size. Only `read` looks at the bytes.
    async fn is_whole(&self, hash: &str, entry: &Held) -> bool {
        let stats = fs::lstat(self.path(hash)).await;
        stats.is_ok_and(|stats| stats.is_file() && stats.size == entry.size)
    }

    fn entry(&self, hash: &str) -> Option<Rc<Held>> {
        self.held.borrow().get(hash).cloned()
    }

    fn live(&self, hash: &str) -> Option<Rc<Held>> {
        let entry = self.entry(hash)?;
        (self.options.clock.now() < self.until(&entry)).then_some(entry)
    }

    /// When it goes, if it is not used again.
    fn until(&self, entry: &Held) -> i64 {
        let SnapshotOptions {
            idle_ms, old_idle_ms, ..
        } = self.options;
        entry.used_at.get()
            + if entry.old.get() {
                idle_ms.min(old_idle_ms)
            } else {
                idle_ms
            }
    }

    /// Whether `entry` is still what is kept of `hash`.
    fn holds(&self, hash: &str, entry: &Rc<Held>) -> bool {
        let held = self.held.borrow();
        held.get(hash).is_some_and(|now| Rc::ptr_eq(now, entry))
    }

    /// Marks a use of `entry`; false when it was let go meanwhile.
    fn used(self: &Rc<Self>, hash: &str, entry: &Rc<Held>) -> bool {
        if !self.holds(hash, entry) {
            return false;
        }
        entry.used_at.set(self.options.clock.now());
        {
            let mut held = self.held.borrow_mut();
            held.shift_remove(hash);
            held.insert(hash.to_owned(), entry.clone());
        }
        self.wait();
        true
    }

    /// Runs `work` when every earlier one has ended. `work` must not wait for a turn of its own.
    async fn in_turn<T>(&self, work: impl Future<Output = T>) -> T {
        // A Tokio mutex is fair: it goes to whoever has waited longest.
        let _turn = self.turn.lock().await;
        work.await
    }

    /// Removes `entry`, the copy of `hash`, unless it was let go or kept anew meanwhile. In a turn.
    async fn release(&self, hash: &str, entry: &Rc<Held>) {
        if !self.holds(hash, entry) {
            return;
        }
        self.held.borrow_mut().shift_remove(hash);
        if removed(&self.path(hash)).await {
            self.bytes.set(self.bytes.get() - entry.size);
        }
    }

    /// Lets the least recently used one go. In a turn. Whether there was one.
    async fn drop_oldest(&self) -> bool {
        let oldest = self
            .held
            .borrow()
            .first()
            .map(|(hash, entry)| (hash.clone(), entry.clone()));
        let Some((hash, entry)) = oldest else { return false };
        self.release(&hash, &entry).await;
        true
    }

    /// Lets the least recently used go until `size` more bytes fit. In a turn, which also takes them.
    async fn make_room(&self, size: u64) -> Result<()> {
        while self.bytes.get() + size > self.options.max_bytes {
            if !self.drop_oldest().await {
                let message = "too many workspace files are being copied at once; try again";
                return Err(OrreryError::new(ErrorCode::RunState, message));
            }
        }
        Ok(())
    }

    /// Wakes when the first copy has been left alone for long enough.
    fn wait(self: &Rc<Self>) {
        self.timer.take();
        let first = self.held.borrow().values().map(|entry| self.until(entry)).min();
        let Some(first) = first else { return };
        let left = first - self.options.clock.now();
        let folder = Rc::downgrade(self);
        let wake = move || {
            let Some(folder) = folder.upgrade() else { return };
            orrery_base::spawn(async move {
                folder.in_turn(folder.drop_expired()).await;
                folder.wait();
            });
        };
        self.timer.replace(Some(Timeout::new(left.max(1).unsigned_abs(), wake)));
    }

    async fn drop_expired(&self) {
        let held = self.held.borrow().clone();
        for (hash, entry) in held {
            // One that is used again while it waits its turn, or while another is removed, stays.
            if self.live(&hash).is_none() {
                self.release(&hash, &entry).await;
            }
        }
    }
}

/// A copy being written. Ends with `keep` or `discard`.
pub struct StagedSnapshot {
    folder: Rc<Folder>,
    path: String,
    /// Open until it has ended.
    file: RefCell<Option<FileHandle>>,
    hash: RefCell<Sha256>,
    size: Cell<u64>,
    ended: Cell<bool>,
}

fn has_ended() -> OrreryError {
    OrreryError::plain("this copy has ended")
}

#[async_trait(?Send)]
impl WorkspacePieces for StagedSnapshot {
    async fn write(&self, piece: &[u8]) -> Result<()> {
        let from = self.size.get();
        let size = piece.len() as u64;
        let folder = &self.folder;
        let taken = folder.in_turn(async {
            if self.ended.get() {
                return Err(has_ended());
            }
            folder.make_room(size).await?;
            folder.bytes.set(folder.bytes.get() + size);
            self.size.set(self.size.get() + size);
            Ok(())
        });
        taken.await?;
        self.hash.borrow_mut().update(piece);
        let file = self.file()?;
        let mut written = 0;
        while written < piece.len() {
            written += file.write(&piece[written..], Some(from + written as u64)).await?;
        }
        Ok(())
    }
}

impl StagedSnapshot {
    fn file(&self) -> Result<FileHandle> {
        self.file.borrow().clone().ok_or_else(has_ended)
    }

    /// Its place is free once it is off the disk; what could not be removed goes on counting.
    async fn remove(&self) {
        let work = async {
            if removed(&self.path).await {
                self.give_back();
            }
        };
        self.folder.in_turn(work).await;
    }

    fn give_back(&self) {
        let bytes = &self.folder.bytes;
        bytes.set(bytes.get() - self.size.take());
    }

    /// Drops what was written, to start the copy again.
    pub async fn restart(&self) -> Result<()> {
        self.file()?.truncate(0).await?;
        self.folder.in_turn(async { self.give_back() }).await;
        self.hash.take();
        Ok(())
    }

    /// Publishes it under the hash of its bytes, which is returned.
    pub async fn keep(&self) -> Result<String> {
        let name = to_hex(&self.hash.take().finalize());
        self.ended.set(true);
        match self.publish(&name).await {
            Ok(()) => Ok(name),
            Err(error) => {
                self.remove().await;
                Err(error)
            }
        }
    }

    async fn publish(&self, name: &str) -> Result<()> {
        let folder = &self.folder;
        let file = self.file()?;
        let flushed = file.sync().await;
        drop(file);
        self.close().await?;
        flushed?;
        let work = async {
            let before = folder.held.borrow().get(name).cloned();
            // The same bytes are there. Windows does not replace a file that somebody has open.
            if let Some(before) = before
                && folder.is_whole(name, &before).await
                && folder.used(name, &before)
            {
                before.old.set(false);
                folder.wait();
                if removed(&self.path).await {
                    self.give_back();
                }
                return Ok(());
            }
            while folder.held.borrow().len() >= MAX_COPIES {
                folder.drop_oldest().await;
            }
            replace_file(&self.path, folder.path(name)).await?;
            let entry = Rc::new(Held {
                size: self.size.get(),
                used_at: Cell::new(folder.options.clock.now()),
                old: Cell::new(false),
            });
            {
                let mut held = folder.held.borrow_mut();
                // What was held under the name was not whole any more.
                if let Some(before) = held.shift_remove(name) {
                    folder.bytes.set(folder.bytes.get() - before.size);
                }
                held.insert(name.to_owned(), entry);
            }
            folder.wait();
            Ok(())
        };
        folder.in_turn(work).await
    }

    async fn close(&self) -> Result<()> {
        let file = self.file.borrow_mut().take();
        match file {
            Some(file) => Ok(file.close().await?),
            None => Ok(()),
        }
    }

    pub async fn discard(&self) -> Result<()> {
        if self.ended.replace(true) {
            return Ok(());
        }
        let closed = self.close().await;
        self.remove().await;
        closed
    }
}
