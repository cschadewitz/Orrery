//! Private copies of a whole store: the verified backup a change of the store's format takes first
//! (#566, #897, #910), and the backup slots Windows keeps for it.
//!
//! A carryover never converts in place without a way back:
//!
//! 1. No run may be active: every lease in the store has lapsed.
//! 2. The whole store is copied into `format-backups/.partial-…` and flushed, and every file's
//!    bytes are compared with the store's. The store must not have moved meanwhile.
//! 3. The current readers read a throwaway copy of that copy.
//! 4. [`StagedCarryover::commit`], just before the marker is written, checks the store once more and
//!    publishes the backup: by rename on POSIX, and on Windows into a slot file that is on disk
//!    already ([`backup_archive`](crate::backup_archive)).
//!
//! The newest [`STORE_FORMAT_BACKUP_RETENTION`] backups are kept, and the one the marker names; on
//! Windows (#910) the two slots are the retention.
//!
//! The copies hold the execution key and private records, so they are only ever written where a
//! [`PrivateCopyBackend`] has verified they stay private to this user: on POSIX an owner-only
//! backups directory, which nobody else can traverse; on Windows, where traversal is not a barrier,
//! every directory is created with an owner-only protected DACL and every directory and file copied
//! is verified owner-only afterwards (#897).

use std::collections::HashMap;
use std::rc::Rc;

use indexmap::IndexMap;
use orrery_base::{Json, LocalBoxFuture, OrreryError, Result, json, node_path, system_clock};
use orrery_js::regexp::RegExp;
use orrery_js::{buffer, date, json as js, number, regexp, string};
use orrery_store::{
    EntryKind, FileLeaseStore, LeaseStore as _, PrivateCopyBackend, STORE_SWITCH_FILE, STORE_WRITERS_DIR, file_stores,
    in_store_agent_area, lapsed,
};
use orrery_sys::durable_file::{create_copy, create_durable, sync_directory};
use orrery_sys::first_run_windows::windows_boot_count;
use orrery_sys::fs::{self, OpenFlags, RmOptions, sync};
use orrery_sys::{SysResult, SysResultExt as _, crypto};
use sha2::{Digest as _, Sha256};

use crate::backup_archive::{ArchiveDamaged, ArchiveEntry, read_archive, write_archive_slot};
use crate::fields;
use crate::generated::store_format_carryover::{Manifest, SlotIdentity};
use crate::sqlite::legacy_fence::SQLITE_SWITCH_DIR;

pub const STORE_FORMAT_BACKUP_DIR: &str = "format-backups";
pub const STORE_FORMAT_BACKUP_RETENTION: usize = 2;
pub const STORE_FORMAT_BACKUP_MANIFEST: &str = "format-backup.json";

/// Windows backup slots (#910), under `format-backups/`. Created whenever a Windows Orrery opens the
/// store for writing, each holding its [`SlotIdentity`]; usable once Windows has restarted since (the
/// boot that created it is no longer the current one), which proves its directory entry is on disk.
pub const STORE_FORMAT_BACKUP_SLOTS: [&str; 2] = ["store-backup-1.zip", "store-backup-2.zip"];

/// The desktop updater's handoff record (`update_handoff` in the daemon, #897).
pub const STORE_UPDATE_HANDOFF_FILE: &str = "update-handoff.json";

/// Orrery's private directory for its pre-tool hook's per-session files (#704, #1000): each open
/// session's context file and its telemetry spool, whose lines are not yet redacted. They are
/// transient, belong to sessions of this process only, and are never part of a store copy: a backup,
/// a carryover or a conversion leaves the directory out whole.
pub const HOOK_SESSION_DIR: &str = "private-execution/tool-hooks";

/// A step a test adds.
pub type Hook = Rc<dyn Fn() -> LocalBoxFuture<'static, Result<()>>>;

/// Windows' boot counter (`BootId`), or `None` when it cannot be read: no slot is then usable.
pub fn windows_boot_id() -> Option<i64> {
    windows_boot_count().and_then(|count| i64::try_from(count).ok())
}

fn backup_name() -> &'static RegExp {
    regexp!(r"^\d{4}-\d{2}-\d{2}T\d{2}-\d{2}-\d{2}-\d{3}Z-from-[a-z0-9-]{1,64}(-\d{1,4})?$")
}

fn scratch_name() -> &'static RegExp {
    regexp!(r"^\.(partial|validate)-[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$")
}

pub(crate) fn sha256_text() -> &'static RegExp {
    regexp!("^[0-9a-f]{64}$")
}

impl SlotIdentity {
    /// `SlotIdentitySchema.safeParse(value)`.
    fn read(value: &Json) -> Option<Self> {
        let all = value.as_object()?;
        if !fields::is_one(all, "format") || all.get("tool")? != Self::TOOL {
            return None;
        }
        let digits = regexp!(r"^\d{1,24}$");
        Some(SlotIdentity {
            slot: fields::text(all.get("slot")?, 64)?,
            volume: fields::matching(all.get("volume")?, digits)?,
            file: fields::matching(all.get("file")?, digits)?,
            created_boot: fields::count(all.get("createdBoot")?)?,
        })
    }
}

