// @vitest-environment happy-dom
/**
 * The focused machine's resources on the Machines surface (#492): words for every reading
 * (never a zero for an unknown), shown only where the daemon offers the read, dropped when the
 * connection moves, and kept as "last known" when a later read fails.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { hostResourceFixture, workstreamSummaryFixture, type HostResourceSnapshot } from "@orrery/protocol";
import type { DaemonConnectionBridge, DaemonTargetSnapshot, FleetSnapshot } from "../../src/daemon-connection.js";
import { MachinesSurface } from "../src/machines/machines-surface.js";
import { RESOURCES_OFF, resourceLines } from "../src/machines/resource-lines.js";
import { harness, installBridge, type Harness } from "./harness.js";
import type { FakeBridge } from "./fake-bridge.js";

const plain = (text: string): string => text.replace(/\u00a0/g, " ");
const HEALTHY = hostResourceFixture();
const IDENTITY = { workspaceId: "20000000-0000-4000-8000-000000000001", instanceId: HEALTHY.daemonInstanceId };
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

let fake: FakeBridge;
let h: Harness;
let target: DaemonTargetSnapshot;
const listeners = new Set<(snapshot: DaemonTargetSnapshot) => void>();
const teardown: (() => void)[] = [];

beforeEach(() => {
  fake = installBridge();
  teardown.push(fake.install());
  listeners.clear();
  target = { epoch: 1, url: "http://127.0.0.1:1", source: "bundled", environmentOverride: false, identity: IDENTITY };
  const connection = {
    read: () => target,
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
    fleet: { read: () => SNAPSHOT, subscribe: () => () => {}, watch: vi.fn() },
  } as unknown as DaemonConnectionBridge;
  (window.orrery as { daemonConnection?: DaemonConnectionBridge }).daemonConnection = connection;
  h = harness();
});
afterEach(() => {
  cleanup();
  h.dispose();
  while (teardown.length) teardown.pop()?.();
});

/** The daemon lists the read in `hello` only for a credential that holds the grant. */
function offer(): void {
  fake.connect({
    ...fake.connection,
    capabilities: [...(fake.connection.capabilities ?? []), "operator.hostResources"],
  });
}
async function renderSurface(): Promise<void> {
  await act(async () => {
    render(
      <h.Providers>
        <MachinesSurface onOpenRun={vi.fn()} onOpenInput={vi.fn()} />
      </h.Providers>,
    );
  });
}
const focused = () => screen.getByRole("region", { name: /^This computer/ });
const reads = () => fake.calls.filter((c) => c.method === "operator.hostResources");
const rows = () =>
  within(within(focused()).getByRole("list", { name: "Resources" }))
    .getAllByRole("listitem")
    .map((li) => plain(li.textContent ?? ""));

describe("a Windows or Mac machine's readings (#1819)", () => {
  const text = (kind: "windows" | "macos", key: string) =>
    plain(resourceLines(hostResourceFixture(kind)).find((row) => row.key === key)!.text);

  it("says what is busy and available, and names free memory only where the system reports it", () => {
    expect(text("windows", "cpu")).toBe("20% busy · over 5 s · 8 cores");
    expect(text("windows", "memory")).toBe("7.45 GiB available of 14.9 GiB");
    expect(text("macos", "memory")).toBe("7.45 GiB available of 14.9 GiB · 47.68 MiB free");
    expect(text("windows", "swap")).toMatch(/^Unknown\./);
  });
});

describe("resource words (#492)", () => {
  it("says each observed reading with its units", () => {
    const lines = resourceLines(HEALTHY).map((l) => `${l.label}: ${plain(l.text)}`);
    expect(lines[0]).toMatch(/^CPU: \d+(\.\d+)?% busy · over \d+(\.\d+)? s · \d+ cores?$/);
    expect(lines[1]).toMatch(/^Memory: .+ available of .+ · .+ free$/);
    expect(lines.some((l) => l.startsWith("Swap: ") && l.includes("used of"))).toBe(true);
    expect(lines.filter((l) => /^(Store disk|Workspace disk|Temp space): /.test(l))).toHaveLength(3);
  });

  it("never turns a missing reading into zero use or free capacity", () => {
    for (const line of resourceLines(hostResourceFixture("partial")).filter((l) => !l.observed)) {
      expect(line.text).not.toMatch(/\b0\b/);
      expect(line.text).toMatch(/^(Unknown|Not )/);
    }
  });

  it("tells a denied work summary apart from one the daemon does not count yet", () => {
    const denied = resourceLines(HEALTHY).at(-1)!;
    expect(denied.text).toBe("Not shown to this connection.");
    const unverified = resourceLines({
      ...HEALTHY,
      workstreams: { status: "unavailable", source: "runtime-ownership", reason: "scope-unverified" },
    }).at(-1)!;
    expect(unverified.text).toBe("Not counted by this daemon yet.");
    const counted = resourceLines({ ...HEALTHY, workstreams: workstreamSummaryFixture() }).at(-1)!;
    expect(plain(counted.text)).toMatch(/active workstreams? · \d+ executing/);
  });
});

