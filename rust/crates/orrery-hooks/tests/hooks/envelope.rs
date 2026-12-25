//! `hooks-envelope-1936.test.ts`: the hook envelope builder (#1936; docs/hooks.md): golden envelopes
//! for every event, redaction with the run's own secrets, size bounds that leave values out whole and
//! say so, canonical bytes, and nothing outside the contract.

use std::collections::BTreeSet;

use orrery_base::{ErrorCode, Json, OrreryError, Result, json};
use orrery_hooks::hooks::{
    HookEnvelopeContext, HookEnvelopeDelivery, HookEnvelopeHook, HookEnvelopeRedaction, HookEnvelopeResult,
    HookEnvelopeScope, build_hook_envelope, hook_envelope_bound,
};
use orrery_hooks::lifecycle::{
    LifecycleEvent, RawLifecycleEvent, RunLifecycleFold, check_lifecycle_event, map_run_event,
};
use orrery_js::json::{from_value, parse_slice};
use orrery_js::string::slice;
use orrery_model::hooks::{HOOK_EVENTS, HOOK_LIMITS, check_deliverable_hook_bytes};
use orrery_model::{
    HOOK_ENVELOPE_SCHEMAS, HookEventName as Event, HookPayloadMode as Mode, ORRERY_EVENT_SCHEMA, OrreryEvent,
};
use orrery_schema::{Kind, Schema};
use orrery_store::redact_execution_value;
use orrery_sys::crypto::sha256_hex;

use crate::fixtures::{RUN, STEP, at, full_run_log, run_log};
use crate::support::{golden_envelope, json_bytes, length, sha};

const ROOT: &str = "/home/dev/project";
/// A sensitive launch input, and a value a session of the run resolved.
const INPUT_SECRET: &str = "pw-7Hq2LmZx9";
const SESSION_SECRET: &str = "ghp_R4nd0mT0k3nV4lu3";
const SECRETS: [&str; 2] = [INPUT_SECRET, SESSION_SECRET];
/// A harmless synthetic canary, also known to the run's redaction, for the mapped records.
const CANARY: &str = "orrery-canary-0c4f2a91";
const MODES: [Mode; 2] = [Mode::Summary, Mode::Full];

/// The redaction of a run that knows `secrets`, as `RunContext.redactSecrets` makes it.
fn redaction(secrets: &[&str]) -> HookEnvelopeRedaction {
    let secrets: Vec<Json> = secrets.iter().map(|secret| json!(secret)).collect();
    HookEnvelopeRedaction::new(move |value| redact_execution_value(&value, &secrets, false))
}

fn run_secrets() -> HookEnvelopeRedaction {
    redaction(&[INPUT_SECRET, SESSION_SECRET, CANARY])
}

fn text(value: &Json) -> String {
    value.as_str().unwrap().to_owned()
}

/// The lifecycle event a fixture's envelope was built from, with `payload`.
pub fn lifecycle(source: &Json, payload: Json) -> LifecycleEvent {
    LifecycleEvent {
        name: Event::parse(source["event"].as_str().unwrap()).unwrap(),
        at: text(&source["at"]),
        run_id: source["run"]["id"].as_str().map(str::to_owned),
        step_run_id: source["step"]["id"].as_str().map(str::to_owned),
        payload: payload.as_object().unwrap().clone(),
    }
}

/// `source`'s payload with `changes` over it.
fn with(source: &Json, changes: Json) -> Json {
    let mut payload = source["payload"].clone();
    for (key, value) in changes.as_object().unwrap() {
        payload[key] = value.clone();
    }
    payload
}

pub fn context_of(source: &Json) -> HookEnvelopeContext {
    HookEnvelopeContext {
        hook: HookEnvelopeHook {
            id: text(&source["hookId"]),
            payload: None,
        },
        delivery: HookEnvelopeDelivery {
            id: text(&source["deliveryId"]),
            redelivery: source["redelivery"].as_bool().unwrap(),
        },
        daemon: from_value(source["daemon"].clone()).unwrap(),
        workspace_root: ROOT.to_owned(),
        remote_paths: false,
        run: source.get("run").map(|run| HookEnvelopeScope {
            run: from_value(run.clone()).unwrap(),
            step: source.get("step").map(|step| from_value(step.clone()).unwrap()),
            secrets: run_secrets(),
        }),
    }
}

fn in_mode(source: &Json, mode: impl Into<Option<Mode>>) -> HookEnvelopeContext {
    let mut context = context_of(source);
    context.hook.payload = mode.into();
    context
}

struct Built {
    envelope: Json,
    bytes: Vec<u8>,
    text: String,
    parsed: Json,
}

fn built(result: Result<HookEnvelopeResult>) -> Built {
    match result.unwrap() {
        HookEnvelopeResult::Built(built) => Built {
            text: String::from_utf8(built.bytes.clone()).unwrap(),
            parsed: parse_slice(&built.bytes).unwrap(),
            envelope: built.envelope,
            bytes: built.bytes,
        },
        HookEnvelopeResult::TooLarge { bytes, .. } => panic!("expected an envelope, got too-large at {bytes} bytes"),
    }
}