impl Manifest {
    /// `ManifestSchema.safeParse(value)`.
    fn read(value: &Json) -> Option<Self> {
        let all = value.as_object()?;
        if !fields::is_one(all, "format") || all.get("tool")? != Self::TOOL {
            return None;
        }
        Some(Manifest {
            rule: fields::optional(all, "rule", |rule| rule.as_i64().filter(|rule| *rule == 2))?,
            from: fields::text(all.get("from")?, 64)?,
            to: fields::text(all.get("to")?, 64)?,
            created_at: fields::text(all.get("createdAt")?, 64)?,
            files: fields::count(all.get("files")?)?,
            signature: fields::matching(all.get("signature")?, sha256_text())?,
            slot: fields::optional(all, "slot", SlotIdentity::read)?,
        })
    }

    fn parse(text: &[u8]) -> Option<Self> {
        Self::read(&js::parse(&buffer::to_utf8(text)).ok()?)
    }
}

/// Which names a snapshot leaves out. Rule 1 left out every name ending in `.lock`, an agent's own
/// files in [`STORE_AGENT_AREAS`](orrery_store::STORE_AGENT_AREAS) included; rule 2 leaves out only
/// Orrery's locks (#2429). Rule 1 is still applied to compare a store with a record an earlier Orrery
/// made.
#[derive(Clone, Copy, PartialEq, Eq)]
enum SnapshotRule {
    One,
    Two,
}

