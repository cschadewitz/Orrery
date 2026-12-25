/**
 * #2012: the hub's slots and its member transports, with no member at all (PR 2157 review).
 *
 * The clock is a manual one, the transport is an in-memory stream per connection, and the proved
 * connection is a fake whose one call is held until the test lets it go, so each test counts
 * exactly how much work is out and how many transports were opened. Nothing here opens a socket.
 */
import { readFileSync } from "node:fs";
import { PassThrough } from "node:stream";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { RemoteDaemonSpec } from "@orrery/core";
import { hostResourceFixture, hostResourcesForReader, PROTOCOL_VERSION } from "@orrery/protocol";
import {
  DashboardHub,
  HUB_READ_DEADLINE_MS,
  HUB_RELAY_CONCURRENCY,
  HUB_RELAYED_METHODS,
  type HubClock,
  type HubDialer,
} from "../src/dashboard/hub.js";
import { RemoteFault } from "../src/delegation/index.js";
import type { EnrolledLink, withLinkedDaemon } from "../src/delegation/links.js";

/** A clock the test moves. Timers run in order of when they are due. */
class ManualClock implements HubClock {
  private at = 0;
  private next = 1;
  private readonly timers = new Map<number, { due: number; run: () => void }>();
  now = () => Date.parse("2026-12-11T12:00:00Z") + this.at;
  monotonic = () => this.at;
  setTimeout = (run: () => void, ms: number) => {
    const id = this.next++;
    this.timers.set(id, { due: this.at + ms, run });
    return id;
  };
  clearTimeout = (handle: unknown) => {
    this.timers.delete(handle as number);
  };
  advance(ms: number): void {
    const until = this.at + ms;
    for (;;) {
      const due = [...this.timers.entries()].filter(([, t]) => t.due <= until).sort((a, b) => a[1].due - b[1].due)[0];
      if (!due) break;
      this.timers.delete(due[0]);
      this.at = Math.max(this.at, due[1].due);
      due[1].run();
    }
    this.at = until;
  }
}

/**
 * A member that is only counters. `dial` opens a transport whose streams are in-memory; `linked`
 * stands for one proved connection: it opens one stream, and its one call waits until the test
 * releases it, then answers `RUN_NOT_FOUND`. With `honorsCancel`, the call also fails as soon as
 * its stream is destroyed, as a real connection's does.
 */
function fakeMember(options: { honorsCancel?: boolean; holdDial?: boolean } = {}) {
  const counts = { dials: 0, transports: 0, closed: 0, connects: 0, started: 0, active: 0, peak: 0 };
  const held: (() => void)[] = [];
  let openDial: () => void = () => undefined;
  const dialGate = options.holdDial ? new Promise<void>((resolve) => (openDial = resolve)) : Promise.resolve();
  const dial: HubDialer = async () => {
    counts.dials++;
    await dialGate;
    counts.transports++;
    return {
      connect: () => {
        counts.connects++;
        return new PassThrough();
      },
      close: async () => {
        counts.closed++;
      },
    };
  };
  const link = (remote: RemoteDaemonSpec) =>
    ({
      remote,
      profile: { kind: "fake" },
      enrollment: { keys: [], credentialId: "credential", workspaceId: "workspace", principalId: "principal" },
    }) as unknown as EnrolledLink;
  const linked = (async (_link, connect, fn) => {
    const stream = connect();
    counts.started++;
    counts.active++;
    counts.peak = Math.max(counts.peak, counts.active);
    try {
      const call = (method: string) =>
        new Promise<unknown>((_, reject) => {
          const fail = () => reject(new RemoteFault(method, { code: "RUN_NOT_FOUND", message: "no such run" }));
          held.push(fail);
          if (options.honorsCancel) stream.once("close", fail);
        });
      const methods = Object.values(HUB_RELAYED_METHODS);
      return await fn(call, {
        hello: { orreryVersion: "0.0.0-test", methods: ["dashboard.overview", ...methods] },
        discovery: {},
      } as never);
    } finally {
      counts.active--;
      stream.destroy();
    }
  }) as typeof withLinkedDaemon;
  /** Let the oldest held call answer. */
  const release = () => held.shift()?.();
  const releaseAll = () => {
    while (held.length) release();
  };
  return { counts, dial, link, linked, release, releaseAll, openDial: () => openDial(), held };
}

