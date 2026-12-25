//! Switching a store between files and SQLite, and finishing or undoing a switch that was interrupted
//! (#339). The second half of store-format.ts.

use std::cell::Cell;
use std::rc::Rc;

use orrery_base::{ErrorCode, OrreryError, Result, finish, node_path};
use orrery_js::json as js;
use orrery_store::{
    EntryKind, PosixPrivateCopy, PrivateCopyBackend, SQLITE_LEGACY_WORKFLOWS_DIR, SQLITE_STORE_FORMAT_EPOCH,
    StoreWriterEntry, begin_store_switch, clear_dead_store_switch, live_store_writers,
};
use orrery_sys::durable_file::sync_directory;
use orrery_sys::file_lock::{FileLockOptions, with_file_lock};
use orrery_sys::fs::{self, RmOptions, Stat};
use orrery_sys::protected_file::SQLITE_KEY_FILE;
use orrery_sys::{SysResultExt as _, crypto};

use crate::generated::StoreFormatMarker;
use crate::sqlite::database::{SqliteDatabase, SqliteOptions, bind_sqlite_metadata, bound_store_id};
use crate::sqlite::export::{check_file_metadata, read_sqlite_metadata_export, write_file_metadata};
use crate::sqlite::legacy_fence::{
    LEGACY_FENCES, PathHook, SqliteSwitchJournal, begin_sqlite_switch_journal, end_sqlite_switch_journal,
    fence_legacy_metadata, legacy_fence_complete, prepare_sqlite_switch_dir, read_sqlite_switch_journal,
    record_sqlite_switch_journal, restore_legacy_metadata, sqlite_switch_dir, staged_files_dir,
    unfence_legacy_metadata, unfenced_paths,
};
use crate::sqlite::maintenance::{import_file_metadata_under_format_lock, verify_sqlite_metadata};
use crate::sqlite::stores::SQLITE_METADATA_FILE;
use crate::store_format::{
    Injected, STORE_FORMAT_EPOCH, Stamp, StoreFormatReason, StoreWriteFence, judge, read_store_format, refused, stamp,
    store_format_error, store_format_reason, sync_marker,
};
use crate::store_format_carryover::{
    CarryoverHooks, Hook, StoreSnapshot, StoreSnapshotEntry, prune_format_backups, snapshot_store, stage_carryover,
};
use crate::store_format_lock::STORE_FORMAT_LOCK;

/// How [`switch_store_to_sqlite`] and [`switch_store_to_files`] run.
#[derive(Clone)]
pub struct SwitchOptions {
    pub app_version: String,
    /// Where private copies may go; defaults to the POSIX owner-only backups directory.
    pub privacy: Option<Rc<dyn PrivateCopyBackend>>,
    /// The caller holds the store's exclusive writer fence (the desktop app's daemon, whose fence every
    /// supported Orrery that may write the app's workspace must hold first): checked before anything is
    /// changed, before the journal, before the marker is staged, and at the marker's rename. Once it no
    /// longer holds, the switch is refused (`FENCE_LOST`) and undone.
    pub fence: Option<Rc<dyn StoreWriteFence>>,
    pub injected: Injected,
    pub hooks: SwitchHooks,
}

impl SwitchOptions {
    pub fn new(app_version: impl Into<String>) -> Self {
        SwitchOptions {
            app_version: app_version.into(),
            privacy: None,
            fence: None,
            injected: Injected::default(),
            hooks: SwitchHooks::default(),
        }
    }

    fn holds_fence(&self, store_dir: &str, stays: &str) -> Result<()> {
        match &self.fence {
            Some(fence) if !fence.check() => Err(store_format_error(
                StoreFormatReason::FenceLost,
                format!(
                    "This Orrery no longer provably holds the only write access to {store_dir}, so it was not {stays}. Close every Orrery app, daemon and command using this workspace, then start Orrery again."
                ),
                store_dir,
            )),
            _ => Ok(()),
        }
    }
}

