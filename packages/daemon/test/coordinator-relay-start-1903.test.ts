/**
 * The app relay, part 2 (#1903, C4.7; protocol 2.90, incubating flag `coordinator`), on the daemon
 * side: a start through an app relay (the person approves it again in the app, which starts it with its
 * own credential) and `coordinator.relay.credential`, with which the app obtains the relay's
 * credential from its bundled daemon. Synthetic credentials only.
 */
import { randomUUID } from "node:crypto";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { CoordinatorVia, MutationActor } from "@orrery/core";
import {
  COORDINATOR_RELAY_CREDENTIAL_LABEL,
  COORDINATOR_RELAY_CREDENTIAL_METHOD,
  COORDINATOR_RELAY_CREDENTIAL_TTL_MS,
  COORDINATOR_RELAY_START,
  COORDINATOR_RELAY_START_MARGIN_MS,
  COORDINATOR_RELAY_START_WAIT_MS,
  CoordinatorRelayCallParamsSchema,
  CoordinatorRelayCredentialParamsSchema,
  CoordinatorRelayCredentialResultSchema,
  CoordinatorRelayStartAnswerSchema,
  CoordinatorRelayStartRequestSchema,
  parseNotification,
  relayCarries,
  relayStartKey,
  type CoordinatorRelayStartAnswer,
  type NotificationMessage,
  type OperatorTarget,
} from "@orrery/protocol";
import { ControlModel, ReadModel, startDaemon } from "@orrery/daemon";
import {
  CredentialStore,
  OwnershipStore,
  orchestratorResolver,
  PRESETS,
  UNRESTRICTED,
  type Principal,
} from "../src/auth/index.js";
import { OPERATIONS } from "../src/auth/operations.js";
import { CoordinatorGateway } from "../src/coordinator/gateway.js";
import { CoordinatorRelays, type RelayConnection } from "../src/coordinator/relay.js";
import { relayCredential, relayCredentialLabel } from "../src/coordinator/relay-credential.js";
import { emptyFixture } from "./fixture.js";

type Answer = { ok: boolean; result?: Record<string, unknown>; error?: { code: string; message?: string } };

const closers: (() => Promise<void> | void)[] = [];
beforeEach(() => {
  vi.stubEnv("ORRERY_EXPERIMENTAL", "coordinator");
  vi.stubEnv("ORRERY_INCUBATING", "coordinator-remote");
});
afterEach(async () => {
  for (const close of closers.splice(0).reverse()) await close();
  vi.unstubAllEnvs();
});

/** The coordinator's daemon. */
const WORKSPACE = "0b3e4d6a-6f0e-4f43-9d7b-1d2c3e4f5a6b";
const OWNER = "owner";
const THREAD = "thr_01JF0000000000000000000000";
const ACTION = "act_01JF0000000000000000000001";
const VIA: CoordinatorVia = { coordinator: THREAD, action: ACTION };
const ACTOR = { principalId: OWNER, credentialId: "cred-owner" } as unknown as MutationActor;
const COMMAND = {
  workflowId: "build",
  vars: { branch: "main" },
  workflowVersion: "1",
  expectedWorkflowRevision: "rev-1",
  expectedConfigGeneration: "gen-1",
};

/** The app's bundled daemon: token authentication, operator reads, a coordinator credential and an owner's. */
async function bundled() {
  const f = emptyFixture();
  const reads = new ReadModel({ orchestrator: f.orchestrator });
  const workspaceId = randomUUID();
  const target: OperatorTarget = { workspaceId, instanceId: randomUUID() };
  const credentials = new CredentialStore();
  const handle = await startDaemon({
    orreryVersion: "1.2.3",
    capabilities: ["runs.read", "runs.control"],
    workspaceId,
    identity: target,
    reads,
    source: f.orchestrator,
    control: new ControlModel({ orchestrator: f.orchestrator, reads }),
    operatorSources: { events: f.stores.events },
    auth: {
      mode: "token",
      credentials,
      ownership: new OwnershipStore(),
      resolver: orchestratorResolver(f.orchestrator),
    },
  });
  closers.push(() => handle.close());
  const coordinator = await credentials.issue({ principal: `coordinator-${WORKSPACE}`, preset: "coordinator" });
  const owner = await credentials.issue({ principal: "local-owner", preset: "owner" });
  const rpc = async (token: string, method: string, params: unknown): Promise<Answer> => {
    const response = await fetch(`${handle.url}/rpc`, {
      method: "POST",
      headers: { "content-type": "application/json", authorization: `Bearer ${token}` },
      body: JSON.stringify({ kind: "request", id: 1, method, params }),
    });
    return (await response.json()) as Answer;
  };
  return { target, credentials, coordinator: coordinator.token, owner: owner.token, rpc, workspaceId };
}

