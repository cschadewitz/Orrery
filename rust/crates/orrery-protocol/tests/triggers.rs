//! Feedback triggers on the wire (#1852, protocol 2.79): the read views and `triggers.changed`, as
//! packages/protocol/test/triggers-1852.test.ts has them. `triggerAttention` and `parseNotification`
//! are a client's: a daemon calls neither, so what they say has no part here but the schema a
//! notification's params are read with.

use orrery_protocol::generated::subscriptions::{
    NOTIFICATION_METHODS, TRIGGERS_CHANGED, TRIGGERS_CHANGED_PARAMS_SCHEMA, TriggersChangedParams,
};
use orrery_protocol::generated::triggers::{
    TRIGGER_EFFECT_VIEW_SCHEMA, TRIGGER_LANES_MAX, TRIGGER_SUMMARY_VIEW_SCHEMA, TRIGGERS_GET_PARAMS_SCHEMA,
    TRIGGERS_LIST_LIMIT_MAX, TRIGGERS_LIST_PARAMS_SCHEMA, TRIGGERS_SET_ENABLED_PARAMS_SCHEMA, TriggerEffectView,
    TriggerSummaryView, TriggersGetParams,
};
use orrery_protocol::version::PROTOCOL_VERSION;
use orrery_schema::{Parse, Schema};
use pretty_assertions::assert_eq;
use serde::Serialize;
use serde_json::{Value, json};

fn summary() -> Value {
    json!({
        "bindingId": "fb_1",
        "revision": 1,
        "provider": "github",
        "repositoryId": 7001,
        "repositoryName": "acme/widgets",
        "state": "enabled",
        "workflowId": "address-feedback",
        "agentId": "codex",
        "reviewers": [{ "id": 5001, "login": "reviewer-one" }],
        "omittedReviewers": 0,
        "source": { "state": "unknown", "dropped": 0, "saturatedPrs": 0 },
        "events": { "baseline": 0, "accepted": 0, "suppressed": 0, "superseded": 0, "tombstoned": 0 },
        "lanes": { "idle": 2, "held": 1 },
    })
}

/// `base` with these fields set.
fn with(mut base: Value, fields: Value) -> Value {
    let Value::Object(fields) = fields else {
        panic!("fields")
    };
    base.as_object_mut().unwrap().extend(fields);
    base
}

/// Read as `T` and written again.
fn through<T: Parse + Serialize>(value: &Value) -> Value {
    serde_json::to_value(T::parse(value).unwrap()).unwrap()
}

fn refused(schema: &Schema, values: impl IntoIterator<Item = Value>) {
    for value in values {
        assert!(!schema.accepts(&value), "{value}");
    }
}

#[test]
fn is_2_79() {
    const { assert!(PROTOCOL_VERSION.minor >= 79) };
    assert!(NOTIFICATION_METHODS.contains(&TRIGGERS_CHANGED));
}

/// No prose can ride along.
#[test]
fn a_summary_is_read_and_a_field_it_does_not_name_is_refused() {
    assert_eq!(through::<TriggerSummaryView>(&summary()), summary());
    let unknown = [json!({ "body": "please rename" }), json!({ "lanes": { "stale": 1 } })];
    refused(
        &TRIGGER_SUMMARY_VIEW_SCHEMA,
        unknown.map(|fields| with(summary(), fields)),
    );
}

/// The codes grow.
#[test]
fn a_reason_code_not_heard_of_is_taken() {
    let suspended = with(summary(), json!({ "state": "suspended", "reason": "some-later-code" }));
    assert_eq!(through::<TriggerSummaryView>(&suspended), suspended);
    let effect = json!({
        "effectId": "e1",
        "kind": "comment",
        "runId": "r1",
        "createdAt": "2026-12-10T12:00:00Z",
        "outcome": { "outcome": "uncertain", "reason": "effect-uncertain", "at": "2026-12-10T12:00:00Z" },
    });
    assert_eq!(through::<TriggerEffectView>(&effect), effect);
    let later = json!({ "outcome": "uncertain", "reason": "a-later-code", "at": "2026-12-10T12:00:00Z" });
    assert!(TRIGGER_EFFECT_VIEW_SCHEMA.accepts(&with(effect, json!({ "outcome": later }))));
}

#[test]
fn a_binding_is_named_by_id_strictly() {
    let named = [json!({ "bindingId": "" }), json!({ "bindingId": "fb_1", "extra": 1 })];
    refused(&TRIGGERS_GET_PARAMS_SCHEMA, named);
}

#[test]
fn every_page_a_caller_may_ask_for_is_bounded() {
    let list = &TRIGGERS_LIST_PARAMS_SCHEMA;
    assert!(list.accepts(&json!({ "limit": TRIGGERS_LIST_LIMIT_MAX })));
    refused(
        list,
        [json!({ "limit": TRIGGERS_LIST_LIMIT_MAX + 1 }), json!({ "cursor": "" })],
    );
    refused(
        &TRIGGERS_GET_PARAMS_SCHEMA,
        [
            json!({ "bindingId": "fb_1", "laneLimit": TRIGGER_LANES_MAX + 1 }),
            json!({ "bindingId": "fb_1", "laneCursor": 0 }),
            json!({ "bindingId": "fb_1", "laneStates": [] }),
            json!({ "bindingId": "fb_1", "laneStates": ["stale"] }),
        ],
    );
    let page = json!({ "bindingId": "fb_1", "laneStates": ["held", "uncertain"], "laneCursor": 42 });
    assert_eq!(through::<TriggersGetParams>(&page), page);
}

#[test]
fn a_summary_without_its_omitted_count_does_not_parse() {
    let mut older = summary();
    older.as_object_mut().unwrap().remove("omittedReviewers");
    refused(&TRIGGER_SUMMARY_VIEW_SCHEMA, [older]);
}

#[test]
fn a_change_is_ids_only_and_of_a_known_kind() {
    let params = json!({
        "subscriptionId": "s1", "bindingId": "fb_1", "kind": "lane", "prNumber": 42, "at": "2026-12-10T12:00:00Z",
    });
    assert_eq!(through::<TriggersChangedParams>(&params), params);
    refused(
        &TRIGGERS_CHANGED_PARAMS_SCHEMA,
        [with(params, json!({ "kind": "other" }))],
    );
}

#[test]
fn a_cancel_comes_only_with_a_pause() {
    let schema = &TRIGGERS_SET_ENABLED_PARAMS_SCHEMA;
    let at = || json!({ "bindingId": "fb_1", "revision": 3 });
    assert!(schema.accepts(&with(at(), json!({ "enabled": false, "cancel": true }))));
    refused(
        schema,
        [
            with(at(), json!({ "enabled": true, "cancel": true })),
            json!({ "bindingId": "fb_1" }),
            // The revision the caller read is required: a change never applies to a binding it did
            // not see.
            json!({ "bindingId": "fb_1", "enabled": false }),
            with(at(), json!({ "revision": 0, "enabled": false })),
        ],
    );
}
