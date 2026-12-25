//! Log event in, notification out. The one place that knows which `OrreryEvent` becomes which of the
//! folded push methods in `@orrery/protocol`, and it is a pure function of the event, so it can be
//! tested without a socket, a store or a clock.
//!
//! Purity is the point, not a convenience. A notification derived from the event alone costs nothing
//! per event and can never disagree with the log; a notification that read the store to enrich itself
//! would turn one append into a projection, which is exactly the cost the push channel exists to
//! avoid. What that rules out is `stale` - a lapsed lease is the absence of events, so no event stream
//! can announce it, and a client that cares re-reads `runs.list`. `subscriptions.ts` in the protocol
//! says the same thing from the wire side.
//!
//! `agent.update` events are *not* mapped here: they are coalesced over a 100 ms window by
//! `Subscription` (orrery-server's subscriptions.rs) and sent as one notification carrying many
//! updates. `event.appended` skips them for the same reason - the raw firehose would otherwise ship
//! every agent line twice.

use orrery_base::{Json, JsonObject, json};
use orrery_js::json;
use orrery_model::{ErrorInfo, OrreryEvent, OrreryEventPayload as Payload, RunStatus, StepStatus};
use orrery_protocol::envelope::NotificationMessage;
use orrery_protocol::status::{RunDisplayContext, display_status_for_run, display_status_for_step};
use orrery_protocol::subscriptions::{NotificationMethod, PlanChangeKind};

/// One notification, before it is put in an envelope.
#[derive(Clone, Debug, PartialEq)]
pub struct DaemonNotification {
    pub method: NotificationMethod,
    pub params: JsonObject,
}

impl DaemonNotification {
    /// `params` is a `json!` object.
    pub fn new(method: NotificationMethod, params: Json) -> Self {
        let params = match params {
            Json::Object(params) => params,
            _ => JsonObject::new(),
        };
        DaemonNotification { method, params }
    }

    pub fn into_message(self) -> NotificationMessage {
        NotificationMessage {
            method: self.method.as_str().to_owned(),
            params: Some(Json::Object(self.params)),
        }
    }

    /// `...(value ? { [key]: value } : {})`.
    fn with(mut self, key: &str, value: Option<impl Into<Json>>) -> Self {
        if let Some(value) = value {
            self.params.insert(key.to_owned(), value.into());
        }
        self
    }
}

/// The engine run status a `run.*` event puts the run into.
fn run_status(payload: &Payload) -> Option<RunStatus> {
    Some(match payload {
        Payload::RunCreated(_) => RunStatus::Created,
        Payload::RunStarted(_) | Payload::RunResumed(_) => RunStatus::Running,
        Payload::RunPaused(_) => RunStatus::Paused,
        Payload::RunCompleted(_) => RunStatus::Completed,
        Payload::RunFailed(_) => RunStatus::Failed,
        Payload::RunCancelled(_) => RunStatus::Cancelled,
        _ => return None,
    })
}

/// The step a `step.*` event moves, and the engine step status it puts it into.
fn step_status(payload: &Payload) -> Option<(&str, StepStatus)> {
    Some(match payload {
        Payload::StepScheduled(step) => (&step.step_run_id, StepStatus::Scheduled),
        Payload::StepStarted(step) => (&step.step_run_id, StepStatus::Running),
        Payload::StepWaiting(step) => (&step.step_run_id, StepStatus::Waiting),
        Payload::StepCompleted(step) => (&step.step_run_id, StepStatus::Completed),
        Payload::StepFailed(step) => (&step.step_run_id, StepStatus::Failed),
        Payload::StepCancelled(step) => (&step.step_run_id, StepStatus::Cancelled),
        Payload::StepSkipped(step) => (&step.step_run_id, StepStatus::Skipped),
        _ => return None,
    })
}

fn error_view(error: &ErrorInfo) -> Json {
    json!({ "code": error.code, "message": error.message })
}

fn said(text: Option<&String>) -> Option<&str> {
    text.map(String::as_str).filter(|text| !text.is_empty())
}

