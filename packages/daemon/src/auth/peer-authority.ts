/**
 * Peer collaboration's live grant (#373, #375; experimental flag `peer-collaboration`): the
 * `authorize` the peer service asks before every participant operation, and the audit sink for
 * its facts.
 *
 * A participant runs under its scope's root run's durable owner. Each operation reads that
 * owner's credentials as they are now: one that is unrevoked, unexpired, holds `peers.use` and
 * whose workflow scope admits the root's workflow must exist. A revoked or narrowed credential
 * refuses the next operation (and the service closes the participant as `revoked`); nothing is
 * cached. The participant's own claim of an owner is checked against the durable record, never
 * believed.
 *
 * A principal participant (#1890) runs under its own principal instead: each operation reads that
 * principal's credentials as they are now, and one that is unrevoked, unexpired, holds
 * `peers.participate` and `runs.read`, and may read the scope's root run must exist. Revoking or
 * narrowing it refuses the next operation, and the service closes the participant as `revoked`.
 */
import { OrreryError } from "@orrery/core";
import type { PeerAuditFact, PeerAuthorityCheck } from "@orrery/engine";
import type { AuditSink } from "./audit.js";
import type { CredentialStore } from "./credentials.js";
import type { OwnershipStore } from "./ownership.js";
import { holds, isUnrestricted, workflowAllowed, type Principal } from "./principal.js";
import { RunAccess, type ResourceResolver, type RunRoot } from "./resources.js";

export type PeerAuthority = (check: PeerAuthorityCheck) => Promise<void>;

export interface PeerAuthorityOptions {
  /** The run's root and its workflow, or `undefined` when its parent chain cannot be read. */
  root(runId: string): Promise<RunRoot | undefined>;
  /** The principal recorded as owning a root run. */
  owner(rootRunId: string): string | undefined;
  /** Throws unless `principalId` is the root's durable owner. */
  verifyOwner(rootRunId: string, principalId: string): Promise<void>;
  /** That principal's current authorities: unrevoked, unexpired, read now. */
  principals(principalId: string): readonly Principal[];
  /**
   * Whether `principal` may read the root run now (#1890, a principal participant's scope). Absent:
   * no principal participant is authorized.
   */
  reads?(this: void, principal: Principal, rootRunId: string): Promise<boolean>;
  audit?: AuditSink | undefined;
}

const refused = (reason: string) =>
  new OrreryError("PEER_FORBIDDEN", "the run's owner may not use peer collaboration now", { reason });

/** The live-grant check. Refusals are audited; grants are not (the operation's own fact is). */
export function peerAuthority(opts: PeerAuthorityOptions): PeerAuthority {
  const deny = (check: PeerAuthorityCheck, principal: string | undefined, reason: string): never => {
    opts.audit?.record({
      at: new Date().toISOString(),
      event: "peer.use",
      transport: "engine",
      ...(principal ? { actor: { principal, kind: "credential" as const } } : {}),
      target: {
        runId: check.rootRunId.slice(0, 200),
        action: check.operation,
        scopeId: check.scopeId,
        ...(check.participantId ? { participantId: check.participantId } : {}),
      },
      outcome: "denied",
      code: "PEER_FORBIDDEN",
      reason,
    });
    throw refused(reason);
  };
  return async (check) => {
    const root = await opts.root(check.rootRunId);
    if (!root || root.rootRunId !== check.rootRunId) return deny(check, undefined, "run root unavailable");
    if (check.binding === "principal") {
      // A principal participant (#1890): its own principal, never the run's owner.
      const who = check.ownerPrincipalId;
      const reads = opts.reads;
      const current = opts.principals(who).filter((p) => p.id === who);
      const able = current.filter((p) => holds(p, "peers.participate") && holds(p, "runs.read"));
      if (!able.length) return deny(check, who, current.length ? "peers.participate not granted" : "no current grant");
      for (const principal of able) if (reads && (await reads(principal, root.rootRunId))) return;
      return deny(check, who, "run not visible");
    }
    const owner = opts.owner(root.rootRunId);
    if (!owner) return deny(check, undefined, "run has no recorded owner");
    if (owner !== check.ownerPrincipalId) return deny(check, owner, "participant owner is not the run's owner");
    try {
      await opts.verifyOwner(root.rootRunId, owner);
    } catch {
      return deny(check, owner, "run ownership is not durable");
    }
    const principals = opts.principals(owner).filter((p) => p.id === owner);
    if (!principals.some((p) => holds(p, "peers.use") && workflowAllowed(p.scope, root.workflowId)))
      return deny(check, owner, principals.length ? "peers.use not granted" : "no current grant");
  };
}

