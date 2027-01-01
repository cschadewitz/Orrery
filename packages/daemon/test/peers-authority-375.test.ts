/**
 * Peer collaboration's live grant (#373, #375): a participant operation goes ahead only while the
 * scope's root run's durable owner holds a current credential with `peers.use` whose scope admits
 * the root's workflow. Read again at every operation; refusals and mailbox facts are audited with
 * ids only. Synthetic credentials and runs only.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { OrreryError, peerRunScopeId, type PeerRegistration } from "@orrery/core";
import { JournalPeerService } from "@orrery/engine";
import { InMemoryMailboxJournal } from "@orrery/store";
import {
  CredentialStore,
  MemoryAuditSink,
  OwnershipStore,
  EVERY_CAPABILITY,
  UNRESTRICTED,
  credentialPeerAuthority,
  loopbackPeerAuthority,
  peerAuditSink,
  type Principal,
  type ResourceResolver,
} from "../src/auth/index.js";

beforeEach(() => vi.stubEnv("ORRERY_EXPERIMENTAL", "peer-collaboration"));
afterEach(() => vi.unstubAllEnvs());

const check = (overrides: object = {}) => ({
  operation: "send" as const,
  scopeId: peerRunScopeId("root"),
  rootRunId: "root",
  ownerPrincipalId: "casey",
  participantId: "ppt_X",
  ...overrides,
});

function fixture() {
  const credentials = new CredentialStore();
  const ownership = new OwnershipStore();
  const runs: Record<string, { workflowId: string; parentRunId?: string }> = {
    root: { workflowId: "team" },
    child: { workflowId: "team::n", parentRunId: "root" },
    orphan: { workflowId: "team" },
  };
  const resolver: ResourceResolver = {
    run: async (id) => runs[id],
    inputRun: async () => undefined,
    artifactRun: async () => undefined,
    claimRun: async () => undefined,
    workflowExists: () => true,
  };
  const audit = new MemoryAuditSink();
  const authorize = credentialPeerAuthority({ resolver, ownership, credentials, audit });
  return { credentials, ownership, audit, authorize };
}

describe("the peer live grant", () => {
  it("allows the root owner's current peers.use, and refuses once it is revoked", async () => {
    const f = fixture();
    f.ownership.record("root", "casey");
    const issued = await f.credentials.issue({
      principal: "casey",
      permissions: ["runs.read", "peers.use"],
      scope: UNRESTRICTED,
    });
    await f.authorize(check());
    expect(f.audit.records).toEqual([]);
    await f.credentials.revoke(issued.credential.id);
    await expect(f.authorize(check())).rejects.toMatchObject({ code: "PEER_FORBIDDEN" });
    expect(f.audit.records.map((r) => [r.event, r.outcome, r.actor?.principal, r.reason])).toEqual([
      ["peer.use", "denied", "casey", "no current grant"],
    ]);
  });

  it("refuses without peers.use, outside the credential's workflow scope, an unowned root, and a participant claiming another owner", async () => {
    const f = fixture();
    f.ownership.record("root", "casey");
    await f.credentials.issue({ principal: "casey", permissions: ["runs.read", "runs.start"], scope: UNRESTRICTED });
    await expect(f.authorize(check())).rejects.toMatchObject({ code: "PEER_FORBIDDEN" });
    await f.credentials.issue({
      principal: "casey",
      permissions: ["runs.read", "peers.use"],
      scope: { workflows: ["other"], runs: "all" },
    });
    await expect(f.authorize(check())).rejects.toMatchObject({ code: "PEER_FORBIDDEN" });
    await expect(f.authorize(check({ rootRunId: "orphan" }))).rejects.toMatchObject({ code: "PEER_FORBIDDEN" });
    await f.credentials.issue({ principal: "casey", permissions: ["runs.read", "peers.use"], scope: UNRESTRICTED });
    await f.authorize(check());
    await expect(f.authorize(check({ ownerPrincipalId: "mallory" }))).rejects.toMatchObject({
      code: "PEER_FORBIDDEN",
    });
    expect(f.audit.records.map((r) => r.reason)).toEqual([
      "peers.use not granted",
      "peers.use not granted",
      "run has no recorded owner",
      "participant owner is not the run's owner",
    ]);
  });

  it("closes the participant through the service when the owner's grant goes, and audits ids only", async () => {
    const f = fixture();
    f.ownership.record("root", "casey");
    const issued = await f.credentials.issue({
      principal: "casey",
      permissions: ["runs.read", "peers.use"],
      scope: UNRESTRICTED,
    });
    const service = new JournalPeerService({
      journal: new InMemoryMailboxJournal(),
      authorize: f.authorize,
      audit: peerAuditSink(f.audit),
    });
    const join = async (name: string) => {
      const p = await service.register({
        scope: { kind: "run", scopeId: peerRunScopeId("root"), rootRunId: "root" },
        binding: { kind: "step", runId: "child", delegationId: `step_${name}`, nodeId: name },
        groups: ["build-team"],
        label: name,
        ownerPrincipalId: "casey",
        attempt: { stepRunId: `step_${name}` },
        can: ["discover", "send", "receive"],
        deliveryMode: "tools",
        steer: false,
        inboxTurns: 1,
      } satisfies PeerRegistration);
      return { scopeId: p.scopeId, participantId: p.participantId, generation: p.generation };
    };
    const a = await join("api");
    const b = await join("web");
    await service.send(a, { to: [b.participantId], body: "a secret body", idempotencyKey: "k" });
    await f.credentials.revoke(issued.credential.id);
    await expect(service.claim(b, { via: "tools" })).rejects.toBeInstanceOf(OrreryError);
    const mailbox = f.audit.records.filter((r) => r.event === "peer.mailbox");
    expect(mailbox.map((r) => [r.operation, r.outcome, r.target?.participantId])).toEqual([
      ["peers.admitted", "succeeded", a.participantId],
      ["peers.revoked", "succeeded", b.participantId],
    ]);
    expect(JSON.stringify(f.audit.records)).not.toContain("secret body");
  });

  it("allows everything in loopback mode for an unrestricted principal that holds peers.use", async () => {
    const principal: Principal = {
      id: "local-unauthenticated",
      kind: "local",
      permissions: new Set(["runs.read", "peers.use"]),
      scope: UNRESTRICTED,
      secrets: "*",
      capabilities: EVERY_CAPABILITY,
    };
    const authorize = loopbackPeerAuthority(principal);
    await authorize(check({ ownerPrincipalId: "local-unauthenticated" }));
  });
});
