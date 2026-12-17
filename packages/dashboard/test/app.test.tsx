// @vitest-environment happy-dom
/**
 * #2009: the page end to end against a scripted client, on a fake clock. Sign in, see the
 * overview, see a status change within two seconds without a reload, keep what was last heard
 * (never zeros) while the daemon is away, say when it restarted, drop a packet for another
 * daemon or one the reader refuses, and after sign-out show no data, back navigation included.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/preact";
import { App } from "../src/App.js";
import type { Answer, DashboardClient, WhoAmI } from "../src/client.js";
import { POLL_MS } from "../src/controller.js";
import { fixtureClient } from "../src/fixture-client.js";
import { dashboardSource } from "../src/source.js";
import { casePacket, FIXTURES, PACKETS } from "./fixtures.js";

type OverviewReply = Answer<unknown> | (() => Answer<unknown>);

/** A daemon whose overview answers are queued by the test; the last one repeats. */
function scripted() {
  let signedIn = false;
  const overviews: OverviewReply[] = [{ ok: true, value: structuredClone(PACKETS.overview) }];
  const calls: { method: string; params: Record<string, unknown> }[] = [];
  /** The daemon's answers to the next sign-outs; after them it confirms. */
  const signOuts: Answer<void>[] = [];
  const me: Answer<WhoAmI> = { ok: true, value: { principal: "synthetic-viewer-a" } };
  const client: DashboardClient = {
    whoAmI: async () => (signedIn ? me : { ok: false, kind: "signed-out" }),
    signIn: async (credential) => {
      if (credential !== "orr_viewer") return { ok: false, kind: "refused", code: "AUTH_INVALID" };
      signedIn = true;
      return me;
    },
    signOut: async () => {
      const next = signOuts.shift() ?? { ok: true, value: undefined };
      if (next.ok) signedIn = false;
      return next;
    },
    call: async (method, params) => {
      calls.push({ method, params });
      if (!signedIn) return { ok: false, kind: "signed-out" };
      if (method === "dashboard.session") return { ok: true, value: structuredClone(PACKETS.session) };
      const next = overviews.length > 1 ? overviews.shift()! : overviews[0]!;
      return typeof next === "function" ? next() : next;
    },
  };
  return {
    client,
    calls,
    answer: (...replies: OverviewReply[]) => overviews.splice(0, overviews.length, ...replies),
    endSessions: () => {
      signedIn = false;
    },
    failSignOut: (...answers: Answer<void>[]) => signOuts.push(...answers),
  };
}

const withCounts = (counts: Partial<Record<string, number>>, revision: string) => {
  const packet = structuredClone(PACKETS.overview) as {
    revision: string;
    data: { runs: { value: { counts: Record<string, number>; total: number } } };
  };
  Object.assign(packet.data.runs.value.counts, counts);
  packet.data.runs.value.total = Object.values(packet.data.runs.value.counts).reduce((a, b) => a + b, 0);
  packet.revision = revision;
  return { ok: true as const, value: packet };
};

const tick = (ms: number) =>
  act(async () => {
    await vi.advanceTimersByTimeAsync(ms);
  });
const settle = () => tick(0);
const runs = () => within(screen.getByRole("region", { name: "Runs" }));

