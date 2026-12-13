// @vitest-environment happy-dom
/**
 * Linked daemons in a coordinator thread's header (#1901; incubating flag `coordinator`, protocol
 * 2.89's `coordinator.daemons.list`, link owners #1899): listed only while the daemon lists the
 * method, each row as the daemon found it — reachable or unreachable with when it was last heard,
 * a refused row with the daemon's own sentence and nothing of the store behind it, enroll again
 * where that is the way back — and the relayed link marked as reachable only while the app is open.
 */
import { afterEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, screen, waitFor, within } from "@testing-library/react";
import {
  COORDINATOR_DAEMONS_LIST_METHOD,
  COORDINATOR_THREADS_GET_METHOD,
  COORDINATOR_THREADS_LIST_METHOD,
  type CoordinatorDaemonView,
  type CoordinatorThreadView,
} from "@orrery/protocol";
import type { ConnectionSnapshot, OrreryBridge } from "../../src/bridge.js";
import type { DaemonTargetSnapshot } from "../../src/daemon-connection.js";
import { coordinatorUrl } from "../src/route-table.js";
import {
  linkedDaemonRow,
  linkedDaemonRows,
  linkedDaemonsSupported,
  linkedSummary,
  linkWords,
  stateConnection,
} from "../src/coordinator/linked-daemons-model.js";
import { LINKED_DAEMONS_REFRESH_MS } from "../src/coordinator/use-linked-daemons.js";
import { HELLO } from "./fixtures.js";
import { harness, installBridge, renderChrome, stubMatchMedia, type Harness } from "./harness.js";
import type { FakeBridge } from "./fake-bridge.js";

const AT = "2026-12-12T09:00:00.000Z";
const HEARD = "2026-12-12T08:55:00.000Z";
const THREAD = "thr_01M4MA2C7QZ8Y5D3N0K6WXR4TB";
/** A store the daemon read for a link this person does not own: never on screen. */
const FOREIGN = {
  workspaceId: "9e9e9e9e-1111-4222-8333-444455556666",
  instanceId: "aaaabbbb-cccc-4ddd-8eee-ffff00001111",
};

const READ = [COORDINATOR_THREADS_LIST_METHOD, COORDINATOR_THREADS_GET_METHOD];
const METHODS = [...READ, COORDINATOR_DAEMONS_LIST_METHOD];

const THREAD_VIEW: CoordinatorThreadView = {
  id: THREAD,
  owner: "casey",
  title: "Across machines",
  status: "open",
  openedAt: AT,
  updatedAt: AT,
  messageCount: 0,
  pendingActions: 0,
  lastSeq: 1,
  messages: [],
  turns: [],
  toolCalls: [],
  actions: [],
};

const row = (over: Partial<CoordinatorDaemonView> & Pick<CoordinatorDaemonView, "id">): CoordinatorDaemonView => ({
  name: over.id,
  link: "dial",
  reachable: false,
  tools: [],
  ...over,
});

const DAEMONS: CoordinatorDaemonView[] = [
  row({ id: "here", name: "This daemon", link: "here", reachable: true, lastHeardAt: AT, tools: ["list_runs"] }),
  row({
    id: "build",
    name: "Build box",
    reachable: true,
    lastHeardAt: AT,
    checkedAt: AT,
    protocol: { major: 2, minor: 89 },
    orreryVersion: "0.9.0",
    tools: ["list_runs"],
  }),
  row({ id: "laptop", name: "Laptop", link: "relay", reachable: true, lastHeardAt: AT, checkedAt: AT }),
  row({
    id: "gpu",
    name: "GPU box",
    lastHeardAt: HEARD,
    checkedAt: AT,
    problem: { reason: "unreachable", message: "Linked daemon gpu could not be read." },
  }),
  row({
    id: "cold",
    name: "Cold box",
    checkedAt: AT,
    problem: { reason: "unreachable", message: "Linked daemon cold could not be read." },
  }),
  // Refused for this person (#1899): enrolled by another. The view carries a store and a version
  // only to prove the header leaves them out.
  row({
    id: "shared",
    name: "Shared box",
    lastHeardAt: HEARD,
    checkedAt: AT,
    target: FOREIGN,
    orreryVersion: "0.9.1-secret",
    problem: {
      reason: "not-enrolled",
      message:
        "Remote shared was enrolled for the coordinator by another person; only that person's coordinator threads may use it. Nothing was sent.",
    },
  }),
  row({
    id: "old",
    name: "Old box",
    problem: {
      reason: "enrollment-unreadable",
      message: "The coordinator enrollment of remote old does not record who enrolled it. Nothing was sent.",
    },
  }),
  row({
    id: "gone",
    name: "Gone box",
    problem: {
      reason: "not-configured",
      message: "coordinator.linkedDaemons names gone, which remotes[] no longer has.",
    },
  }),
];

