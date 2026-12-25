// @vitest-environment happy-dom
/**
 * #2009: the page follows the event stream and still refreshes on a timer, because an
 * invalidation is a hint. A scripted daemon answers every read from the fixtures; its stream is a
 * follower the test drives by hand (`onReread`, `onInvalidated`, `onDrop`). Also: each row screen
 * reached from the navigation, what it keeps while the daemon is away, and fixture playback of
 * every screen.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, render, screen } from "@testing-library/preact";
import type { DashboardInvalidatedParams } from "@orrery/protocol";
import { App } from "../src/App.js";
import type { Answer, DashboardClient, WhoAmI } from "../src/client.js";
import { POLL_MS, REFRESH_MS } from "../src/controller.js";
import type { EventsFollowerOptions } from "../src/events.js";
import { fixtureClient } from "../src/fixture-client.js";
import { navigate } from "../src/route.js";
import { dashboardSource } from "../src/source.js";
import { FIXTURES, PACKETS } from "./fixtures.js";

const KIND: Record<string, keyof typeof PACKETS> = {
  "dashboard.session": "session",
  "dashboard.overview": "overview",
  "dashboard.runs": "runs",
  "dashboard.run": "run",
  "dashboard.attention": "attention",
  "dashboard.agents": "agents",
};

/** A daemon that answers every read from the fixtures, with a stream the test drives. */
function scripted({ stream = true } = {}) {
  let signedIn = false;
  let away = false;
  const calls: { method: string; params: Record<string, unknown> }[] = [];
  let follower: Omit<EventsFollowerOptions, "fetcher" | "clock"> | undefined;
  let stops = 0;
  const me: Answer<WhoAmI> = { ok: true, value: { principal: "synthetic-viewer-a" } };
  const client: DashboardClient = {
    whoAmI: async () => (signedIn ? me : { ok: false, kind: "signed-out" }),
    signIn: async () => {
      signedIn = true;
      return me;
    },
    signOut: async () => {
      signedIn = false;
      return { ok: true, value: undefined };
    },
    call: async (method, params) => {
      calls.push({ method, params });
      if (away) return { ok: false, kind: "offline" };
      if (!signedIn) return { ok: false, kind: "signed-out" };
      return { ok: true, value: structuredClone(PACKETS[KIND[method]!]) };
    },
    ...(stream
      ? {
          events: (options: Omit<EventsFollowerOptions, "fetcher" | "clock">) => {
            follower = options;
            return { stop: () => void (stops += 1) };
          },
        }
      : {}),
  };
  const reads = (method: string) => calls.filter((c) => c.method === method);
  return {
    client,
    calls,
    reads,
    stops: () => stops,
    away: (value: boolean) => void (away = value),
    open: () => act(() => follower!.onReread()),
    drop: () => act(() => follower!.onDrop?.()),
    say: (params: DashboardInvalidatedParams) => act(() => follower!.onInvalidated(params)),
  };
}

const tick = (ms: number) =>
  act(async () => {
    await vi.advanceTimersByTimeAsync(ms);
  });
const settle = () => tick(0);
async function signIn() {
  const field = screen.getByLabelText("Credential");
  (field as HTMLInputElement).value = "orr_viewer";
  await act(async () => {
    fireEvent.submit(field.closest("form")!);
  });
  await settle();
}
async function go(to: string) {
  await act(async () => navigate(to));
  await settle();
}

beforeEach(() => {
  vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "Date"] });
  vi.setSystemTime(Date.UTC(2026, 9, 4, 12, 0, 6));
  history.replaceState(null, "", "/dashboard/");
});
afterEach(() => {
  cleanup();
  vi.useRealTimers();
});

