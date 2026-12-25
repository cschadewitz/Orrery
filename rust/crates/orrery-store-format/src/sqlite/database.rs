//! One SQLite connection for the SQLite metadata backend (#339): open, migrate, and run every
//! statement through bounded busy handling.
//!
//! SQLite is called synchronously, on the daemon's own thread, so a write transaction is a single
//! synchronous call - `BEGIN IMMEDIATE`, the statements, `COMMIT` - and no other task in this process
//! can interleave with it. Contention with *another* connection (another process, or another
//! `sqlite_stores` handle) surfaces as `SQLITE_BUSY`; the connection's own busy timeout is short, and
//! the retry around it is asynchronous with backoff, so a contended write does not hold the thread for
//! long. Past the deadline it is `STORE_LOCK_TIMEOUT`, as for the file locks.
//!
//! Settings: WAL (readers never block the writer), `synchronous = FULL` (a commit acknowledged to a
//! caller survives power loss on hardware that honours flushes), foreign keys on, and checkpoints as
//! [`SqliteCheckpointOptions`] describes. The database file must be on a local filesystem: SQLite's
//! locking is not reliable over network filesystems, so remote workers reach metadata through the
//! control-plane daemon, never by opening this file.

use std::cell::{Cell, Ref, RefCell};
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

use orrery_base::{ErrorCode, OrreryError, Result, ThrownCode, Timeout, json, node_path};
use orrery_js::date;
use orrery_sys::{SysResultExt as _, crypto, fs};
use rusqlite::types::FromSql;
use rusqlite::{Connection, OpenFlags, OptionalExtension as _, Params, Row};

use super::schema::{ORRERY_SQLITE_APPLICATION_ID, SQLITE_MIGRATIONS};

/// SQLite's result code, attached to the error it became.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SqliteErrcode(pub i32);

/// An error of SQLite's, with its own message and the code that `node:sqlite` gives them all.
pub fn sqlite_error(error: rusqlite::Error) -> OrreryError {
    let error = match error {
        // rusqlite adds the statement to what SQLite says of one it cannot prepare; Node does not.
        rusqlite::Error::SqlInputError { error, msg, .. } => rusqlite::Error::SqliteFailure(error, Some(msg)),
        error => error,
    };
    let code = error.sqlite_error().map(|error| error.extended_code.get());
    let error = OrreryError::foreign(error);
    match code {
        Some(code) => error.attach(SqliteErrcode(code)).attach(ThrownCode("ERR_SQLITE_ERROR")),
        None => error,
    }
}

/// `?` on SQLite's results.
pub trait SqliteResultExt<T> {
    fn sql(self) -> Result<T>;
}

impl<T> SqliteResultExt<T> for rusqlite::Result<T> {
    fn sql(self) -> Result<T> {
        self.map_err(sqlite_error)
    }
}

#[derive(Clone, Default)]
pub struct SqliteOptions {
    /// How long a write keeps retrying `SQLITE_BUSY` before `STORE_LOCK_TIMEOUT`. Default 10 s.
    pub busy_deadline_ms: Option<i64>,
    /// When the write-ahead log is copied back into the database. Defaults: [`SQLITE_CHECKPOINT`].
    pub checkpoint: SqliteCheckpointOptions,
    /// Open read-only, for checks that must change nothing (closed update validation): the database
    /// must already exist at this build's schema version (no migration runs), no setting is written,
    /// and every write fails.
    pub read_only: bool,
}

