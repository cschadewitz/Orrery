//! What the SQLite tests write into a store. From packages/store/test/fixtures/sqlite-store-fixture.ts.

use orrery_base::json;
use orrery_core::util::hash::sha256;
use orrery_model::{Artifact, OrreryEvent, OrreryEventInput, Plan, PlanEventInput};
use orrery_schema::Parse as _;
use orrery_store::Stores;
use orrery_store_format::sqlite::stores::{SqliteStoresOptions, sqlite_stores};
use orrery_sys::fs::sync as fs;

use crate::support::{TempStore, typed};

pub fn run_started(run_id: &str) -> OrreryEventInput {
    typed(json!({ "type": "run.started", "runId": run_id, "payload": {} }))
}

pub fn request_linked(plan_id: &str, request_id: &str) -> PlanEventInput {
    typed(json!({
        "type": "request.linked", "planId": plan_id, "origin": { "kind": "api" }, "payload": { "requestId": request_id },
    }))
}

pub fn plan(id: &str, name: &str) -> Plan {
    let key = id.replace('_', "-");
    Plan::parse(&json!({ "id": id, "key": key, "name": name, "createdAt": "t", "updatedAt": "t" })).unwrap()
}

pub fn artifact(id: &str, run_id: &str, body: &str) -> Artifact {
    let artifact = json!({
        "id": id,
        "kind": "spec",
        "name": id,
        "mediaType": "text/plain",
        "contentHash": sha256(body),
        "size": body.len(),
        "version": 1,
        "producedBy": { "runId": run_id },
        "createdAt": "t",
    });
    Artifact::parse(&artifact).unwrap()
}

pub async fn put_artifact(stores: &Stores, id: &str, run_id: &str, body: &str) {
    let artifact = artifact(id, run_id, body);
    stores.artifacts.put(artifact, body.as_bytes().to_vec()).await.unwrap();
}

pub fn sqlite(dir: &str) -> OpenStores {
    OpenStores(sqlite_stores(dir, SqliteStoresOptions::default()).unwrap())
}

/// Closed when they are dropped.
pub struct OpenStores(Stores);

impl std::ops::Deref for OpenStores {
    type Target = Stores;

    fn deref(&self) -> &Stores {
        &self.0
    }
}

impl Drop for OpenStores {
    fn drop(&mut self) {
        self.close.as_ref().unwrap()();
    }
}

/// What is directly in the store.
pub fn names(store: &TempStore) -> Vec<String> {
    fs::readdir(&store.dir).unwrap()
}

pub fn kinds(events: &[OrreryEvent]) -> Vec<&'static str> {
    events.iter().map(|event| event.event_type().as_str()).collect()
}