const connection = (methods: readonly string[]): ConnectionSnapshot => ({
  state: "live",
  since: AT,
  orreryVersion: HELLO.orreryVersion,
  capabilities: HELLO.capabilities,
  methods: [...(HELLO.methods ?? []), ...methods],
});

const teardown: (() => void)[] = [];
let fake: FakeBridge;
let h: Harness;

function movableTarget(): { bridge: NonNullable<OrreryBridge["daemonConnection"]>; focus: (epoch: number) => void } {
  let snapshot: DaemonTargetSnapshot = {
    epoch: 1,
    url: "http://127.0.0.1:6722",
    source: "bundled",
    environmentOverride: false,
  };
  const listeners = new Set<(target: DaemonTargetSnapshot) => void>();
  return {
    bridge: {
      read: () => snapshot,
      subscribe: (listener) => {
        listeners.add(listener);
        return () => listeners.delete(listener);
      },
      show: () => {},
      onShow: () => () => {},
      connect: async () => ({ ok: true }),
      cancel: () => {},
      activate: () => {},
    },
    focus: (epoch) => {
      snapshot = { ...snapshot, epoch, url: "http://127.0.0.1:7000" };
      for (const listener of [...listeners]) listener(snapshot);
    },
  };
}

function mount(methods: readonly string[] = METHODS, target?: ReturnType<typeof movableTarget>): void {
  stubMatchMedia(1440);
  fake = installBridge({ connection: connection(methods) });
  teardown.push(fake.install());
  if (target) fake.bridge.daemonConnection = target.bridge;
  fake.script({
    "coordinator.threads.list": () => ({ ok: true, result: { threads: [THREAD_VIEW], total: 1, asOf: AT } }),
    "coordinator.threads.get": () => ({
      ok: true,
      result: { thread: THREAD_VIEW, nextCursor: "1", complete: true, asOf: AT },
    }),
    "coordinator.daemons.list": () => ({ ok: true, result: { daemons: DAEMONS, asOf: AT } }),
  });
  h = harness();
  teardown.push(h.dispose);
  renderChrome(h);
}

const calls = (): number => fake.calls.filter((c) => c.method === "coordinator.daemons.list").length;

async function header(): Promise<HTMLElement> {
  act(() => fake.link(coordinatorUrl(THREAD)));
  const panel = await screen.findByRole("region", { name: "Coordinator" });
  const section = await within(panel).findByRole("region", { name: "Linked daemons" });
  await within(section).findByText("Build box");
  return section;
}

const rowOf = (section: HTMLElement, id: string): HTMLElement =>
  section.querySelector<HTMLElement>(`[data-linked-daemon="${id}"]`)!;

afterEach(() => {
  cleanup();
  while (teardown.length) teardown.pop()?.();
  vi.useRealTimers();
  vi.restoreAllMocks();
});

