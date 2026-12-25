// @vitest-environment happy-dom
/**
 * Remote pools on the Machines surface (#1237, flag `tailnet-hosts`): the focused machine lists
 * each pool (members, draining, sessions on them) and each remote (its pools, where it drains,
 * its sessions against its cap) from one `agents.list`. Nothing is shown, and nothing is read,
 * with the flag off; nothing is shown when the daemon does not send pools; and a reply from a
 * connection that has since moved is dropped.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import type { AgentsListResult } from "@orrery/protocol";
import type {
  DaemonConnectionBridge,
  DaemonTargetSnapshot,
  FleetBridge,
  FleetSnapshot,
} from "../../src/daemon-connection.js";
import { MachinesSurface } from "../src/machines/machines-surface.js";
import {
  USE_NOTE,
  memberRows,
  memberUseText,
  membershipText,
  poolSummary,
  type PoolsReport,
} from "../src/machines/pool-model.js";
import { harness, installBridge, type Harness } from "./harness.js";
import type { FakeBridge } from "./fake-bridge.js";
import { AGENTS_LIST } from "./fixtures-agents.js";

const NOW = "2026-11-22T12:00:00.000Z";
/** `counted` holds a number to its noun with a no-break space; compare the words. */
const plain = (text: string): string => text.replace(/\u00a0/g, " ");

const SNAPSHOT: FleetSnapshot = {
  machines: [
    { key: "bundled", name: "This computer", detail: "Bundled daemon", focused: true, watched: false, state: "live" },
    {
      key: "profile:alpha",
      name: "Alpha",
      detail: "ssh host",
      focused: false,
      watched: true,
      state: "live",
      request: { profile: "alpha" },
    },
  ],
};

const POOLS: NonNullable<AgentsListResult["pools"]> = [
  {
    id: "builders",
    name: "Builders",
    members: [
      { id: "box-a", name: "Box A", draining: true, capKnown: false },
      { id: "box-b", draining: false, cap: 2, capKnown: true },
    ],
  },
  {
    id: "testers",
    members: [
      { id: "box-b", draining: false, cap: 2, capKnown: true },
      { id: "box-c", draining: false, capKnown: true },
    ],
  },
];

const WITH_POOLS: AgentsListResult = {
  ...AGENTS_LIST,
  sessionSlots: {
    limits: { agents: {}, hosts: {} },
    inUse: { total: 1, agents: {}, hosts: {}, remotes: { "box-a": 1 } },
    queued: 0,
  },
  pools: POOLS,
  asOf: NOW,
};

let fake: FakeBridge;
let h: Harness;
let fleet: FleetBridge;
let connection: DaemonConnectionBridge;
let epoch: number;
const listeners = new Set<(snapshot: DaemonTargetSnapshot) => void>();
const pushConnection = (snapshot: DaemonTargetSnapshot): void => {
  for (const listener of [...listeners]) listener(snapshot);
};
const teardown: (() => void)[] = [];

beforeEach(() => {
  fake = installBridge();
  teardown.push(fake.install());
  epoch = 1;
  listeners.clear();
  fleet = {
    read: () => SNAPSHOT,
    subscribe: () => () => {},
    watch: vi.fn(async () => ({ ok: true as const, value: null })),
  };
  connection = {
    // Present only when main has `tailnet-hosts` on, as the preload builds it.
    tailnetHosts: true,
    read: () => ({ epoch, url: "http://127.0.0.1:1", source: "bundled", environmentOverride: false }),
    // Every subscriber hears a move, as the real bridge does: the surface has more than one.
    subscribe: (listener: (snapshot: DaemonTargetSnapshot) => void) => {
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
      };
    },
    show: vi.fn(),
    onShow: () => () => {},
    cancel: vi.fn(),
    activate: vi.fn(),
    connect: vi.fn(async () => ({ ok: true as const })),
    fleet,
  } as unknown as DaemonConnectionBridge;
  (window.orrery as { daemonConnection?: DaemonConnectionBridge }).daemonConnection = connection;
  h = harness();
});
afterEach(() => {
  cleanup();
  h.dispose();
  while (teardown.length) teardown.pop()?.();
});

async function renderSurface(): Promise<void> {
  await act(async () => {
    render(
      <h.Providers>
        <MachinesSurface onOpenRun={vi.fn()} onOpenInput={vi.fn()} />
      </h.Providers>,
    );
  });
}
const section = (name: string) => screen.getByRole("region", { name: new RegExp(`^${name}`) });
const listCalls = () => fake.calls.filter((c) => c.method === "agents.list").length;

describe("pool words (#1237)", () => {
  const report: PoolsReport = { pools: POOLS, inUse: { "box-a": 1 }, asOf: NOW };

  it("says each remote's pools, where it drains, and its sessions against the cap it has learned", () => {
    const rows = memberRows(report);
    expect(rows.map((r) => [r.id, membershipText(r), plain(memberUseText(r))])).toEqual([
      ["box-a", "In Builders (draining)", "1 agent session · cap not known until it answers"],
      ["box-b", "In Builders, testers", "0 of 2 agent sessions"],
      ["box-c", "In testers", "0 agent sessions · no cap"],
    ]);
  });

  it("sums a pool's sessions on its members, and never invents use the daemon did not report", () => {
    expect(plain(poolSummary(POOLS[0]!, report.inUse))).toBe(
      "2 members · 1 draining · 1 agent session from this daemon",
    );
    expect(plain(poolSummary(POOLS[0]!, undefined))).toBe("2 members · 1 draining");
    expect(memberUseText(memberRows({ ...report, inUse: undefined })[0]!)).toBe("Use not reported");
    const drained = { ...POOLS[0]!, members: POOLS[0]!.members.map((m) => ({ ...m, draining: true })) };
    expect(poolSummary(drained, {})).toContain("takes no new steps");
  });
});

