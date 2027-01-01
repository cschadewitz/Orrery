/**
 * The watched machines (#882): each one its own connection, stream and fence; a frame or a
 * late read from one never lands on another; a machine that drops out stays on screen as
 * stale rather than as zero work; and the focused machine is never streamed twice.
 *
 * Driven against fake clients with fake timers. The fakes record what was asked of them and
 * hand back promises the test settles, so ordering — a read that answers after its
 * connection was replaced — is something a test states rather than hopes for.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  PROTOCOL_VERSION,
  type DaemonNotification,
  type HelloResult,
  type InputsListResult,
  type RunsListResult,
} from "@orrery/protocol";
import type { AlertItem, AlertsUpdate } from "../src/bridge.js";
import { createAlerts, type AlertNotification } from "../src/main/alerts.js";
import { DEFAULT_PREFERENCES } from "../src/preferences/schema.js";
import { DaemonClientError } from "../src/client/daemon-client.js";
import type { RetryCount, SubscriptionState } from "../src/client/subscription.js";
import {
  Fleet,
  alertScope,
  labelAlerts,
  machineAlertId,
  type FleetClient,
  type FleetConnection,
  type FleetDeps,
  type FleetSnapshot,
  type FleetTarget,
  type FocusedMachine,
} from "../src/main/fleet.js";

const START = Date.UTC(2026, 10, 22, 12, 0, 0);
const QUIET = 5_000;
const DELAY = 300;

const ID_A = {
  workspaceId: "11111111-1111-4111-8111-111111111111",
  instanceId: "22222222-2222-4222-8222-222222222222",
};
const ID_B = {
  workspaceId: "33333333-3333-4333-8333-333333333333",
  instanceId: "44444444-4444-4444-8444-444444444444",
};

function hello(identity = ID_A, over: Partial<HelloResult> = {}): HelloResult {
  return {
    identity,
    protocol: PROTOCOL_VERSION,
    orreryVersion: "0.8.0",
    capabilities: ["runs.read", "runs.subscribe"],
    ...over,
  };
}

function runs(names: string[], status: "running" | "failed" = "running"): RunsListResult {
  return {
    runs: names.map((name) => ({
      id: `run-${name}`,
      name,
      workflowId: "wf",
      workflowVersion: "1",
      status,
      createdAt: new Date(START).toISOString(),
    })),
    total: names.length,
    asOf: new Date(START).toISOString(),
  };
}

function inputs(questions: string[]): InputsListResult {
  return {
    inputs: questions.map((question, index) => ({
      id: `in-${question}`,
      kind: "decision",
      question,
      options: [],
      context: {},
      runId: `run-${index}`,
      runName: `Run ${index}`,
      stepRunId: `step-${index}`,
      requestedAt: new Date(START).toISOString(),
      waitingMs: 0,
    })),
    waiting: questions.length,
    asOf: new Date(START).toISOString(),
  } as unknown as InputsListResult;
}

const denied = () => new DaemonClientError({ code: "AUTH_INVALID", message: "denied" });

/** One fake daemon behind one connection. */
class FakeDaemon {
  runs = runs(["Build"]);
  failed = runs([], "failed");
  inputs = inputs([]);
  /** When set, reads wait on this instead of answering at once. */
  gate: Promise<void> | undefined;
  /** When set, reads are refused the way a daemon refuses a credential it no longer accepts. */
  denied = false;
  reads = 0;
  /** Every `runs.list` params a member sent, oldest first. */
  listed: unknown[] = [];
  streams: {
    onNotification: (n: DaemonNotification) => void;
    onState: (s: SubscriptionState, r: RetryCount) => void;
    closed: boolean;
  }[] = [];
  released = 0;
  onHello: ((hello: HelloResult) => void) | undefined;

  client(): FleetClient {
    return {
      runsList: async (params) => {
        this.reads += 1;
        this.listed.push(params);
        const snapshot = params.status?.includes("failed") ? this.failed : this.runs;
        await this.gate;
        if (this.denied) throw denied();
        return snapshot;
      },
      inputsList: async () => {
        const snapshot = this.inputs;
        await this.gate;
        if (this.denied) throw denied();
        return snapshot;
      },
      subscribe: (options) => {
        const stream = { onNotification: options.onNotification, onState: options.onState, closed: false };
        this.streams.push(stream);
        return {
          close: () => {
            stream.closed = true;
          },
        };
      },
    };
  }

  get stream() {
    const open = this.streams.filter((s) => !s.closed);
    return open[open.length - 1]!;
  }

  /** The subscription verified and went live. */
  live(identity = ID_A, over: Partial<HelloResult> = {}): void {
    this.onHello?.(hello(identity, over));
    this.stream.onState("live", { consecutive: 0, atCap: 0 });
  }

  drop(atCap = 0): void {
    this.stream.onState("reconnecting", { consecutive: atCap + 1, atCap });
  }

  push(n: DaemonNotification): void {
    this.stream.onNotification(n);
  }
}

const profile = (id: string, name = id): Extract<FleetTarget, { kind: "profile" }> => ({
  kind: "profile",
  id,
  name,
  destination: `${id}.example`,
  revision: 0,
});

