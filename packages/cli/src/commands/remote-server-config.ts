/**
 * The server's own configuration, from this computer (#1233 steps 7 and 8, #1235, #1236): the
 * `workspace:` that works in a pushed checkout and the `agents:` entries that run the agents
 * installed there, written with `config.set { edits }` and activated with `config.apply` on the
 * server's daemon, so the person never edits or pastes YAML on the host.
 *
 * Over the pinned ssh the setup already uses, the server's own Orrery CLI issues a short-lived
 * credential for this one change (`auth issue … --expires-at` in 15 minutes, a label of its
 * own); this computer uses it through the same tunnel's forwarded daemon port, and revokes it
 * the same way when done, whatever happened. The token is never printed, logged or stored.
 * The ssh login is the server account itself, so this grants nothing that login could not do.
 *
 * The edits are planned by `@orrery/protocol`'s `workspacePlan`, `agentEntryPlan` and
 * `workflowCopyPlan`, the same plans the app's Config surface offers, each against the document as
 * the one before leaves it. Workflows copied from this computer's workspace (#1235) go to
 * `copied/` in the server root over the same pinned ssh first, only once the daemon runs its saved
 * configuration and only when every file they need arrived intact; the edits then list them.
 */
import { randomBytes } from "node:crypto";
import { OrreryError } from "@orrery/core";
import {
  agentEntryPlan,
  ConfigApplyResultSchema,
  ConfigGetResultSchema,
  ConfigSetResultSchema,
  ResponseMessageSchema,
  withHostConfigEdits,
  workspacePlan,
  type HostAgentEntry,
  type HostConfigEdit,
  type HostRepositoryReport,
  type HostWorkflowsView,
  TemplateCatalogSchema,
  workflowCopyPlan,
  WorkflowsListResultSchema,
} from "@orrery/protocol";
import { listedJson, type RemoteResult } from "@orrery/protocol/remote-access";
import {
  copiedTemplatePath,
  serverTemplateDigests,
  workflowOffers,
  type WorkflowCatalog,
  type WorkflowCopyResult,
  type WorkflowFileCopy,
} from "@orrery/protocol/server-workflows";

/** What a server-config change asks for. */
export interface ServerConfigWants {
  /** A pushed repository to work in. */
  repository?: HostRepositoryReport | undefined;
  /** Installed agents to run. */
  agents: HostAgentEntry[];
  /** Workflows from this computer's workspace to copy there and run (#1235). */
  workflows?: ServerWorkflowWants | undefined;
}

/** Workflows to copy from this computer's workspace to the server. */
export interface ServerWorkflowWants {
  /** This computer's workspace, as `workflowCatalog` reads it. */
  catalog: WorkflowCatalog;
  /** The workflow ids asked for. Each workflow one of them runs that the server lacks comes along, before it. */
  ids: string[];
  /** The server root (`serverRoot`), under which copies go. */
  root: string;
  /** Put the files there over the pinned ssh (`copyWorkflowFiles`). */
  copy: (files: WorkflowFileCopy[]) => Promise<WorkflowCopyResult>;
}

/** The edits that give the server's config what `wants` asks for, and why any part was left. */
export function serverConfigEdits(
  document: unknown,
  wants: ServerConfigWants,
): { edits: HostConfigEdit[]; left: string[] } {
  const edits: HostConfigEdit[] = [];
  const left: string[] = [];
  let doc = document;
  const take = (more: HostConfigEdit[]) => {
    edits.push(...more);
    doc = withHostConfigEdits(doc, more);
  };
  if (wants.repository) {
    const plan = workspacePlan(doc, wants.repository);
    if (plan.kind === "conflict") left.push(`Workspace: ${plan.reason}`);
    else if (plan.kind !== "current") take(plan.edits);
  }
  for (const entry of wants.agents) {
    const plan = agentEntryPlan(doc, entry);
    if (plan.kind === "conflict") left.push(`${entry.name}: ${plan.reason}`);
    else if (plan.kind !== "current") take(plan.edits);
  }
  return { edits, left };
}

const TOKEN = /^orca1\.([A-Za-z0-9_-]{12})\.[A-Za-z0-9_-]+$/;

/** What tells the credential issued for one change from any other on the server. */
interface Asked {
  /** Of this change alone. */
  label: string;
  expiresAt: string;
}

/** Whether a credential the server names is exactly the one asked for. */
function isAsked(asked: Asked, credential: { principal?: unknown; label?: unknown; expiresAt?: unknown }): boolean {
  return (
    credential.principal === PRINCIPAL &&
    credential.label === asked.label &&
    typeof credential.expiresAt === "string" &&
    Date.parse(credential.expiresAt) === Date.parse(asked.expiresAt)
  );
}

