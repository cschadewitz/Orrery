/**
 * The lifecycle bus (#1932, incubating flag `hooks`; docs/hooks.md): building one `LifecycleEvent`.
 *
 * Every mapper in this folder makes its events here, so each is spelled the one way the contract
 * (`LIFECYCLE_EVENT_SCHEMAS` in `@orrery/core`) says: `version`, `name`, `at`, the run and step ids
 * the event carries (`HOOK_EVENT_CONTEXT`), and the event's payload. A text field is cut to the
 * run log's bound (`HOOK_LIMITS.textChars`) the way the log cuts a tool body, keeping the length it
 * had. Nothing here redacts: building the envelope does that (#1936).
 */
import {
  HOOK_LIMITS,
  LIFECYCLE_EVENT_SCHEMAS,
  LIFECYCLE_EVENT_VERSION,
  type HookEventName,
  type HookGateEvent,
  type HookPayload,
  type HookText,
  type LifecycleEvent,
} from "@orrery/core";
import type { z } from "zod";

/** The lifecycle event of `E`, as its schema types it. */
export type LifecycleEventOf<E extends HookEventName> = z.infer<(typeof LIFECYCLE_EVENT_SCHEMAS)[E]>;

/** The run and step a lifecycle event belongs to, by id; present as `HOOK_EVENT_CONTEXT` says. */
export interface LifecycleEventIds {
  readonly runId?: string | undefined;
  readonly stepRunId?: string | undefined;
}

/** One lifecycle event of `name`. Its shape is checked where it is published (`checkLifecycleEvent`). */
export function lifecycleEvent<E extends HookEventName>(
  name: E,
  at: string,
  ids: LifecycleEventIds,
  payload: HookPayload<E>,
): LifecycleEvent {
  return {
    version: LIFECYCLE_EVENT_VERSION,
    name,
    at,
    ...(ids.runId === undefined ? {} : { runId: ids.runId }),
    ...(ids.stepRunId === undefined ? {} : { stepRunId: ids.stepRunId }),
    payload,
  };
}

/** The gate event a decision point asks about, typed by its name. */
export function gateEvent<E extends HookGateEvent>(
  name: E,
  at: string,
  ids: LifecycleEventIds,
  payload: HookPayload<E>,
): LifecycleEventOf<E> {
  return lifecycleEvent(name, at, ids, payload) as unknown as LifecycleEventOf<E>;
}

/** `text` cut to the run log's bound, with the length it had: the same cut `toolCallBody` makes. */
export function hookText(text: string): HookText {
  return {
    text: text.length > HOOK_LIMITS.textChars ? text.slice(0, HOOK_LIMITS.textChars) : text,
    length: text.length,
  };
}

/**
 * `event` parsed by its own schema, deeply frozen so consumers sharing it cannot change it for
 * one another; `undefined` when it is not a valid version 1 event of its name. A mapper bug or a
 * record the contract cannot carry is then refused here rather than handed on half right.
 */
export function checkLifecycleEvent(event: LifecycleEvent): LifecycleEvent | undefined {
  const schema = (LIFECYCLE_EVENT_SCHEMAS as Record<string, z.ZodType<LifecycleEvent> | undefined>)[event.name];
  const parsed = schema?.safeParse(event);
  return parsed?.success ? deepFreeze(parsed.data) : undefined;
}

function deepFreeze<T>(value: T): T {
  if (value && typeof value === "object" && !Object.isFrozen(value)) {
    Object.freeze(value);
    for (const child of Object.values(value)) deepFreeze(child);
  }
  return value;
}