const closers: (() => Promise<void>)[] = [];
afterEach(async () => {
  for (const close of closers.splice(0)) await close();
});

function hubOf(member: ReturnType<typeof fakeMember>, ids: string[], concurrency?: number) {
  const clock = new ManualClock();
  const hub = new DashboardHub({
    configDir: "/nonexistent",
    remotes: () => ids.map((id) => ({ id }) as RemoteDaemonSpec),
    members: ids,
    dial: member.dial,
    link: member.link,
    linked: member.linked,
    clock,
    ...(concurrency === undefined ? {} : { concurrency }),
  });
  closers.push(async () => {
    member.releaseAll();
    await hub.close();
  });
  return { hub, clock };
}

const until = (test: () => void) => vi.waitFor(test, { timeout: 2_000, interval: 5 });

describe("a read past its deadline keeps its slot until its work is over", () => {
  it("answers a relay's caller timed-out at the deadline, and starts no more relays than the bound until the slow reads settle", async () => {
    const member = fakeMember();
    const { hub, clock } = hubOf(member, ["build-box"]);
    const callers = Array.from({ length: HUB_RELAY_CONCURRENCY }, () => hub.relay("build-box", "runs", {}));
    await until(() => expect(member.counts.started).toBe(HUB_RELAY_CONCURRENCY));
    expect(await hub.relay("build-box", "runs", {})).toEqual({ kind: "failed", reason: "busy" });

    // The deadline passes: every caller hears it at once, while the reads (which ignore the
    // cancel) are still out.
    clock.advance(HUB_READ_DEADLINE_MS);
    for (const answer of await Promise.all(callers)) expect(answer).toEqual({ kind: "failed", reason: "timed-out" });
    expect(member.counts.active).toBe(HUB_RELAY_CONCURRENCY);
    expect(hub.relaysRunning).toBe(HUB_RELAY_CONCURRENCY);
    // So one more is busy, and nothing more is asked of the member.
    expect(await hub.relay("build-box", "runs", {})).toEqual({ kind: "failed", reason: "busy" });
    expect(member.counts.started).toBe(HUB_RELAY_CONCURRENCY);

    // One slow read settles: its slot is free, and one more read may start.
    member.release();
    await until(() => expect(hub.relaysRunning).toBe(HUB_RELAY_CONCURRENCY - 1));
    const next = hub.relay("build-box", "runs", {});
    await until(() => expect(member.counts.started).toBe(HUB_RELAY_CONCURRENCY + 1));
    expect(await hub.relay("build-box", "runs", {})).toEqual({ kind: "failed", reason: "busy" });
    member.releaseAll();
    expect(await next).toEqual({ kind: "not-found" });
    await until(() => expect(hub.relaysRunning).toBe(0));
    expect(member.counts.peak).toBe(HUB_RELAY_CONCURRENCY);
  });

  it("cancels a relay past its deadline and frees its slot once the cancelled read has cleaned up", async () => {
    const member = fakeMember({ honorsCancel: true });
    const { hub, clock } = hubOf(member, ["build-box"]);
    const caller = hub.relay("build-box", "run", { runId: "r" });
    await until(() => expect(member.counts.started).toBe(1));
    clock.advance(HUB_READ_DEADLINE_MS);
    expect(await caller).toEqual({ kind: "failed", reason: "timed-out" });
    await until(() => expect(hub.relaysRunning).toBe(0));
    // The slot was given back only after the read's own cleanup ran.
    expect(member.counts.active).toBe(0);
  });

  it("does not start the next member's poll while a poll past its deadline is still out", async () => {
    const member = fakeMember();
    const { hub, clock } = hubOf(member, ["build-box", "lab"], 1);
    hub.start();
    clock.advance(0);
    await until(() => expect(member.counts.started).toBe(1));

    clock.advance(HUB_READ_DEADLINE_MS);
    // What the fleet shows moves at the deadline…
    await until(() => expect(hub.fleet()[0]).toMatchObject({ state: "never", reason: "timed-out" }));
    // …but the slot is the slow read's until it settles: the second member waits.
    await new Promise((resolve) => setTimeout(resolve, 50));
    expect(hub.pollsRunning).toBe(1);
    expect(member.counts.started).toBe(1);
    expect(hub.reads).toBe(1);

    member.release();
    await until(() => expect(member.counts.started).toBe(2));
    expect(hub.reads).toBe(2);
    expect(member.counts.peak).toBe(1);
  });
});

