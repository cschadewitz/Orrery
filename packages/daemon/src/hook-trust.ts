/**
 * Hooks (#1934, incubating flag `hooks`; docs/hooks.md): who may trust and revoke a hook, and the
 * audit line each act leaves.
 *
 * Trusting or revoking needs `hooks.trust` (owner preset only, and only with the flag on). Each
 * act is audited as an `operation`, a refusal as `authz.denied`; a line names the hook by its
 * reference and the trust by its digests (trust hash, program digest), and holds nothing else:
 * no path, argument, environment value or header from the definition.
 *
 * Trust is granted explicitly (`orrery hooks trust`), or in the same act as a reviewed save:
 * `config.apply` by a principal holding `hooks.trust` trusts the configuration's own hooks that
 * the apply added or changed (`trustAppliedHooks`). Nothing else is trusted on apply: an
 * unchanged hook that became untrusted (its program edited) and workflow or node hooks need the
 * explicit act. Nothing is trusted because of where it was found.
 */
import {
  canonicalHookJson,
  daemonHooks,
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
import type { HookTrustRecord, HookTrustStore } from "@orrery/store";
import { actorOf, type AuditRecord, type AuditSink } from "./auth/audit.js";
import { authForbidden } from "./auth/errors.js";
import { holds, type Principal } from "./auth/principal.js";

export interface HookTrustActs {
  readonly store: HookTrustStore;
  readonly audit: AuditSink;
  readonly transport: AuditRecord["transport"];
  readonly now?: () => Date;
}

/** The hook to trust, with what its configuration says about where it may live. */
export interface HookTrustRequest {
  readonly hook: DeclaredHook;
  readonly variables: HookCommandVariables;
  readonly roots: readonly HookRefusedRoot[];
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

/** The configuration's own hooks that `next` adds or changes relative to `previous`. */
export function changedDaemonHooks(previous: OrreryConfig | undefined, next: OrreryConfig): DeclaredHook[] {
  const before = new Map(daemonHooks(previous ?? {}).map((hook) => [hook.ref, canonicalHookJson(hook.definition)]));
  return daemonHooks(next).filter((hook) => before.get(hook.ref) !== canonicalHookJson(hook.definition));
}

/** Where the hooks of the configuration in `configDir` may live, and the variables they use. */
export function hookTrustContext(
  config: OrreryConfig,
  configDir: string,
  platform: NodeJS.Platform = process.platform,
): Omit<HookTrustRequest, "hook"> {
  const rules = hookPathRules(platform);
  return {
    variables: hookCommandVariables(configDir, rules.flavour),
    roots: hookRefusedRoots(config, { configDir, rules }),
  };
}

export interface AppliedHookTrust {
  readonly ref: string;
  readonly outcome: "trusted" | "already-trusted" | "refused";
}

/**
 * The reviewed save's trust (`config.apply`): for a principal holding `hooks.trust`, trust each
 * hook of `next` that `previous` did not hold as written and that is not trusted already. A
 * principal without the grant trusts nothing and nothing is audited: the hooks stay untrusted.
 * A hook that cannot be trusted (its program refused or unreadable) stays untrusted; the apply
 * that preceded this is not undone. Every attempt is audited by `trustHookAs`.
 */
export async function trustAppliedHooks(
  principal: Principal,
  previous: OrreryConfig | undefined,
  next: OrreryConfig,
  configDir: string,
  acts: HookTrustActs,
): Promise<AppliedHookTrust[]> {
  if (!featureEnabled("hooks") || !holds(principal, "hooks.trust")) return [];
  const changed = changedDaemonHooks(previous, next);
  if (!changed.length) return [];
  const context = hookTrustContext(next, configDir);
  const outcomes: AppliedHookTrust[] = [];
  for (const hook of changed) {
    if ((await acts.store.check(hook, context.variables)).trusted) {
      outcomes.push({ ref: hook.ref, outcome: "already-trusted" });
      continue;
    }
    try {
      await trustHookAs(principal, { hook, ...context }, acts);
      outcomes.push({ ref: hook.ref, outcome: "trusted" });
    } catch (error) {
      if (!(error instanceof OrreryError)) throw error;
      outcomes.push({ ref: hook.ref, outcome: "refused" });
    }
  }
  return outcomes;
}