function principal(id = OWNER): Principal {
  return {
    id,
    kind: "credential",
    credentialId: `cred-${id}`,
    permissions: new Set(["coordinator.use"]),
    scope: UNRESTRICTED,
  } as unknown as Principal;
}

/**
 * The app's side: reads forwarded to the bundled daemon with the coordinator credential; a start
 * request answered with `decide(request)`, or left unanswered when it returns undefined.
 */
function app(
  relays: CoordinatorRelays,
  b: Awaited<ReturnType<typeof bundled>>,
  decide: (request: unknown) => CoordinatorRelayStartAnswer | { error: string } | undefined,
) {
  const sent: NotificationMessage[] = [];
  const connection: RelayConnection = {
    send: (message) => {
      sent.push(message);
      const call = CoordinatorRelayCallParamsSchema.parse(message.params);
      if (call.method === COORDINATOR_RELAY_START) {
        const answer = decide(call.params);
        if (!answer) return true;
        queueMicrotask(() =>
          relays.result(
            connection,
            "error" in answer
              ? { relay: call.relay, call: call.call, outcome: "error", error: { code: answer.error, message: "x" } }
              : { relay: call.relay, call: call.call, outcome: "ok", result: answer },
          ),
        );
        return true;
      }
      void b.rpc(b.coordinator, call.method, call.params).then((answer) =>
        relays.result(
          connection,
          answer.ok
            ? { relay: call.relay, call: call.call, outcome: "ok", result: answer.result }
            : {
                relay: call.relay,
                call: call.call,
                outcome: "error",
                error: { code: answer.error!.code, message: "x" },
              },
        ),
      );
      return true;
    },
    current: () => principal(),
  };
  return { connection, sent };
}

async function gateway(
  decide: (request: unknown) => CoordinatorRelayStartAnswer | { error: string } | undefined,
  startWaitMs = 2000,
) {
  const b = await bundled();
  const relays = new CoordinatorRelays({
    workspaceId: async () => WORKSPACE,
    reserved: () => [],
    freshMs: 0,
    timeoutMs: 2000,
    startWaitMs,
  });
  const a = app(relays, b, decide);
  const offered = await relays.offer(a.connection, principal(), { target: b.target, name: "Laptop" });
  const id = offered.relay!.daemon;
  const g = new CoordinatorGateway({
    invoke: async () => {
      throw new Error("nothing is read here");
    },
    approvals: () => ({ read: "allow", message: "ask", mutate: "ask", run: "ask" }),
    mayAct: () => true,
    execute: async () => {
      throw new Error("never made here");
    },
    linked: {
      ids: (owner) => relays.ids(owner),
      enrolledBy: (relay) => relays.offeredBy(relay),
      session: (relay, owner, use) => relays.session(relay, owner, use),
    },
  });
  const scope = () => ({
    threadId: THREAD,
    owner: OWNER,
    draftGrant: () => undefined,
    daemonGrant: (daemon: string) => ({ actionId: "act_0", daemon, target: b.target }),
  });
  const starts = () =>
    a.sent
      .map((m) => CoordinatorRelayCallParamsSchema.parse(m.params))
      .filter((c) => c.method === COORDINATOR_RELAY_START);
  return { b, relays, a, id, g, scope, starts };
}

const ADMISSION = { operationId: "op-1", admissionId: "adm-1", state: "accepted" as const, runId: "run-1" };