async function signIn(credential = "orr_viewer") {
  const field = screen.getByLabelText("Credential");
  (field as HTMLInputElement).value = credential;
  await act(async () => {
    fireEvent.submit(field.closest("form")!);
  });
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

describe("the dashboard page", () => {
  it("signs in and shows the overview; a refused credential stays on sign-in and says so", async () => {
    const daemon = scripted();
    render(<App client={daemon.client} source={dashboardSource(null)} host="127.0.0.1:6722" />);
    await settle();
    await signIn("orr_wrong");
    expect(screen.getByLabelText("Credential").getAttribute("aria-invalid")).toBe("true");
    expect(document.querySelector("[aria-live]")!.textContent).toBe("Sign-in refused. Check the credential.");
    await signIn();
    expect(screen.getByRole("heading", { level: 1 }).textContent).toBe("Overview");
    expect(runs().getByRole("link", { name: "failed 4" })).toBeTruthy();
    expect(screen.getByRole("banner").textContent).toContain("Synthetic build daemon");
    expect(screen.getByRole("region", { name: "This session" }).textContent).toContain("synthetic-viewer-a");
  });

  it("shows a status change within two seconds without a reload, reading with `since`", async () => {
    const daemon = scripted();
    render(<App client={daemon.client} source={dashboardSource(null)} host="h" />);
    await settle();
    await signIn();
    daemon.answer(withCounts({ running: 2, failed: 5 }, "r2"));
    await tick(POLL_MS);
    expect(POLL_MS).toBeLessThan(2000);
    expect(runs().getByRole("link", { name: "failed 5" })).toBeTruthy();
    expect(runs().getByRole("link", { name: "running 2" })).toBeTruthy();
    const overviews = daemon.calls.filter((c) => c.method === "dashboard.overview");
    expect(overviews[0]!.params).toEqual({});
    expect(overviews[1]!.params).toEqual({ since: "synthetic-overview-revision-1" });
  });

  it("keeps what it last heard, never zeros, while the daemon is away; then says it restarted", async () => {
    const daemon = scripted();
    render(<App client={daemon.client} source={dashboardSource(null)} host="h" />);
    await settle();
    await signIn();
    daemon.answer({ ok: false, kind: "offline" });
    await tick(POLL_MS);
    const banner = screen.getByRole("banner").textContent;
    expect(banner).toMatch(/reconnecting.*last heard/);
    expect(document.querySelector("[aria-live]")!.textContent).toBe("Reconnecting.");
    expect(runs().getByRole("link", { name: "failed 4" })).toBeTruthy();
    expect(screen.getByText("Not current: this is what the daemon last said.")).toBeTruthy();
    await tick(40_000);
    expect(screen.getByRole("banner").textContent).toMatch(/disconnected.*last heard/);
    expect(runs().getByRole("link", { name: "failed 4" })).toBeTruthy();
    daemon.endSessions();
    await tick(10_000);
    expect(screen.getByRole("heading", { level: 1 }).textContent).toBe("Sign in");
    expect(document.body.textContent).toContain("The daemon restarted. Sign in again.");
    expect(document.body.textContent).not.toContain("Synthetic build daemon");
  });

  it("a session that ends while the daemon answers says so, not that it restarted", async () => {
    const daemon = scripted();
    render(<App client={daemon.client} source={dashboardSource(null)} host="h" />);
    await settle();
    await signIn();
    daemon.endSessions();
    await tick(POLL_MS);
    expect(document.body.textContent).toContain("Your session ended. Sign in again.");
  });

  it("drops a packet for another daemon boot, and one the reader refuses", async () => {
    const daemon = scripted();
    render(<App client={daemon.client} source={dashboardSource(null)} host="h" />);
    await settle();
    await signIn();
    daemon.answer({ ok: true, value: casePacket("wrong-daemon") });
    await tick(POLL_MS);
    expect(screen.queryByRole("region", { name: "Runs" })).toBeNull();
    expect(document.body.textContent).toContain("(identity)");
    daemon.answer({ ok: true, value: casePacket("total-disagrees") });
    await tick(POLL_MS);
    expect(document.body.textContent).toContain("(invalid)");
    expect(screen.queryByRole("region", { name: "Runs" })).toBeNull();
  });

  it("an unchanged answer keeps what is shown", async () => {
    const daemon = scripted();
    render(<App client={daemon.client} source={dashboardSource(null)} host="h" />);
    await settle();
    await signIn();
    daemon.answer({ ok: true, value: casePacket("overview-unchanged") });
    await tick(POLL_MS * 3);
    expect(runs().getByRole("link", { name: "failed 4" })).toBeTruthy();
  });

  it("signs out to the sign-in screen, and a back navigation shows no data", async () => {
    const daemon = scripted();
    render(<App client={daemon.client} source={dashboardSource(null)} host="h" />);
    await settle();
    await signIn();
    await act(async () => {
      screen.getByRole("link", { name: "failed 4" }).click();
    });
    expect(location.pathname + location.search).toBe("/dashboard/runs?status=failed");
    expect(screen.getByRole("heading", { level: 1 }).textContent).toBe("Runs · failed");
    await act(async () => {
      screen.getByRole("button", { name: "Sign out" }).click();
    });
    await settle();
    expect(screen.getByRole("heading", { level: 1 }).textContent).toBe("Sign in");
    expect(document.body.textContent).toContain("You signed out.");
    expect(location.pathname).toBe("/dashboard/");
    await act(async () => {
      history.back();
      await vi.advanceTimersByTimeAsync(0);
      dispatchEvent(new PopStateEvent("popstate"));
    });
    await tick(POLL_MS * 2);
    expect(screen.getByRole("heading", { level: 1 }).textContent).toBe("Sign in");
    expect(document.body.textContent).not.toMatch(/Synthetic build daemon|failed 4|synthetic-viewer-a/);
  });

  it("claims sign-out only once the daemon confirms it; a refused or unanswered one offers a retry", async () => {
    const daemon = scripted();
    render(<App client={daemon.client} source={dashboardSource(null)} host="h" />);
    await settle();
    await signIn();
    daemon.failSignOut({ ok: false, kind: "refused", code: "AUTH_FORBIDDEN" }, { ok: false, kind: "offline" });
    for (const _ of [1, 2]) {
      await act(async () => {
        (
          screen.queryByRole("button", { name: "Sign out" }) ??
          screen.getByRole("button", { name: "Try signing out again" })
        ).click();
      });
      await settle();
      // The protected view is gone, but the page does not say the session ended.
      expect(screen.getByRole("heading", { level: 1 }).textContent).toBe("Sign in");
      expect(document.body.textContent).not.toMatch(/Synthetic build daemon|failed 4|synthetic-viewer-a/);
      expect(document.body.textContent).not.toContain("You signed out.");
      expect(document.body.textContent).toContain("Sign-out not confirmed");
      expect(document.querySelector("[aria-live]")!.textContent).toContain("Sign-out not confirmed");
    }
    // The session is still live on the daemon, and the retry ends it.
    expect(await daemon.client.whoAmI()).toEqual({ ok: true, value: { principal: "synthetic-viewer-a" } });
    await act(async () => {
      screen.getByRole("button", { name: "Try signing out again" }).click();
    });
    await settle();
    expect(document.body.textContent).toContain("You signed out.");
    expect(screen.queryByRole("button", { name: "Try signing out again" })).toBeNull();
    expect(await daemon.client.whoAmI()).toEqual({ ok: false, kind: "signed-out" });
  });

  it("plays back the fixtures, with a case chosen by name", async () => {
    const client = fixtureClient(FIXTURES, ["agents-forbidden"]);
    render(<App client={client} source={dashboardSource(FIXTURES)} host="h" />);
    await settle();
    await signIn("anything");
    expect(screen.getByRole("region", { name: "Agents" }).textContent).toContain("No access");
    expect(screen.getByRole("region", { name: "Agents" }).textContent).toContain("agents.read");
  });
});
