//! What an agent returned, on the wire (#2536): the `media` file ref and the fields that name it. From
//! packages/protocol/test/media-ref-2536.test.ts and the log's half of
//! packages/core/test/agent-media-2536.test.ts.

use orrery_core::ids::{IdPrefix, new_id};
use orrery_js::json::{from_value, to_value};
use orrery_model::{AGENT_MEDIA_ID, AGENT_UPDATE_SUMMARY_SCHEMA, ORRERY_EVENT_SCHEMA, OrreryEvent};
use orrery_protocol::{FILE_REF_SCHEMA, FileRef};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

#[test]
fn the_media_file_ref_names_a_run_and_the_media_in_it_and_nothing_else() {
    let named = json!({ "kind": "media", "runId": "run_a", "mediaId": "med_a" });
    assert_eq!(FILE_REF_SCHEMA.parse(&named).unwrap(), named);
    let read: FileRef = from_value(named.clone()).unwrap();
    assert!(matches!(&read, FileRef::Media(media) if media.run_id == "run_a" && media.media_id == "med_a"));
    assert_eq!(to_value(&read), named);
    for wrong in [
        json!({ "kind": "media", "mediaId": "med_a" }),
        json!({ "kind": "media", "runId": "", "mediaId": "med_a" }),
        json!({ "kind": "media", "runId": "run_a", "mediaId": "" }),
        json!({ "kind": "media", "runId": "run_a", "mediaId": "med_a", "path": "/etc/passwd" }),
        json!({ "kind": "medium", "runId": "run_a", "mediaId": "med_a" }),
    ] {
        assert!(FILE_REF_SCHEMA.parse(&wrong).is_err(), "{wrong}");
    }
}

fn event(more: &Value) -> Value {
    let mut update = json!({ "kind": "agent_message_chunk", "text": "[image]" });
    update
        .as_object_mut()
        .unwrap()
        .extend(more.as_object().unwrap().clone());
    json!({
        "id": "evt_a",
        "seq": 0,
        "at": "2026-12-24T00:00:00.000Z",
        "runId": "run_a",
        "type": "agent.update",
        "payload": { "stepRunId": "s1", "sessionId": "a1", "update": update },
    })
}

#[test]
fn an_agent_update_carries_what_names_the_media_to_a_client_and_is_read_without_it() {
    let hash = "0".repeat(64);
    let media = json!([{ "id": "med_a", "mediaType": "image/png", "size": 3, "contentHash": hash, "name": "a.png" }]);
    let omitted = json!([{ "reason": "tooLarge", "detail": "A picture was left out." }]);
    for whole in [
        event(&json!({ "media": media, "mediaOmitted": omitted })),
        event(&json!({})),
    ] {
        assert_eq!(ORRERY_EVENT_SCHEMA.parse(&whole).unwrap(), whole);
        assert_eq!(to_value(&from_value::<OrreryEvent>(whole.clone()).unwrap()), whole);
    }
}

#[test]
fn a_log_loads_that_was_written_before_media_existed_and_one_with_a_reason_added_later() {
    let old = json!({ "kind": "tool_call_update", "toolCallId": "t", "result": { "text": "x", "length": 1 } });
    assert_eq!(AGENT_UPDATE_SUMMARY_SCHEMA.parse(&old).unwrap(), old);
    let mut later = old;
    later["mediaOmitted"] = json!([{ "reason": "somethingNew", "detail": "Left out." }]);
    assert_eq!(AGENT_UPDATE_SUMMARY_SCHEMA.parse(&later).unwrap(), later);
}

#[test]
fn media_are_named_by_an_id_made_for_them() {
    assert!(AGENT_MEDIA_ID.test(&new_id(IdPrefix::Media)));
}