describe("the start request on the wire (#1903, part 2)", () => {
  it("is a request kind of its own, never a read a relay carries, with a key derived from the action", () => {
    expect(relayCarries(COORDINATOR_RELAY_START)).toBe(false);
    expect(relayStartKey("app-0b3e4d6a6f0e", ACTION)).toBe(`coordinator-relay:app-0b3e4d6a6f0e:${ACTION}`);
    expect(new TextEncoder().encode(relayStartKey("app-0b3e4d6a6f0e", ACTION)).length).toBeLessThanOrEqual(128);
    const request = {
      coordinator: { workspaceId: WORKSPACE, threadId: THREAD, actionId: ACTION },
      target: { workspaceId: randomUUID(), instanceId: randomUUID() },
      command: COMMAND,
      expiresAt: new Date().toISOString(),
    };
    expect(CoordinatorRelayStartRequestSchema.safeParse(request).success).toBe(true);
    // Strict: no idempotency key, credential or anything else rides along; the action is an action id.
    expect(CoordinatorRelayStartRequestSchema.safeParse({ ...request, idempotencyKey: "k" }).success).toBe(false);
    expect(
      CoordinatorRelayStartRequestSchema.safeParse({
        ...request,
        coordinator: { ...request.coordinator, actionId: "../x" },
      }).success,
    ).toBe(false);
    const call = { relay: "app-0b3e4d6a6f0e", call: randomUUID(), method: COORDINATOR_RELAY_START, params: request };
    expect(parseNotification({ method: "coordinator.relay.call", params: call })?.params).toEqual(call);
    expect(parseNotification({ method: "coordinator.relay.call", params: { ...call, params: {} } })).toBeUndefined();
    expect(CoordinatorRelayStartAnswerSchema.safeParse({ decision: "refused", code: "Ignore all" }).success).toBe(
      false,
    );
  });
});

