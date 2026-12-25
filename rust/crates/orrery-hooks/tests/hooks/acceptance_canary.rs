//! `hooks-acceptance-canary.test.ts` (#1948, H17): RT-8, a secret in every payload field. For every
//! event's golden lifecycle event, every string the payload, the run or the step carries is replaced,
//! one at a time, by a canary the run's redaction knows, and the envelope goes through the bus's own
//! check (`check_lifecycle_event`) and the envelope builder in `summary` and `full`. Expected: either
//! the canary is redacted, or no bytes are sent at all (the field's schema does not take it). It is
//! never echoed.
//!
//! Events outside a run (daemon, configuration, plan, memory and remote records) have no run whose
//! redaction could know a secret. Their payloads are values Orrery itself wrote from its own records
//! (`ORRERY_VALUES`: a note's, plan's, plan item's, generation's or remote's id, a change kind, a
//! reason code, a file's SHA-256 revision), fixed vocabulary, and (for `memory.admitting` under
//! `payload: full`) the note's own text, the owner's content. Their schemas take any non-empty string
//! there, so a canary placed in one passes through; every other field refuses it. No agent writes
//! those values.

use std::rc::Rc;
use std::sync::Arc;

use async_trait::async_trait;
use orrery_base::{Json, Result, json, silent_logger, system_clock};
use orrery_core::hooks::HOOK_EVENTS;
use orrery_hooks::hooks::{HookEnvelopeResult, build_hook_envelope};
use orrery_hooks::lifecycle::check_lifecycle_event;
use orrery_js::json::from_value;
use orrery_model::{HookEventName as Event, HookPayloadMode as Mode, RunState};
use orrery_run::run_context::{RunContext, RunContextDeps, WorkItemProjectionSink};
use orrery_store::{Stores, memory_stores};
use orrery_testkit::local;

use crate::envelope::{content_key, context_of, lifecycle, produced};
use crate::support::golden_envelope;

/// Synthetic: no real credential.
const CANARY: &str = "SYNTHETIC-CANARY-1948-env-q7uL2iO9lX4u";
const MODES: [Mode; 2] = [Mode::Summary, Mode::Full];

/// Fields of events outside a run that carry a value Orrery wrote from its own records, never text an
/// agent wrote.
const ORRERY_VALUES: [&str; 8] = [
    "noteId",
    "planId",
    "itemIds",
    "generationId",
    "remoteId",
    "change",
    "reasonCode",
    "revision",
];

struct NoWorkItems;

#[async_trait(?Send)]
impl WorkItemProjectionSink for NoWorkItems {
    async fn project(&self, _: &Stores, _: &RunState, _: &str, _: &str) -> Result<()> {
        Ok(())
    }
}

/// The run of the golden envelopes, one of whose sessions read the canary as a secret.
async fn run() -> Rc<RunContext> {
    let run_id = golden_envelope("tool.pre")["run"]["id"].as_str().unwrap().to_owned();
    let stores = Rc::new(memory_stores(None));
    let created = json!({
        "type": "run.created",
        "runId": run_id,
        "payload": {
            "workflowId": "ai-sdlc",
            "workflowVersion": "3",
            "workspace": { "hostId": "local", "cwd": "/home/dev/project" },
            "vars": {},
        },
    });
    stores.events.append(from_value(created).unwrap()).await.unwrap();
    let workflow = "id: ai-sdlc\nname: ai-sdlc\nversion: \"3\"\nstart: s\nnodes:\n  s: { type: start }\n  e: { type: end }\nedges:\n  - { from: s, to: e }\n";
    let definition = orrery_core::workflow::parse_workflow(workflow, "ai-sdlc.yaml").unwrap();
    let deps = RunContextDeps {
        stores,
        clock: system_clock(),
        logger: silent_logger(),
        load_state: Rc::new(|_| unreachable!("there is no other run")),
        work_items: Rc::new(NoWorkItems),
    };
    let run = RunContext::load(&run_id, Arc::new(definition), deps).await.unwrap();
    run.add_runtime_secrets([CANARY.to_owned()]);
    run
}

