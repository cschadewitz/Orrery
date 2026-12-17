/**
 * Hooks (#1933, experimental flag `hooks`; docs/hooks.md): where a command hook's program and
 * interpreter may not be. An agent can write its workspace, its git worktrees, its sandbox's
 * `writePaths` and its session's additional directories, so a program or interpreter whose real
 * path lies inside any of them is refused: otherwise an agent could edit a hook it is subject to.
 * Only roots on the daemon's own machine count (a local host), since a hook runs there.
 *
 * The roots come from the configuration: the workspace provider's root (`local`), repository and
 * worktree root (`git-worktree`, with the provider's default `<repo>/../<name>-worktrees`) or task
 * directory (`kepler`), and each local agent's `claudeCode.sandbox.writePaths`. The configuration
 * names no additional directories; a caller that knows a session's passes them in.
 *
 * An interpreter given as a bare name is looked up on `PATH` when the hook is trusted (#1934) and
 * checked then; an absolute one is checked here. Issues name the root's configuration key, never a
 * path from the file.
 */
import { posix, win32 } from "node:path";
import type { OrreryConfig } from "../config.js";
import { hostRealms } from "../model/secrets.js";
import type { HookDefinition } from "./definition.js";
import {
  hookPathContains,
  hookPathRules,
  hookRealPath,
  HookPathError,
  type HookPathRules,
  type RealPathOf,
} from "./real-path.js";
import { expandHookWord, type HookCommandVariables } from "./variables.js";

/** A directory agents can write, by the configuration key that names it. */
export interface HookRefusedRoot {
  readonly source: string;
  readonly path: string;
}

export interface HookRefusedRootsOptions {
  /** The absolute directory of the configuration file; relative roots resolve against it. */
  readonly configDir: string;
  /** The task directory a `kepler` workspace was started with, when the caller has one. */
  readonly keplerTaskDir?: string | undefined;
  /** Additional directories of agent sessions, when the caller knows them. */
  readonly additionalDirectories?: readonly string[] | undefined;
  /** Default: this process's environment (`KEPLER_TASK_DIR`). */
  readonly env?: Readonly<Record<string, string | undefined>>;
  readonly rules?: HookPathRules;
}

/** The directories on the daemon's machine that agents under `config` can write. */
export function hookRefusedRoots(
  config: Pick<OrreryConfig, "workspace" | "agents" | "hosts">,
  options: HookRefusedRootsOptions,
): HookRefusedRoot[] {
  const p = (options.rules ?? hookPathRules()).flavour === "win32" ? win32 : posix;
  const local = (hostId: string) => hostRealms(config.hosts)(hostId) === "local";
  const at = (path: string) => p.resolve(options.configDir, path);
  const roots: HookRefusedRoot[] = [];
  const ws = config.workspace;
  if (local(ws.hostId)) {
    if (ws.provider === "local") roots.push({ source: "workspace.root", path: at(ws.root ?? ".") });
    if (ws.provider === "git-worktree") {
      const repo = at(ws.repo);
      roots.push({ source: "workspace.repo", path: repo });
      roots.push({
        source: "workspace.worktreeRoot",
        path:
          ws.worktreeRoot !== undefined
            ? at(ws.worktreeRoot)
            : p.join(p.dirname(repo), `${p.basename(repo)}-worktrees`),
      });
    }
    if (ws.provider === "kepler") {
      const env = options.env ?? (typeof process === "undefined" ? {} : process.env);
      roots.push({
        source: "workspace.taskDir",
        path: at(options.keplerTaskDir ?? ws.taskDir ?? env.KEPLER_TASK_DIR ?? options.configDir),
      });
    }
  }
  config.agents.forEach((agent, i) => {
    const sandbox = agent.claudeCode?.sandbox;
    if (!local(agent.hostId) || typeof sandbox !== "object") return;
    sandbox.writePaths?.forEach((path, j) =>
      roots.push({ source: `agents[${i}].claudeCode.sandbox.writePaths[${j}]`, path: at(path) }),
    );
  });
  options.additionalDirectories?.forEach((path, i) =>
    roots.push({ source: `additionalDirectories[${i}]`, path: at(path) }),
  );
  return roots;
}

export interface HookLocationIssue {
  readonly path: readonly (string | number)[];
  readonly message: string;
}

export interface HookLocationOptions {
  readonly variables: HookCommandVariables;
  readonly rules?: HookPathRules;
  readonly realPathOf?: RealPathOf;
}

/**
 * Why a command hook's program or absolute interpreter may not run where it is. `path` is where
 * each definition sits in its file, prefixed to the issue's path.
 */
export async function hookProgramLocationIssues(
  hooks: readonly { readonly path: readonly (string | number)[]; readonly definition: HookDefinition }[],
  roots: readonly HookRefusedRoot[],
  options: HookLocationOptions,
): Promise<HookLocationIssue[]> {
  const rules = options.rules ?? hookPathRules();
  const resolve = (path: string) => hookRealPath(path, rules, options.realPathOf);
  const realRoots = await Promise.all(
    roots.map(async (root) => {
      try {
        return { root, real: await resolve(root.path) };
      } catch (error) {
        if (error instanceof HookPathError) return { root, real: undefined };
        throw error;
      }
    }),
  );
  const issues: HookLocationIssue[] = [];
  for (const { path, definition } of hooks) {
    const command = definition.command;
    if (!command) continue;
    const words: { key: "program" | "interpreter"; word: string }[] = [{ key: "program", word: command.program }];
    if (command.interpreter !== undefined && /[\\/]/.test(command.interpreter))
      words.push({ key: "interpreter", word: command.interpreter });
    for (const { key, word } of words) {
      const at = [...path, "command", key];
      let real: string;
      try {
        real = await resolve(expandHookWord(word, options.variables));
      } catch (error) {
        if (!(error instanceof HookPathError)) throw error;
        issues.push({ path: at, message: `the ${key}'s real path cannot be found: ${error.message}` });
        continue;
      }
      for (const { root, real: rootReal } of realRoots) {
        if (rootReal === undefined)
          issues.push({
            path: at,
            message: `the real path of ${root.source} cannot be found, so the ${key} cannot be shown to lie outside it`,
          });
        else if (hookPathContains(rootReal, real, rules))
          issues.push({
            path: at,
            message: `the ${key}'s real path is inside ${root.source}, which agents can write; keep hook programs where no agent can write`,
          });
      }
    }
  }
  return issues;
}
