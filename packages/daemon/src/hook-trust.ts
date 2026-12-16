/**
 * Hooks (#1934, incubating flag `hooks`; docs/hooks.md): who may trust and revoke a hook, and the
 * audit line each act leaves.
 *
 * Trusting or revoking needs `hooks.trust` (owner preset only, and only with the flag on). Each
 * act is audited as an `operation`, a refusal as `authz.denied`; a line names the hook by its
 * reference and the trust by its digests (trust hash, program digest), and holds nothing else:
 * no path, argument, environment value or header from the definition.
 *
 * Trust is granted only by the explicit act (`orrery hooks trust`), and only for exactly what the
 * owner reviewed: the request names the hook's reference, definition digest, program digest and
 * interpreter (`HookTrustRequest.reviewed`, from `HookTrustStore.inspect`), and the store refuses
 * when the bytes it reads differ. Saving or applying a configuration never trusts anything: a
 * hook it adds or changes stays pending, an attention item, until that act. Nothing is trusted
 * because of where it was found or who saved it.
 *
 * An `mcp` hook (#1943) is trusted only by a principal granted its catalog server
 * (`capabilities.use` and a grant naming it), since its calls are made as that principal.
 */
import {
  featureEnabled,
  hookCommandVariables,
  hookPathRules,
  hookRefusedRoots,
  OrreryError,
  type DeclaredHook,
  type HookCommandVariables,
  type HookRefusedRoot,
  type OrreryConfig,
} from "@orrery/core";
import type { HookTrustRecord, HookTrustReview, HookTrustStore } from "@orrery/store";
import { actorOf, type AuditRecord, type AuditSink } from "./auth/audit.js";
import { authForbidden } from "./auth/errors.js";
import { holds, hookServerNamed, type Principal } from "./auth/principal.js";

export interface HookTrustActs {
  readonly store: HookTrustStore;
  readonly audit: AuditSink;
  readonly transport: AuditRecord["transport"];
  readonly now?: () => Date;
}

/**
 * The hook to trust, with what its configuration says about where it may live, and exactly what
 * the owner reviewed (`HookTrustStore.inspect`): trust is refused unless it still matches.
 */
export interface HookTrustRequest {
  readonly hook: DeclaredHook;
  readonly variables: HookCommandVariables;
  readonly roots: readonly HookRefusedRoot[];
  readonly reviewed: HookTrustReview;
}

function hooksOff(): OrreryError {
  return new OrreryError(
    "NOT_SUPPORTED",
    "hooks are incubating and off in this process; turn them on with ORRERY_INCUBATING=hooks",
  );
}

function record(acts: HookTrustActs, entry: Omit<AuditRecord, "at" | "transport">): void {
  acts.audit.record({ at: (acts.now ?? (() => new Date()))().toISOString(), transport: acts.transport, ...entry });
}

/** Refuse, and audit the refusal, unless `principal` holds `hooks.trust`. */
function authorize(principal: Principal, operation: string, ref: string, acts: HookTrustActs): void {
  if (!featureEnabled("hooks")) throw hooksOff();
  if (holds(principal, "hooks.trust")) return;
  record(acts, {
    event: "authz.denied",
    actor: actorOf(principal),
    operation,
    target: { ref },
    outcome: "denied",
    code: "AUTH_FORBIDDEN",
    reason: "the principal does not hold hooks.trust",
  });
  throw authForbidden();
}

/** The digests a trust line may hold. */
function digests(trust: HookTrustRecord): Record<string, string> {
  return { trustHash: trust.trustHash, ...(trust.programDigest ? { programDigest: trust.programDigest } : {}) };
}

/** Trust `request.hook` as `principal`. Audited either way. */
export async function trustHookAs(
  principal: Principal,
  request: HookTrustRequest,
  acts: HookTrustActs,
): Promise<HookTrustRecord> {
  const ref = request.hook.ref;
  authorize(principal, "hooks.trust", ref, acts);
  // An mcp hook is called as the principal that trusts it, so that principal must be granted its
  // server now (#1943); the call asks again, in full, every time.
  const mcp = request.hook.definition.mcp;
  if (mcp && !hookServerNamed(principal, mcp.server)) {
    record(acts, {
      event: "authz.denied",
      actor: actorOf(principal),
      operation: "hooks.trust",
      target: { ref, mcpServers: mcp.server },
      outcome: "denied",
      code: "AUTH_FORBIDDEN",
      reason: "the principal is not granted the hook's MCP server",
    });
    throw authForbidden();
  }
  try {
    const trust = await acts.store.trust({ ...request, by: principal.id });
    record(acts, {
      event: "operation",
      actor: actorOf(principal),
      operation: "hooks.trust",
      target: { ref, ...digests(trust) },
      outcome: "succeeded",
    });
    return trust;
  } catch (error) {
    record(acts, {
      event: "operation",
      actor: actorOf(principal),
      operation: "hooks.trust",
      target: { ref },
      outcome: "failed",
      code: error instanceof OrreryError ? error.code : "INTERNAL",
    });
    throw error;
  }
}

/** Revoke trust in `ref` as `principal`. False when it was not trusted. Audited either way. */
export async function revokeHookAs(principal: Principal, ref: string, acts: HookTrustActs): Promise<boolean> {
  authorize(principal, "hooks.revoke", ref, acts);
  try {
    const revoked = await acts.store.revoke(ref, principal.id);
    record(acts, {
      event: "operation",
      actor: actorOf(principal),
      operation: "hooks.revoke",
      target: { ref },
      outcome: revoked ? "succeeded" : "failed",
      ...(revoked ? {} : { reason: "the hook was not trusted" }),
    });
    return revoked;
  } catch (error) {
    record(acts, {
      event: "operation",
      actor: actorOf(principal),
      operation: "hooks.revoke",
      target: { ref },
      outcome: "failed",
      code: error instanceof OrreryError ? error.code : "INTERNAL",
    });
    throw error;
  }
}

/** Where the hooks of the configuration in `configDir` may live, and the variables they use. */
export function hookTrustContext(
  config: OrreryConfig,
  configDir: string,
  platform: NodeJS.Platform = process.platform,
): Omit<HookTrustRequest, "hook" | "reviewed"> {
  const rules = hookPathRules(platform);
  return {
    variables: hookCommandVariables(configDir, rules.flavour),
    roots: hookRefusedRoots(config, { configDir, rules }),
  };
}
