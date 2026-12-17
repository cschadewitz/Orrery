/**
 * Hooks (#1933, experimental flag `hooks`; docs/hooks.md): how a file that holds hooks is refused,
 * rather than read without them, by a release that does not run hooks. That is a release from
 * before hooks, and this release while the `hooks` flag is off.
 *
 * - **Configuration.** `orrery.config.yaml` with `hooks:` declares `version: 3`
 *   (`CONFIG_HOOKS_VERSION` in `config.ts`). Releases without hooks accept only versions 1 and 2,
 *   so they refuse the file, as releases before 0.8 refuse `version: 2` for command rules.
 * - **Workflows.** Releases without hooks parse a workflow with a schema that drops keys it does
 *   not know, so `hooks:` would vanish. The only objects at the top of a workflow that every
 *   release since 0.8.0 parses strictly are `capabilities` and `inputSchema`, and `inputSchema`
 *   changes how a launch is checked. So a workflow with hooks carries the marker
 *   `capabilities: { hooks: true }`, which those releases refuse as an unknown key. Capability
 *   resolution reads only `capabilities.mcpServers` and `capabilities.skills`, so the marker
 *   changes nothing else.
 * - **The flag off.** This release refuses a configuration that has `hooks:` or `version: 3`,
 *   and a workflow that has hooks or the marker, naming the flag.
 *
 * Hooks are allowed on a workflow and on its top-level nodes; on a node inside an inline graph
 * (a loop's or parallel branch's `graph`) they are refused until the runtime defines which run's
 * hooks those are. The workflow schema takes any list under `hooks:` and this module checks each
 * against its scope (`hookListSchema`), so every issue keeps its path inside a node.
 */
import { featureEnabled } from "../features.js";
import type { NodeDef, SubworkflowRef, WorkflowDefinition, WorkflowGraph } from "../model/workflow.js";
import { hookListSchema, type HookScope } from "./scope.js";

/** The experimental flag hooks are behind. */
export const HOOKS_FLAG = "hooks";

/**
 * Whether hooks are on. Without `optIns`: in this process, which the owner opted into
 * (`experimental: { hooks: true }` in the configuration it started with) or `ORRERY_EXPERIMENTAL`
 * names. With `optIns`, a configuration's own opt-ins: whether a process started with that file
 * would run hooks, which is its opt-ins and the environment only, never the opt-in of the
 * configuration this process happens to be running. A file is checked that way, so one saved now
 * is one the next start accepts (a change to `experimental:` waits for a restart).
 */
export function hooksEnabled(optIns?: Readonly<Record<string, boolean>>): boolean {
  return optIns === undefined ? featureEnabled(HOOKS_FLAG) : featureEnabled(HOOKS_FLAG, { optIns });
}

/** How the owner turns hooks on, for a refusal while they are off. */
export const HOOKS_OPT_IN = `opt in with \`experimental: { ${HOOKS_FLAG}: true }\` in orrery.config.yaml (or ORRERY_EXPERIMENTAL=${HOOKS_FLAG})`;

/** What a runner, gate or command refuses with while hooks are off in its process. */
export const HOOKS_OFF_MESSAGE = `hooks are off: they are experimental; ${HOOKS_OPT_IN}`;

/** What a file that holds hooks is refused with while the flag is off. */
export const HOOKS_FLAG_OFF_MESSAGE = `hooks are experimental and off here (${HOOKS_OPT_IN}); a file that declares them is refused rather than run without them`;

export interface WorkflowHookIssue {
  readonly path: readonly (string | number)[];
  readonly message: string;
}

/**
 * Why `workflow`'s hooks or marker cannot be read by this process, if they cannot: the flag, the
 * marker, hooks inside inline graphs, and each list against its scope's schema.
 */
export function workflowHookIssues(workflow: WorkflowDefinition, enabled = hooksEnabled()): WorkflowHookIssue[] {
  const marked = workflow.capabilities?.hooks !== undefined;
  const declaring: (string | number)[][] = [
    ...(workflow.hooks !== undefined ? [["hooks"]] : []),
    ...Object.entries(workflow.nodes)
      .filter(([, node]) => node.hooks !== undefined)
      .map(([id]) => ["nodes", id, "hooks"]),
  ];
  const nested = nestedHooks(workflow, []);
  if (!enabled)
    return [...(marked ? [["capabilities", "hooks"]] : []), ...declaring, ...nested].map((path) => ({
      path,
      message: HOOKS_FLAG_OFF_MESSAGE,
    }));
  const issues: WorkflowHookIssue[] = nested.map((path) => ({
    path,
    message:
      "hooks on a node inside an inline graph are not supported; declare them on the workflow or a top-level node",
  }));
  if (declaring.length && !marked)
    issues.push({
      path: ["capabilities", "hooks"],
      message:
        "a workflow with hooks needs capabilities: { hooks: true }, so releases without hooks refuse it rather than run it without them",
    });
  const check = (scope: HookScope, at: (string | number)[], list: unknown) => {
    const parsed = hookListSchema(scope).safeParse(list);
    if (!parsed.success)
      for (const issue of parsed.error.issues)
        issues.push({ path: [...at, ...(issue.path as (string | number)[])], message: issue.message });
  };
  if (workflow.hooks !== undefined) check("workflow", ["hooks"], workflow.hooks);
  for (const [id, node] of Object.entries(workflow.nodes))
    if (node.hooks !== undefined) check("node", ["nodes", id, "hooks"], node.hooks);
  return issues;
}

/** The paths of hooks on nodes inside `graph`'s inline graphs. */
function nestedHooks(graph: WorkflowGraph, at: (string | number)[]): (string | number)[][] {
  return Object.entries(graph.nodes).flatMap(([id, node]) =>
    inlineGraphs(node).flatMap(({ path, graph: inner }) => {
      const here = [...at, "nodes", id, ...path];
      return [
        ...Object.entries(inner.nodes)
          .filter(([, child]) => child.hooks !== undefined)
          .map(([childId]) => [...here, "nodes", childId, "hooks"]),
        ...nestedHooks(inner, here),
      ];
    }),
  );
}

function inlineGraphs(node: NodeDef): { path: (string | number)[]; graph: WorkflowGraph }[] {
  const ref = (path: (string | number)[], value: SubworkflowRef | undefined) =>
    value && "graph" in value ? [{ path, graph: value.graph }] : [];
  if (node.type === "loop") return ref(["body", "graph"], node.body);
  if (node.type === "parallel")
    return [
      ...Object.entries(node.branches ?? {}).flatMap(([name, value]) => ref(["branches", name, "graph"], value)),
      ...ref(["forEach", "body", "graph"], node.forEach?.body),
    ];
  return [];
}