/** The token and credential id `auth issue --json` printed, when it is exactly that, for what was asked. */
function issuedCredential(stdout: string, asked: Asked): { token: string; id: string } | undefined {
  let value: unknown;
  try {
    value = JSON.parse(stdout);
  } catch {
    return undefined;
  }
  if (!value || typeof value !== "object") return undefined;
  const { token, credential } = value as {
    token?: unknown;
    credential?: { id?: unknown; principal?: unknown; label?: unknown; expiresAt?: unknown };
  };
  if (typeof token !== "string" || typeof credential?.id !== "string") return undefined;
  const match = TOKEN.exec(token);
  if (!match || match[1] !== credential.id || !isAsked(asked, credential)) return undefined;
  return { token, id: credential.id };
}

/** Whether the change's credential is gone: revoked, or (when that could not be confirmed) when it expires. */
export type CredentialCleanup = { revoked: true } | { revoked: false; expiresAt: string };

/** What the change came to on the server. */
export type ServerConfigChange = { left: string[] } &
  /** The daemon already runs a configuration with all of it. */
  (
    | { kind: "current" }
    | { kind: "applied" | "restart-required" }
    | { kind: "invalid"; errors: string[] }
    /**
     * The saved configuration differs from the one the daemon runs (an earlier change, ours or
     * anyone's, saved and not applied), so nothing was written: applying now would activate
     * whatever else is saved. `state` is the daemon's own word for it.
     */
    | { kind: "pending"; state: string }
    /** The change was saved, and whether the daemon applied it is not known (its answer was lost). */
    | { kind: "apply-unknown"; detail: string }
  );

export type ServerConfigOutcome = ServerConfigChange & { credential: CredentialCleanup };

/** The principal the short-lived credential answers for, and its label prefix. */
const PRINCIPAL = "orrery-host-setup";
const LIFETIME_MS = 15 * 60_000;
/**
 * All this change needs: read the config, and save and apply it; and to copy workflows, list the
 * ones the server has. Nothing about runs or secrets.
 */
const permissionsFor = (wants: ServerConfigWants) => [
  "config.read",
  "config.write",
  ...(wants.workflows?.ids.length ? ["workflows.read"] : []),
];

export async function applyServerConfig(input: {
  /** Runs a command on the server over the pinned ssh. */
  exec: (command: readonly string[], timeoutMs?: number) => Promise<RemoteResult>;
  /** The tunnel's forwarded daemon address, `http://127.0.0.1:<port>`. */
  url: string;
  /** The server's managed launcher (its Orrery CLI). */
  serverCommand: string;
  wants: ServerConfigWants;
  /** Test seams. */
  fetch?: typeof fetch;
  now?: () => Date;
}): Promise<ServerConfigOutcome> {
  const target = new URL(input.url);
  if (target.protocol !== "http:" || !["127.0.0.1", "localhost", "[::1]"].includes(target.hostname))
    throw new OrreryError(
      "CONFIG_INVALID",
      "The server's daemon is reached only through the ssh tunnel's loopback port.",
    );
  target.pathname = "/rpc";
  const label = `orrery-host-setup-${randomBytes(8).toString("hex")}`;
  const expiresAt = new Date((input.now?.() ?? new Date()).getTime() + LIFETIME_MS).toISOString();
  let lost: unknown;
  const issued = await input
    .exec(
      [
        input.serverCommand,
        "auth",
        "issue",
        PRINCIPAL,
        "--preset",
        "viewer",
        ...permissionsFor(input.wants).flatMap((permission) => ["--permission", permission]),
        "--expires-at",
        expiresAt,
        "--label",
        label,
        "--json",
      ],
      60_000,
    )
    .catch((error: unknown) => {
      lost = error;
      return undefined;
    });
  const asked = { label, expiresAt };
  const credential = issued?.code === 0 ? issuedCredential(issued.stdout, asked) : undefined;
  if (!credential) {
    // It may have been issued all the same: text from the server's shell around the answer, or an
    // answer that never arrived. Without an answer (255 is ssh's own) the command may still be
    // running, so a list that does not have it yet is no proof.
    const ended = issued !== undefined && issued.code !== 255;
    const found = await takeBack(input, asked);
    const gone = found === "revoked" || (found === "none" && ended);
    throw new OrreryError(
      "CONFIG_INVALID",
      `The server's Orrery command line did not issue the credential for this change${
        lost instanceof Error ? ` (${lost.message})` : ""
      }. Nothing was changed there.${
        gone ? "" : ` If it did issue one, that could not be confirmed revoked; it expires at ${expiresAt}.`
      }`,
      {},
      lost === undefined ? undefined : { cause: lost },
    );
  }
  const { token } = credential;
  const call = async <T>(method: string, params: unknown, schema: { parse(value: unknown): T }): Promise<T> => {
    const response = await (input.fetch ?? fetch)(target, {
      method: "POST",
      headers: { "content-type": "application/json", authorization: `Bearer ${token}` },
      body: JSON.stringify({ kind: "request", id: 1, method, params }),
      signal: AbortSignal.timeout(60_000),
      redirect: "manual",
    });
    const message = ResponseMessageSchema.safeParse(await response.json().catch(() => undefined));
    if (!message.success) throw new OrreryError("CONFIG_INVALID", `The server's daemon did not answer ${method}.`);
    if (!message.data.ok)
      throw new OrreryError("CONFIG_INVALID", `The server's daemon refused ${method}: ${message.data.error.message}`);
    return schema.parse(message.data.result);
  };
  const cleanup = async (): Promise<CredentialCleanup> =>
    (await takeBack(input, asked)) === "revoked" ? { revoked: true } : { revoked: false, expiresAt };
  let result: ServerConfigChange;
  try {
    result = await change(call, input.wants);
  } catch (error) {
    // The failure is reported as it was, with whether its credential is gone.
    const gone = await cleanup();
    if (gone.revoked || !(error instanceof Error)) throw error;
    throw new OrreryError(
      "CONFIG_INVALID",
      `${error.message} The credential this change used could not be confirmed revoked; it expires at ${gone.expiresAt}.`,
      {},
      { cause: error },
    );
  }
  return { ...result, credential: await cleanup() };
}

