/**
 * Hooks (#2600, experimental flag `hooks`; docs/hooks.md "What `orrery serve` wires"): only
 * `orrery serve` asks an owner's hooks at a run's gates. Any other process that would drive a run
 * (`orrery run`, `submit`, `answer`, `resume`, `acp`, ...) refuses one with a gate hook it cannot
 * ask, as a gate whose hook cannot run counts as a refusal, rather than run it without the gate.
 *
 * A hook with `onFailure: continue` objects to nothing when it cannot be asked, here as at a gate.
 * A `memory.admitting` hook does not count: only the daemon admits what a run remembers.
 */
import {
  hookEvents,
  hookScopeSeesEvent,
  isHookGateEvent,
  OrreryError,
  runHooks,
  type DeclaredHook,
  type HooksConfig,
  type WorkflowDefinition,
} from "@orrery/core";
import { hookGlobMatches } from "./match.js";

/** Every node id of a graph, those of the graphs nested in its nodes included. */
function nodeIds(value: unknown, found: Set<string> = new Set()): Set<string> {
  if (Array.isArray(value)) for (const item of value) nodeIds(item, found);
  else if (value && typeof value === "object") {
    const nodes = (value as { nodes?: unknown }).nodes;
    if (nodes && typeof nodes === "object") for (const id of Object.keys(nodes)) found.add(id);
    for (const item of Object.values(value)) nodeIds(item, found);
  }
  return found;
}

function takes(wanted: unknown, values: Iterable<string>): boolean {
  if (wanted === undefined) return true;
  const patterns = (Array.isArray(wanted) ? wanted : [wanted]) as string[];
  for (const value of values) if (patterns.some((pattern) => hookGlobMatches(pattern, value))) return true;
  return false;
}

/**
 * The enabled hooks a run on `workflow` could meet at one of its gates. A matcher field known only
 * while the run goes on (a tool, an agent, a host) is taken to match.
 */
export function runGateHooks(
  config: { hooks?: HooksConfig | undefined },
  workflow: WorkflowDefinition,
): DeclaredHook[] {
  const nodes = nodeIds(workflow);
  return runHooks(config, workflow).filter(({ definition, origin }) => {
    if (definition.enabled === false || definition.onFailure === "continue") return false;
    const gates = hookEvents(definition).filter(
      (name) => isHookGateEvent(name) && name !== "memory.admitting" && hookScopeSeesEvent(origin.scope, name),
    );
    if (gates.length === 0) return false;
    const match = definition.match as { workflow?: unknown; node?: unknown } | undefined;
    return takes(match?.workflow, [workflow.id]) && takes(match?.node, nodes);
  });
}

/** What a process that cannot ask hooks refuses to drive a run on `workflow` with, or `undefined`. */
export function directRunHookRefusal(
  config: { hooks?: HooksConfig | undefined },
  workflow: WorkflowDefinition,
): OrreryError | undefined {
  const hooks = runGateHooks(config, workflow).map((hook) => hook.ref);
  if (hooks.length === 0) return undefined;
  return new OrreryError(
    "HOOK_REFUSED",
    `workflow ${workflow.id} has gate hooks (${hooks.join(", ")}), which only \`orrery serve\` can ask: ` +
      `start or resume it through the daemon, from the app or the dashboard.`,
    { workflowId: workflow.id, hooks },
  );
}
