/**
 * Hooks (#1933, experimental flag `hooks`; docs/hooks.md): the checks on hooks that need more than
 * one file or the file system, run wherever definitions are loaded (a configuration generation is
 * prepared, `orrery validate`). The schemas have already checked each file on its own:
 *
 * - a workflow's and its nodes' secret references against the configuration's `secrets`
 *   (`hookSecretIssues`; the daemon's own are checked by `OrreryConfigSchema`);
 * - every command hook's program and absolute interpreter against the directories agents can
 *   write (`hookProgramLocationIssues`);
 * - a workflow's and its nodes' `http` hook URLs against the configuration's
 *   `hooks.http.allowedUrls` (`hookHttpUrlRefusal`, #1942; the daemon's own are checked by
 *   `OrreryConfigSchema`);
 * - a workflow's and its nodes' `mcp` hook servers against the capability catalog
 *   (`hookMcpServerIssue`, #1943; the daemon's own are checked by `OrreryConfigSchema`).
 *
 * Paths are written as `hooks.list[2].command.program` for the daemon's hooks and
 * `workflows.<id>.hooks[0]…` or `workflows.<id>.nodes.<node>.hooks[0]…` for a workflow's.
 */
import type { OrreryConfig } from "../config.js";
import type { WorkflowDefinition } from "../model/workflow.js";
import type { HookDefinition } from "./definition.js";
import { formatHookIssuePath } from "./issue-path.js";
import { hookProgramLocationIssues, hookRefusedRoots } from "./program-location.js";
import { hookPathRules, type HookPathRules, type RealPathOf } from "./real-path.js";
import { hookSecretIssues } from "./secret-refs.js";
import { hookHttpUrlMessage, hookHttpUrlRefusal } from "./http-url.js";
import { hookCommandVariables } from "./variables.js";
import { hookMcpServerIssue } from "./tool-handlers.js";

export interface HookLoadInput {
  readonly config: OrreryConfig;
  readonly workflows: readonly WorkflowDefinition[];
  /** The absolute directory of the configuration file. */
  readonly configDir: string;
  readonly keplerTaskDir?: string | undefined;
  readonly env?: Readonly<Record<string, string | undefined>>;
  readonly rules?: HookPathRules;
  readonly realPathOf?: RealPathOf;
}

/** Every problem with the hooks of `config` and `workflows` that the schemas cannot see. */
export async function hookLoadIssues(input: HookLoadInput): Promise<{ path: string; message: string }[]> {
  const located: { path: (string | number)[]; definition: HookDefinition }[] = [
    ...(input.config.hooks?.list ?? []).map((definition, i) => ({ path: ["hooks", "list", i], definition })),
  ];
  const issues: { path: string; message: string }[] = [];
  for (const workflow of input.workflows) {
    const lists: [(string | number)[], readonly HookDefinition[] | undefined][] = [
      [["workflows", workflow.id, "hooks"], workflow.hooks],
      ...Object.entries(workflow.nodes).map(
        ([id, node]): [(string | number)[], readonly HookDefinition[] | undefined] => [
          ["workflows", workflow.id, "nodes", id, "hooks"],
          node.hooks,
        ],
      ),
    ];
    for (const [base, hooks] of lists)
      hooks?.forEach((definition, i) => {
        located.push({ path: [...base, i], definition });
        for (const issue of hookSecretIssues(definition, input.config))
          issues.push({ path: formatHookIssuePath([...base, i, ...issue.path]), message: issue.message });
        // A workflow's http hook posts only where the daemon's configuration allows (#1942).
        const refusal = definition.http
          ? hookHttpUrlRefusal(definition.http.url, input.config.hooks?.http?.allowedUrls)
          : undefined;
        if (refusal)
          issues.push({
            path: formatHookIssuePath([...base, i, "http", "url"]),
            message: hookHttpUrlMessage(refusal),
          });
        // A workflow's mcp hook calls only a catalog server (#1943).
        const missing = definition.mcp
          ? hookMcpServerIssue(definition.mcp.server, input.config.capabilities)
          : undefined;
        if (missing) issues.push({ path: formatHookIssuePath([...base, i, "mcp", "server"]), message: missing });
      });
  }
  if (!located.some(({ definition }) => definition.command)) return issues;
  const rules = input.rules ?? hookPathRules();
  const roots = hookRefusedRoots(input.config, {
    configDir: input.configDir,
    keplerTaskDir: input.keplerTaskDir,
    ...(input.env ? { env: input.env } : {}),
    rules,
  });
  const locations = await hookProgramLocationIssues(located, roots, {
    variables: hookCommandVariables(input.configDir, rules.flavour),
    rules,
    ...(input.realPathOf ? { realPathOf: input.realPathOf } : {}),
  });
  return [...issues, ...locations.map((issue) => ({ path: formatHookIssuePath(issue.path), message: issue.message }))];
}