describe("following the event stream", () => {
  it("rereads what an invalidation names at once, and refreshes on a timer while the stream is open", async () => {
    const daemon = scripted();
    render(<App client={daemon.client} source={dashboardSource(null)} host="h" />);
    await settle();
    await signIn();
    await daemon.open();
    await settle();
    const after = daemon.reads("dashboard.overview").length;
    // The stream is open: no read for longer than the poll would wait.
    await tick(POLL_MS * 3);
    expect(daemon.reads("dashboard.overview")).toHaveLength(after);
    // An invalidation of something not shown reads nothing; one of the overview reads it now, with `since`.
    await daemon.say({ collection: "agents", reason: "changed" });
    await settle();
    expect(daemon.reads("dashboard.overview")).toHaveLength(after);
    await daemon.say({ collection: "overview", reason: "changed" });
    await settle();
    expect(daemon.reads("dashboard.overview")).toHaveLength(after + 1);
    expect(daemon.reads("dashboard.overview").at(-1)!.params).toEqual({ since: "synthetic-overview-revision-1" });
    // Invalidations are hints: the guarded refresh comes anyway.
    await tick(REFRESH_MS);
    expect(daemon.reads("dashboard.overview")).toHaveLength(after + 2);
    expect(REFRESH_MS).toBeGreaterThan(POLL_MS);
  });

  it("polls again while the stream is down, and stops the follower on sign-out", async () => {
    const daemon = scripted();
    render(<App client={daemon.client} source={dashboardSource(null)} host="h" />);
    await settle();
    await signIn();
    await daemon.open();
    await settle();
    await daemon.drop();
    const before = daemon.reads("dashboard.overview").length;
    await tick(REFRESH_MS);
    expect(daemon.reads("dashboard.overview").length).toBeGreaterThanOrEqual(before + 5);
    await act(async () => screen.getByRole("button", { name: "Sign out" }).click());
    await settle();
    expect(daemon.stops()).toBe(1);
  });

  it("on a run's page, rereads the run only for an invalidation that moves it past what is shown", async () => {
    const daemon = scripted();
    render(<App client={daemon.client} source={dashboardSource(null)} host="h" />);
    await settle();
    await signIn();
    await daemon.open();
    await go("/dashboard/runs/synthetic-run-waiting");
    expect(screen.getByRole("heading", { level: 1 }).textContent).toContain("Synthetic waiting example");
    expect(daemon.reads("dashboard.run").at(-1)!.params).toEqual({ runId: "synthetic-run-waiting" });
    const n = () => daemon.reads("dashboard.run").length;
    const before = n();
    await daemon.say({ collection: "runs", runId: "synthetic-run-running", seq: 99, reason: "changed" });
    await daemon.say({ collection: "attention", runId: "synthetic-run-waiting", seq: 12, reason: "changed" });
    await settle();
    expect(n()).toBe(before);
    await daemon.say({ collection: "runs", runId: "synthetic-run-waiting", seq: 13, reason: "changed" });
    await settle();
    expect(n()).toBe(before + 1);
    expect(daemon.reads("dashboard.run").at(-1)!.params).toEqual({
      runId: "synthetic-run-waiting",
      since: "synthetic-run-revision-1",
    });
  });

  // Without the fix this does not fail an assertion: the page's loop never yields and the test hangs.
  it("on another screen, rereads the overview once for a change to it, and still follows its own rows", async () => {
    const daemon = scripted();
    render(<App client={daemon.client} source={dashboardSource(null)} host="h" />);
    await settle();
    await signIn();
    await daemon.open();
    await go("/dashboard/runs");
    const overviews = daemon.reads("dashboard.overview").length;
    const runs = daemon.reads("dashboard.runs").length;
    await daemon.say({ collection: "overview", reason: "changed" });
    await settle();
    expect(daemon.reads("dashboard.overview")).toHaveLength(overviews + 1);
    expect(daemon.reads("dashboard.runs")).toHaveLength(runs);
    // A run that changed names both, as the daemon sends them: the two lists and the overview.
    await daemon.say({ collection: "runs", runId: "synthetic-run-waiting", seq: 13, reason: "changed" });
    await daemon.say({ collection: "overview", reason: "changed" });
    await settle();
    expect(daemon.reads("dashboard.overview")).toHaveLength(overviews + 2);
    expect(daemon.reads("dashboard.runs")).toHaveLength(runs + 2);
    // Nothing more is read until the timer.
    await tick(REFRESH_MS / 2);
    expect(daemon.reads("dashboard.overview")).toHaveLength(overviews + 2);
    expect(daemon.reads("dashboard.runs")).toHaveLength(runs + 2);
  });

  it("rereads the session first when the stream says the session changed", async () => {
    const daemon = scripted();
    render(<App client={daemon.client} source={dashboardSource(null)} host="h" />);
    await settle();
    await signIn();
    await daemon.open();
    await settle();
    const sessions = daemon.reads("dashboard.session").length;
    const overviews = daemon.reads("dashboard.overview").length;
    await daemon.say({ collection: "session", reason: "grant-changed" });
    await settle();
    expect(daemon.reads("dashboard.session")).toHaveLength(sessions + 1);
    expect(daemon.reads("dashboard.overview")).toHaveLength(overviews + 1);
    const order = daemon.calls.slice(-2).map((c) => c.method);
    expect(order).toEqual(["dashboard.session", "dashboard.overview"]);
  });
});

