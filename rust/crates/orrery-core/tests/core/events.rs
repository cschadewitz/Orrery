//! packages/core/test/events.test.ts: the event payloads #220 changed, and the promise that a log
//! written before it still reads.

use orrery_core::events::{public_actors, public_event, reduce_run, tool_body_truncated, tool_call_body};
use orrery_js::json;
use orrery_model::run::to_gate_option;
use orrery_model::{OrreryEvent, OrreryEventPayload, RunState, TOOL_BODY_MAX_CHARS, ToolCallBody};
use orrery_schema::{Parse as _, ZodError};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

use crate::support::{Log, created};

/// An event as it is read from a log, through its schema.
fn parse(kind: &str, payload: Value, seq: usize) -> Result<OrreryEvent, ZodError> {
    OrreryEvent::parse(&json!({
        "id": format!("evt_{seq}"),
        "seq": seq,
        "runId": "run_1",
        "at": "2026-01-01T00:00:00.000Z",
        "type": kind,
        "payload": payload,
    }))
}

fn body(text: &str, length: i64) -> ToolCallBody {
    ToolCallBody {
        text: text.to_owned(),
        length,
    }
}

mod tool_call_bodies {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn stores_a_short_body_whole_and_says_it_was_not_cut() {
        let stored = tool_call_body(Some(&json!({ "path": "README.md" }))).unwrap();
        assert_eq!(stored, body("{\"path\":\"README.md\"}", 20));
        assert!(!tool_body_truncated(&stored));
    }

    #[test]
    fn passes_a_string_through_rather_than_json_quoting_it() {
        assert_eq!(tool_call_body(Some(&json!("ok"))), Some(body("ok", 2)));
    }

    #[test]
    fn keeps_a_body_exactly_at_the_cap_whole() {
        assert_eq!(TOOL_BODY_MAX_CHARS, 2000);
        let stored = tool_call_body(Some(&json!("x".repeat(2000)))).unwrap();
        assert_eq!((stored.text.len(), stored.length), (2000, 2000));
        assert!(!tool_body_truncated(&stored));
    }

    #[test]
    fn cuts_one_character_over_the_cap_and_records_the_length_it_had() {
        let stored = tool_call_body(Some(&json!("x".repeat(2001)))).unwrap();
        assert_eq!((stored.text.len(), stored.length), (2000, 2001));
        assert!(tool_body_truncated(&stored));
    }

    /// The case the cap exists for: a `read` tool call over a large file.
    #[test]
    fn records_the_whole_length_of_a_file_sized_body_not_the_capped_one() {
        let stored = tool_call_body(Some(&json!("f".repeat(48_000)))).unwrap();
        assert_eq!((stored.text.len(), stored.length), (2000, 48_000));
    }

    #[test]
    fn counts_and_cuts_as_javascript_does() {
        // An emoji is two characters to JavaScript, and a cut may fall between them.
        let stored = tool_call_body(Some(&json!(format!("{}🙂🙂", "x".repeat(1999))))).unwrap();
        assert_eq!(stored.length, 2003);
        assert_eq!(orrery_js::string::len(&stored.text), 2000);
        assert!(tool_body_truncated(&stored));
        assert!(json::stringify(&stored).contains("x\\ud83d\""));
    }

    #[test]
    fn has_nothing_to_store_for_an_absent_or_empty_body() {
        assert_eq!(tool_call_body(None), None);
        assert_eq!(tool_call_body(Some(&Value::Null)), None);
        assert_eq!(tool_call_body(Some(&json!(""))), None);
    }

    #[test]
    fn survives_a_round_trip_through_the_event() {
        let update = json!({
            "kind": "tool_call",
            "toolCallId": "tc_1",
            "title": "Read README.md",
            "args": tool_call_body(Some(&json!({ "path": "README.md" }))),
            "result": tool_call_body(Some(&json!("r".repeat(5_000)))),
        });
        let payload = json!({ "stepRunId": "s_1", "sessionId": "sess_1", "update": update });
        let event = parse("agent.update", payload, 0).unwrap();
        let OrreryEventPayload::AgentUpdate(payload) = &event.payload else {
            panic!("wrong type")
        };
        assert_eq!(payload.update.args, Some(body("{\"path\":\"README.md\"}", 20)));
        assert_eq!(payload.update.result.as_ref().unwrap().text.len(), 2000);
        assert_eq!(payload.update.result.as_ref().unwrap().length, 5_000);
        assert_eq!(json::to_value(&event)["payload"]["update"], update);
    }
}

