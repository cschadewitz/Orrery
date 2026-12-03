/**
 * The server-config edits a managed server's own setup needs (#1235, #1236), planned from what
 * this computer read on the server: the `workspace:` that works in a pushed checkout, and the
 * `agents:` entry that runs an agent installed there. Node-free: the desktop app's Config
 * surface draws them into a draft, and the zero-touch setup (#1233) sends them with `config.set
 * { edits }` itself, so the two never disagree about what "use this repository" or "run this
 * agent" means. Each answers with edits, `current`, or a conflict with the reason; nothing the
 * person wrote is rewritten.
 */

/** An installed agent's `agents:` entry (`HostAgentEntry` in `./server-agents`). */
export interface HostAgentEntry {
  id: string;
  name: string;
  command: string;
  args: string[];
  env: Record<string, string>;
}

/** A pushed repository as `hostRepositories` reports it (`./server-repository`), as far as used here. */
export interface HostRepositoryReport {
  name: string;
  workspace?:
    | {
        provider: "git-worktree";
        repo: string;
        baseBranch: string;
        fetchRemote: "origin";
        allowedRefs?: string[];
      }
    | undefined;
  problem?: string | undefined;
}

/** One `config.set` structured edit (`ConfigEditIntent`), as these plans make them. */
export type HostConfigEdit =
  | { kind: "set"; path: (string | number)[]; value: unknown }
  | { kind: "insert"; path: (string | number)[]; index: number; value: unknown };

const isRecord = (value: unknown): value is Record<string, unknown> =>
  !!value && typeof value === "object" && !Array.isArray(value);

/** What using `repository` as the workspace does to the draft. */
export type WorkspacePlan =
  { kind: "use" | "allow"; edits: HostConfigEdit[] } | { kind: "current" } | { kind: "conflict"; reason: string };

/** Whether `allowed` (full refs, or prefixes ending in `/*`) lets a delegated run name `ref`. */
function allows(allowed: readonly unknown[], ref: string): boolean {
  return allowed.some(
    (entry) =>
      typeof entry === "string" && (entry === ref || (entry.endsWith("/*") && ref.startsWith(entry.slice(0, -1)))),
  );
}

/**
 * The edits that make the draft's workspace the pushed checkout. With no workspace: the whole
 * `workspace:` block. With a `git-worktree` workspace on this checkout, on this host, fetching
 * from `origin`: only the pushed branches it does not allow yet, added to `allowedRefs`. Anything else is the person's
 * own workspace and is left alone, with the reason.
 */
export function workspacePlan(draft: unknown, repository: HostRepositoryReport): WorkspacePlan {
  const settings = repository.workspace;
  if (!settings)
    return { kind: "conflict", reason: repository.problem ?? "There are no workspace settings for its checkout." };
  const workspace = isRecord(draft) ? draft.workspace : undefined;
  if (workspace === undefined || workspace === null)
    return { kind: "use", edits: [{ kind: "set", path: ["workspace"], value: { ...settings } }] };
  const conflict = (why: string): WorkspacePlan => ({
    kind: "conflict",
    reason: `This configuration already has a workspace ${why}. Change it in the form to work in ${repository.name}.`,
  });
  if (!isRecord(workspace)) return conflict("that is not a map");
  if (workspace.provider !== "git-worktree") return conflict("that is not a git worktree workspace");
  if (workspace.repo !== settings.repo)
    return conflict(typeof workspace.repo === "string" ? `in ${workspace.repo}` : "in another repository");
  if (workspace.hostId !== undefined && workspace.hostId !== "local") return conflict("on another host");
  // Delegated refs are fetched from `fetchRemote`: the pushed branches are allowed only where
  // they are fetched from what was pushed, the checkout's `origin`.
  if (workspace.fetchRemote !== undefined && workspace.fetchRemote !== settings.fetchRemote)
    return conflict(
      typeof workspace.fetchRemote === "string"
        ? `that fetches delegated refs from ${workspace.fetchRemote}, not from what was pushed`
        : "whose fetchRemote is not a remote name",
    );
  const allowed = workspace.allowedRefs;
  if (allowed !== undefined && !Array.isArray(allowed)) return conflict("whose allowedRefs is not a list");
  const missing = (settings.allowedRefs ?? []).filter((ref) => !allows(allowed ?? [], ref));
  if (!missing.length) return { kind: "current" };
  if (!allowed) return { kind: "allow", edits: [{ kind: "set", path: ["workspace", "allowedRefs"], value: missing }] };
  return {
    kind: "allow",
    edits: missing.map((ref, i) => ({
      kind: "insert" as const,
      path: ["workspace", "allowedRefs"],
      index: allowed.length + i,
      value: ref,
    })),
  };
}

/** What adding `entry` to the draft does. */
export type AgentEntryPlan =
  { kind: "add" | "update"; edits: HostConfigEdit[] } | { kind: "current" } | { kind: "conflict"; reason: string };