fn refused(result: Result<HookEnvelopeResult>) -> OrreryError {
    match result {
        Ok(_) => panic!("expected no envelope"),
        Err(error) => error,
    }
}

/// Canonical JSON, written independently of the builder's: sorted keys, no whitespace.
fn canonical(value: &Json) -> String {
    match value {
        Json::Array(items) => format!("[{}]", items.iter().map(canonical).collect::<Vec<_>>().join(",")),
        Json::Object(members) => {
            let mut keys: Vec<&String> = members.keys().collect();
            keys.sort();
            let members = keys
                .iter()
                .map(|key| format!("{}:{}", json!(key), canonical(&members[*key])));
            format!("{{{}}}", members.collect::<Vec<_>>().join(","))
        }
        other => other.to_string(),
    }
}

/// The fixture's payload with its paths as a producer would hand them over: absolute.
fn absolute_paths(source: &Json) -> Json {
    let mut payload = source["payload"].clone();
    if let Some(paths) = payload.get_mut("paths").and_then(Json::as_array_mut) {
        for path in paths {
            *path = match path.as_str().unwrap() {
                "<outside>" => json!("/etc/hosts"),
                inside => json!(format!("{ROOT}/{inside}")),
            };
        }
    }
    payload
}

/// The member of an event's payload that is content (`HOOK_CONTENT_SCHEMA`).
pub fn content_key(event: Event) -> Option<&'static str> {
    match event {
        Event::PromptPre => Some("prompt"),
        Event::ToolPost => Some("output"),
        Event::MemoryAdmitting => Some("text"),
        _ => None,
    }
}

/// Harmless content text, as a producer that has the content hands it over.
const CONTENT_TEXT: &str = "Run the migration, then report the row counts.";

/// An artifact store's digest, as `artifact.recorded`'s lifecycle event carries it and no envelope does.
fn store_digest() -> String {
    format!("sha256:{}", "5d".repeat(32))
}

/// A fixture's payload as its producer hands it over: absolute paths, content with its text, and an
/// artifact's store digest. The fixtures' own content lengths and digests are illustrative: the
/// builder computes them from the text, so the producer's are made up here to show they are not what
/// it sends. The store digest is never sent, so the fixture has none.
pub fn produced(event: Event, source: &Json) -> Json {
    let mut payload = absolute_paths(source);
    if event == Event::ArtifactRecorded {
        payload["digest"] = json!(store_digest());
    } else if let Some(key) = content_key(event) {
        payload[key] = json!({ "length": 1, "digest": sha("made up"), "text": CONTENT_TEXT });
    }
    payload
}

/// The envelope expected from `produced`: the fixture, its content digested from `CONTENT_TEXT`.
fn expected(event: Event, source: &Json) -> Json {
    let mut envelope = source.clone();
    if let Some(key) = content_key(event) {
        envelope["payload"][key] = json!({ "length": length(CONTENT_TEXT), "digest": sha(CONTENT_TEXT) });
    }
    envelope
}

fn envelope_schema(event: Event) -> Schema {
    HOOK_ENVELOPE_SCHEMAS.get(event.as_str()).unwrap()
}

mod golden_envelopes {
    use super::*;

    #[test]
    fn builds_exactly_each_events_fixture_as_canonical_json() {
        for &event in HOOK_EVENTS {
            let source = golden_envelope(event.as_str());
            let want = expected(event, &source);
            let event_ = lifecycle(&source, produced(event, &source));
            let result = built(build_hook_envelope(&event_, &context_of(&source)));
            assert_eq!(result.parsed, want, "{event}");
            assert_eq!(result.text, canonical(&want), "{event}");
            assert!(!result.text.contains(&store_digest()), "{event}");
            assert_eq!(result.envelope, want, "{event}");
            assert_eq!(envelope_schema(event).parse(&result.parsed).unwrap(), want, "{event}");
        }
    }

    #[test]
    fn gives_the_same_bytes_for_the_same_event_on_every_call_however_its_keys_were_ordered() {
        let source = golden_envelope("permission.request");
        let payload = absolute_paths(&source);
        let reversed: Json = payload
            .as_object()
            .unwrap()
            .iter()
            .rev()
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect::<orrery_base::JsonObject>()
            .into();
        let build = |payload: &Json| {
            built(build_hook_envelope(
                &lifecycle(&source, payload.clone()),
                &context_of(&source),
            ))
        };
        let first = build(&payload);
        assert_eq!(build(&reversed).bytes, first.bytes);
        assert_eq!(build(&payload).bytes, first.bytes);
        assert_eq!(first.text, canonical(&first.parsed));
    }
}

mod payload_mode_and_the_delivery_ready_check {
    use super::*;