/// Never copied or compared: the backups themselves, Orrery's locks, update-window guards, the
/// marker, the updater's handoff (rewritten by the carrying daemon itself before it copies), and who
/// has the store open (`store_writers` in orrery-store), which says nothing about its data.
fn skipped(name: &str, relative: &str, rule: SnapshotRule) -> bool {
    if name.ends_with(".lock") && (rule == SnapshotRule::One || !in_store_agent_area(relative)) {
        return true;
    }
    relative == name
        && (matches!(
            name,
            STORE_FORMAT_BACKUP_DIR | STORE_WRITERS_DIR | STORE_SWITCH_FILE | SQLITE_SWITCH_DIR
        ) || name.starts_with(".orca-update-window") // rename-keep: update window files of the protocol guard
            || name.starts_with("store-format.json")
            || name.starts_with(STORE_UPDATE_HANDOFF_FILE))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CarryoverFailure {
    Busy,
    Unreadable,
    BackupsUnsafe,
    FenceLost,
}

/// `CarryoverRefused`: an error of this kind carries its [`CarryoverFailure`]
/// (`error.attached::<CarryoverFailure>()`).
pub fn carryover_refused(failure: CarryoverFailure, message: impl AsRef<str>) -> OrreryError {
    OrreryError::plain(message).attach(failure)
}

fn is_refusal(error: &OrreryError) -> bool {
    error.attached::<CarryoverFailure>().is_some()
}

fn unsafe_copy(path: &str) -> OrreryError {
    carryover_refused(
        CarryoverFailure::BackupsUnsafe,
        format!(
            "{path} could not be verified as private to this user, so the store was not copied there. Nothing was changed."
        ),
    )
}

/// A check that says yes. One that fails to answer says no.
fn verified(answer: Result<bool>) -> bool {
    answer.unwrap_or(false)
}

/// A new private directory, verified; any failure is a refusal, never a half-private copy.
async fn private_directory(privacy: &dyn PrivateCopyBackend, path: &str) -> Result<()> {
    if privacy.mkdir(path).await.is_ok() && verified(privacy.private_entry(path, EntryKind::Dir).await) {
        return Ok(());
    }
    Err(unsafe_copy(path))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoreSnapshotEntry {
    pub kind: EntryKind,
    pub mode: u32,
    /// Only what a writer changes: size, mtime and inode for files.
    pub state: String,
}

impl StoreSnapshotEntry {
    pub(crate) fn file(info: &fs::Stat) -> Self {
        StoreSnapshotEntry {
            kind: EntryKind::File,
            mode: info.mode & 0o7777,
            state: format!("{}:{}:{}", info.size, info.mtime_ns, info.ino),
        }
    }
}

/// Every path of a store, parents before what is in them. Two are equal when they hold the same
/// entries, in any order (`sameStoreSnapshot`).
pub type StoreSnapshot = IndexMap<String, StoreSnapshotEntry>;

/// Every file and directory under `root` (backups, Orrery's locks and the hook's per-session files
/// excluded), with what identifies its content.
pub async fn snapshot_store(root: &str) -> Result<StoreSnapshot> {
    snapshot(root, SnapshotRule::Two).await
}

async fn snapshot(root: &str, rule: SnapshotRule) -> Result<StoreSnapshot> {
    let root = root.to_owned();
    fs::blocking(move || {
        let mut out = StoreSnapshot::new();
        walk(&root, "", rule, &mut out)?;
        Ok(out)
    })
    .await
}

fn walk(dir: &str, prefix: &str, rule: SnapshotRule, out: &mut StoreSnapshot) -> Result<()> {
    let mut names = sync::readdir(dir)?;
    names.sort_by(|a, b| string::compare(a, b));
    for name in names {
        let relative = if prefix.is_empty() {
            name.clone()
        } else {
            format!("{prefix}/{name}")
        };
        if skipped(&name, &relative, rule) || relative == HOOK_SESSION_DIR {
            continue;
        }
        let path = node_path::join(&[dir, &name]);
        let info = sync::lstat(&path)?;
        // Links are refused: a backup must be self-contained and the throwaway read copy isolated,
        // and neither holds if a link can point outside them.
        if info.is_symbolic_link() {
            return Err(carryover_refused(
                CarryoverFailure::Unreadable,
                format!(
                    "{path} is a link. This store cannot be carried forward automatically while it holds links; replace the link with what it points to, or restore a complete backup. Nothing was changed."
                ),
            ));
        }
        if info.is_directory() {
            let entry = StoreSnapshotEntry {
                kind: EntryKind::Dir,
                mode: info.mode & 0o7777,
                state: String::new(),
            };
            out.insert(relative.clone(), entry);
            walk(&path, &relative, rule, out)?;
        } else if info.is_file() {
            out.insert(relative, StoreSnapshotEntry::file(&info));
        }
        // Sockets, FIFOs and devices are not store data and are not copied.
    }
    Ok(())
}

fn signature_of(snapshot: &StoreSnapshot) -> String {
    let entries: Vec<_> = snapshot
        .iter()
        .map(|(path, entry)| json!([path, entry.kind.as_str(), entry.mode]))
        .collect();
    crypto::sha256_hex(js::stringify(&entries))
}

fn digest(path: &str) -> SysResult<String> {
    let file = sync::open(path, OpenFlags::R)?;
    let mut hash = Sha256::new();
    let mut chunk = vec![0; 1 << 16];
    loop {
        let read = file.read(&mut chunk, None)?;
        if read == 0 {
            break;
        }
        hash.update(&chunk[..read]);
    }
    file.close()?;
    Ok(buffer::to_hex(&hash.finalize()))
}

/// A `Date` of a file's, as `utimes` takes it: whole milliseconds, in seconds.
fn seconds(ms: f64) -> f64 {
    number::round(ms) / 1000.0
}

/// `target` is a new private directory; `entries` lists parents before their children.
async fn copy_tree(
    source: &str,
    target: &str,
    entries: &StoreSnapshot,
    privacy: &dyn PrivateCopyBackend,
) -> Result<()> {
    let of_kind = |kind| entries.iter().filter(move |(_, entry)| entry.kind == kind);
    // Directories first, private while filling; on POSIX their recorded modes are restored last.
    for (path, _) in of_kind(EntryKind::Dir) {
        private_directory(privacy, &node_path::join(&[target, path])).await?;
    }
    for (path, entry) in of_kind(EntryKind::File) {
        let (from, to) = (node_path::join(&[source, path]), node_path::join(&[target, path]));
        create_copy(&from, &to).await?;
        if !verified(privacy.private_entry(&to, EntryKind::File).await) {
            return Err(unsafe_copy(&to));
        }
        if cfg!(unix) {
            fs::chmod(&to, entry.mode).await?;
        }
        let info = fs::lstat(&from).await?;
        fs::utimes(&to, seconds(info.atime_ms()), seconds(info.mtime_ms())).await?;
    }
    if cfg!(unix) {
        for (path, entry) in of_kind(EntryKind::Dir).rev() {
            fs::chmod(node_path::join(&[target, path]), entry.mode).await?;
        }
    }
    // Every file is flushed already; flush each directory's entries, deepest first.
    for (path, _) in of_kind(EntryKind::Dir).rev() {
        sync_directory(node_path::join(&[target, path])).await?;
    }
    Ok(sync_directory(target).await?)
}

/// Whether every file's bytes are the same in both trees.
async fn verify_copy(source: &str, target: &str, entries: &StoreSnapshot) -> Result<bool> {
    let files: Vec<_> = entries
        .iter()
        .filter(|(_, entry)| entry.kind == EntryKind::File)
        .map(|(path, _)| (node_path::join(&[source, path]), node_path::join(&[target, path])))
        .collect();
    fs::blocking(move || {
        for (source, target) in files {
            if digest(&source)? != digest(&target)? {
                return Ok(false);
            }
        }
        Ok(true)
    })
    .await
}

/// Open everything the stores hold through the current readers, in a disposable copy.
async fn reads_under_current_format(copy: &str) -> Result<()> {
    let stores = file_stores(copy, None, None)?;
    for run in stores.events.list_runs().await? {
        stores.events.read(&run).await?;
    }
    stores.requests.list().await?;
    stores.work_items.list().await?;
    stores.artifacts.list(Default::default()).await?;
    stores.leases.list().await?;
    stores.plan.plans.list().await?;
    stores.plan.dependencies.list().await?;
    stores.plan.risks.list().await?;
    stores.plan.decisions.list().await?;
    for plan in stores.plan.journal.list_plans().await? {
        stores.plan.journal.read(&plan).await?;
    }
    Ok(())
}

/// The backups directory, created private; refuses one that is not a private directory of ours.
async fn backup_root(store_dir: &str, privacy: &dyn PrivateCopyBackend) -> Result<String> {
    let root = node_path::join(&[store_dir, STORE_FORMAT_BACKUP_DIR]);
    // Another carryover may create it meanwhile; it is verified below either way.
    if !present(&root).await? && privacy.mkdir(&root).await.is_err() && !present(&root).await? {
        return Err(unsafe_copy(&root));
    }
    let info = fs::lstat(&root).await?;
    if !info.is_directory() || !verified(privacy.private_root(&root).await) {
        return Err(carryover_refused(
            CarryoverFailure::BackupsUnsafe,
            format!(
                "{root} is not a private directory owned by this user, so no backup was written. Fix or move it aside, then start Orrery again."
            ),
        ));
    }
    Ok(root)
}

fn busy() -> OrreryError {
    carryover_refused(
        CarryoverFailure::Busy,
        "Another Orrery process changed this store while it was being backed up before the format change. Nothing was carried forward. Stop every other Orrery app, daemon and command using this workspace, then start Orrery again.",
    )
}

/// How a carryover copies and what it checks on the way.
pub struct CarryoverHooks<'a> {
    /// Injected for tests: runs once the copy is made.
    pub after_copy: Option<Hook>,
    /// Fails with [`CarryoverFailure::FenceLost`] once the writer fence no longer holds.
    pub fence: &'a dyn Fn() -> Result<()>,
    pub privacy: &'a dyn PrivateCopyBackend,
    /// Windows (#910): the backup slot ([`choose_backup_slot`]) the backup is archived into, in place
    /// and flushed, instead of being published by rename. Its identity goes into the manifest, so the
    /// archive itself records which slot it was written into.
    pub slot: Option<BackupSlot>,
    /// Reads the throwaway copy of the backup as the store it is, and fails when it cannot. The
    /// default reads a file store; a store on SQLite (the switch back to files) checks its database.
    pub reads: Option<&'a dyn Fn(String) -> LocalBoxFuture<'a, Result<()>>>,
}

/// A verified backup that is not published yet.
pub struct StagedCarryover<'a> {
    store_dir: String,
    root: String,
    partial: String,
    name: String,
    before: StoreSnapshot,
    fence: &'a dyn Fn() -> Result<()>,
    slot: Option<BackupSlot>,
}

