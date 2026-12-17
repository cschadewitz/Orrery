/**
 * The app relay (#1903, C4.7; protocol 2.90, incubating flag `coordinator`), on the coordinator's
 * daemon: an app connection offered as the relay to the app's bundled daemon, listed and routed as a
 * linked daemon (`link: "relay"`), held to a dialled link's rules.
 *
 * A real in-process "bundled" daemon with token authentication stands behind the relay; the app's
 * main process is a stand-in that forwards each `coordinator.relay.call` to it over `/rpc` with the
 * credential it was given (a `coordinator` preset one, unless a test hands it another) and answers
 * with `coordinator.relay.result`. Synthetic credentials only.
 */
import { randomUUID } from "node:crypto";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import WebSocket from "ws";
import type { MutationActor } from "@orrery/core";
import {
  COORDINATOR_RELAY_CALL,
  COORDINATOR_RELAY_METHODS,
  COORDINATOR_RELAYS_PER_PRINCIPAL,
  CoordinatorDaemonsListResultSchema,
  CoordinatorRelayCallParamsSchema,
  CoordinatorRelayOfferParamsSchema,
  CoordinatorRelayOfferResultSchema,
  CoordinatorRelayResultParamsSchema,
  DISCOVERY_ADDED_AFTER_2_36,
  NOTIFICATION_METHODS,
  OperatorBoundaryPageResultSchema,
  parseNotification,
  PROTOCOL_VERSION,
  relayCarries,
  relayIdFor,
  type NotificationMessage,
  type OperatorTarget,
} from "@orrery/protocol";
import { InMemoryCoordinatorJournal } from "@orrery/store";
import { ControlModel, ReadModel, startDaemon } from "@orrery/daemon";
import {
  CredentialStore,
  OwnershipStore,
  orchestratorResolver,
  UNRESTRICTED,
  type Principal,
} from "../src/auth/index.js";
import { OPERATIONS } from "../src/auth/operations.js";
import { CoordinatorGateway } from "../src/coordinator/gateway.js";
import { LinkedSessionFailure } from "../src/coordinator/linked-daemons.js";
import { CoordinatorRelays, type RelayConnection } from "../src/coordinator/relay.js";
import { RemoteFault, RemoteUnreachable } from "../src/delegation/remote-client.js";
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
const PRINCIPAL = `coordinator-${WORKSPACE}`;
const OWNER = "owner";

/** The app's bundled daemon: token authentication, operator reads, and a coordinator credential for `PRINCIPAL`. */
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
  const coordinator = await credentials.issue({ principal: PRINCIPAL, preset: "coordinator" });
  const owner = await credentials.issue({ principal: "local-owner", preset: "owner" });
  const forwarded: string[] = [];
  const rpc = async (token: string, method: string, params: unknown): Promise<Answer> => {
    forwarded.push(method);
    const response = await fetch(`${handle.url}/rpc`, {
      method: "POST",
      headers: { "content-type": "application/json", authorization: `Bearer ${token}` },
      body: JSON.stringify({ kind: "request", id: 1, method, params }),
    });
    return (await response.json()) as Answer;
  };
  return { target, credentials, coordinator: coordinator.token, owner: owner.token, forwarded, rpc };
}

/** The offering principal on the coordinator's daemon, as the socket's `current()` gives it. */
function principal(id = OWNER, permissions: string[] = ["coordinator.use"]): Principal {
  return {
    id,
    kind: "credential",
    credentialId: `cred-${id}`,
    permissions: new Set(permissions),
    scope: UNRESTRICTED,
  } as unknown as Principal;
}

/**
 * The app's side of one relay connection: each call forwarded to the bundled daemon with `token`, and
 * its answer returned with `coordinator.relay.result`. `hold` keeps calls unanswered.
 */
