//! What the schemas of the mobile app and of the read projections call, from packages/protocol/src/mobile.ts,
//! devices.ts and read-projections.ts. The two contracts are alike and are kept apart on purpose.

use orrery_js::json::Value;
use orrery_js::uri::Url;
use orrery_schema::Function;
use orrery_schema::fields::{all_differ, field, has, is_true, items, key_count, list, text};

use crate::{MOBILE_ATTENTION_SOURCES, PROJECTION_ATTENTION_SOURCES};

pub(super) static FUNCTIONS: &[Function] = &[
    Function::is(
        "protocol/src/devices.ts#DevicePolicySchema",
        "cde12f84a4e9936c",
        |policy| {
            all_differ(
                items(policy, "launch")
                    .iter()
                    .filter_map(|entry| field(entry, "workflowId")),
            )
        },
    ),
    Function::is(
        "protocol/src/devices.ts#DevicePolicySchema.2",
        "ee7d4e5f5ae31722",
        |policy| text(policy, "mode") == "commands" || !has(policy, "launch"),
    ),
    Function::is(
        "protocol/src/devices.ts#PairingEndpointSchema",
        "4d452ef8dea5a065",
        is_pairing_endpoint,
    ),
    Function::is(
        "protocol/src/mobile.ts#MobileArtifactDataSchema",
        "c3d92d45a4e1b1fb",
        |artifact| (text(artifact, "state") == "available") == has(artifact, "text"),
    ),
    Function::is(
        "protocol/src/mobile.ts#MobileAttentionItemSchema",
        "5aa99556e37e7d11",
        omits_all_evidence,
    ),
    Function::is(
        "protocol/src/mobile.ts#MobileCommandPresentationSchema",
        "ad4c1e2eb540e73a",
        omits_all_evidence,
    ),
    Function::is(
        "protocol/src/mobile.ts#MobileCommandPresentationSchema.2",
        "0cbcee8d1b833733",
        |command| is_true(command, "actionable") != has(command, "blocked"),
    ),
    Function::is(
        "protocol/src/mobile.ts#MobileCommandPresentationSchema.3",
        "290f80a38b8b0f2e",
        |command| {
            let actionable = is_true(command, "actionable");
            actionable == has(command, "nonce") && actionable == has(command, "expiresAt")
        },
    ),
    Function::is(
        "protocol/src/mobile.ts#MobileGenericAttentionItemSchema",
        "2af8f84b220dfd6b",
        |source| !MOBILE_ATTENTION_SOURCES.contains(&source.as_str().unwrap_or_default()),
    ),
    Function::is(
        "protocol/src/mobile.ts#MobileInvalidatedParamsSchema",
        "ee5f2287e698ab83",
        |params| !has(params, "runId") || text(params, "collection") != "session",
    ),
    Function::is(
        "protocol/src/mobile.ts#MobileInvalidatedParamsSchema.2",
        "14826140bd8ac890",
        sequence_has_a_run,
    ),
    Function::is("protocol/src/mobile.ts#MobileRunSchema", "0eb631813e12022c", |run| {
        omits_all(run, "artifacts")
    }),
    Function::is("protocol/src/mobile.ts#MobileRunSchema.2", "087402f23262ad44", |run| {
        omits_all(run, "steps")
    }),
    Function::is("protocol/src/mobile.ts#commandFields", "79b9da3e9968ddcc", |fields| {
        key_count(fields) <= 8
    }),
    Function::is("protocol/src/mobile.ts#commandValue", "70a2e114a9e7cc06", |value| {
        !value
            .as_str()
            .unwrap_or_default()
            .chars()
            .any(|c| c < ' ' || c == '\u{7f}')
    }),
    Function::is(
        "protocol/src/read-projections.ts#ProjectionAttentionItemSchema",
        "5aa99556e37e7d11",
        omits_all_evidence,
    ),
    Function::is(
        "protocol/src/read-projections.ts#ProjectionGenericAttentionItemSchema",
        "2af8f84b220dfd6b",
        |source| !PROJECTION_ATTENTION_SOURCES.contains(&source.as_str().unwrap_or_default()),
    ),
    Function::is(
        "protocol/src/read-projections.ts#ProjectionRunSchema",
        "0eb631813e12022c",
        |run| omits_all(run, "artifacts"),
    ),
    Function::is(
        "protocol/src/read-projections.ts#ProjectionRunSchema.2",
        "087402f23262ad44",
        |run| omits_all(run, "steps"),
    ),
    Function::is_given(
        "protocol/src/read-projections.ts#projectionInvalidation",
        "beced39dcf55dab4",
        |params, given| {
            let collection = field(params, "collection");
            !has(params, "runId") || collection.is_some_and(|name| list(given.value("perRun")).contains(name))
        },
    ),
    Function::is(
        "protocol/src/read-projections.ts#projectionInvalidation.2",
        "14826140bd8ac890",
        sequence_has_a_run,
    ),
];

fn omitted_is_empty(completeness: Option<&Value>, rows: &[Value]) -> bool {
    completeness.is_none_or(|completeness| completeness != "omitted") || rows.is_empty()
}

/// A run's `artifacts` or `steps` against `detailCompleteness`.
fn omits_all(run: &Value, key: &str) -> bool {
    omitted_is_empty(run.pointer(&format!("/detailCompleteness/{key}")), items(run, key))
}

fn omits_all_evidence(item: &Value) -> bool {
    let evidence = field(item, "evidence").unwrap_or(&Value::Null);
    omitted_is_empty(field(evidence, "completeness"), items(evidence, "artifactIds"))
}

fn sequence_has_a_run(params: &Value) -> bool {
    !has(params, "seq") || has(params, "runId")
}

/// An origin alone, over https unless it is this machine.
fn is_pairing_endpoint(value: &Value) -> bool {
    let value = value.as_str().unwrap_or_default();
    let Ok(url) = Url::parse(value) else { return false };
    let is_loopback = || matches!(url.host_str(), Some("127.0.0.1" | "localhost" | "[::1]"));
    url.origin().ascii_serialization() == value
        && (url.scheme() == "https" || (url.scheme() == "http" && is_loopback()))
}
