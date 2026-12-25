//! What several modules need to write a run's log down.

use std::cell::Cell;

use orrery_js::json;
use orrery_model::OrreryEvent;
use serde_json::{Value, json};

/// A log under construction: each event gets the next sequence number.
#[derive(Default)]
pub struct Log(Cell<i64>);

impl Log {
    pub fn ev(&self, kind: &str, payload: Value) -> OrreryEvent {
        self.ev_at(kind, payload, "2026-01-01T00:00:00.000Z")
    }

    pub fn ev_at(&self, kind: &str, payload: Value, at: &str) -> OrreryEvent {
        let seq = self.0.replace(self.0.get() + 1);
        event(json!({
            "id": format!("evt_{seq}"),
            "seq": seq,
            "runId": "run_1",
            "at": at,
            "type": kind,
            "payload": payload,
        }))
    }
}

pub fn event(value: Value) -> OrreryEvent {
    json::from_value(value).expect("an event")
}

/// A `run.created` payload with `vars` and whatever else a test adds.
pub fn created(vars: Value, more: Value) -> Value {
    let mut payload = json!({
        "workflowId": "wf",
        "workflowVersion": "1",
        "workspace": { "hostId": "local", "cwd": "/w" },
        "vars": vars,
    });
    for (key, value) in more.as_object().expect("an object") {
        payload[key] = value.clone();
    }
    payload
}

pub fn artifact(id: &str) -> Value {
    json!({
        "id": id,
        "kind": "intent",
        "name": "intent",
        "mediaType": "text/markdown",
        "contentHash": "h",
        "size": 1,
        "version": 1,
        "producedBy": { "runId": "run_1" },
        "parents": [],
        "data": {},
        "createdAt": "t",
    })
}

/// The repository, where the workflows, prompts and examples it ships are.
pub fn repo_root() -> String {
    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../../..");
    let root = std::fs::canonicalize(root).expect("the repository");
    root.to_str().expect("a path that is text").to_owned()
}

pub fn repo_file(path: &str) -> String {
    std::fs::read_to_string(std::path::Path::new(&repo_root()).join(path)).expect(path)
}

/// A folder of a test, gone when the test ends.
pub struct TempTree(tempfile::TempDir);

impl TempTree {
    pub fn new() -> Self {
        Self(tempfile::tempdir().expect("a folder"))
    }

    pub fn as_str(&self) -> &str {
        self.0.path().to_str().expect("a path that is text")
    }

    pub fn join(&self, relative: &str) -> String {
        orrery_base::node_path::join(&[self.as_str(), relative])
    }

    pub fn write(&self, relative: &str, text: impl AsRef<[u8]>) {
        let path = self.0.path().join(relative);
        std::fs::create_dir_all(path.parent().expect("a folder")).expect("a folder");
        std::fs::write(path, text).expect("a file");
    }
}