/// WAL checkpointing (#339). A checkpoint copies committed pages from `metadata.sqlite-wal` back into
/// the database file; until one runs the log only grows, and every reader has to look through it.
/// SQLite's own automatic checkpoint runs *inside* the commit that crosses the threshold, so that one
/// write pays for copying the log. These settings move the work out of the write path where they can.
///
/// None of them is a hard bound on the log. A checkpoint cannot copy past the oldest snapshot a reader
/// still holds, and the log cannot start over while one is held, so a long read (or one large
/// transaction) lets it grow past `auto_pages` and past `wal_limit_bytes` alike. Measure the log's
/// size; do not assume it.
#[derive(Clone)]
pub struct SqliteCheckpointOptions {
    /// Log pages (4 KiB each) past which a commit runs a passive checkpoint itself
    /// (`wal_autocheckpoint`): a trigger, not a bound (see above). The backstop for a connection that
    /// never goes idle. 0 turns it off.
    pub auto_pages: i64,
    /// After this long without a write from this connection, run a passive checkpoint off the write
    /// path. 0 turns it off.
    pub idle_ms: u64,
    /// The size a log file is cut back to when SQLite starts it over after a complete checkpoint, or a
    /// truncating one runs (`journal_size_limit`), so one burst does not leave a large file behind for
    /// good. It limits what is *kept*, not how far the log grows before that.
    pub wal_limit_bytes: i64,
    /// Told about every checkpoint this connection runs by itself (the idle one), with what it did and
    /// how long it took, or why it failed. For diagnostics and the benchmark.
    pub observe: Option<Rc<dyn Fn(&SqliteCheckpointEvent)>>,
}

/// The checkpoint settings every connection gets unless told otherwise.
pub const SQLITE_CHECKPOINT: SqliteCheckpointOptions = SqliteCheckpointOptions {
    auto_pages: 1000,
    idle_ms: 1000,
    wal_limit_bytes: 64 * 1024 * 1024,
    observe: None,
};

impl Default for SqliteCheckpointOptions {
    fn default() -> Self {
        SQLITE_CHECKPOINT
    }
}

/// One checkpoint a connection ran by itself, once it was idle.
#[derive(Debug)]
pub struct SqliteCheckpointEvent {
    pub ms: f64,
    pub result: Result<SqliteCheckpointResult>,
}

/// What one checkpoint did, from `PRAGMA wal_checkpoint`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SqliteCheckpointResult {
    /// True when another connection held a lock the checkpoint needed and it stopped early.
    pub busy: bool,
    /// Pages in the log.
    pub log_pages: i64,
    /// Pages of it now copied into the database.
    pub checkpointed_pages: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CheckpointMode {
    /// Never waits: copies what no reader still needs and reports `busy` if it could not finish.
    Passive,
    /// Waits (within the connection's busy timeout) for readers and writers, copies everything and
    /// empties the log file: for maintenance, never on the write path.
    Truncate,
}

fn is_busy(error: &OrreryError) -> bool {
    const BUSY: i32 = 5;
    const LOCKED: i32 = 6;
    let code = error.attached::<SqliteErrcode>();
    code.is_some_and(|SqliteErrcode(code)| matches!(code & 0xff, BUSY | LOCKED))
}

/// SQLite's own text: rusqlite adds the path to it.
fn without_path(error: rusqlite::Error, file: &str) -> rusqlite::Error {
    match error {
        rusqlite::Error::SqliteFailure(code, Some(text)) => {
            let own = text.strip_suffix(file).and_then(|text| text.strip_suffix(": "));
            rusqlite::Error::SqliteFailure(code, Some(own.map(str::to_owned).unwrap_or(text)))
        }
        error => error,
    }
}

/// `new DatabaseSync(file, { readOnly })`: a connection that does not wait for others until told to.
pub(crate) fn connect(file: &str, read_only: bool) -> Result<Connection> {
    let flags = if read_only {
        OpenFlags::SQLITE_OPEN_READ_ONLY
    } else {
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE
    };
    let db = Connection::open_with_flags(file, flags | OpenFlags::SQLITE_OPEN_NO_MUTEX)
        .map_err(|error| without_path(error, file))
        .sql()?;
    db.busy_timeout(Duration::ZERO).sql()?;
    Ok(db)
}

pub(crate) fn number(db: &Connection, sql: &str) -> Result<i64> {
    db.query_row(sql, [], |row| row.get(0)).sql()
}

/// Run a statement that answers with nothing.
pub(super) fn execute(db: &Connection, sql: &str, params: impl Params) -> Result<()> {
    db.prepare_cached(sql)
        .and_then(|mut statement| statement.execute(params))
        .sql()?;
    Ok(())
}