/// Back the store up whole, verify the copy and that the store did not move, and read the store under
/// the current format. Fails with [`carryover_refused`].
pub async fn stage_carryover<'a>(
    store_dir: &str,
    from: &str,
    to: &str,
    now: i64,
    hooks: CarryoverHooks<'a>,
) -> Result<StagedCarryover<'a>> {
    (hooks.fence)()?;
    let leases = FileLeaseStore::new(store_dir, system_clock()).list().await.map_err(|error| {
        carryover_refused(
            CarryoverFailure::Busy,
            format!(
                "Run leases in this store could not be read, so it cannot be confirmed that no run is active: {}. Nothing was changed.",
                error.message()
            ),
        )
    })?;
    if let Some(live) = leases.iter().find(|lease| !lapsed(lease, date::now())) {
        return Err(carryover_refused(
            CarryoverFailure::Busy,
            format!(
                "Run {} is still being interpreted by pid {} on {}. The store format changes only once no run is active. Let it finish or stop it, then start Orrery again.",
                live.resource, live.pid, live.host
            ),
        ));
    }
    let root = backup_root(store_dir, hooks.privacy).await?;
    let partial = node_path::join(&[&root, &format!(".partial-{}", crypto::random_uuid())]);
    match copy_and_check(store_dir, &root, &partial, &hooks).await {
        Ok(before) => {
            let manifest = manifest(from, to, now, &before, hooks.slot.as_ref());
            let staged = StagedCarryover {
                store_dir: store_dir.to_owned(),
                root,
                partial,
                name: format!("{}-from-{from}", date::to_iso_string(now).replace([':', '.'], "-")),
                before,
                fence: hooks.fence,
                slot: hooks.slot,
            };
            match staged.write_manifest(&manifest).await {
                Ok(()) => Ok(staged),
                Err(error) => staged.discard(error).await,
            }
        }
        Err(error) => {
            fs::rm(&partial, RmOptions::all()).await?;
            Err(error)
        }
    }
}