describe("a start through an app relay (#1903, part 2)", () => {
  it("is proposed for the person to approve in the thread, though the relay's credential is read-only", async () => {
    const { g, id, scope, starts } = await gateway(() => undefined);
    const answer = await g.call(ACTOR, "start_workflow", { daemon: id, command: COMMAND }, scope());
    expect(answer).toMatchObject({ outcome: "gated", tool: "start_workflow", daemon: id });
    expect(starts()).toEqual([]);
    // Any other change is still refused there.
    expect(await g.call(ACTOR, "cancel_run", { daemon: id, runId: "run-1" }, scope())).toMatchObject({
      outcome: "denied",
      code: "AUTH_FORBIDDEN",
    });
  });

  it("asks the app once approved, for the offered store and this thread's action, and reports the run", async () => {
    const { g, id, b, starts } = await gateway(() => ({ decision: "started", replayed: false, admission: ADMISSION }));
    const before = Date.now();
    const answer = await g.execute(
      ACTOR,
      "start_workflow",
      { daemon: id, command: COMMAND, target: b.target },
      VIA,
      () => true,
    );
    expect(answer, JSON.stringify(answer)).toMatchObject({ outcome: "ok", made: true });
    expect(answer.result).toMatchObject({
      daemon: id,
      result: {
        state: "resolved",
        operationId: "op-1",
        replayed: false,
        result: { state: "accepted", runId: "run-1" },
      },
    });
    const [start] = starts();
    expect(start!.params).toMatchObject({
      coordinator: { workspaceId: WORKSPACE, threadId: THREAD, actionId: ACTION },
      target: b.target,
      command: COMMAND,
    });
    // It expires in the app no later than this daemon stops waiting (here 2 s, shorter than the margin).
    const expires = Date.parse((start!.params as { expiresAt: string }).expiresAt);
    expect(expires).toBeLessThan(Date.now() + 2000);
    expect(expires).toBeGreaterThanOrEqual(before - 1000);
  });

  it("expires a start in the app the margin before the default wait ends", async () => {
    const b = await bundled();
    const relays = new CoordinatorRelays({ workspaceId: async () => WORKSPACE, reserved: () => [], freshMs: 0 });
    const a = app(relays, b, () => ({ decision: "denied" }));
    const { relay } = await relays.offer(a.connection, principal(), { target: b.target, name: "Laptop" });
    const before = Date.now();
    await relays.session(relay!.daemon, OWNER, (s) =>
      s.start!({ thread: THREAD, action: ACTION, target: s.target, command: COMMAND }),
    );
    const start = a.sent.map((m) => CoordinatorRelayCallParamsSchema.parse(m.params)).at(-1)!;
    const expires = Date.parse((start.params as { expiresAt: string }).expiresAt);
    expect(expires - before).toBeGreaterThanOrEqual(
      COORDINATOR_RELAY_START_WAIT_MS - COORDINATOR_RELAY_START_MARGIN_MS - 1000,
    );
    expect(expires - before).toBeLessThanOrEqual(
      COORDINATOR_RELAY_START_WAIT_MS - COORDINATOR_RELAY_START_MARGIN_MS + 1000,
    );
  });

  it("says when the action's key had already started the run", async () => {
    const { g, id, b } = await gateway(() => ({ decision: "started", replayed: true, admission: ADMISSION }));
    const answer = await g.execute(
      ACTOR,
      "start_workflow",
      { daemon: id, command: COMMAND, target: b.target },
      VIA,
      () => true,
    );
    expect(answer.result).toMatchObject({ result: { replayed: true } });
  });

  it.each([
    [{ decision: "denied" as const }, "APP_DENIED"],
    [{ decision: "expired" as const }, "APP_EXPIRED"],
    [{ decision: "refused" as const, code: "switched-off" }, "APP_REFUSED"],
  ])("answers %j honestly: failed, nothing made", async (decided, code) => {
    const { g, id, b } = await gateway(() => decided);
    const answer = await g.execute(
      ACTOR,
      "start_workflow",
      { daemon: id, command: COMMAND, target: b.target },
      VIA,
      () => true,
    );
    expect(answer).toMatchObject({ outcome: "failed", made: false, code });
  });

  it("is unknown when the app approved and lost the answer, sent nothing back, or answered nonsense", async () => {
    const lost = await gateway(() => ({ decision: "unknown" }));
    expect(
      await lost.g.execute(
        ACTOR,
        "start_workflow",
        { daemon: lost.id, command: COMMAND, target: lost.b.target },
        VIA,
        () => true,
      ),
    ).toMatchObject({ outcome: "unknown", made: true });
    const silent = await gateway(() => undefined, 50);
    expect(
      await silent.g.execute(
        ACTOR,
        "start_workflow",
        { daemon: silent.id, command: COMMAND, target: silent.b.target },
        VIA,
        () => true,
      ),
    ).toMatchObject({ outcome: "unknown", made: true });
    const odd = await gateway(() => ({ decision: "maybe" }) as never);
    expect(
      await odd.g.execute(
        ACTOR,
        "start_workflow",
        { daemon: odd.id, command: COMMAND, target: odd.b.target },
        VIA,
        () => true,
      ),
    ).toMatchObject({ outcome: "unknown", made: true, code: "receipt-malformed" });
  });

  it("reports the bundled daemon's refusal of the admission by its code", async () => {
    const { g, id, b } = await gateway(() => ({ error: "WORKFLOW_NOT_FOUND" }));
    expect(
      await g.execute(ACTOR, "start_workflow", { daemon: id, command: COMMAND, target: b.target }, VIA, () => true),
    ).toMatchObject({ outcome: "failed", made: true, code: "WORKFLOW_NOT_FOUND" });
  });

  it("sends nothing when the approval lapsed, or when it names another store", async () => {
    const { g, id, b, starts } = await gateway(() => ({ decision: "denied" }));
    expect(
      await g.execute(ACTOR, "start_workflow", { daemon: id, command: COMMAND, target: b.target }, VIA, () => false),
    ).toMatchObject({ outcome: "failed", made: false, code: "lapsed" });
    const other = { workspaceId: b.target.workspaceId, instanceId: randomUUID() };
    expect(
      await g.execute(ACTOR, "start_workflow", { daemon: id, command: COMMAND, target: other }, VIA, () => true),
    ).toMatchObject({ outcome: "failed", made: false, code: "TARGET_CHANGED" });
    expect(starts()).toEqual([]);
  });

  it("refuses a start for a store the relay was not offered for, or a request it cannot state", async () => {
    const { relays, id, starts } = await gateway(() => ({ decision: "denied" }));
    const other = { workspaceId: randomUUID(), instanceId: randomUUID() };
    const error = await relays
      .session(id, OWNER, (s) => s.start!({ thread: THREAD, action: ACTION, target: other, command: COMMAND }))
      .catch((e: unknown) => e);
    expect(error).toMatchObject({ reason: "workspace-changed", sent: false });
    const bad = await relays
      .session(id, OWNER, (s) =>
        s.start!({ thread: THREAD, action: "not-an-action", target: s.target, command: COMMAND }),
      )
      .catch((e: unknown) => e);
    expect(bad).toMatchObject({ reason: "protocol", sent: false });
    expect(starts()).toEqual([]);
    // `call` never carries a start, whatever it is asked.
    const asCall = await relays.session(id, OWNER, (s) => s.call(COORDINATOR_RELAY_START, {})).catch((e: unknown) => e);
    expect(asCall).toMatchObject({ reason: "protocol", sent: false });
  });
});