/// Every row a query answers with, each read by `read`.
pub(super) fn rows<T>(
    db: &Connection,
    sql: &str,
    params: impl Params,
    read: impl FnMut(&Row<'_>) -> rusqlite::Result<T>,
) -> Result<Vec<T>> {
    let mut statement = db.prepare_cached(sql).sql()?;
    statement.query_map(params, read).and_then(Iterator::collect).sql()
}

/// The first column of every row a query answers with.
pub(super) fn column<T: FromSql>(db: &Connection, sql: &str, params: impl Params) -> Result<Vec<T>> {
    rows(db, sql, params, |row| row.get(0))
}

/// The number after the highest one that `sql` finds for `key`; 0 when it finds none.
pub(super) fn next_seq(db: &Connection, sql: &str, key: &str) -> Result<i64> {
    let last: Option<i64> = column(db, sql, [key])?.pop().flatten();
    Ok(last.map_or(0, |last| last + 1))
}

/// The migration that adds `store_binding`: a database below it is bound to no store.
const BINDING_SCHEMA: i64 = 2;

fn bound_id(db: &Connection) -> Result<Option<String>> {
    db.query_row("SELECT store_id FROM store_binding WHERE slot = 1", [], |row| {
        row.get(0)
    })
    .optional()
    .sql()
}

/// The id `file` is bound to, or `None` where it is bound to no store. Changes nothing.
pub fn bound_store_id(file: &str) -> Result<Option<String>> {
    let db = connect(file, true)?;
    let table = "SELECT COUNT(*) FROM sqlite_schema WHERE type = 'table' AND name = 'store_binding'";
    if number(&db, table)? == 0 {
        Ok(None)
    } else {
        bound_id(&db)
    }
}

/// Check, changing nothing, that `file` is the database a store on SQLite records (`store_id`, from
/// its marker) before anything opens it for the workspace (#339). The workspace's metadata is that
/// database and nothing else: a writable open would create a missing file and migrate an empty one, so
/// a lost or replaced database would silently become an empty store. Refused (`STORE_FORMAT`):
/// `METADATA_MISSING` (no file, or not a regular file), `METADATA_UNBOUND` (the marker names no
/// database), `METADATA_MISMATCH` (not an Orrery database, or bound to no store or another one),
/// `NEWER`.
pub fn check_bound_sqlite_metadata(file: &str, store_dir: &str, store_id: Option<&str>) -> Result<()> {
    let refuse = |reason: &str, problem: String, extra: orrery_base::Json| {
        let mut details = json!({ "reason": reason, "storeDir": store_dir, "file": file });
        if let (Some(details), orrery_base::Json::Object(extra)) = (details.as_object_mut(), extra) {
            details.extend(extra);
        }
        let message = format!(
            "{problem} This store keeps its metadata in SQLite, so it was not opened and nothing was changed. Put its database back with `orrery store sqlite restore <backup>` (a backup taken by `orrery store sqlite backup`), or restore the whole store from the backup its format marker names, then start again."
        );
        Err(OrreryError::new(ErrorCode::StoreFormat, message).with_details(details))
    };
    let Some(store_id) = store_id.filter(|id| !id.is_empty()) else {
        let problem = format!("{store_dir} records SQLite metadata but not which database holds it.");
        return refuse("METADATA_UNBOUND", problem, json!({}));
    };
    if !fs::sync::lstat(file)
        .unless("ENOENT")?
        .is_some_and(|info| info.is_file())
    {
        return refuse("METADATA_MISSING", format!("{file} is missing."), json!({}));
    }
    let db = connect(file, true)?;
    db.execute_batch("PRAGMA busy_timeout = 1000").sql()?;
    let application_id = number(&db, "PRAGMA application_id")?;
    let schema = number(&db, "PRAGMA user_version")?;
    if application_id != ORRERY_SQLITE_APPLICATION_ID || schema < 1 {
        let problem = format!("{file} is not an Orrery metadata database.");
        let extra = json!({ "applicationId": application_id, "schema": schema });
        return refuse("METADATA_MISMATCH", problem, extra);
    }
    if schema > SQLITE_MIGRATIONS.len() as i64 {
        let message = format!("SQLite metadata schema {schema} is newer than this build");
        let details =
            json!({ "reason": "NEWER", "file": file, "schema": schema, "supported": SQLITE_MIGRATIONS.len() });
        return Err(OrreryError::new(ErrorCode::StoreFormat, message).with_details(details));
    }
    let bound = if schema >= BINDING_SCHEMA { bound_id(&db)? } else { None };
    match bound.filter(|bound| !bound.is_empty()) {
        Some(bound) if bound == store_id => Ok(()),
        Some(bound) => refuse(
            "METADATA_MISMATCH",
            format!("{file} is the metadata of another store (database {bound}, not {store_id})."),
            json!({ "expected": store_id, "bound": bound }),
        ),
        None => refuse(
            "METADATA_MISMATCH",
            format!("{file} is not the database this store was switched to: it is bound to no store."),
            json!({ "expected": store_id }),
        ),
    }
}

/// Record in `database` that it holds the metadata of the store whose marker will name `store_id`.
pub async fn bind_sqlite_metadata(database: &SqliteDatabase, store_id: &str, at: i64) -> Result<()> {
    let at = date::to_iso_string(at);
    database
        .write(|db| {
            db.prepare_cached(
                "INSERT INTO store_binding (slot, store_id, bound_at) VALUES (1, ?, ?) ON CONFLICT (slot) DO UPDATE SET store_id = excluded.store_id, bound_at = excluded.bound_at",
            )
            .and_then(|mut statement| statement.execute([store_id, &at]))
            .sql()
        })
        .await?;
    Ok(())
}

struct Inner {
    file: String,
    /// `None` once closed.
    db: RefCell<Option<Connection>>,
    busy_deadline_ms: i64,
    checkpoint: SqliteCheckpointOptions,
    idle: Cell<Option<Timeout>>,
}

#[derive(Clone)]
pub struct SqliteDatabase(Rc<Inner>);

impl SqliteDatabase {
    pub fn new(file: &str, options: SqliteOptions) -> Result<Self> {
        let db = if options.read_only {
            let db = connect(file, true)?;
            db.execute_batch("PRAGMA busy_timeout = 50").sql()?;
            let schema = refuse_newer(&db, file)?;
            if schema != SQLITE_MIGRATIONS.len() {
                let known = SQLITE_MIGRATIONS.len();
                let message = format!(
                    "SQLite metadata schema {schema} needs migrating to {known}, which a read-only open does not do"
                );
                let details =
                    json!({ "reason": "NEEDS_MIGRATION", "file": file, "schema": schema, "supported": known });
                return Err(OrreryError::new(ErrorCode::StoreFormat, message).with_details(details));
            }
            db
        } else {
            fs::sync::mkdir_all(node_path::dirname(file))?;
            let db = connect(file, false)?;
            db.execute_batch("PRAGMA busy_timeout = 50").sql()?;
            // Before anything that can change the file: a database from a newer build is refused
            // exactly as it was found, journal mode included.
            refuse_newer(&db, file)?;
            let SqliteCheckpointOptions {
                auto_pages,
                wal_limit_bytes,
                ..
            } = options.checkpoint;
            for setting in [
                "PRAGMA journal_mode = WAL",
                "PRAGMA synchronous = FULL",
                "PRAGMA foreign_keys = ON",
                &format!("PRAGMA wal_autocheckpoint = {}", auto_pages.max(0)),
                &format!("PRAGMA journal_size_limit = {}", wal_limit_bytes.max(-1)),
            ] {
                db.execute_batch(setting).sql()?;
            }
            migrate(&db, file)?;
            db
        };
        // Every statement of the backend, so that none is prepared twice.
        db.set_prepared_statement_cache_capacity(256);
        Ok(SqliteDatabase(Rc::new(Inner {
            file: file.to_owned(),
            db: RefCell::new(Some(db)),
            busy_deadline_ms: options.busy_deadline_ms.unwrap_or(10_000),
            checkpoint: options.checkpoint,
            idle: Cell::new(None),
        })))
    }

    pub fn file(&self) -> &str {
        &self.0.file
    }

    /// Run `body` in one immediate (write) transaction, retrying `SQLITE_BUSY` with backoff.
    ///
    /// `COMMIT` is the commit point, and the outcome a caller sees follows it, as on the file backend:
    /// a failure before it rolls back and fails with the underlying error (nothing was committed, a
    /// retry is safe); a failure *of* it fails with `STORE_WRITE` and `details.outcome: "uncertain"`,
    /// because an I/O error while the commit is being made durable does not say whether it reached the
    /// disk - re-read before retrying.
    pub async fn write<T>(&self, mut body: impl FnMut(&Connection) -> Result<T>) -> Result<T> {
        self.retry(|db| {
            db.execute_batch("BEGIN IMMEDIATE").sql()?;
            let result = body(db).map_err(|error| roll_back(db, error))?;
            db.execute_batch("COMMIT").sql().map_err(|error| {
                let error = roll_back(db, error);
                if is_busy(&error) {
                    return error;
                }
                let file = self.file();
                let message = format!("the outcome of a write to {file} is unknown: re-read before retrying");
                OrreryError::new(ErrorCode::StoreWrite, message)
                    .with_details(json!({ "file": file, "outcome": "uncertain" }))
                    .with_cause(error)
            })?;
            self.0.schedule_idle_checkpoint();
            Ok(result)
        })
        .await
    }

    /// Copy the log back into the database now. A failure is the caller's to see.
    pub fn checkpoint(&self, mode: CheckpointMode) -> Result<SqliteCheckpointResult> {
        self.0.checkpoint(mode)
    }

    /// Run `body` as one read transaction: every statement in it sees the same committed snapshot, so a
    /// read made of several statements (rows and a write counter, a size check and the rows it bounds)
    /// can never mix two commits of another connection. WAL readers rarely see `SQLITE_BUSY`, but
    /// recovery and checkpoints can cause it, so it is retried like a write.
    pub async fn read<T>(&self, mut body: impl FnMut(&Connection) -> Result<T>) -> Result<T> {
        self.retry(|db| {
            db.execute_batch("BEGIN DEFERRED").sql()?;
            let result = body(db);
            if !db.is_autocommit() {
                db.execute_batch("COMMIT").sql()?;
            }
            result
        })
        .await
    }

    /// Run `body` outside any transaction, with the same busy handling: for `VACUUM INTO`.
    pub async fn statement<T>(&self, body: impl FnMut(&Connection) -> Result<T>) -> Result<T> {
        self.retry(body).await
    }

    async fn retry<T>(&self, mut attempt: impl FnMut(&Connection) -> Result<T>) -> Result<T> {
        let (file, limit) = (self.file(), self.0.busy_deadline_ms);
        let deadline = date::now() + limit;
        let mut backoff: f64 = 1.0;
        loop {
            let error = match attempt(&*self.0.open()?) {
                Err(error) if is_busy(&error) => error,
                result => return result,
            };
            if date::now() >= deadline {
                let message = format!("SQLite metadata store {file} stayed busy for {limit}ms");
                return Err(OrreryError::new(ErrorCode::StoreLockTimeout, message)
                    .with_details(json!({ "file": file, "timeoutMs": limit }))
                    .with_cause(error));
            }
            let wait = backoff + crypto::random() * backoff;
            tokio::time::sleep(Duration::from_secs_f64(wait / 1000.0)).await;
            backoff = (backoff * 2.0).min(32.0);
        }
    }

    pub fn close(&self) {
        self.0.idle.take();
        // Dropping the connection closes it.
        self.0.db.take();
    }
}

fn roll_back(db: &Connection, error: OrreryError) -> OrreryError {
    if db.is_autocommit() {
        return error;
    }
    // A rollback that fails is what the caller hears of, as in the TypeScript.
    match db.execute_batch("ROLLBACK") {
        Ok(()) => error,
        Err(error) => sqlite_error(error),
    }
}

impl Inner {
    fn open(&self) -> Result<Ref<'_, Connection>> {
        Ref::filter_map(self.db.borrow(), Option::as_ref).map_err(|_| {
            let message = format!("SQLite metadata store {} is closed", self.file);
            OrreryError::new(ErrorCode::StoreWrite, message)
        })
    }

    fn checkpoint(&self, mode: CheckpointMode) -> Result<SqliteCheckpointResult> {
        let sql = match mode {
            CheckpointMode::Passive => "PRAGMA wal_checkpoint(PASSIVE)",
            CheckpointMode::Truncate => "PRAGMA wal_checkpoint(TRUNCATE)",
        };
        let read = |row: &rusqlite::Row<'_>| {
            Ok(SqliteCheckpointResult {
                busy: row.get::<_, i64>(0)? != 0,
                log_pages: row.get(1)?,
                checkpointed_pages: row.get(2)?,
            })
        };
        self.open()?.query_row(sql, [], read).sql()
    }

    /// Re-arm the idle checkpoint after a commit: a burst of writes is followed by one checkpoint once
    /// it has stopped, not one per write. The timer never keeps the process alive, and a checkpoint
    /// that fails (another connection busy, the store closed under it) is left for the next one or for
    /// `wal_autocheckpoint`: it never fails a write that has already committed.
    fn schedule_idle_checkpoint(self: &Rc<Self>) {
        let idle_ms = self.checkpoint.idle_ms;
        if idle_ms == 0 {
            return;
        }
        let own: Weak<Self> = Rc::downgrade(self);
        let timer = Timeout::new(idle_ms, move || {
            // Closed: nothing to do.
            let Some(own) = own.upgrade().filter(|own| own.db.borrow().is_some()) else {
                return;
            };
            let started = Instant::now();
            let result = own.checkpoint(CheckpointMode::Passive);
            if let Some(observe) = &own.checkpoint.observe {
                let ms = started.elapsed().as_secs_f64() * 1000.0;
                observe(&SqliteCheckpointEvent { ms, result });
            }
        });
        self.idle.set(Some(timer));
    }
}

