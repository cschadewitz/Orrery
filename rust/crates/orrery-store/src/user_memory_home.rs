//! The user-memory home (#1394, experimental flag `project-memory`; ADR 0012): where a user's own
//! entries that apply everywhere live, outside any one workspace store, so every workspace the
//! daemon owner opens reads the same ones.
//!
//! One home per OS account, in that account's state directory ([`user_memory_home_dir`]), laid out
//! like a store's workspace identity with the same owner-only checks: a marker published first,
//! `identity/owner` naming the principal whose home it is, `identity/id` holding the home's own
//! v4 UUID, and the journal at `memory/<id>.jsonl`. All of it is created in one locked
//! initialization, and every open checks all of it under the same lock: a brand-new home (nothing
//! there) is initialized, an initialized one opens only whole and only for its owner, and
//! anything in between (an interrupted initialization, a lost or damaged owner or identity, a
//! journal without a marker) is refused as damaged and never rebound. Repair is explicit and
//! offline. The journal takes only the owner's entries placed everywhere: a shared entry,
//! another user's entry, or one placed in a project or repo belongs in a workspace store.
//!
//! On POSIX every part must be this user's own and closed to everyone else. On Windows the
//! profile's inherited ACLs are not enough (they admit the Administrators group), so a home opens
//! there only with a `privacy` backend, the packaged first-run boundary: it creates the home's
//! directories with a protected DACL naming only this user and SYSTEM, which every file created
//! inside inherits, and every open checks the home, its marker and identity through it (owner is
//! this user, every ACE this user or SYSTEM, no other account can change the home's ancestry).
//! Without one, a Windows home is refused, never opened unverified.
//!
//! Ordinary store backups do not include the home: it has its own, account-scoped backup
//! ([`UserMemoryHome::backup`]), one owner-only file holding owner, identity and journal together.
//! Purging the journal does not reach a backup made before the purge. Only `orrery memory restore`
//! puts one back, so that is not here.
//!
//! Several daemons (one per workspace) may hold a home open at once: the journal is sequenced
//! on disk under its file lock, as every JSONL journal is. Nothing opens a home unless the flag
//! is on.

use std::collections::HashMap;
use std::rc::Rc;

use orrery_base::{Clock, ErrorCode, Logger, OrreryError, Result, SystemClock, finish, json, node_path};
use orrery_core::memory::MemoryState;
use orrery_js::{json as js, string};
use orrery_model::{MemoryEvent, MemoryEventInput, MemoryEventPayload, MemoryOwner, MemoryPlace};
use orrery_sys::durable_file::{create_durable, replace_file, sync_directory};
use orrery_sys::file_lock::{FileLockOptions, with_file_lock};
use orrery_sys::fs::{self, WriteOptions};
use orrery_sys::{crypto, os, process};

use crate::generated::user_memory_home::UserMemoryHomeBackup;
use crate::memory_store::{JsonlMemoryJournal, MEMORY_JOURNAL_DIR, MemoryAppendOptions, MemoryJournal};
use crate::memory_usage::MemoryUsageLog;
use crate::private_copy::{EntryKind, PosixPrivateCopy, PrivateCopyBackend};

/// The directory name under the state directory.
pub const USER_MEMORY_HOME: &str = "orrery-user-memory";

/// Taken around initialization and every open.
const LOCK: &str = ".home.lock";
/// Published first: a home that has it was initialized, or began to be.
const MARKER: &str = ".initialized";
const IDENTITY: &str = "identity";

/// The process's own, where not given.
#[derive(Clone, Debug, Default)]
pub struct UserMemoryHomeEnvironment {
    pub platform: Option<&'static str>,
    pub home: Option<String>,
    pub env: Option<HashMap<String, String>>,
}

