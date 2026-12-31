//! Hooks (#1944, protocol 2.133; experimental flag `hooks`, docs/hooks.md "Trying a hook"): one run of
//! one command hook against one event, for its author: what `hooks.test` calls.
//!
//! It runs the hook exactly as a delivery would, or not at all:
//!
//! - the trust store's `check` afresh, then only the pinned copy it names; an untrusted or changed
//!   hook is refused, and nothing is run on the word of a request;
//! - the writable-roots check at launch (`hook_launch`), over the daemon's authoritative roots now
//!   (every live session's included); without that resolver, or with one that throws, the test is
//!   refused: the configuration's roots are never a stand-in;
//! - the process runner, containment and process slots the dispatcher uses, never another path. A
//!   host with no containment refuses, saying which kind is missing, as a delivery would;
//! - the envelope builder, so the hook sees a real envelope (redacted, bounded, checked).
//!
//! Its decision is read only through `require_accepted_completion`, as every decision is, and it is
//! reported, never applied: no gate is asked, no delivery is journaled, no run log is written, and the
//! delivery id is the test's own. The result holds fixed codes, ids and numbers only: nothing the hook
//! wrote (its reason, its context, its standard error) is in it.
//!
//! What it cannot do is make the program harmless: it is the trusted program, run for real, and it does
//! whatever that program does (files outside its scratch directory, the network, other services). That
//! nothing is recorded or applied by Orrery says nothing about what the program itself did.

use std::rc::Rc;

use orrery_base::{AbortSignal, ErrorCode, LocalBoxFuture, OrreryError, Result, finish, json};
use orrery_core::features::feature_enabled;
use orrery_core::hooks::{
    DeclaredHook, HOOKS_FLAG, HOOKS_OFF_MESSAGE, HookCommandVariables, HookEventName, HookRefusedRoot, hook_events,
};
use orrery_model::HookAssurance;
use orrery_schema::string_enum;
use orrery_store::{HookFailureReason, HookJournalCursor, HookJournalCursorSource, HookSkipReason};

use super::delivery_id::hook_delivery_id;
use super::dispatcher::{HookJudged, failure_reason, judge_hook_command_result};
use super::envelope::{HookEnvelopeDelivery, HookEnvelopeScope};
use super::launch::{HookLaunchRefused, hook_launch};
use super::matching::hook_matches;
use super::setup::{HookCommandLaunch, HookSetup, command_args};
use crate::hook_runner::{
    HookCommandOutcome, HookCompletion, HookContainmentChoice, HookContainmentKind, HookRunnerOptions,
    hook_containment, require_accepted_completion,
};
use crate::lifecycle::{LifecycleEvent, check_lifecycle_event};

string_enum! {
    /// Why `hooks.test` will not run a hook here, by fixed code (`HOOK_REFUSED`'s `details.reason`).
    pub enum HookTestRefusal {
        Disabled = "disabled",
        HandlerUnavailable = "handler-unavailable",
        EventNotHandled = "event-not-handled",
        EventInvalid = "event-invalid",
        EventUnavailable = "event-unavailable",
        ContextUnavailable = "context-unavailable",
        EnvelopeTooLarge = "envelope-too-large",
        ProgramInWritableRoot = "program-in-writable-root",
        TrustCheckFailed = "trust-check-failed",
        WritableRootsUnavailable = "writable-roots-unavailable",
        NoContainment = "no-containment",
    }
}

/// Every directory agents can write now, asked at the launch, as a delivery asks: the daemon's
/// authoritative answer (the configuration's roots and every live session's). Never the
/// configuration's roots alone.
pub type HookTestRoots = Rc<dyn Fn() -> LocalBoxFuture<'static, Result<Vec<HookRefusedRoot>>>>;

/// The route the runner would use.
pub type HookTestContainment = Rc<dyn Fn() -> HookContainmentChoice>;

#[derive(Clone)]
pub struct HookTestOptions {
    /// The daemon's own: its process slots are shared with every delivery.
    pub setup: HookSetup,
    /// `hook_command_variables` of the configuration the hook was loaded from.
    pub variables: HookCommandVariables,
    /// Without it, or when it fails, the test is refused `writable-roots-unavailable` and nothing runs.
    pub roots: Option<HookTestRoots>,
    /// Stops the run (the daemon stopping).
    pub signal: Option<AbortSignal>,
    /// This host's (`hook_containment`) by default.
    pub containment: Option<HookTestContainment>,
}