/// Refuse, before anything can change the file, a database this build must not open: one from a newer
/// build, or one that is not an Orrery metadata database at all (another application's id, or an
/// unmarked file that already holds tables). A brand-new empty file is fine. Answers with its schema.
fn refuse_newer(db: &Connection, file: &str) -> Result<usize> {
    let schema = number(db, "PRAGMA user_version")?;
    let known = SQLITE_MIGRATIONS.len();
    let application_id = number(db, "PRAGMA application_id")?;
    let tables = number(db, "SELECT COUNT(*) AS n FROM sqlite_schema")?;
    let fresh = schema == 0 && application_id == 0 && tables == 0;
    if !fresh && application_id != ORRERY_SQLITE_APPLICATION_ID {
        let message = format!("{file} is not an Orrery metadata database");
        let details = json!({ "reason": "FOREIGN", "file": file, "applicationId": application_id });
        return Err(OrreryError::new(ErrorCode::StoreFormat, message).with_details(details));
    }
    if schema > known as i64 {
        let message = format!("SQLite metadata schema {schema} is newer than this build ({known})");
        let details = json!({ "reason": "NEWER", "file": file, "schema": schema, "supported": known });
        return Err(OrreryError::new(ErrorCode::StoreFormat, message).with_details(details));
    }
    Ok(usize::try_from(schema).unwrap_or(0))
}

