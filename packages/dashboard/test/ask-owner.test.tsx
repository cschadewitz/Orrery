// @vitest-environment happy-dom
/**
 * #2018: "Ask the owner" on the sign-in page, against a scripted client on a fake clock. The page
 * shows the daemon's code, asks whether it was approved, and signs in on the approved answer
 * exactly as a credential's; a denied or expired request says so. The page takes no focus on
 * arrival; after a press, focus goes to the control that replaced the one pressed.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, render, screen } from "@testing-library/preact";
import { App } from "../src/App.js";
import type { Answer, Asked, Awaited, DashboardClient, WhoAmI } from "../src/client.js";
import { dashboardSource } from "../src/source.js";
import { PACKETS } from "./fixtures.js";

const CODE = "K7QM-4XRT";

function scripted(
  waits: Answer<Awaited>[],
  asked: Answer<Asked> = ok({ code: CODE, expiresAt: later(5), pollMs: 2000 }),
) {
  let signedIn = false;
  const me: WhoAmI = { principal: "synthetic-viewer-a" };
  const counts = { asks: 0, waits: 0 };
  const client: DashboardClient = {
    whoAmI: async () => (signedIn ? { ok: true, value: me } : { ok: false, kind: "signed-out" }),
    signIn: async () => ({ ok: false, kind: "refused", code: "AUTH_INVALID" }),
    signOut: async () => {
      signedIn = false;
      return { ok: true, value: undefined };
    },
    askOwner: async () => {
      counts.asks++;
      return asked;
    },
    awaitOwner: async () => {
      counts.waits++;
      const next = waits.length > 1 ? waits.shift()! : waits[0]!;
      if (next.ok && next.value.state === "approved") signedIn = true;
      return next;
    },
    call: async (method) => {
      if (!signedIn) return { ok: false, kind: "signed-out" };
      if (method === "dashboard.session") return { ok: true, value: structuredClone(PACKETS.session) };
      return { ok: true, value: structuredClone(PACKETS.overview) };
    },
  };
  return { client, counts };
}

function ok<T>(value: T): Answer<T> {
  return { ok: true, value };
}
function later(minutes: number): string {
  return new Date(Date.now() + minutes * 60_000).toISOString();
}
const waiting = (): Answer<Awaited> => ok({ state: "waiting", expiresAt: later(5) });
const approved: Answer<Awaited> = ok({ state: "approved", who: { principal: "synthetic-viewer-a" } });
const ended: Answer<Awaited> = { ok: false, kind: "signed-out" };

const tick = (ms: number) =>
  act(async () => {
    await vi.advanceTimersByTimeAsync(ms);
  });
const live = () => document.querySelector("[aria-live]")!.textContent;
async function ask() {
  const button = screen.getByRole("button", { name: "Ask the owner" });
  button.focus();
  await act(async () => {
    fireEvent.click(button);
  });
  await tick(0);
}

beforeEach(() => {
  vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "Date"] });
  vi.setSystemTime(Date.UTC(2026, 11, 11, 12, 0, 0));
  history.replaceState(null, "", "/dashboard/");
});
afterEach(() => {
  cleanup();
  vi.useRealTimers();
});

describe("asking the owner", () => {
  it("takes no focus on arrival, shows the code, waits, and signs in on approval", async () => {
    const daemon = scripted([waiting(), waiting(), approved]);
    render(<App client={daemon.client} source={dashboardSource(null)} host="127.0.0.1:6722" />);
    await tick(0);
    expect(screen.getByRole("heading", { level: 1 }).textContent).toBe("Sign in");
    expect(document.activeElement).toBe(document.body);
    await ask();
    expect(screen.getByText(CODE)).toBeTruthy();
    expect(document.body.textContent).toContain(`orrery dashboard approve ${CODE}`);
    expect(live()).toBe("Waiting for the owner to approve code K 7 Q M - 4 X R T.");
    // The button pressed is gone: focus is on Cancel, which replaced it.
    expect(document.activeElement).toBe(screen.getByRole("button", { name: "Cancel" }));
    expect(daemon.counts.waits).toBe(0);
    await tick(2000);
    expect(daemon.counts.waits).toBe(1);
    expect(screen.getByRole("heading", { level: 1 }).textContent).toBe("Sign in");
    await tick(4000);
    expect(daemon.counts.waits).toBe(3);
    expect(screen.getByRole("heading", { level: 1 }).textContent).toBe("Overview");
    expect(live()).toBe("Signed in.");
    await tick(10_000);
    expect(daemon.counts.waits).toBe(3);
  });

  it("says a denied or expired request ended, and returns focus to the credential field", async () => {
    const daemon = scripted([waiting(), ended]);
    render(<App client={daemon.client} source={dashboardSource(null)} host="h" />);
    await tick(0);
    await ask();
    await tick(4000);
    expect(screen.queryByText(CODE)).toBeNull();
    expect(live()).toBe("The request was denied or ran out. Ask again, or sign in with a credential.");
    expect(document.activeElement).toBe(screen.getByLabelText("Credential"));
    expect(screen.getByRole("button", { name: "Ask the owner" })).toBeTruthy();
  });

  it("stops at the request's end even while the daemon does not answer", async () => {
    const daemon = scripted([{ ok: false, kind: "offline" }]);
    render(<App client={daemon.client} source={dashboardSource(null)} host="h" />);
    await tick(0);
    await ask();
    await tick(5 * 60_000);
    expect(live()).toBe("The request was denied or ran out. Ask again, or sign in with a credential.");
    const asked = daemon.counts.waits;
    await tick(60_000);
    expect(daemon.counts.waits).toBe(asked);
  });

  it("cancels: stops asking and puts focus back on Ask the owner", async () => {
    const daemon = scripted([waiting()]);
    render(<App client={daemon.client} source={dashboardSource(null)} host="h" />);
    await tick(0);
    await ask();
    const cancel = screen.getByRole("button", { name: "Cancel" });
    await act(async () => {
      fireEvent.click(cancel);
    });
    await tick(0);
    expect(screen.queryByText(CODE)).toBeNull();
    expect(document.activeElement).toBe(screen.getByRole("button", { name: "Ask the owner" }));
    await tick(10_000);
    expect(daemon.counts.waits).toBe(0);
  });

  it("says when too many are asking", async () => {
    const daemon = scripted([waiting()], { ok: false, kind: "rate-limited", retryAfterMs: 60_000 });
    render(<App client={daemon.client} source={dashboardSource(null)} host="h" />);
    await tick(0);
    await ask();
    expect(live()).toBe("Too many attempts. Wait a minute.");
    expect(screen.queryByText(CODE)).toBeNull();
  });

  it("is not offered where the client cannot ask (fixture playback)", async () => {
    const { client } = scripted([waiting()]);
    const plain: DashboardClient = {
      whoAmI: () => client.whoAmI(),
      signIn: (credential) => client.signIn(credential),
      signOut: () => client.signOut(),
      call: (method, params) => client.call(method, params),
    };
    render(<App client={plain} source={dashboardSource(null)} host="h" />);
    await tick(0);
    expect(screen.queryByRole("button", { name: "Ask the owner" })).toBeNull();
  });
});
