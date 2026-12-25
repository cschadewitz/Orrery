//! The way back from SQLite to files (#339): the metadata a store keeps in its database, written out as
//! the file backend's own files, and checked by reading them back with the file backend.
//!
//! - [`read_sqlite_metadata_export`] reads everything the database holds in one read snapshot of a
//!   read-only connection, bound to the store it belongs to. Every row is parsed with its schema first,
//!   so a row this build cannot read refuses the export instead of being dropped; a collection this
//!   build does not know refuses it too.
//! - [`write_file_metadata`] writes it into an empty staging directory, as the file backend writes them:
//!   one JSON array per collection, one JSONL log per run and per plan journal, and the artifact index.
//!   Every file is flushed. Rows are written as the database stored them.
//! - [`check_file_metadata`] reads the staging directory with the file backend's readers (the import's
//!   own reader, [`read_file_metadata`]) and refuses unless it holds exactly what the database holds:
//!   every document, every run's events in order, every plan journal, every artifact record.
//!
//! Artifact blobs, encrypted records, claims, leases and pinned workflow versions are files on both
//! backends and are not part of this.

use orrery_base::{ErrorCode, Json, OrreryError, Result, json, node_path};
use orrery_js::{json as js, string};
use orrery_model::{Artifact, Decision, Dependency, OrreryEvent, Plan, PlanEvent, Request, Risk, WorkItem};
use orrery_schema::Parse;
use orrery_sys::durable_file::{create_durable, sync_directory};
use orrery_sys::fs;
use rusqlite::Connection;
use serde::Serialize;

use super::database::{SqliteResultExt as _, check_bound_sqlite_metadata, column, connect, number, rows, sqlite_error};
use super::maintenance::{SourceSnapshot, read_file_metadata};
use super::parse_body;
use super::stores::SQLITE_METADATA_FILE;

struct Collection {
    name: &'static str,
    /// The file the file backend keeps it in.
    file: &'static str,
    /// A document's body as its schema reads it.
    read: fn(&str) -> Result<Json>,
}

const fn collection<T: Parse + Serialize>(name: &'static str, file: &'static str) -> Collection {
    Collection {
        name,
        file,
        read: |body| Ok(js::to_value(&parse_body::<T>(body)?)),
    }
}

/// Each SQLite collection.
const COLLECTIONS: [Collection; 6] = [
    collection::<Request>("requests", "requests.json"),
    collection::<WorkItem>("workItems", "work-items.json"),
    collection::<Plan>("plans", "plans.json"),
    collection::<Dependency>("dependencies", "dependencies.json"),
    collection::<Risk>("risks", "risks.json"),
    collection::<Decision>("decisions", "decisions.json"),
];

