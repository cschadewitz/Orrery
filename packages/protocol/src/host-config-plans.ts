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
  // A Windows server's paths (#2414) are written with its own separator.
  const sep = Object.values(entry.env).some((value) => /^[A-Za-z]:\\/.test(value)) ? "\\" : "/";
  const suffix = ["", "agents", entry.id, "home"].join(sep);
  const homeKey = Object.keys(entry.env).find((name) => entry.env[name]!.endsWith(suffix));
  if (!homeKey || existing.env[homeKey] !== entry.env[homeKey]) return false;
  const prefix = [entry.env[homeKey]!.slice(0, -suffix.length), "agents", entry.id, ""].join(sep);
  const unversioned = (value: unknown) =>
    typeof value === "string" && value.startsWith(prefix)
      ? prefix + value.slice(prefix.length).replace(/^\d+\.\d+\.\d+(?=[\\/])/, "*")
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
    // Paths come from the plans above, never from the document; a prototype key is refused anyway,
    // at each step, so no step can reach or write an object's prototype.
    const refuse = (): never => {
      throw new Error(`Refused a configuration edit path: ${edit.path.join(".")}`);
    };
    let parent: unknown = next;
    for (const key of edit.path.slice(0, -1)) {
      if (key === "__proto__" || key === "constructor" || key === "prototype") refuse();
      parent = (parent as Record<string | number, unknown>)[key];
    }
    const last = edit.path[edit.path.length - 1]!;
    if (last === "__proto__" || last === "constructor" || last === "prototype") refuse();
    const container = parent as Record<string | number, unknown>;
    if (edit.kind === "set") container[last] = structuredClone(edit.value);
    else (container[last] as unknown[]).splice(edit.index, 0, structuredClone(edit.value));
  }
  return next;
}

/** One prompt template a workflow on offer uses, and where the server stands on it (#1235). */
export interface HostWorkflowTemplateView {
  id: string;
  state: "copy" | "same" | "server" | "different" | "missing" | "unreadable" | "unnamed";
  /** For `copy`: where the copy goes on the server. */
  path?: string;
}

/** A workflow in this computer's workspace, offered to a managed server's config (#1235). */
export interface HostWorkflowOfferView {
  id: string;
  name: string;
  version: string;
  /** Of its file here; the copy on the server is named by it. */
  sha256: string;
  /** Where its copy goes on the server: `copied/workflows/<id>.<sha256 start>.yaml` under the server root. */
  path: string;
  /** The connected server's daemon already has a workflow with this id. */
  onServer: boolean;
  templates: HostWorkflowTemplateView[];
  /** The other workflows it runs: whether the server has each, and where a copy of this computer's goes. */
  workflows: { id: string; onServer: boolean; path?: string }[];
}

/** This computer's workflows, as offered to a managed server (#1235). */
export interface HostWorkflowsView {
  /** The server root, under which copies go (`copied/`). */
  root: string;
  workflows: HostWorkflowOfferView[];
}

/** What copying a workflow on offer does: the files it puts on the server, and the edits that list them. */
export type WorkflowCopyPlan =
  | { kind: "copy"; paths: string[]; edits: HostConfigEdit[] }
  | { kind: "current" }
  | { kind: "conflict"; reason: string };

/** As `copiedTemplatePath` names a template's copy (`./server-workflows`). */
const fileWord = (id: string) => id.replace(/[^A-Za-z0-9_-]/g, "_").slice(0, 96);

const TEMPLATE_PROBLEMS: Partial<Record<HostWorkflowTemplateView["state"], string>> = {
  different: "but the server has a different template with that id",
  missing: "which neither this computer's workspace nor the server has",
  unreadable: "and the server did not show its own templates to compare",
  unnamed: "whose file here has no id: of its own, so a copy would get another id",
};