    #[test]
    fn names_the_hooks_payload_mode_and_its_bytes_pass_the_delivery_check_as_they_are() {
        for &event in HOOK_EVENTS {
            let source = golden_envelope(event.as_str());
            for mode in [None, Some(Mode::Summary), Some(Mode::Full)] {
                let event_ = lifecycle(&source, produced(event, &source));
                let result = built(build_hook_envelope(&event_, &in_mode(&source, mode)));
                let named = mode.unwrap_or(Mode::Summary).as_str();
                assert_eq!(result.parsed["payloadMode"], named, "{event}");
                let check = check_deliverable_hook_bytes(result.bytes.clone()).unwrap();
                assert_eq!(check.bytes, result.bytes, "{event}");
                assert_eq!(result.envelope, result.parsed, "{event}");
            }
        }
    }

    #[test]
    fn builds_a_summary_payload_with_nowhere_to_put_content_text_and_a_full_one_with_it() {
        let source = golden_envelope("tool.post");
        let output = json!({ "length": 0, "digest": sha(""), "text": "rows: 3" });
        let event = lifecycle(&source, with(&source, json!({ "output": output })));
        let summary = built(build_hook_envelope(&event, &context_of(&source))).parsed;
        assert_eq!(summary["payloadMode"], "summary");
        assert!(summary["payload"]["output"].is_object());
        assert_eq!(summary["payload"]["output"].get("text"), None);
        let full = built(build_hook_envelope(&event, &in_mode(&source, Mode::Full))).parsed;
        assert_eq!(full["payloadMode"], "full");
        assert_eq!(full["payload"]["output"]["text"], "rows: 3");
    }

    #[test]
    fn returns_no_bytes_for_an_envelope_the_contract_refuses_after_redaction() {
        // A redaction that turned a summary path absolute would put the envelope outside its mode.
        let source = golden_envelope("tool.pre");
        let mut context = context_of(&source);
        context.run.as_mut().unwrap().secrets = HookEnvelopeRedaction::new(|value| {
            if value == json!("src/a.ts") {
                return json!("/src/a.ts");
            }
            value
        });
        let paths = json!({ "paths": [format!("{ROOT}/src/a.ts")] });
        let event = lifecycle(&source, with(&source, paths));
        let error = refused(build_hook_envelope(&event, &context));
        assert!(error.message().contains("payload.paths.0"), "{error}");
    }
}

mod redaction_of_the_runs_secrets {
    use super::*;