/// The folded notifications one event produces, in the order they should be sent. Most events produce
/// one (`event.appended`); a `run.*`, `step.*` or `human.*` event produces two, the folded one first so
/// a client that only listens for `step.changed` is never behind a client that also tails the raw log.
///
/// `agent.update` produces none - see the file header.
pub fn notifications_for(event: &OrreryEvent, subscription_id: &str) -> Vec<DaemonNotification> {
    // What every notification carries: where it came from and where in the log it sits.
    let at = |method| {
        DaemonNotification::new(
            method,
            json!({
                "subscriptionId": subscription_id,
                "runId": event.run_id,
                "seq": event.seq,
                "at": event.at,
            }),
        )
    };
    let answered = |request_id: &str, step_run_id: &str, answer: &str| {
        at(NotificationMethod::InputAnswered)
            .with("stepRunId", Some(step_run_id))
            .with("requestId", Some(request_id))
            .with("answer", Some(answer))
    };
    let event_type = event.payload.event_type().as_str();
    let mut out = Vec::new();

    if let Some(status) = run_status(&event.payload) {
        let outcome = match &event.payload {
            Payload::RunCompleted(completed) => Some(completed.outcome),
            _ => None,
        };
        let reason = match &event.payload {
            Payload::RunPaused(paused) => said(paused.reason.as_ref()),
            Payload::RunCancelled(cancelled) => said(cancelled.reason.as_ref()),
            _ => None,
        };
        let error = match &event.payload {
            Payload::RunFailed(failed) => Some(error_view(&failed.error)),
            _ => None,
        };
        let display = display_status_for_run(status, outcome, RunDisplayContext::default());
        out.push(
            at(NotificationMethod::RunChanged)
                .with("status", Some(display.as_str()))
                .with("event", Some(event_type))
                .with("outcome", outcome.map(|outcome| outcome.as_str()))
                .with("reason", reason)
                .with("error", error),
        );
    } else if let Some((step_run_id, status)) = step_status(&event.payload) {
        let waiting_on = match &event.payload {
            Payload::StepWaiting(waiting) => said(Some(&waiting.on)),
            _ => None,
        };
        let display = display_status_for_step(status, waiting_on);
        let mut changed = at(NotificationMethod::StepChanged)
            .with("stepRunId", Some(step_run_id))
            .with("status", Some(display.as_str()))
            .with("event", Some(event_type));
        // Only `step.scheduled` introduces the step; the rest name a step the client already has.
        if let Payload::StepScheduled(step) = &event.payload {
            changed = changed
                .with("nodeId", Some(step.node_id.as_str()))
                .with("nodeType", Some(step.node_type.as_str()))
                .with("attempt", Some(step.attempt))
                .with("iteration", step.iteration);
        }
        changed = changed.with("waitingOn", waiting_on);
        if let Payload::StepFailed(step) = &event.payload {
            changed = changed
                .with("willRetry", Some(step.will_retry))
                .with("error", Some(error_view(&step.error)));
        }
        out.push(changed);
    } else {
        match &event.payload {
            Payload::RevisionRecorded(recorded) => {
                if let Some(made) = &recorded.decision {
                    out.push(answered(&made.request_id, &made.step_run_id, &made.answer));
                }
            }
            Payload::ContinuationRecorded(recorded) => {
                if let Some(made) = &recorded.decision {
                    out.push(answered(&made.request_id, &made.step_run_id, &made.answer));
                }
            }
            Payload::HumanRequested(asked) => out.push(
                at(NotificationMethod::InputOpened)
                    .with("stepRunId", Some(asked.step_run_id.as_str()))
                    .with("requestId", Some(asked.request_id.as_str()))
                    .with("kind", Some(asked.kind.as_str()))
                    .with("question", Some(asked.question.as_str()))
                    // The whole `GateOption` (protocol 1.4). `GateOptionSchema` has already read a
                    // pre-#220 log's bare strings as `{ id: s, label: s }` by the time the event gets
                    // here, so an old log pushes the same shape as a new one.
                    .with("options", Some(json::to_value(&asked.options)))
                    // Whose turn is held open (protocol 1.6, #248), straight off the event - which is
                    // what keeps this function pure. `hostType` is deliberately not here: a host's
                    // transport is configuration, so `inputs.list` resolves it from the registry rather
                    // than a log freezing a stale copy. A workflow gate has no agent, and a permission
                    // ask recorded before the field existed has none either; both send nothing.
                    .with("agent", asked.agent.as_ref().map(json::to_value)),
            ),
            Payload::HumanAnswered(answer) => {
                out.push(answered(&answer.request_id, &answer.step_run_id, &answer.answer));
            }
            // Coalesced by the subscription, and deliberately absent from the raw stream too.
            Payload::AgentUpdate(_) => return out,
            _ => {}
        }
    }

    out.push(at(NotificationMethod::EventAppended).with("event", Some(json::to_value(event))));
    out
}

/// Which areas of the plan surface one journal entry made stale.
///
/// A fold of the entry's `type` and nothing else - the same purity rule as [`notifications_for`], and
/// for a stronger reason here: the schedule is a projection of the whole plan, so a push that computed
/// one would make every plan write pay for every subscriber. A client is told *what kind of thing*
/// moved and re-reads the one list it is showing.
///
/// It is deliberately coarse. Almost everything touches `schedule`, because almost everything does: a
/// work item's status, a dependency resolving, a risk being accepted and a decision being made each
/// change what may run now. `journal` is on every entry, since every entry is one. An entry type this
/// daemon does not know still yields `["journal"]` rather than nothing, so a newer engine's event still
/// wakes a timeline.
pub fn plan_change_kinds_for(entry_type: &str) -> &'static [PlanChangeKind] {
    use PlanChangeKind::{Decisions, Dependencies, Items, Journal, Risks, Schedule};
    match entry_type {
        "work-item.added" | "work-item.updated" | "dispatch.started" | "dispatch.finished" | "dispatch.deferred" => {
            &[Items, Schedule, Journal]
        }
        "dependency.added" | "dependency.resolved" | "dependency.bound" => &[Dependencies, Schedule, Journal],
        "risk.raised" | "risk.updated" => &[Risks, Schedule, Journal],
        "decision.opened" | "decision.updated" | "decision.resolved" => &[Decisions, Schedule, Journal],
        "schedule.computed" => &[Schedule, Journal],
        // `plan.created`, `plan.updated`, `request.linked`, `signals.rejected`, and anything a newer
        // engine writes: the journal moved and nothing else is claimed.
        _ => &[Journal],
    }
}

/// Whether a subscription that asked for `methods` wants this one. Empty or absent: all of them.
pub fn wants(methods: Option<&[NotificationMethod]>, method: NotificationMethod) -> bool {
    methods.is_none_or(|methods| methods.is_empty() || methods.contains(&method))
}