fn manifest(from: &str, to: &str, now: i64, before: &StoreSnapshot, slot: Option<&BackupSlot>) -> Manifest {
    let files = before.values().filter(|entry| entry.kind == EntryKind::File).count();
    Manifest {
        rule: Some(2),
        from: from.to_owned(),
        to: to.to_owned(),
        created_at: date::to_iso_string(now),
        files: files as i64,
        signature: signature_of(before),
        slot: slot.map(|slot| slot.identity.clone()),
    }
}

/// Fills `partial`, and answers with what the store held.
async fn copy_and_check(
    store_dir: &str,
    root: &str,
    partial: &str,
    hooks: &CarryoverHooks<'_>,
) -> Result<StoreSnapshot> {
    let before = snapshot_store(store_dir).await?;
    private_directory(hooks.privacy, partial).await?;
    copy_tree(store_dir, partial, &before, hooks.privacy).await?;
    if let Some(after_copy) = &hooks.after_copy {
        after_copy().await?;
    }
    (hooks.fence)()?;
    if before != snapshot_store(store_dir).await? || !verify_copy(store_dir, partial, &before).await? {
        return Err(busy());
    }
    let validate = node_path::join(&[root, &format!(".validate-{}", crypto::random_uuid())]);
    let read = read_check(store_dir, partial, &validate, &before, hooks).await;
    // Whatever came of it, the throwaway copy goes.
    fs::rm(&validate, RmOptions::all()).await?;
    read?;
    (hooks.fence)()?;
    Ok(before)
}

/// The readers may write (keys, generation records); they get a throwaway copy, never the backup.
async fn read_check(
    store_dir: &str,
    partial: &str,
    validate: &str,
    before: &StoreSnapshot,
    hooks: &CarryoverHooks<'_>,
) -> Result<()> {
    let staged = snapshot_store(partial).await?;
    private_directory(hooks.privacy, validate).await?;
    copy_tree(partial, validate, before, hooks.privacy).await?;
    let read = async {
        match hooks.reads {
            Some(reads) => reads(validate.to_owned()).await?,
            None => reads_under_current_format(validate).await?,
        }
        // The readers may write, but only inside the throwaway copy: with links refused, every store
        // path resolves under the directory it was given. Prove that the backup and the store itself
        // were left exactly as they were.
        if staged != snapshot_store(partial).await? || !verify_copy(store_dir, partial, before).await? {
            return Err(OrreryError::plain("the read check changed the staged backup"));
        }
        Ok(())
    }
    .await;
    read.map_err(|error: OrreryError| {
        if is_refusal(&error) {
            return error;
        }
        carryover_refused(
            CarryoverFailure::Unreadable,
            format!(
                "This store could not be read by this Orrery before its format was changed, so nothing was changed: {}. Open it with the Orrery version that last wrote it, or restore a complete backup.",
                error.message()
            ),
        )
    })
}

impl StagedCarryover<'_> {
    /// The copy is durable (`create_copy`, `copy_tree`) before its manifest, and the manifest before
    /// the copy can be published.
    async fn write_manifest(&self, manifest: &Manifest) -> Result<()> {
        let file = node_path::join(&[&self.partial, STORE_FORMAT_BACKUP_MANIFEST]);
        create_durable(file, js::stringify_indent(manifest, 2) + "\n").await?;
        Ok(sync_directory(&self.partial).await?)
    }

    async fn discard<T>(&self, error: OrreryError) -> Result<T> {
        fs::rm(&self.partial, RmOptions::all()).await?;
        Err(error)
    }

    /// Just before the marker is written: check the store once more, then publish the backup. Answers
    /// with its path.
    pub async fn commit(self) -> Result<String> {
        match self.publish().await {
            Ok(backup) => Ok(backup),
            Err(error) => self.discard(error).await,
        }
    }

    async fn publish(&self) -> Result<String> {
        if self.before != snapshot_store(&self.store_dir).await? {
            return Err(busy());
        }
        if let Some(slot) = &self.slot {
            (self.fence)()?;
            archive_into(&slot.path, &self.partial, &self.before).await?;
            fs::rm(&self.partial, RmOptions::all()).await?;
            return Ok(slot.path.clone());
        }
        let mut target = node_path::join(&[&self.root, &self.name]);
        let mut number = 1;
        while present(&target).await? {
            target = node_path::join(&[&self.root, &format!("{}-{number}", self.name)]);
            number += 1;
        }
        // Checked with no await between it and the rename that publishes the backup.
        (self.fence)()?;
        fs::rename(&self.partial, &target).await?;
        sync_directory(&self.root).await?;
        Ok(target)
    }
}

async fn present(path: &str) -> SysResult<bool> {
    Ok(fs::lstat(path).await.unless("ENOENT")?.is_some())
}

async fn is_our_backup(root: &str, name: &str) -> Result<bool> {
    if !backup_name().test(name) {
        return Ok(false);
    }
    let backup = node_path::join(&[root, name]);
    if !fs::lstat(&backup).await?.is_directory() {
        return Ok(false);
    }
    let text = fs::read_file(node_path::join(&[&backup, STORE_FORMAT_BACKUP_MANIFEST])).await;
    Ok(text.is_ok_and(|text| Manifest::parse(&text).is_some()))
}

