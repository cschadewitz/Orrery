//! The lifecycle bus (#1932, experimental flag `hooks`; docs/hooks.md): a run's log, mapped to its
//! lifecycle events.
//!
//! In the style of the daemon's `notifications.rs`, and a pure fold for the same reason: what a
//! run's records yield depends on those records alone, so the bus, a replay after a restart and a
//! test all get the same events from the same log. A fold (`RunLifecycleFold`) starts at the run's
//! first record and is fed every record in `seq` order; it keeps only what a later record needs
//! and the record itself does not say: when the run was created (a finished run's duration), each
//! input request's kind (an answer's), each tool call's title, kind and first update (its
//! `tool.post`), and which requests and tool calls were already reported, so each is reported once.
//!
//! | Record | Lifecycle event |
//! | --- | --- |
//! | `run.started`, `run.paused`, `run.resumed` | the same name |
//! | `run.completed`, `run.failed`, `run.cancelled` | `run.finished` |
//! | `step.scheduled` with the edge it came along, on its first attempt | `node.transition` |
//! | `step.started`, `step.waiting` | the same name |
//! | `step.completed`, `step.failed`, `step.cancelled`, `step.skipped` | `step.finished` |
//! | `agent.session.opened`, `agent.session.closed` | the same name |
//! | `agent.update` of a tool call, the first time it reaches `completed` or `failed` | `tool.post` |
//! | `agent.permission` | `permission.decided` |
//! | `human.requested` | `input.opened` |
//! | `human.answered`, or a recorded continuation or revision that carries the answer, once per request | `input.answered` |
//! | `artifact.recorded` | `artifact.recorded` |
//!
//! Every other record yields nothing. A retry of a step (attempt 2 or later) is not a transition:
//! it comes along no edge, even where the log repeats the edge that led to the first attempt.
//!
//! Exact, never estimated: a value the log does not hold is left out where the payload allows it
//! (a tool call's duration when its first update is its last; its output when the log kept only
//! the first 2,000 characters, because a digest of a cut body would name content that never
//! existed; an error code longer than a code may be). A required value the log does not hold (an
//! answer to a request the log never opened) yields no event. `agent.session.opened` has no
//! `driver`: the log does not record one.

use std::collections::{HashMap, HashSet};

use orrery_base::{Json, JsonObject, OrreryError, Result, json};
use orrery_core::util::hash::sha256;
use orrery_js::{date, string};
use orrery_model::{
    AgentUpdate, HookEventName, HumanRequestedKind, MutationActor, OrreryEvent, OrreryEventPayload, ToolCallBody,
};

use super::event::{LifecycleEvent, LifecycleEventIds, hook_text, lifecycle_event, payload};

/// An `OrreryError` code as a lifecycle payload may carry one.
const CODE_CHARS: usize = 64;

/// The largest whole number JavaScript counts exactly.
const MAX_SAFE_INTEGER: i64 = (1 << 53) - 1;

#[derive(Debug, Clone)]
struct ToolCallState {
    /// When the call's first update was recorded.
    first_at: String,
    title: Option<String>,
    kind: Option<String>,
    output: Option<ToolCallBody>,
    reported: bool,
}

/// What a run's earlier records tell its later ones. Feed it every record, in order, from `seq` 0.
#[derive(Debug, Clone)]
pub struct RunLifecycleFold {
    pub run_id: String,
    /// The `seq` of the last record folded; -1 before the first.
    pub seq: i64,
    created_at: Option<String>,
    request_kinds: HashMap<String, HumanRequestedKind>,
    answered: HashSet<String>,
    tool_calls: HashMap<(String, String), ToolCallState>,
}

impl RunLifecycleFold {
    pub fn new(run_id: impl Into<String>) -> Self {
        RunLifecycleFold {
            run_id: run_id.into(),
            seq: -1,
            created_at: None,
            request_kinds: HashMap::new(),
            answered: HashSet::new(),
            tool_calls: HashMap::new(),
        }
    }
}