/// What a switched store's database holds, as raw rows (each already parsed once with its schema).
pub struct SqliteMetadataExport {
    /// The bodies of every collection of [`COLLECTIONS`], in order, in insertion order.
    collections: Vec<(&'static Collection, Vec<String>)>,
    /// Every run the database knows, with its events' bodies in `seq` order (possibly none).
    runs: Vec<(String, Vec<String>)>,
    plans: Vec<(String, Vec<String>)>,
    /// The artifact index, first written first.
    artifacts: Vec<String>,
}

/// `{ reason, ...details }`
fn refused(message: impl AsRef<str>, mut details: Json) -> OrreryError {
    if let Some(details) = details.as_object_mut() {
        details.shift_insert(0, "reason".to_owned(), "EXPORT_REFUSED".into());
    }
    OrreryError::new(ErrorCode::StoreFormat, message).with_details(details)
}

/// Refuse a key the file backend cannot name a log after: no path separators, nothing hidden.
fn check_log_key(kind: &str, id: &str) -> Result<()> {
    if orrery_js::regexp!(r"^[A-Za-z0-9_][A-Za-z0-9_.:-]{0,199}$").test(id) && !id.ends_with(".jsonl") {
        return Ok(());
    }
    let shown = js::stringify(id);
    let message = format!("The {kind} id {shown} cannot be written as a file, so the store stays on SQLite.");
    Err(refused(message, json!({ "kind": kind, "id": id })))
}

/// Refuse a body its reader cannot read.
fn check_body<T>(read: impl Fn(&str) -> Result<T>, body: &str, mut what: Json) -> Result<()> {
    let Err(error) = read(body) else { return Ok(()) };
    if let Some(what) = what.as_object_mut() {
        what.insert("cause".to_owned(), string::slice(error.message(), 0, Some(200)).into());
    }
    let message = "A record in the database could not be read, so the store stays on SQLite.";
    Err(refused(message, what))
}

/// The bodies of a log's events, after checking each.
fn log<T: Parse>(db: &Connection, sql: &str, (kind, name, id): (&str, &str, &str)) -> Result<Vec<String>> {
    check_log_key(kind, id)?;
    let events = rows(db, sql, [id], |row| {
        Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
    })?;
    let checked = events.into_iter().map(|(seq, body)| {
        check_body(parse_body::<T>, &body, json!({ name: id, "seq": seq }))?;
        Ok(body)
    });
    checked.collect()
}

fn read_export(db: &Connection) -> Result<SqliteMetadataExport> {
    let named = |sql, params: &[&str]| {
        let row = |row: &rusqlite::Row<'_>| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?));
        rows(db, sql, rusqlite::params_from_iter(params), row)
    };
    for name in column::<String>(db, "SELECT DISTINCT collection FROM documents", [])? {
        if !COLLECTIONS.iter().any(|known| known.name == name) {
            let message = format!(
                "The database holds a collection this Orrery does not know ({name}), so the store stays on SQLite."
            );
            return Err(refused(message, json!({ "collection": name })));
        }
    }
    let mut collections = Vec::new();
    for known in &COLLECTIONS {
        let mut bodies = Vec::new();
        let sql = "SELECT id, body FROM documents WHERE collection = ? ORDER BY rowid";
        for (id, body) in named(sql, &[known.name])? {
            check_body(known.read, &body, json!({ "collection": known.name, "id": id }))?;
            bodies.push(body);
        }
        collections.push((known, bodies));
    }
    let mut runs = Vec::new();
    for id in column::<String>(db, "SELECT run_id FROM runs ORDER BY rowid", [])? {
        let sql = "SELECT seq, body FROM events WHERE run_id = ? ORDER BY seq";
        let bodies = log::<OrreryEvent>(db, sql, ("run", "runId", &id))?;
        runs.push((id, bodies));
    }
    let mut plans = Vec::new();
    for id in column::<String>(db, "SELECT plan_id FROM plan_journals ORDER BY rowid", [])? {
        let sql = "SELECT seq, body FROM plan_events WHERE plan_id = ? ORDER BY seq";
        let bodies = log::<PlanEvent>(db, sql, ("plan", "planId", &id))?;
        plans.push((id, bodies));
    }
    // Events of a run (or plan) with no row in `runs` would be lost; the writers always add both.
    let orphans = "SELECT (SELECT COUNT(*) FROM events WHERE run_id NOT IN (SELECT run_id FROM runs)) + \
                   (SELECT COUNT(*) FROM plan_events WHERE plan_id NOT IN (SELECT plan_id FROM plan_journals)) AS n";
    if number(db, orphans)? != 0 {
        let message = "The database holds events of a run or plan it does not list, so the store stays on SQLite.";
        return Err(refused(message, json!({})));
    }
    let mut artifacts = Vec::new();
    for (id, body) in named("SELECT id, body FROM artifacts ORDER BY rowid", &[])? {
        check_body(parse_body::<Artifact>, &body, json!({ "artifactId": id }))?;
        artifacts.push(body);
    }
    Ok(SqliteMetadataExport {
        collections,
        runs,
        plans,
        artifacts,
    })
}

/// Everything `<store_dir>/metadata.sqlite` holds, from one read snapshot of a read-only connection,
/// after checking it is the database bound to the store as `store_id`.
pub fn read_sqlite_metadata_export(store_dir: &str, store_id: Option<&str>) -> Result<SqliteMetadataExport> {
    let file = node_path::join(&[store_dir, SQLITE_METADATA_FILE]);
    check_bound_sqlite_metadata(&file, store_dir, store_id)?;
    let db = connect(&file, true)?;
    db.execute_batch("PRAGMA busy_timeout = 1000").sql()?;
    db.execute_batch("BEGIN").sql()?;
    let exported = read_export(&db);
    db.execute_batch("ROLLBACK").map_err(sqlite_error)?;
    exported
}

fn jsonl(bodies: &[String]) -> String {
    bodies.iter().flat_map(|body| [body, "\n"]).collect()
}

/// Write `exported` into `staged_dir` (created; it must not exist yet) as the file backend's own files,
/// each flushed, then the directories. A collection with no documents gets no file, as on a store that
/// never wrote one; `runs/` and `plans/` are always there.
pub async fn write_file_metadata(staged_dir: &str, exported: &SqliteMetadataExport) -> Result<()> {
    let at = |parts: &[&str]| node_path::join(&[&[staged_dir], parts].concat());
    fs::mkdir_mode(staged_dir, 0o700).await?;
    for (collection, bodies) in exported.collections.iter().filter(|(_, bodies)| !bodies.is_empty()) {
        let docs: std::result::Result<Vec<_>, _> = bodies.iter().map(|body| js::parse(body)).collect();
        let docs = docs.map_err(OrreryError::foreign)?;
        create_durable(at(&[collection.file]), js::stringify_indent(&docs, 2)).await?;
    }
    for (dir, logs) in [("runs", &exported.runs), ("plans", &exported.plans)] {
        fs::mkdir_mode(at(&[dir]), 0o700).await?;
        for (id, bodies) in logs {
            create_durable(at(&[dir, &format!("{id}.jsonl")]), jsonl(bodies)).await?;
        }
        sync_directory(at(&[dir])).await?;
    }
    if !exported.artifacts.is_empty() {
        fs::mkdir_mode(at(&["artifacts"]), 0o700).await?;
        create_durable(at(&["artifacts", "index.jsonl"]), jsonl(&exported.artifacts)).await?;
        sync_directory(at(&["artifacts"])).await?;
    }
    Ok(sync_directory(staged_dir).await?)
}

fn parse_all<T: Parse>(bodies: &[String]) -> Result<Vec<T>> {
    bodies.iter().map(|body| parse_body(body)).collect()
}

fn parse_logs<T: Parse>(logs: &[(String, Vec<String>)]) -> Result<Vec<(String, Vec<T>)>> {
    let parsed = logs.iter().map(|(id, bodies)| Ok((id.clone(), parse_all(bodies)?)));
    parsed.collect()
}

/// `exported`, parsed as the file backend's readers return it, for comparing with them.
fn expected(exported: &SqliteMetadataExport) -> Result<SourceSnapshot> {
    let collections = exported.collections.iter().map(|(collection, bodies)| {
        let docs = bodies
            .iter()
            .map(|body| (collection.read)(body))
            .collect::<Result<_>>()?;
        Ok((collection.name.to_owned(), docs))
    });
    Ok(SourceSnapshot {
        collections: collections.collect::<Result<_>>()?,
        runs: parse_logs(&exported.runs)?,
        plans: parse_logs(&exported.plans)?,
        artifacts: parse_all(&exported.artifacts)?,
    })
}

/// Order-free form: collections by name and document id, logs by id, artifacts by id.
fn normalized(mut snapshot: SourceSnapshot) -> SourceSnapshot {
    let id = |doc: &Json| doc.get("id").and_then(Json::as_str).unwrap_or_default().to_owned();
    for (_, docs) in &mut snapshot.collections {
        docs.sort_by_key(id);
    }
    snapshot.collections.sort_by(|(a, _), (b, _)| a.cmp(b));
    snapshot.runs.sort_by(|(a, _), (b, _)| a.cmp(b));
    snapshot.plans.sort_by(|(a, _), (b, _)| a.cmp(b));
    snapshot.artifacts.sort_by(|a, b| a.id.cmp(&b.id));
    snapshot
}

/// Read `staged_dir` back with the file backend's readers and refuse (`STORE_FORMAT`,
/// `EXPORT_MISMATCH`) unless it is exactly `exported`: the same documents, the same runs and plan
/// journals with the same events in the same order, the same artifact records. Each log must also be
/// whole: a line the reader would skip (not JSON) shows up as a missing event.
pub async fn check_file_metadata(staged_dir: &str, exported: &SqliteMetadataExport) -> Result<()> {
    let got = normalized(read_file_metadata(staged_dir).await?);
    let want = normalized(expected(exported)?);
    let mismatch = |message: String, part: &str| {
        let details = json!({ "reason": "EXPORT_MISMATCH", "part": part });
        Err(OrreryError::new(ErrorCode::StoreFormat, message).with_details(details))
    };
    let parts = [
        ("collections", got.collections == want.collections),
        ("runs", got.runs == want.runs),
        ("plans", got.plans == want.plans),
        ("artifacts", got.artifacts == want.artifacts),
    ];
    if let Some((part, _)) = parts.iter().find(|(_, same)| !same) {
        let message = format!(
            "The files written from the database do not read back as what it holds ({part}), so the store stays on SQLite."
        );
        return mismatch(message, part);
    }
    // Nothing beside what was written: the readers above only see what they look for.
    let mut extra = fs::readdir(staged_dir).await?;
    extra.retain(|name| {
        !["runs", "plans", "artifacts"].contains(&&**name) && !COLLECTIONS.iter().any(|known| known.file == name)
    });
    if extra.is_empty() {
        return Ok(());
    }
    extra.sort_by(|a, b| string::compare(a, b));
    let names = extra.join(", ");
    mismatch(
        format!("Unexpected files were written from the database ({names})."),
        "files",
    )
}