/// Where this OS account's user-memory home is: `$XDG_STATE_HOME` (or `~/.local/state`) on
/// Linux and other POSIX systems, `~/Library/Application Support` on macOS, `%LOCALAPPDATA%` on
/// Windows, then `orrery-user-memory`. `None` when the base is not an absolute path: there is
/// then no home, and user memory placed everywhere is not kept.
pub fn user_memory_home_dir(environment: &UserMemoryHomeEnvironment) -> Result<Option<String>> {
    let platform = environment.platform.unwrap_or(os::PLATFORM);
    let home = match &environment.home {
        Some(home) => home.clone(),
        None => os::homedir()?,
    };
    let variable = |name: &str| {
        let value = match &environment.env {
            Some(env) => env.get(name).cloned(),
            None => std::env::var_os(name).map(|value| value.to_string_lossy().into_owned()),
        };
        value.filter(|path| node_path::is_absolute(path))
    };
    if platform == "win32" {
        let local = variable("LOCALAPPDATA");
        return Ok(local.map(|local| node_path::join(&[&local, USER_MEMORY_HOME])));
    }
    if !node_path::is_absolute(&home) {
        return Ok(None);
    }
    if platform == "darwin" {
        let dir = node_path::join(&[&home, "Library", "Application Support", USER_MEMORY_HOME]);
        return Ok(Some(dir));
    }
    let state = variable("XDG_STATE_HOME").unwrap_or_else(|| node_path::join(&[&home, ".local", "state"]));
    Ok(Some(node_path::join(&[&state, USER_MEMORY_HOME])))
}

#[derive(Clone, Default)]
pub struct UserMemoryHomeOptions {
    pub clock: Option<Rc<dyn Clock>>,
    pub logger: Option<Rc<dyn Logger>>,
    /// How the home's directories are created and checked private. Required on Windows (the
    /// packaged first-run boundary); on POSIX the owner-only mode and uid checks apply, and a
    /// backend given there is checked as well.
    pub privacy: Option<Rc<dyn PrivateCopyBackend>>,
    /// The platform whose rules apply; tests only.
    pub platform: Option<&'static str>,
}

fn invalid(message: impl AsRef<str>, dir: &str) -> OrreryError {
    OrreryError::new(ErrorCode::MemoryInvalid, message).with_details(json!({ "dir": dir }))
}

/// What a home checks a path as.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Part {
    Root,
    Entry(EntryKind),
}

/// The checks one home applies: POSIX mode and uid, and the privacy backend's when there is one.
struct HomeAccess {
    privacy: Option<Rc<dyn PrivateCopyBackend>>,
    platform: &'static str,
}

impl HomeAccess {
    fn new(dir: &str, options: &UserMemoryHomeOptions) -> Result<Self> {
        let platform = options.platform.unwrap_or(os::PLATFORM);
        if platform == "win32" && options.privacy.is_none() {
            let message = format!(
                "the user-memory home {dir} cannot be opened on Windows without the native boundary that makes it \
                 private"
            );
            let error = OrreryError::new(ErrorCode::MemoryInvalid, message);
            return Err(error.with_details(json!({ "dir": dir, "reason": "unverified" })));
        }
        Ok(HomeAccess {
            privacy: options.privacy.clone(),
            platform,
        })
    }

    async fn mkdir(&self, path: &str) -> Result<()> {
        match &self.privacy {
            Some(privacy) => privacy.mkdir(path).await,
            None => PosixPrivateCopy.mkdir(path).await,
        }
    }

    async fn owner_only(&self, path: &str, part: Part) -> Result<bool> {
        if !owner_only(path, part != Part::Entry(EntryKind::File), self.platform).await? {
            return Ok(false);
        }
        match (&self.privacy, part) {
            (None, _) => Ok(true),
            (Some(privacy), Part::Root) => privacy.private_root(path).await,
            (Some(privacy), Part::Entry(kind)) => privacy.private_entry(path, kind).await,
        }
    }
}

/// An open home. Clones are the same home.
#[derive(Clone)]
pub struct UserMemoryHome {
    dir: Rc<str>,
    id: Rc<str>,
    owner: Rc<str>,
    journal: JsonlMemoryJournal,
}