/// The event to test against, and the run and step it happened in when it names them.
#[derive(Clone)]
pub struct HookTestEvent {
    pub event: LifecycleEvent,
    pub run: Option<HookEnvelopeScope>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HookTestOutcome {
    /// It ran and its answer was taken. A gate's `deny` or `block` is an answer too.
    Ok,
    /// It did not give an answer that could be taken.
    Failed,
}

/// What one test run showed. Fixed codes and ids only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HookTestResult {
    pub hook_ref: String,
    /// The test's own delivery id, never one the journal holds.
    pub delivery_id: String,
    pub event: HookEventName,
    /// Whether the hook's matcher and scope take this event; the hook runs either way.
    pub matched: bool,
    pub outcome: HookTestOutcome,
    /// What the hook decided (a gate's `deny`, `ask`, `block`..., or `continue`), from an accepted end only.
    pub decision: Option<String>,
    /// Why it failed, by fixed code.
    pub reason_code: Option<HookFailureReason>,
    pub completion: HookCompletion,
    /// What an `observed` end still assures (`HookCommandResult::assurance`).
    pub assurance: Option<HookAssurance>,
    pub containment: Option<HookContainmentKind>,
    pub exit_code: Option<i32>,
    pub duration_ms: i64,
}

fn refused(hook_ref: &str, reason: HookTestRefusal) -> OrreryError {
    refusal(
        hook_ref,
        reason,
        json!({ "hookRef": hook_ref, "reason": reason.as_str() }),
    )
}

/// For want of a containment; `code` says which kind.
fn uncontained(hook_ref: &str, code: &str) -> OrreryError {
    let reason = HookTestRefusal::NoContainment;
    refusal(
        hook_ref,
        reason,
        json!({ "hookRef": hook_ref, "reason": reason.as_str(), "refusal": code }),
    )
}

fn refusal(hook_ref: &str, reason: HookTestRefusal, details: orrery_base::Json) -> OrreryError {
    let message = format!("hooks.test will not run {hook_ref} here ({reason}); nothing ran");
    OrreryError::new(ErrorCode::HookRefused, message).with_details(details)
}

/// A delivery id of a cursor no log has, so it is never a real delivery's.
fn test_delivery_id(hook_ref: &str) -> String {
    let cursor = HookJournalCursor {
        source: HookJournalCursorSource::Daemon,
        key: format!("hooks.test:{}", orrery_sys::crypto::random_uuid()),
        seq: 0,
        index: 0,
    };
    hook_delivery_id(hook_ref, &cursor)
}