/// Keep the newest [`STORE_FORMAT_BACKUP_RETENTION`] verified backups and always `keep` (the one the
/// marker names). Remove scratch directories of interrupted carryovers. Leave anything else,
/// including entries that look like backups but carry no valid manifest.
pub async fn prune_format_backups(store_dir: &str, keep: &str, privacy: &dyn PrivateCopyBackend) -> Result<()> {
    let root = backup_root(store_dir, privacy).await?;
    let names = fs::readdir(&root).await?;
    for name in names.iter().filter(|name| scratch_name().test(name)) {
        // Windows can still list a scratch directory that this start has just removed: the name stays
        // until the last handle on it closes. An entry that is already gone needs no cleanup; any
        // other failure to inspect it still stops the start.
        let path = node_path::join(&[&root, name]);
        let info = fs::lstat(&path).await.unless("ENOENT")?;
        if info.is_some_and(|info| info.is_directory()) {
            fs::rm(&path, RmOptions::all()).await?;
        }
    }
    let mut ours = Vec::new();
    for name in names {
        if is_our_backup(&root, &name).await? {
            ours.push(name);
        }
    }
    ours.sort_by(|a, b| string::compare(a, b));
    let old = ours.len().saturating_sub(STORE_FORMAT_BACKUP_RETENTION);
    for name in &ours[..old] {
        let path = node_path::join(&[&root, name]);
        if path != keep {
            fs::rm(&path, RmOptions::all()).await?;
        }
    }
    Ok(())
}

/// Archive the staged, verified copy into `slot` (flushed before this returns), then read the archive
/// back and compare every entry with the staged copy. Fails when they differ.
async fn archive_into(slot: &str, partial: &str, entries: &StoreSnapshot) -> Result<()> {
    let mut listed: Vec<_> = entries.iter().map(|(path, entry)| (path.clone(), entry.kind)).collect();
    listed.push((STORE_FORMAT_BACKUP_MANIFEST.to_owned(), EntryKind::File));
    let (archive, expected) = {
        let partial = partial.to_owned();
        fs::blocking::<_, OrreryError, _>(move || {
            let mut archive = Vec::with_capacity(listed.len());
            let mut expected = HashMap::with_capacity(listed.len());
            for (path, kind) in listed {
                let staged = node_path::join(&[&partial, &path]);
                let (name, hash) = expected_entry(&path, kind, &staged)?;
                expected.insert(name, hash);
                let mtime = number::round(sync::lstat(&staged)?.mtime_ms()) as i64;
                archive.push(ArchiveEntry {
                    path,
                    kind,
                    mtime: Some(mtime),
                });
            }
            Ok((archive, expected))
        })
        .await?
    };
    write_archive_slot(slot, partial, archive).await?;
    if read_archive(slot, &[], None).await?.entries != expected {
        return Err(OrreryError::plain(format!(
            "the backup archived into {slot} does not match the staged copy"
        )));
    }
    Ok(())
}

/// An entry's name in an archive and what a listing says of it.
fn expected_entry(relative: &str, kind: EntryKind, path: &str) -> SysResult<(String, String)> {
    Ok(match kind {
        EntryKind::Dir => (format!("{relative}/"), String::new()),
        EntryKind::File => (relative.to_owned(), digest(path)?),
    })
}

/// A Windows backup slot a carryover may archive into.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BackupSlot {
    pub path: String,
    pub identity: SlotIdentity,
}

/// What a slot holds now: its own identity only, a store backup archive, or anything else.
enum SlotContent {
    Blank(SlotIdentity),
    Archive(SlotIdentity, Manifest),
    Other,
}

const IDENTITY_LIMIT: u64 = 4096;

const MANIFEST_ONLY: &[&str] = &[STORE_FORMAT_BACKUP_MANIFEST];

/// Read a slot's content: its identity, and for an archive the backup's manifest (only).
async fn read_slot(path: &str) -> SlotContent {
    try_read_slot(path).await.ok().flatten().unwrap_or(SlotContent::Other)
}

async fn try_read_slot(path: &str) -> Result<Option<SlotContent>> {
    let info = fs::lstat(path).await?;
    if !info.is_file() {
        return Ok(None);
    }
    // An identity is a short JSON object; anything else is read as an archive.
    if info.size <= IDENTITY_LIMIT {
        let head = fs::read_file(path).await?;
        if head.first() == Some(&b'{') {
            let identity = js::parse(&buffer::to_utf8(&head)).ok();
            let identity = identity.as_ref().and_then(SlotIdentity::read);
            return Ok(identity.map(SlotContent::Blank));
        }
    }
    let listing = read_archive(path, MANIFEST_ONLY, Some(MANIFEST_ONLY)).await?;
    let manifest = listing.texts.get(STORE_FORMAT_BACKUP_MANIFEST);
    let manifest = manifest.and_then(|text| Manifest::parse(text));
    Ok(manifest.and_then(|manifest| Some(SlotContent::Archive(manifest.slot.clone()?, manifest))))
}

