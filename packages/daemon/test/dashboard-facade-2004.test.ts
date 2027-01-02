/**
 * #2004: the dashboard's read facade over a scripted source. What the facade itself decides:
 * each part's grant before its read, a fixed word for a read that fails, the fields it keeps of a
 * read, the host snapshot it holds per credential, and the revision.
 */
import { describe, expect, it } from "vitest";
import {
  DASHBOARD_OVERVIEW_METHOD,
  DASHBOARD_SESSION_METHOD,
  DISPLAY_STATUSES,
  HOST_RESOURCE_LIMITS,
  OperatorHostResourcesResultSchema,
  PROJECTION_MAX_PAGE_SIZE,
  PROTOCOL_VERSION,
  ProtocolFault,
  hostResourceFixture,
  isDashboardUnchanged,
  parseDashboardPacket,
  workstreamSummaryFixture,
  type DashboardOverviewFullPacket,
  type DashboardOverviewPacket,
  type DashboardSessionPacket,
  type DisplayStatus,
  type HostResourceSnapshot,
  type ResourceMetric,
} from "@orrery/protocol";
import { OrreryError } from "@orrery/core";
import {
  DASHBOARD_FACADE_READS,
  dashboardMethods,
  type DashboardFacadeRead,
  type DashboardFacadeSource,
  type MethodContext,
} from "@orrery/daemon";
import { PRESETS, authInvalid, type Permission, type Principal, type ResourceScope } from "../src/auth/index.js";

const identity = {
  workspaceId: "11111111-1111-4111-8111-111111111111",
  instanceId: "22222222-2222-4222-8222-222222222222",
};
const CANARY = "SYNTHETIC-CANARY-FACADE-q7Lm2Xc9Vb4Nz1Kp";
const invocation = { orreryVersion: "0.0.0-test", capabilities: [] } as MethodContext;

function who(id: string, permissions: readonly Permission[], scope: ResourceScope = PRESETS.owner.scope): Principal {
  return { id, kind: "credential", credentialId: `cred-${id}`, permissions: new Set(permissions), scope };
}
const owner = () => who("owner", PRESETS.owner.permissions);
const viewer = () => who("viewer", PRESETS.viewer.permissions);

