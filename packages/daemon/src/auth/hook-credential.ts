/**
 * Hooks (#1943, experimental flag `hooks`; docs/hooks.md "Which credential a call uses"): the one
 * credential a tool hook's call is made with, and the decision for an `mcp` hook's server.
 *
 * A trust record names the principal that granted it, never a credential, and that principal may
 * hold several. Each call uses exactly one, chosen afresh, which must:
 *
 * 1. belong to that principal and be in force (`currentForPrincipal`: unrevoked, unexpired, never
 *    a device's);
 * 2. hold `hooks.trust` itself, now: only a credential that could trust the hook acts for it. That
 *    grant is only ever held with an unrestricted scope, so no run or workflow is outside it;
 * 3. cover the whole call alone. Grants of two credentials are never added together.
 *
 * The first that does, in the credentials file's order, is used. `still` holds the call to that
 * very credential, synchronously: another is never swapped in half way.
 */
import type { AuditSink } from "./audit.js";
import { capabilityGrantCovers, grantCovers, holds, type Principal } from "./principal.js";

/** A principal's current authorities, read at each call. */
export type PrincipalsNow = (principalId: string) => readonly Principal[];

/** The credentials that may act for a hook `principalId` trusted, in order (rules 1 and 2). */
export function hookCredentials(principals: PrincipalsNow, principalId: string): Principal[] {
  return principals(principalId).filter((p) => p.id === principalId && !p.device && holds(p, "hooks.trust"));
}

/** `chosen` as it stands now, or `undefined` when it may no longer act for a hook. */
export function hookCredentialNow(principals: PrincipalsNow, chosen: Principal): Principal | undefined {
  return hookCredentials(principals, chosen.id).find((p) => p.credentialId === chosen.credentialId);
}

/** One `mcp` hook's use of a catalog server on the daemon's own host, as resolved for this call. */
export interface HookServerUse {
  readonly principalId: string;
  readonly hookRef: string;
  readonly deliveryId: string;
  readonly server: string;
  readonly hostId: string;
  /** `secretHostBinding` of that host. */
  readonly hostBinding: string;
  /** `mcpServerDefinitionDigest` of the server as defined now. */
  readonly definition: string;
  /** Its command meets `TRUSTED_EXECUTABLE_POLICY`; a grant naming the server needs that. */
  readonly trustedExecutable: boolean;
  /** Every secret its `env` names. */
  readonly secrets: readonly { readonly secret: string; readonly provider: string }[];
  /** The run the event belongs to, for the audit line; absent outside a run. */
  readonly runId?: string | undefined;
}

export type HookServerDecision =
  { readonly granted: true; readonly still: () => boolean } | { readonly granted: false };

/**
 * Decide and audit one use: `capability.use`, and `secret.use` when the server's `env` names
 * secrets, with the trusting principal as actor and the hook and delivery as target. A line names
 * the server and the secrets by id, never a value.
 */
export function hookServerUseAuthority(opts: {
  readonly principals: PrincipalsNow;
  readonly audit?: AuditSink | undefined;
}): (use: HookServerUse) => HookServerDecision {
  return (use) => {
    const serverCovered = (p: Principal) =>
      holds(p, "capabilities.use") &&
      capabilityGrantCovers(p.capabilities, {
        kind: "mcpServer",
        id: use.server,
        hostId: use.hostId,
        hostBinding: use.hostBinding,
        definition: use.definition,
        trustedExecutable: use.trustedExecutable,
      });
    const secretsCovered = (p: Principal) =>
      use.secrets.length === 0 ||
      (holds(p, "secrets.use") &&
        use.secrets.every((s) => grantCovers(p.secrets, { ...s, hostId: use.hostId, hostBinding: use.hostBinding })));
    const covers = (p: Principal) => serverCovered(p) && secretsCovered(p);
    const record = (event: "capability.use" | "secret.use", target: Record<string, string>, reason?: string) =>
      opts.audit?.record({
        at: new Date().toISOString(),
        event,
        transport: "hook",
        actor: { principal: use.principalId, kind: "credential" },
        target: {
          hook: use.hookRef.slice(0, 200),
          delivery: use.deliveryId.slice(0, 200),
          ...(use.runId !== undefined ? { runId: use.runId.slice(0, 200) } : {}),
          ...target,
        },
        outcome: reason === undefined ? "succeeded" : "denied",
        ...(reason === undefined ? {} : { code: "AUTH_FORBIDDEN", reason }),
      });
    const candidates = hookCredentials(opts.principals, use.principalId);
    const chosen = candidates.find(covers);
    const mcpServers = use.server.slice(0, 200);
    if (!chosen) {
      record(
        "capability.use",
        { mcpServers },
        candidates.length === 0
          ? "no current credential that may trust hooks"
          : candidates.some(serverCovered)
            ? "no single credential grants the server and its secrets"
            : `mcpServer '${mcpServers}' not granted`,
      );
      return { granted: false };
    }
    record("capability.use", { mcpServers });
    if (use.secrets.length)
      record("secret.use", {
        secrets: [...new Set(use.secrets.map((s) => s.secret))].sort().join(",").slice(0, 200),
      });
    return {
      granted: true,
      still: () => {
        const now = hookCredentialNow(opts.principals, chosen);
        return now !== undefined && covers(now);
      },
    };
  };
}