type Call = <T>(method: string, params: unknown, schema: { parse(value: unknown): T }) => Promise<T>;

/**
 * The workflows to copy, each after the ones it runs that the server lacks and this computer has:
 * the ids asked for and those, in that order, once each. An id this computer's workspace does not
 * have is left, with the reason.
 */
export function workflowCopyOrder(
  view: HostWorkflowsView,
  ids: readonly string[],
): { order: string[]; left: string[] } {
  const offers = new Map(view.workflows.map((offer) => [offer.id, offer]));
  const order: string[] = [];
  const left: string[] = [];
  const visiting = new Set<string>();
  const visit = (id: string) => {
    if (order.includes(id) || visiting.has(id)) return;
    const offer = offers.get(id)!;
    visiting.add(id);
    for (const used of offer.workflows) if (!used.onServer && offers.has(used.id)) visit(used.id);
    visiting.delete(id);
    order.push(id);
  };
  for (const id of ids) {
    if (offers.has(id)) visit(id);
    else left.push(`${id}: this computer's workspace has no workflow called ${id}.`);
  }
  return { order, left };
}

/** What copying the wanted workflows comes to: the edits that list them, once their files are there. */
async function copyWorkflows(
  call: Call,
  document: unknown,
  wants: ServerWorkflowWants,
): Promise<{ edits: HostConfigEdit[]; left: string[] }> {
  const listed = await call("workflows.list", {}, WorkflowsListResultSchema);
  // A daemon that will not list its templates is "unreadable": a workflow using one is left.
  const templates = await call("templates.get", {}, TemplateCatalogSchema).then(
    (catalog) => serverTemplateDigests(catalog.assets),
    () => undefined,
  );
  const view = workflowOffers(wants.catalog, new Set(listed.workflows.map((item) => item.id)), templates, wants.root);
  const { order, left } = workflowCopyOrder(view, wants.ids);
  const edits: HostConfigEdit[] = [];
  const files = new Map<string, WorkflowFileCopy>();
  const copied: string[] = [];
  let doc = document;
  for (const id of order) {
    const offer = view.workflows.find((item) => item.id === id)!;
    const plan = workflowCopyPlan(doc, view, offer);
    if (plan.kind === "conflict") {
      left.push(`${id}: ${plan.reason}`);
      continue;
    }
    if (plan.kind === "current") continue;
    for (const dest of plan.paths) {
      if (files.has(dest)) continue;
      const file =
        dest === offer.path
          ? wants.catalog.workflows.find((workflow) => workflow.id === id)
          : wants.catalog.templates.find(
              (template) =>
                offer.templates.some((used) => used.id === template.id) &&
                copiedTemplatePath(wants.root, template.id, template.sha256) === dest,
            );
      if (!file) throw new OrreryError("CONFIG_INVALID", `No file on this computer is the one planned for ${dest}.`);
      files.set(dest, { file: file.file, sha256: file.sha256, dest });
    }
    edits.push(...plan.edits);
    doc = withHostConfigEdits(doc, plan.edits);
    copied.push(id);
  }
  if (!files.size) return { edits, left };
  const result = await wants.copy([...files.values()]);
  const missing = [...files.keys()].filter((dest) => !result.installed.includes(dest));
  // Only a complete copy is listed: some files there and others not lists none of them.
  if (missing.length || result.notInstalled.length) {
    const why = result.notInstalled.map((item) => `${item.dest} (${item.reason})`);
    for (const dest of missing) if (!result.notInstalled.some((item) => item.dest === dest)) why.push(dest);
    left.push(
      `${copied.join(", ")}: not all of their files arrived on the server, so none of them was added to its configuration. Not installed: ${why.join(", ")}.`,
    );
    return { edits: [], left };
  }
  return { edits, left };
}