function facade(start: Principal = owner()) {
  const state = {
    principal: start,
    clock: 0,
    draining: false,
    counts: {
      running: 3,
      waiting: 2,
      succeeded: 21,
      failed: 4,
      cancelled: 1,
      blocked: 1,
      held: 0,
      stale: 1,
    } as Record<DisplayStatus, number>,
    waiting: 2,
    agents: ["ok", "ok", "down", "unknown"],
    slots: { inUse: 3, queued: 1, maxAgentSessions: 4 } as { inUse: number; queued: number; maxAgentSessions?: number },
    sequence: 0,
    answered: new Set<string>(DASHBOARD_FACADE_READS),
    fail: new Map<string, unknown>(),
    /** Run inside the next read, to move the caller's authority mid-call. */
    during: undefined as (() => void) | undefined,
    workstreams: false,
    /** Applied to the next host sample, to give its metrics observations of different ages. */
    sample: undefined as ((sample: HostResourceSnapshot) => HostResourceSnapshot) | undefined,
  };
  const calls: [string, unknown][] = [];
  const answers: Record<DashboardFacadeRead, (params: any) => unknown> = {
    hello: () => ({
      protocol: PROTOCOL_VERSION,
      orreryVersion: "0.0.0-test",
      sessionSlots: state.slots,
      storeDir: `/srv/${CANARY}`,
      methods: ["hello", CANARY],
    }),
    "runs.list": (params) => ({
      total: state.counts[params.status[0] as DisplayStatus],
      runs: [{ id: "run-1", name: CANARY, vars: { token: CANARY } }],
      asOf: "2026-10-04T12:00:00.000Z",
    }),
    "runs.get": () => ({}),
    "artifacts.list": () => ({ artifacts: [], total: 0 }),
    "files.stat": () => ({}),
    "inputs.list": () => ({
      waiting: state.waiting,
      inputs: [{ id: "input-1", question: CANARY, options: [{ id: CANARY, label: CANARY }] }],
    }),
    "agents.list": () => ({
      agents: state.agents.map((health, i) => ({
        id: `agent-${i}`,
        state: health,
        command: `/opt/${CANARY}/agent`,
        lastError: { code: "X", message: CANARY },
      })),
      claims: [{ workItemId: CANARY }],
    }),
    "operator.hostResources": () => ({
      ...(state.sample ?? ((sample) => sample))(hostResourceFixture()),
      daemonInstanceId: identity.instanceId,
      sequence: ++state.sequence,
      workstreams: state.workstreams
        ? workstreamSummaryFixture()
        : { status: "unavailable", source: "runtime-ownership", reason: "scope-unverified" },
    }),
  };
  const source: DashboardFacadeSource = {
    identity,
    role: "standalone",
    startedAt: new Date("2026-10-04T09:00:00.000Z"),
    readOnly: false,
    draining: () => state.draining,
    current: () => state.principal,
    answers: (method) => state.answered.has(method),
    read: async (method, params) => {
      calls.push([method, params]);
      const during = state.during;
      state.during = undefined;
      during?.();
      if (state.fail.has(method)) throw state.fail.get(method);
      return answers[method](params);
    },
    now: () => new Date(Date.parse("2026-10-04T12:00:05.000Z") + state.clock),
    monotonicMs: () => state.clock,
  };
  const table = dashboardMethods(source);
  const overview = (since?: string) =>
    table[DASHBOARD_OVERVIEW_METHOD]!.handle(
      since === undefined ? {} : { since },
      invocation,
    ) as Promise<DashboardOverviewPacket>;
  const full = async (since?: string): Promise<DashboardOverviewFullPacket> => {
    const packet = await overview(since);
    if (isDashboardUnchanged(packet)) throw new Error("unchanged");
    return packet;
  };
  const session = () => table[DASHBOARD_SESSION_METHOD]!.handle({}, invocation) as Promise<DashboardSessionPacket>;
  const made = (method: string) => calls.filter(([name]) => name === method).length;
  return { state, source, table, overview, full, session, calls, made };
}