function setup(over: Partial<FleetDeps> = {}) {
  const daemons = new Map<string, FakeDaemon>();
  const snapshots: FleetSnapshot[] = [];
  const alerts: AlertsUpdate[] = [];
  const opened: string[] = [];
  let failOpen: Error | undefined;
  const focusedDaemon = new FakeDaemon();
  let focusedEpoch = 1;
  const deps: FleetDeps = {
    open: async (target, hooks) => {
      const key = target.kind === "bundled" ? "bundled" : target.id;
      opened.push(key);
      if (failOpen) throw failOpen;
      const daemon = daemons.get(key) ?? new FakeDaemon();
      daemons.set(key, daemon);
      daemon.onHello = hooks.onHello;
      const connection: FleetConnection = {
        client: daemon.client(),
        release: async () => {
          daemon.released += 1;
        },
      };
      return connection;
    },
    focusedReader: () => ({ reader: focusedDaemon.client(), epoch: focusedEpoch }),
    onChange: (snapshot) => snapshots.push(snapshot),
    onAlerts: (update) => alerts.push(update),
    now: () => Date.now(),
    quietMs: QUIET,
    refreshDelayMs: DELAY,
    reopenBackoffMs: [1_000],
    ...over,
  };
  const fleet = new Fleet(deps);
  return {
    fleet,
    daemons,
    snapshots,
    alerts,
    opened,
    focusedDaemon,
    setFocusedEpoch: (epoch: number) => {
      focusedEpoch = epoch;
    },
    failOpens: (error: Error | undefined) => {
      failOpen = error;
    },
    last: () => snapshots[snapshots.length - 1]!,
    lastAlerts: () => alerts[alerts.length - 1]!,
    machine: (key: string) => snapshots[snapshots.length - 1]!.machines.find((m) => m.key === key),
  };
}

const settle = async (ms = DELAY) => {
  await vi.advanceTimersByTimeAsync(ms);
};

beforeEach(() => {
  vi.useFakeTimers();
  vi.setSystemTime(START);
});
afterEach(() => {
  vi.useRealTimers();
});