mod gate_options {
    use pretty_assertions::assert_eq;

    use super::*;

    fn requested(options: Value) -> Result<OrreryEvent, ZodError> {
        let payload = json!({
            "stepRunId": "s_1",
            "requestId": "hi_1",
            "kind": "decision",
            "question": "Ship the rollout?",
            "options": options,
            "context": {},
        });
        parse("human.requested", payload, 0)
    }

    #[test]
    fn reads_a_bare_string_as_an_option_that_is_its_own_id_and_its_own_label() {
        assert_eq!(
            json::to_value(&to_gate_option("ship")),
            json!({ "id": "ship", "label": "ship" })
        );
    }

    #[test]
    fn leaves_an_option_that_is_already_one_alone() {
        let options = json!([
            { "id": "hold", "label": "Hold the rollout", "consequence": "Nothing ships today.", "destructive": false },
        ]);
        let event = requested(options.clone()).unwrap();
        assert_eq!(json::to_value(&event)["payload"]["options"], options);
    }

    #[test]
    fn carries_a_consequence_clause_and_the_destructive_flag_through_the_event_schema() {
        let event = requested(json!([
            { "id": "ship", "label": "Ship it", "consequence": "Goes to every user in production." },
            { "id": "revert", "label": "Revert", "consequence": "Drops the release branch.", "destructive": true },
        ]))
        .unwrap();
        let OrreryEventPayload::HumanRequested(payload) = &event.payload else {
            panic!("wrong type")
        };
        let options = &payload.options;
        assert_eq!(
            options[0].consequence.as_deref(),
            Some("Goes to every user in production.")
        );
        assert_eq!(options[1].destructive, Some(true));
        assert_eq!(options[0].destructive, None);
    }

    #[test]
    fn refuses_an_option_with_no_id_because_the_answer_would_have_nothing_to_be() {
        assert!(requested(json!([{ "id": "", "label": "Ship it" }])).is_err());
    }
}

mod an_event_log_written_before_v0_4_0 {
    use pretty_assertions::assert_eq;

    use super::*;

    /// Exactly the lines a pre-#220 Orrery wrote: bare string options, a summary with no bodies.
    fn old_log() -> Vec<OrreryEvent> {
        let update = json!({
            "kind": "tool_call",
            "toolCallId": "tc_1",
            "title": "Read README.md",
            "status": "completed",
        });
        let requested = json!({
            "stepRunId": "s_gate",
            "requestId": "hi_1",
            "kind": "decision",
            "question": "Ship it?",
            "options": ["ship", "hold"],
            "context": {},
        });
        [
            ("run.created", created(json!({}), json!({}))),
            ("run.started", json!({})),
            (
                "step.scheduled",
                json!({ "stepRunId": "s_gate", "nodeId": "gate", "nodeType": "gate", "attempt": 1 }),
            ),
            ("step.started", json!({ "stepRunId": "s_gate", "inputArtifactIds": [] })),
            (
                "agent.update",
                json!({ "stepRunId": "s_gate", "sessionId": "sess_1", "update": update }),
            ),
            ("human.requested", requested),
            (
                "step.waiting",
                json!({ "stepRunId": "s_gate", "on": "human-input", "detail": "hi_1" }),
            ),
            ("run.paused", json!({ "reason": "human input" })),
            (
                "human.answered",
                json!({ "stepRunId": "s_gate", "requestId": "hi_1", "answer": "ship" }),
            ),
        ]
        .into_iter()
        .enumerate()
        .map(|(seq, (kind, payload))| parse(kind, payload, seq).unwrap())
        .collect()
    }

    fn replay() -> RunState {
        reduce_run(&old_log()).unwrap()
    }

    #[test]
    fn replays_a_bare_string_option_as_an_option_that_is_its_own_id_and_label() {
        assert_eq!(
            json::to_value(&replay().human_inputs["hi_1"].options),
            json!([{ "id": "ship", "label": "ship" }, { "id": "hold", "label": "hold" }])
        );
    }

    #[test]
    fn keeps_the_answer_already_recorded_against_it_matching_an_options_id() {
        let request = &replay().human_inputs["hi_1"];
        assert_eq!(request.answer.as_deref(), Some("ship"));
        // The whole point of keying the answer on the id: an answer written years ago still resolves.
        assert!(
            request
                .options
                .iter()
                .any(|option| Some(&option.id) == request.answer.as_ref())
        );
    }