describe("dashboard.overview over the caller's own reads", () => {
  it("answers one packet that fits the contract, with nothing of a read but its counts", async () => {
    const f = facade();
    const packet = await f.full();
    expect(parseDashboardPacket(structuredClone(packet), "overview")).toEqual({ ok: true, value: packet });
    expect(packet.context).toEqual({ ...identity, principalId: "owner" });
    expect(packet.asOf).toBe("2026-10-04T12:00:05.000Z");
    expect(packet.data.daemon).toEqual({
      release: "0.0.0-test",
      protocol: PROTOCOL_VERSION,
      startedAt: "2026-10-04T09:00:00.000Z",
      readOnly: false,
      draining: false,
    });
    expect(packet.data.runs).toEqual({ state: "ok", value: { counts: f.state.counts, total: 33 } });
    expect(packet.data.attention).toEqual({ state: "ok", value: { waiting: 2 } });
    expect(packet.data.sessions).toEqual({ state: "ok", value: { inUse: 3, cap: 4, queued: 1 } });
    expect(packet.data.agents).toEqual({
      state: "ok",
      value: { health: { unknown: 1, ok: 2, degraded: 0, down: 1 }, total: 4 },
    });
    expect(packet.data.host.state).toBe("ok");
    expect(JSON.stringify(packet)).not.toContain(CANARY);
    expect(JSON.stringify(await f.session())).not.toContain(CANARY);
  });

  it("asks runs.list once per status for its total, and makes no read outside the allowlist", async () => {
    const f = facade();
    await f.full();
    expect(f.calls.filter(([name]) => name === "runs.list").map(([, params]) => params)).toEqual(
      DISPLAY_STATUSES.map((status) => ({ status: [status], limit: 1 })),
    );
    for (const [name] of f.calls) expect(DASHBOARD_FACADE_READS).toContain(name);
    expect(f.made("inputs.list")).toBe(1);
    expect(f.made("agents.list")).toBe(1);
  });

  it("leaves out a cap that is not configured, rather than sending zero", async () => {
    const f = facade();
    f.state.slots = { inUse: 0, queued: 0 };
    const packet = await f.full();
    expect(packet.data.sessions).toEqual({ state: "ok", value: { inUse: 0, queued: 0 } });
  });

  it.each([
    ["viewer", viewer(), { runs: "ok", attention: "ok", sessions: "ok", agents: "ok", host: "forbidden" }],
    [
      "client",
      who("client", PRESETS.client.permissions, PRESETS.client.scope),
      { runs: "ok", attention: "ok", sessions: "ok", agents: "forbidden", host: "ok" },
    ],
    [
      // `agents.read` is workspace-wide: a restricted scope never holds it, whatever its record says.
      "scoped with agents.read on file",
      who("scoped", ["runs.read", "agents.read"], { workflows: ["gated"], runs: "owned" }),
      { runs: "ok", attention: "ok", sessions: "ok", agents: "forbidden", host: "forbidden" },
    ],
    [
      "telemetry only",
      who("probe", ["host.telemetry.read"], PRESETS.client.scope),
      { runs: "forbidden", attention: "forbidden", sessions: "ok", agents: "forbidden", host: "ok" },
    ],
    [
      "no grant at all",
      who("nobody", ["secrets.use"]),
      { runs: "forbidden", attention: "forbidden", sessions: "ok", agents: "forbidden", host: "forbidden" },
    ],
  ] as const)(
    "gives %s forbidden for the parts it lacks and the others as they are",
    async (_, principal, expected) => {
      const f = facade(principal);
      const packet = await f.full();
      const states = Object.fromEntries(
        Object.entries(expected).map(([name]) => [name, (packet.data as any)[name].state]),
      );
      expect(states).toEqual(expected);
      expect((await f.session()).data.sections).toEqual(expected);
      // A part the caller lacks is never read, so no denial is written for it.
      const reads: Record<string, string> = {
        runs: "runs.list",
        attention: "inputs.list",
        agents: "agents.list",
        host: "operator.hostResources",
      };
      for (const [name, state] of Object.entries(expected))
        if (state === "forbidden") expect(f.made(reads[name]!), name).toBe(0);
      expect(parseDashboardPacket(packet).ok).toBe(true);
    },
  );

  it("answers unavailable, never zeros, for a part nothing on the daemon supplies", async () => {
    const f = facade();
    f.state.answered = new Set(["hello"]);
    f.state.slots = undefined as never;
    const packet = await f.full();
    const noSource = { state: "unavailable", reason: "no-source" };
    expect(packet.data.runs).toEqual(noSource);
    expect(packet.data.attention).toEqual(noSource);
    expect(packet.data.sessions).toEqual(noSource);
    expect(packet.data.agents).toEqual(noSource);
    expect(packet.data.host).toEqual(noSource);
    expect((await f.session()).data.sections).toEqual({
      runs: "unavailable",
      attention: "unavailable",
      sessions: "unavailable",
      agents: "unavailable",
      host: "unavailable",
    });
    expect(f.calls.map(([name]) => name)).toEqual(["hello", "hello"]);
  });

  it("turns a failed read into a fixed word and keeps the other parts", async () => {
    const f = facade();
    f.state.fail.set("runs.list", new OrreryError("RUN_STATE", `run visibility changed ${CANARY}`));
    f.state.fail.set("inputs.list", new Error(`ENOENT: ${CANARY}`));
    f.state.fail.set("agents.list", new ProtocolFault("AUTH_FORBIDDEN", "not permitted"));
    f.state.fail.set("operator.hostResources", new ProtocolFault("PROTOCOL_MESSAGE", `Invalid ${CANARY}`));
    const packet = await f.full();
    expect(packet.data.runs).toEqual({ state: "unavailable", reason: "busy" });
    expect(packet.data.attention).toEqual({ state: "unavailable", reason: "failed" });
    expect(packet.data.agents).toEqual({ state: "forbidden" });
    expect(packet.data.host).toEqual({ state: "unavailable", reason: "failed" });
    expect(packet.data.sessions.state).toBe("ok");
    expect(JSON.stringify(packet)).not.toContain(CANARY);
  });

  it("fails the whole call when the credential stopped being one", async () => {
    const f = facade();
    f.state.fail.set("inputs.list", authInvalid());
    await expect(f.overview()).rejects.toMatchObject({ code: "AUTH_INVALID" });
    const local = facade({ ...owner(), kind: "local", credentialId: undefined });
    await expect(local.overview()).rejects.toMatchObject({ code: "AUTH_REQUIRED" });
    await expect(local.session()).rejects.toMatchObject({ code: "AUTH_REQUIRED" });
  });

  it("fails closed when the caller's authority changes while the packet is built", async () => {
    const f = facade();
    f.state.during = () => (f.state.principal = { ...viewer(), id: "owner", credentialId: "cred-owner" });
    await expect(f.overview()).rejects.toMatchObject({ code: "AUTH_FORBIDDEN" });
    // The narrowed credential then gets its own packet.
    expect((await f.full()).data.host).toEqual({ state: "forbidden" });
    f.state.during = () => (f.state.principal = owner());
    await expect(f.session()).rejects.toMatchObject({ code: "AUTH_FORBIDDEN" });
  });
});