describe("a poll and a relay that need a member's transport at once", () => {
  it("open one transport between them, with one dial", async () => {
    const member = fakeMember({ holdDial: true });
    const { hub, clock } = hubOf(member, ["build-box"]);
    hub.start();
    clock.advance(0);
    // The poll has claimed the dial; the relay arrives before it has been opened.
    const relayed = hub.relay("build-box", "attention", {});
    await new Promise((resolve) => setTimeout(resolve, 20));
    member.openDial();
    await until(() => expect(member.counts.started).toBe(2));
    expect(member.counts.dials).toBe(1);
    expect(member.counts.transports).toBe(1);
    expect(member.counts.connects).toBe(2);
    member.releaseAll();
    expect(await relayed).toEqual({ kind: "not-found" });
    await until(() => expect(hub.idle).toBe(true));
    expect(member.counts.dials).toBe(1);
    expect(member.counts.closed).toBe(0);
  });
});

describe("the protocol a hub names when it reads a member (#1819)", () => {
  const overviewPacket = (
    JSON.parse(readFileSync(new URL("../../protocol/fixtures/dashboard-v1/packets.json", import.meta.url), "utf8")) as {
      overview: { context: { workspaceId: string }; data: object };
    }
  ).overview;
  /** A Windows member that takes the parameter only when it lists the method, and refuses the read otherwise. */
  async function readOf(facts: { hostReadingMethods?: string[] }, minor: number) {
    const asked: object[] = [];
    const member = fakeMember();
    const linked = (async (_link, _connect, fn) =>
      fn(
        async (method: string, sent: unknown) => {
          const params = sent as object;
          asked.push(params);
          const takes = facts.hostReadingMethods?.includes(method) ?? false;
          if ("protocol" in params && !takes)
            throw new RemoteFault(method, { code: "PROTOCOL_MESSAGE", message: "Unrecognized key: protocol" });
          const windows = hostResourceFixture("windows");
          const value = "protocol" in params ? windows : hostResourcesForReader(windows, undefined);
          return { ...overviewPacket, data: { ...overviewPacket.data, host: { state: "ok", value } } };
        },
        {
          hello: {
            orreryVersion: "0.0.0-test",
            protocol: { major: 2, minor },
            methods: ["dashboard.overview"],
            ...facts,
          },
          discovery: {},
        } as never,
      )) as typeof withLinkedDaemon;
    const clock = new ManualClock();
    const hub = new DashboardHub({
      configDir: "/nonexistent",
      remotes: () => [{ id: "win-box" } as RemoteDaemonSpec],
      members: ["win-box"],
      dial: member.dial,
      link: (remote) => {
        const link = member.link(remote);
        return { ...link, enrollment: { ...link.enrollment, workspaceId: overviewPacket.context.workspaceId } };
      },
      linked,
      clock,
    });
    closers.push(() => hub.close());
    hub.start();
    clock.advance(0);
    await until(() => expect(hub.fleet()[0]).toMatchObject({ state: "current" }));
    const host = hub.fleet()[0]!.overview!.data.host;
    if (host.state !== "ok") throw new Error(`host is ${host.state}`);
    return { asked, host: host.value };
  }

  it("names it to a member that lists the read, and holds its CPU and memory", async () => {
    const { asked, host } = await readOf({ hostReadingMethods: ["dashboard.overview"] }, PROTOCOL_VERSION.minor);
    expect(asked).toEqual([{ protocol: PROTOCOL_VERSION }]);
    expect(host.cpu).toMatchObject({ status: "available", source: "node-os-cpus" });
  });

  it.each([
    ["an earlier member", {}, 199],
    ["a later-numbered member that does not list the read", {}, PROTOCOL_VERSION.minor + 5],
    ["a member that lists only the operator's", { hostReadingMethods: ["operator.hostResources"] }, 200],
  ])("leaves it out for %s, and still holds its storage", async (_name, facts, minor) => {
    const { asked, host } = await readOf(facts, minor);
    expect(asked).toEqual([{}]);
    expect(host.storage).toEqual(hostResourceFixture("windows").storage);
    expect(JSON.stringify(host)).not.toContain("node-os-");
  });
});
