//! Authenticated, owner-only, write-once execution records. Public history never contains their plaintext.
//! From `packages/store/src/protected-file.ts`.
//!
//! Protected reads never reuse bytes from an earlier call: metadata (inode, size, nanosecond mtime and ctime)
//! cannot prove that a same-size rewrite in place did not happen, so every integrity decision authenticates
//! the contents that are on the disk now.
//!
//! Each record's file calls run together on the pool, so a write goes on to its end when its caller is gone.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, PoisonError};

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use futures_util::FutureExt as _;
use futures_util::future::{LocalBoxFuture, Shared};
use indexmap::IndexMap;
use orrery_base::{AsyncLocal, ErrorCode, OrreryError, Result, json};
use orrery_js::{buffer, json as js_json};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use zeroize::{Zeroize, Zeroizing};

use crate::crypto::{random_bytes, random_uuid};
use crate::error::{NodeError, SysResultExt};
use crate::fs::sync as fs;
use crate::fs::{OpenFlags, Stat, blocking};
use crate::path::{basename, dirname, join, resolve};

const KEY_FILE: &str = ".execution-key";
/// The key of a private directory in a store switched to SQLite (#339). The switch hard-links the key here,
/// then puts a marker that is not a key at `.execution-key`, so a released Orrery that never reads the store's
/// format marker (v0.7.0) finds its key unreadable and refuses the store before writing anything, rather than
/// writing records beside a database it does not know. Where this file exists it is the directory's key; it is
/// never created.
pub const SQLITE_KEY_FILE: &str = ".execution-key.sqlite";

const KEY_LENGTH: usize = 32;

fn is_key(name: &str) -> bool {
    name == KEY_FILE || name == SQLITE_KEY_FILE
}

/// Why a protected read failed, as far as it may be told. It is attached to the errors made here: an error's
/// code and message are nobody's proof of where it came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SafeFailure {
    Record,
    Limit,
}

/// Explicit owner projection on an already authorized failed operation. A generic RUN_STATE remains
/// ambiguous; this contains no cause, path, key or record.
fn protected_diagnostic() -> Value {
    json!({ "diagnostics": { "protectedState": "unavailable" } })
}

fn unreadable() -> OrreryError {
    OrreryError::new(
        ErrorCode::RunState,
        "protected execution record or key is missing, invalid or unreadable",
    )
    .with_details(protected_diagnostic())
}

/// The one refusal of a validator that keeps its name on the way out.
pub fn protected_record_invalid() -> OrreryError {
    OrreryError::new(ErrorCode::RunState, "protected execution record is missing or invalid")
        .with_details(protected_diagnostic())
        .attach(SafeFailure::Record)
}

fn over_limit() -> OrreryError {
    OrreryError::new(
        ErrorCode::RunState,
        "protected execution observation exceeds record limit",
    )
    .attach(SafeFailure::Limit)
}

/// Whatever failed below, as an error that carries nothing of it.
struct Refused;

impl From<NodeError> for Refused {
    fn from(_: NodeError) -> Self {
        Refused
    }
}

impl From<Refused> for OrreryError {
    fn from(_: Refused) -> Self {
        unreadable()
    }
}

type Checked<T> = std::result::Result<T, Refused>;

fn ensure(holds: bool) -> Checked<()> {
    if holds { Ok(()) } else { Err(Refused) }
}

/// Key bytes. They are cleared when the last holder lets go.
struct Key(Zeroizing<Vec<u8>>);

