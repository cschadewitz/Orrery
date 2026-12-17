/**
 * Hooks (#1937, experimental flag `hooks`; docs/hooks.md "Matchers"): whether a hook's matcher, and
 * its scope, take one occurrence of an observe event. The matcher's schema (`hookMatchSchema`) was
 * checked when the definition was loaded; this evaluates it.
 *
 * - A field takes one pattern or a list of them; any may match. Every field given must match.
 * - A pattern is exact, with `*` for any run of characters, including none. It is evaluated by
 *   finding its literal parts in order, never as a regular expression, so it cannot backtrack.
 * - A field whose value the event does not carry (a `tool.post` that names no tool) does not
 *   match a pattern.
 * - `workflow`, `node`, `nodeType`, `agent` and `host` come from the run and step the event
 *   belongs to (the envelope's context); `plan` is `planId`, `remote` is `remoteId`; every other
 *   field is the payload's field of the same name.
 * - Scope: a workflow's hook sees only that workflow's runs, a node's hook only that node's steps.
 */
import { hookEvents, hookScopeSeesEvent, type DeclaredHook, type HookEventName } from "@orrery/core";
import type { HookEnvelopeContext } from "./envelope.js";

/** The run and step an event happened in, as far as matching needs them. */
export type HookMatchContext = HookEnvelopeContext["run"];

const CONTEXT_FIELDS: Readonly<Record<string, (context: HookMatchContext) => string | undefined>> = {
  workflow: (context) => context?.run.workflowId,
  node: (context) => context?.step?.nodeId,
  nodeType: (context) => context?.step?.nodeType,
  agent: (context) => context?.step?.agentId,
  host: (context) => context?.step?.hostId,
};
const PAYLOAD_FIELDS: Readonly<Record<string, string>> = { plan: "planId", remote: "remoteId" };

/** Whether `value` is matched by `pattern`, `*` standing for any run of characters. */
export function hookGlobMatches(pattern: string, value: string): boolean {
  const parts = pattern.split("*");
  if (parts.length === 1) return pattern === value;
  const first = parts[0]!;
  const last = parts[parts.length - 1]!;
  if (value.length < first.length + last.length || !value.startsWith(first) || !value.endsWith(last)) return false;
  const end = value.length - last.length;
  let at = first.length;
  for (const part of parts.slice(1, -1)) {
    const found = value.indexOf(part, at);
    if (found < 0 || found + part.length > end) return false;
    at = found + part.length;
  }
  return true;
}

function fieldValue(
  field: string,
  payload: Readonly<Record<string, unknown>>,
  context: HookMatchContext,
): string | boolean | undefined {
  const fromContext = CONTEXT_FIELDS[field];
  if (fromContext) return fromContext(context);
  const value = payload[PAYLOAD_FIELDS[field] ?? field];
  return typeof value === "string" || typeof value === "boolean" ? value : undefined;
}

/** Whether `hook` takes this occurrence of `event`: its event list, its scope and its matcher. */
export function hookMatches(
  hook: DeclaredHook,
  event: { readonly name: HookEventName; readonly payload: object },
  context: HookMatchContext,
): boolean {
  if (!hookEvents(hook.definition).includes(event.name)) return false;
  const origin = hook.origin;
  if (!hookScopeSeesEvent(origin.scope, event.name)) return false;
  if (origin.scope !== "daemon" && context?.run.workflowId !== origin.workflowId) return false;
  if (origin.scope === "node" && context?.step?.nodeId !== origin.nodeId) return false;
  const payload = event.payload as Readonly<Record<string, unknown>>;
  for (const [field, wanted] of Object.entries(hook.definition.match ?? {})) {
    if (wanted === undefined) continue;
    const value = fieldValue(field, payload, context);
    if (value === undefined) return false;
    const patterns: readonly unknown[] = Array.isArray(wanted) ? wanted : [wanted];
    const matched = patterns.some((pattern) =>
      typeof value === "boolean" ? pattern === value : typeof pattern === "string" && hookGlobMatches(pattern, value),
    );
    if (!matched) return false;
  }
  return true;
}
