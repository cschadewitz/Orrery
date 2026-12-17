/**
 * Hooks (#1933, experimental flag `hooks`; docs/hooks.md): the hooks a run uses. A run is pinned to
 * the configuration generation it was admitted under and to one workflow definition, so its hooks
 * are that generation's daemon hooks plus that definition's workflow and node hooks, in scope
 * order (daemon, workflow, node) and declaration order within a scope. `hooks.sources` decides
 * which scopes count. A hook with `enabled: false` is listed: whoever runs hooks records it as
 * skipped. Nothing here reads the current configuration, so a later edit never reaches a run that
 * was admitted before it.
 */
import type { WorkflowDefinition } from "../model/workflow.js";
import { hookSources, type HooksConfig } from "./config.js";
import type { HookDefinition } from "./definition.js";
import { hookRef, hookSourceId, type HookOrigin } from "./ref.js";

/** One declared hook with where it comes from. */
export interface DeclaredHook {
  readonly origin: HookOrigin;
  /** `hookSourceId(origin)`. */
  readonly sourceId: string;
  /** `hookRef(origin, definition.id)`. */
  readonly ref: string;
  readonly definition: HookDefinition;
}

function declared(origin: HookOrigin, hooks: readonly HookDefinition[] | undefined): DeclaredHook[] {
  return (hooks ?? []).map((definition) => ({
    origin,
    sourceId: hookSourceId(origin),
    ref: hookRef(origin, definition.id),
    definition,
  }));
}

/** The daemon's hooks in a configuration, whatever `sources` says. */
export function daemonHooks(config: { hooks?: HooksConfig | undefined }): DeclaredHook[] {
  return declared({ scope: "daemon" }, config.hooks?.list);
}

/** A workflow definition's own hooks and those on its top-level nodes, whatever `sources` says. */
export function workflowHooks(workflow: WorkflowDefinition): DeclaredHook[] {
  return [
    ...declared({ scope: "workflow", workflowId: workflow.id }, workflow.hooks),
    ...Object.entries(workflow.nodes).flatMap(([nodeId, node]) =>
      declared({ scope: "node", workflowId: workflow.id, nodeId }, node.hooks),
    ),
  ];
}

/** The hooks a run admitted under `config` on `workflow` uses, by `hooks.sources`. */
export function runHooks(config: { hooks?: HooksConfig | undefined }, workflow: WorkflowDefinition): DeclaredHook[] {
  const sources = new Set(hookSources(config.hooks));
  return [...daemonHooks(config), ...workflowHooks(workflow)].filter((hook) => sources.has(hook.origin.scope));
}
