//! The lifecycle bus (#1932, experimental flag `hooks`; docs/hooks.md): building one `LifecycleEvent`.
//!
//! Every mapper in this folder makes its events here, so each is spelled the one way the contract
//! (`LIFECYCLE_EVENT_SCHEMAS`) says: `version`, `name`, `at`, the run and step ids the event carries
//! (`hook_event_context`), and the event's payload. A text field is cut to the run log's bound
//! (`HOOK_LIMITS.text_chars`) the way the log cuts a tool body, keeping the length it had. Nothing
//! here redacts: building the envelope does that (#1936).
//!
//! What the bus carries is raw: in process only, never an envelope. `RawLifecycleEvent` says so in
//! its type; nothing leaves Orrery from it except through the envelope builder (#1936), which
//! redacts it into an envelope that the delivery boundary (`check_deliverable_hook_envelope`)
//! checks last. A raw event is not an envelope and fails that boundary.

use std::ops::Deref;
use std::rc::Rc;

use orrery_base::{Json, JsonObject, json};
use orrery_core::hooks::{HOOK_LIMITS, HookEventName};
use orrery_js::string;

/// One lifecycle event: what happened, when, and in which run and step.
#[derive(Debug, Clone, PartialEq)]
pub struct LifecycleEvent {
    pub name: HookEventName,
    /// When it happened, by Orrery's clock.
    pub at: String,
    pub run_id: Option<String>,
    pub step_run_id: Option<String>,
    pub payload: JsonObject,
}

impl LifecycleEvent {
    /// The event as its schema spells it.
    pub fn to_json(&self) -> Json {
        let mut out = JsonObject::new();
        out.insert("version".to_owned(), json!(1));
        out.insert("name".to_owned(), json!(self.name.as_str()));
        out.insert("at".to_owned(), json!(self.at));
        if let Some(run_id) = &self.run_id {
            out.insert("runId".to_owned(), json!(run_id));
        }
        if let Some(step_run_id) = &self.step_run_id {
            out.insert("stepRunId".to_owned(), json!(step_run_id));
        }
        out.insert("payload".to_owned(), Json::Object(self.payload.clone()));
        Json::Object(out)
    }

    /// An event as its schema spells it, read back; `None` when it names no event or carries no payload.
    /// Nothing else is checked: `check_lifecycle_event` does that.
    pub fn from_json(event: &Json) -> Option<Self> {
        let id = |key: &str| event[key].as_str().map(str::to_owned);
        Some(LifecycleEvent {
            name: HookEventName::parse(event["name"].as_str()?)?,
            at: event["at"].as_str()?.to_owned(),
            run_id: id("runId"),
            step_run_id: id("stepRunId"),
            payload: event["payload"].as_object()?.clone(),
        })
    }
}

/// A lifecycle event as the bus and the gates hand it on: checked against its schema, text bounded,
/// nothing redacted. In process only: for plugins' observers and gates and for Orrery's own
/// consumers, never for a hook or anything else outside Orrery, which get an envelope (#1936). Only
/// `check_lifecycle_event` and `gate_event` make one. Clones share it, so nobody can change it for
/// another.
#[derive(Debug, Clone)]
pub struct RawLifecycleEvent(Rc<LifecycleEvent>);

impl Deref for RawLifecycleEvent {
    type Target = LifecycleEvent;
    fn deref(&self) -> &LifecycleEvent {
        &self.0
    }
}

impl PartialEq for RawLifecycleEvent {
    fn eq(&self, other: &Self) -> bool {
        self.0 == other.0
    }
}

/// The run and step a lifecycle event belongs to, by id; present as `hook_event_context` says.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LifecycleEventIds {
    pub run_id: Option<String>,
    pub step_run_id: Option<String>,
}

impl LifecycleEventIds {
    pub fn none() -> Self {
        LifecycleEventIds::default()
    }

    pub fn run(run_id: impl Into<String>) -> Self {
        LifecycleEventIds {
            run_id: Some(run_id.into()),
            step_run_id: None,
        }
    }

    pub fn step(run_id: impl Into<String>, step_run_id: impl Into<String>) -> Self {
        LifecycleEventIds {
            run_id: Some(run_id.into()),
            step_run_id: Some(step_run_id.into()),
        }
    }
}

/// One candidate lifecycle event of `name`, as a mapper makes it. Its shape is checked, and it
/// becomes a `RawLifecycleEvent`, where it is published (`check_lifecycle_event`).
pub fn lifecycle_event(name: HookEventName, at: &str, ids: LifecycleEventIds, payload: JsonObject) -> LifecycleEvent {
    LifecycleEvent {
        name,
        at: at.to_owned(),
        run_id: ids.run_id,
        step_run_id: ids.step_run_id,
        payload,
    }
}

/// The gate event a decision point asks about.
pub fn gate_event(name: HookEventName, at: &str, ids: LifecycleEventIds, payload: JsonObject) -> RawLifecycleEvent {
    RawLifecycleEvent(Rc::new(lifecycle_event(name, at, ids, payload)))
}

/// A payload from its fields, without the ones that have no value: the `...(x === undefined ? {} : { x })`
/// of the mappers.
pub(crate) fn payload<const N: usize>(fields: [(&str, Option<Json>); N]) -> JsonObject {
    fields
        .into_iter()
        .filter_map(|(key, value)| Some((key.to_owned(), value?)))
        .collect()
}

/// `text` cut to the run log's bound, with the length it had: the same cut `tool_call_body` makes.
pub fn hook_text(text: &str) -> Json {
    let length = string::len(text);
    let kept = if length > HOOK_LIMITS.text_chars {
        string::slice(text, 0, Some(HOOK_LIMITS.text_chars as isize))
    } else {
        text.to_owned()
    };
    json!({ "text": kept, "length": length })
}

/// `event` checked against its own schema; `None` when it is not a valid version 1 event of its name.
/// A mapper bug or a record the contract cannot carry is then refused here rather than handed on
/// half right.
pub fn check_lifecycle_event(event: LifecycleEvent) -> Option<RawLifecycleEvent> {
    crate::schemas::lifecycle_event_fits(&event).then(|| RawLifecycleEvent(Rc::new(event)))
}
