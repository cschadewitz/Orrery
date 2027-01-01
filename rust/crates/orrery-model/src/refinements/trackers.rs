//! What the schemas of the issue trackers call, from packages/core/src/trackers. The daemon reads no tracker:
//! `orrery trackers` does.

use std::collections::HashSet;

use orrery_js::json::Value;
use orrery_js::uri::encode_component;
use orrery_schema::fields::{field, items, text};
use orrery_schema::{Function, RefineCtx};
use sha2::{Digest, Sha256};

pub(super) static FUNCTIONS: &[Function] = &[Function::issues(
    "core/src/trackers/sync.ts#TrackerSourceRecordSchema",
    "b4beae6ba673f6b0",
    check_record,
)];

/// `trackerSourceKey`: every part escaped, so no part can hold the separator and two sources never share a key.
fn source_key(source: &Value) -> String {
    ["provider", "instance", "namespace"]
        .map(|part| encode_component(text(source, part)))
        .join(":")
}

/// `trackerItemKey`.
fn item_key(source: &Value, native_id: &str) -> String {
    format!("{}:{}", source_key(source), encode_component(native_id))
}

/// `trackerRecordId`: one record for each source.
fn record_id(source: &Value) -> String {
    let digest = Sha256::digest(source_key(source).as_bytes());
    let hex: String = digest.iter().take(8).map(|byte| format!("{byte:02x}")).collect();
    format!("trk-{hex}")
}

fn check_record(record: &Value, ctx: &mut RefineCtx) {
    let mut bad = |message: &str| ctx.add_message(message);
    let source = &record["source"];
    if text(record, "id") != record_id(source) {
        bad("the id is not its source's");
    }
    let key = source_key(source);
    let scanned = field(record, "scan").and_then(|scan| field(scan, "checkpoint"));
    for at in [field(record, "checkpoint"), scanned].into_iter().flatten() {
        if source_key(&at["source"]) != key {
            bad("a checkpoint is another source's");
        }
    }
    let links = items(record, "mappings");
    let elsewhere = links.iter().any(|link| {
        let item = &link["item"]["ref"];
        let own = text(link, "key");
        own != item_key(&item["source"], text(item, "nativeId")) || !own.starts_with(&format!("{key}:"))
    });
    if elsewhere {
        bad("a link is not to an item of its source");
    }
    for name in ["key", "slug"] {
        let seen: HashSet<&str> = links.iter().map(|link| text(link, name)).collect();
        if seen.len() != links.len() {
            bad(&format!("two links share a {name}"));
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use orrery_js::json::{Value, json};

    use super::item_key;

    fn source(namespace: &str) -> Value {
        json!({ "provider": "github", "instance": "https://ghe.example/api/v3", "namespace": namespace })
    }

    fn link(source: &Value, native_id: &str, slug: &str) -> Value {
        let at = "2026-12-25T00:00:00Z";
        json!({
            "key": item_key(source, native_id), "slug": slug, "presence": "present",
            "item": {
                "ref": { "source": source, "nativeId": native_id }, "displayId": "#1", "url": "https://ghe.example/1",
                "title": slug, "body": "", "state": { "status": "open" }, "labels": [], "dependencies": [],
                "hasChildren": false, "assignees": [], "releaseGroups": [], "unread": [], "notes": [],
                "createdAt": at, "updatedAt": at, "revision": "r",
            },
        })
    }

    /// The id and the key are what TypeScript makes of them.
    #[test]
    fn a_record_is_of_one_source_and_its_items() {
        let (own, other) = (source("repository:1 (é/😀)"), source("repository:2"));
        assert_eq!(
            item_key(&own, "I:1"),
            "github:https%3A%2F%2Fghe.example%2Fapi%2Fv3:repository%3A1%20(%C3%A9%2F%F0%9F%98%80):I%3A1"
        );
        let said = |more: Value| {
            let mut record = json!({
                "version": 1, "id": "trk-8ad5de5e3bb01775", "creation": "0b7a7203-640b-42be-8d78-7d5320d98603",
                "revision": 1, "source": own, "name": "a", "secret": "s", "state": "off",
                "createdAt": "2026-12-25T00:00:00Z", "mappings": [link(&own, "I:1", "one"), link(&own, "I_2", "two")],
            });
            let fields = record.as_object_mut().unwrap();
            fields.extend(more.as_object().unwrap().clone());
            let schema = crate::generated::GRAPH.find("TrackerSourceRecordSchema").unwrap();
            let issues = schema.safe_parse(&record).err().map(|error| error.issues);
            let messages = issues.into_iter().flatten().map(|issue| issue.message);
            messages.collect::<Vec<_>>()
        };
        let read_to = |source: &Value| json!({ "contract": 1, "source": source, "cursor": "" });
        assert_eq!(said(json!({ "checkpoint": read_to(&own) })), Vec::<String>::new());
        assert_eq!(
            said(json!({ "id": "trk-0000000000000000" })),
            ["the id is not its source's"]
        );
        assert_eq!(
            said(json!({ "checkpoint": read_to(&other), "scan": { "checkpoint": read_to(&other), "seen": [] } })),
            ["a checkpoint is another source's"; 2]
        );
        let elsewhere = "a link is not to an item of its source";
        assert_eq!(said(json!({ "mappings": [link(&other, "I:1", "one")] })), [elsewhere]);
        let mut unlike = link(&own, "I:1", "one");
        unlike["key"] = json!("x");
        assert_eq!(said(json!({ "mappings": [unlike] })), [elsewhere]);
        let one = link(&own, "I:1", "one");
        assert_eq!(
            said(json!({ "mappings": [one, one] })),
            ["two links share a key", "two links share a slug"]
        );
    }
}
