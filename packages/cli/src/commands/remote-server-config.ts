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

export type ServerConfigOutcome =
  | { kind: "current"; left: string[] }
  | { kind: "applied" | "restart-required"; left: string[] }
  | { kind: "invalid"; errors: string[]; left: string[] };

/** The principal the short-lived credential answers for, and its label prefix. */
const PRINCIPAL = "orca-host-setup";
const LIFETIME_MS = 15 * 60_000;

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
      "owner",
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
  try {
    const got = await call("config.get", {}, ConfigGetResultSchema);
    const { edits, left } = serverConfigEdits(got.config.parsed, input.wants);
    if (!edits.length) return { kind: "current", left };
    const set = await call(
      "config.set",
      { document: "config", expectedRevision: got.config.revision, edits },
      ConfigSetResultSchema,
    );
    if (!got.generation) return { kind: "restart-required", left };
    const applied = await call(
      "config.apply",
      { expectedRevision: set.document.revision, expectedGeneration: got.generation.activeGeneration },
      ConfigApplyResultSchema,
    );
    if (applied.outcome === "invalid")
      return {
        kind: "invalid",
        errors: applied.validation.errors.map((error) => `${error.path}: ${error.message}`),
        left,
      };
    return { kind: applied.outcome === "restart-required" ? "restart-required" : "applied", left };
  } finally {
    await revoke(input, credentialId);
  }
}

/** Revoke the setup's credential where it was issued. A failure leaves it to expire. */
async function revoke(
  input: { exec: (command: readonly string[], timeoutMs?: number) => Promise<RemoteResult>; serverCommand: string },
  id: string,
) {
  await input.exec([input.serverCommand, "auth", "revoke", "--json", "--", id], 60_000).catch(() => undefined);
}