/** Read, plan, save and apply, never applying a saved configuration this change did not just write. */
async function change(call: Call, wants: ServerConfigWants): Promise<ServerConfigChange> {
  const got = await call("config.get", {}, ConfigGetResultSchema);
  const planned = serverConfigEdits(got.config.parsed, wants);
  const left = planned.left;
  const generation = got.generation;
  // Saved and running are not the same configuration: an earlier save (a lost apply of ours, or
  // anyone's edit) is waiting. Matching bytes are not "current" until they run, and applying now
  // would activate whatever else was saved, so nothing is written (or copied) and the state is reported.
  if (generation && (generation.activeRevision !== got.config.revision || generation.state !== "active")) {
    return { kind: "pending", state: generation.state, left };
  }
  const edits = [...planned.edits];
  if (wants.workflows?.ids.length) {
    const workflows = await copyWorkflows(call, withHostConfigEdits(got.config.parsed, edits), wants.workflows);
    edits.push(...workflows.edits);
    left.push(...workflows.left);
  }
  if (!edits.length) return { kind: "current", left };
  const set = await call(
    "config.set",
    { document: "config", expectedRevision: got.config.revision, edits },
    ConfigSetResultSchema,
  );
  if (!generation) return { kind: "restart-required", left };
  let applied;
  try {
    applied = await call(
      "config.apply",
      { expectedRevision: set.document.revision, expectedGeneration: generation.activeGeneration },
      ConfigApplyResultSchema,
    );
  } catch (error) {
    // Saved, and the apply's answer lost: the next run finds it saved and not running (pending).
    return { kind: "apply-unknown", detail: (error as Error).message, left };
  }
  if (applied.outcome === "invalid")
    return {
      kind: "invalid",
      errors: applied.validation.errors.map((error) => `${error.path}: ${error.message}`),
      left,
    };
  return { kind: applied.outcome === "restart-required" ? "restart-required" : "applied", left };
}

interface Listed {
  id: string;
  principal: string;
  label?: unknown;
  expiresAt?: unknown;
  revokedAt?: unknown;
}

function isListed(value: unknown): value is Listed {
  const c = value as Partial<Listed> | null;
  return (
    typeof c === "object" &&
    c !== null &&
    typeof c.id === "string" &&
    /^[A-Za-z0-9_-]{12}$/.test(c.id) &&
    typeof c.principal === "string"
  );
}

/**
 * Revoke what was issued for this change. Found in the server's own list by exactly what was asked
 * for, never by the id in an answer alone: that may be anyone's. `revoked` once the list
 * shows that, `none` when the list has nothing of it live, `unknown` otherwise.
 */
async function takeBack(
  input: { exec: (command: readonly string[], timeoutMs?: number) => Promise<RemoteResult>; serverCommand: string },
  asked: Asked,
): Promise<"revoked" | "none" | "unknown"> {
  const live = async (): Promise<string[] | undefined> => {
    const result = await input.exec([input.serverCommand, "auth", "list", "--json"], 60_000).catch(() => undefined);
    const listed = result?.code === 0 ? listedJson(result.stdout) : undefined;
    // Any entry that is not a credential makes it no list to go by.
    const credentials = listed?.flatMap((c) => (isListed(c) ? [c] : []));
    if (!credentials || credentials.length !== listed?.length) return undefined;
    return credentials.filter((c) => c.revokedAt === undefined && isAsked(asked, c)).map((c) => c.id);
  };
  const left = await live();
  if (!left) return "unknown";
  if (!left.length) return "none";
  // The list says whether it worked, not this answer.
  for (const id of left)
    await input.exec([input.serverCommand, "auth", "revoke", "--json", "--", id], 60_000).catch(() => undefined);
  return (await live())?.length === 0 ? "revoked" : "unknown";
}