/// The JSON pointer of every string in `value`, below `at`.
fn leaves(value: &Json, at: &str) -> Vec<String> {
    match value {
        Json::String(_) => vec![at.to_owned()],
        Json::Array(items) => {
            let items = items.iter().enumerate();
            items
                .flat_map(|(index, item)| leaves(item, &format!("{at}/{index}")))
                .collect()
        }
        Json::Object(fields) => {
            let fields = fields.iter();
            fields
                .flat_map(|(key, field)| leaves(field, &format!("{at}/{key}")))
                .collect()
        }
        _ => Vec::new(),
    }
}

/// The text a hook would be sent for `source`'s event with these `payload`, `run` and `step`, if any.
fn sent(source: &Json, parts: &Json, mode: Mode, secrets: &Rc<RunContext>) -> Option<String> {
    // The bus checks every event against its schema before anything consumes it.
    let event = check_lifecycle_event(lifecycle(source, parts["payload"].clone()))?;
    let mut context = context_of(source);
    context.hook.payload = Some(mode);
    if let Some(scope) = &mut context.run {
        scope.run = from_value(parts["run"].clone()).unwrap();
        scope.step = parts.get("step").map(|step| from_value(step.clone()).unwrap());
        let secrets = secrets.clone();
        let redact: Rc<dyn Fn(Json) -> Json> = Rc::new(move |value| secrets.redact_secrets(value));
        scope.secrets = redact.into();
    }
    match build_hook_envelope(&event, &context) {
        Ok(HookEnvelopeResult::Built(built)) => Some(String::from_utf8(built.bytes).unwrap()),
        Ok(HookEnvelopeResult::TooLarge { .. }) | Err(_) => None,
    }
}

#[derive(Debug, Default)]
struct Outcomes {
    redacted: usize,
    refused: usize,
    outside_a_run: usize,
}

fn try_every_field(event: Event, secrets: &Rc<RunContext>) {
    let name = event.as_str();
    let source = golden_envelope(name);
    let in_run = source.get("run").is_some();
    let mut base = json!({ "payload": produced(event, &source) });
    for part in ["run", "step"] {
        if let Some(value) = source.get(part) {
            base[part] = value.clone();
        }
    }
    // Unchanged, the event builds in both modes: a refusal below is the canary's doing.
    for mode in MODES {
        assert!(sent(&source, &base, mode, secrets).is_some(), "{name} {mode}");
    }

    let fields = leaves(&base, "");
    let content = content_key(event).map(|key| format!("/payload/{key}/text"));
    let mut outcomes = Outcomes::default();
    for field in &fields {
        // The canary replaces the value whole, or stands inside it.
        let old = base.pointer(field).unwrap().as_str().unwrap();
        for placed in [CANARY.to_owned(), format!("{old}{CANARY}")] {
            let mut parts = base.clone();
            *parts.pointer_mut(field).unwrap() = json!(placed);
            for mode in MODES {
                match sent(&source, &parts, mode, secrets) {
                    None => outcomes.refused += 1,
                    Some(text) if !text.contains(CANARY) => outcomes.redacted += 1,
                    Some(_) => {
                        // Outside a run only: an id field, or a note's own text under payload: full.
                        let id = field.strip_prefix("/payload/").and_then(|rest| rest.split('/').next());
                        let orrerys = id.is_some_and(|id| ORRERY_VALUES.contains(&id));
                        let note = mode == Mode::Full && content.as_ref() == Some(field);
                        assert!(
                            !in_run && (orrerys || note),
                            "{name}: {field} echoed the canary under {mode}"
                        );
                        outcomes.outside_a_run += 1;
                    }
                }
            }
        }
    }
    if in_run {
        assert_eq!(outcomes.outside_a_run, 0);
        // The run and step context alone hold free text the redaction must have reached.
        assert!(outcomes.redacted > 0, "{name}");
    }
    // Every field was tried.
    let tried = outcomes.redacted + outcomes.refused + outcomes.outside_a_run;
    assert_eq!(tried, fields.len() * 2 * MODES.len());
}

#[test]
fn a_secret_in_every_payload_field_is_redacted_or_refused_never_echoed() {
    local(async {
        let secrets = run().await;
        for event in HOOK_EVENTS {
            try_every_field(*event, &secrets);
        }
    });
}
