//! Artifacts with the index in SQLite (#339). The blobs are exactly [`FileArtifactStore`]'s:
//! content-addressed files under `<dir>/artifacts/blobs`, written, synced and verified the same way. Only
//! where the index lives changes, so `put` still publishes the blob first and the index row is its
//! commit point, and a blob whose row never committed is what
//! [`unreferenced_blobs`](FileArtifactStore::unreferenced_blobs) reports - against the index as it is
//! now, which is an inventory, not permission to delete.

use std::rc::Rc;

use async_trait::async_trait;
use indexmap::IndexMap;
use orrery_base::Result;
use orrery_js::json as js;
use orrery_js::string::to_utf8;
use orrery_model::Artifact;
use orrery_store::{ArtifactIndex, ArtifactQuery, FileArtifactStore};
use orrery_sys::fs;
use rusqlite::{Connection, params, params_from_iter};

use super::database::{SqliteDatabase, column, execute};
use super::parse_body;

/// A re-put of an id replaces its record in place, keeping its position, as on file. Shared with import.
pub(super) fn insert_artifact(db: &Connection, artifact: &Artifact) -> Result<()> {
    let sql = "INSERT INTO artifacts (id, content_hash, run_id, kind, name, body) VALUES (?, ?, ?, ?, ?, ?) \
               ON CONFLICT (id) DO UPDATE SET content_hash = excluded.content_hash, run_id = excluded.run_id, \
               kind = excluded.kind, name = excluded.name, body = excluded.body";
    let Artifact {
        id,
        content_hash,
        kind,
        name,
        produced_by,
        ..
    } = artifact;
    let row = params![
        to_utf8(id),
        content_hash,
        to_utf8(&produced_by.run_id),
        to_utf8(kind),
        to_utf8(name),
        js::stringify(artifact),
    ];
    execute(db, sql, row)
}

/// The index of [`sqlite_artifact_store`]: a row for each artifact.
pub struct SqliteArtifactIndex {
    blobs: String,
    db: SqliteDatabase,
}

impl SqliteArtifactIndex {
    pub fn new(dir: &str, db: SqliteDatabase) -> Self {
        let blobs = FileArtifactStore::blobs_dir(dir);
        SqliteArtifactIndex { blobs, db }
    }
}

/// `new SqliteArtifactStore(dir, db)`
pub fn sqlite_artifact_store(dir: &str, db: SqliteDatabase) -> FileArtifactStore {
    FileArtifactStore::with_index(dir, Rc::new(SqliteArtifactIndex::new(dir, db)))
}

#[async_trait(?Send)]
impl ArtifactIndex for SqliteArtifactIndex {
    async fn load(&self) -> Result<IndexMap<String, Artifact>> {
        fs::mkdir_all(&self.blobs).await?;
        let all = self.list(&ArtifactQuery::default()).await?;
        Ok(all
            .into_iter()
            .map(|artifact| (artifact.id.clone(), artifact))
            .collect())
    }

    async fn record(&self, artifact: &Artifact) -> Result<()> {
        self.db.write(|db| insert_artifact(db, artifact)).await
    }

    async fn get(&self, id: &str) -> Result<Option<Artifact>> {
        let sql = "SELECT body FROM artifacts WHERE id = ?";
        let body = self.db.read(|db| column::<String>(db, sql, [to_utf8(id)])).await?.pop();
        body.map(|body| parse_body(&body)).transpose()
    }

    async fn list(&self, query: &ArtifactQuery) -> Result<Vec<Artifact>> {
        let filters = [("run_id", &query.run_id), ("kind", &query.kind), ("name", &query.name)];
        // As in the TypeScript, an empty one filters nothing.
        let given = filters
            .into_iter()
            .filter_map(|(name, value)| Some((name, value.as_deref().filter(|value| !value.is_empty())?)));
        let (clauses, params): (Vec<_>, Vec<_>) = given
            .map(|(name, value)| (format!("{name} = ?"), to_utf8(value)))
            .unzip();
        let filter = match clauses.is_empty() {
            true => String::new(),
            false => format!(" WHERE {}", clauses.join(" AND ")),
        };
        let sql = format!("SELECT body FROM artifacts{filter} ORDER BY rowid");
        let bodies = self.db.read(|db| column::<String>(db, &sql, params_from_iter(&params)));
        bodies.await?.iter().map(|body| parse_body(body)).collect()
    }
}
