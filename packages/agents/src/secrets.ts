/**
 * Secret references at the execution boundary (#336). A session's references are checked here
 * and then read by the host *as part of starting the agent*, so the read and the delivery are
 * one act on one connection:
 *
 * - A reference bound to another host is refused. There is no fallback to a value found on
 *   this host, in the daemon's environment, or anywhere else.
 * - The host reads each value immediately before the process starts: a local host in the
 *   daemon, an SSH host in the same remote shell that then execs the agent. A missing or
 *   unreadable value refuses the spawn, so the process never starts with a hole where its
 *   credential should be.
 * - Every environment variable a secret on this host is read *from* is removed from what the
 *   agent inherits, so a credential reaches an agent only through a reference to it.
 * - Nothing is cached: every session open reads again, which is how a rotated value is picked
 *   up and a revoked one stops working. The values come back to the session, which redacts
 *   them from its logs and errors and hands them to its caller to redact.
 */
import {
  isSecretRef,
  pinnedEnvNames,
  sharesPinnedSource,
  literalEnv,
  OrreryError,
  redactSecretValues,
  secretSource,
  type AgentSpec,
  type Logger,
  type SecretSource,
  type SecretsConfig,
  secretDefinition,
} from "@orrery/core";
import { createHash } from "node:crypto";
import type { HostSpec } from "@orrery/core";
import type { AgentHost, SecretDelivery, SpawnAgentOptions } from "./host.js";

/** Why a secret could not be read. Never the value, never the provider's own error text. */
export type SecretFailure = "undefined" | "wrong-host" | "missing" | "unsupported" | "unauthorized";

/** One use of a secret a session is about to make: what a use check decides on (#336). */
export interface SecretUse {
  secret: string;
  provider: SecretSource["provider"];
  hostId: string;
  /**
   * The host's execution endpoint as configured now (`secretHostBinding`): it changes when
   * the same host id is pointed at another machine, user, port, ssh binary or shell, so a
   * grant made for one endpoint never covers a replacement.
   */
  hostBinding: string;
  agentId: string;
  /**
   * Absent for delivery to an agent or MCP server. `review-judge` (#701) for a judge
   * connection's own use of a secret pinned to `destination`; a grant covers it only when it
   * names the same purpose and destination.
   */
  purpose?: "review-judge";
  destination?: string;
  /** With `purpose`: where the value is read (`secretSourceBinding`). A judge grant names it. */
  sourceBinding?: string;
}

/**
 * A digest of what decides which machine and account a host's agents run on: everything in
 * its spec except tuning (workspace root, timeouts, session ceilings). Two specs with the
 * same id but a different endpoint have different bindings.
 */
export function secretHostBinding(spec: HostSpec): string {
  const endpoint =
    spec.type === "local"
      ? { type: "local" }
      : {
          type: "ssh",
          host: spec.host,
          user: spec.user ?? null,
          port: spec.port ?? null,
          identityFile: spec.identityFile ?? null,
          sshArgs: spec.sshArgs,
          sshBinary: spec.sshBinary,
          remoteShell: spec.remoteShell,
        };
  return `h1:${createHash("sha256").update(JSON.stringify(endpoint)).digest("hex").slice(0, 32)}`;
}

/**
 * A digest of where a value is read on its host: the provider and the variable or path (#701).
 * A review-judge grant names it, so rotating the value at that source needs no new grant, while
 * pointing the same secret id at another variable or file is not covered.
 */
export function secretSourceBinding(source: SecretSource): string {
  const where = source.provider === "env" ? ["env", source.name] : ["file", source.path];
  return `s1:${createHash("sha256").update(JSON.stringify(where)).digest("hex").slice(0, 32)}`;
}

/**
 * The server-verified use check (#336): resolves when whoever this session is for may use
 * every one of `uses` now, and throws (an `OrreryError`, which the session passes on) when not.
 * It is asked at every open, immediately before the host reads anything, so a revoked grant
 * stops the next session. A session given none delivers no secret at all.
 */
export type AuthorizeSecretUse = (uses: SecretUse[]) => Promise<void>;

/** Ask `authorize` about every planned delivery, or refuse them all when there is no check. */
export async function checkSecretUse(
  plan: SessionSecretPlan,
  host: Pick<AgentHost, "id" | "spec">,
  agentId: string,
  authorize: AuthorizeSecretUse | undefined,
): Promise<void> {
  const hostId = host.id;
  if (!plan.deliveries.length) return;
  if (!authorize) {
    const first = plan.deliveries[0]!.id;
    throw secretUnavailable(
      first,
      "unauthorized",
      "this caller has no server-verified authority to use secret references, and Orrery does not deliver one without it",
      hostId,
    );
  }
  try {
    const hostBinding = secretHostBinding(host.spec);
    await authorize(
      plan.deliveries.map((d) => ({ secret: d.id, provider: d.source.provider, hostId, hostBinding, agentId })),
    );
  } catch (error) {
    if (error instanceof OrreryError) throw error;
    throw secretUnavailable(plan.deliveries[0]!.id, "unauthorized", "the use check failed", hostId);
  }
}