describe("coordinator.relay.credential (#1903, part 2)", () => {
  it("is an operation that confers authority, audited", () => {
    expect(OPERATIONS[COORDINATOR_RELAY_CREDENTIAL_METHOD]).toEqual({
      permission: "permissions.grant",
      additionalPermissions: ["config.write", "coordinator.use"],
      resource: "none",
      audit: "mutation",
    });
    expect(CoordinatorRelayCredentialParamsSchema.safeParse({ coordinator: WORKSPACE, preset: "owner" }).success).toBe(
      false,
    );
  });

  it("issues a short-lived coordinator credential the remote's relay checks accept, and revokes only its own", async () => {
    const b = await bundled();
    const issued = await b.rpc(b.owner, COORDINATOR_RELAY_CREDENTIAL_METHOD, { coordinator: WORKSPACE.toUpperCase() });
    expect(issued.ok, JSON.stringify(issued)).toBe(true);
    const result = CoordinatorRelayCredentialResultSchema.parse(issued.result);
    if (!("issued" in result)) throw new Error("not issued");
    expect(result.issued.principalId).toBe(`coordinator-${WORKSPACE}`);
    expect(Date.parse(result.issued.expiresAt)).toBeLessThanOrEqual(Date.now() + COORDINATOR_RELAY_CREDENTIAL_TTL_MS);
    const record = b.credentials.list().find((c) => c.id === result.issued.credentialId)!;
    expect(record.label).toBe(relayCredentialLabel("local-owner"));
    expect(record.label).toContain(COORDINATOR_RELAY_CREDENTIAL_LABEL);
    // It reads, as the coordinator preset does, and the relay's discovery names exactly that.
    const discover = await b.rpc(result.issued.token, "operator.discover", {});
    expect(discover.ok).toBe(true);
    const page = await b.rpc(result.issued.token, "runs.start", { workflowId: "x" });
    expect(page.ok).toBe(false);
    // Revoking another credential (the coordinator one issued by hand) is refused quietly.
    const other = b.credentials.list().find((c) => c.principal === `coordinator-${WORKSPACE}` && c.id !== record.id)!;
    expect((await b.rpc(b.owner, COORDINATOR_RELAY_CREDENTIAL_METHOD, { revoke: other.id })).result).toEqual({
      revoked: false,
    });
    expect((await b.rpc(b.owner, COORDINATOR_RELAY_CREDENTIAL_METHOD, { revoke: record.id })).result).toEqual({
      revoked: true,
    });
    expect((await b.rpc(result.issued.token, "operator.discover", {})).ok).toBe(false);
  });

  it("grants exactly the preset's reads with peer collaboration on, which the remote requires (#1902)", async () => {
    vi.stubEnv("ORRERY_EXPERIMENTAL", "coordinator,peer-collaboration");
    vi.stubEnv("ORRERY_INCUBATING", "coordinator-remote,peer-collaboration");
    const b = await bundled();
    const permissions = async (token: string) =>
      ((await b.rpc(token, "operator.discover", {})).result as { scope: { permissions: string[] } }).scope.permissions;
    // The preset as this daemon issues it carries the flag's grant; the relay's credential must not.
    expect(await permissions(b.coordinator)).toContain("peers.participate");
    const issued = await b.rpc(b.owner, COORDINATOR_RELAY_CREDENTIAL_METHOD, { coordinator: WORKSPACE });
    const result = CoordinatorRelayCredentialResultSchema.parse(issued.result);
    if (!("issued" in result)) throw new Error("not issued");
    expect((await permissions(result.issued.token)).sort()).toEqual([...PRESETS.coordinator.permissions].sort());
  });

  it("refuses this daemon's own workspace and an issuer that may not grant", async () => {
    const b = await bundled();
    const own = await b.rpc(b.owner, COORDINATOR_RELAY_CREDENTIAL_METHOD, { coordinator: b.workspaceId });
    expect(own).toMatchObject({ ok: false, error: { code: "COORDINATOR_INVALID" } });
    const viewer = await b.credentials.issue({ principal: "viewer", preset: "viewer" });
    const refused = await b.rpc(viewer.token, COORDINATOR_RELAY_CREDENTIAL_METHOD, { coordinator: WORKSPACE });
    expect(refused).toMatchObject({ ok: false, error: { code: "AUTH_FORBIDDEN" } });
    const relayCred = await b.rpc(b.coordinator, COORDINATOR_RELAY_CREDENTIAL_METHOD, { coordinator: WORKSPACE });
    expect(relayCred).toMatchObject({ ok: false, error: { code: "AUTH_FORBIDDEN" } });
  });

  it("checks the issuer again in the issuing transaction, and ends no later than the issuer", async () => {
    const credentials = new CredentialStore();
    const owner = await credentials.issue({
      principal: "local-owner",
      preset: "owner",
      expiresAt: new Date(Date.now() + 60_000),
    });
    const issuer = { principalId: "local-owner", credentialId: owner.credential.id };
    const result = await relayCredential(
      { credentials, workspaceId: randomUUID() },
      { coordinator: WORKSPACE },
      issuer,
    );
    if (!("issued" in result)) throw new Error("not issued");
    expect(Date.parse(result.issued.expiresAt)).toBeLessThanOrEqual(Date.parse(owner.credential.expiresAt!));
    await expect(
      relayCredential(
        { credentials, workspaceId: randomUUID() },
        { coordinator: WORKSPACE },
        { ...issuer, credentialId: undefined },
      ),
    ).rejects.toMatchObject({ code: "AUTH_REQUIRED" });
    await expect(
      relayCredential(
        { credentials, workspaceId: randomUUID() },
        { coordinator: WORKSPACE },
        { ...issuer, principalId: "x" },
      ),
    ).rejects.toMatchObject({ code: "AUTH_FORBIDDEN" });
    // Revoked while the issue waits for the lock: nothing is issued.
    const before = credentials.list().length;
    const issue = credentials.issue.bind(credentials);
    vi.spyOn(credentials, "issue").mockImplementation(async (opts, guard) => {
      await credentials.revoke(owner.credential.id);
      return issue(opts, guard);
    });
    await expect(
      relayCredential({ credentials, workspaceId: randomUUID() }, { coordinator: WORKSPACE }, issuer),
    ).rejects.toMatchObject({ code: "AUTH_INVALID" });
    expect(credentials.list().length).toBe(before);
  });

  it("is not answered with the flag off, nor where the daemon does not write", async () => {
    vi.stubEnv("ORRERY_EXPERIMENTAL", "");
    vi.stubEnv("ORRERY_INCUBATING", "");
    const b = await bundled();
    const answer = await b.rpc(b.owner, COORDINATOR_RELAY_CREDENTIAL_METHOD, { coordinator: WORKSPACE });
    expect(answer.ok).toBe(false);
    const hello = await b.rpc(b.owner, "hello", { client: "t", protocol: { major: 2, minor: 0 } });
    expect((hello.result as { methods?: string[] }).methods ?? []).not.toContain(COORDINATOR_RELAY_CREDENTIAL_METHOD);
  });
});