/// Injected for tests.
#[derive(Clone, Default)]
pub struct SwitchHooks {
    /// Runs once the metadata is written on the other side and checked, before the last checks.
    pub prepared: Option<Hook>,
    /// Runs after each path of the legacy fence is in place, or restored.
    pub step: Option<PathHook>,
    /// Runs after the last checks, just before the marker is written.
    pub before_marker: Option<Hook>,
    /// Runs between the marker's rename and its flush; a failure stands for a failed flush.
    pub after_marker_rename: Option<Hook>,
    /// Runs after the marker, before what the switch leaves is dropped.
    pub after_marker: Option<Hook>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SwitchOutcome {
    Switched {
        epoch: &'static str,
        backup: String,
    },
    /// The store was there already.
    Current {
        epoch: &'static str,
    },
}

async fn run(hook: &Option<Hook>) -> Result<()> {
    match hook {
        Some(hook) => hook().await,
        None => Ok(()),
    }
}

/// Refuse while another Orrery process has the store open.
fn refuse_writers(store_dir: &str, stays: &str) -> Result<()> {
    let writers = live_store_writers(store_dir)?;
    if writers.is_empty() {
        return Ok(());
    }
    let shown = |writer: &StoreWriterEntry| {
        let StoreWriterEntry {
            purpose,
            pid,
            host,
            app_version,
            ..
        } = writer;
        format!("{purpose} {} on {host}, Orrery {app_version}", js::stringify(pid))
    };
    let first: Vec<_> = writers.iter().take(3).map(shown).collect();
    let message = format!(
        "This store is open in {} other Orrery process{} ({}), so it stays on {stays}. Stop every Orrery app, daemon and command using it, then switch it again. Nothing was changed.",
        writers.len(),
        if writers.len() == 1 { "" } else { "es" },
        first.join("; ")
    );
    Err(store_format_error(StoreFormatReason::Busy, message, store_dir))
}

/// Run `work` on the store under the format lock, once an earlier switch that was interrupted is
/// finished or undone by its journal, with the marker as it is then.
async fn with_settled_store(
    store_dir: &str,
    work: impl AsyncFnOnce(Option<StoreFormatMarker>) -> Result<SwitchOutcome>,
) -> Result<SwitchOutcome> {
    let lock = node_path::join(&[store_dir, STORE_FORMAT_LOCK]);
    with_file_lock(&lock, &FileLockOptions::default(), async |_| {
        settle_sqlite_switch(store_dir, read_store_format(store_dir).await?.as_ref()).await?;
        let marker = read_store_format(store_dir).await?;
        if let Some(marker) = &marker {
            judge(store_dir, marker)?;
        }
        work(marker).await
    })
    .await
}

/// Run `work` while writers from this Orrery are told that a switch is running, and only when none has
/// the store open.
async fn announced(
    store_dir: &str,
    options: &SwitchOptions,
    stays: &str,
    work: impl AsyncFnOnce() -> Result<String>,
) -> Result<String> {
    let announcement = begin_store_switch(store_dir, &options.app_version)?;
    let backup = match refuse_writers(store_dir, stays) {
        Ok(()) => work().await,
        Err(error) => Err(error),
    };
    announcement.end()?;
    backup
}

/// Switch a store's metadata from files to SQLite (#339), with every other Orrery process using the
/// store stopped. Under the format lock (an earlier switch that was interrupted is first finished or
/// undone by its journal, [`settle_sqlite_switch`]):
///
/// 1. Only a store in this Orrery's current file format is switched (an older one is carried forward
///    first; an unmarked one is opened once first). A store already on SQLite is left as it is.
/// 2. Not on Windows yet: changing a store's format there waits for proof that the backup taken first
///    survives a power cut (#910, #947), exactly as carryover does.
/// 3. No other writer: the switch announces itself ([`store_writers`](orrery_store::store_writers)), so
///    writers from this Orrery refuse to open the store until it is over, and is refused while any
///    registered writer is alive, idle or not. Released Orrery versions do not register; the legacy
///    fence of step 7 keeps them out instead ([`legacy_fence`](crate::sqlite::legacy_fence)).
/// 4. A verified whole-store backup into `format-backups/`, refused while a run is active or while
///    anything writes ([`store_format_carryover`](crate::store_format_carryover)), and a read check of
///    the copy.
/// 5. The import ([`import_file_metadata_under_format_lock`]: read twice, decided and applied in one
///    transaction), a full [`verify_sqlite_metadata`], which must find nothing wrong, and the database
///    bound to this store with a new id (`store_binding`).
/// 6. The file metadata must still be exactly what the backup holds, and no writer registered: a write
///    that landed after the backup would be missing from the database, so the switch is refused instead.
/// 7. A durable journal (`.sqlite-switch/journal.json`), then the legacy fence: the files a released
///    Orrery reads first are replaced by markers it cannot open (the originals kept aside), and the file
///    metadata is checked again. Only then the marker: [`SQLITE_STORE_FORMAT_EPOCH`], naming the backup
///    and the database's id. A crash before the marker is undone by the journal, one after it is
///    finished. From here the store opens on SQLite only, on that database only, and an Orrery from
///    before this one refuses it as newer. The announcement is withdrawn after the marker.
///
/// Any refusal before step 7 leaves the store on files, in charge, exactly as before (a database the
/// import built is inert). Fails with a [`store_format_error`].
pub async fn switch_store_to_sqlite(store_dir: &str, options: SwitchOptions) -> Result<SwitchOutcome> {
    let store_dir = store_dir.to_owned();
    finish(async move {
        with_settled_store(&store_dir, async |marker| {
            let epoch = marker.as_ref().map(|marker| &*marker.epoch);
            if epoch == Some(SQLITE_STORE_FORMAT_EPOCH) {
                return Ok(SwitchOutcome::Current {
                    epoch: SQLITE_STORE_FORMAT_EPOCH,
                });
            }
            if epoch != Some(STORE_FORMAT_EPOCH) {
                let message = match epoch {
                    Some(epoch) => format!(
                        "This store is in store format {epoch}, not this Orrery's {STORE_FORMAT_EPOCH}. Carry it forward first (`orrery store carry-forward`), then switch it. Nothing was changed."
                    ),
                    None => "This store has no format marker yet. Open it once with this Orrery (start it, or run any command against it), then switch it. Nothing was changed.".to_owned(),
                };
                return Err(store_format_error(StoreFormatReason::SwitchRefused, message, &store_dir));
            }
            if options.injected.windows() {
                return Err(store_format_error(
                    StoreFormatReason::Undurable,
                    "This Orrery does not yet change a store's format on Windows, because it cannot yet prove that the backup it takes first survives a power cut. Switching to SQLite is such a change, so nothing was changed and the store stays on files.",
                    &store_dir,
                ));
            }
            let switch = async || switch_locked(&store_dir, &options).await;
            let backup = announced(&store_dir, &options, "files", switch).await?;
            Ok(SwitchOutcome::Switched {
                epoch: SQLITE_STORE_FORMAT_EPOCH,
                backup,
            })
        })
        .await
    })
    .await
}

/// Every file but the database's own and the registry's: opening the SQLite backend may create empty
/// directories (`artifacts/blobs`, `plans`), which hold nothing a write could have changed, and a writer
/// turned away by the announcement leaves nothing behind.
async fn file_metadata(store_dir: &str) -> Result<StoreSnapshot> {
    let mut all = snapshot_store(store_dir).await?;
    all.retain(|path, entry| entry.kind == EntryKind::File && !path.starts_with(SQLITE_METADATA_FILE));
    Ok(all)
}

async fn switch_locked(store_dir: &str, options: &SwitchOptions) -> Result<String> {
    let privacy = options.privacy.clone().unwrap_or_else(|| Rc::new(PosixPrivateCopy));
    let backup = to_sqlite(store_dir, options, &*privacy).await;
    let backup = backup.map_err(|error| refused(error, store_dir))?;
    prune_format_backups(store_dir, &backup, &*privacy).await?;
    Ok(backup)
}

async fn to_sqlite(store_dir: &str, options: &SwitchOptions, privacy: &dyn PrivateCopyBackend) -> Result<String> {
    let now = options.injected.now();
    let holds_fence = || options.holds_fence(store_dir, "switched to SQLite and stays on files");
    let changed = || {
        store_format_error(
            StoreFormatReason::Busy,
            "The store's files changed while it was being switched, so the database may not hold everything and the store stays on files. Stop every Orrery app, daemon and command using it, then switch it again.",
            store_dir,
        )
    };
    holds_fence()?;
    let before = file_metadata(store_dir).await?;
    let copy = CarryoverHooks {
        after_copy: None,
        fence: &|| Ok(()),
        privacy,
        slot: None,
        reads: None,
    };
    let staged = stage_carryover(store_dir, STORE_FORMAT_EPOCH, SQLITE_STORE_FORMAT_EPOCH, now, copy).await?;
    let backup = staged.commit().await?;
    import_file_metadata_under_format_lock(store_dir, Default::default()).await?;
    let verified = verify_sqlite_metadata(store_dir).await?;
    if !verified.ok() {
        let message = format!(
            "The SQLite metadata built from this store did not verify ({}), so the store stays on files. Nothing else was changed; run `orrery store sqlite verify` for the details.",
            verified.first_problems()
        );
        return Err(store_format_error(StoreFormatReason::Unreadable, message, store_dir));
    }
    let sqlite_id = crypto::random_uuid();
    let file = node_path::join(&[store_dir, SQLITE_METADATA_FILE]);
    let database = SqliteDatabase::new(&file, SqliteOptions::default())?;
    let bound = bind_sqlite_metadata(&database, &sqlite_id, now).await;
    database.close();
    bound?;
    run(&options.hooks.prepared).await?;
    if before != file_metadata(store_dir).await? {
        return Err(changed());
    }
    refuse_writers(store_dir, "files")?;
    holds_fence()?;
    // The legacy fence: from the journal on, an interruption is undone (or, once the marker is written,
    // finished) by the next start, and a released Orrery that never reads the marker finds every path it
    // would open first replaced by a marker.
    let journal = SqliteSwitchJournal {
        sqlite_id: sqlite_id.clone(),
        backup: backup.clone(),
        to_files: false,
        database: sqlite_database_identity(store_dir).await?,
    };
    begin_sqlite_switch_journal(store_dir, &journal).await?;
    let published = async {
        fence_legacy_metadata(store_dir, options.hooks.step.as_ref()).await?;
        // A write that landed while the fence went in shows up in what was set aside.
        if before != fenced_file_metadata(store_dir).await? {
            return Err(changed());
        }
        run(&options.hooks.before_marker).await?;
        holds_fence()?;
        let marker = Stamp {
            epoch: SQLITE_STORE_FORMAT_EPOCH,
            written_by: &options.app_version,
            now,
            backup: Some(backup.clone()),
            sqlite_id: Some(sqlite_id),
            converted_from: None,
        };
        // Checked again at the rename itself, after the temporary marker is written and flushed.
        stamp(
            store_dir,
            marker,
            holds_fence,
            options.hooks.after_marker_rename.as_ref(),
        )
        .await
    };
    if let Err(error) = published.await {
        // Refused or failed. Only a store whose marker provably still names files is rolled back here: a
        // failure after the marker's rename (its flush) may have published it, and one that leaves the
        // marker unreadable decides nothing. Either keeps the journal, so the next start reconciles the
        // marker that is actually there (`settle_sqlite_switch`). An interruption (a crash) never gets
        // here; the journal makes the next start do this instead.
        let marker = read_store_format(store_dir).await;
        if marker.is_ok_and(|marker| marker.is_none_or(|marker| marker.epoch != SQLITE_STORE_FORMAT_EPOCH)) {
            unfence_legacy_metadata(store_dir).await?;
            end_sqlite_switch_journal(store_dir).await?;
        }
        return Err(error);
    }
    run(&options.hooks.after_marker).await?;
    end_sqlite_switch_journal(store_dir).await?;
    Ok(backup)
}

/// Whether `path` is `root` or inside it.
fn under(path: &str, root: &str) -> bool {
    path.strip_prefix(root)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// Whether the legacy fence, or its undoing, moves what is at `path`.
fn is_fenced(path: &str) -> bool {
    LEGACY_FENCES.iter().any(|fence| under(path, fence.path))
        || path.ends_with(&format!("/{SQLITE_KEY_FILE}"))
        || under(path, SQLITE_LEGACY_WORKFLOWS_DIR)
}

/// The store's files as the switch compares them, with the legacy fence in place: each original read
/// where it was set aside, the markers and the keys' links left out.
async fn fenced_file_metadata(store_dir: &str) -> Result<StoreSnapshot> {
    let mut out = file_metadata(store_dir).await?;
    out.retain(|path, _| !is_fenced(path));
    for (path, actual) in unfenced_paths(store_dir).await? {
        let info = fs::lstat(&actual).await?;
        if !info.is_directory() {
            out.insert(path, StoreSnapshotEntry::file(&info));
            continue;
        }
        let inside = snapshot_store(&actual).await?.into_iter();
        let files = inside.filter(|(_, entry)| entry.kind == EntryKind::File);
        out.extend(files.map(|(inner, entry)| (format!("{path}/{inner}"), entry)));
    }
    Ok(out)
}

/// The store's files as the switch back compares them: everything but the paths it restores (the fenced
/// paths, the relocated workflows, the keys' links), so the database and every file that stays where it
/// is must not change while the switch back runs. Directories the restore may create (`artifacts/`) are
/// compared through their files.
async fn unrestored_files(store_dir: &str) -> Result<StoreSnapshot> {
    let mut all = snapshot_store(store_dir).await?;
    all.retain(|path, entry| entry.kind == EntryKind::File && !is_fenced(path));
    Ok(all)
}

/// Switch a store's metadata back from SQLite to files (#339): the way back after
/// [`switch_store_to_sqlite`], run by the desktop app's daemon under its writer fence. Under the format
/// lock (an earlier switch either way that was interrupted is first finished or undone by its journal):
///
/// 1. Only a store on SQLite is switched back; one already on this Orrery's file format is left as it
///    is. Not on Windows yet (#947), exactly as the switch to SQLite.
/// 2. No other writer: announced as the switch to SQLite is, and refused while any registered writer is
///    alive.
/// 3. [`verify_sqlite_metadata`] must find nothing wrong, and everything the database holds is read in
///    one snapshot, every row parsed with its schema ([`read_sqlite_metadata_export`]): a row or
///    collection this Orrery cannot read refuses the switch back, rather than leave it behind.
/// 4. A verified whole-store backup into `format-backups/`, the database in it checked again.
/// 5. The file metadata written out into `.sqlite-switch/files/` and read back with the file backend's
///    readers, which must return exactly what the database holds ([`check_file_metadata`]). The store
///    must not have changed since step 3.
/// 6. A durable journal (`to: "files"`), then every marker of the legacy fence replaced by what was
///    written out ([`restore_legacy_metadata`]), the keys last, and the store checked unchanged once
///    more. Only then the marker: this Orrery's file format, naming the backup. That rename is the
///    commit. Then the database is removed (the backup holds it) and the journal dropped.
///
/// Any refusal before the marker leaves the store on SQLite exactly as it was: every marker back (what
/// was restored set aside and dropped), the database untouched. A crash before the marker is undone the
/// same way by the next start; one after it is finished. Fails with a [`store_format_error`].
pub async fn switch_store_to_files(store_dir: &str, options: SwitchOptions) -> Result<SwitchOutcome> {
    let store_dir = store_dir.to_owned();
    finish(async move {
        with_settled_store(&store_dir, async |marker| {
            let epoch = marker.as_ref().map(|marker| &*marker.epoch);
            if epoch == Some(STORE_FORMAT_EPOCH) {
                return Ok(SwitchOutcome::Current {
                    epoch: STORE_FORMAT_EPOCH,
                });
            }
            let Some(marker) = marker.as_ref().filter(|_| epoch == Some(SQLITE_STORE_FORMAT_EPOCH)) else {
                let message = match epoch {
                    Some(epoch) => format!(
                        "This store is in store format {epoch}, not on SQLite, so there is nothing to switch back. Nothing was changed."
                    ),
                    None => "This store has no format marker, so it is not on SQLite. Nothing was changed.".to_owned(),
                };
                return Err(store_format_error(StoreFormatReason::SwitchRefused, message, &store_dir));
            };
            if options.injected.windows() {
                return Err(store_format_error(
                    StoreFormatReason::Undurable,
                    "This Orrery does not yet change a store's format on Windows, because it cannot yet prove that the backup it takes first survives a power cut. Switching back to files is such a change, so nothing was changed and the store stays on SQLite.",
                    &store_dir,
                ));
            }
            let sqlite_id = marker.sqlite_id.as_deref();
            let switch = async || switch_to_files_locked(&store_dir, sqlite_id, &options).await;
            let backup = announced(&store_dir, &options, "SQLite", switch).await?;
            Ok(SwitchOutcome::Switched {
                epoch: STORE_FORMAT_EPOCH,
                backup,
            })
        })
        .await
    })
    .await
}

/// A refusal of the database's as one of the switch's own.
fn unreadable(error: OrreryError, store_dir: &str) -> OrreryError {
    if store_format_reason(&error).is_some() || !error.is(ErrorCode::StoreFormat) {
        return error;
    }
    let message = format!("{} Nothing was changed.", error.message());
    store_format_error(StoreFormatReason::Unreadable, message, store_dir)
}

/// How far a switch back to files got before it failed.
#[derive(Default)]
struct Progress {
    journaled: Cell<bool>,
    /// Once the store is seen to have changed, the rollback no longer takes anything on trust.
    store_changed: Cell<bool>,
}

async fn switch_to_files_locked(store_dir: &str, sqlite_id: Option<&str>, options: &SwitchOptions) -> Result<String> {
    let privacy = options.privacy.clone().unwrap_or_else(|| Rc::new(PosixPrivateCopy));
    let progress = Progress::default();
    let backup = match to_files(store_dir, sqlite_id, options, &*privacy, &progress).await {
        Ok(backup) => backup,
        Err(error) => {
            undo_switch_to_files(store_dir, sqlite_id, &progress).await?;
            return Err(refused(error, store_dir));
        }
    };
    run(&options.hooks.after_marker).await?;
    drop_sqlite_database(store_dir).await?;
    end_sqlite_switch_journal(store_dir).await?;
    prune_format_backups(store_dir, &backup, &*privacy).await?;
    Ok(backup)
}

async fn to_files(
    store_dir: &str,
    sqlite_id: Option<&str>,
    options: &SwitchOptions,
    privacy: &dyn PrivateCopyBackend,
    progress: &Progress,
) -> Result<String> {
    let now = options.injected.now();
    let holds_fence = || options.holds_fence(store_dir, "switched back to files and stays on SQLite");
    let changed = || {
        progress.store_changed.set(true);
        store_format_error(
            StoreFormatReason::Busy,
            "The store changed while it was being switched back to files, so the files may not hold everything and the store stays on SQLite. Stop every Orrery app, daemon and command using it, then switch it again.",
            store_dir,
        )
    };
    let unreadable = |error| unreadable(error, store_dir);
    holds_fence()?;
    let verified = verify_sqlite_metadata(store_dir).await.map_err(unreadable)?;
    if !verified.ok() {
        let message = format!(
            "This store's SQLite metadata did not verify ({}), so it was not switched back to files and stays on SQLite. Run `orrery store sqlite verify` for the details.",
            verified.first_problems()
        );
        return Err(store_format_error(StoreFormatReason::Unreadable, message, store_dir));
    }
    let exported = read_sqlite_metadata_export(store_dir, sqlite_id).map_err(unreadable)?;
    let before = unrestored_files(store_dir).await?;
    let copy = CarryoverHooks {
        after_copy: None,
        fence: &|| Ok(()),
        privacy,
        slot: None,
        reads: Some(&|copy| {
            Box::pin(async move {
                if !verify_sqlite_metadata(&copy).await?.ok() {
                    return Err(OrreryError::plain("the SQLite metadata in the copy did not verify"));
                }
                read_sqlite_metadata_export(&copy, sqlite_id)?;
                Ok(())
            })
        }),
    };
    let staged = stage_carryover(store_dir, SQLITE_STORE_FORMAT_EPOCH, STORE_FORMAT_EPOCH, now, copy).await?;
    let backup = staged.commit().await?;
    holds_fence()?;
    prepare_sqlite_switch_dir(store_dir).await?;
    let files = staged_files_dir(store_dir);
    write_file_metadata(&files, &exported).await.map_err(unreadable)?;
    check_file_metadata(&files, &exported).await.map_err(unreadable)?;
    run(&options.hooks.prepared).await?;
    if before != unrestored_files(store_dir).await? {
        return Err(changed());
    }
    refuse_writers(store_dir, "SQLite")?;
    holds_fence()?;
    let database = sqlite_database_identity(store_dir).await?;
    let journal = SqliteSwitchJournal {
        sqlite_id: sqlite_id.unwrap_or_default().to_owned(),
        backup: backup.clone(),
        to_files: true,
        database: Some(database.ok_or_else(changed)?),
    };
    record_sqlite_switch_journal(store_dir, &journal).await?;
    progress.journaled.set(true);
    restore_legacy_metadata(store_dir, &files, options.hooks.step.as_ref()).await?;
    if before != unrestored_files(store_dir).await? {
        return Err(changed());
    }
    run(&options.hooks.before_marker).await?;
    holds_fence()?;
    let marker = Stamp {
        epoch: STORE_FORMAT_EPOCH,
        written_by: &options.app_version,
        now,
        backup: Some(backup.clone()),
        ..Stamp::default()
    };
    stamp(
        store_dir,
        marker,
        holds_fence,
        options.hooks.after_marker_rename.as_ref(),
    )
    .await?;
    Ok(backup)
}

/// Put a switch back to files that failed on SQLite again. As for the switch to SQLite: only a store
/// whose marker provably still records SQLite is put back here. A failure after the marker's rename may
/// have published it, and an unreadable marker decides nothing; either keeps the journal for the next
/// start (`settle_files_switch`).
async fn undo_switch_to_files(store_dir: &str, sqlite_id: Option<&str>, progress: &Progress) -> Result<()> {
    if !progress.journaled.get() {
        return Ok(fs::rm(sqlite_switch_dir(store_dir), RmOptions::all()).await?);
    }
    let marker = read_store_format(store_dir).await.ok().flatten();
    let journal = read_sqlite_switch_journal(store_dir).await.ok().flatten();
    let on_sqlite = marker
        .is_some_and(|marker| marker.epoch == SQLITE_STORE_FORMAT_EPOCH && marker.sqlite_id.as_deref() == sqlite_id);
    let need = if progress.store_changed.get() {
        Need::Proven
    } else {
        Need::UnlessOther
    };
    if let Some(journal) = journal.filter(|_| on_sqlite)
        && journaled_database(store_dir, &journal, need).await?
    {
        fence_legacy_metadata(store_dir, None).await?;
        end_sqlite_switch_journal(store_dir).await?;
    }
    Ok(())
}

/// The database's files: the database, and SQLite's own WAL, shared-memory and journal files.
const SQLITE_DATABASE_SUFFIXES: [&str; 4] = ["", "-wal", "-shm", "-journal"];

/// Which file `<store_dir>/metadata.sqlite` is, or `None` when there is none ([`database_identity`]). A
/// switch journals it, so recovery acts on that file only: a backup restored or copied in its place is
/// another file, even when it is bound to the same store.
async fn sqlite_database_identity(store_dir: &str) -> Result<Option<String>> {
    let file = node_path::join(&[store_dir, SQLITE_METADATA_FILE]);
    let info = fs::lstat(file).await.unless("ENOENT")?;
    Ok(info.as_ref().map(database_identity))
}

/// A database file's identity as a switch journals it: `<dev>:<ino>:<birth time in ns>` when the
/// platform vouches for the birth time, `<dev>:<ino>` alone otherwise. The birth time is what tells a
/// replacement created after the database was removed apart from it, since a file system may give it the
/// freed inode number (#1344). A platform reports no birth time as 0, or as the change time, so a birth
/// time counts only when it is earlier than the change time: a database has always been written after it
/// was created. Without one the identity proves nothing, like a journal from an earlier build, and
/// recovery keeps the file.
pub fn database_identity(info: &Stat) -> String {
    let Stat {
        birthtime_ns, ctime_ns, ..
    } = *info;
    // Node's numbers are signed, and TypeScript reads this journal too.
    let (dev, ino) = (info.dev as i64, info.ino as i64);
    if birthtime_ns > 0 && birthtime_ns < ctime_ns {
        format!("{dev}:{ino}:{birthtime_ns}")
    } else {
        format!("{dev}:{ino}")
    }
}

/// How the database now in the store compares with the one a switch journaled.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Compared {
    /// Both identities carry a birth time and match.
    Same,
    /// They provably differ.
    Other,
    /// The device and inode match but a birth time is missing on either side (a journal from an earlier
    /// build, or a file system without one), so the file may be a replacement that reused the inode.
    Unproven,
}

fn compare_database(current: &str, journaled: &str) -> Compared {
    let now: Vec<_> = current.split(':').collect();
    let then: Vec<_> = journaled.split(':').collect();
    if now.len() == 3 && then.len() == 3 {
        return if now == then { Compared::Same } else { Compared::Other };
    }
    if now.first() == then.first() && now.get(1) == then.get(1) {
        Compared::Unproven
    } else {
        Compared::Other
    }
}

/// For a switch to SQLite, whose recovery drops nothing but the journal: false when the database now in
/// the store is provably not the journaled one (or missing). A journal from an earlier build records no
/// birth time, and its device and inode are taken as they were before.
async fn same_or_unproven_database(store_dir: &str, journaled: &str) -> Result<bool> {
    let database = sqlite_database_identity(store_dir).await?;
    Ok(database.is_some_and(|database| compare_database(&database, journaled) != Compared::Other))
}

/// Whether the store's database is bound to `id`; not when it cannot be read.
fn database_is_bound_to(store_dir: &str, id: &str) -> bool {
    let bound = bound_store_id(&node_path::join(&[store_dir, SQLITE_METADATA_FILE]));
    bound.is_ok_and(|bound| bound.as_deref() == Some(id))
}

/// What a caller asks of the database left in the store.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Need {
    /// Recovery at the next start needs proof before it settles the database (drops it, or fences the
    /// files back in front of it) and ends the journal; anything short of that keeps both for review.
    Proven,
    /// The switch's own rollback, moments after it journaled the file, refuses only a provably different
    /// one, since a file system without birth times proves nothing, unless it found the store changed,
    /// when it too needs proof.
    UnlessOther,
}

