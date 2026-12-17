/**
 * Hooks (#1950, experimental flag `hooks`; docs/hooks.md): matchers, per event.
 *
 * A matcher narrows which occurrences of an event a hook sees. Each event has its own fields, and
 * a field the event does not have is a validation error, not ignored. A field's value is one
 * pattern or a non-empty list of them (any may match). A pattern is an exact string in which `*`
 * stands for any run of characters, including none; every other character stands for itself.
 * There are no regular expressions: the characters that give a regular expression its meaning
 * (`\ ^ $ | ? + ( ) [ ] { }`) are refused, so a regular expression is a validation error rather
 * than a pattern that silently matches nothing. `.` is allowed because names contain it, and is
 * literal: `.*` here means a dot followed by anything. A glob cannot backtrack, which matters
 * for a matcher evaluated on every tool call. Fields whose values come from a fixed set take
 * those values exactly, without `*`.
 */
import { z } from "zod";
import { RunOutcomeSchema } from "../model/run.js";
import { HOOK_EVENTS, type HookEventName } from "./events.js";
import { HOOK_LIMITS } from "./limits.js";
import {
  HookInputKindSchema,
  HookMemoryKindSchema,
  HookMemoryOwnerSchema,
  HookMemoryPlaceSchema,
  HookPermissionBasisSchema,
  HookRemoteStateSchema,
  HookRunOriginSchema,
  HookStepEndSchema,
  HookToolEndSchema,
} from "./payloads.js";

/** The characters that would make a pattern a regular expression. */
const REGEX_SYNTAX = /[\\^$|?+()[\]{}]/;

/** One pattern: an exact string with `*` as its only wildcard. */
export const HookMatchPatternSchema = z
  .string()
  .min(1)
  .max(HOOK_LIMITS.matchPatternChars)
  .refine((pattern) => !REGEX_SYNTAX.test(pattern), {
    error: "a matcher is an exact string or a * glob; regular expressions are not supported",
  });

const list = <T extends z.ZodType>(item: T) => z.array(item).min(1).max(HOOK_LIMITS.matchListEntries);

/** A pattern field: one pattern or a list of them. */
export const HookMatchValueSchema = z.union([HookMatchPatternSchema, list(HookMatchPatternSchema)]);
export type HookMatchValue = z.infer<typeof HookMatchValueSchema>;

/** A field over a fixed set: one value or a list of them, exactly. */
const oneOf = <T extends z.ZodType>(values: T) => z.union([values, list(values)]).optional();

const pattern = HookMatchValueSchema.optional();
const step = { workflow: pattern, node: pattern, nodeType: pattern, agent: pattern, host: pattern };
const toolCall = { tool: pattern, kind: pattern, agent: pattern, workflow: pattern, node: pattern };
const run = { workflow: pattern };
const stepOutcome = { workflow: pattern, node: pattern };
const none = {};

const fields = {
  "run.admit": { workflow: pattern, origin: oneOf(HookRunOriginSchema) },
  "step.pre": step,
  "prompt.pre": { ...step, followUp: z.boolean().optional() },
  "tool.pre": { ...toolCall, decision: oneOf(z.enum(["allow", "ask"])) },
  "permission.request": toolCall,
  "step.completing": { workflow: pattern, node: pattern, agent: pattern, artifactKind: pattern },
  "memory.admitting": {
    kind: oneOf(HookMemoryKindSchema),
    owner: oneOf(HookMemoryOwnerSchema),
    place: oneOf(HookMemoryPlaceSchema),
  },
  "run.started": run,
  "run.paused": run,
  "run.resumed": run,
  "run.finished": { ...run, outcome: oneOf(RunOutcomeSchema) },
  "step.started": stepOutcome,
  "step.waiting": stepOutcome,
  "step.finished": { ...stepOutcome, status: oneOf(HookStepEndSchema) },
  "node.transition": { workflow: pattern, from: pattern, to: pattern },
  "agent.session.opened": { agent: pattern, host: pattern },
  "agent.session.closed": { agent: pattern, host: pattern },
  "tool.post": { tool: pattern, kind: pattern, status: oneOf(HookToolEndSchema) },
  "permission.decided": { decision: pattern, basis: oneOf(HookPermissionBasisSchema) },
  "input.opened": { kind: oneOf(HookInputKindSchema) },
  "input.answered": { kind: oneOf(HookInputKindSchema) },
  "artifact.recorded": { kind: pattern, name: pattern },
  "plan.changed": { plan: pattern, change: pattern },
  "memory.changed": { change: pattern },
  "remote.changed": { remote: pattern, state: oneOf(HookRemoteStateSchema) },
  "config.applied": none,
  "daemon.started": none,
  "daemon.stopping": none,
} satisfies Record<HookEventName, z.ZodRawShape>;

/** Each event's matcher. An empty matcher, or none, matches every occurrence. */
export const HOOK_MATCH_SCHEMAS = Object.fromEntries(
  HOOK_EVENTS.map((event) => [event, z.strictObject(fields[event])]),
) as { readonly [E in HookEventName]: z.ZodObject<(typeof fields)[E], z.core.$strict> };

export type HookMatch<E extends HookEventName> = z.infer<(typeof HOOK_MATCH_SCHEMAS)[E]>;

/** The schema for `event`'s matcher. */
export function hookMatchSchema<E extends HookEventName>(event: E): (typeof HOOK_MATCH_SCHEMAS)[E] {
  return HOOK_MATCH_SCHEMAS[event];
}