describe("watched machines", () => {
  it("watches a saved HTTPS connection like a profile, and suspends it while it is focused (#1811)", async () => {
    const t = setup();
    const url = "https://lab.example-tailnet.ts.net";
    const https = (revision: number): FleetTarget => ({ kind: "https", id: "lab", name: "Lab", url, revision });
    const bundled: FleetTarget = { kind: "bundled", url: "http://127.0.0.1:1", workspace: "/w" };
    t.fleet.setTargets([profile("alpha", "Alpha"), https(1), bundled]);
    await settle(0);
    t.daemons.get("lab")!.live();
    await settle();
    // The parked local daemon first, then the rest in the order given.
    expect(t.last().machines.map((m) => m.key)).toEqual(["bundled", "profile:alpha", "https:lab"]);
    expect(t.machine("https:lab")).toMatchObject({ name: "Lab", detail: url, request: url, watched: true });
    expect(t.machine("https:lab")!.work!.runs).toHaveLength(1);

    // A new credential reopens it and drops what the old one read.
    t.fleet.setTargets([profile("alpha", "Alpha"), https(2), bundled]);
    await settle(0);
    expect(t.opened.filter((key) => key === "lab")).toHaveLength(2);
    expect(t.machine("https:lab")!.work).toBeUndefined();

    t.fleet.setFocused({
      key: "https:lab",
      name: "Lab",
      detail: url,
      epoch: 1,
      state: "live",
      since: new Date(START).toISOString(),
      authority: 1,
    });
    expect(t.last().machines.filter((m) => m.key === "https:lab")).toMatchObject([{ focused: true, watched: true }]);
    expect(t.daemons.get("lab")!.streams.every((stream) => stream.closed)).toBe(true);
  });

  it.each(["replaced", "forgotten"])(
    "drops a read that finishes after an HTTPS connection's credential was %s (#1811)",
    async (change) => {
      const t = setup();
      const https = (revision: number): FleetTarget => ({
        kind: "https",
        id: "lab",
        name: "Lab",
        url: "https://lab.example-tailnet.ts.net",
        revision,
      });
      t.fleet.setTargets([https(1)]);
      await settle(0);
      const lab = t.daemons.get("lab")!;
      lab.runs = runs(["Old secret"]);
      lab.inputs = inputs(["Old ask?"]);
      let finish!: () => void;
      lab.gate = new Promise((resolve) => (finish = resolve));
      lab.live();
      await settle();
      // The read is in flight under the old credential, with its answer already taken.
      expect(lab.reads).toBe(1);
      expect(t.machine("https:lab")!.work).toBeUndefined();

      lab.gate = undefined;
      lab.runs = runs(["New"]);
      lab.inputs = inputs([]);
      if (change === "forgotten") t.failOpens(new Error("No credential is saved"));
      const from = t.snapshots.length;
      const alertsFrom = t.alerts.length;
      t.fleet.setTargets([https(2)]);
      await settle(0);
      // The same store answers the new connection, so only the fence keeps the old read out.
      if (change === "replaced") lab.live();
      finish();
      await settle();

      expect(lab.released).toBe(1);
      expect(t.machine("https:lab")!.work?.runs.map((run) => run.name)).toEqual(
        change === "replaced" ? ["New"] : undefined,
      );
      expect(JSON.stringify(t.snapshots.slice(from))).not.toContain("Old");
      expect(JSON.stringify(t.alerts.slice(alertsFrom))).not.toContain("Old");
    },
  );

  it("streams every watched machine on its own connection and shows each one's work under its name", async () => {
    const t = setup();
    t.fleet.setTargets([profile("alpha", "Alpha"), profile("beta", "Beta")]);
    await settle(0);
    const alpha = t.daemons.get("alpha")!;
    const beta = t.daemons.get("beta")!;
    alpha.runs = runs(["Build", "Lint"]);
    beta.runs = runs(["Deploy"]);
    beta.inputs = inputs(["Ship it?"]);
    alpha.live();
    beta.live(ID_B);
    await settle(0);

    expect(t.machine("profile:alpha")).toMatchObject({
      name: "Alpha",
      detail: "ssh alpha.example",
      state: "live",
      focused: false,
      request: { profile: "alpha" },
      work: { activeTotal: 2, waiting: 0 },
    });
    expect(t.machine("profile:alpha")!.work!.runs.map((r) => r.name)).toEqual(["Build", "Lint"]);
    expect(t.machine("profile:beta")!.work!.runs.map((r) => r.name)).toEqual(["Deploy"]);
    expect(t.machine("profile:beta")!.work!.inputs.map((i) => i.question)).toEqual(["Ship it?"]);
    expect(alpha.streams).toHaveLength(1);
    expect(beta.streams).toHaveLength(1);
  });

  it("asks each machine for its active runs' operations facts and carries them to the row (#340)", async () => {
    const t = setup();
    t.fleet.setTargets([profile("alpha", "Alpha")]);
    await settle(0);
    const alpha = t.daemons.get("alpha")!;
    const listed = runs(["Build", "Lint"]);
    listed.runs[0] = {
      ...listed.runs[0]!,
      status: "waiting",
      waitingOn: "agent-slot",
      waitingDetail: "cap 2",
      operations: {
        lastSeq: 9,
        lastActivityAt: new Date(START).toISOString(),
        progress: { attempts: 3, active: 0, waiting: 1, completed: 2, failed: 0, skipped: 0 },
        owner: { holder: "h", host: "build-box", since: new Date(START).toISOString(), lapsed: false },
        facets: {
          host: { state: "unavailable", reason: "not-collected" },
          usage: { state: "unavailable", reason: "not-collected" },
        },
      },
    };
    alpha.runs = listed;
    alpha.live();
    await settle(0);
    expect(alpha.listed).toContainEqual(expect.objectContaining({ operations: true }));
    const [build, lint] = t.machine("profile:alpha")!.work!.runs;
    expect(build).toEqual({
      id: "run-Build",
      name: "Build",
      status: "waiting",
      waitingOn: "agent-slot",
      waitingDetail: "cap 2",
      operations: {
        lastActivityAt: new Date(START).toISOString(),
        progress: { attempts: 3, active: 0, waiting: 1, completed: 2, failed: 0, skipped: 0 },
        owner: { holder: "h", host: "build-box", since: new Date(START).toISOString(), lapsed: false },
      },
    });
    // A row the daemon sent no facts for has none, never zeros.
    expect(lint!.operations).toBeUndefined();
  });

  it("never shows a machine that has not answered as zero work", async () => {
    const t = setup();
    t.fleet.setTargets([profile("alpha")]);
    await settle(0);
    expect(t.machine("profile:alpha")!.work).toBeUndefined();
    expect(t.machine("profile:alpha")!.state).toBe("reconnecting");
  });

  it("drops a frame from a closed connection instead of reading into its replacement", async () => {
    const t = setup();
    t.fleet.setTargets([profile("alpha")]);
    await settle(0);
    const daemon = t.daemons.get("alpha")!;
    daemon.live();
    await settle(0);
    const oldStream = daemon.stream;
    // The profile is edited: the old connection closes and a new one opens.
    t.fleet.setTargets([{ ...profile("alpha"), destination: "moved.example" }]);
    await settle(0);
    expect(oldStream.closed).toBe(true);
    expect(daemon.released).toBe(1);
    const reads = daemon.reads;
    oldStream.onNotification({ method: "run.changed", params: {} } as unknown as DaemonNotification);
    oldStream.onState("live", { consecutive: 0, atCap: 0 });
    await settle();
    expect(daemon.reads).toBe(reads);
    expect(t.machine("profile:alpha")!.state).not.toBe("live");
  });

  it("drops a late read from an earlier connection", async () => {
    const t = setup();
    t.fleet.setTargets([profile("alpha")]);
    await settle(0);
    const daemon = t.daemons.get("alpha")!;
    let open!: () => void;
    daemon.gate = new Promise((resolve) => (open = resolve));
    daemon.runs = runs(["Old store run"]);
    daemon.live();
    await settle(0);
    // While that read is outstanding, the connection is replaced and the new one answers first.
    t.fleet.setTargets([{ ...profile("alpha"), name: "Renamed" }]);
    await settle(0);
    daemon.gate = undefined;
    daemon.runs = runs(["New run"]);
    daemon.live();
    await settle(0);
    open();
    await settle(0);
    expect(t.machine("profile:alpha")!.work!.runs.map((r) => r.name)).toEqual(["New run"]);
  });

  it("clears and rereads when a reconnect lands on another store", async () => {
    const t = setup();
    t.fleet.setTargets([profile("alpha")]);
    await settle(0);
    const daemon = t.daemons.get("alpha")!;
    let open!: () => void;
    daemon.runs = runs(["From A"]);
    daemon.live(ID_A);
    await settle(0);
    expect(t.machine("profile:alpha")!.work!.runs[0]!.name).toBe("From A");
    daemon.gate = new Promise((resolve) => (open = resolve));
    daemon.push({ method: "run.changed", params: {} } as unknown as DaemonNotification);
    await settle();
    // The reply to that read is in flight when the daemon turns out to be another store.
    daemon.drop();
    daemon.onHello!(hello(ID_B));
    expect(t.machine("profile:alpha")!.work).toBeUndefined();
    open();
    await settle(0);
    expect(t.machine("profile:alpha")!.work).toBeUndefined();
    daemon.gate = undefined;
    daemon.runs = runs(["From B"]);
    daemon.stream.onState("live", { consecutive: 0, atCap: 0 });
    await settle(0);
    expect(t.machine("profile:alpha")!.work!.runs[0]!.name).toBe("From B");
  });

  it("shows a dropped machine as stale without touching the others, and restores it without duplicates", async () => {
    const t = setup();
    t.fleet.setTargets([profile("alpha"), profile("beta")]);
    await settle(0);
    const alpha = t.daemons.get("alpha")!;
    const beta = t.daemons.get("beta")!;
    alpha.inputs = inputs(["Approve?"]);
    alpha.live();
    beta.live(ID_B);
    await settle(0);

    alpha.drop();
    // A blip is not news for five seconds, exactly as the status bar holds it back.
    expect(t.machine("profile:alpha")!.state).toBe("live");
    await settle(QUIET + 1);
    const stale = t.machine("profile:alpha")!;
    expect(stale.state).toBe("reconnecting");
    expect(stale.staleSince).toBe(new Date(START).toISOString());
    // Last known work stays, marked by staleSince, rather than going to zero.
    expect(stale.work!.waiting).toBe(1);
    expect(t.machine("profile:beta")!.state).toBe("live");
    alpha.drop(3);
    expect(t.machine("profile:alpha")!.state).toBe("disconnected");

    alpha.stream.onState("live", { consecutive: 0, atCap: 0 });
    await settle(0);
    const back = t.machine("profile:alpha")!;
    expect(back.state).toBe("live");
    expect(back.staleSince).toBeUndefined();
    // A reconnect rereads the whole picture: one ask, not two.
    expect(back.work!.inputs).toHaveLength(1);
    expect(t.lastAlerts().items.filter((i) => i.inputId === "in-Approve?")).toHaveLength(1);
  });

  it("retries a machine whose tunnel would not open, and says why meanwhile", async () => {
    const t = setup();
    t.failOpens(new Error("ssh: connect to host alpha.example: Connection refused"));
    t.fleet.setTargets([profile("alpha")]);
    await settle(0);
    expect(t.machine("profile:alpha")).toMatchObject({ state: "disconnected" });
    expect(t.machine("profile:alpha")!.reason).toBeTruthy();
    t.failOpens(undefined);
    await settle(1_000);
    expect(t.opened).toEqual(["alpha", "alpha"]);
    t.daemons.get("alpha")!.live();
    await settle(0);
    expect(t.machine("profile:alpha")).toMatchObject({ state: "live" });
    expect(t.machine("profile:alpha")!.reason).toBeUndefined();
  });

  it("reads again on a burst of frames once, and ignores agent chatter", async () => {
    const t = setup();
    t.fleet.setTargets([profile("alpha")]);
    await settle(0);
    const daemon = t.daemons.get("alpha")!;
    daemon.live();
    await settle(0);
    const reads = daemon.reads;
    daemon.push({ method: "agent.update", params: {} } as unknown as DaemonNotification);
    await settle();
    expect(daemon.reads).toBe(reads);
    for (let i = 0; i < 5; i++) daemon.push({ method: "step.changed", params: {} } as unknown as DaemonNotification);
    await settle();
    expect(daemon.reads).toBe(reads + 1);
  });

  it("reports session slots from the handshake", async () => {
    const t = setup();
    t.fleet.setTargets([profile("alpha")]);
    await settle(0);
    t.daemons.get("alpha")!.live(ID_A, { sessionSlots: { maxAgentSessions: 4, inUse: 3, queued: 2 } });
    await settle(0);
    expect(t.machine("profile:alpha")!.slots).toEqual({ maxAgentSessions: 4, inUse: 3, queued: 2 });
  });

  it("shows a daemon on a protocol this app cannot speak as a mismatch", async () => {
    const t = setup();
    t.fleet.setTargets([profile("alpha")]);
    await settle(0);
    t.daemons.get("alpha")!.live(ID_A, { protocol: { major: 99, minor: 0 } });
    await settle(0);
    expect(t.machine("profile:alpha")!.state).toBe("mismatch");
  });

  it("closes a machine that is no longer watched", async () => {
    const t = setup();
    t.fleet.setTargets([profile("alpha"), profile("beta")]);
    await settle(0);
    t.fleet.setTargets([profile("beta")]);
    expect(t.daemons.get("alpha")!.released).toBe(1);
    expect(t.last().machines.map((m) => m.key)).toEqual(["profile:beta"]);
    await t.fleet.close();
    expect(t.daemons.get("beta")!.released).toBe(1);
  });
});