export function secretUnavailable(secret: string, reason: SecretFailure, detail: string, hostId: string): OrreryError {
  return new OrreryError("CONFIG_INVALID", `secret '${secret}' is unavailable: ${detail}`, {
    secret,
    reason,
    hostId,
  });
}

/**
 * The text contract for a secret value: it is UTF-8 text, and redaction works on that text.
 * Returns the text only when `bytes` decode as UTF-8 with no replacement and encode back to
 * exactly the same bytes; `undefined` when the value cannot be represented losslessly, so a
 * host refuses it rather than redacting a different string from the one the agent receives.
 */
export function secretText(bytes: Uint8Array): string | undefined {
  let text: string;
  try {
    text = new TextDecoder("utf-8", { fatal: true, ignoreBOM: true }).decode(bytes);
  } catch {
    return undefined;
  }
  return Buffer.compare(Buffer.from(text, "utf8"), Buffer.from(bytes)) === 0 ? text : undefined;
}

/** For hosts: a value that is not UTF-8 text, in words that never include it. */
export function sourceNotText(id: string, source: SecretSource, hostId: string): OrreryError {
  return secretUnavailable(
    id,
    "unsupported",
    `${source.provider === "env" ? `environment variable ${source.name}` : `file ${source.path}`} on host '${hostId}' is not UTF-8 text`,
    hostId,
  );
}

/** For hosts: the error for a source that is not there, in words that never include a value. */
export function sourceMissing(id: string, source: SecretSource, hostId: string): OrreryError {
  return secretUnavailable(
    id,
    "missing",
    source.provider === "env"
      ? `environment variable ${source.name} is not set on host '${hostId}'`
      : `file ${source.path} does not exist or cannot be read on host '${hostId}'`,
    hostId,
  );
}

/** What a session asks its host to read and deliver when it starts the agent. */
export interface SessionSecretPlan {
  /** The agent with literal env only, its MCP servers' references removed (`mcpSecrets` has them). */
  agent: AgentSpec;
  /** One entry per secret: where it is read, and the agent variables it fills. */
  deliveries: SecretDelivery[];
  /** MCP server env variables filled from a secret, by server index. */
  mcpSecrets: { server: number; name: string; secret: string }[];
  /**
   * Variables the agent must not inherit: every `provider: env` source of a secret bound to
   * this host, referenced by this agent or not.
   */
  withheldEnv: string[];
}

/**
 * Check every reference in the agent's own env and its inline MCP servers' env against the
 * catalog and `host`, and say what the host has to read. Reads nothing.
 */
export function planSessionSecrets(
  host: AgentHost,
  agent: AgentSpec,
  secrets: SecretsConfig | undefined,
): SessionSecretPlan {
  const deliveries = new Map<string, SecretDelivery>();
  const use = (id: string): SecretDelivery => {
    const known = deliveries.get(id);
    if (known) return known;
    const def = secretDefinition(secrets, id);
    if (!def) throw secretUnavailable(id, "undefined", "no such secret is configured", host.id);
    if (def.host !== host.id)
      throw secretUnavailable(
        id,
        "wrong-host",
        `it is bound to host '${def.host}', and this session runs on '${host.id}'`,
        host.id,
      );
    if (def.destination !== undefined || sharesPinnedSource(secrets, id))
      throw secretUnavailable(
        id,
        "unsupported",
        "it, or a secret read from the same source, is pinned to a destination that only Orrery's own connection to it may use",
        host.id,
      );
    if (!host.deliversSecrets)
      throw secretUnavailable(id, "unsupported", `host '${host.id}' cannot read secrets`, host.id);
    const delivery: SecretDelivery = { id, source: secretSource(def), env: [] };
    deliveries.set(id, delivery);
    return delivery;
  };
  for (const [name, value] of Object.entries(agent.env)) if (isSecretRef(value)) use(value.secret).env.push(name);
  const mcpSecrets: SessionSecretPlan["mcpSecrets"] = [];
  agent.mcpServers.forEach((server, index) => {
    for (const [name, value] of Object.entries(server.env))
      if (isSecretRef(value)) {
        use(value.secret);
        mcpSecrets.push({ server: index, name, secret: value.secret });
      }
  });
  const withheldEnv = [
    ...new Set([
      ...Object.values(secrets ?? {})
        .filter((d) => d.host === host.id && d.provider === "env")
        .map((d) => (d.provider === "env" ? d.name : "")),
      // Every local host is the daemon's machine and shares its environment: a variable a
      // pinned secret (#701) is read from is withheld from every agent there, whichever local
      // host id the secret names.
      ...(host.spec?.type === "local" ? pinnedEnvNames(secrets) : []),
    ]),
  ];
  return {
    agent: {
      ...agent,
      env: literalEnv(agent.env),
      mcpServers: agent.mcpServers.map((s) => ({ ...s, env: literalEnv(s.env) })),
    },
    deliveries: [...deliveries.values()],
    mcpSecrets,
    withheldEnv,
  };
}