/** Why a workflow on offer cannot be copied to the server, from what the server has; undefined when it can. */
export function workflowServerRefusal(offer: HostWorkflowOfferView): string | undefined {
  if (offer.onServer)
    return `The server already has a workflow called ${offer.id}. Orrery does not copy over it, whatever it holds.`;
  for (const template of offer.templates) {
    const problem = TEMPLATE_PROBLEMS[template.state];
    if (problem) return `${offer.id} uses the template ${template.id}, ${problem}.`;
  }
  return undefined;
}

/**
 * The plan for copying `offer` into the server's configuration `draft`. A workflow already listed
 * from this copy is current. Anything the server or the draft already has under the same id,
 * other than this copy, is left alone with the reason; so is a workflow that runs one the server
 * does not have (copy that one first, or in the same change before it).
 */
export function workflowCopyPlan(
  draft: unknown,
  view: HostWorkflowsView,
  offer: HostWorkflowOfferView,
): WorkflowCopyPlan {
  const conflict = (reason: string): WorkflowCopyPlan => ({ kind: "conflict", reason });
  const config = isRecord(draft) ? draft : {};
  const workflows = config.workflows;
  const templates = config.templates;
  if (workflows !== undefined && !Array.isArray(workflows))
    return conflict("This configuration's workflows: is not a list.");
  if (templates !== undefined && !Array.isArray(templates))
    return conflict("This configuration's templates: is not a list.");
  const listed = (list: unknown[] | undefined, path: string) => !!list?.includes(path);
  const other = (list: unknown[] | undefined, prefix: string, path: string) =>
    list?.find((entry) => typeof entry === "string" && entry.startsWith(prefix) && entry !== path) as
      string | undefined;

  const workflowListed = listed(workflows, offer.path);
  // The server has this id from somewhere other than this copy: never copied over.
  if (offer.onServer && !workflowListed)
    return conflict(
      `The server already has a workflow called ${offer.id}. Orrery does not copy over it, whatever it holds.`,
    );
  const otherCopy = other(workflows, `${view.root}/copied/workflows/${offer.id}.`, offer.path);
  if (otherCopy)
    return conflict(
      `This configuration already lists another copy of ${offer.id} (${otherCopy}). Remove it to copy this one.`,
    );
  for (const template of offer.templates) {
    const problem = TEMPLATE_PROBLEMS[template.state];
    if (problem) return conflict(`${offer.id} uses the template ${template.id}, ${problem}.`);
    if (template.state !== "copy" || !template.path) continue;
    const otherTemplate = other(templates, `${view.root}/copied/templates/${fileWord(template.id)}.`, template.path);
    if (otherTemplate)
      return conflict(
        `This configuration already lists another copy of the template ${template.id} (${otherTemplate}). Remove it to copy this one.`,
      );
  }
  for (const used of offer.workflows)
    if (!used.onServer && !(used.path && listed(workflows, used.path)))
      return conflict(
        used.path
          ? `${offer.id} runs ${used.id}, which the server does not have. Copy ${used.id} first.`
          : `${offer.id} runs ${used.id}, which neither this computer's workspace nor the server has.`,
      );

  const edits: HostConfigEdit[] = [];
  if (!workflowListed) {
    if (!workflows)
      return conflict(
        "This configuration does not list its workflows: yet, so adding one would change which others it loads. List them in the form first.",
      );
    edits.push({ kind: "insert", path: ["workflows"], index: workflows.length, value: offer.path });
  }
  const newTemplates = offer.templates.flatMap((template) =>
    template.state === "copy" && template.path && !listed(templates, template.path) ? [template.path] : [],
  );
  if (newTemplates.length) {
    if (!templates)
      return conflict(
        "This configuration does not list its templates: yet, so adding one would change which others it loads. List them in the form first.",
      );
    newTemplates.forEach((path, i) =>
      edits.push({ kind: "insert", path: ["templates"], index: templates.length + i, value: path }),
    );
  }
  if (!edits.length) return { kind: "current" };
  return {
    kind: "copy",
    paths: [
      offer.path,
      ...offer.templates.flatMap((template) => (template.state === "copy" && template.path ? [template.path] : [])),
    ],
    edits,
  };
}