describe("the focused machine", () => {
  const focused = (over: Partial<FocusedMachine> = {}): FocusedMachine => ({
    key: "profile:alpha",
    name: "Alpha",
    detail: "ssh alpha.example",
    epoch: 1,
    state: "live",
    since: new Date(START).toISOString(),
    authority: 1,
    ...over,
  });

  it("is never streamed twice: a watched machine that becomes focused closes, and reopens when focus leaves", async () => {
    const t = setup();
    t.fleet.setTargets([profile("alpha"), profile("beta")]);
    await settle(0);
    const alpha = t.daemons.get("alpha")!;
    t.fleet.setFocused(focused());
    expect(alpha.stream).toBeUndefined();
    expect(alpha.released).toBe(1);
    expect(t.last().machines.map((m) => [m.key, m.focused])).toEqual([
      ["profile:alpha", true],
      ["profile:beta", false],
    ]);
    expect(t.fleet.usesProfile("alpha")).toBe(false);

    t.fleet.setFocused(focused({ key: "profile:beta", name: "Beta", epoch: 2 }));
    await settle(0);
    expect(alpha.streams.filter((s) => !s.closed)).toHaveLength(1);
    expect(t.daemons.get("beta")!.released).toBe(1);
    expect(t.last().machines.map((m) => [m.key, m.focused])).toEqual([
      ["profile:beta", true],
      ["profile:alpha", false],
    ]);
  });

  it("drops the focused machine's work on a refusal and shows nothing read before it, after a fresh hello", async () => {
    const t = setup();
    let open!: () => void;
    t.focusedDaemon.runs = runs(["Before refusal"]);
    t.fleet.setFocused(focused({ key: "bundled", name: "This computer", authority: 1 }));
    await settle();
    expect(t.machine("bundled")!.work!.runs[0]!.name).toBe("Before refusal");
    // A read is in flight when the daemon refuses the credential.
    t.focusedDaemon.gate = new Promise((resolve) => (open = resolve));
    t.focusedDaemon.runs = runs(["Read before refusal, answered late"]);
    t.fleet.focusedChanged({ method: "run.changed", params: {} } as unknown as DaemonNotification);
    await settle();
    t.fleet.setFocused(focused({ key: "bundled", name: "This computer", state: "disconnected", authority: undefined }));
    expect(t.machine("bundled")!.work).toBeUndefined();
    // Reconnecting is not authority: still nothing, and the late answer is dropped.
    t.fleet.setFocused(focused({ key: "bundled", name: "This computer", state: "reconnecting", authority: undefined }));
    open();
    await settle(0);
    expect(t.machine("bundled")!.work).toBeUndefined();
    t.fleet.focusedChanged({ method: "run.changed", params: {} } as unknown as DaemonNotification);
    await settle();
    expect(t.machine("bundled")!.work).toBeUndefined();
    // A fresh authenticated hello grants a new authority; only what is read under it shows.
    t.focusedDaemon.gate = undefined;
    t.focusedDaemon.runs = runs(["After the new hello"]);
    t.fleet.setFocused(focused({ key: "bundled", name: "This computer", authority: 2 }));
    await settle();
    expect(t.machine("bundled")!.work!.runs.map((r) => r.name)).toEqual(["After the new hello"]);
  });

  it("reads the focused machine through the workspace and drops a read from a previous epoch", async () => {
    const t = setup();
    let open!: () => void;
    t.focusedDaemon.gate = new Promise((resolve) => (open = resolve));
    t.focusedDaemon.runs = runs(["Old target run"]);
    t.fleet.setFocused(focused({ key: "bundled", name: "This computer", epoch: 1 }));
    await settle();
    // Focus moves before the read answers.
    t.setFocusedEpoch(2);
    t.fleet.setFocused(focused({ key: "profile:beta", name: "Beta", epoch: 2 }));
    open();
    await settle(0);
    expect(t.machine("profile:beta")!.work).toBeUndefined();
    t.focusedDaemon.gate = undefined;
    t.focusedDaemon.runs = runs(["Beta run"]);
    t.fleet.focusedChanged({ method: "run.changed", params: {} } as unknown as DaemonNotification);
    await settle();
    expect(t.machine("profile:beta")!.work!.runs[0]!.name).toBe("Beta run");
  });

  it("leaves the focused machine's alerts to its renderer and labels every other machine's", async () => {
    const t = setup();
    t.fleet.setTargets([profile("alpha", "Alpha"), profile("beta", "Beta")]);
    await settle(0);
    t.daemons.get("alpha")!.inputs = inputs(["Merge?"]);
    t.daemons.get("beta")!.inputs = inputs(["Deploy?"]);
    t.daemons.get("alpha")!.live();
    t.daemons.get("beta")!.live(ID_B);
    await settle(0);
    expect(t.lastAlerts().waiting).toBe(2);
    expect(t.lastAlerts().items.map((i) => [i.id, i.title, i.machine?.name])).toEqual([
      [
        machineAlertId(alertScope(ID_A.workspaceId, "profile:alpha"), "in-Merge?"),
        "Run 0 is waiting on Alpha",
        "Alpha",
      ],
      [machineAlertId(alertScope(ID_B.workspaceId, "profile:beta"), "in-Deploy?"), "Run 0 is waiting on Beta", "Beta"],
    ]);
    t.fleet.setFocused(focused());
    expect(t.lastAlerts().items.map((i) => i.machine?.name)).toEqual(["Beta"]);
    expect(t.lastAlerts().waiting).toBe(1);
  });

  it("turns only failures it saw happen into alerts", async () => {
    const t = setup();
    t.fleet.setTargets([profile("alpha", "Alpha")]);
    await settle(0);
    const daemon = t.daemons.get("alpha")!;
    daemon.failed = runs(["Earlier", "Now"], "failed");
    daemon.live();
    await settle(0);
    expect(t.lastAlerts().items).toEqual([]);
    daemon.push({
      method: "run.changed",
      params: { runId: "run-Now", event: "run.failed" },
    } as unknown as DaemonNotification);
    await settle();
    expect(t.lastAlerts().items.map((i) => [i.tier, i.title])).toEqual([["failure", "Now failed on Alpha"]]);
  });
});

