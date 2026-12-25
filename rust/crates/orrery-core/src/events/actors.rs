//! What a public reader learns of who did something (#365).

use std::borrow::Cow;

use orrery_js::json;
use orrery_model::{MutationActor, OrreryEvent, OrreryEventPayload, RunActor};
use serde_json::Value;

/// The public form of a verified actor (#365): its principal id only. The credential that
/// authenticated the call stays in the sealed execution record, where resume and admission checks
/// need it; a reader of the public log learns who, never which credential.
pub fn public_actor(actor: &MutationActor) -> RunActor {
    RunActor {
        principal_id: actor.principal_id.clone(),
        via: actor.via.clone(),
    }
}

/// The public form of an `actor` field that says more than a principal id. Anything else has nothing
/// to scrub, or is no actor.
fn scrubbed(actor: &Value) -> Option<Value> {
    let actor: MutationActor = json::from_value(actor.clone()).ok()?;
    let more = actor.credential_id.is_some() || actor.via.is_some();
    more.then(|| json::to_value(&public_actor(&actor)))
}

/// A payload as the public log and every public view of it show it (#365): a top-level `actor` and a
/// journal `decision.actor` keep their principal id only. The payload comes back as it is when there
/// is nothing to scrub. Appends apply it before writing; readers that disclose events apply it again,
/// because logs written before #365 still hold credential ids on disk.
pub fn public_actors(payload: &Value) -> Cow<'_, Value> {
    let actor = payload.get("actor").and_then(scrubbed);
    let decided = payload
        .get("decision")
        .and_then(|decision| decision.get("actor"))
        .and_then(scrubbed);
    if actor.is_none() && decided.is_none() {
        return Cow::Borrowed(payload);
    }
    let mut payload = payload.clone();
    if let Some(actor) = actor {
        payload["actor"] = actor;
    }
    if let Some(actor) = decided {
        payload["decision"]["actor"] = actor;
    }
    Cow::Owned(payload)
}

/// An event as a public reader receives it: `public_actors` applied to its payload (#365).
pub fn public_event(event: &OrreryEvent) -> Cow<'_, OrreryEvent> {
    // The event's actor is looked for before anything is copied: most events have none.
    let names_credential = actor(&event.payload).is_some_and(|actor| actor.credential_id.is_some());
    if !names_credential {
        return Cow::Borrowed(event);
    }
    let mut event = event.clone();
    if let Some(actor) = actor_mut(&mut event.payload) {
        actor.credential_id = None;
    }
    Cow::Owned(event)
}

/// The verified actor an event's payload names, at its top level or on its journal decision. An event
/// that gains one belongs here; `every_actor_is_known_here` fails until it does.
macro_rules! actor_of {
    ($payload:expr, $as_ref:ident) => {
        match $payload {
            OrreryEventPayload::RunCreated(p) => p.actor.$as_ref(),
            OrreryEventPayload::RunCancelled(p) => p.actor.$as_ref(),
            OrreryEventPayload::StepFilesRestoreStarted(p) => p.actor.$as_ref(),
            OrreryEventPayload::StepEffectReviewed(p) => p.actor.$as_ref(),
            OrreryEventPayload::HumanAnswered(p) => p.actor.$as_ref(),
            OrreryEventPayload::ContinuationRecorded(p) => actor_of!(decision p.decision.$as_ref(), $as_ref),
            OrreryEventPayload::RevisionRecorded(p) => actor_of!(decision p.decision.$as_ref(), $as_ref),
            _ => None,
        }
    };
    (decision $decision:expr, as_ref) => {
        $decision.map(|decision| &decision.actor)
    };
    (decision $decision:expr, as_mut) => {
        $decision.map(|decision| &mut decision.actor)
    };
}

fn actor(payload: &OrreryEventPayload) -> Option<&MutationActor> {
    actor_of!(payload, as_ref)
}

fn actor_mut(payload: &mut OrreryEventPayload) -> Option<&mut MutationActor> {
    actor_of!(payload, as_mut)
}

#[cfg(test)]
mod tests {
    /// The payload structs that hold a `MutationActor`, read from the generated types: each must be
    /// one that `actor` looks at.
    #[test]
    fn every_actor_is_known_here() {
        let generated = include_str!("../../../orrery-model/src/generated/events_events.rs");
        let mut owner = "";
        let mut holders = Vec::new();
        for line in generated.lines() {
            if let Some(rest) = line.strip_prefix("pub struct ") {
                owner = rest.split([' ', '{', ';', '(']).next().unwrap_or_default();
            } else if line.starts_with("    pub ") && line.contains("MutationActor") {
                holders.push(owner);
            }
        }
        holders.sort_unstable();
        assert_eq!(
            holders,
            [
                "ContinuationRecordedDecision",
                "HumanAnswered",
                "RevisionRecordedDecision",
                "RunCancelled",
                "RunCreated",
                "StepEffectReviewed",
                "StepFilesRestoreStarted",
            ]
        );
    }
}