describe("the row screens in the page", () => {
  it("reaches each screen from the navigation, reading only what it shows", async () => {
    const daemon = scripted({ stream: false });
    render(<App client={daemon.client} source={dashboardSource(null)} host="h" />);
    await settle();
    await signIn();
    await act(async () => screen.getByRole("link", { name: "Runs" }).click());
    await settle();
    expect(screen.getByRole("heading", { level: 1 }).textContent).toBe("Runs");
    // Active first, then recent: each a list the daemon filters.
    expect(daemon.reads("dashboard.runs").map((c) => c.params.status)).toEqual([
      ["running", "waiting", "blocked", "held", "stale"],
      ["succeeded", "failed", "cancelled"],
    ]);
    expect(screen.getByRole("link", { name: "Runs" }).getAttribute("aria-current")).toBe("page");
    expect(document.activeElement?.id).toBe("main");
    await act(async () => screen.getAllByRole("link", { name: /Synthetic running example/ })[0]!.click());
    await settle();
    expect(location.pathname).toBe("/dashboard/runs/synthetic-run-running");
    expect(screen.getByRole("link", { name: "Runs" }).getAttribute("aria-current")).toBe("page");
    await act(async () => screen.getByRole("link", { name: "Attention" }).click());
    await settle();
    expect(screen.getByRole("heading", { level: 1 }).textContent).toBe("Waiting on a person");
    await act(async () => screen.getByRole("link", { name: "Agents" }).click());
    await settle();
    expect(screen.getByRole("heading", { level: 1 }).textContent).toBe("Agents");
    // Read every POLL_MS without a stream; the overview once, for the banner.
    const agents = daemon.reads("dashboard.agents").length;
    const overviews = daemon.reads("dashboard.overview").length;
    await tick(POLL_MS);
    expect(daemon.reads("dashboard.agents")).toHaveLength(agents + 1);
    expect(daemon.reads("dashboard.overview")).toHaveLength(overviews);
    expect(daemon.reads("dashboard.agents").at(-1)!.params).toEqual({ since: "synthetic-agents-revision-1" });
  });

  it("keeps the rows it last heard, never zeros, while the daemon is away", async () => {
    const daemon = scripted({ stream: false });
    render(<App client={daemon.client} source={dashboardSource(null)} host="h" />);
    await settle();
    await signIn();
    await go("/dashboard/attention");
    daemon.away(true);
    await tick(POLL_MS);
    expect(screen.getByRole("banner").textContent).toMatch(/reconnecting.*last heard/);
    expect(screen.getByText("Not current: this is what the daemon last said.")).toBeTruthy();
    expect(document.body.textContent).toContain("2 asks waiting");
    expect(document.body.textContent).not.toContain("0 asks");
  });

  it("plays back the fixtures on every screen", async () => {
    const client = fixtureClient(FIXTURES, ["agents-list-forbidden"]);
    render(<App client={client} source={dashboardSource(FIXTURES)} host="h" />);
    await settle();
    await signIn();
    await go("/dashboard/runs?status=failed");
    expect(screen.getAllByRole("listitem").filter((li) => li.closest("main"))).toHaveLength(1);
    expect(document.querySelector("main")!.textContent).toContain("Synthetic failed example");
    await go("/dashboard/runs/synthetic-run-waiting");
    expect(screen.getByRole("region", { name: "Summary" })).toBeTruthy();
    await go("/dashboard/attention");
    expect(document.querySelector("main")!.textContent).toContain("Answer it in the Orrery app.");
    await go("/dashboard/agents");
    expect(screen.getByRole("region", { name: "Configured agents" }).textContent).toContain("No access");
  });
});

