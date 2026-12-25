//! Hooks (#1936, experimental flag `hooks`; docs/hooks.md): the envelope builder. It turns one
//! lifecycle event (#1932) and the context it happened in into the exact bytes one hook receives:
//! version 1 of `HookEnvelope`, redacted of the run's secrets, bounded, as canonical JSON.
//!
//! - **Redacted**: every string from the run passes the run's own `RunContext::redact_secrets`, the
//!   redaction its log, logger and tool telemetry use (`envelope_fields` says field by field).
//!   The daemon's identity, the hook's and the delivery's ids and the event's time are Orrery's
//!   own, not text from the run, and go as they are. A content length and digest are computed here
//!   from the redacted text, never taken from the event: content that arrives without its text is
//!   left out (or, where the contract requires it, refused), because nothing here could show what
//!   it was taken from. `limits.redacted` is the builder's own statement, written only once every
//!   value it emits has come through that walk; no producer's word is taken for it.
//! - **Store values stay inside**: `artifact.recorded`'s store digest, which a lifecycle event
//!   carries, is never sent (`lifecycle_only`): it was taken from the content as stored, apart from
//!   this builder's redaction, so nothing here can say it describes what a hook may see.
//! - **Bounded**: text fields are cut to the run log's bound with their length; the whole document
//!   is at most `HOOK_LIMITS.envelope_bytes` (`envelope_full_bytes` under `payload: full`), reached by
//!   leaving values out whole, never by cutting one (`envelope_bounds`). Everything cut or left
//!   out is named in `limits.truncated`.
//! - **Canonical**: keys sorted, no insignificant whitespace (`canonical_hook_json`), so the same
//!   event and context always give the same bytes, and a redelivery is byte-for-byte the first
//!   delivery.
//! - **Moded**: `payloadMode` is the hook's `payload` setting (absent is `summary`), and the
//!   payload is built to it: a summary envelope has no content text and no absolute path.
//! - **Checked**: the result is parsed by the event's own strict envelope schema, so nothing the
//!   contract does not list (configuration text, a credential id, a token, a sidecar digest) can
//!   reach a hook through it. Last of all, the exact bytes pass the contract's delivery-ready check
//!   (`check_deliverable_hook_bytes`: redacted, true to the payload mode, within the byte bound,
//!   canonical); bytes that fail it are never returned.

use std::rc::Rc;

use orrery_base::{Json, JsonObject, OrreryError, Result, json};
use orrery_core::hooks::{
    HookEventName, check_deliverable_hook_bytes, hook_envelope_byte_limit, joined_issue_path, serialize_hook_envelope,
};
use orrery_js::json;
use orrery_model::{
    HOOK_ENVELOPE_RUN_SCHEMA, HOOK_ENVELOPE_SCHEMAS, HOOK_ENVELOPE_STEP_SCHEMA, HOOK_ENVELOPE_VERSION,
    HOOK_FULL_PAYLOAD_SCHEMAS, HookPayloadMode,
};
pub use orrery_model::{HookEnvelopeDaemon, HookEnvelopeRun, HookEnvelopeStep};
use orrery_schema::{Detail, Schema, Segment};

use super::envelope_bounds::bound_envelope;
use super::envelope_fields::{FieldPath, FieldWalk};
use crate::lifecycle::LifecycleEvent;

/// The run's secret redaction: `RunContext::redact_secrets`, or anything that does the same.
#[derive(Clone)]
pub struct HookEnvelopeRedaction(Rc<dyn Fn(Json) -> Json>);

impl HookEnvelopeRedaction {
    pub fn new(redact_secrets: impl Fn(Json) -> Json + 'static) -> Self {
        HookEnvelopeRedaction(Rc::new(redact_secrets))
    }

    /// Any value, with every secret in it redacted.
    pub fn value(&self, value: Json) -> Json {
        (self.0)(value)
    }

    /// One string.
    pub fn text(&self, text: &str) -> String {
        match (self.0)(Json::String(text.to_owned())) {
            Json::String(text) => text,
            other => json::stringify(&other),
        }
    }
}

impl From<Rc<dyn Fn(Json) -> Json>> for HookEnvelopeRedaction {
    fn from(redact_secrets: Rc<dyn Fn(Json) -> Json>) -> Self {
        HookEnvelopeRedaction(redact_secrets)
    }
}

/// The hook an envelope is for, and its `payload` setting; absent is `summary`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HookEnvelopeHook {
    pub id: String,
    pub payload: Option<HookPayloadMode>,
}