describe("dashboard.overview: since and the revision", () => {
  it("answers unchanged at the current revision, and the packet otherwise", async () => {
    const f = facade(viewer());
    const first = await f.full();
    const again = await f.overview(first.revision);
    expect(isDashboardUnchanged(again)).toBe(true);
    expect(again).toMatchObject({ kind: "overview", context: first.context, revision: first.revision });
    expect(again.data).toEqual({ unchanged: true });
    expect(parseDashboardPacket(structuredClone(again), "overview")).toEqual({ ok: true, value: again });
    expect(isDashboardUnchanged(await f.overview("not-a-revision"))).toBe(false);
    // The clock alone moves nothing.
    f.state.clock += 60_000;
    expect((await f.overview(first.revision)).data).toEqual({ unchanged: true });
  });

  it("moves when a counted value, a health state or the daemon's state changes", async () => {
    const f = facade(viewer());
    const seen = new Set([(await f.full()).revision]);
    const moved = async (change: () => void, what: string) => {
      const before = (await f.full()).revision;
      change();
      const packet = await f.overview(before);
      expect(isDashboardUnchanged(packet), what).toBe(false);
      expect(seen.has(packet.revision), what).toBe(false);
      seen.add(packet.revision);
    };
    // One run goes from running to failed: the total is the same, two counts are not.
    await moved(() => ((f.state.counts.running -= 1), (f.state.counts.failed += 1)), "a run count");
    await moved(() => (f.state.waiting += 1), "the waiting count");
    await moved(() => (f.state.agents[0] = "degraded"), "an agent's health");
    await moved(() => (f.state.slots = { ...f.state.slots, queued: 2 }), "the session queue");
    await moved(() => (f.state.draining = true), "draining");
    await moved(() => f.state.answered.delete("agents.list"), "a part's state");
  });

  it("moves with the host snapshot's collection, for a caller who may read it", async () => {
    const f = facade();
    const first = await f.full();
    f.state.clock += HOST_RESOURCE_LIMITS.refreshMs - 1;
    expect((await f.overview(first.revision)).data).toEqual({ unchanged: true });
    f.state.clock += 1;
    expect(isDashboardUnchanged(await f.overview(first.revision))).toBe(false);
  });

  describe("a held host sample that ages across a freshness boundary", () => {
    const expiry = HOST_RESOURCE_LIMITS.expiresAfterMs;
    /** The metric as an observation taken `ageMs` before the sample was collected. */
    const observed = <T>(metric: ResourceMetric<T>, ageMs: number): ResourceMetric<T> => {
      if (!("value" in metric)) throw new Error("the fixture metric holds no observation");
      const { value, source, precision } = metric;
      const observedAt = new Date(Date.parse(metric.observedAt) - ageMs).toISOString();
      return ageMs < expiry
        ? { status: "available", value, observedAt, ageMs, source, precision }
        : { status: "stale", reason: "expired", value, observedAt, ageMs, source, precision };
    };
    const hostOf = (packet: DashboardOverviewPacket) => {
      if (isDashboardUnchanged(packet)) throw new Error("unchanged");
      if (packet.data.host.state !== "ok") throw new Error(JSON.stringify(packet.data.host));
      return packet.data.host.value;
    };

    it("moves on each metric's own transition within the refresh interval, with no new sample", async () => {
      const f = facade();
      // One sample: swap was observed 1 s before it would expire, memory 3 s before.
      f.state.sample = (sample) => ({
        ...sample,
        swap: observed(sample.swap, expiry - 1_000),
        memory: observed(sample.memory, expiry - 3_000),
      });
      const first = await f.full();
      expect(hostOf(first)).toMatchObject({ swap: { status: "available" }, memory: { status: "available" } });

      // Up to the boundary a conditional poll says unchanged, however far the ages moved.
      f.state.clock = 999;
      expect((await f.overview(first.revision)).data).toEqual({ unchanged: true });

      // Swap expires. The same sample, another revision, and the packet says stale.
      f.state.clock = 1_000;
      const second = await f.overview(first.revision);
      expect(hostOf(second)).toMatchObject({
        sequence: hostOf(first).sequence,
        swap: { status: "stale", reason: "expired", ageMs: expiry },
        memory: { status: "available" },
      });
      expect(second.revision).not.toBe(first.revision);

      f.state.clock = 2_999;
      expect((await f.overview(second.revision)).data).toEqual({ unchanged: true });

      // Memory expires too. The warnings are the ones swap already raised; the revision moves anyway.
      f.state.clock = 3_000;
      const third = await f.overview(second.revision);
      expect(hostOf(third)).toMatchObject({
        sequence: hostOf(first).sequence,
        swap: { status: "stale" },
        memory: { status: "stale", reason: "expired", ageMs: expiry },
      });
      expect(hostOf(third).warnings).toEqual(hostOf(second).warnings);
      expect(new Set([first.revision, second.revision, third.revision]).size).toBe(3);

      f.state.clock = HOST_RESOURCE_LIMITS.refreshMs - 1;
      expect((await f.overview(third.revision)).data).toEqual({ unchanged: true });
      expect(f.made("operator.hostResources")).toBe(1);
    });

    it("moves on a transition while the read is busy and the held sample is served past its refresh", async () => {
      const f = facade();
      // Stale from the start, so the stale-data warning is already raised when cpu follows.
      f.state.sample = (sample) => ({
        ...sample,
        swap: observed(sample.swap, expiry),
        cpu: observed(sample.cpu, expiry - 7_000),
        warnings: [
          {
            code: "stale-data",
            metric: "snapshot",
            policy: "advisory-v1",
            basis: "expired-observation",
            threshold: null,
          },
        ],
      });
      const first = await f.full();
      expect(hostOf(first)).toMatchObject({ cpu: { status: "available" }, swap: { status: "stale" } });
      f.state.fail.set("operator.hostResources", new OrreryError("NOT_SUPPORTED", "retry later"));

      for (const clock of [HOST_RESOURCE_LIMITS.refreshMs, 6_999]) {
        f.state.clock = clock;
        expect((await f.overview(first.revision)).data, `at ${clock} ms`).toEqual({ unchanged: true });
      }

      f.state.clock = 7_000;
      const second = await f.overview(first.revision);
      expect(hostOf(second)).toMatchObject({
        sequence: hostOf(first).sequence,
        cpu: { status: "stale", reason: "expired", ageMs: expiry },
      });
      expect(hostOf(second).warnings).toEqual(hostOf(first).warnings);
      expect(second.revision).not.toBe(first.revision);

      f.state.clock = expiry - 1;
      expect((await f.overview(second.revision)).data).toEqual({ unchanged: true });
      // The held sample's own expiry: the part stops being a value, which is a change as well.
      f.state.clock = expiry;
      const gone = await f.overview(second.revision);
      expect(isDashboardUnchanged(gone)).toBe(false);
      expect((gone as DashboardOverviewFullPacket).data.host).toEqual({ state: "unavailable", reason: "busy" });
    });

    it("moves when the held sample as a whole passes its own expiry", async () => {
      const f = facade();
      // Collected 1 s before it was read: the snapshot's age reaches its expiry before any metric's does.
      f.state.sample = (sample) => ({ ...sample, ageMs: 1_000 });
      const first = await f.full();
      f.state.fail.set("operator.hostResources", new OrreryError("NOT_SUPPORTED", "retry later"));
      f.state.clock = expiry - 1_001;
      expect((await f.overview(first.revision)).data).toEqual({ unchanged: true });
      f.state.clock = expiry - 1_000;
      const second = await f.overview(first.revision);
      expect(hostOf(second)).toMatchObject({ sequence: hostOf(first).sequence, ageMs: expiry });
      expect(hostOf(second).warnings).toEqual(hostOf(first).warnings);
      expect(second.revision).not.toBe(first.revision);
    });
  });

  it("is opaque, and belongs to one boot and one principal", async () => {
    const a = facade(viewer());
    const b = facade(viewer());
    const first = (await a.full()).revision;
    expect(first).toMatch(/^[A-Za-z0-9_-]{43}$/);
    // Another boot signs with another key: the same values, another revision.
    expect((await b.full()).revision).not.toBe(first);
    expect(isDashboardUnchanged(await b.overview(first))).toBe(false);
    a.state.principal = who("someone-else", PRESETS.viewer.permissions);
    expect(isDashboardUnchanged(await a.overview(first))).toBe(false);
  });
});