impl Key {
    fn of(bytes: Vec<u8>) -> Checked<Self> {
        let key = Self(Zeroizing::new(bytes));
        ensure(key.0.len() == KEY_LENGTH)?;
        Ok(key)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct DirectoryIdentity {
    dev: u64,
    ino: u64,
    mode: u32,
    uid: u32,
    gid: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FileIdentity {
    entry: DirectoryIdentity,
    nlink: u64,
    size: u64,
    mtime_ns: i128,
    ctime_ns: i128,
}

fn identity(info: &Stat) -> DirectoryIdentity {
    DirectoryIdentity {
        dev: info.dev,
        ino: info.ino,
        mode: info.mode,
        uid: info.uid,
        gid: info.gid,
    }
}

/// Nobody but the owner may read, write or enter it. Windows has no such bits.
fn owner_only(info: &Stat) -> bool {
    cfg!(windows) || info.mode & 0o077 == 0
}

fn safe_directory(info: &Stat) -> Checked<DirectoryIdentity> {
    ensure(info.is_directory() && owner_only(info))?;
    Ok(identity(info))
}

fn safe_file(info: &Stat) -> Checked<FileIdentity> {
    ensure(info.is_file() && owner_only(info))?;
    Ok(FileIdentity {
        entry: identity(info),
        nlink: info.nlink,
        size: info.size,
        mtime_ns: info.mtime_ns,
        ctime_ns: info.ctime_ns,
    })
}

fn optional_stat(path: &str) -> Checked<Option<Stat>> {
    Ok(fs::lstat(path).map(Some).unless("ENOENT")?.flatten())
}

/// The name of `dir`'s key: [`SQLITE_KEY_FILE`] once the store was switched, else `.execution-key`.
fn key_file_of(dir: &str) -> Checked<&'static str> {
    Ok(match optional_stat(&join(&[dir, SQLITE_KEY_FILE]))? {
        Some(_) => SQLITE_KEY_FILE,
        None => KEY_FILE,
    })
}

/// What was seen of one file, or of its absence. It never holds the file's contents.
#[derive(Clone, Debug, PartialEq, Eq)]
struct FileObservation {
    dir: String,
    name: String,
    directory: Option<DirectoryIdentity>,
    file: Option<FileIdentity>,
    digest: Option<[u8; 32]>,
}

/// Which records of one kind a directory had.
#[derive(Clone, Debug, PartialEq, Eq)]
struct NamesObservation {
    dir: String,
    prefix: String,
    directory: Option<DirectoryIdentity>,
    names: Vec<String>,
}

struct PrivateObservation {
    files: RefCell<IndexMap<(String, String), FileObservation>>,
    enumerations: RefCell<IndexMap<(String, String), NamesObservation>>,
    count: Cell<usize>,
    max_records: usize,
    active: Cell<bool>,
    failure: RefCell<Option<OrreryError>>,
}

thread_local! {
    /// The async context owns the capture. Neither the module nor a store holds observations, plaintext, keys
    /// or an authority that another request could use.
    static PRIVATE_OBSERVATION: AsyncLocal<PrivateObservation> = AsyncLocal::new();
}

fn observing() -> Option<std::rc::Rc<PrivateObservation>> {
    PRIVATE_OBSERVATION.with(AsyncLocal::get)
}

/// Whether what is read now is noted, to be looked at again later.
pub fn observing_private_reads() -> bool {
    observing().is_some()
}

/// The error to give for `error`: made new here, so that nothing of `error` gets out. It also fails the
/// observation that is under way, whatever its work does with the error.
fn observation_error(error: &OrreryError) -> OrreryError {
    let failure = match error.attached::<SafeFailure>() {
        Some(SafeFailure::Record) => protected_record_invalid(),
        Some(SafeFailure::Limit) => over_limit(),
        None => unreadable(),
    };
    if let Some(scope) = observing() {
        scope.failure.borrow_mut().get_or_insert_with(|| failure.clone());
    }
    failure
}

impl PrivateObservation {
    fn reserve(&self, count: usize) -> Result<()> {
        if let Some(failure) = self.failure.borrow().clone() {
            return Err(failure);
        }
        if !self.active.get() {
            return Err(unreadable());
        }
        if count > self.max_records - self.count.get() {
            return Err(observation_error(&over_limit()));
        }
        self.count.set(self.count.get() + count);
        Ok(())
    }

    fn capture(&self, record: FileObservation) -> Result<()> {
        let id = (record.dir.clone(), record.name.clone());
        let known = match self.files.borrow().get(&id) {
            Some(previous) if *previous != record => return Err(observation_error(&unreadable())),
            previous => previous.is_some(),
        };
        self.reserve(usize::from(!known))?;
        self.files.borrow_mut().insert(id, record);
        Ok(())
    }

    /// Reads a file and keeps what identifies it.
    async fn read(&self, dir: &str, name: Name) -> Result<(FileObservation, Option<Vec<u8>>)> {
        self.reserve(0)?;
        let dir = dir.to_owned();
        let (record, bytes) = blocking(move || -> Result<_> {
            let name = match name {
                Name::Is(name) => name,
                Name::Key => key_file_of(&dir)?.to_owned(),
            };
            Ok(inspect_private_file(&dir, &name, true)?)
        })
        .await?;
        self.capture(record.clone())?;
        Ok((record, bytes))
    }
}

enum Name {
    Is(String),
    /// Whichever file has the directory's key.
    Key,
}

/// A fresh read of a file by way of a digest, in bounded pieces that are cleared afterwards: a key travels
/// through here too. `None` when more than `limit` bytes come.
fn digest_of(file: &fs::File, limit: u64) -> Checked<Option<(u64, [u8; 32])>> {
    let mut chunk = Zeroizing::new(vec![0; 64 * 1024]);
    let (mut length, mut hash) = (0, Sha256::new());
    loop {
        let count = file.read(&mut chunk, None)?;
        if count == 0 {
            return Ok(Some((length, hash.finalize().into())));
        }
        length += count as u64;
        if length > limit {
            return Ok(None);
        }
        hash.update(&chunk[..count]);
    }
}

/// Fresh reads only. Without `read_bytes` it hashes, and neither parses nor decrypts.
fn inspect_private_file(directory: &str, name: &str, read_bytes: bool) -> Checked<(FileObservation, Option<Vec<u8>>)> {
    let dir = resolve(&[directory]);
    let path = join(&[&dir, name]);
    let mut record = FileObservation {
        dir: dir.clone(),
        name: name.to_owned(),
        directory: None,
        file: None,
        digest: None,
    };
    let Some(info) = optional_stat(&dir)? else {
        return Ok((record, None));
    };
    let directory = safe_directory(&info)?;
    record.directory = Some(directory);
    let Some(info) = optional_stat(&path)? else {
        ensure(safe_directory(&fs::lstat(&dir)?)? == directory)?;
        return Ok((record, None));
    };
    let identity = safe_file(&info)?;
    record.file = Some(identity);
    let file = fs::open(&path, OpenFlags::RDONLY | OpenFlags::NOFOLLOW)?;
    ensure(safe_file(&file.stat()?)? == identity)?;
    let mut bytes = None;
    let (length, digest) = if read_bytes {
        let read = file.read_file()?;
        let seen = (read.len() as u64, Sha256::digest(&read).into());
        bytes = Some(read);
        seen
    } else {
        digest_of(&file, u64::MAX)?.ok_or(Refused)?
    };
    let same = || -> Checked<()> {
        ensure(!is_key(name) || length == KEY_LENGTH as u64)?;
        ensure(safe_file(&file.stat()?)? == identity)?;
        ensure(safe_file(&fs::lstat(&path)?)? == identity)?;
        ensure(safe_directory(&fs::lstat(&dir)?)? == directory)
    };
    if let Err(refused) = same() {
        if is_key(name) {
            bytes.zeroize();
        }
        return Err(refused);
    }
    record.digest = Some(digest);
    file.close()?;
    Ok((record, bytes))
}

fn is_record_of(name: &str, prefix: &str) -> bool {
    name.starts_with(prefix) && name.ends_with(".json")
}

fn sorted(mut names: Vec<String>) -> Vec<String> {
    names.sort_by(|a, b| orrery_js::string::compare(a, b));
    names
}

/// The records of one kind. An error is the limit, or [`unreadable`].
fn inspect_private_names(directory: &str, prefix: &str, max_names: usize) -> Result<NamesObservation> {
    let mut found = NamesObservation {
        dir: resolve(&[directory]),
        prefix: prefix.to_owned(),
        directory: None,
        names: Vec::new(),
    };
    let Some(info) = optional_stat(&found.dir)? else {
        return Ok(found);
    };
    let stamp = safe_directory(&info)?;
    let names = fs::readdir_where(&found.dir, |name| is_record_of(name, prefix)).map_err(Refused::from)?;
    if names.len() > max_names {
        return Err(over_limit());
    }
    let now = fs::lstat(&found.dir).map_err(Refused::from)?;
    ensure(safe_directory(&now)? == stamp)?;
    found.directory = Some(stamp);
    found.names = sorted(names);
    Ok(found)
}

/// The records' names in a directory; `None` when it cannot be listed.
type Names = Option<Arc<[String]>>;

/// A directory being listed, and the listing that comes after for who asked meanwhile.
struct Listing {
    running: Shared<LocalBoxFuture<'static, Names>>,
    next: Option<Shared<LocalBoxFuture<'static, Names>>>,
}

thread_local! {
    static LISTINGS: RefCell<HashMap<String, Listing>> = RefCell::default();
}

async fn list(dir: String) -> Names {
    let names = blocking(move || {
        let names = fs::readdir_where(&dir, |name| is_record_of(name, "")).unless("ENOENT")?;
        Ok::<_, NodeError>(names.unwrap_or_default().into())
    });
    names.await.ok()
}

/// The names of the records in `dir`, by a listing that began after this call: a list over every run asks
/// once a run, and the directory holds several files of each. Calls that wait for the running listing share
/// the next.
async fn names_in(dir: &str) -> Names {
    let names = LISTINGS.with_borrow_mut(|listings| {
        // A listing that is over serves nobody who asks now.
        while let Some(listing) = listings.get_mut(dir)
            && listing.running.peek().is_some()
        {
            match listing.next.take() {
                Some(next) => listing.running = next,
                None => drop(listings.remove(dir)),
            }
        }
        let Some(listing) = listings.get_mut(dir) else {
            let running = list(dir.to_owned()).boxed_local().shared();
            let only = Listing {
                running: running.clone(),
                next: None,
            };
            listings.insert(dir.to_owned(), only);
            return running;
        };
        let (running, dir) = (listing.running.clone(), dir.to_owned());
        let after = async move {
            running.await;
            list(dir).await
        };
        listing.next.get_or_insert_with(|| after.boxed_local().shared()).clone()
    });
    names.await
}

/// The names in `dir` that start with `prefix` and end with `.json`. Filter membership, including an empty or
/// missing directory, belongs to the observation.
pub async fn private_json_names(dir: &str, prefix: &str) -> Result<Vec<String>> {
    let Some(scope) = observing() else {
        let names = names_in(dir).await.ok_or_else(unreadable)?;
        return Ok(names.iter().filter(|name| name.starts_with(prefix)).cloned().collect());
    };
    let observed = async {
        scope.reserve(0)?;
        let id = (resolve(&[dir]), prefix.to_owned());
        let previous = scope.enumerations.borrow().get(&id).cloned();
        let limit = previous
            .as_ref()
            .map_or(scope.max_records - scope.count.get(), |previous| previous.names.len());
        let (dir, prefix) = id.clone();
        let record = blocking(move || inspect_private_names(&dir, &prefix, limit)).await?;
        if previous.as_ref().is_some_and(|previous| *previous != record) {
            return Err(unreadable());
        }
        scope.reserve(if previous.is_some() { 0 } else { 1 + record.names.len() })?;
        let names = record.names.clone();
        scope.enumerations.borrow_mut().insert(id, record);
        Ok(names)
    };
    observed.await.map_err(|error| observation_error(&error))
}

/// What [`observe_private_reads`] saw: digests and identities only, which nothing can write out.
#[derive(Clone)]
pub struct PrivateReads(Arc<Reads>);

struct Reads {
    files: Vec<FileObservation>,
    enumerations: Vec<NamesObservation>,
}

impl PrivateReads {
    /// Fails when any of it has changed.
    pub async fn verify_unchanged(&self) -> Result<()> {
        let reads = self.0.clone();
        blocking(move || {
            for expected in &reads.files {
                let (record, _) = inspect_private_file(&expected.dir, &expected.name, false)?;
                ensure(record == *expected)?;
            }
            for expected in &reads.enumerations {
                let current = inspect_private_names(&expected.dir, &expected.prefix, expected.names.len())
                    .map_err(|_| Refused)?;
                ensure(current == *expected)?;
            }
            Ok(())
        })
        .await
    }

    /// The final publication check, with no turn of the event loop between it and what follows. It reads the
    /// key, inputs, payloads and sensitivity membership again, and never uses a remembered answer.
    pub fn assert_unchanged(&self) -> Result<()> {
        for expected in &self.0.files {
            assert_file_unchanged(expected)?;
        }
        for expected in &self.0.enumerations {
            ensure(names_now(expected)? == *expected)?;
        }
        Ok(())
    }
}

fn names_now(expected: &NamesObservation) -> Checked<NamesObservation> {
    let mut current = NamesObservation {
        directory: None,
        names: Vec::new(),
        ..expected.clone()
    };
    let Some(before) = optional_stat(&expected.dir)? else {
        return Ok(current);
    };
    let stamp = safe_directory(&before)?;
    let names = fs::readdir_where(&expected.dir, |name| is_record_of(name, &expected.prefix));
    let Some(names) = names.unless("ENOENT")? else {
        return Ok(current);
    };
    ensure(names.len() <= expected.names.len())?;
    let Some(after) = optional_stat(&expected.dir)? else {
        return Ok(current);
    };
    ensure(safe_directory(&after)? == stamp)?;
    current.directory = Some(stamp);
    current.names = sorted(names);
    Ok(current)
}

fn assert_file_unchanged(expected: &FileObservation) -> Checked<()> {
    let path = join(&[&expected.dir, &expected.name]);
    let Some(directory) = optional_stat(&expected.dir)? else {
        return ensure(expected.directory.is_none());
    };
    ensure(Some(safe_directory(&directory)?) == expected.directory)?;
    let Some(info) = optional_stat(&path)? else {
        return ensure(expected.file.is_none());
    };
    ensure(Some(safe_file(&info)?) == expected.file)?;
    let file = fs::open(&path, OpenFlags::RDONLY | OpenFlags::NOFOLLOW)?;
    ensure(Some(safe_file(&file.stat()?)?) == expected.file)?;
    let (length, digest) = digest_of(&file, info.size)?.ok_or(Refused)?;
    ensure(length == info.size)?;
    ensure(!is_key(&expected.name) || length == KEY_LENGTH as u64)?;
    ensure(Some(safe_file(&file.stat()?)?) == expected.file)?;
    ensure(Some(safe_file(&fs::lstat(&path)?)?) == expected.file)?;
    ensure(Some(safe_directory(&fs::lstat(&expected.dir)?)?) == expected.directory)?;
    ensure(Some(digest) == expected.digest)?;
    Ok(file.close()?)
}

/// Runs `work`, and notes every protected read in it, so that the caller can ask later whether what `work` saw
/// is still so. A read that failed fails this too, even if `work` went on without it.
pub async fn observe_private_reads<T>(
    max_records: usize,
    work: impl AsyncFnOnce() -> Result<T>,
) -> Result<(T, PrivateReads)> {
    if observing().is_some() {
        return Err(observation_error(&unreadable()));
    }
    let scope = std::rc::Rc::new(PrivateObservation {
        files: RefCell::default(),
        enumerations: RefCell::default(),
        count: Cell::new(0),
        max_records,
        active: Cell::new(true),
        failure: RefCell::default(),
    });
    let ending = Ending(scope.clone());
    let running = PRIVATE_OBSERVATION.with(|observation| observation.run(scope.clone(), work()));
    let value = running.await?;
    if let Some(failure) = scope.failure.borrow().clone() {
        return Err(failure);
    }
    drop(ending);
    let reads = Reads {
        files: scope.files.take().into_values().collect(),
        enumerations: scope.enumerations.take().into_values().collect(),
    };
    Ok((value, PrivateReads(Arc::new(reads))))
}

/// Ends an observation, also when its work is dropped.
struct Ending(std::rc::Rc<PrivateObservation>);

impl Drop for Ending {
    fn drop(&mut self) {
        self.0.active.set(false);
    }
}

/// Internal single-record validator boundary: no arbitrary error may escape a replay.
pub async fn validate_private_json<T>(
    read: impl AsyncFnOnce() -> Result<Vec<Option<Value>>>,
    validate: impl AsyncFnOnce(Vec<Value>) -> Result<T>,
) -> Result<T> {
    let validated = async {
        let records: Option<Vec<Value>> = read().await?.into_iter().collect();
        validate(records.ok_or_else(unreadable)?).await
    };
    validated.await.map_err(|error| observation_error(&error))
}

static SYNCED_DIRECTORIES: Mutex<Option<HashSet<String>>> = Mutex::new(None);

/// Makes `dir`, and refuses an existing one that is unsafe rather than silently changing who may use it.
fn make_private_directory(dir: &str) -> Checked<()> {
    fs::mkdir_all_mode(dir, 0o700)?;
    safe_directory(&fs::lstat(dir)?)?;
    // A durable file inside a new directory is not enough unless every newly created ancestor entry is durable
    // too. Sync the ancestry once per process before any key or record can be published; this also covers a
    // concurrent recursive mkdir that won.
    let synced = || SYNCED_DIRECTORIES.lock().unwrap_or_else(PoisonError::into_inner);
    if cfg!(windows) || synced().as_ref().is_some_and(|synced| synced.contains(dir)) {
        return Ok(());
    }
    let mut parent = dirname(dir);
    loop {
        sync_directory(parent)?;
        let next = dirname(parent);
        if next == parent {
            break;
        }
        parent = next;
    }
    synced().get_or_insert_default().insert(dir.to_owned());
    Ok(())
}

fn sync_directory(dir: &str) -> Checked<()> {
    let directory = fs::open(dir, OpenFlags::R)?;
    directory.sync()?;
    Ok(directory.close()?)
}

fn private_bytes(dir: &str, name: &str) -> Checked<Option<Vec<u8>>> {
    let read = || -> std::result::Result<Checked<Vec<u8>>, NodeError> {
        let directory = fs::lstat(dir)?;
        if safe_directory(&directory).is_err() {
            return Ok(Err(Refused));
        }
        let path = join(&[dir, name]);
        if safe_file(&fs::lstat(&path)?).is_err() {
            return Ok(Err(Refused));
        }
        let file = fs::open(&path, OpenFlags::RDONLY | OpenFlags::NOFOLLOW)?;
        if safe_file(&file.stat()?).is_err() {
            return Ok(Err(Refused));
        }
        let bytes = file.read_file()?;
        if safe_file(&file.stat()?).is_err() {
            return Ok(Err(Refused));
        }
        file.close()?;
        Ok(Ok(bytes))
    };
    read().unless("ENOENT")?.transpose()
}

/// An exclusive hard link makes concurrent creators of the first key choose one durable winner. Answers whether
/// this one won.
fn publish(dir: &str, name: &str, bytes: &[u8]) -> Checked<bool> {
    let last = join(&[dir, name]);
    let temporary = format!("{last}.{}.tmp", random_uuid());
    let published = || -> Checked<bool> {
        let file = fs::open_mode(&temporary, OpenFlags::WX, 0o600)?;
        file.write_all(bytes)?;
        file.sync()?;
        file.close()?;
        if fs::link(&temporary, &last).unless("EEXIST")?.is_none() {
            return Ok(false);
        }
        if !cfg!(windows) {
            sync_directory(dir)?;
        }
        Ok(true)
    };
    let published = published();
    let _ = fs::unlink(&temporary);
    published
}

fn key_for_reading(dir: &str) -> Checked<Key> {
    Key::of(private_bytes(dir, key_file_of(dir)?)?.ok_or(Refused)?)
}

/// The record whose name sorts first, without a list of them all: every write asks for it.
fn first_record(dir: &str) -> Checked<Option<String>> {
    let mut first: Option<String> = None;
    fs::readdir_where(dir, |name| {
        if name.ends_with(".json") && first.as_deref().is_none_or(|first| name < first) {
            first = Some(name.to_owned());
        }
        false
    })?;
    Ok(first)
}

fn key_for_writing(dir: &str) -> Checked<Key> {
    let key_file = key_file_of(dir)?;
    let mut key = private_bytes(dir, key_file)?;
    // A switched store's key is never manufactured: it was the store's key before the switch.
    if key.is_none() && key_file == KEY_FILE {
        // Never manufacture a replacement key for ciphertext already in this directory. Orphan temporary files
        // have no public references and are not committed records.
        if first_record(dir)?.is_none() {
            publish(dir, KEY_FILE, &*Zeroizing::new(random_bytes::<KEY_LENGTH>()))?;
        }
        // With a record there, a concurrent first writer may already have published both its key and record.
        key = private_bytes(dir, KEY_FILE)?;
    }
    let key = Key::of(key.ok_or(Refused)?)?;
    // A same-length but replaced key is corrupt too. Authenticate an existing record before accepting any
    // further writes, instead of creating a mixed-key, partially readable store.
    if authenticates_last_written(dir, &key) {
        return Ok(key);
    }
    if let Some(existing) = first_record(dir)? {
        let bytes = private_bytes(dir, &existing)?.ok_or(Refused)?;
        decode_record(dir, &existing, &bytes, &key)?;
    }
    Ok(key)
}

/// The record each directory was last given by this process: one to authenticate that is found without a list of
/// them all, which every write would take (#408). Only its name is kept. Its bytes are read again each time,
/// and where it does not vouch for the key, another record is looked for as before.
static LAST_WRITTEN: Mutex<Option<HashMap<String, String>>> = Mutex::new(None);

fn authenticates_last_written(dir: &str, key: &Key) -> bool {
    let last = LAST_WRITTEN.lock().unwrap_or_else(PoisonError::into_inner);
    let Some(name) = last.as_ref().and_then(|last| last.get(dir).cloned()) else {
        return false;
    };
    drop(last);
    let bytes = private_bytes(dir, &name).ok().flatten();
    bytes.is_some_and(|bytes| decode_record(dir, &name, &bytes, key).is_ok())
}

fn wrote(dir: &str, name: &str) {
    let mut last = LAST_WRITTEN.lock().unwrap_or_else(PoisonError::into_inner);
    last.get_or_insert_default().insert(dir.to_owned(), name.to_owned());
}

/// Binds ciphertext to its record's identity, while permitting a complete backup to move directories.
fn associated_data(dir: &str, name: &str) -> String {
    format!("orca:protected-execution:v1:{}:{name}", basename(dir)) // rename-keep: AEAD associated data of stored ciphertext
}

/// A record on the disk.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Envelope {
    version: u32,
    algorithm: String,
    nonce: String,
    ciphertext: String,
    tag: String,
}

const ALGORITHM: &str = "aes-256-gcm";
const NONCE_LENGTH: usize = 12;
const TAG_LENGTH: usize = 16;

fn decode_record(dir: &str, name: &str, bytes: &[u8], key: &Key) -> Checked<Value> {
    let envelope = js_json::parse(&buffer::to_utf8(bytes)).map_err(|_| Refused)?;
    let envelope: Envelope = js_json::from_value(envelope).map_err(|_| Refused)?;
    ensure(envelope.version == 1 && envelope.algorithm == ALGORITHM)?;
    let nonce: [u8; NONCE_LENGTH] = buffer::from_base64(&envelope.nonce).try_into().map_err(|_| Refused)?;
    let tag = buffer::from_base64(&envelope.tag);
    ensure(tag.len() == TAG_LENGTH)?;
    let mut sealed = buffer::from_base64(&envelope.ciphertext);
    sealed.extend_from_slice(&tag);
    let cipher = Aes256Gcm::new_from_slice(&key.0).map_err(|_| Refused)?;
    let aad = associated_data(dir, name);
    let payload = Payload {
        msg: &sealed,
        aad: aad.as_bytes(),
    };
    let text = cipher.decrypt(&Nonce::from(nonce), payload).map_err(|_| Refused)?;
    js_json::parse(&buffer::to_utf8(&text)).map_err(|_| Refused)
}

fn encode_record(dir: &str, name: &str, text: &str, key: &Key) -> Checked<String> {
    let nonce = random_bytes::<NONCE_LENGTH>();
    let cipher = Aes256Gcm::new_from_slice(&key.0).map_err(|_| Refused)?;
    let aad = associated_data(dir, name);
    let payload = Payload {
        msg: text.as_bytes(),
        aad: aad.as_bytes(),
    };
    let sealed = cipher.encrypt(&Nonce::from(nonce), payload).map_err(|_| Refused)?;
    let (ciphertext, tag) = sealed.split_at_checked(sealed.len() - TAG_LENGTH).ok_or(Refused)?;
    let envelope = Envelope {
        version: 1,
        algorithm: ALGORITHM.to_owned(),
        nonce: buffer::to_base64(&nonce),
        ciphertext: buffer::to_base64(ciphertext),
        tag: buffer::to_base64(tag),
    };
    Ok(js_json::stringify(&envelope) + "\n")
}

/// Reads and authenticates one record. `None` when there is none.
///
/// Parse and authentication failures never include source bytes or the error underneath.
pub async fn read_private_json(dir: &str, name: &str) -> Result<Option<Value>> {
    let (dir, name) = (dir.to_owned(), name.to_owned());
    let read = async {
        let Some(scope) = observing() else {
            return blocking(move || {
                let Some(bytes) = private_bytes(&dir, &name)? else {
                    return Ok(None);
                };
                let key = key_for_reading(&dir)?;
                Ok(Some(decode_record(&dir, &name, &bytes, &key)?))
            })
            .await;
        };
        let Some(bytes) = scope.read(&dir, Name::Is(name.clone())).await?.1 else {
            return Ok(None);
        };
        let key = scope.read(&dir, Name::Key).await?.1;
        let key = Key::of(key.ok_or_else(unreadable)?)?;
        blocking(move || Ok(Some(decode_record(&dir, &name, &bytes, &key)?))).await
    };
    read.await.map_err(|error: OrreryError| observation_error(&error))
}

/// A fresh, stable observation of the key for one replay call.
struct ReplayKey {
    key: Arc<Key>,
    directory: DirectoryIdentity,
    file: FileIdentity,
}

impl ReplayKey {
    fn is(&self, other: &Self) -> bool {
        self.directory == other.directory && self.file == other.file && self.key.0.ct_eq(&other.key.0).into()
    }
}

async fn replay_key(dir: &str) -> Result<ReplayKey> {
    if let Some(scope) = observing() {
        let (record, bytes) = scope.read(dir, Name::Key).await?;
        let (Some(bytes), Some(directory), Some(file)) = (bytes, record.directory, record.file) else {
            return Err(unreadable());
        };
        let key = Arc::new(Key::of(bytes)?);
        return Ok(ReplayKey { key, directory, file });
    }
    let dir = dir.to_owned();
    blocking(move || Ok(replay_key_now(&dir)?)).await
}

fn replay_key_now(dir: &str) -> Checked<ReplayKey> {
    let path = join(&[dir, key_file_of(dir)?]);
    let directory = safe_directory(&fs::lstat(dir)?)?;
    let identity = safe_file(&fs::lstat(&path)?)?;
    let file = fs::open(&path, OpenFlags::RDONLY | OpenFlags::NOFOLLOW)?;
    ensure(safe_file(&file.stat()?)? == identity)?;
    let key = Key(Zeroizing::new(file.read_file()?));
    let after = file.stat()?;
    let current = fs::lstat(&path)?;
    let current_directory = fs::lstat(dir)?;
    ensure(
        key.0.len() == KEY_LENGTH
            && safe_file(&after)? == identity
            && safe_file(&current)? == identity
            && safe_directory(&current_directory)? == directory,
    )?;
    file.close()?;
    Ok(ReplayKey {
        key: Arc::new(key),
        directory,
        file: identity,
    })
}

async fn read_with_key(dir: &str, name: &str, key: Arc<Key>) -> Result<Value> {
    let (dir, name) = (dir.to_owned(), name.to_owned());
    let Some(scope) = observing() else {
        return blocking(move || {
            let bytes = private_bytes(&dir, &name)?.ok_or(Refused)?;
            Ok(decode_record(&dir, &name, &bytes, &key)?)
        })
        .await;
    };
    let bytes = scope
        .read(&dir, Name::Is(name.clone()))
        .await?
        .1
        .ok_or_else(unreadable)?;
    blocking(move || Ok(decode_record(&dir, &name, &bytes, &key)?)).await
}

/// Internal multi-record replay boundary. Authenticates every record with the entry key, validates current
/// inputs and sensitivity, then requires the same fresh key bytes and identities before it returns any
/// plaintext. No authority survives this call or authorizes a write. These are entry and terminal
/// observations, not proof against every transient A -> B -> A edit.
pub async fn read_private_json_batch<T>(
    dir: &str,
    names: &[String],
    validate: impl AsyncFnOnce(Vec<Value>) -> Result<T>,
) -> Result<T> {
    let read = async {
        let entry = replay_key(dir).await?;
        let reads = names.iter().map(|name| read_with_key(dir, name, entry.key.clone()));
        let records = futures_util::future::try_join_all(reads).await?;
        let validated = validate(records).await;
        // A validator's refusal does not excuse a changed key or identity, which takes precedence.
        let terminal = replay_key(dir).await?;
        if !entry.is(&terminal) {
            return Err(unreadable());
        }
        validated.map_err(|error| match error.attached() {
            Some(SafeFailure::Record) => protected_record_invalid(),
            _ => unreadable(),
        })
    };
    read.await.map_err(|error| observation_error(&error))
}

/// Persists key and ciphertext before a public reference is published; failed appends may leave private
/// orphans. Answers `false` when the record is already there.
pub async fn write_private_json(dir: &str, name: &str, value: &impl Serialize) -> Result<bool> {
    let failed = || {
        OrreryError::new(
            ErrorCode::RunState,
            "protected execution record or key could not be written safely",
        )
    };
    if observing().is_some() {
        observation_error(&unreadable());
        return Err(failed());
    }
    let (dir, name, text) = (dir.to_owned(), name.to_owned(), js_json::stringify(value));
    let written = blocking(move || -> Result<bool> {
        make_private_directory(&dir)?;
        let key = key_for_writing(&dir)?;
        let record = encode_record(&dir, &name, &text, &key)?;
        let published = publish(&dir, &name, record.as_bytes())?;
        if published {
            wrote(&dir, &name);
        }
        Ok(published)
    });
    written.await.map_err(|_| failed())
}

#[cfg(test)]
#[path = "protected_file_tests.rs"]
mod tests;