/// The delivery. The id is stable across redeliveries of one delivery.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HookEnvelopeDelivery {
    pub id: String,
    pub redelivery: bool,
}

/// The run and step an event belongs to, and the run's redaction.
#[derive(Clone)]
pub struct HookEnvelopeScope {
    pub run: HookEnvelopeRun,
    pub step: Option<HookEnvelopeStep>,
    pub secrets: HookEnvelopeRedaction,
}

/// Everything about one delivery that is not in the lifecycle event.
#[derive(Clone)]
pub struct HookEnvelopeContext {
    pub hook: HookEnvelopeHook,
    pub delivery: HookEnvelopeDelivery,
    pub daemon: HookEnvelopeDaemon,
    /// The workspace's root, absolute. Paths inside it become relative to it.
    pub workspace_root: String,
    /// The event's paths are on another host than the daemon's (#1947: an agent on an SSH host), and
    /// `workspace_root` is the workspace there. A path outside it is `<outside>` in every payload mode.
    pub remote_paths: bool,
    /// The run and step the event belongs to, and the run's redaction. Required exactly when the
    /// event names a run (`run_id`), and `step` exactly when it names a step (`step_run_id`); the ids
    /// must agree. An event outside any run carries no text from a run, so there is nothing of a
    /// run's to redact.
    pub run: Option<HookEnvelopeScope>,
}