describe("dashboard.overview: the host part", () => {
  const hostOf = (packet: DashboardOverviewFullPacket) => {
    if (packet.data.host.state !== "ok") throw new Error(JSON.stringify(packet.data.host));
    return packet.data.host.value;
  };

  it("carries the caller's snapshot as operator.hostResources answers it", async () => {
    const f = facade();
    const host = hostOf(await f.full());
    expect(OperatorHostResourcesResultSchema.safeParse(host).success).toBe(true);
    expect(host).toMatchObject({ daemonInstanceId: identity.instanceId, sequence: 1 });
    expect(f.calls.find(([name]) => name === "operator.hostResources")![1]).toEqual({
      target: identity,
      protocol: PROTOCOL_VERSION,
    });
  });

  it("sends a Windows machine's CPU and memory to its own page, and to a hub that reads them (#1819)", async () => {
    const f = facade();
    f.state.sample = () => hostResourceFixture("windows");
    const older = await f.full();
    expect(hostOf(older).cpu).toMatchObject({ status: "unsupported", reason: "unsupported-platform" });
    expect(hostOf(older).capabilities).toEqual(["storage"]);
    const hub = (await f.table[DASHBOARD_OVERVIEW_METHOD]!.handle(
      { protocol: PROTOCOL_VERSION },
      invocation,
    )) as DashboardOverviewFullPacket;
    expect(hostOf(hub).memory).toMatchObject({ status: "available", value: { freeBytes: null } });
    // What each is told differs, so neither may answer the other's `since`.
    expect(hub.revision).not.toBe(older.revision);
    f.source.isPage = () => true;
    expect(hostOf(await f.full()).cpu).toMatchObject({ status: "available", source: "node-os-cpus" });
    expect(f.made("operator.hostResources")).toBe(1);
  });

  it("never relays workstream counts", async () => {
    const f = facade();
    f.state.workstreams = true;
    const host = hostOf(await f.full());
    expect(host.workstreams).toEqual({
      status: "unavailable",
      source: "runtime-ownership",
      reason: "scope-unverified",
    });
    expect(JSON.stringify(host)).not.toContain("activeRoots");
  });

  it("reads once per refresh interval and ages what it holds in between", async () => {
    const f = facade();
    const first = hostOf(await f.full());
    f.state.clock += 2_000;
    const held = hostOf(await f.full());
    expect(f.made("operator.hostResources")).toBe(1);
    expect(held.sequence).toBe(first.sequence);
    expect(held.ageMs).toBe(first.ageMs + 2_000);
    expect(held.memory).toMatchObject({ status: "available", ageMs: 2_000 });
    expect(Date.parse(held.collectedAt) - Date.parse(first.collectedAt)).toBe(2_000);
    f.state.clock += HOST_RESOURCE_LIMITS.refreshMs - 2_000;
    expect(hostOf(await f.full()).sequence).toBe(2);
    expect(f.made("operator.hostResources")).toBe(2);
  });

  it("falls back to what it holds while the read is busy, until the snapshot expires", async () => {
    const f = facade();
    await f.full();
    f.state.fail.set(
      "operator.hostResources",
      new OrreryError("NOT_SUPPORTED", "Resource observation is unavailable; retry later"),
    );
    f.state.clock += HOST_RESOURCE_LIMITS.refreshMs;
    const held = hostOf(await f.full());
    expect(held).toMatchObject({ sequence: 1, ageMs: HOST_RESOURCE_LIMITS.refreshMs });
    f.state.clock = HOST_RESOURCE_LIMITS.expiresAfterMs;
    expect((await f.full()).data.host).toEqual({ state: "unavailable", reason: "busy" });
    // A daemon that never answered has nothing to fall back to.
    const cold = facade();
    cold.state.fail.set("operator.hostResources", new OrreryError("NOT_SUPPORTED", "retry later"));
    expect((await cold.full()).data.host).toEqual({ state: "unavailable", reason: "busy" });
  });

  it("returns a held snapshot only to the credential that read it, with the authority it had", async () => {
    const f = facade();
    await f.full();
    f.state.fail.set("operator.hostResources", new OrreryError("NOT_SUPPORTED", "retry later"));
    // Another credential with the same grant: nothing of the first one's.
    f.state.principal = who("second", PRESETS.owner.permissions);
    expect((await f.full()).data.host).toEqual({ state: "unavailable", reason: "busy" });
    // The first credential, narrowed: its held snapshot is dropped, not served.
    f.state.principal = { ...owner(), scope: PRESETS.client.scope };
    f.state.clock += HOST_RESOURCE_LIMITS.refreshMs;
    expect((await f.full()).data.host).toEqual({ state: "unavailable", reason: "busy" });
    f.state.principal = owner();
    expect((await f.full()).data.host).toEqual({ state: "unavailable", reason: "busy" });
  });
});