/**
 * A daemon whose grants the test narrows for the same principal (scope `owned`, one workflow):
 * the run then answers `RUN_NOT_FOUND` and attention keeps only the failed run's item. While
 * `hold` is on, every answer waits for `step`, which releases the ones asked so far.
 */
function narrowing() {
  let narrowed = false;
  let holding = false;
  const held: (() => void)[] = [];
  const calls: { method: string; params: Record<string, unknown> }[] = [];
  let follower: Omit<EventsFollowerOptions, "fetcher" | "clock"> | undefined;
  let signedIn = false;
  const me: Answer<WhoAmI> = { ok: true, value: { principal: "synthetic-viewer-a" } };
  const answer = (method: string): Answer<unknown> => {
    const kind = KIND[method]!;
    const packet = structuredClone(PACKETS[kind]) as Record<string, any>;
    if (!narrowed) return { ok: true, value: packet };
    if (kind === "run") return { ok: false, kind: "refused", code: "RUN_NOT_FOUND" };
    packet.revision = `synthetic-${kind}-revision-2`;
    if (kind === "session")
      packet.data.scope = { runs: "owned", workflows: ["synthetic-workflow-a"], workflowsCompleteness: "complete" };
    if (kind === "attention") {
      const page = packet.data.attention.value;
      page.items = page.items.filter((item: { source: string }) => item.source === "failure");
      page.waiting = 0;
    }
    return { ok: true, value: packet };
  };
  const client: DashboardClient = {
    whoAmI: async () => (signedIn ? me : { ok: false, kind: "signed-out" }),
    signIn: async () => {
      signedIn = true;
      return me;
    },
    signOut: async () => {
      signedIn = false;
      return { ok: true, value: undefined };
    },
    call: async (method, params) => {
      calls.push({ method, params });
      // Answered under the grants of the moment it was asked, and delivered when let through.
      const result = answer(method);
      if (holding) await new Promise<void>((done) => held.push(done));
      return result;
    },
    events: (options) => {
      follower = options;
      return { stop: () => undefined };
    },
  };
  return {
    client,
    reads: (method: string) => calls.filter((c) => c.method === method),
    narrow: () => void (narrowed = true),
    hold: (value: boolean) => void (holding = value),
    step: async () => {
      for (const done of held.splice(0)) done();
      await settle();
    },
    open: () => act(() => follower!.onReread()),
    say: (params: DashboardInvalidatedParams) => act(() => follower!.onInvalidated(params)),
  };
}
const main = () => (document.querySelector("main")!.textContent ?? "").replace(/\s/g, " ");
async function back() {
  await act(async () => {
    history.back();
    await vi.waitFor(() => expect(location.pathname).not.toBe("/dashboard/attention"));
  });
  await settle();
}