/// Whether `identity` is this very file (same volume and file ID) and this slot's name.
async fn is_this_slot(path: &str, name: &str, identity: &SlotIdentity) -> bool {
    let actual = fs::lstat(path).await.ok();
    actual.is_some_and(|actual| {
        identity.slot == name && identity.volume == actual.dev.to_string() && identity.file == actual.ino.to_string()
    })
}

/// Overwrite `path` in place with this file's identity, flushed. The file is never replaced.
async fn write_identity(path: &str, name: &str, boot: i64) -> Result<()> {
    let info = fs::lstat(path).await?;
    let identity = SlotIdentity {
        slot: name.to_owned(),
        volume: info.dev.to_string(),
        file: info.ino.to_string(),
        created_boot: boot,
    };
    let bytes = (js::stringify(&identity) + "\n").into_bytes();
    let handle = fs::open(path, OpenFlags::R_PLUS).await?;
    let written: SysResult<()> = async {
        let length = bytes.len() as u64;
        handle.write(bytes, Some(0)).await?;
        handle.truncate(length).await?;
        handle.sync().await
    }
    .await;
    handle.close().await?;
    Ok(written?)
}

/// Windows (#910): make sure the backups directory and both backup slots exist, each private to this
/// user and recording its own identity. A slot whose identity is missing or names another file (copied
/// or replaced) is stamped anew with the current boot, unless it holds a backup archive, which is
/// never overwritten here. A slot stamped now is usable only after Windows restarts. With no `boot`
/// (BootId unreadable), slots are created but not stamped.
pub async fn ensure_backup_slots(store_dir: &str, privacy: &dyn PrivateCopyBackend, boot: Option<i64>) -> Result<()> {
    let root = backup_root(store_dir, privacy).await?;
    for name in STORE_FORMAT_BACKUP_SLOTS {
        let path = node_path::join(&[&root, name]);
        if !present(&path).await? {
            // Another Orrery may have created it meanwhile; it is checked below either way.
            create_durable(&path, "").await.unless("EEXIST")?;
        }
        let info = fs::lstat(&path).await?;
        if !info.is_file() || !verified(privacy.private_entry(&path, EntryKind::File).await) {
            return Err(unsafe_copy(&path));
        }
        let Some(boot) = boot else { continue };
        let kept = match read_slot(&path).await {
            // A backup, or anything else not empty and not an identity (a damaged backup, say), is kept.
            SlotContent::Archive(..) => true,
            SlotContent::Other => info.size > 0,
            SlotContent::Blank(identity) => is_this_slot(&path, name, &identity).await,
        };
        if !kept {
            write_identity(&path, name, boot).await?;
        }
    }
    Ok(())
}

/// The epochs `manifest` converted between are both ones the store has already settled on: a finished
/// carryover's backup, safe to overwrite once it is not the marker's own backup.
fn settled(manifest: &Manifest, marker_epoch: Option<&str>, history: &[&str]) -> bool {
    let place = |wanted: &str| history.iter().position(|epoch| *epoch == wanted);
    match (place(&manifest.to), marker_epoch.and_then(place)) {
        (Some(to), Some(marker)) => to <= marker,
        _ => false,
    }
}

/// What [`choose_backup_slot`] judges a slot by.
pub struct SlotChoice<'a> {
    /// The backup the marker names.
    pub keep: Option<&'a str>,
    pub boot: Option<i64>,
    pub marker_epoch: Option<&'a str>,
    pub history: &'a [&'a str],
}

/// Windows (#910): the backup slot a carryover may overwrite, or `None` when none may be yet. A slot
/// qualifies only if it is a private regular file whose recorded identity is this very file, created
/// in an earlier Windows session than the current one (`boot`), so its directory entry survived a
/// restart. It must not be `keep`, and if it holds an archive, that archive must be a settled one (see
/// [`find_recovery_record`]): a backup whose conversion the marker does not yet reflect is never
/// overwritten. A slot holding only its identity is preferred, then the archive written longest ago.
pub async fn choose_backup_slot(
    store_dir: &str,
    privacy: &dyn PrivateCopyBackend,
    choice: SlotChoice<'_>,
) -> Option<BackupSlot> {
    let boot = choice.boot?;
    let root = node_path::join(&[store_dir, STORE_FORMAT_BACKUP_DIR]);
    let mut eligible = Vec::new();
    for name in STORE_FORMAT_BACKUP_SLOTS {
        let path = node_path::join(&[&root, name]);
        if choice.keep == Some(&*path) {
            continue;
        }
        let file = fs::lstat(&path).await.is_ok_and(|info| info.is_file());
        if !file || !verified(privacy.private_entry(&path, EntryKind::File).await) {
            continue;
        }
        let (identity, manifest) = match read_slot(&path).await {
            SlotContent::Other => continue,
            SlotContent::Blank(identity) => (identity, None),
            SlotContent::Archive(identity, manifest) => (identity, Some(manifest)),
        };
        if identity.created_boot == boot || !is_this_slot(&path, name, &identity).await {
            continue;
        }
        let order = match manifest {
            Some(manifest) if !settled(&manifest, choice.marker_epoch, choice.history) => continue,
            Some(manifest) => manifest.created_at,
            None => String::new(),
        };
        eligible.push((order, BackupSlot { path, identity }));
    }
    eligible.sort_by(|(a, _), (b, _)| string::locale_compare(a, b));
    eligible.into_iter().next().map(|(_, slot)| slot)
}

