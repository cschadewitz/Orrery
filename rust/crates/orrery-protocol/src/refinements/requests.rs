//! What the schemas of the daemon's requests call: their parameters mostly, from the other files of
//! packages/protocol/src.

use orrery_js::json::{Map, Value};
use orrery_js::{date, string};
use orrery_schema::fields::{all_differ, field, has, is_true, list, text};
use orrery_schema::{Function, RefineCtx};

use crate::PEERS_STEER_MAX_BYTES;
use crate::admission_retry::is_retry_key;
use crate::agent_ui::{ui_addresses_once, ui_save_addresses_a_view, ui_save_names_a_revision_or_none};
use crate::agent_ui_limits::{UiTextProblem, ui_text_problem};
use crate::handshake::{fallback_is_previous_major, has_no_parent_segment, known_capabilities};
use crate::inputs::unique_run_ids;
use crate::legacy_wire::reading_legacy_version;
use crate::live_sessions::live_steer_fits;
use crate::maintenance::{is_idle_proof, is_quiescent_drain};
use crate::request_submission::submit_result;
use crate::revision_input::{are_revision_values, is_revision_key, is_revision_request, is_revision_text};
use crate::subscriptions::since_has_a_run;

pub(super) static FUNCTIONS: &[Function] = &[
    Function::is(
        "protocol/src/admission-retry.ts#RetryKeySchema",
        "de3725f69ffc2d18",
        is_retry_key,
    ),
    Function::is(
        "protocol/src/agent-ui-catalog.ts#oneOrMore",
        "7267f119cfc63209",
        |values| all_differ(list(values)),
    ),
    Function::issues(
        "protocol/src/agent-ui-limits.ts#uiText",
        "bec04bc8f0bbe937",
        check_ui_text,
    ),
    Function::is(
        "protocol/src/agent-ui.ts#UiProposeViewParamsSchema",
        "c007e8d059495205",
        ui_save_addresses_a_view,
    ),
    Function::is(
        "protocol/src/agent-ui.ts#UiProposeViewParamsSchema.2",
        "b2d8b4b621907092",
        ui_save_names_a_revision_or_none,
    ),
    Function::is(
        "protocol/src/agent-ui.ts#UiProposeViewParamsSchema.3",
        "d2f328350367da6a",
        ui_addresses_once,
    ),
    Function::is(
        "protocol/src/agent-ui.ts#UiViewsSaveParamsSchema",
        "c007e8d059495205",
        ui_save_addresses_a_view,
    ),
    Function::is(
        "protocol/src/agent-ui.ts#UiViewsSaveParamsSchema.2",
        "b2d8b4b621907092",
        ui_save_names_a_revision_or_none,
    ),
    Function::is(
        "protocol/src/agent-ui.ts#UiViewsSaveParamsSchema.3",
        "d2f328350367da6a",
        ui_addresses_once,
    ),
    Function::is(
        "protocol/src/artifacts.ts#ArtifactsGetParamsSchema",
        "0ae60ed24b79db0b",
        |params| has(params, "artifactId") != (has(params, "runId") && has(params, "name")),
    ),
    Function::is(
        "protocol/src/config.ts#ConfigEditIntentSchema",
        "ff96d4f235528110",
        |edit| has(edit, "value"),
    ),
    Function::is(
        "protocol/src/config.ts#ConfigEditIntentSchema.2",
        "ff96d4f235528110",
        |edit| has(edit, "value"),
    ),
    Function::is(
        "protocol/src/config.ts#ConfigEditPathSchema",
        "3f986f2d9ce04443",
        |path| {
            let refused = |key: &Value| matches!(key.as_str(), Some("__proto__" | "prototype" | "constructor"));
            !list(path).iter().any(refused)
        },
    ),
    Function::is(
        "protocol/src/config.ts#ConfigSetParamsSchema",
        "add7d548f65855df",
        |params| !has(params, "edits") || text(params, "document") == "config",
    ),
    Function::is(
        "protocol/src/config.ts#ConfigSetParamsSchema.2",
        "abd4f4c03bf8f3b0",
        |params| ["text", "patch", "edits"].iter().filter(|key| has(params, key)).count() == 1,
    ),
    Function::is(
        "protocol/src/handshake.ts#HelloParamsSchema",
        "a2bb1f536a203d60",
        fallback_is_previous_major,
    ),
    Function::transform(
        "protocol/src/handshake.ts#ReadCapabilitiesSchema",
        "073ecbe471a5d6c7",
        |names, _| known_capabilities(names),
    ),
    Function::is(
        "protocol/src/handshake.ts#ServerPathSchema",
        "9d324d5722d8607f",
        has_no_parent_segment,
    ),
    Function::is(
        "protocol/src/hooks.ts#HooksTestParamsSchema",
        "d881d94847c5324d",
        |params| has(params, "fixture") != has(params, "recorded"),
    ),
    Function::is(
        "protocol/src/inputs.ts#InputsListParamsSchema",
        "d2f328350367da6a",
        unique_run_ids,
    ),
    Function::transform(
        "protocol/src/legacy-wire.ts#readingLegacyVersion",
        "3cba6a53d55edca8",
        |raw, _| reading_legacy_version(raw),
    ),
    Function::is(
        "protocol/src/live-sessions.ts#LiveSessionControlSchema",
        "124541a4bccc5a62",
        live_steer_fits,
    ),
    Function::is(
        "protocol/src/maintenance.ts#RuntimeDrainResultSchema",
        "e7cc2b1830a197e8",
        is_quiescent_drain,
    ),
    Function::is(
        "protocol/src/maintenance.ts#RuntimeMaintenanceResultSchema",
        "33e4c58fb6bf5701",
        is_idle_proof,
    ),
    Function::is(
        "protocol/src/peers.ts#PeersSteerParamsSchema",
        "5637775f9adaab64",
        |text| string::byte_len(text.as_str().unwrap_or_default()) as i64 <= PEERS_STEER_MAX_BYTES,
    ),
    Function::is(
        "protocol/src/plan.ts#JournalListParamsSchema",
        "fe22aa5a9cd5d5ca",
        has_one_end,
    ),
    Function::is(
        "protocol/src/remotes.ts#RemotesEnrollParamsSchema",
        "d7fa145e6b276ea5",
        |params| !(has(params, "expiresAt") && is_delegation(params)),
    ),
    Function::is(
        "protocol/src/remotes.ts#RemotesEnrollParamsSchema.2",
        "58830a0da66aeb55",
        |params| !(has(params, "credential") && !is_delegation(params)),
    ),
    Function::is(
        "protocol/src/remotes.ts#RemotesEnrollParamsSchema.3",
        "c83e9fd6e6ceb7d5",
        |params| !(has(params, "credential") && is_true(params, "rotate")),
    ),
    Function::transform(
        "protocol/src/request-submission.ts#RequestsSubmitResultSchema",
        "b56b1a2529e85e59",
        |receipt, _| submit_result(receipt),
    ),
    Function::is(
        "protocol/src/request-submission.ts#RequestsSubmitResultSchema.2",
        "0db46480ff8d09a0",
        Value::is_string,
    ),
    Function::is(
        "protocol/src/revision-input.ts#InputsReplaceRevisionParamsSchema",
        "41e3e52acb016368",
        is_revision_request,
    ),
    Function::is(
        "protocol/src/revision-input.ts#InputsReviseParamsSchema",
        "41e3e52acb016368",
        is_revision_request,
    ),
    Function::is(
        "protocol/src/revision-input.ts#RevisionPayloadSchema",
        "a2d97d183e1fad68",
        is_revision_text,
    ),
    Function::is(
        "protocol/src/revision-input.ts#RevisionPayloadSchema.2",
        "109af36ee5925fc1",
        are_revision_values,
    ),
    Function::is(
        "protocol/src/revision-input.ts#retry",
        "f3a1742c9b396885",
        is_revision_key,
    ),
    Function::is(
        "protocol/src/runs.ts#RunsEventsParamsSchema",
        "fe22aa5a9cd5d5ca",
        has_one_end,
    ),
    Function::is(
        "protocol/src/runs.ts#RunsListParamsSchema",
        "523cdd9c440cdbc3",
        |cursor| {
            // `parseRunsListCursor`: a time, a bar and an id.
            let parts = cursor.as_str().unwrap_or_default().split_once('|');
            parts.is_some_and(|(at, id)| !id.is_empty() && date::parse(at).is_some())
        },
    ),
    Function::transform(
        "protocol/src/search.ts#SearchParamsSchema",
        "bdfc379804fd596c",
        |query, _| string::trim(query.as_str().unwrap_or_default()).into(),
    ),
    Function::is(
        "protocol/src/subscriptions.ts#InputInvalidatedParamsSchema",
        "b61a1678b36b3c00",
        |params| field(params, "runId") == params.pointer("/target/runId"),
    ),
    Function::is(
        "protocol/src/subscriptions.ts#SubscribeParamsSchema",
        "b0964336a464948a",
        since_has_a_run,
    ),
    Function::is(
        "protocol/src/templates.ts#TemplateRenameParamsSchema",
        "ce1b9456a2bd64c5",
        is_reviewed,
    ),
    Function::is(
        "protocol/src/triggers.ts#TriggersSetEnabledParamsSchema",
        "4e69b9bc7fc2110a",
        |params| !(is_true(params, "enabled") && is_true(params, "cancel")),
    ),
    Function::is(
        "protocol/src/workflow-drafts.ts#NodeBodySchema",
        "f4413047e37f669c",
        |node| field(node, "type").is_some_and(Value::is_string),
    ),
    Function::is(
        "protocol/src/workflow-drafts.ts#WorkflowDeleteParamsSchema",
        "5fab1e13af7b66a4",
        |params| is_true(params, "validateOnly") || has(params, "expectedSourceRevision"),
    ),
    Function::is(
        "protocol/src/workflow-drafts.ts#WorkflowRenameParamsSchema",
        "ce1b9456a2bd64c5",
        is_reviewed,
    ),
];

fn check_ui_text(text: &Value, ctx: &mut RefineCtx) {
    let multiline = is_true(ctx.given().value("options"), "multiline");
    let Some(problem) = ui_text_problem(text.as_str().unwrap_or_default(), multiline) else {
        return;
    };
    let code = match problem {
        UiTextProblem::ForbiddenCharacter => "forbidden-character",
        UiTextProblem::NotNfc => "not-nfc",
        UiTextProblem::Untrimmed => "untrimmed",
        UiTextProblem::TooManyLines => "too-many-lines",
    };
    let params = Map::from_iter([("uiCode".to_owned(), code.into())]);
    ctx.add_message_with_params(problem.message(), params.into());
}

/// A page is asked for from one end.
fn has_one_end(params: &Value) -> bool {
    !has(params, "after") || !has(params, "before")
}

fn is_delegation(params: &Value) -> bool {
    field(params, "purpose").is_none_or(|purpose| purpose == "delegation")
}

fn is_reviewed(params: &Value) -> bool {
    is_true(params, "validateOnly") || has(params, "reviewToken")
}