    fn leaks(text: &str) -> Vec<&'static str> {
        SECRETS.into_iter().filter(|secret| text.contains(secret)).collect()
    }

    /// One event per place a run secret can reach: titles, prompts, paths, artifact names and more.
    fn carriers(s: &str) -> Vec<(&'static str, Json)> {
        let titled = |text: String| json!({ "length": length(&text), "text": text });
        vec![
            (
                "tool.pre",
                json!({
                    "toolCallId": format!("toolu_{s}"),
                    "tool": "Bash",
                    "kind": "execute",
                    "title": titled(format!("psql postgres://app:{s}@db")),
                    "paths": [format!("{ROOT}/{s}/a.ts"), format!("/tmp/{s}")],
                    "decision": "allow",
                    "basis": "rule",
                }),
            ),
            (
                "permission.request",
                json!({
                    "tool": "Edit",
                    "title": titled(format!("Edit {s}.env")),
                    "paths": [format!("{ROOT}/config/{s}.env")],
                    "basis": "default",
                    "options": [{ "id": "allow-once", "label": format!("Allow {s}") }],
                }),
            ),
            (
                "prompt.pre",
                json!({
                    "followUp": 0,
                    "prompt": { "length": 0, "digest": sha(""), "text": format!("Use the token {s} to deploy.") },
                }),
            ),
            (
                "tool.post",
                json!({
                    "title": titled(format!("cat {s}")),
                    "status": "completed",
                    "output": { "length": 0, "digest": sha(""), "text": format!("token={s}\n") },
                }),
            ),
            (
                "artifact.recorded",
                json!({ "artifactId": "art_1", "kind": "review", "name": format!("review-{s}"), "size": 10, "digest": "d" }),
            ),
            (
                "input.opened",
                json!({
                    "requestId": "hi_1",
                    "kind": "question",
                    "question": titled(format!("Is {s} right?")),
                    "options": [{ "id": "yes", "label": format!("Yes, {s}") }],
                }),
            ),
            ("run.paused", json!({ "reason": titled(format!("paused: {s}")) })),
            (
                "node.transition",
                json!({ "from": "build", "to": "review", "label": format!("via {s}") }),
            ),
        ]
    }

    #[test]
    fn a_run_secret_never_appears_in_summary_or_full() {
        for secret in SECRETS {
            for (event, payload) in carriers(secret) {
                let source = golden_envelope(event);
                for mode in MODES {
                    let event_ = lifecycle(&source, payload.clone());
                    let result = built(build_hook_envelope(&event_, &in_mode(&source, mode)));
                    assert_eq!(leaks(&result.text), Vec::<&str>::new(), "{event} {mode}");
                    // A summary prompt carries no text at all, only its length and digest.
                    if mode == Mode::Full || event != "prompt.pre" {
                        assert!(result.text.contains("[REDACTED]"), "{event} {mode}");
                    }
                    assert_eq!(result.parsed["limits"]["redacted"], true, "{event} {mode}");
                }
            }
        }
    }

    #[test]
    fn redacts_the_run_and_step_context() {
        let source = golden_envelope("step.started");
        let mut context = context_of(&source);
        let scope = context.run.as_mut().unwrap();
        scope.run.workflow_id = format!("wf-{INPUT_SECRET}");
        scope.step.as_mut().unwrap().node_id = format!("node-{SESSION_SECRET}");
        let event = lifecycle(&source, source["payload"].clone());
        let result = built(build_hook_envelope(&event, &context));
        assert_eq!(leaks(&result.text), Vec::<&str>::new());
        assert_eq!(result.parsed["run"]["workflowId"], "wf-[REDACTED]");
        assert_eq!(result.parsed["step"]["nodeId"], "node-[REDACTED]");
    }

    #[test]
    fn gives_content_as_the_length_and_digest_of_its_redacted_text_and_the_text_only_with_payload_full() {
        let source = golden_envelope("prompt.pre");
        let raw = format!("deploy with {SESSION_SECRET}");
        let prompt = json!({ "length": length(&raw), "digest": sha(&raw), "text": raw });
        let event = lifecycle(&source, json!({ "followUp": 1, "prompt": prompt }));
        let summary = built(build_hook_envelope(&event, &context_of(&source))).parsed;
        let redacted = "deploy with [REDACTED]";
        assert_eq!(
            summary["payload"],
            json!({ "followUp": 1, "prompt": { "length": length(redacted), "digest": sha(redacted) } })
        );
        let full = built(build_hook_envelope(&event, &in_mode(&source, Mode::Full))).parsed;
        let mut with_text = summary["payload"]["prompt"].clone();
        with_text["text"] = json!(redacted);
        assert_eq!(full["payload"]["prompt"], with_text);
        assert_eq!(full["limits"]["truncated"], json!([]));
    }

    #[test]
    fn leaves_fixed_vocabulary_alone_even_when_a_secret_spells_it_so_the_envelope_stays_valid() {
        let source = golden_envelope("tool.pre");
        let mut context = context_of(&source);
        context.run.as_mut().unwrap().secrets = redaction(&["allow", "rule", "execute"]);
        let event = lifecycle(&source, source["payload"].clone());
        let payload = &built(build_hook_envelope(&event, &context)).parsed["payload"];
        assert_eq!(payload["decision"], "allow");
        assert_eq!(payload["basis"], "rule");
        assert_eq!(payload["kind"], "[REDACTED]");
        assert_eq!(payload["title"], source["payload"]["title"]);
    }
}

mod content_metadata_the_builder_cannot_verify {
    use super::*;

    #[test]
    fn leaves_out_optional_content_given_as_a_length_and_digest_alone_and_says_so() {
        // Harmless: nothing secret about it, and still not passed on, since nothing shows what text it is of.
        let source = golden_envelope("tool.post");
        let digest = sha("hello");
        let output = json!({ "output": { "length": 5, "digest": digest } });
        let event = lifecycle(&source, with(&source, output));
        for mode in MODES {
            let result = built(build_hook_envelope(&event, &in_mode(&source, mode)));
            assert_eq!(result.parsed["payload"].get("output"), None);
            assert!(!result.text.contains(&digest));
            assert_eq!(
                result.parsed["limits"],
                json!({ "truncated": ["payload.output"], "redacted": true })
            );
            assert!(check_deliverable_hook_bytes(result.bytes).is_ok());
        }
    }

    #[test]
    fn refuses_required_content_that_has_no_text_naming_the_field_and_never_its_digest() {
        for (event, key) in [("prompt.pre", "prompt"), ("memory.admitting", "text")] {
            let source = golden_envelope(event);
            let digest = sha("hello");
            for mode in MODES {
                let mut payload = source["payload"].clone();
                payload[key] = json!({ "length": 5, "digest": digest });
                let error = refused(build_hook_envelope(
                    &lifecycle(&source, payload),
                    &in_mode(&source, mode),
                ));
                assert!(error.is(ErrorCode::Internal), "{event}");
                assert!(error.message().contains(&format!("payload.{key}")), "{error}");
                assert!(!error.message().contains(&digest), "{error}");
            }
        }
    }