/// The lifecycle events `event` yields, after folding it into `fold`. An error for a record of
/// another run or out of sequence: a fold that skipped a record would map the rest wrongly.
pub fn map_run_event(fold: &mut RunLifecycleFold, event: &OrreryEvent) -> Result<Vec<LifecycleEvent>> {
    if event.run_id != fold.run_id {
        return Err(OrreryError::plain(format!(
            "record of run {} folded into run {}",
            event.run_id, fold.run_id
        )));
    }
    if event.seq != fold.seq + 1 {
        return Err(OrreryError::plain(format!(
            "run {}: record {} folded after record {}",
            fold.run_id, event.seq, fold.seq
        )));
    }
    fold.seq = event.seq;
    let at = event.at.as_str();
    let in_run = |name: HookEventName, payload: JsonObject| {
        vec![lifecycle_event(
            name,
            at,
            LifecycleEventIds::run(&event.run_id),
            payload,
        )]
    };
    let in_step = |name: HookEventName, step_run_id: &str, payload: JsonObject| {
        let ids = LifecycleEventIds::step(&event.run_id, step_run_id);
        vec![lifecycle_event(name, at, ids, payload)]
    };
    let step_finished = |step_run_id: &str, status: &str| {
        in_step(
            HookEventName::StepFinished,
            step_run_id,
            payload([("status", Some(json!(status)))]),
        )
    };

    use OrreryEventPayload as P;
    Ok(match &event.payload {
        P::RunCreated(_) => {
            fold.created_at = Some(event.at.clone());
            Vec::new()
        }
        P::RunStarted(_) => in_run(HookEventName::RunStarted, JsonObject::new()),
        P::RunResumed(_) => in_run(HookEventName::RunResumed, JsonObject::new()),
        P::RunPaused(paused) => in_run(
            HookEventName::RunPaused,
            payload([("reason", paused.reason.as_deref().map(hook_text))]),
        ),
        P::RunCompleted(completed) => vec![run_finished(
            fold,
            event,
            "completed",
            json!(completed.outcome.as_str()),
            None,
        )],
        P::RunFailed(failed) => vec![run_finished(
            fold,
            event,
            "failed",
            json!("failure"),
            error_code(&failed.error.code),
        )],
        P::RunCancelled(_) => vec![run_finished(fold, event, "cancelled", json!("cancelled"), None)],

        P::StepScheduled(scheduled) => match &scheduled.via_edge {
            Some(edge) if scheduled.attempt == 1 => in_run(
                HookEventName::NodeTransition,
                payload([
                    ("from", Some(json!(edge.from))),
                    ("to", Some(json!(scheduled.node_id))),
                    ("label", edge.label.as_ref().map(|label| json!(label))),
                ]),
            ),
            _ => Vec::new(),
        },
        P::StepStarted(started) => in_step(
            HookEventName::StepStarted,
            &started.step_run_id,
            payload([("inputArtifactIds", Some(json!(started.input_artifact_ids)))]),
        ),
        P::StepWaiting(waiting) => in_step(
            HookEventName::StepWaiting,
            &waiting.step_run_id,
            payload([
                ("on", Some(json!(waiting.on))),
                ("detail", waiting.detail.as_deref().map(hook_text)),
            ]),
        ),
        P::StepCompleted(completed) => step_finished(&completed.step_run_id, "completed"),
        P::StepFailed(failed) => in_step(
            HookEventName::StepFinished,
            &failed.step_run_id,
            payload([
                ("status", Some(json!("failed"))),
                ("errorCode", error_code(&failed.error.code)),
                ("retryable", Some(json!(failed.will_retry))),
            ]),
        ),
        P::StepCancelled(cancelled) => step_finished(&cancelled.step_run_id, "cancelled"),
        P::StepSkipped(skipped) => step_finished(&skipped.step_run_id, "skipped"),

        P::AgentSessionOpened(opened) => in_step(
            HookEventName::AgentSessionOpened,
            &opened.step_run_id,
            payload([
                ("sessionId", Some(json!(opened.session_id))),
                ("model", opened.model.as_ref().map(|model| json!(model))),
            ]),
        ),
        P::AgentSessionClosed(closed) => in_step(
            HookEventName::AgentSessionClosed,
            &closed.step_run_id,
            payload([
                ("sessionId", Some(json!(closed.session_id))),
                (
                    "errorCode",
                    closed.error.as_ref().and_then(|error| error_code(&error.code)),
                ),
            ]),
        ),
        P::AgentUpdate(update) => tool_post(fold, event, update),
        P::AgentPermission(permission) => {
            let rule = permission.rule.as_ref();
            let layer = rule.and_then(|rule| Some((rule.layer?, rule.index)));
            in_step(
                HookEventName::PermissionDecided,
                &permission.step_run_id,
                payload([
                    ("toolCallId", permission.tool_call_id.as_ref().map(|id| json!(id))),
                    ("decision", Some(json!(permission.decision))),
                    ("basis", rule.map(|rule| json!(rule.basis.as_str()))),
                    (
                        "rule",
                        layer.map(|(layer, index)| {
                            Json::Object(payload([
                                ("layer", Some(json!(layer.as_str()))),
                                ("index", index.map(|index| json!(index))),
                            ]))
                        }),
                    ),
                    // The hooks that made it stricter (#1938): ids and decisions only, as the payload
                    // takes them.
                    (
                        "hooks",
                        rule.and_then(|rule| rule.hooks.as_ref()).map(|hooks| {
                            hooks
                                .iter()
                                .map(|entry| json!({ "hookId": entry.hook_id, "decision": entry.decision.as_str() }))
                                .collect()
                        }),
                    ),
                ]),
            )
        }

        P::HumanRequested(requested) => {
            fold.request_kinds.insert(requested.request_id.clone(), requested.kind);
            let options: Json = requested
                .options
                .iter()
                .map(|option| json!({ "id": option.id, "label": option.label }))
                .collect();
            in_step(
                HookEventName::InputOpened,
                &requested.step_run_id,
                payload([
                    ("requestId", Some(json!(requested.request_id))),
                    ("kind", Some(json!(requested.kind.as_str()))),
                    ("question", Some(hook_text(&requested.question))),
                    ("options", Some(options)),
                ]),
            )
        }
        P::HumanAnswered(answered) => input_answered(
            fold,
            at,
            Answer {
                step_run_id: &answered.step_run_id,
                request_id: &answered.request_id,
                answer: &answered.answer,
                actor: answered.actor.as_ref(),
            },
        ),
        P::ContinuationRecorded(recorded) => match &recorded.decision {
            Some(decision) => input_answered(
                fold,
                at,
                Answer {
                    step_run_id: &decision.step_run_id,
                    request_id: &decision.request_id,
                    answer: &decision.answer,
                    actor: Some(&decision.actor),
                },
            ),
            None => Vec::new(),
        },
        P::RevisionRecorded(recorded) => match &recorded.decision {
            Some(decision) => input_answered(
                fold,
                at,
                Answer {
                    step_run_id: &decision.step_run_id,
                    request_id: &decision.request_id,
                    answer: &decision.answer,
                    actor: Some(&decision.actor),
                },
            ),
            None => Vec::new(),
        },

        P::ArtifactRecorded(recorded) => {
            let artifact = &recorded.artifact;
            in_step(
                HookEventName::ArtifactRecorded,
                &recorded.step_run_id,
                payload([
                    ("artifactId", Some(json!(artifact.id))),
                    ("kind", Some(json!(artifact.kind))),
                    ("name", Some(json!(artifact.name))),
                    ("size", Some(json!(artifact.size))),
                    ("digest", Some(json!(format!("sha256:{}", artifact.content_hash)))),
                ]),
            )
        }
        _ => Vec::new(),
    })
}

