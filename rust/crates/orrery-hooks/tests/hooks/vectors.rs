//! What the TypeScript makes of a delivery's id, a matcher's glob and an envelope's bytes
//! (`rust/vectors/hooks/delivery`): a journal, a trust record or a receiver compares them.

use orrery_base::{Json, OrreryError, Result, json};
use orrery_hooks::hooks::{
    HookEnvelopeContext, HookEnvelopeDelivery, HookEnvelopeHook, HookEnvelopeRedaction, HookEnvelopeResult,
    HookEnvelopeScope, build_hook_envelope, hook_delivery_id, hook_glob_matches,
};
use orrery_hooks::lifecycle::LifecycleEvent;
use orrery_js::json::{from_value, parse};
use orrery_model::{HookEventName, HookPayloadMode};
use orrery_store::{HookJournalCursor, redact_execution_value};
use orrery_vectors::{Answer, load};
use serde::Deserialize;

use crate::support::golden_envelope;

#[test]
fn a_delivery_has_the_id_the_typescript_gives_it() {
    #[derive(Deserialize)]
    struct Delivery {
        r#ref: String,
        cursor: HookJournalCursor,
    }
    load("hooks/delivery.id").check(|case| {
        let delivery: Delivery = case.input();
        Answer::json(&hook_delivery_id(&delivery.r#ref, &delivery.cursor))
    });
}

#[test]
fn a_glob_matches_what_the_typescript_says_it_matches() {
    #[derive(Deserialize)]
    struct Glob {
        pattern: String,
        value: String,
    }
    load("hooks/delivery.glob").check(|case| {
        let glob: Glob = case.input();
        Answer::json(&hook_glob_matches(&glob.pattern, &glob.value))
    });
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Envelope {
    event: String,
    payload: Json,
    mode: Option<HookPayloadMode>,
    root: String,
    remote_paths: Option<bool>,
    version: Option<usize>,
}

fn build(input: Envelope) -> Result<HookEnvelopeResult> {
    let source = golden_envelope(&input.event);
    let id = |of: &str| source[of]["id"].as_str().map(str::to_owned);
    let event = LifecycleEvent {
        name: HookEventName::parse(&input.event).unwrap(),
        at: source["at"].as_str().unwrap().to_owned(),
        run_id: id("run"),
        step_run_id: id("step"),
        payload: input.payload.as_object().unwrap().clone(),
    };
    let secrets = [json!("synthetic-value-9b1c")];
    let secrets = HookEnvelopeRedaction::new(move |value| redact_execution_value(&value, &secrets, false));
    let mut context = HookEnvelopeContext {
        hook: HookEnvelopeHook {
            id: "h".to_owned(),
            payload: input.mode,
        },
        delivery: HookEnvelopeDelivery {
            id: source["deliveryId"].as_str().unwrap().to_owned(),
            redelivery: false,
        },
        daemon: from_value(source["daemon"].clone()).map_err(OrreryError::foreign)?,
        workspace_root: input.root,
        remote_paths: input.remote_paths == Some(true),
        run: source.get("run").map(|run| HookEnvelopeScope {
            run: from_value(run.clone()).unwrap(),
            step: source.get("step").map(|step| from_value(step.clone()).unwrap()),
            secrets,
        }),
    };
    if let Some(length) = input.version {
        context.daemon.orrery_version = "v".repeat(length);
    }
    build_hook_envelope(&event, &context)
}

#[test]
fn an_envelope_has_the_bytes_the_typescript_gives_it() {
    load("hooks/delivery.envelope").check(|case| match build(from_value(parse(&case.input).unwrap()).unwrap()) {
        Ok(HookEnvelopeResult::Built(built)) => {
            Answer::json(&json!({ "text": String::from_utf8(built.bytes).unwrap() }))
        }
        Ok(HookEnvelopeResult::TooLarge { bytes, .. }) => {
            Answer::json(&json!({ "problem": "too-large", "bytes": bytes }))
        }
        Err(error) => Answer::error(None, error.message(), None),
    });
}