/// Whether the database left in the store is the one a switch back to files journaled, and bound to it.
async fn journaled_database(store_dir: &str, journal: &SqliteSwitchJournal, need: Need) -> Result<bool> {
    let database = sqlite_database_identity(store_dir).await?;
    let (Some(database), Some(journaled)) = (database, &journal.database) else {
        return Ok(false);
    };
    let accepted = match compare_database(&database, journaled) {
        Compared::Same => true,
        Compared::Unproven => need == Need::UnlessOther,
        Compared::Other => false,
    };
    Ok(accepted && database_is_bound_to(store_dir, &journal.sqlite_id))
}

/// Remove a store's database once its marker records files again; the switch's backup keeps it.
async fn drop_sqlite_database(store_dir: &str) -> Result<()> {
    for suffix in SQLITE_DATABASE_SUFFIXES {
        let file = node_path::join(&[store_dir, &format!("{SQLITE_METADATA_FILE}{suffix}")]);
        fs::rm(file, RmOptions::force()).await?;
    }
    Ok(sync_directory(store_dir).await?)
}

pub(crate) fn switch_interrupted(store_dir: &str) -> OrreryError {
    store_format_error(
        StoreFormatReason::Interrupted,
        "A switch of this store between files and SQLite was interrupted. Start Orrery once to finish or undo it; nothing reads the store until then.",
        store_dir,
    )
}