describe("what a machine showed", () => {
  const focusOn = (key: string, epoch: number): FocusedMachine => ({
    key,
    name: key,
    detail: "",
    epoch,
    state: "live",
    since: new Date(START).toISOString(),
    authority: 1,
  });

  async function watchedWithWork() {
    const t = setup();
    t.fleet.setTargets([profile("alpha", "Alpha")]);
    await settle(0);
    const daemon = t.daemons.get("alpha")!;
    daemon.runs = runs(["From A"]);
    daemon.inputs = inputs(["Merge?"]);
    daemon.live(ID_A);
    await settle(0);
    expect(t.machine("profile:alpha")!.work!.runs[0]!.name).toBe("From A");
    expect(t.lastAlerts().items).toHaveLength(1);
    return { t, daemon };
  }

  it("shows nothing it learned from one store after a reopen lands on another, and nothing after a denied read", async () => {
    const { t, daemon } = await watchedWithWork();
    // Focused, then let go: the member is suspended and reopens.
    t.fleet.setFocused(focusOn("profile:alpha", 1));
    t.fleet.setFocused(focusOn("url:elsewhere", 2));
    await settle(0);
    // Reopened but not yet verified: the old answer is held back, not shown.
    expect(t.machine("profile:alpha")!.work).toBeUndefined();
    expect(t.lastAlerts().items).toEqual([]);
    // The first hello on the new connection names another store, then its reads are refused.
    daemon.denied = true;
    daemon.live(ID_B);
    expect(t.machine("profile:alpha")!.work).toBeUndefined();
    await settle(0);
    const machine = t.machine("profile:alpha")!;
    expect(machine.work).toBeUndefined();
    expect(machine.slots).toBeUndefined();
    expect(machine.reason).toBeDefined();
    expect(t.lastAlerts().items).toEqual([]);
    // Even when that store later answers, store A's runs never come back.
    daemon.denied = false;
    daemon.runs = runs(["From B"]);
    daemon.inputs = inputs([]);
    daemon.live(ID_B);
    await settle(0);
    expect(t.machine("profile:alpha")!.work!.runs.map((r) => r.name)).toEqual(["From B"]);
    expect(t.lastAlerts().items).toEqual([]);
  });

  it("shows the held answer again only once a reopen verifies the same store", async () => {
    const { t, daemon } = await watchedWithWork();
    t.fleet.setFocused(focusOn("profile:alpha", 1));
    t.fleet.setFocused(undefined);
    await settle(0);
    expect(t.machine("profile:alpha")!.work).toBeUndefined();
    let open!: () => void;
    daemon.gate = new Promise((resolve) => (open = resolve));
    daemon.live(ID_A);
    // Verified again: the last answer is back while the fresh read is in flight.
    expect(t.machine("profile:alpha")!.work!.runs[0]!.name).toBe("From A");
    expect(t.lastAlerts().items).toHaveLength(1);
    open();
    await settle(0);
  });

  it("hides work and alerts as soon as the daemon stops accepting the credential", async () => {
    const { t, daemon } = await watchedWithWork();
    daemon.stream.onState("auth-failed", { consecutive: 1, atCap: 0 });
    expect(t.machine("profile:alpha")!.work).toBeUndefined();
    expect(t.lastAlerts().items).toEqual([]);
  });

  it("hides work and alerts as soon as a read is refused", async () => {
    const { t, daemon } = await watchedWithWork();
    daemon.denied = true;
    daemon.push({ method: "run.changed", params: {} } as unknown as DaemonNotification);
    await settle();
    expect(t.machine("profile:alpha")!.work).toBeUndefined();
    expect(t.lastAlerts().items).toEqual([]);
  });

  it("says whose credential was refused, so its cached files can go (#2537)", async () => {
    const onRefused = vi.fn();
    const t = setup({ onRefused });
    t.fleet.setTargets([profile("alpha", "Alpha")]);
    await settle(0);
    const daemon = t.daemons.get("alpha")!;
    daemon.live(ID_A);
    await settle(0);
    expect(onRefused).not.toHaveBeenCalled();
    daemon.stream.onState("auth-failed", { consecutive: 1, atCap: 0 });
    expect(onRefused).toHaveBeenCalledWith(profile("alpha", "Alpha"));
  });

  it("drops what it showed when the profile changes under the same name and destination", async () => {
    const { t, daemon } = await watchedWithWork();
    t.fleet.setTargets([{ ...profile("alpha", "Alpha"), revision: 1 }]);
    expect(t.machine("profile:alpha")!.work).toBeUndefined();
    expect(t.lastAlerts().items).toEqual([]);
    await settle(0);
    // Even the same store answering again starts from nothing.
    daemon.inputs = inputs([]);
    daemon.live(ID_A);
    expect(t.machine("profile:alpha")!.work).toBeUndefined();
    await settle(0);
    expect(t.machine("profile:alpha")!.work!.runs[0]!.name).toBe("From A");
    expect(t.lastAlerts().items).toEqual([]);
  });
});