/// The envelope's bytes, or why there are none.
#[derive(Debug, Clone, PartialEq)]
pub enum HookEnvelopeResult {
    Built(BuiltHookEnvelope),
    /// Still over the bound with every value that may be left out left out. Nothing is sent. The
    /// smallest size reached, and the bound, in bytes.
    TooLarge {
        bytes: usize,
        bound: usize,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct BuiltHookEnvelope {
    /// The envelope as the delivery-ready check parsed it.
    pub envelope: Json,
    /// Its canonical JSON, UTF-8: what the hook receives, at most the bound, checked last.
    pub bytes: Vec<u8>,
}

/// Payload members a lifecycle event carries and no envelope does. `artifact.recorded`'s `digest`
/// is the artifact store's digest of the content as stored: taken inside Orrery, before and apart
/// from the redaction this builder applies, so nothing here can show that it describes what a hook
/// may see, and a digest of content a hook may not see could confirm a guess at it. The contract
/// leaves the field optional on an envelope; there is no verified final-redaction path to fill it
/// yet. Adding one needs a typed trusted construction (a digest only that path can make, as
/// `FieldWalk::content` makes content digests from the text it redacted), never a string a producer
/// hands over. Until then it is dropped before the walk, and not listed in `limits.truncated`:
/// it was never part of an envelope to cut.
fn lifecycle_only(event: HookEventName) -> &'static [&'static str] {
    match event {
        HookEventName::ArtifactRecorded => &["digest"],
        _ => &[],
    }
}

/// `payload` without the members of `event` that never leave Orrery (`lifecycle_only`).
fn envelope_payload(event: HookEventName, payload: &JsonObject) -> Json {
    let inside = lifecycle_only(event);
    let sent = payload.iter().filter(|(key, _)| !inside.contains(&key.as_str()));
    Json::Object(sent.map(|(key, value)| (key.clone(), value.clone())).collect())
}

/// The envelope's bound in UTF-8 bytes for a hook with this `payload` setting (`hook_envelope_byte_limit`).
pub fn hook_envelope_bound(payload: Option<HookPayloadMode>) -> usize {
    hook_envelope_byte_limit(payload.unwrap_or(HookPayloadMode::Summary))
}

/// Build the envelope one hook receives for `event`. Pure apart from the run's redaction.
pub fn build_hook_envelope(event: &LifecycleEvent, context: &HookEnvelopeContext) -> Result<HookEnvelopeResult> {
    let name = event.name;
    let scope = context.run.as_ref();
    let step = scope.and_then(|scope| scope.step.as_ref());
    let needs = |what: &str| {
        let message = format!("a {name} envelope needs the context of exactly the {what} its event names");
        Err(OrreryError::new("INTERNAL", message))
    };
    if event.run_id.as_ref() != scope.map(|scope| &scope.run.id) {
        return needs("run");
    }
    if event.step_run_id.as_ref() != step.map(|step| &step.id) {
        return needs("step");
    }

    let redact = |text: &str| match scope {
        Some(scope) => scope.secrets.text(text),
        None => text.to_owned(),
    };
    let payload_mode = context.hook.payload.unwrap_or(HookPayloadMode::Summary);
    let mut walk = FieldWalk {
        full: payload_mode == HookPayloadMode::Full,
        workspace_root: &context.workspace_root,
        remote_paths: context.remote_paths,
        redact: &redact,
        truncated: Vec::new(),
        omissible: Vec::new(),
    };
    let mut field = |value: &Json, schema: &Schema, name: &str| walk.field(value, schema, &FieldPath::new(name));

    // Everything from the run goes through the walk first: redacted, cut, and content digested here.
    // The walk follows the envelope's full payload schema, whose content nodes it knows; a summary
    // payload is the same walk with content text left off (`FieldWalk::full`).
    let run = match scope {
        Some(scope) => field(&json::to_value(&scope.run), &HOOK_ENVELOPE_RUN_SCHEMA, "run")?,
        None => None,
    };
    let step = match step {
        Some(step) => field(&json::to_value(step), &HOOK_ENVELOPE_STEP_SCHEMA, "step")?,
        None => None,
    };
    let payload = field(
        &envelope_payload(name, &event.payload),
        &event_schema(HOOK_FULL_PAYLOAD_SCHEMAS.get(name.as_str()), name)?,
        "payload",
    )?;
    let FieldWalk {
        truncated, omissible, ..
    } = walk;
    let mut envelope = json!({
        "version": HOOK_ENVELOPE_VERSION,
        "event": name.as_str(),
        "payloadMode": payload_mode.as_str(),
        "hookId": context.hook.id,
        "deliveryId": context.delivery.id,
        "redelivery": context.delivery.redelivery,
        "at": event.at,
        "daemon": json::to_value(&context.daemon),
    });
    if let Some(run) = run {
        envelope["run"] = run;
    }
    if let Some(step) = step {
        envelope["step"] = step;
    }
    envelope["payload"] = payload.unwrap_or_default();
    // Only now, with every value above prepared by the walk, does the builder say so.
    envelope["limits"] = json!({ "truncated": truncated, "redacted": true });

    let schema = event_schema(HOOK_ENVELOPE_SCHEMAS.get(name.as_str()), name)?;
    check(&schema, &envelope, name, &redact)?;
    let bound = hook_envelope_byte_limit(payload_mode);
    let size = bound_envelope(&mut envelope, &omissible, truncated, bound);
    if size > bound {
        return Ok(HookEnvelopeResult::TooLarge { bytes: size, bound });
    }
    // The last check, on the exact bytes: whatever fails it, no bytes leave.
    match check_deliverable_hook_bytes(serialize_hook_envelope(&envelope)) {
        Ok(delivery) => Ok(HookEnvelopeResult::Built(BuiltHookEnvelope {
            envelope: delivery.envelope,
            bytes: delivery.bytes,
        })),
        Err(problems) => {
            let problems: Vec<String> = problems.iter().map(|problem| redact(problem)).collect();
            let message = format!("a {name} envelope is not deliverable: {}", problems.join("; "));
            Err(OrreryError::new("INTERNAL", message))
        }
    }
}

/// Every event has its schemas; one without would be a hole in the contract, and nothing is sent.
fn event_schema(schema: Option<Schema>, event: HookEventName) -> Result<Schema> {
    schema.ok_or_else(|| OrreryError::new("INTERNAL", format!("the hook contract has no {event} envelope")))
}

/// `envelope` parsed by its event's schema. A failure is Orrery's own fault (a producer put a field
/// on the event that the contract does not list, or left one out), so it is an error, naming only the
/// fields, redacted, never their values.
fn check(schema: &Schema, envelope: &Json, event: HookEventName, redact: &dyn Fn(&str) -> String) -> Result<()> {
    let Err(error) = schema.safe_parse(envelope) else {
        return Ok(());
    };
    let mut fields: Vec<String> = Vec::new();
    let mut name = |path: &[Segment]| {
        let path = joined_issue_path(path);
        let field = redact(if path.is_empty() { "(root)" } else { &path });
        if !fields.contains(&field) {
            fields.push(field);
        }
    };
    for issue in &error.issues {
        match &issue.detail {
            Detail::UnrecognizedKeys { keys } => {
                for key in keys {
                    let mut path = issue.path.clone();
                    path.push(Segment::Key(key.clone()));
                    name(&path);
                }
            }
            _ => name(&issue.path),
        }
    }
    let message = format!(
        "a {event} envelope does not match its contract at: {}",
        fields.join(", ")
    );
    Err(OrreryError::new("INTERNAL", message))
}