/// Apply pending migrations in one immediate transaction; a newer database is refused first.
fn migrate(db: &Connection, file: &str) -> Result<()> {
    if refuse_newer(db, file)? == SQLITE_MIGRATIONS.len() {
        return Ok(());
    }
    let mut attempt = 0;
    loop {
        match migrate_once(db) {
            // Another connection is migrating the same file; synchronous wait is fine at open.
            Err(error) if is_busy(&error) && attempt <= 200 => {
                std::thread::sleep(Duration::from_millis(25));
                attempt += 1;
                if number(db, "PRAGMA user_version")? == SQLITE_MIGRATIONS.len() as i64 {
                    return Ok(());
                }
            }
            done => return done,
        }
    }
}

fn migrate_once(db: &Connection) -> Result<()> {
    db.execute_batch("BEGIN IMMEDIATE").sql()?;
    let apply = || {
        let from = usize::try_from(number(db, "PRAGMA user_version")?).unwrap_or(0);
        for (version, migration) in SQLITE_MIGRATIONS.iter().enumerate().skip(from) {
            db.execute_batch(migration).sql()?;
            db.execute_batch(&format!("PRAGMA user_version = {}", version + 1))
                .sql()?;
        }
        db.execute_batch("COMMIT").sql()
    };
    apply().map_err(|error| match db.execute_batch("ROLLBACK") {
        Ok(()) => error,
        Err(error) => sqlite_error(error),
    })
}
