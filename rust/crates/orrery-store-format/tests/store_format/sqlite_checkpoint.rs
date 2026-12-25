//! From packages/store/test/sqlite-checkpoint.test.ts. WAL checkpointing on the SQLite metadata
//! backend (#339): the settings every connection gets, the idle checkpoint that copies the log back
//! once writes stop (seen through its own observer and the database file, never by running another
//! checkpoint first), what the log file keeps after it starts over, that a pinned reader lets it grow
//! past every setting, and that none of it outlives the store or fails a write that has committed.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use orrery_base::json;
use orrery_js::json::stringify;
use orrery_store::DocumentStore as _;
use orrery_store_format::sqlite::database::{
    CheckpointMode, SQLITE_CHECKPOINT, SqliteCheckpointOptions, SqliteCheckpointResult, SqliteDatabase, SqliteOptions,
    SqliteResultExt as _,
};
use orrery_store_format::sqlite::documents::SqliteDocumentStore;
use orrery_store_format::sqlite::stores::SQLITE_METADATA_FILE;
use orrery_sys::fs::sync as fs;
use orrery_testkit::{local, until};
use pretty_assertions::assert_eq;
use rusqlite::Connection;

use crate::sqlite_fixture::plan;
use crate::support::TempStore;

/// What the idle checkpoint told its observer.
type Events = Rc<RefCell<Vec<SqliteCheckpointResult>>>;

struct Database {
    db: SqliteDatabase,
    file: String,
    events: Events,
    _store: TempStore,
}

impl Drop for Database {
    fn drop(&mut self) {
        self.db.close();
    }
}

fn opened(options: SqliteOptions, events: Events) -> Database {
    let store = TempStore::made();
    let file = store.at(SQLITE_METADATA_FILE);
    Database {
        db: SqliteDatabase::new(&file, options).unwrap(),
        file,
        events,
        _store: store,
    }
}

fn database(checkpoint: SqliteCheckpointOptions) -> Database {
    let events = Events::default();
    let seen = events.clone();
    let checkpoint = SqliteCheckpointOptions {
        observe: Some(Rc::new(move |event| {
            seen.borrow_mut().push(*event.result.as_ref().unwrap());
        })),
        ..checkpoint
    };
    let options = SqliteOptions {
        checkpoint,
        ..SqliteOptions::default()
    };
    opened(options, events)
}

fn size(file: &str) -> u64 {
    fs::stat(file).unwrap().size
}

impl Database {
    fn wal(&self) -> u64 {
        fs::stat(format!("{}-wal", self.file)).map_or(0, |info| info.size)
    }

    fn size(&self) -> u64 {
        size(&self.file)
    }

    fn events(&self) -> Vec<SqliteCheckpointResult> {
        self.events.borrow().clone()
    }

    async fn pragma(&self, name: &str) -> i64 {
        let sql = format!("PRAGMA {name}");
        let read = self.db.read(|db| db.query_row(&sql, [], |row| row.get(0)).sql());
        read.await.unwrap()
    }

    /// Writes about `kib` KiB of documents in transactions of 16 rows.
    async fn fill(&self, kib: usize) {
        let body = stringify(&json!({ "text": "x".repeat(1000) }));
        let insert = "INSERT OR REPLACE INTO documents (collection, id, sort_key, body) VALUES ('fill', ?1, ?1, ?2)";
        for start in (0..kib).step_by(16) {
            let write = self.db.write(|db| {
                for row in start..kib.min(start + 16) {
                    db.execute(insert, (format!("d{row}"), &body)).sql()?;
                }
                Ok(())
            });
            write.await.unwrap();
        }
    }
}

/// Another connection with a transaction that has read, so it holds a snapshot.
fn reader(file: &str) -> Connection {
    let reader = Connection::open(file).unwrap();
    reader.execute_batch("BEGIN").unwrap();
    let count = "SELECT COUNT(*) FROM documents";
    reader.query_row(count, [], |row| row.get::<_, i64>(0)).unwrap();
    reader
}

async fn sleep(ms: u64) {
    tokio::time::sleep(Duration::from_millis(ms)).await;
}

const LIMIT: u64 = 256 * 1024;

#[test]
fn applies_the_default_settings_and_the_ones_it_is_given() {
    local(async {
        let default = opened(SqliteOptions::default(), Events::default());
        assert_eq!(default.pragma("wal_autocheckpoint").await, SQLITE_CHECKPOINT.auto_pages);
        assert_eq!(
            default.pragma("journal_size_limit").await,
            SQLITE_CHECKPOINT.wal_limit_bytes
        );
        let custom = database(SqliteCheckpointOptions {
            auto_pages: 0,
            wal_limit_bytes: 1 << 20,
            idle_ms: 0,
            observe: None,
        });
        assert_eq!(custom.pragma("wal_autocheckpoint").await, 0);
        assert_eq!(custom.pragma("journal_size_limit").await, 1 << 20);
    });
}

#[test]
fn copies_the_log_back_into_the_database_once_writes_stop() {
    local(async {
        // No automatic checkpoint: only the idle one can move pages out of the log.
        let open = database(SqliteCheckpointOptions {
            auto_pages: 0,
            idle_ms: 30,
            ..SQLITE_CHECKPOINT
        });
        open.fill(512).await;
        // The rows are in the log, not yet in the database file.
        assert!(open.size() < 256 * 1024);
        assert_eq!(open.events(), []);
        sleep(150).await;
        // The timer's own checkpoint did the copy: it reports the whole log copied, and the database
        // file now holds the rows. Nothing else has checkpointed this database.
        let events = open.events();
        let [idle] = events.as_slice() else {
            panic!("{events:?}");
        };
        assert!(!idle.busy);
        assert!(idle.log_pages > 100, "{idle:?}");
        assert_eq!(idle.checkpointed_pages, idle.log_pages);
        assert!(open.size() > 512 * 1024);
    });
}

