//! Import and verification for the SQLite metadata backend (#339).
//!
//! - [`import_file_metadata_under_format_lock`] copies a file-backed store's metadata into
//!   `<dir>/metadata.sqlite`, beside the files it came from. The file store stays the authority until a
//!   workspace is switched to SQLite, so the import *mirrors* it: collections are replaced, runs and
//!   plan journals are extended with the events the database does not have yet, all in one transaction
//!   after every conflict has been checked. Ids, sequence numbers and timestamps are copied, never
//!   reassigned. History the database has that the files do not is a conflict, never overwritten, and a
//!   refused import changes nothing.
//! - [`verify_sqlite_metadata`] is the diagnosable repair state: integrity, per-run sequence gaps,
//!   artifact rows whose blob is missing or wrong, and blobs no row references.

use std::collections::{HashMap, HashSet};

use indexmap::IndexMap;
use orrery_base::{ErrorCode, Json, OrreryError, Result, json, node_path};
use orrery_js::{json as js, string};
use orrery_model::{Artifact, OrreryEvent, PlanEvent};
use orrery_schema::Parse;
use orrery_store::{
    ArtifactStore as _, Document, DocumentStore, EventStore as _, FileArtifactStore, JsonlEventStore, JsonlPlanJournal,
    PlanJournal as _, file_stores,
};
use orrery_sys::{SysResultExt as _, crypto, fs};
use rusqlite::Connection;
use serde::Serialize;

use super::artifacts::insert_artifact;
use super::database::{SqliteOptions, SqliteResultExt as _, column, connect, execute, number, rows};
use super::documents::{bump_collection, put_document};
use super::events::{insert_event, insert_run};
use super::journal::{insert_plan, insert_plan_event};
use super::parse_body;
use super::schema::{
    ORRERY_SQLITE_APPLICATION_ID, SQLITE_MIGRATIONS, SchemaObject, expected_schema_objects, schema_objects,
};
use super::stores::{SQLITE_METADATA_FILE, open_database};
use crate::store_format_carryover::Hook;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SqliteImportReport {
    /// Documents now in each collection.
    pub documents: IndexMap<String, usize>,
    pub runs: usize,
    /// Events written by this import; events already present are not counted.
    pub events_imported: usize,
    pub plans: usize,
    pub plan_events_imported: usize,
    pub artifacts: usize,
}

fn conflict(what: &str, mut details: Json) -> OrreryError {
    let message = format!("the SQLite metadata has {what} the file store does not; refusing to import over it");
    if let Some(details) = details.as_object_mut() {
        details.shift_insert(0, "reason".to_owned(), "IMPORT_CONFLICT".into());
    }
    OrreryError::new(ErrorCode::StoreFormat, message).with_details(details)
}

/// Everything the import moves, read from the file store at one point.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct SourceSnapshot {
    /// The documents of each collection, as their schema reads them.
    pub collections: Vec<(String, Vec<Json>)>,
    pub runs: Vec<(String, Vec<OrreryEvent>)>,
    pub plans: Vec<(String, Vec<PlanEvent>)>,
    pub artifacts: Vec<Artifact>,
}

async fn listed<T: Document>(name: &str, store: &dyn DocumentStore<T>) -> Result<(String, Vec<Json>)> {
    let docs = store.list().await?;
    Ok((name.to_owned(), docs.iter().map(js::to_value).collect()))
}

/// The file store's metadata under `dir`, as the import reads it (and the switch back checks it).
pub async fn read_file_metadata(dir: &str) -> Result<SourceSnapshot> {
    let files = file_stores(dir, None, None)?;
    let collections = vec![
        listed("requests", &*files.requests).await?,
        listed("workItems", &*files.work_items).await?,
        listed("plans", &*files.plan.plans).await?,
        listed("dependencies", &*files.plan.dependencies).await?,
        listed("risks", &*files.plan.risks).await?,
        listed("decisions", &*files.plan.decisions).await?,
    ];
    let events = JsonlEventStore::new(dir, orrery_base::system_clock(), None);
    let mut runs = Vec::new();
    for run_id in events.list_runs().await? {
        let history = events.read(&run_id).await?;
        runs.push((run_id, history));
    }
    let journal = JsonlPlanJournal::new(dir, orrery_base::system_clock(), None);
    let mut plans = Vec::new();
    for plan_id in journal.list_plans().await? {
        let history = journal.read(&plan_id).await?;
        plans.push((plan_id, history));
    }
    let artifacts = FileArtifactStore::new(dir, None).list(Default::default()).await?;
    Ok(SourceSnapshot {
        collections,
        runs,
        plans,
        artifacts,
    })
}