fn error_code(code: &str) -> Option<Json> {
    (!code.is_empty() && string::len(code) <= CODE_CHARS).then(|| json!(code))
}

fn run_finished(
    fold: &RunLifecycleFold,
    event: &OrreryEvent,
    status: &str,
    outcome: Json,
    error_code: Option<Json>,
) -> LifecycleEvent {
    // A log without its `run.created` has no duration; the event is then refused where it is checked.
    let duration = elapsed(fold.created_at.as_deref(), &event.at);
    lifecycle_event(
        HookEventName::RunFinished,
        &event.at,
        LifecycleEventIds::run(&event.run_id),
        payload([
            ("status", Some(json!(status))),
            ("outcome", Some(outcome)),
            ("errorCode", error_code),
            ("durationMs", duration.map(|ms| json!(ms))),
        ]),
    )
}

struct Answer<'a> {
    step_run_id: &'a str,
    request_id: &'a str,
    answer: &'a str,
    actor: Option<&'a MutationActor>,
}

fn input_answered(fold: &mut RunLifecycleFold, at: &str, answer: Answer<'_>) -> Vec<LifecycleEvent> {
    let Some(kind) = fold.request_kinds.get(answer.request_id).copied() else {
        return Vec::new();
    };
    if !fold.answered.insert(answer.request_id.to_owned()) {
        return Vec::new();
    }
    vec![lifecycle_event(
        HookEventName::InputAnswered,
        at,
        LifecycleEventIds::step(&fold.run_id, answer.step_run_id),
        payload([
            ("requestId", Some(json!(answer.request_id))),
            ("kind", Some(json!(kind.as_str()))),
            ("answer", Some(json!(answer.answer))),
            (
                "answeredByPrincipalId",
                answer.actor.map(|actor| json!(actor.principal_id)),
            ),
        ]),
    )]
}