/// Run `hook` once against `input`; report its decision, apply nothing.
pub async fn test_hook(hook: &DeclaredHook, input: HookTestEvent, options: &HookTestOptions) -> Result<HookTestResult> {
    if !feature_enabled(HOOKS_FLAG) {
        return Err(OrreryError::new(ErrorCode::NotSupported, HOOKS_OFF_MESSAGE));
    }
    let hook_ref = hook.r#ref.as_str();
    let refuse = |reason| Err(refused(hook_ref, reason));
    if hook.definition.enabled == Some(false) {
        return refuse(HookTestRefusal::Disabled);
    }
    if hook.definition.command.is_none() {
        return refuse(HookTestRefusal::HandlerUnavailable);
    }
    let Some(event) = check_lifecycle_event(input.event) else {
        return refuse(HookTestRefusal::EventInvalid);
    };
    if !hook_events(&hook.definition).contains(&event.name) {
        return refuse(HookTestRefusal::EventNotHandled);
    }

    // Writable roots now, from the authoritative resolver only: none, or one that fails, and the
    // test is refused before the trust check reads anything and before anything starts.
    let Some(resolve_roots) = &options.roots else {
        return refuse(HookTestRefusal::WritableRootsUnavailable);
    };
    let Ok(roots) = finish(resolve_roots()).await else {
        return refuse(HookTestRefusal::WritableRootsUnavailable);
    };

    // The same checks as a delivery's launch: trust afresh, the pinned copy, writable roots now.
    let setup = &options.setup;
    let launched = match hook_launch(hook, setup, &options.variables, async || Ok(roots)).await {
        Ok(launched) => launched,
        Err(HookLaunchRefused::TrustCheckFailed) => return refuse(HookTestRefusal::TrustCheckFailed),
        Err(HookLaunchRefused::Skip(HookSkipReason::ProgramInWritableRoot)) => {
            return refuse(HookTestRefusal::ProgramInWritableRoot);
        }
        Err(HookLaunchRefused::Skip(HookSkipReason::HandlerUnavailable)) => {
            return refuse(HookTestRefusal::HandlerUnavailable);
        }
        Err(HookLaunchRefused::Skip(reason)) => {
            let message = format!("{hook_ref} is not trusted now ({reason}); nothing ran");
            let details = json!({ "hookRef": hook_ref, "reason": reason.as_str() });
            return Err(OrreryError::new(ErrorCode::HookUntrusted, message).with_details(details));
        }
    };

    let choice = match &options.containment {
        Some(containment) => containment(),
        None => hook_containment().await,
    };
    if let Err(refusal) = &choice {
        return Err(uncontained(hook_ref, refusal.code.as_str()));
    }

    let delivery_id = test_delivery_id(hook_ref);
    let delivery = HookEnvelopeDelivery {
        id: delivery_id.clone(),
        redelivery: false,
    };
    let envelope = match setup.envelope(hook, &event, delivery, input.run.clone()) {
        Ok(bytes) => bytes,
        Err(HookFailureReason::EnvelopeTooLarge) => return refuse(HookTestRefusal::EnvelopeTooLarge),
        Err(_) => return refuse(HookTestRefusal::ContextUnavailable),
    };
    let Ok(args) = command_args(hook, &options.variables) else {
        return refuse(HookTestRefusal::HandlerUnavailable);
    };
    let request = setup.command_request(
        hook,
        HookCommandLaunch {
            event: &event,
            delivery_id: delivery_id.clone(),
            launched,
            args,
            envelope,
            on_failure: hook.definition.on_failure,
        },
    );
    let runner = HookRunnerOptions {
        signal: options.signal.clone(),
        containment: Some(choice),
        ..HookRunnerOptions::new(setup.slots.clone())
    };
    let result = setup.run_command(request, runner).await?;

    // A refusal for want of a containment after the check above (the route went away) is still one.
    if let Some(code) = result.refusal {
        return Err(uncontained(hook_ref, code.as_str()));
    }
    let mut shown = HookTestResult {
        hook_ref: hook_ref.to_owned(),
        delivery_id,
        event: event.name,
        matched: hook_matches(hook, event.name, &event.payload, input.run.as_ref()),
        outcome: HookTestOutcome::Failed,
        decision: None,
        reason_code: None,
        completion: result.completion,
        assurance: result.assurance,
        containment: result.containment,
        exit_code: result.exit_code,
        duration_ms: result.duration_ms.max(0),
    };
    // Not started (its runner's reason), or started without an accepted end: no answer is taken.
    let judged = judge_hook_command_result(&result);
    let Ok(accepted) = require_accepted_completion(result) else {
        shown.reason_code = Some(match judged {
            HookJudged::Failed { reason, .. } => reason,
            HookJudged::Succeeded => HookFailureReason::CompletionUnverified,
        });
        return Ok(shown);
    };
    match accepted.outcome {
        // A gate's `blocked` is an answer like `ok`: the decision is what the test reports.
        HookCommandOutcome::Ok | HookCommandOutcome::Blocked => {
            shown.outcome = HookTestOutcome::Ok;
            shown.decision = Some(accepted.decision.as_str().to_owned());
        }
        outcome => {
            shown.reason_code = Some(match accepted.failure {
                Some(failure) => failure_reason(failure.as_str()),
                None if outcome == HookCommandOutcome::Timeout => HookFailureReason::Timeout,
                None => HookFailureReason::DecisionInvalid,
            });
        }
    }
    Ok(shown)
}