#[derive(Clone, Default)]
pub struct SqliteImportOptions {
    pub database: SqliteOptions,
    /// Test hook: runs between the two source reads that must agree.
    pub between_source_reads: Option<Hook>,
}

/// Mirror the file-backed metadata under `dir` into `<dir>/metadata.sqlite`, for a caller that holds the
/// format lock (the switch). Safe to rerun.
///
/// Run it with every Orrery using the store stopped, as for a carryover. The source is read twice and
/// the two reads must be identical, so a write that lands during the read is refused rather than
/// half-imported. Then everything is decided and applied in **one** transaction: every run and plan
/// journal is checked for history only the database has *before* anything is written, and the commit is
/// the single publish point. A refused or interrupted import leaves the database exactly as it was.
pub async fn import_file_metadata_under_format_lock(
    dir: &str,
    options: SqliteImportOptions,
) -> Result<SqliteImportReport> {
    let source = read_file_metadata(dir).await?;
    if let Some(between) = &options.between_source_reads {
        between().await?;
    }
    let again = read_file_metadata(dir).await?;
    if js::stringify(&again) != js::stringify(&source) {
        let message = "the file store changed while it was being imported; stop Orrery and rerun";
        return Err(OrreryError::new(ErrorCode::StoreWrite, message)
            .with_details(json!({ "reason": "SOURCE_CHANGED", "dir": dir })));
    }
    // A mirror beside the files: before a switch the store still records file metadata.
    let target = open_database(dir, true, options.database)?;
    let report = target.write(|db| import(db, &source)).await;
    target.close();
    report
}

/// How many events of `history` the database already has, which must be exactly its beginning.
fn already_there<T: Parse + PartialEq>(
    db: &Connection,
    sql: &str,
    id: (&str, &str),
    history: &[T],
    what: (&str, &str),
) -> Result<usize> {
    let present = rows(db, sql, [id.1], |row| {
        Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
    })?;
    if present.len() > history.len() {
        return Err(conflict(what.0, json!({ id.0: id.1 })));
    }
    for (seq, body) in &present {
        let expected = usize::try_from(*seq).ok().and_then(|seq| history.get(seq));
        if expected.is_none() || expected != Some(&parse_body(body)?) {
            return Err(conflict(what.1, json!({ id.0: id.1, "seq": seq })));
        }
    }
    Ok(present.len())
}

/// Refuse a run or plan journal that only the database has.
fn refuse_unknown<T>(db: &Connection, sql: &str, source: &[(String, T)], (what, id): (&str, &str)) -> Result<()> {
    let known: HashSet<_> = source.iter().map(|(id, _)| id).collect();
    let unknown = column::<String>(db, sql, [])?
        .into_iter()
        .find(|id| !known.contains(id));
    unknown.map_or(Ok(()), |unknown| Err(conflict(what, json!({ id: unknown }))))
}