    #[test]
    fn replaces_a_producers_length_and_digest_with_those_of_the_redacted_text() {
        let source = golden_envelope("prompt.pre");
        let raw = format!("use {INPUT_SECRET}");
        let prompt = json!({ "length": length(&raw), "digest": sha(&raw), "text": raw });
        let event = lifecycle(&source, json!({ "followUp": 0, "prompt": prompt }));
        let result = built(build_hook_envelope(&event, &context_of(&source)));
        let redacted = "use [REDACTED]";
        assert_eq!(
            result.parsed["payload"]["prompt"],
            json!({ "length": length(redacted), "digest": sha(redacted) })
        );
        assert!(!result.text.contains(&sha(&raw)));
    }
}

/// The real path, with #1932 combined: records as a store hands them back, mapped by the lifecycle
/// bus's own mappers (`map_run_event`), checked as the bus checks them (`check_lifecycle_event`), then
/// built. The mappers carry two values taken before this builder's redaction: `tool.post`'s output
/// digest (of the log's body) and `artifact.recorded`'s store digest (`contentHash`). Neither may
/// leave, nor a canary the run's redaction knows.
mod the_lifecycle_buss_mappers_through_the_builder {
    use super::*;

    const ARTIFACT_HASH: &str = "c97ace4c8fef2cee8fa0f3c9f52aab18dbd4f42438afe362ffb8f75ce4c04b84";

    fn tool_body() -> String {
        format!("token={CANARY}\n")
    }

    fn artifact_body() -> String {
        format!("# Review\nChecked with {CANARY}.\n")
    }

    /// Each record mapped and checked as the bus does, in order, from one fold.
    fn mapped(records: Vec<Json>) -> Vec<RawLifecycleEvent> {
        let mut fold = RunLifecycleFold::new(RUN);
        let mut events = Vec::new();
        for record in records {
            let record: OrreryEvent = from_value(ORRERY_EVENT_SCHEMA.parse(&record).unwrap()).unwrap();
            for event in map_run_event(&mut fold, &record).unwrap() {
                events.push(check_lifecycle_event(event).expect("the mapper made an invalid event"));
            }
        }
        events
    }

    fn context_for(event: &LifecycleEvent, mode: Mode) -> HookEnvelopeContext {
        let golden = golden_envelope("tool.post");
        let mut context = in_mode(&golden, mode);
        context.delivery.redelivery = false;
        let scope = context.run.as_mut().unwrap();
        match &event.step_run_id {
            Some(id) => scope.step.as_mut().unwrap().id = id.clone(),
            None => scope.step = None,
        }
        context
    }

    fn events() -> Vec<RawLifecycleEvent> {
        let body = tool_body();
        let update = |update: Json| {
            json!({
                "type": "agent.update",
                "payload": { "stepRunId": STEP, "sessionId": "sess_01JF8Z7Q0R1S2T3V4W5X6Y7Z8A", "update": update },
            })
        };
        mapped(run_log(
            RUN,
            &[
                json!({
                    "type": "run.created",
                    "payload": {
                        "workflowId": "ai-sdlc",
                        "workflowVersion": "3",
                        "workspace": { "hostId": "local", "cwd": "/w" },
                        "vars": {},
                    },
                }),
                json!({ "type": "run.started", "payload": {} }),
                json!({
                    "type": "step.scheduled",
                    "payload": { "stepRunId": STEP, "nodeId": "build", "nodeType": "agent", "attempt": 1 },
                }),
                json!({ "type": "step.started", "payload": { "stepRunId": STEP, "inputArtifactIds": [] } }),
                update(json!({
                    "kind": "tool_call",
                    "toolCallId": "toolu_01",
                    "title": format!("cat {CANARY}.txt"),
                    "toolKind": "read",
                })),
                update(json!({
                    "kind": "tool_call_update",
                    "toolCallId": "toolu_01",
                    "status": "completed",
                    "result": { "text": body, "length": length(&body) },
                })),
                json!({
                    "type": "artifact.recorded",
                    "payload": {
                        "stepRunId": STEP,
                        "artifact": {
                            "id": "art_01JF8Z9C2D3E4F5G6H7J8K9M0N",
                            "kind": "review",
                            "name": format!("review-{CANARY}"),
                            "contentHash": sha256_hex(artifact_body()),
                            "size": artifact_body().len(),
                            "version": 1,
                            "producedBy": { "runId": RUN, "stepRunId": STEP },
                            "createdAt": at(0),
                        },
                    },
                }),
            ],
        ))
    }

    fn named(name: Event) -> RawLifecycleEvent {
        events().into_iter().find(|event| event.name == name).unwrap()
    }

    #[test]
    fn the_mappers_do_carry_both_pre_delivery_digests_and_the_canary_inside_orrery() {
        let tool_post = &named(Event::ToolPost).payload;
        assert_eq!(tool_post["title"]["text"], format!("cat {CANARY}.txt"));
        assert_eq!(tool_post["output"]["length"], length(&tool_body()));
        assert_eq!(tool_post["output"]["digest"], sha(&tool_body()));
        let recorded = &named(Event::ArtifactRecorded).payload;
        assert_eq!(recorded["name"], format!("review-{CANARY}"));
        assert_eq!(recorded["digest"], sha(&artifact_body()));
    }

