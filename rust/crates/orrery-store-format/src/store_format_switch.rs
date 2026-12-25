//! Switching a store between files and SQLite, and finishing or undoing a switch that was interrupted
//! (#339). The second half of store-format.ts.

use orrery_base::{OrreryError, Result, node_path};
use orrery_store::{SQLITE_STORE_FORMAT_EPOCH, clear_dead_store_switch};
use orrery_sys::durable_file::sync_directory;
use orrery_sys::fs::{self, RmOptions};
use orrery_sys::{SysResultExt as _, fs::Stat};

use crate::generated::StoreFormatMarker;
use crate::sqlite::SQLITE_METADATA_FILE;
use crate::sqlite::database::bound_store_id;
use crate::sqlite::legacy_fence::{
    SqliteSwitchJournal, end_sqlite_switch_journal, fence_legacy_metadata, legacy_fence_complete,
    read_sqlite_switch_journal, sqlite_switch_dir, unfence_legacy_metadata,
};
use crate::store_format::{STORE_FORMAT_EPOCH, StoreFormatReason, store_format_error, sync_marker};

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
        dev,
        ino,
        birthtime_ns,
        ctime_ns,
        ..
    } = info;
    if *birthtime_ns > 0 && birthtime_ns < ctime_ns {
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