/**
 * How an agent is given the secrets its own `env` refers to (#704). The host always reads
 * every secret the plan names, since Orrery needs the values of those its MCP servers use and
 * redacts all of them; the strategy decides what of that reaches the agent process.
 *
 * Orrery has one strategy today, `ENV_SECRET_DELIVERY`: each value is put in the agent's
 * environment, which is how every agent Orrery runs reads its keys. A key store or broker that
 * gives the agent a handle, and hands the value over only once the session is admitted, is a
 * second strategy behind this same interface; nothing else in a session depends on which one
 * is in use.
 */
export interface AgentSecretDelivery {
  /** A short name for logs and errors, such as `env`. */
  readonly kind: string;
  /** What `spawnAgent` is given so the host reads the plan's secrets and delivers them. */
  spawnOptions(plan: SessionSecretPlan): Pick<SpawnAgentOptions, "secrets" | "withheldEnv">;
}

/** Each secret the agent's env refers to is set in the agent process's environment. */
export const ENV_SECRET_DELIVERY: AgentSecretDelivery = {
  kind: "env",
  spawnOptions: (plan) => ({
    ...(plan.deliveries.length ? { secrets: plan.deliveries } : {}),
    ...(plan.withheldEnv.length ? { withheldEnv: plan.withheldEnv } : {}),
  }),
};

/** The MCP servers with their secret-backed variables filled from what the host read. */
export function fillMcpSecrets(plan: SessionSecretPlan, values: ReadonlyMap<string, string>): AgentSpec["mcpServers"] {
  return plan.agent.mcpServers.map((server, index) => {
    const env = { ...literalEnv(server.env) };
    for (const m of plan.mcpSecrets) if (m.server === index) env[m.name] = values.get(m.secret)!;
    return { ...server, env };
  });
}

/** Drop one trailing newline, which an editor or `echo` leaves at the end of a secret file. */
export function trimSecret(value: string): string {
  return value.endsWith("\r\n") ? value.slice(0, -2) : value.endsWith("\n") ? value.slice(0, -1) : value;
}

/** `env` without the withheld names: what an agent process inherits. */
export function withoutWithheld(
  env: NodeJS.ProcessEnv,
  withheld: readonly string[] | undefined,
): Record<string, string | undefined> {
  if (!withheld?.length) return { ...env };
  const drop = new Set(withheld);
  // Windows environment names are case-insensitive.
  const key = process.platform === "win32" ? (k: string) => k.toUpperCase() : (k: string) => k;
  const dropKeys = new Set([...drop].map(key));
  return Object.fromEntries(Object.entries(env).filter(([k]) => !dropKeys.has(key(k))));
}

/** A logger that redacts the values `values()` returns from every message and field. */
export function redactingLogger(logger: Logger, values: () => readonly string[]): Logger {
  const r = <T>(v: T) => redactSecretValues(v, values());
  return {
    log: (level, msg, fields) => logger.log(level, r(msg), fields && r(fields)),
    debug: (msg, fields) => logger.debug(r(msg), fields && r(fields)),
    info: (msg, fields) => logger.info(r(msg), fields && r(fields)),
    warn: (msg, fields) => logger.warn(r(msg), fields && r(fields)),
    error: (msg, fields) => logger.error(r(msg), fields && r(fields)),
    child: (fields) => redactingLogger(logger.child(r(fields)), values),
  };
}

/**
 * Redact secret values from a thrown error in place - message, stack, an `OrreryError`'s details
 * (stderr tails among them) and its cause chain - so it can be returned or written as it is.
 */
export function redactError<E>(error: E, values: readonly string[], seen = new Set<unknown>()): E {
  if (!values.length || !(error instanceof Error) || seen.has(error)) return error;
  seen.add(error);
  const r = <T>(v: T) => redactSecretValues(v, values);
  error.message = r(error.message);
  if (error.stack) error.stack = r(error.stack);
  if (error instanceof OrreryError && error.details)
    Object.defineProperty(error, "details", { value: r(error.details), writable: true, configurable: true });
  if (error.cause !== undefined)
    error.cause = error.cause instanceof Error ? redactError(error.cause, values, seen) : r(error.cause);
  return error;
}