/// A switch back to files was interrupted, and the database left in the store cannot be shown to be the
/// one it started from (#1344): recovery keeps the database, the journal and the restored files as they
/// are, and points at the switch's backup.
fn switch_unproven(store_dir: &str, journal: &SqliteSwitchJournal) -> OrreryError {
    store_format_error(
        StoreFormatReason::Interrupted,
        format!(
            "A switch of this store from SQLite back to files was interrupted, and Orrery cannot confirm that {SQLITE_METADATA_FILE} is the database the switch started from, so it keeps the database and the switch's journal as they are; nothing reads the store until this is resolved. The store as it was before the switch is in the backup at {}.",
            journal.backup
        ),
        store_dir,
    )
}

/// Finish or undo a switch to SQLite that was interrupted, from its journal
/// ([`legacy_fence`](crate::sqlite::legacy_fence)), under the format lock. The marker decides: written
/// with the journal's database id, the switch happened, and only the journal is left to drop (the fence
/// went in before the marker); otherwise the store is still on files, and every original goes back
/// where it was.
pub(crate) async fn settle_sqlite_switch(store_dir: &str, marker: Option<&StoreFormatMarker>) -> Result<()> {
    clear_dead_store_switch(store_dir)?;
    let Some(journal) = read_sqlite_switch_journal(store_dir).await? else {
        // What a switch left before its journal (the files a switch back wrote out) changed nothing.
        return Ok(fs::rm(sqlite_switch_dir(store_dir), RmOptions::all()).await?);
    };
    if journal.to_files {
        return settle_files_switch(store_dir, marker, &journal).await;
    }
    if let Some(marker) = marker.filter(|marker| marker.epoch == SQLITE_STORE_FORMAT_EPOCH) {
        // Published: the marker and the database must both name the journal's switch, and the marker is
        // flushed again (its first flush may be what failed) before the journal goes.
        let same = match &journal.database {
            Some(database) => same_or_unproven_database(store_dir, database).await?,
            None => true,
        };
        if marker.sqlite_id.as_ref() != Some(&journal.sqlite_id)
            || !database_is_bound_to(store_dir, &journal.sqlite_id)
            || !same
        {
            return Err(switch_interrupted(store_dir));
        }
        if !legacy_fence_complete(store_dir).await? {
            fence_legacy_metadata(store_dir, None).await?;
        }
        sync_marker(store_dir).await?;
    } else {
        unfence_legacy_metadata(store_dir).await?;
    }
    end_sqlite_switch_journal(store_dir).await
}

