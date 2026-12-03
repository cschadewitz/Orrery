/**
 * The server's own configuration, from this computer (#1233 steps 7 and 8, #1235, #1236): the
 * `workspace:` that works in a pushed checkout and the `agents:` entries that run the agents
 * installed there, written with `config.set { edits }` and activated with `config.apply` on the
 * server's daemon, so the person never edits or pastes YAML on the host.
 *
 * Over the pinned ssh the setup already uses, the server's own ORCA CLI issues a short-lived
 * credential for this one change (`auth issue … --expires-at` in 15 minutes, a label of its
 * own); this computer uses it through the same tunnel's forwarded daemon port, and revokes it
 * the same way when done, whatever happened. The token is never printed, logged or stored.
 * The ssh login is the server account itself, so this grants nothing that login could not do.
 *
 * The edits are planned by `@orca/protocol`'s `workspacePlan` and `agentEntryPlan`, the same
 * plans the app's Config surface offers, each against the document as the one before leaves it.
 */
import { randomBytes } from "node:crypto";
import { OrcaError } from "@orca/core";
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
} from "@orca/protocol";
import type { RemoteResult } from "@orca/protocol/remote-access";

/** What a server-config change asks for. */
export interface ServerConfigWants {
  /** A pushed repository to work in. */
  repository?: HostRepositoryReport | undefined;
  /** Installed agents to run. */
  agents: HostAgentEntry[];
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

/** The token and credential id `auth issue --json` printed, when it is exactly that. */
function issuedCredential(stdout: string): { token: string; id: string; principal: unknown } | undefined {
  let value: unknown;
  try {
    value = JSON.parse(stdout);
  } catch {
    return undefined;
  }
  if (!value || typeof value !== "object") return undefined;
  const { token, credential } = value as { token?: unknown; credential?: { id?: unknown; principal?: unknown } };
  if (typeof token !== "string" || typeof credential?.id !== "string") return undefined;
  const match = TOKEN.exec(token);
  if (!match || match[1] !== credential.id) return undefined;
  return { token, id: credential.id, principal: credential.principal };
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
const PRINCIPAL = "orca-host-setup";
const LIFETIME_MS = 15 * 60_000;
/** All this change needs: read the config, and save and apply it. Nothing about runs or secrets. */
const PERMISSIONS = ["config.read", "config.write"];

export async function applyServerConfig(input: {
  /** Runs a command on the server over the pinned ssh. */
  exec: (command: readonly string[], timeoutMs?: number) => Promise<RemoteResult>;
  /** The tunnel's forwarded daemon address, `http://127.0.0.1:<port>`. */
  url: string;
  /** The server's managed launcher (its ORCA CLI). */
  serverCommand: string;
  wants: ServerConfigWants;
  /** Test seams. */
  fetch?: typeof fetch;
  now?: () => Date;
}): Promise<ServerConfigOutcome> {
  const target = new URL(input.url);
  if (target.protocol !== "http:" || !["127.0.0.1", "localhost", "[::1]"].includes(target.hostname))
    throw new OrcaError(
      "CONFIG_INVALID",
      "The server's daemon is reached only through the ssh tunnel's loopback port.",
    );
  target.pathname = "/rpc";
  const label = `orca-host-setup-${randomBytes(8).toString("hex")}`;
  const expiresAt = new Date((input.now?.() ?? new Date()).getTime() + LIFETIME_MS).toISOString();
  const issued = await input.exec(
    [
      input.serverCommand,
      "auth",
      "issue",
      PRINCIPAL,
      "--preset",
      "viewer",
      ...PERMISSIONS.flatMap((permission) => ["--permission", permission]),
      "--expires-at",
      expiresAt,
      "--label",
      label,
      "--json",
    ],
    60_000,
  );
  const credential = issued.code === 0 ? issuedCredential(issued.stdout) : undefined;
  if (credential && credential.principal !== PRINCIPAL) await revoke(input, credential.id);
  if (!credential || credential.principal !== PRINCIPAL)
    throw new OrcaError(
      "CONFIG_INVALID",
      "The server's ORCA command line did not issue the credential for this change. Nothing was changed there.",
    );
  const { token, id: credentialId } = credential;
  const call = async <T>(method: string, params: unknown, schema: { parse(value: unknown): T }): Promise<T> => {
    const response = await (input.fetch ?? fetch)(target, {
      method: "POST",
      headers: { "content-type": "application/json", authorization: `Bearer ${token}` },
      body: JSON.stringify({ kind: "request", id: 1, method, params }),
      signal: AbortSignal.timeout(60_000),
      redirect: "manual",
    });
    const message = ResponseMessageSchema.safeParse(await response.json().catch(() => undefined));
    if (!message.success) throw new OrcaError("CONFIG_INVALID", `The server's daemon did not answer ${method}.`);
    if (!message.data.ok)
      throw new OrcaError("CONFIG_INVALID", `The server's daemon refused ${method}: ${message.data.error.message}`);
    return schema.parse(message.data.result);
  };
  const cleanup = async (): Promise<CredentialCleanup> =>
    (await revoke(input, credentialId)) ? { revoked: true } : { revoked: false, expiresAt };
  let result: ServerConfigChange;
  try {
    result = await change(call, input.wants);
  } catch (error) {
    // The failure is reported as it was, with whether its credential is gone.
    const gone = await cleanup();
    if (gone.revoked || !(error instanceof Error)) throw error;
    throw new OrcaError(
      "CONFIG_INVALID",
      `${error.message} The credential this change used could not be confirmed revoked; it expires at ${gone.expiresAt}.`,
      {},
      { cause: error },
    );
  }
  return { ...result, credential: await cleanup() };
}

type Call = <T>(method: string, params: unknown, schema: { parse(value: unknown): T }) => Promise<T>;

/** Read, plan, save and apply, never applying a saved configuration this change did not just write. */
async function change(call: Call, wants: ServerConfigWants): Promise<ServerConfigChange> {
  const got = await call("config.get", {}, ConfigGetResultSchema);
  const { edits, left } = serverConfigEdits(got.config.parsed, wants);
  const generation = got.generation;
  // Saved and running are not the same configuration: an earlier save (a lost apply of ours, or
  // anyone's edit) is waiting. Matching bytes are not "current" until they run, and applying now
  // would activate whatever else was saved, so nothing is written and the state is reported.
  if (generation && (generation.activeRevision !== got.config.revision || generation.state !== "active")) {
    return { kind: "pending", state: generation.state, left };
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

/** Revoke the change's credential where it was issued; true only when the server says it did. */
async function revoke(
  input: { exec: (command: readonly string[], timeoutMs?: number) => Promise<RemoteResult>; serverCommand: string },
  id: string,
): Promise<boolean> {
  const result = await input
    .exec([input.serverCommand, "auth", "revoke", "--json", "--", id], 60_000)
    .catch(() => undefined);
  if (!result || result.code !== 0) return false;
  try {
    const answer = JSON.parse(result.stdout) as { id?: unknown; revoked?: unknown };
    return answer.id === id && answer.revoked === true;
  } catch {
    return false;
  }
}