describe("the linked daemons model (#1901)", () => {
  it("is offered only where hello lists the method", () => {
    expect(linkedDaemonsSupported(METHODS)).toBe(true);
    expect(linkedDaemonsSupported(READ)).toBe(false);
  });

  it("says each link kind, and marks the relay as reachable only while the app is open", () => {
    expect(linkWords("here")).toBe("this daemon");
    expect(linkWords("dial")).toBe("over SSH");
    expect(linkWords("relay")).toBe("through this app");
    expect(linkedDaemonRow(DAEMONS[2]!).whileAppOpen).toBe(true);
    expect(linkedDaemonRow(DAEMONS[1]!).whileAppOpen).toBe(false);
  });

  it("keeps a refused row to its name and the daemon's sentence, and says when to enroll again", () => {
    const shared = linkedDaemonRow(DAEMONS[5]!);
    expect(shared).toEqual({
      id: "shared",
      name: "Shared box",
      state: "refused",
      link: "over SSH",
      whileAppOpen: false,
      enrollAgain: true,
      problem: DAEMONS[5]!.problem!.message,
    });
    expect(JSON.stringify(shared)).not.toContain(FOREIGN.workspaceId);
    expect(linkedDaemonRow(DAEMONS[6]!)).toMatchObject({ state: "refused", enrollAgain: true });
    expect(linkedDaemonRow(DAEMONS[7]!)).toMatchObject({ state: "refused", enrollAgain: false });
    // Unreachable keeps when it was last heard; reachable says nothing is wrong.
    expect(linkedDaemonRow(DAEMONS[3]!)).toMatchObject({
      state: "unreachable",
      lastHeardAt: HEARD,
      enrollAgain: false,
    });
    expect(linkedDaemonRow(DAEMONS[1]!)).not.toHaveProperty("problem");
    // A problem the protocol has but this view does not refuse on is still unreachable.
    expect(linkedDaemonRow(row({ id: "p", problem: { reason: "protocol", message: "It speaks 3.0." } }))).toMatchObject(
      { state: "unreachable", problem: "It speaks 3.0.", enrollAgain: false },
    );
  });

  it("leaves out this daemon and sums up the rest", () => {
    const rows = linkedDaemonRows(DAEMONS);
    expect(rows.map((r) => r.id)).toEqual(["build", "laptop", "gpu", "cold", "shared", "old", "gone"]);
    expect(linkedSummary(rows)).toBe("7 linked daemons · 2 unreachable · 3 refused");
    expect(linkedSummary(rows.slice(0, 1))).toBe("1 linked daemon");
    expect(linkedSummary([])).toBe("No linked daemons");
    expect(stateConnection("reachable")).toBe("live");
    expect(stateConnection("unreachable")).toBe("disconnected");
    expect(stateConnection("refused")).toBe("mismatch");
  });
});