#[test]
fn runs_no_checkpoint_of_its_own_when_the_idle_checkpoint_is_off() {
    local(async {
        let open = database(SqliteCheckpointOptions {
            auto_pages: 0,
            idle_ms: 0,
            ..SQLITE_CHECKPOINT
        });
        open.fill(512).await;
        let size = open.size();
        sleep(150).await;
        assert_eq!(open.events(), []);
        assert_eq!(open.size(), size);
    });
}

#[test]
fn waits_for_a_burst_to_end_rather_than_checkpointing_after_every_write() {
    local(async {
        let open = database(SqliteCheckpointOptions {
            auto_pages: 0,
            idle_ms: 200,
            ..SQLITE_CHECKPOINT
        });
        let start = open.size();
        // Writes keep coming more often than the idle window: no checkpoint runs between them.
        for _ in 0..6 {
            open.fill(32).await;
            sleep(40).await;
        }
        assert_eq!(open.events(), []);
        assert_eq!(open.size(), start);
        sleep(400).await;
        assert_eq!(open.events().len(), 1);
        assert!(open.size() > start);
    });
}

#[test]
fn lets_the_log_grow_past_every_setting_while_a_reader_holds_a_snapshot() {
    local(async {
        let open = database(SqliteCheckpointOptions {
            auto_pages: 16,
            idle_ms: 30,
            wal_limit_bytes: LIMIT.cast_signed(),
            observe: None,
        });
        open.fill(8).await;
        let reader = reader(&open.file);
        open.fill(1024).await;
        // Neither the automatic trigger (16 pages) nor the retention limit bounds growth here.
        assert!(open.wal() > 4 * LIMIT, "{}", open.wal());
        sleep(120).await;
        // The idle checkpoint ran but could not copy past the reader's snapshot.
        let idle = *open.events().last().unwrap();
        assert!(idle.checkpointed_pages < idle.log_pages, "{idle:?}");
        assert!(open.wal() > 4 * LIMIT);
        // Once the reader lets go, a checkpoint copies everything, and the next write starts the log
        // over and cuts the file back to what it may keep.
        reader.execute_batch("COMMIT").unwrap();
        let done = open.db.checkpoint(CheckpointMode::Passive).unwrap();
        assert_eq!(done.checkpointed_pages, done.log_pages);
        open.fill(1).await;
        assert!(open.wal() <= LIMIT, "{}", open.wal());
    });
}

#[test]
fn keeps_no_more_than_its_limit_once_the_log_starts_over_after_a_burst() {
    local(async {
        let open = database(SqliteCheckpointOptions {
            auto_pages: 0,
            idle_ms: 0,
            wal_limit_bytes: LIMIT.cast_signed(),
            observe: None,
        });
        open.fill(2048).await;
        assert!(open.wal() > 2 * LIMIT, "{}", open.wal());
        assert!(!open.db.checkpoint(CheckpointMode::Passive).unwrap().busy);
        // The next write starts the log over, and the file is truncated to the limit.
        open.fill(1).await;
        assert!(open.wal() <= LIMIT, "{}", open.wal());
        // A truncating checkpoint empties it.
        open.db.checkpoint(CheckpointMode::Truncate).unwrap();
        assert_eq!(open.wal(), 0);
    });
}

#[test]
fn keeps_the_log_near_the_automatic_trigger_for_a_connection_that_never_goes_idle_with_no_readers() {
    local(async {
        let open = database(SqliteCheckpointOptions {
            auto_pages: 64,
            idle_ms: 0,
            ..SQLITE_CHECKPOINT
        });
        open.fill(2048).await;
        // 64 pages of 4 KiB, plus the one transaction that crossed it: observed here, not promised.
        assert!(open.wal() < 64 * 4096 + 128 * 1024, "{}", open.wal());
    });
}

#[test]
fn does_not_outlive_a_closed_store_and_a_write_never_fails_because_of_a_checkpoint() {
    let store = TempStore::made();
    let checkpoints = Rc::new(Cell::new(0));
    let docs = || {
        let counted = checkpoints.clone();
        let options = SqliteOptions {
            checkpoint: SqliteCheckpointOptions {
                idle_ms: 20,
                // One that fails is told about too.
                observe: Some(Rc::new(move |_| counted.set(counted.get() + 1))),
                ..SQLITE_CHECKPOINT
            },
            ..SqliteOptions::default()
        };
        let db = SqliteDatabase::new(&store.at(SQLITE_METADATA_FILE), options).unwrap();
        SqliteDocumentStore::new(db, "docs")
    };
    local(async {
        let closed = docs();
        closed.put(plan("plan_a", "1")).await.unwrap();
        // Closed before the idle checkpoint is due: the timer is cancelled, nothing is tried later.
        closed.collection.db.close();
        let before = checkpoints.get();
        sleep(80).await;
        assert_eq!(checkpoints.get(), before);
        // A second connection holding a read snapshot makes the idle checkpoint stop early; the write
        // that armed it has already committed and stays committed.
        let writer = docs();
        let reader = reader(&store.at(SQLITE_METADATA_FILE));
        writer.put(plan("plan_b", "2")).await.unwrap();
        until(|| checkpoints.get() > before).await;
        reader.execute_batch("COMMIT").unwrap();
        assert_eq!(writer.get("plan_b").await.unwrap().unwrap().name, "2");
        writer.collection.db.close();
    });
}