/// Finish or undo a switch back to files that was interrupted, from its journal. The marker decides,
/// and must be this switch's:
///
/// - on this Orrery's file format, with no database id and naming the backup this journal records (each
///   switch back takes its own), the switch back happened (every path was restored before the marker).
///   Only the database and the journal are left to drop, and the database only if it is still the one
///   the journal names, or already gone (a cleanup that was interrupted after removing it); a database
///   bound to anything else is left alone and refused.
/// - on SQLite, naming the journal's database, which is still bound to it: every marker goes back (what
///   was restored is set aside and dropped).
///
/// Anything else is refused (`INTERRUPTED`) and left as it is.
async fn settle_files_switch(
    store_dir: &str,
    marker: Option<&StoreFormatMarker>,
    journal: &SqliteSwitchJournal,
) -> Result<()> {
    let marker = marker.ok_or_else(|| switch_interrupted(store_dir))?;
    if marker.epoch == STORE_FORMAT_EPOCH
        && marker.sqlite_id.is_none()
        && marker.backup.as_ref() == Some(&journal.backup)
    {
        // The database left behind must provably be the very file this switch started from (or already
        // gone): a replacement bound to the same store, restored or copied in meanwhile, is not dropped,
        // and neither is a file whose identity cannot be established (#1344).
        if sqlite_database_identity(store_dir).await?.is_some()
            && !journaled_database(store_dir, journal, Need::Proven).await?
        {
            return Err(switch_unproven(store_dir, journal));
        }
        sync_marker(store_dir).await?;
        drop_sqlite_database(store_dir).await?;
    } else if marker.epoch == SQLITE_STORE_FORMAT_EPOCH
        && marker.sqlite_id.as_ref() == Some(&journal.sqlite_id)
        && database_is_bound_to(store_dir, &journal.sqlite_id)
    {
        if !journaled_database(store_dir, journal, Need::Proven).await? {
            return Err(switch_unproven(store_dir, journal));
        }
        fence_legacy_metadata(store_dir, None).await?;
    } else {
        return Err(switch_interrupted(store_dir));
    }
    end_sqlite_switch_journal(store_dir).await
}
