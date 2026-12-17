/**
 * Hooks (#1950, experimental flag `hooks`; docs/hooks.md): the lifecycle event, version 1. This is
 * what the lifecycle stream carries (#1932): one typed record per occurrence of a catalogue event,
 * with the run and step it belongs to by id and the same payload a hook's envelope carries. Hooks
 * consume it, and so may other features; names under the reserved prefixes
 * (`RESERVED_LIFECYCLE_EVENT_PREFIXES`) are theirs to add.
 *
 * The union is versioned: `version` is part of every member, and a change to what a name means
 * is a new version beside this one, never an edit to it. Adding an observe event is an addition
 * to version 1. Payload text is not yet bounded or redacted here; building the envelope does both.
 */
import { z } from "zod";
import { HOOK_EVENT_CONTEXT, HOOK_EVENTS, type HookContextPresence, type HookEventName } from "./events.js";
import { HOOK_PAYLOAD_SCHEMAS } from "./payloads.js";

export const LIFECYCLE_EVENT_VERSION = 1;

const id = z.string().min(1);

const reference = (presence: HookContextPresence) =>
  presence === "required" ? id : presence === "optional" ? id.optional() : undefined;

const lifecycleEvent = <E extends HookEventName>(name: E) => {
  const runId = reference(HOOK_EVENT_CONTEXT[name].run);
  const stepRunId = reference(HOOK_EVENT_CONTEXT[name].step);
  return z.strictObject({
    version: z.literal(LIFECYCLE_EVENT_VERSION),
    name: z.literal(name),
    /** When it happened, by Orrery's clock. */
    at: z.string().datetime({ offset: true }),
    ...(runId ? { runId } : {}),
    ...(stepRunId ? { stepRunId } : {}),
    payload: HOOK_PAYLOAD_SCHEMAS[name],
  });
};

/** One lifecycle event schema per catalogue event. */
export const LIFECYCLE_EVENT_SCHEMAS = Object.fromEntries(HOOK_EVENTS.map((name) => [name, lifecycleEvent(name)])) as {
  readonly [E in HookEventName]: ReturnType<typeof lifecycleEvent<E>>;
};

/** Any lifecycle event. Only version 1 exists. */
export const LifecycleEventSchema = z.discriminatedUnion(
  "name",
  HOOK_EVENTS.map((name) => LIFECYCLE_EVENT_SCHEMAS[name]) as unknown as [
    ReturnType<typeof lifecycleEvent<HookEventName>>,
    ...ReturnType<typeof lifecycleEvent<HookEventName>>[],
  ],
);
export type LifecycleEvent = z.infer<typeof LifecycleEventSchema>;
