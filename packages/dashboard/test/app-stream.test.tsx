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