/** Token mode: the root owner's current credentials decide, read again at every operation. */
export function credentialPeerAuthority(opts: {
  resolver: ResourceResolver;
  ownership: OwnershipStore;
  credentials: Pick<CredentialStore, "currentForPrincipal">;
  audit?: AuditSink | undefined;
}): PeerAuthority {
  const access = new RunAccess(opts.resolver, opts.ownership);
  return peerAuthority({
    root: (runId) => access.root(runId),
    owner: (root) => opts.ownership.owner(root),
    verifyOwner: (root, principalId) => opts.ownership.verify(root, principalId),
    principals: (id) => opts.credentials.currentForPrincipal(id),
    reads: (principal, rootRunId) => access.allows(principal, rootRunId, "read"),
    audit: opts.audit,
  });
}

/**
 * Loopback compatibility mode: every caller is the one local principal, which holds every owner
 * permission (`peers.use` with the flag on), and no ownership is recorded.
 */
export function loopbackPeerAuthority(principal: Principal, audit?: AuditSink): PeerAuthority {
  if (!isUnrestricted(principal.scope)) throw new Error("loopback peer authority needs an unrestricted principal");
  return peerAuthority({
    root: async (runId) => ({ rootRunId: runId, workflowId: "*" }),
    owner: () => principal.id,
    verifyOwner: async () => {},
    principals: () => [principal],
    reads: async () => true,
    audit,
  });
}

/** The peer service's facts as audit records: ids, codes and reasons, never a body. */
export function peerAuditSink(audit: AuditSink): (fact: PeerAuditFact) => void {
  return (fact) =>
    audit.record({
      at: new Date().toISOString(),
      event: "peer.mailbox",
      transport: "engine",
      ...(fact.principalId ? { actor: { principal: fact.principalId, kind: "credential" as const } } : {}),
      operation: `peers.${fact.action}`,
      target: {
        scopeId: fact.scopeId,
        ...(fact.participantId ? { participantId: fact.participantId } : {}),
        ...(fact.messageId ? { messageId: fact.messageId } : {}),
        ...(fact.recipients !== undefined ? { recipients: String(fact.recipients) } : {}),
      },
      outcome: fact.action === "refused" ? "denied" : "succeeded",
      ...(fact.code ? { code: fact.code } : {}),
      ...(fact.reason ? { reason: fact.reason } : {}),
    });
}

/** One live delivery attempt (#1854), as the engine's `LiveAuditEntry` reports it: never the text. */
export interface PeerLiveAuditFact {
  readonly stepRunId: string;
  readonly nodeId: string;
  readonly source: "peer" | "operator";
  readonly principalId?: string | undefined;
  readonly participantId?: string | undefined;
  readonly turnId?: string | undefined;
  readonly outcome: "steered" | "queued-for-checkpoint" | "refused";
  readonly reason?: string | undefined;
  readonly messageIds: readonly string[];
  readonly redeliveries?: number | undefined;
  readonly bytes: number;
}

/**
 * The orchestrator's live delivery audit (#1854) into the daemon's audit log: every attempt to
 * reach a running turn, by a peer's steer request or an operator's guidance, with ids, counts and
 * the outcome. An operator's attempt names its principal as the actor; a peer's names none (the
 * sender is on the message, whose admission was audited).
 */
export function peerLiveAuditSink(audit: AuditSink): (fact: PeerLiveAuditFact) => void {
  return (fact) =>
    audit.record({
      at: new Date().toISOString(),
      event: "peer.mailbox",
      transport: "engine",
      ...(fact.source === "operator" && fact.principalId
        ? { actor: { principal: fact.principalId, kind: "credential" as const } }
        : {}),
      operation: `peers.steer.${fact.source}`,
      target: {
        stepRunId: fact.stepRunId,
        nodeId: fact.nodeId,
        ...(fact.participantId ? { participantId: fact.participantId } : {}),
        ...(fact.turnId ? { turnId: fact.turnId } : {}),
        outcome: fact.outcome,
        messages: String(fact.messageIds.length),
        ...(fact.redeliveries ? { redeliveries: String(fact.redeliveries) } : {}),
        bytes: String(fact.bytes),
      },
      outcome: fact.outcome === "refused" ? "denied" : "succeeded",
      ...(fact.reason ? { reason: fact.reason } : {}),
    });
}