#[derive(Clone, Debug, PartialEq)]
pub struct RecoveryRecord {
    pub path: String,
    pub manifest: Manifest,
}

#[derive(Debug, Default)]
pub struct RecoveryRecords {
    pub newer: Option<RecoveryRecord>,
    pub pending: Vec<RecoveryRecord>,
}

/// Windows (#910): a slot archive is the durable record of a carryover across marker loss. It is
/// flushed before the marker is created, and names its conversion (`from`, `to`) and its own slot.
/// Every slot is examined before anything is returned:
///
/// - `newer`: a record converting to an epoch outside `history` or after `current`, written by a
///   newer Orrery. It takes precedence over everything else: the store must not be opened.
/// - `pending`: every complete record (every entry passes its checksum) whose `from` is what the
///   marker says now (or "unmarked" with no marker) and whose `to` is not: unfinished, as the marker
///   may have been lost after it. More than one is ambiguous, and the caller refuses. An archive whose
///   own bytes prove it partly written is no record: it is kept, never overwritten while unsettled,
///   and the carryover uses the other slot. One that cannot be read at all stays a record, so the
///   caller refuses rather than guess.
pub async fn find_recovery_record(
    store_dir: &str,
    marker_epoch: Option<&str>,
    current: &str,
    history: &[&str],
) -> RecoveryRecords {
    let root = node_path::join(&[store_dir, STORE_FORMAT_BACKUP_DIR]);
    let place = |wanted: &str| history.iter().position(|epoch| *epoch == wanted);
    let mine = place(current);
    let mut records = RecoveryRecords::default();
    for name in STORE_FORMAT_BACKUP_SLOTS {
        let path = node_path::join(&[&root, name]);
        let SlotContent::Archive(identity, manifest) = read_slot(&path).await else {
            continue;
        };
        if !is_this_slot(&path, name, &identity).await {
            continue;
        }
        let to = place(&manifest.to);
        if to.is_none() || to > mine {
            if records.newer.is_none() {
                records.newer = Some(RecoveryRecord { path, manifest });
            }
        } else if manifest.from == marker_epoch.unwrap_or("unmarked")
            && Some(&*manifest.to) != marker_epoch
            // An archive whose own bytes prove it partly written (its manifest readable, some entry
            // short or failing its checksum) is no record: it was never flushed whole, so the marker,
            // created only after that flush, was never written and the store was never changed under
            // the new format; the old format is still in charge (#947). One that merely could not be
            // read (I/O, permissions) stays a record: the caller then refuses, changing nothing.
            && !proven_damaged(&path).await
        {
            records.pending.push(RecoveryRecord { path, manifest });
        }
    }
    records
}

/// Whether a full read of the archive in `path` proves it incomplete by its own bytes
/// ([`ArchiveDamaged`]). A read that itself fails (I/O, permissions) says nothing about its content.
async fn proven_damaged(path: &str) -> bool {
    let read = read_archive(path, &[], None).await;
    read.is_err_and(|error| error.attached::<ArchiveDamaged>().is_some())
}

/// Whether the store's files are, byte for byte, the ones archived in `slot` (a full read).
pub async fn store_matches_archive(store_dir: &str, slot: &str) -> bool {
    matches_archive(store_dir, slot).await.unwrap_or(false)
}

async fn matches_archive(store_dir: &str, slot: &str) -> Result<bool> {
    let mut archived = read_archive(slot, MANIFEST_ONLY, None).await?;
    let manifest = archived.texts.get(STORE_FORMAT_BACKUP_MANIFEST);
    let Some(manifest) = manifest.and_then(|text| Manifest::parse(text)) else {
        return Ok(false);
    };
    let rule = if manifest.rule == Some(2) {
        SnapshotRule::Two
    } else {
        SnapshotRule::One
    };
    let now = snapshot(store_dir, rule).await?;
    let store_dir = store_dir.to_owned();
    fs::blocking(move || {
        let mut expected = HashMap::with_capacity(now.len());
        for (path, entry) in &now {
            let (name, hash) = expected_entry(path, entry.kind, &node_path::join(&[&store_dir, path]))?;
            expected.insert(name, hash);
        }
        archived.entries.remove(STORE_FORMAT_BACKUP_MANIFEST);
        Ok(archived.entries == expected)
    })
    .await
}