describe("an alert changing hands (#882)", () => {
  const focusOn = (key: string, epoch: number, workspaceId?: string): FocusedMachine => ({
    key,
    name: "Alpha",
    detail: "",
    epoch,
    state: "live",
    since: new Date(START).toISOString(),
    authority: 1,
    ...(workspaceId ? { workspaceId } : {}),
  });
  const permission = (question: string) => {
    const list = inputs([question]);
    for (const input of list.inputs) (input as { kind: string }).kind = "permission";
    return list;
  };

  /** The real alerts manager behind the same merge index.ts does: focused items, then the fleet's. */
  function wired() {
    const shown: AlertNotification[] = [];
    const attention: AlertItem[] = [];
    let fleetAlerts: AlertsUpdate = { waiting: 0, items: [] };
    let focusedItems: AlertItem[] = [];
    const manager = createAlerts(
      {
        show: (n) => shown.push(n),
        dismiss: () => {},
        badge: () => {},
        isFocused: () => true,
        focusAttention: (item) => attention.push(item),
        now: () => Date.now(),
      },
      () => ({ ...DEFAULT_PREFERENCES.alerts, permission: true }),
    );
    const publish = () => manager.update({ waiting: 0, items: [...focusedItems, ...fleetAlerts.items] });
    const t = setup({
      onAlerts: (update) => {
        fleetAlerts = update;
        publish();
      },
    });
    return {
      t,
      shown,
      attention,
      /** What a click resolves to, the way index.ts's `activate` does: as stated now, else as posted. */
      click: (item: AlertItem) => t.fleet.routeAlert(manager.current(item.id) ?? item),
      /** What the renderer reports for the focused daemon, labelled the way index.ts labels it. */
      focusedReports: (items: AlertItem[], workspaceId: string | undefined, grant = 1) => {
        focusedItems = labelAlerts(
          items,
          {
            key: "profile:alpha",
            name: "Alpha",
            focused: true,
            scope: alertScope(workspaceId, "profile:alpha"),
            workspaceId,
            grant,
          },
          false,
        );
        publish();
      },
    };
  }

  it("notifies once when focus moves to its machine and the focused source reports it later", async () => {
    const w = wired();
    w.t.fleet.setTargets([profile("alpha", "Alpha")]);
    await settle(0);
    const daemon = w.t.daemons.get("alpha")!;
    daemon.inputs = permission("Run rm?");
    daemon.live(ID_A);
    await settle(0);
    expect(w.shown).toHaveLength(1);
    expect(w.attention).toHaveLength(1);
    const asked = w.shown[0]!.item;

    // Focus moves: the fleet stops stating it at once; the renderer has not read yet.
    w.focusedReports([], undefined);
    w.t.fleet.setFocused(focusOn("profile:alpha", 2, ID_A.workspaceId));
    await settle(2_000);
    w.focusedReports(
      [
        {
          id: "in-Run rm?",
          tier: "permission",
          title: "Run 0 needs permission",
          body: "Run rm?",
          runId: "run-0",
          inputId: "in-Run rm?",
          since: asked.since,
        },
      ],
      ID_A.workspaceId,
    );
    expect(w.shown).toHaveLength(1);
    expect(w.attention).toHaveLength(1);
  });

  it("routes a click only while its machine still reaches the store it came from", async () => {
    const w = wired();
    w.t.fleet.setTargets([profile("alpha", "Alpha")]);
    await settle(0);
    const daemon = w.t.daemons.get("alpha")!;
    daemon.inputs = permission("Run rm?");
    daemon.live(ID_A);
    await settle(0);
    const item = w.shown[0]!.item;
    expect(w.click(item)?.machine).toMatchObject({ key: "profile:alpha", focused: false });

    // Focused on the same store: the watched grant is not the focused one, so the old
    // statement alone routes nowhere; once the focused report states it, the click goes there.
    w.t.fleet.setFocused(focusOn("profile:alpha", 2, ID_A.workspaceId));
    expect(w.t.fleet.routeAlert(item)).toBeUndefined();
    w.focusedReports([{ ...item, id: "in-Run rm?", inputId: "in-Run rm?" }], ID_A.workspaceId);
    expect(w.click(item)?.machine?.focused).toBe(true);
    // The profile now reaches another store: the old click goes nowhere.
    w.focusedReports([], undefined);
    w.t.fleet.setFocused(focusOn("profile:alpha", 3, ID_B.workspaceId));
    expect(w.click(item)).toBeUndefined();
    // Watched again, but verified on another store: still stale.
    w.t.fleet.setFocused(undefined);
    await settle(0);
    daemon.live(ID_B);
    expect(w.t.fleet.routeAlert(item)).toBeUndefined();
    // Back on the store it came from (another store answered in between, so what was
    // retained was dropped): the old notification's grant is gone, the ask as stated now is not.
    daemon.live(ID_A);
    await settle(0);
    expect(w.t.fleet.routeAlert(item)).toBeUndefined();
    const restated = w.click(item);
    expect(restated?.machine).toMatchObject({ key: "profile:alpha", focused: false });
    // Refused: stale as well.
    daemon.stream.onState("auth-failed", { consecutive: 1, atCap: 0 });
    expect(w.click(item)).toBeUndefined();
    expect(w.t.fleet.routeAlert(restated!)).toBeUndefined();
  });

  it("drops a watched machine's old click after a refusal, though the same store verifies again", async () => {
    const w = wired();
    w.t.fleet.setTargets([profile("alpha", "Alpha")]);
    await settle(0);
    const daemon = w.t.daemons.get("alpha")!;
    daemon.inputs = permission("Run rm?");
    daemon.live(ID_A);
    await settle(0);
    const posted = w.shown[0]!.item;
    expect(w.click(posted)).toBeDefined();
    daemon.stream.onState("auth-failed", { consecutive: 1, atCap: 0 });
    // The same store answers again on this connection: what the old notification was read
    // under is gone, so its record routes nowhere even before anything is read again.
    daemon.live(ID_A);
    expect(w.t.fleet.routeAlert(posted)).toBeUndefined();
    // Read again under the new grant: the ask as stated now routes.
    await settle(0);
    expect(w.click(posted)?.machine).toMatchObject({ key: "profile:alpha", focused: false });
    expect(w.t.fleet.routeAlert(posted)).toBeUndefined();
  });

  it("routes nothing on the focused machine once it refuses the credential, though the workspace still matches", async () => {
    const w = wired();
    w.t.fleet.setTargets([profile("alpha", "Alpha")]);
    await settle(0);
    const daemon = w.t.daemons.get("alpha")!;
    daemon.inputs = permission("Run rm?");
    daemon.live(ID_A);
    await settle(0);
    const watched = w.shown[0]!.item;
    const ask = { ...watched, id: "in-Run rm?", inputId: "in-Run rm?" };
    w.t.fleet.setFocused({ ...focusOn("profile:alpha", 2, ID_A.workspaceId), authority: 1 });
    w.focusedReports([ask], ID_A.workspaceId, 1);
    const posted = w.click(watched)!;
    expect(posted.machine).toMatchObject({ focused: true, grant: 1 });
    // The focused stream is refused; no reconnect, same cached workspace id. index.ts drops
    // the focused report on the loss.
    w.t.fleet.setFocused({
      ...focusOn("profile:alpha", 2, ID_A.workspaceId),
      state: "disconnected",
      authority: undefined,
    });
    w.focusedReports([], undefined);
    expect(w.click(posted)).toBeUndefined();
    // A hello on the same workspace grants a new authority. The old click, posted under the
    // grant the refusal ended, still routes nowhere, as does one stated again under it.
    w.t.fleet.setFocused({ ...focusOn("profile:alpha", 2, ID_A.workspaceId), authority: 2 });
    expect(w.click(posted)).toBeUndefined();
    expect(w.t.fleet.routeAlert({ ...posted, machine: { ...posted.machine!, grant: 1 } })).toBeUndefined();
    // Read and reported under the new grant: the same ask routes again.
    w.focusedReports([ask], ID_A.workspaceId, 2);
    expect(w.click(posted)?.machine).toMatchObject({ focused: true, grant: 2 });
  });

  it("passes an alert with no machine straight through", () => {
    const t = setup();
    const item: AlertItem = { id: "x", tier: "gate", title: "t", body: "b", runId: "r", since: "s" };
    expect(t.fleet.routeAlert(item)).toBe(item);
  });
});