    #[test]
    fn replays_a_tool_call_that_has_no_body_as_a_tool_call_with_nothing_to_expand() {
        let OrreryEventPayload::AgentUpdate(payload) = &old_log()[4].payload else {
            panic!("wrong type")
        };
        assert_eq!(payload.update.title.as_deref(), Some("Read README.md"));
        assert_eq!(payload.update.args, None);
        assert_eq!(payload.update.result, None);
    }

    #[test]
    fn replays_the_run_itself_unchanged() {
        let state = replay();
        assert_eq!(state.run.status.as_str(), "paused");
        assert_eq!(state.steps["s_gate"].waiting_on.as_deref(), Some("human-input"));
        assert!(state.steps["s_gate"].parked);
        assert_eq!(state.last_seq, 8);
    }
}

/// `agent.permission`'s rule record (#702).
#[test]
fn keeps_the_basis_and_rule_provenance_and_drops_a_sidecar_revision_a_writer_sends() {
    let rule = json!({ "basis": "rule", "layer": "sidecar", "index": 2, "file": 0 });
    let mut sent = rule.clone();
    sent["revision"] = "ab".repeat(32).into();
    let payload = json!({
        "stepRunId": "s",
        "sessionId": "x",
        "title": "Write a.ts",
        "decision": "deny",
        "rule": sent,
    });
    let event = json::to_value(&parse("agent.permission", payload, 0).unwrap());
    assert_eq!(event["payload"]["rule"], rule);
    assert!(!json::stringify(&event).contains("abab"));
}

/// `publicActors` and `publicEvent` (#365), which the TypeScript tests through the store.
mod public_forms {
    use std::borrow::Cow;

    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn a_payload_with_nothing_to_scrub_comes_back_as_it_is() {
        for payload in [
            json!({}),
            json!(null),
            json!("text"),
            json!([1]),
            json!({ "actor": { "principalId": "a" }, "x": 1 }),
            json!({ "actor": { "credentialId": "c" } }),
            json!({ "actor": "a", "decision": { "actor": 1 } }),
        ] {
            assert!(matches!(public_actors(&payload), Cow::Borrowed(_)), "{payload}");
        }
    }

    #[test]
    fn an_actor_keeps_its_principal_and_its_route() {
        let via = json!({ "hook": "workflow/a", "delivery": "hd_01ARZ3NDEKTSV4RRFFQ69G5FAV" });
        let payload = json!({
            "reason": "stop",
            "actor": { "principalId": "a", "credentialId": "c", "via": via },
            "decision": { "answer": "yes", "actor": { "principalId": "b", "credentialId": "d" } },
            "last": 1,
        });
        assert_eq!(
            json::stringify(&*public_actors(&payload)),
            json::stringify(&json!({
                "reason": "stop",
                "actor": { "principalId": "a", "via": via },
                "decision": { "answer": "yes", "actor": { "principalId": "b" } },
                "last": 1,
            }))
        );
    }

    #[test]
    fn an_event_loses_every_credential_id() {
        let log = Log::default();
        let actor = json!({ "principalId": "a", "credentialId": "c" });
        let decision = json!({ "requestId": "r", "stepRunId": "s", "answer": "yes", "actor": actor });
        for (kind, payload) in [
            ("run.cancelled", json!({ "actor": actor })),
            (
                "human.answered",
                json!({ "actor": actor, "stepRunId": "s", "requestId": "r", "answer": "y" }),
            ),
            (
                "continuation.recorded",
                json!({ "continuationId": "c1", "state": "accepted", "decision": decision }),
            ),
            (
                "revision.recorded",
                json!({ "destinationId": "d1", "decision": decision }),
            ),
        ] {
            let event = log.ev(kind, payload.clone());
            let public = public_event(&event);
            assert!(matches!(public, Cow::Owned(_)), "{kind}");
            assert_eq!(
                json::to_value(&*public)["payload"],
                *public_actors(&json::to_value(&event)["payload"]),
                "{kind}"
            );
            assert!(!json::stringify(&*public).contains("credentialId"));
        }
        let started = log.ev("run.started", json!({}));
        assert!(matches!(public_event(&started), Cow::Borrowed(_)));
    }
}
