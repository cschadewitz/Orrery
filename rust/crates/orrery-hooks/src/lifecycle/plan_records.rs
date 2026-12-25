//! The lifecycle bus (#1932, experimental flag `hooks`; docs/hooks.md): a plan journal record, mapped
//! to its `plan.changed` event.
//!
//! Every append to a plan's journal is one change to the plan, so every record yields exactly one
//! event, and from the record alone: no earlier record is needed. `change` is the record's type as
//! the journal spells it (`work-item.added`, `risk.updated`, `schedule.computed`, …), never a
//! translation, and `itemIds` are the ids of the plan's own items (work items, dependencies, risks,
//! decisions, linked requests) the record names. A change that names none, such as the plan's own
//! fields or a computed schedule, carries an empty list.

use orrery_base::json;
use orrery_model::{HookEventName, PlanEvent, PlanEventPayload};

use super::event::{LifecycleEvent, LifecycleEventIds, lifecycle_event, payload};

/// The ids of the plan items `event` names, in the order the record names them.
pub fn plan_item_ids(event: &PlanEvent) -> Vec<&str> {
    use PlanEventPayload as P;
    match &event.payload {
        P::RequestLinked(linked) => vec![&linked.request_id],
        P::WorkItemAdded(added) => vec![&added.work_item.id],
        P::WorkItemUpdated(updated) => vec![&updated.work_item_id],
        P::DependencyAdded(added) => vec![&added.dependency.id],
        P::DependencyResolved(resolved) => vec![&resolved.dependency_id],
        P::DependencyBound(bound) => vec![&bound.dependency_id, &bound.work_item_id],
        P::RiskRaised(raised) => vec![&raised.risk.id],
        P::RiskUpdated(updated) => vec![&updated.risk_id],
        P::DecisionOpened(opened) => vec![&opened.decision.id],
        P::DecisionUpdated(updated) => vec![&updated.decision_id],
        P::DecisionResolved(resolved) => vec![&resolved.decision_id],
        P::DispatchStarted(started) => vec![&started.work_item_id],
        P::DispatchFinished(finished) => vec![&finished.work_item_id],
        P::DispatchDeferred(deferred) => vec![&deferred.work_item_id],
        P::PlanCreated(_) | P::PlanUpdated(_) | P::SignalsRejected(_) | P::ScheduleComputed(_) => Vec::new(),
    }
}

/// The one `plan.changed` event a plan journal record yields.
pub fn map_plan_event(event: &PlanEvent) -> Vec<LifecycleEvent> {
    vec![lifecycle_event(
        HookEventName::PlanChanged,
        &event.at,
        LifecycleEventIds::none(),
        payload([
            ("planId", Some(json!(event.plan_id))),
            ("change", Some(json!(event.event_type().as_str()))),
            ("itemIds", Some(json!(plan_item_ids(event)))),
        ]),
    )]
}