describe("changing a watched profile (#882)", () => {
  it("lets go of the tunnel while the change runs, then watches it again", async () => {
    const t = setup();
    t.fleet.setTargets([profile("alpha", "Alpha")]);
    await settle(0);
    const daemon = t.daemons.get("alpha")!;
    daemon.live(ID_A);
    await settle(0);
    expect(t.fleet.usesProfile("alpha")).toBe(true);
    const opens = t.opened.length;
    let during: boolean | undefined;
    const result = await t.fleet.whileReleased("alpha", async () => {
      during = t.fleet.usesProfile("alpha");
      expect(daemon.released).toBe(1);
      // A reconnect that comes due meanwhile does not reopen it.
      await settle(5_000);
      expect(t.opened.length).toBe(opens);
      return "saved";
    });
    expect(result).toBe("saved");
    expect(during).toBe(false);
    await settle(0);
    expect(t.opened.length).toBe(opens + 1);
    expect(t.fleet.usesProfile("alpha")).toBe(true);
  });

  it("stays closed when the change removed it, and reopens after a change that failed", async () => {
    const t = setup();
    t.fleet.setTargets([profile("alpha", "Alpha")]);
    await settle(0);
    const opens = t.opened.length;
    await expect(
      t.fleet.whileReleased("alpha", () => {
        throw new Error("refused");
      }),
    ).rejects.toThrow("refused");
    await settle(0);
    expect(t.opened.length).toBe(opens + 1);
    await t.fleet.whileReleased("alpha", () => t.fleet.setTargets([]));
    await settle(0);
    expect(t.opened.length).toBe(opens + 1);
    expect(t.last().machines).toEqual([]);
  });
});

describe("labelAlerts", () => {
  it("scopes ids by workspace so an alert keeps its id when focus moves or the profile is renamed", () => {
    const item = { id: "in-1", tier: "gate" as const, title: "Build is waiting", body: "?", runId: "r", since: "x" };
    const scope = alertScope(ID_A.workspaceId, "profile:a");
    const focused = labelAlerts([item], { key: "profile:a", name: "A", focused: true, scope }, false);
    const watched = labelAlerts([item], { key: "profile:a", name: "A", focused: false, scope }, true);
    const other = labelAlerts([item], { key: "profile:b", name: "B", focused: false, scope }, true);
    expect(focused[0]!.id).toBe(watched[0]!.id);
    expect(other[0]!.id).toBe(watched[0]!.id);
    expect(focused[0]!.title).toBe("Build is waiting");
    expect(watched[0]!.title).toBe("Build is waiting on A");
  });

  it("keeps two workspaces apart even behind one profile", () => {
    expect(alertScope(ID_A.workspaceId, "profile:a")).not.toBe(alertScope(ID_B.workspaceId, "profile:a"));
    expect(alertScope(undefined, "profile:a")).toBe("profile:a");
  });
});