fn tool_post(fold: &mut RunLifecycleFold, event: &OrreryEvent, payload_of: &AgentUpdate) -> Vec<LifecycleEvent> {
    let update = &payload_of.update;
    if update.kind != "tool_call" && update.kind != "tool_call_update" {
        return Vec::new();
    }
    let Some(tool_call_id) = &update.tool_call_id else {
        return Vec::new();
    };
    // Tool call ids are the agent's, unique within its session only.
    let key = (payload_of.session_id.clone(), tool_call_id.clone());
    let first = !fold.tool_calls.contains_key(&key);
    let call = fold.tool_calls.entry(key).or_insert_with(|| ToolCallState {
        first_at: event.at.clone(),
        title: None,
        kind: None,
        output: None,
        reported: false,
    });
    if update.title.is_some() {
        call.title.clone_from(&update.title);
    }
    if update.tool_kind.is_some() {
        call.kind.clone_from(&update.tool_kind);
    }
    if update.result.is_some() {
        call.output.clone_from(&update.result);
    }
    let Some(status @ ("completed" | "failed")) = update.status.as_deref() else {
        return Vec::new();
    };
    if call.reported {
        return Vec::new();
    }
    call.reported = true;
    let duration = if first {
        None
    } else {
        elapsed(Some(&call.first_at), &event.at)
    };
    let output = call.output.as_ref().filter(|body| !tool_body_truncated(body));
    vec![lifecycle_event(
        HookEventName::ToolPost,
        &event.at,
        LifecycleEventIds::step(&event.run_id, &payload_of.step_run_id),
        payload([
            ("toolCallId", Some(json!(tool_call_id))),
            ("kind", call.kind.as_ref().map(|kind| json!(kind))),
            ("title", Some(hook_text(call.title.as_deref().unwrap_or_default()))),
            ("status", Some(json!(status))),
            ("durationMs", duration.map(|ms| json!(ms))),
            (
                "output",
                output.map(|body| json!({ "length": body.length, "digest": format!("sha256:{}", sha256(&body.text)) })),
            ),
        ]),
    )]
}

/// `toolBodyTruncated`: whether the log kept only the start of the body.
fn tool_body_truncated(body: &ToolCallBody) -> bool {
    body.length > i64::try_from(string::len(&body.text)).unwrap_or(i64::MAX)
}

/// Milliseconds from `from` to `to` by Orrery's clock; `None` when either is not a time or time ran back.
fn elapsed(from: Option<&str>, to: &str) -> Option<i64> {
    let ms = date::parse(to)? - date::parse(from?)?;
    (0..=MAX_SAFE_INTEGER).contains(&ms).then_some(ms)
}