describe("the thread header's linked daemons (#1901)", () => {
  it("lists each daemon as the daemon found it, without this one", async () => {
    mount();
    const section = await header();
    expect(within(section).queryByText("This daemon")).toBeNull();
    expect(rowOf(section, "build").textContent).toContain("reachable");
    expect(rowOf(section, "build").textContent).toContain("over SSH");
    expect(rowOf(section, "build").textContent).toContain("heard");
    expect(rowOf(section, "laptop").textContent).toContain("through this app, only while it is open");
    const gpu = rowOf(section, "gpu");
    expect(gpu.textContent).toContain("unreachable");
    expect(gpu.textContent).toContain("last heard");
    expect(gpu.textContent).toContain("Linked daemon gpu could not be read.");
    expect(rowOf(section, "cold").textContent).toContain("never heard");
    // Not a live region: a re-read is not announced.
    expect(section.querySelector("[aria-live]")).toBeNull();
  });

  it("shows a refused link's sentence and nothing of the store behind it", async () => {
    mount();
    const section = await header();
    const shared = rowOf(section, "shared");
    expect(shared.textContent).toContain("refused");
    expect(shared.textContent).toContain("by another person");
    expect(shared.textContent).not.toContain("heard");
    expect(section.textContent).not.toContain(FOREIGN.workspaceId);
    expect(section.textContent).not.toContain("0.9.1-secret");
    expect(within(shared).getByRole("button", { name: "Enroll again in Settings" })).toBeTruthy();
    expect(within(rowOf(section, "old")).getByRole("button", { name: "Enroll again in Settings" })).toBeTruthy();
    expect(within(rowOf(section, "gone")).queryByRole("button")).toBeNull();
    expect(within(rowOf(section, "gpu")).queryByRole("button")).toBeNull();
  });

  it("takes enroll again to Settings through the route table", async () => {
    mount();
    const section = await header();
    fireEvent.click(within(rowOf(section, "shared")).getByRole("button", { name: "Enroll again in Settings" }));
    await waitFor(() => expect(document.querySelector('[data-surface="config"]')).not.toBeNull());
  });

  it("checks again on request", async () => {
    mount();
    const section = await header();
    const before = calls();
    fireEvent.click(within(section).getByRole("button", { name: "Check again" }));
    await waitFor(() => expect(calls()).toBe(before + 1));
  });

  it("reads again on its interval", async () => {
    vi.useFakeTimers({ toFake: ["setInterval", "clearInterval"] });
    mount();
    await header();
    const before = calls();
    act(() => {
      vi.advanceTimersByTime(LINKED_DAEMONS_REFRESH_MS);
    });
    await waitFor(() => expect(calls()).toBeGreaterThan(before));
  });

  it("is absent, and reads nothing, where the daemon does not list the method", async () => {
    mount(READ);
    act(() => fake.link(coordinatorUrl(THREAD)));
    const panel = await screen.findByRole("region", { name: "Coordinator" });
    await within(panel).findByRole("region", { name: "Conversation" });
    expect(within(panel).queryByRole("region", { name: "Linked daemons" })).toBeNull();
    expect(calls()).toBe(0);
  });

  it("draws nothing when no daemon is linked", async () => {
    mount();
    fake.script({
      "coordinator.daemons.list": () => ({ ok: true, result: { daemons: [DAEMONS[0]!], asOf: AT } }),
    });
    act(() => fake.link(coordinatorUrl(THREAD)));
    const panel = await screen.findByRole("region", { name: "Coordinator" });
    await within(panel).findByRole("region", { name: "Conversation" });
    await waitFor(() => expect(calls()).toBeGreaterThan(0));
    expect(within(panel).queryByRole("region", { name: "Linked daemons" })).toBeNull();
  });

  it("keeps the rows on a passing failure and says it beside them", async () => {
    mount();
    const section = await header();
    fake.script({
      "coordinator.daemons.list": () => ({ ok: false, error: { code: "INTERNAL", message: "busy" } }),
    });
    fireEvent.click(within(section).getByRole("button", { name: "Check again" }));
    expect(await within(section).findByText("Could not check again: INTERNAL: busy")).toBeTruthy();
    expect(within(section).getByText("Build box")).toBeTruthy();
  });

  it("says a first read failed", async () => {
    mount();
    fake.script({
      "coordinator.daemons.list": () => ({ ok: false, error: { code: "INTERNAL", message: "busy" } }),
    });
    act(() => fake.link(coordinatorUrl(THREAD)));
    const panel = await screen.findByRole("region", { name: "Coordinator" });
    expect(await within(panel).findByText("Could not read the linked daemons: INTERNAL: busy")).toBeTruthy();
  });

  it("lets go of every row when access is refused", async () => {
    mount();
    const section = await header();
    fake.script({
      "coordinator.daemons.list": () => ({ ok: false, error: { code: "AUTH_INVALID", message: "refused" } }),
    });
    fireEvent.click(within(section).getByRole("button", { name: "Check again" }));
    expect(await within(section).findByText("Could not read the linked daemons: AUTH_INVALID: refused")).toBeTruthy();
    expect(within(section).queryByText("Build box")).toBeNull();
  });

  it("drops an answer that lands after focus moved to another daemon", async () => {
    const target = movableTarget();
    mount(METHODS, target);
    let answer: (() => void) | undefined;
    fake.script({
      "coordinator.daemons.list": () =>
        new Promise((resolve) => {
          answer = () => resolve({ ok: true, result: { daemons: DAEMONS, asOf: AT } });
        }),
    });
    act(() => fake.link(coordinatorUrl(THREAD)));
    const panel = await screen.findByRole("region", { name: "Coordinator" });
    await waitFor(() => expect(answer).toBeDefined());
    const first = answer!;
    answer = undefined;
    act(() => target.focus(2));
    // The thread is opened again on the new daemon: its own read is in flight when the old lands.
    act(() => fake.link(coordinatorUrl(THREAD)));
    await waitFor(() => expect(answer).toBeDefined());
    const second = answer!;
    await act(async () => first());
    const section = await within(panel).findByRole("region", { name: "Linked daemons" });
    expect(within(section).getByText("Checking linked daemons…")).toBeTruthy();
    expect(within(section).queryByText("Build box")).toBeNull();
    await act(async () => second());
    expect(await within(section).findByText("Build box")).toBeTruthy();
  });
});