describe("pools on the Machines surface (#1237)", () => {
  it("lists the focused machine's pools and members, and nothing on another machine", async () => {
    fake.script({ "agents.list": () => ({ ok: true, result: WITH_POOLS }) });
    await renderSurface();
    const focused = section("This computer");
    const pools = within(focused).getByRole("list", { name: "Pools" });
    expect(
      within(pools)
        .getAllByRole("listitem")
        .map((li) => plain(li.textContent ?? "")),
    ).toEqual([
      "Builders2 members · 1 draining · 1 agent session from this daemon",
      "testers2 members · 0 agent sessions from this daemon",
    ]);
    const members = within(focused).getByRole("list", { name: "Pool members" });
    expect(
      within(members)
        .getAllByRole("listitem")
        .map((li) => plain(li.textContent ?? "")),
    ).toEqual([
      "Box AIn Builders (draining)1 agent session · cap not known until it answers",
      "box-bIn Builders, testers0 of 2 agent sessions",
      "box-cIn testers0 agent sessions · no cap",
    ]);
    expect(within(section("Alpha")).queryByText("Pools")).toBeNull();
    // The counts are this daemon's view, and the panel never calls a remote idle.
    expect(within(focused).getByText(/^Seen from this daemon/)).toBeTruthy();
    expect(within(focused).getByText(USE_NOTE)).toBeTruthy();
    expect(within(focused).queryByText(/idle/i)).toBeNull();
  });

  it("reads again on Check again", async () => {
    fake.script({ "agents.list": () => ({ ok: true, result: WITH_POOLS }) });
    await renderSurface();
    expect(listCalls()).toBe(1);
    await act(async () => {
      fireEvent.click(within(section("This computer")).getByRole("button", { name: "Check again" }));
    });
    expect(listCalls()).toBe(2);
  });

  it("shows nothing when the daemon sends no pools", async () => {
    await renderSurface();
    expect(listCalls()).toBe(1);
    expect(screen.queryByText("Pools")).toBeNull();
  });

  it("shows nothing when no pool is configured", async () => {
    fake.script({ "agents.list": () => ({ ok: true, result: { ...WITH_POOLS, pools: [] } }) });
    await renderSurface();
    expect(screen.queryByText("Pools")).toBeNull();
  });

  it("reads nothing and shows nothing with the flag off", async () => {
    delete connection.tailnetHosts;
    // Presence can be there without it: `tailnet-https` alone offers it (#1811).
    fleet.tailnetPresence = vi.fn(() => () => {});
    fake.script({ "agents.list": () => ({ ok: true, result: WITH_POOLS }) });
    await renderSurface();
    expect(listCalls()).toBe(0);
    expect(screen.queryByText("Pools")).toBeNull();
  });

  it("drops a reply that arrives after the connection moved to another daemon", async () => {
    fake.script({ "agents.list": () => ({ ok: true, result: WITH_POOLS }) });
    const release = fake.hold("agents.list");
    await renderSurface();
    // Another daemon is focused before the first one answers.
    epoch = 2;
    await act(async () => {
      release();
    });
    expect(screen.queryByText("Pools")).toBeNull();
    // The new connection is read in its turn, and what it says is shown.
    await act(async () => {
      pushConnection({ epoch: 2, url: "http://127.0.0.1:2", source: "bundled", environmentOverride: false });
    });
    expect(within(section("This computer")).getByRole("list", { name: "Pools" })).toBeTruthy();
  });

  it("hides the report the moment the credential changes on the same daemon, and drops the old reply", async () => {
    // Same daemon and epoch throughout; only the app's grant on it moves.
    fake.connect({ ...fake.connection, generation: 1, authority: 1 });
    const answers: AgentsListResult[] = [
      WITH_POOLS, // the first read, under grant 1
      WITH_POOLS, // Check again, still under grant 1, answered late
      AGENTS_LIST, // the read under grant 2: the new credential has no config.read, so no pools
    ];
    let call = 0;
    fake.script({ "agents.list": () => ({ ok: true, result: answers[call++]! }) });
    await renderSurface();
    const focused = () => section("This computer");
    expect(within(focused()).getByRole("list", { name: "Pools" })).toBeTruthy();

    const release = fake.hold("agents.list");
    await act(async () => {
      fireEvent.click(within(focused()).getByRole("button", { name: "Check again" }));
    });
    // A new credential on the same daemon: a new grant and a new subscription.
    act(() => fake.connect({ ...fake.connection, generation: 2, authority: 2 }));
    // Gone in the same render, before either held reply has answered.
    expect(within(focused()).queryByRole("list", { name: "Pools" })).toBeNull();
    expect(call).toBe(1);

    await act(async () => {
      release();
    });
    // The late reply under grant 1 carried pools, and is not shown; the reply under grant 2 has none.
    expect(call).toBe(3);
    expect(within(focused()).queryByRole("list", { name: "Pools" })).toBeNull();
    expect(screen.queryByText("Pools")).toBeNull();
  });
});