const sameStrings = (a: unknown, b: readonly string[]) =>
  Array.isArray(a) && a.length === b.length && a.every((item, i) => item === b[i]);

/**
 * The edits that put `entry` into the draft's `agents:` list. A new id goes at the end. For an
 * existing entry with its id that an install here added (see `managedBy`), only `command`, `args`
 * and the entry's own `env` keys are set: its name, permissions, roles, other env and the rest
 * stay as the person wrote them. Any other entry with that id is left alone, with the reason.
 */
export function agentEntryPlan(draft: unknown, entry: HostAgentEntry): AgentEntryPlan {
  const agents = isRecord(draft) ? draft.agents : undefined;
  if (agents === undefined || agents === null)
    return { kind: "add", edits: [{ kind: "set", path: ["agents"], value: [entry] }] };
  if (!Array.isArray(agents)) return { kind: "conflict", reason: "This configuration's agents: is not a list." };
  const index = agents.findIndex((agent) => isRecord(agent) && agent.id === entry.id);
  if (index < 0)
    return { kind: "add", edits: [{ kind: "insert", path: ["agents"], index: agents.length, value: entry }] };
  const existing = agents[index] as Record<string, unknown>;
  const conflict = (why: string): AgentEntryPlan => ({
    kind: "conflict",
    reason: `This configuration already has an agent called ${entry.id} ${why}. Remove or rename it to add the one installed here.`,
  });
  if (existing.type !== undefined && existing.type !== "acp") return conflict("that is not an ACP agent");
  if (existing.hostId !== undefined && existing.hostId !== "local") return conflict("that runs on another host");
  if (!isRecord(existing.env)) return conflict("that was not added from this server's install");
  if (!managedBy(existing as Record<string, unknown> & { env: Record<string, unknown> }, entry))
    return conflict("that was not added from this server's install (its command, arguments or profile differ)");
  const edits: HostConfigEdit[] = [];
  const at = ["agents", index] as const;
  if (existing.command !== entry.command) edits.push({ kind: "set", path: [...at, "command"], value: entry.command });
  if (!sameStrings(existing.args, entry.args)) edits.push({ kind: "set", path: [...at, "args"], value: entry.args });
  for (const [name, value] of Object.entries(entry.env))
    if (existing.env[name] !== value) edits.push({ kind: "set", path: [...at, "env", name], value });
  return edits.length ? { kind: "update", edits } : { kind: "current" };
}

/**
 * Whether `existing` is an entry for this agent as installed on this server, at any version: the
 * same profile (its home under the server root), and a command and arguments that are the
 * managed ones but for the version directory. Only such an entry is updated in place; one the
 * person configured themselves, even a local ACP one with the same id, is not.
 */
function managedBy(
  existing: Record<string, unknown> & { env: Record<string, unknown> },
  entry: HostAgentEntry,
): boolean {
  const suffix = `/agents/${entry.id}/home`;
  const homeKey = Object.keys(entry.env).find((name) => entry.env[name]!.endsWith(suffix));
  if (!homeKey || existing.env[homeKey] !== entry.env[homeKey]) return false;
  const prefix = `${entry.env[homeKey]!.slice(0, -suffix.length)}/agents/${entry.id}/`;
  const unversioned = (value: unknown) =>
    typeof value === "string" && value.startsWith(prefix)
      ? prefix + value.slice(prefix.length).replace(/^\d+\.\d+\.\d+\//, "*/")
      : value;
  return (
    unversioned(existing.command) === unversioned(entry.command) &&
    Array.isArray(existing.args) &&
    existing.args.length === entry.args.length &&
    existing.args.every((arg, i) => unversioned(arg) === unversioned(entry.args[i]))
  );
}

/**
 * `edits` applied to a plain copy of `document`, as `config.set` applies them to the YAML: so a
 * second plan sees what the first one adds (two agents into an empty `agents:`).
 */
export function withHostConfigEdits(document: unknown, edits: readonly HostConfigEdit[]): unknown {
  const next: unknown = structuredClone(isRecord(document) ? document : {});
  for (const edit of edits) {
    // Paths come from the plans above, never from the document; a prototype key is refused anyway.
    if (edit.path.some((key) => key === "__proto__" || key === "constructor" || key === "prototype"))
      throw new Error(`Refused a configuration edit path: ${edit.path.join(".")}`);
    let parent: unknown = next;
    for (const key of edit.path.slice(0, -1)) parent = (parent as Record<string | number, unknown>)[key];
    const last = edit.path[edit.path.length - 1]!;
    const container = parent as Record<string | number, unknown>;
    if (edit.kind === "set") container[last] = structuredClone(edit.value);
    else (container[last] as unknown[]).splice(edit.index, 0, structuredClone(edit.value));
  }
  return next;
}