fn import(db: &Connection, source: &SourceSnapshot) -> Result<SqliteImportReport> {
    // Preflight: decide every conflict, on both sides, before the first write. History (runs, plan
    // journals, artifact records) is append-only: what the database already holds must be exactly a
    // prefix of the source, record for record, and nothing may exist only in the database. Collections
    // are current state, which the file store owns until the switch.
    refuse_unknown(db, "SELECT run_id FROM runs", &source.runs, ("a run", "runId"))?;
    let mut append_from = Vec::new();
    for (run_id, history) in &source.runs {
        let sql = "SELECT seq, body FROM events WHERE run_id = ? ORDER BY seq";
        let what = ("more events in a run", "a different event in a run");
        append_from.push(already_there(db, sql, ("runId", run_id), history, what)?);
    }
    let journals = ("a plan journal", "planId");
    refuse_unknown(db, "SELECT plan_id FROM plan_journals", &source.plans, journals)?;
    let mut plan_from = Vec::new();
    for (plan_id, history) in &source.plans {
        let sql = "SELECT seq, body FROM plan_events WHERE plan_id = ? ORDER BY seq";
        let what = ("more plan journal events", "a different plan journal event");
        plan_from.push(already_there(db, sql, ("planId", plan_id), history, what)?);
    }
    let artifacts: HashMap<_, _> = source.artifacts.iter().map(|own| (&*own.id, own)).collect();
    let present = rows(db, "SELECT id, body FROM artifacts", [], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    })?;
    for (id, body) in present {
        let Some(expected) = artifacts.get(&*id) else {
            return Err(conflict("an artifact record", json!({ "artifactId": id })));
        };
        if parse_body::<Artifact>(&body)? != **expected {
            return Err(conflict("a different artifact record", json!({ "artifactId": id })));
        }
    }

    let mut report = SqliteImportReport {
        runs: source.runs.len(),
        plans: source.plans.len(),
        artifacts: source.artifacts.len(),
        ..SqliteImportReport::default()
    };
    for (name, docs) in &source.collections {
        execute(db, "DELETE FROM documents WHERE collection = ?", [name])?;
        for doc in docs {
            let id = doc.get("id").and_then(Json::as_str).unwrap_or_default();
            put_document(db, name, id, &js::stringify(doc))?;
        }
        bump_collection(db, name)?;
        report.documents.insert(name.clone(), docs.len());
    }
    for ((run_id, history), from) in source.runs.iter().zip(append_from) {
        insert_run(db, run_id)?;
        for event in history.iter().skip(from) {
            insert_event(db, event)?;
        }
        report.events_imported += history.len() - from;
    }
    for ((plan_id, history), from) in source.plans.iter().zip(plan_from) {
        insert_plan(db, plan_id)?;
        for event in history.iter().skip(from) {
            insert_plan_event(db, plan_id, event.seq, event)?;
        }
        report.plan_events_imported += history.len() - from;
    }
    // Blobs are already where the SQLite artifact store reads them; only the index moves.
    source
        .artifacts
        .iter()
        .try_for_each(|artifact| insert_artifact(db, artifact))?;
    Ok(report)
}

