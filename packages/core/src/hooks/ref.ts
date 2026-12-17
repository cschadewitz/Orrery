/**
 * Hooks (#1933, experimental flag `hooks`; docs/hooks.md): where a declared hook comes from and the
 * reference that names it. A hook id is unique only within its scope's list, so a hook is named by
 * its scope, its source and its id: `daemon/<id>`, `workflow/<workflowId>/<id>` or
 * `node/<workflowId>/<nodeId>/<id>`. None of the parts can hold a `/` (hook ids are kebab-case,
 * workflow ids `[a-z0-9-]`, node ids `[A-Za-z0-9_-]`), so a reference reads back to one origin.
 * The source id is the reference without the hook id; it is part of the trust hash.
 */
import type { HookScope } from "./scope.js";

export type HookOrigin =
  | { readonly scope: "daemon" }
  | { readonly scope: "workflow"; readonly workflowId: string }
  | { readonly scope: "node"; readonly workflowId: string; readonly nodeId: string };

/** The source a hook is declared in: `daemon`, `workflow/<workflowId>` or `node/<workflowId>/<nodeId>`. */
export function hookSourceId(origin: HookOrigin): string {
  switch (origin.scope) {
    case "daemon":
      return "daemon";
    case "workflow":
      return `workflow/${origin.workflowId}`;
    case "node":
      return `node/${origin.workflowId}/${origin.nodeId}`;
  }
}

/** The reference that names hook `id` declared in `origin`. */
export function hookRef(origin: HookOrigin, id: string): string {
  return `${hookSourceId(origin)}/${id}`;
}

const PART = /^[A-Za-z0-9_-]+$/;

/** The origin and id a reference names, or `undefined` when it is not a hook reference. */
export function parseHookRef(ref: string): { origin: HookOrigin; id: string } | undefined {
  const parts = ref.split("/");
  if (!parts.every((part) => PART.test(part))) return undefined;
  const [scope, ...rest] = parts as [string, ...string[]];
  const expected: Readonly<Record<HookScope, number>> = { daemon: 1, workflow: 2, node: 3 };
  if (!Object.hasOwn(expected, scope) || rest.length !== expected[scope as HookScope]) return undefined;
  if (scope === "daemon") return { origin: { scope }, id: rest[0]! };
  if (scope === "workflow") return { origin: { scope, workflowId: rest[0]! }, id: rest[1]! };
  return { origin: { scope: "node", workflowId: rest[0]!, nodeId: rest[1]! }, id: rest[2]! };
}
