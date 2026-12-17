/**
 * Hooks (#1950, experimental flag `hooks`; docs/hooks.md): the event catalogue. Every name a hook
 * may name, whether it is a gate (a hook may make Orrery's decision there stricter) or an observe
 * event (a hook is told afterwards and decides nothing), which gates the owner may not relax, and
 * which run and step context each event carries. Names under the reserved prefixes belong to
 * other workstreams and are published by them; until then no hook may name them.
 */
import { z } from "zod";
import { HOOK_TIMEOUT_SECONDS } from "./limits.js";

/** The gates, in the order Orrery reaches them in a run. */
export const HOOK_GATE_EVENTS = [
  "run.admit",
  "step.pre",
  "prompt.pre",
  "tool.pre",
  "permission.request",
  "step.completing",
  "memory.admitting",
] as const;
export type HookGateEvent = (typeof HOOK_GATE_EVENTS)[number];

/** The observe events. A hook on one of these never blocks or changes anything. */
export const HOOK_OBSERVE_EVENTS = [
  "run.started",
  "run.paused",
  "run.resumed",
  "run.finished",
  "step.started",
  "step.waiting",
  "step.finished",
  "node.transition",
  "agent.session.opened",
  "agent.session.closed",
  "tool.post",
  "permission.decided",
  "input.opened",
  "input.answered",
  "artifact.recorded",
  "plan.changed",
  "memory.changed",
  "remote.changed",
  "config.applied",
  "daemon.started",
  "daemon.stopping",
] as const;
export type HookObserveEvent = (typeof HOOK_OBSERVE_EVENTS)[number];

export const HOOK_EVENTS = [...HOOK_GATE_EVENTS, ...HOOK_OBSERVE_EVENTS] as const;
export type HookEventName = (typeof HOOK_EVENTS)[number];

/**
 * The gates whose failure outcome the owner cannot change (`onFailure` is refused on them):
 * the two that decide tool calls.
 */
export const HOOK_FIXED_EVENTS = ["tool.pre", "permission.request"] as const satisfies readonly HookGateEvent[];

/**
 * Prefixes held for events other workstreams publish on the same lifecycle stream: peer
 * collaboration (#1853), the coordinator (#1875) and feedback triggers (`intake.`, `effect.`).
 * All will be observe-only. No name under them is in `HOOK_EVENTS` until its owner adds it.
 */
export const RESERVED_LIFECYCLE_EVENT_PREFIXES = ["peer.", "coordinator.", "intake.", "effect."] as const;

/** The reserved names already chosen by their owners (docs/hooks.md, "Reserved names"). */
export const RESERVED_LIFECYCLE_EVENT_NAMES = [
  "peer.message.admitted",
  "peer.message.delivered",
  "coordinator.action.proposed",
  "coordinator.action.decided",
  "intake.accepted",
  "effect.settled",
] as const;

/** Whether `name` is under a reserved prefix. */
export function isReservedLifecycleEventName(name: string): boolean {
  return RESERVED_LIFECYCLE_EVENT_PREFIXES.some((prefix) => name.startsWith(prefix));
}

const GATES: ReadonlySet<string> = new Set(HOOK_GATE_EVENTS);
const FIXED: ReadonlySet<string> = new Set(HOOK_FIXED_EVENTS);

export function isHookGateEvent(name: HookEventName): name is HookGateEvent {
  return GATES.has(name);
}

export function isHookFixedEvent(name: HookEventName): name is (typeof HOOK_FIXED_EVENTS)[number] {
  return FIXED.has(name);
}

const EVENTS: ReadonlySet<unknown> = new Set(HOOK_EVENTS);

/** Why `input` is not a hook event name. */
export function hookEventNameProblem(input: unknown): string {
  return typeof input === "string" && isReservedLifecycleEventName(input)
    ? `"${input}" is reserved for another feature's events and is not published yet`
    : `not a hook event; one of: ${HOOK_EVENTS.join(", ")}`;
}

/** A hook event name. A reserved or unknown name is refused, and the message says which. */
export const HookEventNameSchema = z.enum(HOOK_EVENTS, { error: (issue) => hookEventNameProblem(issue.input) });

/** One event name or a non-empty list of them, as a hook's `event` field takes it. */
export const HookEventsSchema = z.union([HookEventNameSchema, z.array(HookEventNameSchema).min(1)], {
  error: (issue) => {
    const names: unknown[] = Array.isArray(issue.input) ? issue.input : [issue.input];
    const bad = names.find((name) => !EVENTS.has(name));
    return bad === undefined ? undefined : hookEventNameProblem(bad);
  },
});

/** The timeout bounds for a hook on `event`, in whole seconds. */
export function hookTimeoutSeconds(event: HookEventName): { readonly default: number; readonly max: number } {
  if (isHookFixedEvent(event)) return HOOK_TIMEOUT_SECONDS.security;
  return isHookGateEvent(event) ? HOOK_TIMEOUT_SECONDS.gate : HOOK_TIMEOUT_SECONDS.observe;
}

/** Whether an event always, sometimes or never happens inside a run, and inside one step of it. */
export type HookContextPresence = "required" | "optional" | "absent";

/**
 * Which context each event carries: `run` and `step` in its envelope, `runId` and `stepRunId` in
 * its lifecycle event. `optional` is for events that happen both inside a run and outside one.
 */
export const HOOK_EVENT_CONTEXT: Readonly<
  Record<HookEventName, { readonly run: HookContextPresence; readonly step: HookContextPresence }>
> = {
  "run.admit": { run: "required", step: "absent" },
  "step.pre": { run: "required", step: "required" },
  "prompt.pre": { run: "required", step: "required" },
  "tool.pre": { run: "required", step: "required" },
  "permission.request": { run: "required", step: "required" },
  "step.completing": { run: "required", step: "required" },
  "memory.admitting": { run: "optional", step: "optional" },
  "run.started": { run: "required", step: "absent" },
  "run.paused": { run: "required", step: "absent" },
  "run.resumed": { run: "required", step: "absent" },
  "run.finished": { run: "required", step: "absent" },
  "step.started": { run: "required", step: "required" },
  "step.waiting": { run: "required", step: "required" },
  "step.finished": { run: "required", step: "required" },
  "node.transition": { run: "required", step: "absent" },
  "agent.session.opened": { run: "required", step: "required" },
  "agent.session.closed": { run: "required", step: "required" },
  "tool.post": { run: "required", step: "required" },
  "permission.decided": { run: "required", step: "required" },
  "input.opened": { run: "required", step: "required" },
  "input.answered": { run: "required", step: "required" },
  "artifact.recorded": { run: "required", step: "required" },
  "plan.changed": { run: "absent", step: "absent" },
  "memory.changed": { run: "absent", step: "absent" },
  "remote.changed": { run: "optional", step: "optional" },
  "config.applied": { run: "absent", step: "absent" },
  "daemon.started": { run: "absent", step: "absent" },
  "daemon.stopping": { run: "absent", step: "absent" },
};