    #[test]
    fn neither_the_canary_nor_the_store_digest_nor_the_output_digest_is_in_the_bytes() {
        for mode in MODES {
            for name in [Event::ToolPost, Event::ArtifactRecorded] {
                let event = named(name);
                let result = built(build_hook_envelope(&event, &context_for(&event, mode)));
                for forbidden in [CANARY, &sha256_hex(tool_body()), &sha256_hex(artifact_body())] {
                    assert!(!result.text.contains(forbidden), "{name}: {forbidden}");
                }
                assert!(result.text.contains("[REDACTED]"));
                assert!(check_deliverable_hook_bytes(result.bytes).is_ok());
                assert_eq!(result.parsed["limits"]["redacted"], true);
            }
            let event = named(Event::ArtifactRecorded);
            let recorded = built(build_hook_envelope(&event, &context_for(&event, mode))).parsed;
            assert_eq!(
                recorded["payload"],
                json!({
                    "artifactId": "art_01JF8Z9C2D3E4F5G6H7J8K9M0N",
                    "kind": "review",
                    "name": "review-[REDACTED]",
                    "size": artifact_body().len(),
                })
            );
            // Never part of an envelope, so not something the envelope cut.
            assert_eq!(recorded["limits"]["truncated"], json!([]));
            let event = named(Event::ToolPost);
            let tool_post = built(build_hook_envelope(&event, &context_for(&event, mode))).parsed;
            assert_eq!(tool_post["payload"].get("output"), None);
            let title = "cat [REDACTED].txt";
            assert_eq!(
                tool_post["payload"]["title"],
                json!({ "text": title, "length": length(title) })
            );
            assert_eq!(
                tool_post["limits"],
                json!({ "truncated": ["payload.output"], "redacted": true })
            );
        }
    }

    #[test]
    fn no_envelope_built_from_a_whole_mapped_run_log_carries_an_artifacts_store_digest() {
        let records = full_run_log(RUN);
        assert!(records.iter().any(|record| record.to_string().contains(ARTIFACT_HASH)));
        let events = mapped(records);
        assert!(events.iter().any(|event| event.name == Event::ArtifactRecorded));
        for mode in MODES {
            for event in &events {
                let result = built(build_hook_envelope(event, &context_for(event, mode)));
                assert!(!result.text.contains(ARTIFACT_HASH), "{}", event.name);
                if event.name == Event::ArtifactRecorded {
                    assert_eq!(result.parsed["payload"].get("digest"), None);
                }
            }
        }
    }
}

mod paths {
    use super::*;

    fn paths_of(paths: &[&str], mode: Option<Mode>) -> Json {
        let source = golden_envelope("tool.pre");
        let event = lifecycle(&source, with(&source, json!({ "paths": paths })));
        built(build_hook_envelope(&event, &in_mode(&source, mode))).parsed["payload"]["paths"].clone()
    }

    #[test]
    fn are_workspace_relative_inside_the_workspace_and_outside_outside_it() {
        let inside = format!("{ROOT}/src/a.ts");
        let sibling = format!("{ROOT}-other/x");
        let paths = [
            &inside,
            ROOT,
            "src/b.ts",
            "./src/../c.ts",
            &sibling,
            "../up.ts",
            "/etc/hosts",
        ];
        assert_eq!(
            paths_of(&paths, None),
            json!([
                "src/a.ts",
                ".",
                "src/b.ts",
                "c.ts",
                "<outside>",
                "<outside>",
                "<outside>"
            ])
        );
    }

    #[test]
    fn keep_an_outside_path_whole_with_forward_separators_under_payload_full() {
        let inside = format!("{ROOT}/src/a.ts");
        assert_eq!(
            paths_of(&["/etc/hosts", "C:\\Users\\dev\\x.txt", &inside], Some(Mode::Full)),
            json!(["/etc/hosts", "C:/Users/dev/x.txt", "src/a.ts"])
        );
    }
}

mod text_fields {
    use super::*;

    fn titled(text: &str, length: i64) -> Json {
        let source = golden_envelope("tool.pre");
        let title = json!({ "title": { "text": text, "length": length } });
        let event = lifecycle(&source, with(&source, title));
        built(build_hook_envelope(&event, &context_of(&source))).parsed
    }

    #[test]
    fn are_cut_to_the_run_logs_bound_keep_their_length_and_are_listed_in_limits_truncated() {
        let envelope = titled(&"x".repeat(5_000), 5_000);
        let cut = "x".repeat(HOOK_LIMITS.text_chars);
        assert_eq!(envelope["payload"]["title"], json!({ "text": cut, "length": 5_000 }));
        assert_eq!(envelope["limits"]["truncated"], json!(["payload.title"]));
    }

