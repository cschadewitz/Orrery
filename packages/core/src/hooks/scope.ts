/**
 * Hooks (#1933, experimental flag `hooks`; docs/hooks.md): the scopes a hook is declared in and the
 * list each scope holds. A daemon hook (`hooks.list` in `orrery.config.yaml`) may name any event.
 * A workflow's hooks (`hooks:` at the top of a workflow file) see only that workflow's runs, so
 * they may name only events that happen inside a run; a node's hooks (`hooks:` on a node) see
 * only that node's steps, so they may name only events that happen inside a step. A hook naming
 * an event its scope never sees would never run, so it is refused rather than kept silent. For the
 * same reason a workflow or node hook may not match on `workflow`, and a node hook not on `node`:
 * its scope already decides them. Ids are unique within one scope's list.
 *
 * Repository files (`<repo>/.orrery/hooks.yaml`, the `repo` source) are a later scope and are
 * refused until they are built.
 */
import { z } from "zod";
import { HookDefinitionSchema, type HookDefinition } from "./definition.js";
import { HOOK_EVENT_CONTEXT, type HookEventName } from "./events.js";

/** Where a hook is declared, in the order their hooks run. */
export const HOOK_SCOPES = ["daemon", "workflow", "node"] as const;
export type HookScope = (typeof HOOK_SCOPES)[number];

/** Whether a hook declared in `scope` can ever see `event`. */
export function hookScopeSeesEvent(scope: HookScope, event: HookEventName): boolean {
  if (scope === "workflow") return HOOK_EVENT_CONTEXT[event].run !== "absent";
  if (scope === "node") return HOOK_EVENT_CONTEXT[event].step !== "absent";
  return true;
}

/** The matcher fields a hook in `scope` may not set, because the scope fixes them. */
export const HOOK_SCOPE_FIXED_MATCH_FIELDS: Readonly<Record<HookScope, readonly string[]>> = {
  daemon: [],
  workflow: ["workflow"],
  node: ["workflow", "node"],
};

/** One scope's hooks: definitions with ids unique in the list, each able to run in `scope`. */
export function hookListSchema(scope: HookScope) {
  return z.array(HookDefinitionSchema).superRefine((hooks, ctx) => {
    const seen = new Set<string>();
    hooks.forEach((hook, index) => {
      if (seen.has(hook.id))
        ctx.addIssue({ code: "custom", path: [index, "id"], message: `hook id ${hook.id} is used twice in this list` });
      seen.add(hook.id);
      for (const event of hookEvents(hook))
        if (!hookScopeSeesEvent(scope, event))
          ctx.addIssue({
            code: "custom",
            path: [index, "event"],
            message:
              scope === "workflow"
                ? `${event} happens outside any run, so a workflow's hook never sees it; declare it in the daemon's configuration`
                : `${event} happens outside any step, so a node's hook never sees it; declare it on the workflow or in the daemon's configuration`,
          });
      for (const field of HOOK_SCOPE_FIXED_MATCH_FIELDS[scope])
        if (hook.match !== undefined && Object.hasOwn(hook.match, field))
          ctx.addIssue({
            code: "custom",
            path: [index, "match", field],
            message: `a ${scope}'s hook already matches only its own ${field}`,
          });
    });
  });
}

/** The events a definition names, as a list. */
export function hookEvents(hook: Pick<HookDefinition, "event">): readonly HookEventName[] {
  return Array.isArray(hook.event) ? hook.event : [hook.event];
}
