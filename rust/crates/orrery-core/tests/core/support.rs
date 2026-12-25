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
