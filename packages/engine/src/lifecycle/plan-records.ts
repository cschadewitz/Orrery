/**
 * The lifecycle bus (#1932, experimental flag `hooks`; docs/hooks.md): a plan journal record, mapped
 * to its `plan.changed` event.
 *
 * Every append to a plan's journal is one change to the plan, so every record yields exactly one
 * event, and from the record alone: no earlier record is needed. `change` is the record's type as
 * the journal spells it (`work-item.added`, `risk.updated`, `schedule.computed`, …), never a
 * translation, and `itemIds` are the ids of the plan's own items (work items, dependencies, risks,
 * decisions, linked requests) the record names. A change that names none, such as the plan's own
 * fields or a computed schedule, carries an empty list.
 */
import type { LifecycleEvent, PlanEvent } from "@orrery/core";
import { lifecycleEvent } from "./event.js";

/** The ids of the plan items `event` names, in the order the record names them. */
export function planItemIds(event: PlanEvent): string[] {
  switch (event.type) {
    case "request.linked":
      return [event.payload.requestId];
    case "work-item.added":
      return [event.payload.workItem.id];
    case "work-item.updated":
      return [event.payload.workItemId];
    case "dependency.added":
      return [event.payload.dependency.id];
    case "dependency.resolved":
      return [event.payload.dependencyId];
    case "dependency.bound":
      return [event.payload.dependencyId, event.payload.workItemId];
    case "risk.raised":
      return [event.payload.risk.id];
    case "risk.updated":
      return [event.payload.riskId];
    case "decision.opened":
      return [event.payload.decision.id];
    case "decision.updated":
    case "decision.resolved":
      return [event.payload.decisionId];
    case "dispatch.started":
    case "dispatch.finished":
    case "dispatch.deferred":
      return [event.payload.workItemId];
    case "plan.created":
    case "plan.updated":
    case "signals.rejected":
    case "schedule.computed":
      return [];
  }
}

/** The one `plan.changed` event a plan journal record yields. */
export function mapPlanEvent(event: PlanEvent): LifecycleEvent[] {
  return [
    lifecycleEvent(
      "plan.changed",
      event.at,
      {},
      { planId: event.planId, change: event.type, itemIds: planItemIds(event) },
    ),
  ];
}