/// That `db` is an Orrery metadata database at a schema this build knows: the Orrery application id, a
/// schema version from 1 to the newest migration, and exactly the tables, indexes, views and triggers
/// that version's migrations create - nothing missing, nothing extra. A healthy SQLite file that is
/// anything else (another application's, an empty one, one with Orrery's version number but not its
/// tables) is `STORE_FORMAT`.
fn check_orrery_schema(db: &Connection, file: &str) -> Result<usize> {
    let refuse =
        |message: String, details: Json| Err(OrreryError::new(ErrorCode::StoreFormat, message).with_details(details));
    let application_id = number(db, "PRAGMA application_id")?;
    let schema = number(db, "PRAGMA user_version")?;
    let known = SQLITE_MIGRATIONS.len();
    if application_id != ORRERY_SQLITE_APPLICATION_ID {
        return refuse(
            format!("{file} is not an Orrery metadata database"),
            json!({ "reason": "FOREIGN", "file": file, "applicationId": application_id }),
        );
    }
    if schema > known as i64 {
        return refuse(
            format!("{file} has SQLite metadata schema {schema}, newer than this build"),
            json!({ "reason": "NEWER", "file": file, "schema": schema, "supported": known }),
        );
    }
    let Some(version) = usize::try_from(schema).ok().filter(|version| *version > 0) else {
        return refuse(
            format!("{file} has no Orrery metadata schema"),
            json!({ "reason": "FOREIGN", "file": file, "schema": schema }),
        );
    };
    // The exact application-owned schema, not a superset: an extra trigger or view is behaviour, not
    // inert metadata, and a database carrying one is not an Orrery store.
    let present = schema_objects(db).sql()?;
    let expected = expected_schema_objects(version).sql()?;
    let without = |objects: &[SchemaObject], others: &[SchemaObject]| -> Vec<String> {
        let left = objects.iter().filter(|object| !others.contains(object));
        left.map(|object| format!("{} {}", object.r#type, object.name))
            .collect()
    };
    let (missing, unexpected) = (without(&expected, &present), without(&present, &expected));
    if missing.is_empty() && unexpected.is_empty() {
        return Ok(version);
    }
    refuse(
        format!("{file} does not have exactly the Orrery metadata schema {schema}"),
        json!({
            "reason": "SCHEMA_MISMATCH",
            "file": file,
            "schema": schema,
            "missing": missing,
            "unexpected": unexpected,
        }),
    )
}

/// Something an operator must look at.
#[derive(Clone, Debug, PartialEq)]
pub struct SqliteProblem {
    pub kind: &'static str,
    pub detail: Json,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SqliteVerifyReport {
    pub integrity: Vec<String>,
    pub schema: usize,
    pub documents: IndexMap<String, i64>,
    pub runs: i64,
    pub events: i64,
    pub plans: i64,
    pub plan_events: i64,
    pub artifacts: usize,
    /// Empty when [`ok`](SqliteVerifyReport::ok).
    pub problems: Vec<SqliteProblem>,
    /// Blobs no artifact row references: what an interrupted `put` leaves. Reported, not a problem.
    pub unreferenced_blobs: Vec<String>,
}

impl SqliteVerifyReport {
    pub fn ok(&self) -> bool {
        self.problems.is_empty()
    }

    /// The first problems, for a refusal.
    pub(crate) fn first_problems(&self) -> String {
        let kinds: Vec<_> = self.problems.iter().take(3).map(|problem| problem.kind).collect();
        kinds.join(", ")
    }
}

/// What one snapshot of the database holds.
struct Scan {
    integrity: Vec<String>,
    documents: IndexMap<String, i64>,
    gaps: Vec<(String, i64, i64)>,
    plan_gaps: Vec<(String, i64, i64)>,
    runs: i64,
    events: i64,
    plans: i64,
    plan_events: i64,
    artifacts: Vec<String>,
    event_bodies: Vec<String>,
    plan_event_bodies: Vec<String>,
}

fn scan(db: &Connection) -> Result<Scan> {
    let gaps = |sql: &str| rows(db, sql, [], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)));
    let documents = "SELECT collection, COUNT(*) AS n FROM documents GROUP BY collection ORDER BY collection";
    let events = "SELECT run_id, COUNT(*) AS n, MAX(seq) AS last FROM events GROUP BY run_id HAVING MIN(seq) != 0 OR n != last + 1";
    let plan_events = "SELECT plan_id, COUNT(*) AS n, MAX(seq) AS last FROM plan_events GROUP BY plan_id HAVING MIN(seq) != 0 OR n != last + 1";
    Ok(Scan {
        integrity: column(db, "PRAGMA integrity_check", [])?,
        documents: rows(db, documents, [], |row| Ok((row.get(0)?, row.get(1)?)))?
            .into_iter()
            .collect(),
        gaps: gaps(events)?,
        plan_gaps: gaps(plan_events)?,
        runs: number(db, "SELECT COUNT(*) AS n FROM runs")?,
        events: number(db, "SELECT COUNT(*) AS n FROM events")?,
        plans: number(db, "SELECT COUNT(*) AS n FROM plan_journals")?,
        plan_events: number(db, "SELECT COUNT(*) AS n FROM plan_events")?,
        artifacts: column(db, "SELECT body FROM artifacts ORDER BY rowid", [])?,
        event_bodies: column(db, "SELECT body FROM events", [])?,
        plan_event_bodies: column(db, "SELECT body FROM plan_events", [])?,
    })
}

fn is_hash(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

/// `Schema.safeParse(JSON.parse(body))`: fails for text that is not JSON, and answers `None` for JSON
/// that is not a `T`.
fn accepted<T: Parse>(body: &str) -> Result<Option<T>> {
    let value = js::parse(body).map_err(OrreryError::foreign)?;
    Ok(T::parse(&value).ok())
}

/// Check `<dir>/metadata.sqlite` and the artifact blobs it references, changing nothing.
pub async fn verify_sqlite_metadata(dir: &str) -> Result<SqliteVerifyReport> {
    let file = node_path::join(&[dir, SQLITE_METADATA_FILE]);
    if fs::stat(&file).await.unless("ENOENT")?.is_none() {
        let details = json!({ "reason": "MISSING", "file": file });
        return Err(OrreryError::new(ErrorCode::StoreFormat, format!("{file} does not exist")).with_details(details));
    }
    // Read-only all the way down: a read-only connection (no migration, no journal-mode change, nothing
    // created), one read transaction for a consistent snapshot, and blobs only read.
    let db = connect(&file, true)?;
    let schema = check_orrery_schema(&db, &file)?;
    if schema != SQLITE_MIGRATIONS.len() {
        let known = SQLITE_MIGRATIONS.len();
        let message = format!("{file} has SQLite metadata schema {schema}; this build verifies {known}");
        let details = json!({ "reason": "OLDER", "file": file, "schema": schema, "supported": known });
        return Err(OrreryError::new(ErrorCode::StoreFormat, message).with_details(details));
    }
    db.execute_batch("BEGIN").sql()?;
    let scan = scan(&db)?;
    db.execute_batch("COMMIT").sql()?;

    let mut problems = Vec::new();
    let mut problem = |kind, detail| problems.push(SqliteProblem { kind, detail });
    let body_of = |body: &str| json!({ "body": string::slice(body, 0, Some(200)) });
    if scan.integrity.join(",") != "ok" {
        problem("integrity", json!({ "messages": scan.integrity }));
    }
    for (run_id, n, last) in &scan.gaps {
        let detail = json!({ "runId": run_id, "run_id": run_id, "n": n, "last": last });
        problem("eventSequenceGap", detail);
    }
    for (plan_id, n, last) in &scan.plan_gaps {
        let detail = json!({ "planId": plan_id, "plan_id": plan_id, "n": n, "last": last });
        problem("planSequenceGap", detail);
    }
    for body in &scan.event_bodies {
        if accepted::<OrreryEvent>(body)?.is_none() {
            problem("invalidEvent", body_of(body));
        }
    }
    for body in &scan.plan_event_bodies {
        if accepted::<PlanEvent>(body)?.is_none() {
            problem("invalidPlanEvent", body_of(body));
        }
    }
    let blobs = FileArtifactStore::blobs_dir(dir);
    let mut referenced = HashSet::new();
    for body in &scan.artifacts {
        let value = js::parse(body).map_err(OrreryError::foreign)?;
        referenced.extend(value.get("contentHash").and_then(Json::as_str).map(str::to_owned));
        let Ok(artifact) = Artifact::parse(&value) else {
            problem("invalidArtifact", body_of(body));
            continue;
        };
        let hash = &artifact.content_hash;
        let detail = json!({ "id": artifact.id, "contentHash": hash });
        if !is_hash(hash) {
            problem("artifactInvalidHash", detail);
            continue;
        }
        let blob = fs::read_file(node_path::join(&[&blobs, hash])).await;
        match blob.unless("ENOENT")? {
            None => problem("artifactBlobMissing", detail),
            Some(bytes) if crypto::sha256_hex(&bytes) != *hash => problem("artifactBlobMismatch", detail),
            Some(_) => {}
        }
    }
    let mut unreferenced_blobs = fs::readdir(&blobs).await.unless("ENOENT")?.unwrap_or_default();
    unreferenced_blobs.retain(|name| is_hash(name) && !referenced.contains(name));
    unreferenced_blobs.sort();
    Ok(SqliteVerifyReport {
        integrity: scan.integrity,
        schema,
        documents: scan.documents,
        runs: scan.runs,
        events: scan.events,
        plans: scan.plans,
        plan_events: scan.plan_events,
        artifacts: scan.artifacts.len(),
        problems,
        unreferenced_blobs,
    })
}