/// Open the user-memory home at `dir` for `owner`, creating it on first use. The directory must
/// be this OS user's own and closed to everyone else, as a store's workspace identity is; a home
/// first opened for another principal is refused with `MEMORY_INVALID`. On Windows `privacy` is
/// required (see the module comment).
pub async fn open_user_memory_home(dir: &str, owner: &str, options: UserMemoryHomeOptions) -> Result<UserMemoryHome> {
    if !node_path::is_absolute(dir) {
        return Err(invalid("the user-memory home must be an absolute path", dir));
    }
    if owner.is_empty() || owner.contains('\n') {
        return Err(invalid("a user-memory home belongs to one principal", dir));
    }
    let access = HomeAccess::new(dir, &options)?;
    let (dir, owner) = (dir.to_owned(), owner.to_owned());
    finish(async move { open(dir, owner, access, options).await }).await
}

async fn open(
    dir: String,
    owner: String,
    access: HomeAccess,
    options: UserMemoryHomeOptions,
) -> Result<UserMemoryHome> {
    if access.privacy.is_some() {
        // Create-only: an existing directory is checked below, never adopted by changing its ACL.
        fs::mkdir_all(node_path::dirname(&dir)).await?;
        if !present(&dir).await?
            && let Err(error) = access.mkdir(&dir).await
            && !present(&dir).await?
        {
            return Err(error); // or else another daemon created it first: check theirs
        }
    } else {
        fs::mkdir_all_mode(&dir, 0o700).await?;
    }
    if !access.owner_only(&dir, Part::Root).await? {
        let message =
            format!("the user-memory home {dir} must be a directory this user owns that no one else can open");
        return Err(invalid(message, &dir));
    }
    let lock = node_path::join(&[&dir, LOCK]);
    let id = with_file_lock(&lock, &FileLockOptions::default(), async |_| {
        initialize(&dir, &owner, &access).await
    })
    .await?;
    let clock = options.clock.unwrap_or_else(|| Rc::new(SystemClock));
    Ok(UserMemoryHome {
        journal: JsonlMemoryJournal::new(&dir, clock, options.logger),
        dir: dir.into(),
        id: id.into(),
        owner: owner.into(),
    })
}

impl UserMemoryHome {
    pub fn dir(&self) -> &str {
        &self.dir
    }

    /// The home's own identity, a v4 UUID; also its journal's id.
    pub fn id(&self) -> &str {
        &self.id
    }

    /// The principal whose home this is.
    pub fn owner(&self) -> &str {
        &self.owner
    }

    fn refuse(&self, message: impl AsRef<str>) -> OrreryError {
        invalid(format!("user-memory home: {}", message.as_ref()), &self.dir)
    }

    /// Check `input` against the home's entries and append it; only `owner`'s entries placed everywhere.
    pub async fn append(&self, input: MemoryEventInput, options: MemoryAppendOptions) -> Result<MemoryEvent> {
        if let MemoryEventPayload::MemoryAdded(added) = &input.payload {
            let own = matches!(&added.entry.owner, MemoryOwner::User(user) if *user.principal == *self.owner);
            if !own {
                return Err(self.refuse(format!("only {}'s own entries are kept here", self.owner)));
            }
            if !matches!(added.entry.place, MemoryPlace::Everywhere(_)) {
                return Err(self.refuse("only entries placed everywhere are kept here"));
            }
        }
        self.journal.append(&self.id, input, options).await
    }

    pub async fn read(&self) -> Result<Vec<MemoryEvent>> {
        self.journal.read(&self.id).await
    }

    pub async fn state(&self) -> Result<MemoryState> {
        self.journal.state(&self.id).await
    }

    /// Remove a forgotten entry's content from the home's journal (see [`MemoryJournal::purge`]).
    pub async fn purge(&self, entry_id: &str) -> Result<usize> {
        self.journal.purge(&self.id, entry_id).await
    }

    /// The read counters of the home's entries (#1404), kept beside its journal under its `id`.
    pub fn usage(&self) -> Rc<dyn MemoryUsageLog> {
        self.journal.usage()
    }