describe("dashboard.session", () => {
  it("says who the caller is, what it reaches and that it only reads", async () => {
    const f = facade({ ...owner(), expiresAt: "2026-11-03T12:00:00+02:00" });
    const packet = await f.session();
    expect(parseDashboardPacket(structuredClone(packet), "session")).toEqual({ ok: true, value: packet });
    expect(packet.context).toEqual({ ...identity, principalId: "owner" });
    expect(packet.data).toEqual({
      protocol: PROTOCOL_VERSION,
      mode: "read-only",
      role: "standalone",
      scope: { runs: "all", workflows: "*", workflowsCompleteness: "complete" },
      sections: { runs: "ok", attention: "ok", sessions: "ok", agents: "ok", host: "ok" },
      limits: { pageSize: 50, maxPageSize: 100, textBytes: 16384, packetBytes: 262144 },
      credentialExpiresAt: "2026-11-03T10:00:00.000Z",
    });
    expect("sessionExpiresAt" in packet.data).toBe(false);
    expect(f.calls.map(([name]) => name)).toEqual(["hello"]);
  });

  it("leaves out an expiry the credential does not have", async () => {
    expect("credentialExpiresAt" in (await facade().session()).data).toBe(false);
  });

  it("lists a scope's workflows up to the page cap and says when that is not all of them", async () => {
    const workflows = Array.from({ length: PROJECTION_MAX_PAGE_SIZE + 1 }, (_, i) => `workflow-${i}`);
    const scoped = (ids: string[]) => who("scoped", PRESETS.client.permissions, { workflows: ids, runs: "owned" });
    const partial = (await facade(scoped(workflows)).session()).data.scope;
    expect(partial).toEqual({
      runs: "owned",
      workflows: workflows.slice(0, PROJECTION_MAX_PAGE_SIZE),
      workflowsCompleteness: "truncated",
    });
    const whole = (await facade(scoped(workflows.slice(1))).session()).data.scope;
    expect(whole.workflows).toHaveLength(PROJECTION_MAX_PAGE_SIZE);
    expect(whole.workflowsCompleteness).toBe("complete");
  });

  it("has a revision that moves with what the session can read", async () => {
    const f = facade();
    const first = (await f.session()).revision;
    expect((await f.session()).revision).toBe(first);
    f.state.answered.delete("operator.hostResources");
    expect((await f.session()).revision).not.toBe(first);
  });
});