    #[test]
    fn are_listed_when_their_producer_had_already_cut_them_and_keep_what_it_cut_in_their_length() {
        let envelope = titled(&"y".repeat(100), 9_000);
        assert_eq!(
            envelope["payload"]["title"],
            json!({ "text": "y".repeat(100), "length": 9_000 })
        );
        assert_eq!(envelope["limits"]["truncated"], json!(["payload.title"]));
    }

    #[test]
    fn are_redacted_whole_before_the_cut_and_count_the_redacted_length() {
        let text = format!("{}{SESSION_SECRET}tail", "a".repeat(1_995));
        let envelope = titled(&text, length(&text));
        let redacted = format!("{}[REDACTED]tail", "a".repeat(1_995));
        assert_eq!(
            envelope["payload"]["title"],
            json!({ "text": slice(&redacted, 0, Some(2_000)), "length": length(&redacted) })
        );
        assert!(!envelope.to_string().contains(&SESSION_SECRET[..5]));
    }

    #[test]
    fn never_split_a_character_at_the_cut() {
        let text = format!("{}😀b", "a".repeat(1_999));
        let envelope = titled(&text, length(&text));
        assert_eq!(
            envelope["payload"]["title"],
            json!({ "text": "a".repeat(1_999), "length": 2_002 })
        );
        assert_eq!(envelope["limits"]["truncated"], json!(["payload.title"]));
    }

    #[test]
    fn that_fit_are_not_listed() {
        assert_eq!(titled(&"z".repeat(2_000), 2_000)["limits"]["truncated"], json!([]));
    }
}

mod the_envelopes_size_bound {
    use super::*;

    #[test]
    fn cuts_a_list_at_the_longest_prefix_that_fits_and_names_the_items_left_out() {
        let source = golden_envelope("permission.request");
        let relative: Vec<String> = (0..5_000).map(|i| format!("src/module-{i:05}/index.ts")).collect();
        let paths: Vec<String> = relative.iter().map(|path| format!("{ROOT}/{path}")).collect();
        let event = lifecycle(&source, with(&source, json!({ "paths": paths })));
        let result = built(build_hook_envelope(&event, &context_of(&source)));
        let kept = result.parsed["payload"]["paths"].as_array().unwrap().len();
        assert!(kept > 0 && kept < 5_000, "{kept}");
        assert_eq!(result.parsed["payload"]["paths"], json!(relative[..kept]));
        assert_eq!(
            result.parsed["limits"]["truncated"],
            json!([format!("payload.paths[{kept}:5000]")])
        );
        assert!(result.bytes.len() <= HOOK_LIMITS.envelope_bytes);
        // One more item would not have fitted.
        let next = json_bytes(&json!(relative[kept])) + 1;
        assert!(result.bytes.len() + next + 1 > HOOK_LIMITS.envelope_bytes);
        assert!(envelope_schema(Event::PermissionRequest).accepts(&result.parsed));
    }

    #[test]
    fn leaves_content_text_out_whole_under_payload_full_keeping_its_length_and_digest() {
        let source = golden_envelope("tool.post");
        let output = "o".repeat(2 * 1024 * 1024);
        let content = json!({ "output": { "length": 0, "digest": sha(""), "text": output } });
        let event = lifecycle(&source, with(&source, content));
        let result = built(build_hook_envelope(&event, &in_mode(&source, Mode::Full)));
        assert_eq!(
            result.parsed["payload"]["output"],
            json!({ "length": output.len(), "digest": sha(&output) })
        );
        assert_eq!(result.parsed["limits"]["truncated"], json!(["payload.output.text"]));
        assert!(result.bytes.len() <= HOOK_LIMITS.envelope_full_bytes);
    }

    #[test]
    fn keeps_content_text_that_fits_the_1_mib_bound_under_payload_full() {
        let source = golden_envelope("tool.post");
        let output = "o".repeat(512 * 1024);
        let content = json!({ "output": { "length": 0, "digest": sha(""), "text": output } });
        let event = lifecycle(&source, with(&source, content));
        let parsed = built(build_hook_envelope(&event, &in_mode(&source, Mode::Full))).parsed;
        assert_eq!(
            parsed["payload"]["output"],
            json!({ "length": output.len(), "digest": sha(&output), "text": output })
        );
        assert_eq!(parsed["limits"]["truncated"], json!([]));
        assert_eq!(hook_envelope_bound(Some(Mode::Full)), 1024 * 1024);
        assert_eq!(hook_envelope_bound(None), 64 * 1024);
    }