describe("resources on the Machines surface (#492)", () => {
  it("explains a connection the daemon does not offer the read to, and reads nothing", async () => {
    await renderSurface();
    expect(within(focused()).getByText(RESOURCES_OFF)).toBeTruthy();
    expect(reads()).toHaveLength(0);
    expect(within(screen.getByRole("region", { name: /^Alpha/ })).queryByText("Resources")).toBeNull();
  });

  it("reads the focused daemon by its identity and lists the readings", async () => {
    offer();
    await renderSurface();
    expect(reads()).toHaveLength(1);
    expect(reads()[0]!.params).toEqual({ target: IDENTITY });
    expect(rows()[0]).toMatch(/^CPU\d+(\.\d+)?% busy/);
    expect(within(focused()).getByText(/^Advisory\./)).toBeTruthy();
    expect(within(focused()).queryByText(/safe/i)).toBeNull();
  });

  it("keeps the last reading as last known when a later read fails, and reads again on Check again", async () => {
    offer();
    await renderSurface();
    fake.fail("operator.hostResources", { code: "NOT_SUPPORTED", message: "retry later" });
    await act(async () => {
      fireEvent.click(within(focused()).getByRole("button", { name: "Check again" }));
    });
    expect(reads()).toHaveLength(2);
    expect(rows()[0]).toMatch(/^CPU/);
    expect(within(focused()).getByText(/^Last known reading/)).toBeTruthy();
  });

  it("clears the reading when the daemon refuses the credential, on the same machine", async () => {
    offer();
    await renderSurface();
    expect(rows()[0]).toMatch(/^CPU/);
    fake.fail("operator.hostResources", { code: "AUTH_FORBIDDEN", message: "not permitted" });
    await act(async () => {
      fireEvent.click(within(focused()).getByRole("button", { name: "Check again" }));
    });
    expect(within(focused()).queryByRole("list", { name: "Resources" })).toBeNull();
    expect(within(focused()).queryByText(/^Last known reading/)).toBeNull();
    expect(within(focused()).getByText(/did not answer with a reading/)).toBeTruthy();
  });

  it("drops a reply that lands after another daemon was focused", async () => {
    offer();
    const cpu = (ratio: number): HostResourceSnapshot => {
      const s = structuredClone(HEALTHY);
      if ("value" in s.cpu) s.cpu.value.utilizationRatio = ratio;
      return s;
    };
    const pending: ((snapshot: HostResourceSnapshot) => void)[] = [];
    fake.script({
      "operator.hostResources": () => new Promise((resolve) => pending.push((result) => resolve({ ok: true, result }))),
    });
    await renderSurface();
    await act(async () => {
      target = { ...target, epoch: 2 };
      for (const listener of [...listeners]) listener(target);
    });
    expect(pending).toHaveLength(2);
    // The read made under epoch 2 answers first; the epoch 1 reply arrives late.
    await act(async () => pending[1]!(cpu(0.25)));
    await act(async () => pending[0]!(cpu(0.5)));
    expect(rows()[0]).toMatch(/^CPU25% busy/);
  });

  it("refuses a reading from another daemon instance", async () => {
    offer();
    const other: HostResourceSnapshot = { ...HEALTHY, daemonInstanceId: "10000000-0000-4000-8000-0000000000ff" };
    fake.script({ "operator.hostResources": () => ({ ok: true, result: other }) });
    await renderSurface();
    expect(within(focused()).queryByRole("list", { name: "Resources" })).toBeNull();
    expect(within(focused()).getByText(/did not answer with a reading/)).toBeTruthy();
  });
});