    /// Write the whole home (owner, identity and every journal event, read under the journal's
    /// lock) to a NEW owner-only file at `file`, flushed before it returns. An existing file is
    /// never overwritten.
    pub async fn backup(&self, file: &str) -> Result<()> {
        if !node_path::is_absolute(file) {
            return Err(OrreryError::new(
                ErrorCode::MemoryInvalid,
                "a home backup is written to an absolute path",
            ));
        }
        let (home, file) = (self.clone(), file.to_owned());
        finish(async move {
            let backup = UserMemoryHomeBackup {
                id: home.id().to_owned(),
                owner: home.owner().to_owned(),
                events: home.journal.snapshot(&home.id).await?,
            };
            create_durable(&file, js::stringify(&backup) + "\n").await?;
            Ok(sync_directory(node_path::dirname(&file)).await?)
        })
        .await
    }
}

/// Under the home's lock: initialize a brand-new home, or check an initialized one whole. Returns its id.
async fn initialize(dir: &str, owner: &str, access: &HomeAccess) -> Result<String> {
    const DIR: Part = Part::Entry(EntryKind::Dir);
    const FILE: Part = Part::Entry(EntryKind::File);
    let marker = node_path::join(&[dir, MARKER]);
    let identity = node_path::join(&[dir, IDENTITY]);
    let owner_file = node_path::join(&[&identity, "owner"]);
    let id_file = node_path::join(&[&identity, "id"]);
    if !present(&marker).await? {
        // Brand new means nothing at all: a journal or identity without the marker is damage.
        for leftover in [&identity, &node_path::join(&[dir, MEMORY_JOURNAL_DIR])] {
            if present(leftover).await? {
                return Err(damaged(dir));
            }
        }
        fs::write_file_with(&marker, "1\n", WriteOptions::new_file(0o600)).await?;
        access.mkdir(&identity).await?;
        publish(&owner_file, format!("{owner}\n")).await?;
        let id = crypto::random_uuid();
        publish(&id_file, format!("{id}\n")).await?;
        return Ok(id);
    }
    for (path, part) in [(&marker, FILE), (&identity, DIR), (&owner_file, FILE), (&id_file, FILE)] {
        if !access.owner_only(path, part).await? {
            return Err(damaged(dir));
        }
    }
    let (bound, id) = tokio::try_join!(fs::read_text(&owner_file), fs::read_text(&id_file))?;
    let id = string::trim(&id);
    let lower = !id.bytes().any(|byte| byte.is_ascii_uppercase());
    match bound.strip_suffix('\n') {
        Some(bound) if !bound.is_empty() && lower && crypto::is_uuid_v4(id) => {
            if bound == owner {
                return Ok(id.to_owned());
            }
            let message = format!("the user-memory home {dir} belongs to another principal");
            Err(invalid(message, dir))
        }
        _ => Err(damaged(dir)),
    }
}

/// Whether `path` exists at all, whatever it is.
async fn present(path: &str) -> Result<bool> {
    match fs::lstat(path).await {
        Ok(_) => Ok(true),
        Err(error) if error.is("ENOENT") => Ok(false),
        Err(error) => Err(error.into()),
    }
}

/// Whether `path` is a file (or directory) this user owns that no one else can open; `false`
/// when it is missing. Mode and uid on POSIX; on Windows only the kind, and the privacy backend
/// checks the ACL.
async fn owner_only(path: &str, directory: bool, platform: &str) -> Result<bool> {
    let info = match fs::lstat(path).await {
        Ok(info) => info,
        Err(error) if error.is("ENOENT") => return Ok(false),
        Err(error) => return Err(error.into()),
    };
    let kind = if directory { info.is_directory() } else { info.is_file() };
    let private = info.mode & 0o077 == 0 && Some(info.uid) == process::getuid();
    Ok(kind && (platform == "win32" || private))
}

/// Write `path` whole and owner-only: a reader sees the old file or the new one.
async fn publish(path: &str, text: String) -> Result<()> {
    let tmp = format!("{path}.tmp");
    fs::write_file_with(&tmp, text, WriteOptions::mode(0o600)).await?;
    Ok(replace_file(&tmp, path).await?)
}

fn damaged(dir: &str) -> OrreryError {
    let message = format!(
        "the user-memory home {dir} is damaged or was not fully initialized; restore a complete backup of it, or \
         repair it explicitly with every Orrery stopped"
    );
    OrreryError::new(ErrorCode::MemoryInvalid, message).with_details(json!({ "dir": dir, "reason": "damaged" }))
}