describe("when the session's grants change", () => {
  it("drops every packet on a same-principal scope reduction, rereads without `since`, and shows nothing old on Back", async () => {
    const daemon = narrowing();
    render(<App client={daemon.client} source={dashboardSource(null)} host="h" />);
    await settle();
    await signIn();
    await daemon.open();
    await settle();
    await go("/dashboard/runs/synthetic-run-waiting");
    expect(screen.getByRole("heading", { level: 1 }).textContent).toContain("Synthetic waiting example");
    await go("/dashboard/attention");
    expect(main()).toContain("2 asks waiting");

    // Every answer now waits until the test lets it through. A read of attention is asked, and
    // answered under the grants of the moment, before they narrow for the same principal.
    daemon.hold(true);
    await daemon.say({ collection: "attention", reason: "changed" });
    await settle();
    const attention = daemon.reads("dashboard.attention").length;
    daemon.narrow();
    const sessions = daemon.reads("dashboard.session").length;
    const overviews = daemon.reads("dashboard.overview").length;
    await daemon.say({ collection: "session", reason: "grant-changed" });
    await settle();
    // Dropped at once: the screen reads again, and shows nothing read under the old grants.
    expect(main()).toContain("Reading what waits.");
    expect(main()).not.toContain("Synthetic waiting example");
    await daemon.step(); // the answer asked before the change: not shown
    expect(main()).toContain("Reading what waits.");
    expect(main()).not.toContain("Synthetic waiting example");
    expect(daemon.reads("dashboard.session")).toHaveLength(sessions + 1);
    await daemon.step(); // the session
    expect(main()).toContain("Reading what waits.");
    while (daemon.reads("dashboard.attention").length === attention) await daemon.step();
    await daemon.step(); // attention
    // Read again without `since`: the overview (the banner's) and the page on show.
    expect(
      daemon
        .reads("dashboard.overview")
        .slice(overviews)
        .map((c) => c.params),
    ).toEqual([{}]);
    expect(
      daemon
        .reads("dashboard.attention")
        .slice(attention)
        .map((c) => c.params),
    ).toEqual([{}]);
    expect(main()).toContain("0 asks waiting");
    expect(main()).toContain("Synthetic failed example");
    expect(main()).not.toContain("Synthetic waiting example");

    // Back to the run's page: it waits for a fresh read, which the narrower grants refuse.
    const runs = daemon.reads("dashboard.run").length;
    await back();
    expect(location.pathname).toBe("/dashboard/runs/synthetic-run-waiting");
    expect(main()).toContain("Reading the run.");
    expect(main()).not.toContain("Synthetic waiting example");
    await daemon.step();
    expect(
      daemon
        .reads("dashboard.run")
        .slice(runs)
        .map((c) => c.params),
    ).toEqual([{ runId: "synthetic-run-waiting" }]);
    expect(main()).toContain("This run is not on this daemon, or this session cannot see it.");
    expect(main()).not.toContain("Synthetic waiting example");
  });

  it("checks the session when the stream opens again, and drops every packet if its grants differ", async () => {
    const daemon = narrowing();
    render(<App client={daemon.client} source={dashboardSource(null)} host="h" />);
    await settle();
    await signIn();
    await daemon.open();
    await settle();
    await go("/dashboard/attention");
    expect(main()).toContain("2 asks waiting");
    // Opened again with the same session: what is shown stays, and is read with `since`.
    const sessions = daemon.reads("dashboard.session").length;
    await daemon.open();
    await settle();
    expect(daemon.reads("dashboard.session")).toHaveLength(sessions + 1);
    expect(daemon.reads("dashboard.attention").at(-1)!.params).toEqual({ since: "synthetic-attention-revision-1" });
    expect(main()).toContain("2 asks waiting");
    // A `session` invalidation missed while the stream was down: the reopen finds the change.
    daemon.narrow();
    daemon.hold(true);
    await daemon.open();
    await settle();
    await daemon.step(); // the session
    expect(main()).toContain("Reading what waits.");
    expect(main()).not.toContain("Synthetic waiting example");
    while (main().includes("Reading what waits.")) await daemon.step();
    expect(daemon.reads("dashboard.attention").at(-1)!.params).toEqual({});
    expect(main()).toContain("0 asks waiting");
  });

  it("keeps no answer for a screen it has left, so Back reads it again", async () => {
    const daemon = narrowing();
    render(<App client={daemon.client} source={dashboardSource(null)} host="h" />);
    await settle();
    await signIn();
    await daemon.open();
    await settle();
    daemon.hold(true);
    await go("/dashboard/runs/synthetic-run-waiting");
    while (daemon.reads("dashboard.run").length === 0) await daemon.step();
    // The run's answer is still on its way when the page moves on.
    await go("/dashboard/attention");
    await daemon.step();
    while (main().includes("Reading what waits.")) await daemon.step();
    expect(main()).toContain("2 asks waiting");
    const runs = daemon.reads("dashboard.run").length;
    await back();
    expect(main()).toContain("Reading the run.");
    while (main().includes("Reading the run.")) await daemon.step();
    expect(
      daemon
        .reads("dashboard.run")
        .slice(runs)
        .map((c) => c.params),
    ).toEqual([{ runId: "synthetic-run-waiting" }]);
    expect(screen.getByRole("heading", { level: 1 }).textContent).toContain("Synthetic waiting example");
  });
});