    #[test]
    fn cuts_lists_before_it_leaves_a_text_field_out_and_leaves_the_text_out_only_if_they_were_not_enough() {
        let source = golden_envelope("input.opened");
        // Each character is six bytes once escaped, so the question alone is about 12 KB.
        let question = json!({ "text": "\u{1}".repeat(2_000), "length": 2_000 });
        let options: Vec<Json> = (0..3_000)
            .map(|i| json!({ "id": format!("option-{i}"), "label": format!("Option number {i}") }))
            .collect();
        let event = lifecycle(
            &source,
            with(&source, json!({ "question": question, "options": options })),
        );
        let cut = built(build_hook_envelope(&event, &context_of(&source))).parsed;
        let kept = cut["payload"]["options"].as_array().unwrap().len();
        assert_eq!(cut["payload"]["question"], question);
        assert_eq!(
            cut["limits"]["truncated"],
            json!([format!("payload.options[{kept}:3000]")])
        );

        // A daemon whose identity alone takes most of the bound leaves no room for the question.
        let mut context = context_of(&source);
        context.daemon.orrery_version = "v".repeat(55 * 1024);
        let left = built(build_hook_envelope(&event, &context));
        assert_eq!(left.parsed["payload"]["options"], json!([]));
        assert_eq!(
            left.parsed["payload"]["question"],
            json!({ "text": "", "length": 2_000 })
        );
        assert_eq!(
            left.parsed["limits"]["truncated"],
            json!(["payload.options[0:3000]", "payload.question"])
        );
        assert!(left.bytes.len() <= HOOK_LIMITS.envelope_bytes);
    }

    #[test]
    fn sends_nothing_when_what_may_never_be_left_out_is_over_the_bound() {
        let source = golden_envelope("run.started");
        let mut context = context_of(&source);
        context.run.as_mut().unwrap().run.workflow_id = "w".repeat(70 * 1024);
        let event = lifecycle(&source, source["payload"].clone());
        let HookEnvelopeResult::TooLarge { bytes, bound } = build_hook_envelope(&event, &context).unwrap() else {
            panic!("expected no envelope");
        };
        assert_eq!(bound, 64 * 1024);
        assert!(bytes > 64 * 1024);
    }
}

mod nothing_outside_the_contract {
    use super::*;

    fn walk(schema: &Schema, keys: &mut BTreeSet<String>) {
        match &schema.node().kind {
            Kind::Object(object) => {
                for (name, field) in &object.shape {
                    keys.insert(name.clone());
                    walk(field, keys);
                }
            }
            Kind::Array(array) => walk(array, keys),
            Kind::Optional(inner) | Kind::Nullable(inner) => walk(inner, keys),
            // Each event's envelope is a union of its summary and full members.
            Kind::Union(union) | Kind::Tagged { of: union, .. } => {
                for option in union {
                    walk(option, keys);
                }
            }
            _ => {}
        }
    }

    #[test]
    fn no_envelope_schema_has_a_field_for_configuration_text_sidecar_digests_credential_ids_or_tokens() {
        let mut keys = BTreeSet::new();
        for &event in HOOK_EVENTS {
            walk(&envelope_schema(event), &mut keys);
        }
        assert!(keys.len() > 40, "{keys:?}");
        let forbidden = [
            "config",
            "sidecar",
            "credential",
            "token",
            "secret",
            "password",
            "header",
        ];
        keys.retain(|key| forbidden.iter().any(|word| key.to_lowercase().contains(word)));
        assert_eq!(keys, BTreeSet::new());
    }

    #[test]
    fn refuses_a_lifecycle_event_that_carries_more_naming_the_field_and_never_its_value() {
        let extras = [
            ("token", json!("t0k"), "t0k"),
            ("credentialId", json!("cred_1"), "cred_1"),
            ("configText", json!("hooks: []"), "hooks: []"),
            ("sidecarDigest", json!("abc"), "abc"),
        ];
        for (key, value, spelled) in extras {
            let source = golden_envelope("tool.pre");
            let mut payload = source["payload"].clone();
            payload[key] = value;
            let error = refused(build_hook_envelope(&lifecycle(&source, payload), &context_of(&source)));
            assert!(error.is(ErrorCode::Internal));
            assert!(error.message().contains(&format!("payload.{key}")), "{error}");
            assert!(!error.message().contains(spelled), "{error}");
        }
    }

    #[test]
    fn refuses_a_context_that_does_not_match_the_run_and_step_the_event_names() {
        let source = golden_envelope("tool.pre");
        let event = lifecycle(&source, source["payload"].clone());
        let message = |event: &LifecycleEvent, change: &dyn Fn(&mut HookEnvelopeContext), source: &Json| {
            let mut context = context_of(source);
            change(&mut context);
            refused(build_hook_envelope(event, &context)).message().to_owned()
        };
        assert!(message(&event, &|context| context.run = None, &source).contains("exactly the run"));
        let other = |context: &mut HookEnvelopeContext| context.run.as_mut().unwrap().run.id = "run_other".into();
        assert!(message(&event, &other, &source).contains("exactly the run"));
        let stepless = |context: &mut HookEnvelopeContext| context.run.as_mut().unwrap().step = None;
        assert!(message(&event, &stepless, &source).contains("exactly the step"));
        let daemon = golden_envelope("daemon.started");
        let run = context_of(&source).run;
        let event = lifecycle(&daemon, daemon["payload"].clone());
        assert!(message(&event, &|context| context.run = run.clone(), &daemon).contains("exactly the run"));
    }
}