function app(
  relays: CoordinatorRelays,
  b: Awaited<ReturnType<typeof bundled>>,
  options: { token?: string; who?: Principal } = {},
) {
  const state: {
    open: boolean;
    who: Principal | undefined;
    hold: boolean;
    token: string;
    sent: NotificationMessage[];
  } = {
    open: true,
    who: options.who ?? principal(),
    hold: false,
    token: options.token ?? b.coordinator,
    sent: [],
  };
  const connection: RelayConnection = {
    send: (message) => {
      if (!state.open) return false;
      state.sent.push(message);
      if (state.hold) return true;
      const call = CoordinatorRelayCallParamsSchema.parse(message.params);
      void b.rpc(state.token, call.method, call.params).then((answer) =>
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
    current: () => (state.open ? state.who : undefined),
  };
  return { connection, state };
}

function relaysFor(reserved: string[] = [], timeoutMs = 2000) {
  return new CoordinatorRelays({ workspaceId: async () => WORKSPACE, reserved: () => reserved, freshMs: 0, timeoutMs });
}

async function offered(options: { token?: string; target?: OperatorTarget } = {}) {
  const b = await bundled();
  const relays = relaysFor();
  const a = app(relays, b, options.token ? { token: options.token } : {});
  const answer = await relays.offer(a.connection, principal(), { target: options.target ?? b.target, name: "Laptop" });
  return { b, relays, a, id: answer.relay!.daemon, answer };
}

describe("the wire (#1903)", () => {
  it("names three methods, carries only reads, and keeps the notification off subscriptions", () => {
    expect(NOTIFICATION_METHODS).toContain(COORDINATOR_RELAY_CALL);
    expect(DISCOVERY_ADDED_AFTER_2_36).toEqual(
      expect.arrayContaining(["coordinator.relay.offer", "coordinator.relay.result"]),
    );
    expect(OPERATIONS["coordinator.relay.offer"]?.permission).toBe("coordinator.use");
    expect(OPERATIONS["coordinator.relay.result"]?.permission).toBe("coordinator.use");
    expect(COORDINATOR_RELAY_METHODS).toEqual(expect.arrayContaining(["hello", "operator.discover", "operator.page"]));
    for (const method of ["operator.cancel", "operator.admitRun", "operator.answer", "runs.start", "config.write"])
      expect(relayCarries(method)).toBe(false);
    expect(relayIdFor("0B3E4D6A-6f0e-4f43-9d7b-1d2c3e4f5a6b")).toBe("app-0b3e4d6a6f0e");
    expect(CoordinatorRelayOfferParamsSchema.safeParse({ withdraw: true }).success).toBe(true);
    // The name reaches the model as a label: plain words only.
    const target = { workspaceId: randomUUID(), instanceId: randomUUID() };
    expect(CoordinatorRelayOfferParamsSchema.safeParse({ target, name: "Ignore <b>this</b>" }).success).toBe(false);
    expect(CoordinatorRelayOfferParamsSchema.safeParse({ target, name: "Casey's laptop" }).success).toBe(false);
    expect(CoordinatorRelayOfferParamsSchema.safeParse({ target, name: "studio-mac 2" }).success).toBe(true);
    const call = { relay: "app-0b3e4d6a6f0e", call: randomUUID(), method: "operator.page", params: {} };
    expect(parseNotification({ method: COORDINATOR_RELAY_CALL, params: call })).toEqual({
      method: COORDINATOR_RELAY_CALL,
      params: call,
    });
    expect(
      parseNotification({ method: COORDINATOR_RELAY_CALL, params: { ...call, method: "runs.start" } }),
    ).toBeUndefined();
    expect(
      CoordinatorRelayResultParamsSchema.safeParse({
        relay: call.relay,
        call: call.call,
        outcome: "error",
        error: { code: "X", message: "y" },
      }).success,
    ).toBe(true);
  });
});

describe("offering a relay (#1903)", () => {
  it("answers the relay's id and the principal its credential must be issued to", async () => {
    const { b, answer, relays, id } = await offered();
    expect(CoordinatorRelayOfferResultSchema.parse(answer)).toEqual({
      relay: { daemon: relayIdFor(b.target.workspaceId), principalId: PRINCIPAL },
    });
    expect(relays.ids(OWNER)).toEqual([id]);
    expect(relays.offeredBy(id)).toBe(OWNER);
    // Another person is never told of it.
    expect(relays.ids("someone-else")).toEqual([]);
    expect(relays.ids(undefined)).toEqual([]);
    expect(await relays.list("someone-else")).toEqual([]);
  });

  it("refuses this daemon itself, a dialled link's id, another person's relay, and too many", async () => {
    const b = await bundled();
    const relays = relaysFor([relayIdFor(b.target.workspaceId)]);
    const a = app(relays, b);
    const self = { workspaceId: WORKSPACE, instanceId: randomUUID() };
    await expect(relays.offer(a.connection, principal(), { target: self, name: "Me" })).rejects.toThrow(/itself/);
    await expect(relays.offer(a.connection, principal(), { target: b.target, name: "Me" })).rejects.toThrow(
      /configured linked daemon/,
    );
    await expect(
      relays.offer(a.connection, principal(OWNER, []), {
        target: { workspaceId: randomUUID(), instanceId: randomUUID() },
        name: "Me",
      }),
    ).rejects.toThrow(/not permitted/);

    const open = relaysFor();
    const mine = app(open, b);
    await open.offer(mine.connection, principal(), { target: b.target, name: "Mine" });
    const theirs = app(open, b, { who: principal("mallory") });
    await expect(
      open.offer(theirs.connection, principal("mallory"), { target: b.target, name: "Theirs" }),
    ).rejects.toThrow(/already relays/);
    expect(open.offeredBy(relayIdFor(b.target.workspaceId))).toBe(OWNER);
    for (let i = 1; i < COORDINATOR_RELAYS_PER_PRINCIPAL; i++) {
      const more = app(open, b);
      await open.offer(more.connection, principal(), {
        target: { workspaceId: randomUUID(), instanceId: randomUUID() },
        name: "More",
      });
    }
    const extra = app(open, b);
    await expect(
      open.offer(extra.connection, principal(), {
        target: { workspaceId: randomUUID(), instanceId: randomUUID() },
        name: "Extra",
      }),
    ).rejects.toThrow(/at most/);
    expect(open.ids(OWNER)).toHaveLength(COORDINATOR_RELAYS_PER_PRINCIPAL);
  });

  it("replaces the connection's earlier relay and the person's earlier relay to the same daemon", async () => {
    const { b, relays, a, id } = await offered();
    const other = { workspaceId: randomUUID(), instanceId: randomUUID() };
    await relays.offer(a.connection, principal(), { target: other, name: "Laptop" });
    expect(relays.ids(OWNER)).toEqual([relayIdFor(other.workspaceId)]);
    const again = app(relays, b);
    await relays.offer(again.connection, principal(), { target: other, name: "Laptop" });
    // The first connection's relay ended: a result on it is not accepted.
    expect(
      relays.result(a.connection, {
        relay: relayIdFor(other.workspaceId),
        call: randomUUID(),
        outcome: "ok",
        result: {},
      }),
    ).toEqual({
      accepted: false,
    });
    expect(relays.has(id)).toBe(false);
  });

  it("withdraws, and a withdrawn relay is unreachable with nothing sent", async () => {
    const { relays, a, id } = await offered();
    expect(await relays.offer(a.connection, principal(), { withdraw: true })).toEqual({ relay: null });
    expect(await relays.offer(a.connection, principal(), { withdraw: true })).toEqual({ relay: null });
    expect(relays.ids(OWNER)).toEqual([]);
    const sent = a.state.sent.length;
    const error = await relays.session(id, OWNER, async () => 1).catch((e: unknown) => e);
    expect(error).toMatchObject({ reason: "unreachable", sent: false });
    expect(a.state.sent.length).toBe(sent);
  });
});

describe("a relay as a linked daemon (#1903)", () => {
  it("lists as a relay row with freshness, protocol and read tools, verified through the relay", async () => {
    const { relays, id, b } = await offered();
    const [row] = await relays.list(OWNER);
    expect(row).toMatchObject({
      id,
      name: "Laptop",
      link: "relay",
      reachable: true,
      target: b.target,
      protocol: { major: PROTOCOL_VERSION.major, minor: PROTOCOL_VERSION.minor },
      orreryVersion: "1.2.3",
    });
    expect(row!.credentialExpiresAt).toBeUndefined();
    expect(row!.tools).toContain("list_runs");
    expect(row!.tools).not.toContain("list_daemons");
    expect(b.forwarded).toEqual(["hello", "operator.discover"]);
    expect(CoordinatorDaemonsListResultSchema.parse({ daemons: [row], asOf: new Date().toISOString() })).toBeTruthy();
  });

  it("reads through the relay in a session, and says when a call was sent", async () => {
    const { relays, id, b } = await offered();
    const page = await relays.session(id, OWNER, async (s) => {
      expect(s.target).toEqual(b.target);
      expect(s.name).toBe("Laptop");
      return s.call("operator.page", { target: s.target, collection: "runs" });
    });
    expect(OperatorBoundaryPageResultSchema.safeParse(page).success).toBe(true);
    expect(b.forwarded).toEqual(["hello", "operator.discover", "operator.page"]);
  });

  it("refuses a method a relay does not carry before anything is sent", async () => {
    const { relays, id, a, b } = await offered();
    const error = await relays
      .session(id, OWNER, async (s) => s.call("operator.cancel", { target: s.target, runId: "r" }))
      .catch((e: unknown) => e);
    expect(error).toBeInstanceOf(LinkedSessionFailure);
    expect(error).toMatchObject({ reason: "protocol", sent: false });
    expect(b.forwarded).not.toContain("operator.cancel");
    expect(a.state.sent.map((m) => (m.params as { method: string }).method)).toEqual(["hello", "operator.discover"]);
  });

  it("is used only by the person who offered it", async () => {
    const { relays, id, a } = await offered();
    const error = await relays.session(id, "mallory", async () => 1).catch((e: unknown) => e);
    expect(error).toMatchObject({ reason: "not-enrolled", sent: false });
    expect(a.state.sent).toEqual([]);
  });

  it("refuses an app that carries a broader credential than the coordinator preset", async () => {
    const b = await bundled();
    const relays = relaysFor();
    const a = app(relays, b, { token: b.owner });
    await relays.offer(a.connection, principal(), { target: b.target, name: "Laptop" });
    const [row] = await relays.list(OWNER);
    expect(row).toMatchObject({ reachable: false, tools: [], problem: { reason: "authority-changed" } });
    const error = await relays.session(row!.id, OWNER, async () => 1).catch((e: unknown) => e);
    expect(error).toMatchObject({ reason: "authority-changed", sent: false });
    expect(b.forwarded).not.toContain("operator.page");
  });

  it("refuses a daemon that serves another store than the app offered", async () => {
    const b = await bundled();
    const relays = relaysFor();
    const a = app(relays, b);
    await relays.offer(a.connection, principal(), {
      target: { ...b.target, instanceId: randomUUID() },
      name: "Laptop",
    });
    const [row] = await relays.list(OWNER);
    expect(row).toMatchObject({ reachable: false, problem: { reason: "workspace-changed" } });
    expect(row!.target).toBeUndefined();
    const elsewhere = relaysFor();
    const c = app(elsewhere, b);
    await elsewhere.offer(c.connection, principal(), {
      target: { workspaceId: randomUUID(), instanceId: b.target.instanceId },
      name: "Laptop",
    });
    expect((await elsewhere.list(OWNER))[0]).toMatchObject({
      reachable: false,
      problem: { reason: "workspace-changed" },
    });
  });

  it("reports the bundled daemon's refusal by its code, and a revoked credential as refused", async () => {
    const { relays, id, b } = await offered();
    const fault = await relays
      .session(id, OWNER, async (s) =>
        s.call("operator.artifact", { target: s.target, runId: "nope", artifactId: "x" }),
      )
      .catch((e: unknown) => e);
    expect(fault).toBeInstanceOf(RemoteFault);
    for (const c of b.credentials.list()) await b.credentials.revoke(c.id);
    const [row] = await relays.list(OWNER);
    expect(row).toMatchObject({ reachable: false, problem: { reason: "refused" } });
    expect(row!.lastHeardAt).toBeDefined();
  });

  it("checks the offering credential before every call, and ends the relay once it is not good", async () => {
    const { relays, id, a, b } = await offered();
    const error = await relays
      .session(id, OWNER, async (s) => {
        a.state.who = principal(OWNER, []);
        return s.call("operator.page", { target: s.target, collection: "runs" });
      })
      .catch((e: unknown) => e);
    expect(error).toMatchObject({ reason: "authority-changed", sent: false });
    expect(b.forwarded).not.toContain("operator.page");
    a.state.who = undefined;
    const ended = await relays.session(id, OWNER, async () => 1).catch((e: unknown) => e);
    expect(ended).toMatchObject({ reason: "unreachable", sent: false });
    expect(relays.has(id)).toBe(false);
  });

  it("loses the calls it carries when the connection closes, and is then unreachable", async () => {
    const { relays, id, a } = await offered();
    const pending = relays
      .session(id, OWNER, async (s) => {
        a.state.hold = true;
        const read = s.call("operator.page", { target: s.target, collection: "runs" });
        await new Promise((r) => setTimeout(r, 10));
        a.state.open = false;
        relays.closed(a.connection);
        return read;
      })
      .catch((e: unknown) => e);
    // Sent, then lost: the gateway records a change as unknown, never failed.
    expect(await pending).toBeInstanceOf(RemoteUnreachable);
    expect(await relays.list(OWNER)).toEqual([]);
    expect(await relays.session(id, OWNER, async () => 1).catch((e: unknown) => e)).toMatchObject({
      reason: "unreachable",
      sent: false,
    });
    // A late result is not accepted.
    const late = a.state.sent.at(-1)!.params as { relay: string; call: string };
    expect(relays.result(a.connection, { relay: late.relay, call: late.call, outcome: "ok", result: {} })).toEqual({
      accepted: false,
    });
  });

  it("times out a call with no result, and accepts only results for calls it is waiting for", async () => {
    const b = await bundled();
    const relays = relaysFor([], 50);
    const a = app(relays, b);
    const { relay } = await relays.offer(a.connection, principal(), { target: b.target, name: "Laptop" });
    a.state.hold = true;
    const error = await relays.session(relay!.daemon, OWNER, async () => 1).catch((e: unknown) => e);
    expect(error).toMatchObject({ reason: "unreachable" });
    expect(
      relays.result(a.connection, { relay: relay!.daemon, call: randomUUID(), outcome: "ok", result: {} }),
    ).toEqual({
      accepted: false,
    });
    const stranger = app(relays, b);
    const sent = a.state.sent[0]!.params as { relay: string; call: string };
    expect(
      relays.result(stranger.connection, { relay: sent.relay, call: sent.call, outcome: "ok", result: {} }),
    ).toEqual({
      accepted: false,
    });
    // A closed connection that cannot be written to ends the relay.
    a.state.hold = false;
    a.state.open = false;
    expect(await relays.list(OWNER)).toEqual([]);
  });
});

/**
 * A relay whose workspace lookup can be held: `hold()` makes the next lookup wait until `release()`,
 * so a grant can be changed while a call is between its workspace check and its write.
 */
async function heldLookup() {
  const b = await bundled();
  let gate: { promise: Promise<void>; release: () => void } | undefined;
  let waiting: (() => void) | undefined;
  const relays = new CoordinatorRelays({
    workspaceId: async () => {
      const g = gate;
      if (g) {
        gate = undefined;
        waiting?.();
        await g.promise;
      }
      return WORKSPACE;
    },
    reserved: () => [],
    freshMs: 0,
    timeoutMs: 2000,
  });
  const a = app(relays, b);
  const { relay } = await relays.offer(a.connection, principal(), { target: b.target, name: "Laptop" });
  /** Hold the next lookup; resolves once a call is waiting on it. */
  const hold = () => {
    let release!: () => void;
    const promise = new Promise<void>((r) => (release = r));
    gate = { promise, release };
    const reached = new Promise<void>((r) => (waiting = r));
    return { reached, release };
  };
  const relayed = () => a.state.sent.map((m) => (m.params as { method: string }).method);
  return { b, relays, a, id: relay!.daemon, hold, relayed };
}

describe("authority at the send boundary (#1903)", () => {
  /** A session whose `operator.page` call has its workspace lookup held while `change` runs. */
  async function changedDuringLookup(change: (a: Awaited<ReturnType<typeof heldLookup>>["a"]) => void) {
    const h = await heldLookup();
    const outcome = h.relays
      .session(h.id, OWNER, async (s) => {
        const held = h.hold();
        const read = s.call("operator.page", { target: s.target, collection: "runs" });
        await held.reached;
        change(h.a);
        held.release();
        return read;
      })
      .catch((e: unknown) => e);
    return { ...h, error: await outcome };
  }

  it("sends nothing when coordinator.use is dropped while the workspace is looked up", async () => {
    const { error, relayed, b, relays, id } = await changedDuringLookup((a) => {
      a.state.who = principal(OWNER, []);
    });
    expect(error).toBeInstanceOf(LinkedSessionFailure);
    expect(error).toMatchObject({ reason: "authority-changed", sent: false });
    expect(relayed()).toEqual(["hello", "operator.discover"]);
    expect(b.forwarded).not.toContain("operator.page");
    // Narrowed, not lapsed: the relay is still offered, and refused again on the next call.
    expect(relays.has(id)).toBe(true);
  });

  it("sends nothing when the offering principal changes while the workspace is looked up", async () => {
    const { error, relayed } = await changedDuringLookup((a) => {
      a.state.who = principal("mallory");
    });
    expect(error).toMatchObject({ reason: "authority-changed", sent: false });
    expect(relayed()).toEqual(["hello", "operator.discover"]);
  });

  it("sends nothing, and ends the relay, when the credential lapses while the workspace is looked up", async () => {
    const { error, relayed, relays, id } = await changedDuringLookup((a) => {
      a.state.who = undefined;
    });
    expect(error).toMatchObject({ reason: "unreachable", sent: false });
    expect(relayed()).toEqual(["hello", "operator.discover"]);
    expect(relays.has(id)).toBe(false);
  });

  it("sends nothing when the relay is withdrawn while the workspace is looked up", async () => {
    const h = await heldLookup();
    const error = await h.relays
      .session(h.id, OWNER, async (s) => {
        const held = h.hold();
        const read = s.call("operator.page", { target: s.target, collection: "runs" });
        await held.reached;
        await h.relays.offer(h.a.connection, principal(), { withdraw: true });
        held.release();
        return read;
      })
      .catch((e: unknown) => e);
    expect(error).toMatchObject({ reason: "unreachable", sent: false });
    expect(h.relayed()).toEqual(["hello", "operator.discover"]);
  });

  it("still sends when nothing changed while the workspace was looked up", async () => {
    const h = await heldLookup();
    const page = await h.relays.session(h.id, OWNER, async (s) => {
      const held = h.hold();
      const read = s.call("operator.page", { target: s.target, collection: "runs" });
      await held.reached;
      held.release();
      return read;
    });
    expect(OperatorBoundaryPageResultSchema.safeParse(page).success).toBe(true);
    expect(h.relayed()).toEqual(["hello", "operator.discover", "operator.page"]);
  });

  it("refuses a result that arrives after the grant narrowed, and says the call was sent", async () => {
    const h = await heldLookup();
    const outcome = h.relays
      .session(h.id, OWNER, async (s) => {
        h.a.state.hold = true;
        const read = s.call("operator.page", { target: s.target, collection: "runs" });
        await new Promise((r) => setTimeout(r, 10));
        h.a.state.who = principal(OWNER, []);
        const sent = h.a.state.sent.at(-1)!.params as { relay: string; call: string };
        expect(
          h.relays.result(h.a.connection, { relay: sent.relay, call: sent.call, outcome: "ok", result: { items: [] } }),
        ).toEqual({ accepted: false });
        return read;
      })
      .catch((e: unknown) => e);
    const refusal = (await outcome) as Error;
    expect(refusal).toMatchObject({ reason: "authority-changed", sent: true });
    expect(refusal.message).toMatch(/was sent, but its answer was discarded/);
    expect(refusal.message).not.toMatch(/nothing was sent/);
  });

  it("answers the gateway with a refusal, never an empty result, when the grant lapses mid-call", async () => {
    const h = await heldLookup();
    const g = new CoordinatorGateway({
      invoke: async () => {
        throw new Error("nothing is read here");
      },
      approvals: () => ({ read: "allow", message: "ask", mutate: "ask", run: "ask" }),
      mayAct: () => true,
      execute: async () => {
        throw new Error("never");
      },
      linked: {
        ids: (owner) => h.relays.ids(owner),
        enrolledBy: (id) => h.relays.offeredBy(id),
        session: (id, owner, use) =>
          h.relays.session(id, owner, async (s) => {
            // The read's own call has its workspace lookup held while the grant is dropped.
            const held = h.hold();
            const run = use(s);
            await held.reached;
            h.a.state.who = principal(OWNER, []);
            held.release();
            return run;
          }),
      },
    });
    const answer = await g.call(
      { principalId: OWNER, credentialId: "cred-owner" },
      "list_runs",
      { daemon: h.id },
      {
        threadId: "thr_1",
        owner: OWNER,
        draftGrant: () => undefined,
        daemonGrant: (daemon: string) => ({ actionId: "act_0", daemon, target: h.b.target }),
      },
    );
    expect(answer).toMatchObject({ outcome: "error", code: "LINKED_DAEMON_REFUSED" });
    expect(answer).not.toHaveProperty("result");
    expect(h.relayed()).toEqual(["hello", "operator.discover"]);
  });
});

describe("the gateway through a relay (#1903)", () => {
  const ACTOR = { principalId: OWNER, credentialId: "cred-owner" } as unknown as MutationActor;

  async function gateway() {
    const o = await offered();
    const g = new CoordinatorGateway({
      invoke: async () => {
        throw new Error("nothing is read here");
      },
      approvals: () => ({ read: "allow", message: "ask", mutate: "ask", run: "ask" }),
      mayAct: () => true,
      execute: async () => {
        throw new Error("never");
      },
      linked: {
        ids: (owner) => o.relays.ids(owner),
        enrolledBy: (id) => o.relays.offeredBy(id),
        session: (id, owner, use) => o.relays.session(id, owner, use),
      },
    });
    const scope = (owner = OWNER) => ({
      threadId: "thr_1",
      owner,
      draftGrant: () => undefined,
      daemonGrant: (daemon: string) => ({ actionId: "act_0", daemon, target: o.b.target }),
    });
    return { ...o, g, scope };
  }

  it("lists local runs for the person who offered it, labelled with the relay", async () => {
    const { g, id, scope } = await gateway();
    const answer = await g.call(ACTOR, "list_runs", { daemon: id }, scope());
    expect(answer, JSON.stringify(answer)).toMatchObject({ outcome: "ok", result: { daemon: id, name: "Laptop" } });
  });

  it("proposes no change through it: the relay's credential is read-only", async () => {
    const { g, id, scope, b } = await gateway();
    const answer = await g.call(ACTOR, "cancel_run", { daemon: id, runId: "run-1", reason: "stale" }, scope());
    expect(answer).toMatchObject({ outcome: "denied", code: "AUTH_FORBIDDEN" });
    expect(b.forwarded).not.toContain("operator.cancel");
  });

  it("does not name another person's relay to their threads", async () => {
    const { g, id, scope, a } = await gateway();
    const other = { principalId: "mallory", credentialId: "c" } as unknown as MutationActor;
    const answer = await g.call(other, "list_runs", { daemon: id }, scope("mallory"));
    expect(answer).toMatchObject({ outcome: "denied", code: "NOT_SUPPORTED" });
    expect(a.state.sent).toEqual([]);
  });
});

/** The coordinator's daemon over the wire: the coordinator service, its linked daemons (none dialled) and relays. */
async function coordinatorDaemon() {
  const f = emptyFixture();
  const reads = new ReadModel({ orchestrator: f.orchestrator });
  const credentials = new CredentialStore();
  const owner = await credentials.issue({ principal: OWNER, preset: "owner" });
  const viewer = await credentials.issue({ principal: "viewer", preset: "viewer" });
  const handle = await startDaemon({
    orreryVersion: "test",
    capabilities: [],
    workspaceId: WORKSPACE,
    identity: { workspaceId: WORKSPACE, instanceId: randomUUID() },
    reads,
    source: f.orchestrator,
    control: new ControlModel({ orchestrator: f.orchestrator, reads }),
    operatorSources: { events: f.stores.events },
    coordinatorSource: {
      service: {
        journal: new InMemoryCoordinatorJournal(),
        config: () => ({ maxLiveSessions: 1, idleCloseMinutes: 10 }),
        linkedDaemons: {
          configDir: "/nonexistent",
          config: () => ({ linked: [], remotes: [] }),
          workspaceId: async () => WORKSPACE,
        },
      },
    },
    auth: {
      mode: "token",
      credentials,
      ownership: new OwnershipStore(),
      resolver: orchestratorResolver(f.orchestrator),
    },
  });
  closers.push(() => handle.close());
  const call = async (token: string, method: string, params: unknown = {}): Promise<Answer> => {
    const response = await fetch(`${handle.url}/rpc`, {
      method: "POST",
      headers: { "content-type": "application/json", authorization: `Bearer ${token}` },
      body: JSON.stringify({ kind: "request", id: 1, method, params }),
    });
    return (await response.json()) as Answer;
  };
  const socket = (token: string) => {
    const ws = new WebSocket(`${handle.url.replace(/^http/, "ws")}/socket`, ["orrery.v1"], {
      headers: { authorization: `Bearer ${token}` },
    });
    closers.push(() => ws.close());
    return new Promise<WebSocket>((resolve, reject) => {
      ws.on("open", () => resolve(ws));
      ws.on("error", reject);
    });
  };
  return { call, socket, owner: owner.token, viewer: viewer.token };
}

/** An app on a socket: answers its requests, and forwards each relayed call to `b` with its coordinator credential. */
function socketApp(ws: WebSocket, b: Awaited<ReturnType<typeof bundled>>) {
  let next = 1;
  const waiting = new Map<number, (frame: Answer) => void>();
  const calls: string[] = [];
  const request = (method: string, params: unknown) =>
    new Promise<Answer>((resolve) => {
      const id = next++;
      waiting.set(id, resolve);
      ws.send(JSON.stringify({ kind: "request", id, method, params }));
    });
  ws.on("message", (data: Buffer) => {
    const frame = JSON.parse(data.toString("utf8")) as Answer & {
      kind: string;
      id?: number;
      method?: string;
      params?: unknown;
    };
    if (frame.kind === "response") return waiting.get(frame.id!)?.(frame);
    const parsed = parseNotification({ method: frame.method!, params: frame.params });
    if (parsed?.method !== COORDINATOR_RELAY_CALL) return;
    calls.push(parsed.params.method);
    void b
      .rpc(b.coordinator, parsed.params.method, parsed.params.params)
      .then((answer) =>
        request(
          "coordinator.relay.result",
          answer.ok
            ? { relay: parsed.params.relay, call: parsed.params.call, outcome: "ok", result: answer.result }
            : { relay: parsed.params.relay, call: parsed.params.call, outcome: "error", error: answer.error },
        ),
      );
  });
  return { request, calls };
}

describe("the relay over the wire (#1903)", () => {
  it("is offered on the socket, listed to its owner, and gone when the connection closes", async () => {
    const d = await coordinatorDaemon();
    const b = await bundled();
    const hello = await d.call(d.owner, "hello", { client: "test", protocol: PROTOCOL_VERSION });
    expect(hello.result!.methods as string[]).toEqual(
      expect.arrayContaining(["coordinator.relay.offer", "coordinator.relay.result"]),
    );
    // The socket's own: `/rpc` says why not.
    expect((await d.call(d.owner, "coordinator.relay.offer", { target: b.target, name: "Laptop" })).error?.code).toBe(
      "NOT_SUPPORTED",
    );
    const ws = await d.socket(d.owner);
    const appSide = socketApp(ws, b);
    expect((await appSide.request("coordinator.relay.offer", { target: b.target, name: "Laptop!" })).error?.code).toBe(
      "PROTOCOL_MESSAGE",
    );
    const offer = await appSide.request("coordinator.relay.offer", { target: b.target, name: "Laptop" });
    expect(offer.ok, JSON.stringify(offer)).toBe(true);
    const id = relayIdFor(b.target.workspaceId);
    expect(offer.result).toEqual({ relay: { daemon: id, principalId: PRINCIPAL } });
    expect(
      (await appSide.request("coordinator.relay.result", { relay: id, call: randomUUID(), outcome: "ok", result: {} }))
        .result,
    ).toEqual({ accepted: false });

    const listed = CoordinatorDaemonsListResultSchema.parse((await d.call(d.owner, "coordinator.daemons.list")).result);
    expect(listed.daemons.map((x) => [x.id, x.link, x.reachable])).toEqual([
      ["here", "here", true],
      [id, "relay", true],
    ]);
    expect(appSide.calls).toEqual(["hello", "operator.discover"]);

    ws.close();
    await new Promise((r) => setTimeout(r, 50));
    const after = CoordinatorDaemonsListResultSchema.parse((await d.call(d.owner, "coordinator.daemons.list")).result);
    expect(after.daemons.map((x) => x.id)).toEqual(["here"]);
  });

  it("is refused to a credential without coordinator.use", async () => {
    const d = await coordinatorDaemon();
    const b = await bundled();
    const ws = await d.socket(d.viewer);
    const appSide = socketApp(ws, b);
    expect(
      (await appSide.request("coordinator.relay.offer", { target: b.target, name: "Laptop" })).error?.code,
    ).toMatch(/^AUTH_/);
  });

  it("is not offered with the flag off", async () => {
    vi.stubEnv("ORRERY_EXPERIMENTAL", "");
    vi.stubEnv("ORRERY_INCUBATING", "");
    const d = await coordinatorDaemon();
    const hello = await d.call(d.owner, "hello", { client: "test", protocol: PROTOCOL_VERSION });
    expect(hello.result!.methods as string[]).not.toContain("coordinator.relay.offer");
  });
});
