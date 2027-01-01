// @vitest-environment happy-dom
/**
 * Settings › Dashboard (#2018): offered only by a daemon that lists `dashboard.status`; shows
 * where the dashboard is served, the browsers waiting to sign in with code, listener, address and
 * end, and Approve (preset and expiry) or Deny; refreshes on `dashboard.signin.changed` and never
 * on a timer; says a refusal in words. Synthetic codes, addresses and credentials only.
 */
import { afterEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import type {
  DashboardSessionsListResult,
  DashboardSignInApproveParams,
  DashboardSignInApproveResult,
  DashboardSignInPendingResult,
  DashboardStatusResult,
} from "@orrery/protocol";
import type { BridgeResult, OrreryBridge } from "../../src/bridge.js";
import { DashboardSection } from "../src/config/dashboard-section.js";
import { AS_OF, HELLO } from "./fixtures.js";
import { harness, installBridge, type Harness } from "./harness.js";

const ALL = [
  "dashboard.status",
  "dashboard.sessions.list",
  "dashboard.sessions.revoke",
  "dashboard.signin.pending",
  "dashboard.signin.approve",
  "dashboard.signin.deny",
];
const SERVED: DashboardStatusResult = {
  served: true,
  listeners: [{ name: "main", url: "http://127.0.0.1:6722/dashboard/" }],
  role: "standalone",
  sessions: { open: 1, max: 16 },
  members: [],
};
const SESSIONS: DashboardSessionsListResult = {
  sessions: [
    {
      id: "ds_AAAAAAAAAAAAAAAA",
      credentialId: "Q2FzZXlDcmVk",
      principal: "browser-main-abcdefgh",
      listener: "main",
      remote: "192.0.2.20",
      createdAt: "2026-12-11T09:00:00.000Z",
      lastSeenAt: "2026-12-11T09:30:00.000Z",
      idleExpiresAt: "2026-12-11T21:30:00.000Z",
      expiresAt: "2026-12-18T09:00:00.000Z",
      streams: 0,
    },
  ],
};
const later = (ms: number) => new Date(Date.now() + ms).toISOString();
const request = (code: string, over: Partial<DashboardSignInPendingResult["requests"][number]> = {}) => ({
  code,
  listener: "main" as const,
  remote: "192.0.2.10",
  createdAt: later(-30_000),
  expiresAt: later(270_000),
  ...over,
});

type Bridge = NonNullable<OrreryBridge["dashboard"]>;
const ok = <T,>(result: T): Promise<BridgeResult<T>> => Promise.resolve({ ok: true, result } as BridgeResult<T>);
const refused = (code: string, message: string) =>
  Promise.resolve({ ok: false, error: { code, message } } as BridgeResult<never>);

const teardown: (() => void)[] = [];
afterEach(() => {
  cleanup();
  for (const undo of teardown.splice(0)) undo();
  vi.useRealTimers();
});

function show(options: {
  methods?: readonly string[];
  pending?: DashboardSignInPendingResult[];
  status?: DashboardStatusResult;
  approve?: (params: DashboardSignInApproveParams) => Promise<BridgeResult<DashboardSignInApproveResult>>;
  overrides?: Partial<Bridge>;
  capabilities?: readonly string[];
  sessions?: DashboardSessionsListResult;
  authority?: number | null;
}) {
  const fake = installBridge({
    daemonTarget: true,
    connection: {
      ...(options.authority === null ? {} : { authority: options.authority ?? 1 }),
      state: "live",
      since: AS_OF,
      orreryVersion: HELLO.orreryVersion,
      capabilities: [...(options.capabilities ?? HELLO.capabilities)] as typeof HELLO.capabilities,
      methods: [...(HELLO.methods ?? []), ...(options.methods ?? ALL)],
    },
  });
  teardown.push(fake.install());
  const answers = [...(options.pending ?? [{ requests: [] }])];
  const calls = { status: 0, sessions: 0, pending: 0 };
  const sent: { method: string; params: unknown }[] = [];
  const reads: unknown[] = [];
  const bridge: Bridge = {
    status: (params) => {
      calls.status += 1;
      reads.push(params.expected);
      return ok(options.status ?? SERVED);
    },
    sessions: (params) => {
      calls.sessions += 1;
      reads.push(params.expected);
      return ok(options.sessions ?? SESSIONS);
    },
    revokeSession: (params) => {
      sent.push({ method: "revoke", params });
      return ok({ id: params.id, revoked: true });
    },
    pending: (params) => {
      calls.pending += 1;
      reads.push(params.expected);
      return ok(answers.length > 1 ? answers.shift()! : answers[0]!);
    },
    approve: (params) => {
      sent.push({ method: "approve", params });
      return options.approve
        ? options.approve(params)
        : ok({
            approved: true,
            credentialId: "QnJvd3NlckNy",
            principal: "browser-main-zyxwvuts",
            preset: params.preset ?? "dashboard",
            expiresAt: later(7 * 86_400_000),
          });
    },
    deny: (params) => {
      sent.push({ method: "deny", params });
      return ok({ denied: true });
    },
    ...options.overrides,
  };
  (fake.bridge as { dashboard?: Bridge }).dashboard = bridge;
  const h: Harness = harness();
  teardown.push(h.dispose);
  const said: string[] = [];
  teardown.push(h.announcements.subscribe((sentence) => said.push(sentence)));
  const { Providers } = h;
  render(
    <Providers>
      <DashboardSection />
    </Providers>,
  );
  const push = (params: Record<string, unknown> = {}) =>
    act(() =>
      fake.notify({
        kind: "notification",
        method: "dashboard.signin.changed",
        params: { subscriptionId: "sub-1", at: AS_OF, ...params },
      }),
    );
  return { calls, sent, said, push, reads, fake };
}

/** The connection the fake target and grant describe: what every read and act must carry. */
const DRAWN = { epoch: 1, grant: 1, workspaceId: "workspace", instanceId: "daemon" };

const row = (code: string) => screen.getByRole("listitem", { name: `Sign-in request ${code}` });

describe("#2018 Settings › Dashboard", () => {
  it("is absent from a daemon that does not list dashboard.status (the flag off)", () => {
    show({ methods: [] });
    expect(screen.queryByRole("region", { name: "Dashboard" })).toBeNull();
  });

  it("says where it is served, and that nobody waits", async () => {
    const { calls } = show({});
    await waitFor(() => expect(screen.getByText(/No browser is waiting/)).toBeTruthy());
    expect(screen.getByText("http://127.0.0.1:6722/dashboard/")).toBeTruthy();
    expect(screen.getByText(/Open browser sessions \(1 of 16\)/)).toBeTruthy();
    expect(screen.getByText("browser-main-abcdefgh")).toBeTruthy();
    expect(calls).toEqual({ status: 1, sessions: 1, pending: 1 });
  });

  it("says when the dashboard is not served, and shows only what the daemon lists", async () => {
    show({
      methods: ["dashboard.status"],
      status: { ...SERVED, served: false, listeners: [], sessions: { open: 0, max: 16 } },
    });
    await waitFor(() => expect(screen.getByText(/Not served/).textContent).toContain("orrery serve --dashboard"));
    expect(screen.queryByRole("group", { name: "Browsers waiting to sign in" })).toBeNull();
    expect(screen.queryByRole("group", { name: "Open browser sessions" })).toBeNull();
  });

  it("shows one waiting browser with its code, listener, address and end", async () => {
    show({ pending: [{ requests: [request("K7QM-4XRT")] }] });
    const item = await waitFor(() => row("K7QM-4XRT"));
    expect(item.dataset.signinState).toBe("waiting");
    expect(within(item).getByText("K7QM-4XRT")).toBeTruthy();
    expect(within(item).getByText(/From this computer, address 192\.0\.2\.10/)).toBeTruthy();
    expect(within(item).getByText("waiting")).toBeTruthy();
    expect(within(item).getByRole("button", { name: "Approve K7QM-4XRT" }).getAttribute("aria-disabled")).not.toBe(
      "true",
    );
  });

  it("turns a request whose end has passed to ended, and offers no approval", async () => {
    show({
      pending: [{ requests: [request("K7QM-4XRT", { createdAt: later(-400_000), expiresAt: later(-100_000) })] }],
    });
    const item = await waitFor(() => row("K7QM-4XRT"));
    expect(item.dataset.signinState).toBe("ended");
    expect(within(item).getByText("ended")).toBeTruthy();
    const approve = within(item).getByRole("button", { name: "Approve K7QM-4XRT" });
    expect(approve.getAttribute("aria-disabled")).toBe("true");
    expect(within(item).queryByRole("group", { name: "Access" })).toBeNull();
  });

  it("approves with the preset and end chosen, says so, and reads again", async () => {
    const { sent, said, calls } = show({ pending: [{ requests: [request("K7QM-4XRT")] }, { requests: [] }] });
    const item = await waitFor(() => row("K7QM-4XRT"));
    fireEvent.click(within(item).getByRole("radio", { name: /Viewer/ }));
    fireEvent.change(within(item).getByRole("combobox"), { target: { value: "1d" } });
    const before = Date.now();
    fireEvent.click(within(item).getByRole("button", { name: "Approve K7QM-4XRT" }));
    await waitFor(() => expect(screen.getByText(/Approved K7QM-4XRT\. The browser signs in as/)).toBeTruthy());
    const params = sent[0]!.params as DashboardSignInApproveParams;
    expect(sent[0]!.method).toBe("approve");
    expect(params).toMatchObject({ code: "K7QM-4XRT", preset: "viewer", expected: DRAWN });
    expect(Date.parse(params.expiresAt!) - before).toBeGreaterThanOrEqual(86_400_000 - 1_000);
    expect(Date.parse(params.expiresAt!) - before).toBeLessThanOrEqual(86_400_000 + 5_000);
    expect(said).toContain("Approved K7QM-4XRT. The browser is signing in.");
    // The answered row goes with the read again; the report stays, and nothing carried a token.
    await waitFor(() => expect(screen.queryByRole("listitem", { name: "Sign-in request K7QM-4XRT" })).toBeNull());
    expect(calls.pending).toBe(2);
    expect(screen.getByText(/Approved K7QM-4XRT\. The browser signs in as/)).toBeTruthy();
    expect(document.body.textContent).not.toMatch(/orca1\./);
  });

  it("says plainly when the app's credential may not approve, and keeps the row", async () => {
    const { said } = show({
      pending: [{ requests: [request("K7QM-4XRT")] }],
      approve: () => refused("AUTH_FORBIDDEN", "forbidden"),
    });
    const item = await waitFor(() => row("K7QM-4XRT"));
    fireEvent.click(within(item).getByRole("button", { name: "Approve K7QM-4XRT" }));
    await waitFor(() => expect(within(row("K7QM-4XRT")).getByText(/may not approve a sign-in/)).toBeTruthy());
    expect(within(row("K7QM-4XRT")).getByText(/permissions\.grant/).dataset.dashboardReport).toBe("failed");
    expect(said.some((sentence) => sentence.includes("may not approve"))).toBe(true);
  });

  it("says when the code no longer waits", async () => {
    show({
      pending: [{ requests: [request("K7QM-4XRT")] }],
      approve: () => ok({ approved: false }),
    });
    fireEvent.click(await waitFor(() => within(row("K7QM-4XRT")).getByRole("button", { name: "Approve K7QM-4XRT" })));
    await waitFor(() => expect(screen.getByText(/No browser waits with K7QM-4XRT any more/)).toBeTruthy());
  });

  it("denies, moves focus to the next request, and says so", async () => {
    const { sent, said } = show({
      pending: [{ requests: [request("K7QM-4XRT"), request("ABCD-EFGH")] }, { requests: [request("ABCD-EFGH")] }],
    });
    const deny = await waitFor(() => within(row("K7QM-4XRT")).getByRole("button", { name: "Deny K7QM-4XRT" }));
    deny.focus();
    fireEvent.click(deny);
    await waitFor(() => expect(screen.queryByRole("listitem", { name: "Sign-in request K7QM-4XRT" })).toBeNull());
    expect(sent).toEqual([{ method: "deny", params: { code: "K7QM-4XRT", expected: DRAWN } }]);
    expect(said).toContain("Denied K7QM-4XRT. That browser is not signed in.");
    expect(screen.getByText("Denied K7QM-4XRT.")).toBeTruthy();
    expect(row("ABCD-EFGH").contains(document.activeElement)).toBe(true);
  });

  it("reads again on dashboard.signin.changed and on Refresh, and never on its own", async () => {
    vi.useFakeTimers({ toFake: ["setInterval", "setTimeout"] });
    const { calls, push } = show({ pending: [{ requests: [] }, { requests: [request("K7QM-4XRT")] }] });
    await vi.waitFor(() => expect(calls.pending).toBe(1));
    await act(async () => {
      vi.advanceTimersByTime(10 * 60_000);
    });
    expect(calls).toEqual({ status: 1, sessions: 1, pending: 1 });
    push();
    await vi.waitFor(() => expect(calls.pending).toBe(2));
    vi.useRealTimers();
    await waitFor(() => expect(row("K7QM-4XRT")).toBeTruthy());
    expect(calls.status).toBe(2);
    fireEvent.click(screen.getByRole("button", { name: "Refresh" }));
    await waitFor(() => expect(calls.pending).toBe(3));
  });

  const SIGN_OUT = { name: "Sign out browser-main-abcdefgh" };
  const CONFIRM = { name: "Confirm sign out of browser-main-abcdefgh" };

  it("asks on the row before it signs a browser out, with Keep focused, and says what it does (#2017)", async () => {
    const { sent, said } = show({});
    fireEvent.click(await waitFor(() => screen.getByRole("button", SIGN_OUT)));
    expect(sent).toEqual([]);
    const ask = screen.getByRole("group", { name: "Sign out browser-main-abcdefgh?" });
    const [keep, confirm] = within(ask).getAllByRole("button");
    expect(keep!.textContent).toBe("Keep");
    expect(document.activeElement).toBe(keep);
    expect(confirm!.textContent).toBe("✕ Confirm sign out");
    expect(document.getElementById(confirm!.getAttribute("aria-describedby")!)?.textContent).toBe(
      "This signs that browser out. Its credential is not revoked, so it can sign in again with it.",
    );
    fireEvent.click(confirm!);
    await waitFor(() =>
      expect(sent).toEqual([{ method: "revoke", params: { id: "ds_AAAAAAAAAAAAAAAA", expected: DRAWN } }]),
    );
    await waitFor(() => expect(said).toContain("The browser session was ended."));
  });

  it("signs nobody out on Keep, or when focus leaves the row", async () => {
    const { sent } = show({});
    fireEvent.click(await waitFor(() => screen.getByRole("button", SIGN_OUT)));
    fireEvent.click(screen.getByRole("button", { name: "Keep" }));
    expect(screen.queryByRole("button", CONFIRM)).toBeNull();
    expect(document.activeElement).toBe(screen.getByRole("button", SIGN_OUT));
    fireEvent.click(screen.getByRole("button", SIGN_OUT));
    act(() => screen.getByRole("button", { name: "Refresh" }).focus());
    expect(screen.queryByRole("button", CONFIRM)).toBeNull();
    expect(document.activeElement).toBe(screen.getByRole("button", { name: "Refresh" }));
    expect(sent).toEqual([]);
  });

  it("keeps what a sign-out came to, and the focus, once the session has left the list", async () => {
    const answers = [SESSIONS, { sessions: [] }];
    show({ overrides: { sessions: () => ok(answers.length > 1 ? answers.shift()! : answers[0]!) } });
    fireEvent.click(await waitFor(() => screen.getByRole("button", SIGN_OUT)));
    fireEvent.click(screen.getByRole("button", CONFIRM));
    await waitFor(() => expect(screen.getByText("No browser is signed in.")).toBeTruthy());
    const group = screen.getByRole("group", { name: "Open browser sessions" });
    expect(within(group).getByText("Signed out.")).toBeTruthy();
    expect(document.activeElement).toBe(group);
  });

  it("copies an address, and says so only when the clipboard took it (#2017)", async () => {
    const written: string[] = [];
    let refuse = false;
    vi.stubGlobal("navigator", {
      clipboard: {
        writeText: (text: string) =>
          refuse ? Promise.reject(new Error("no")) : Promise.resolve(void written.push(text)),
      },
    });
    teardown.push(() => vi.unstubAllGlobals());
    const { said } = show({});
    const copy = await waitFor(() => screen.getByRole("button", { name: /^Copy the address on / }));
    fireEvent.click(copy);
    await waitFor(() => expect(copy.textContent).toBe("Copied"));
    expect(written).toEqual(["http://127.0.0.1:6722/dashboard/"]);
    expect(said.some((sentence) => sentence.startsWith("Copied the address on "))).toBe(true);
    refuse = true;
    fireEvent.click(copy);
    await waitFor(() => expect(said).toContain("The address was not copied."));
    expect(copy.textContent).toBe("Copy address");
  });

  it("says Copied of the address it copied, not of one a refresh put in its place (#2017)", async () => {
    let finish: (() => void) | undefined;
    let held = false;
    vi.stubGlobal("navigator", {
      clipboard: {
        writeText: () => (held ? new Promise<void>((resolve) => (finish = resolve)) : Promise.resolve()),
      },
    });
    teardown.push(() => vi.unstubAllGlobals());
    let port = 6722;
    const at = () => `http://127.0.0.1:${port}/dashboard/`;
    const { said } = show({
      overrides: {
        status: () => ok({ ...SERVED, listeners: [{ ...SERVED.listeners[0]!, url: at() }] }),
      },
    });
    const copy = await waitFor(() => screen.getByRole("button", { name: /^Copy the address on / }));
    const refreshTo = async (next: number) => {
      port = next;
      fireEvent.click(screen.getByRole("button", { name: "Refresh" }));
      await waitFor(() => expect(screen.getByText(at())).toBeTruthy());
    };
    fireEvent.click(copy);
    await waitFor(() => expect(copy.textContent).toBe("Copied"));
    await refreshTo(6723);
    expect(copy.isConnected).toBe(true);
    expect(copy.textContent).toBe("Copy address");

    // A copy the clipboard takes only after the address changed is not said of the new one either.
    held = true;
    fireEvent.click(copy);
    await refreshTo(6724);
    const before = said.length;
    await act(async () => finish!());
    await waitFor(() => expect(said.length).toBeGreaterThan(before));
    expect(copy.textContent).toBe("Copy address");
  });

  it("shows a read the daemon refused, in words", async () => {
    show({ overrides: { pending: () => refused("AUTH_FORBIDDEN", "forbidden") } });
    await waitFor(() =>
      expect(screen.getByText(/may not read the dashboard's state: that needs config\.read/)).toBeTruthy(),
    );
  });

  it("says why nothing can be answered on a daemon that does not write", async () => {
    show({
      capabilities: HELLO.capabilities.filter((capability) => capability !== "runs.control"),
      pending: [{ requests: [request("K7QM-4XRT", { remote: undefined, listener: "lan" })] }],
    });
    const item = await waitFor(() => row("K7QM-4XRT"));
    expect(within(item).getByText(/From the local network, no client address/)).toBeTruthy();
    for (const name of ["Approve K7QM-4XRT", "Deny K7QM-4XRT"])
      expect(within(item).getByRole("button", { name }).getAttribute("aria-disabled")).toBe("true");
    expect(screen.getByRole("button", { name: "Sign out browser-main-abcdefgh" }).getAttribute("aria-disabled")).toBe(
      "true",
    );
  });

  it("shows the local network listener's certificate, and says when no browser is signed in", async () => {
    show({
      status: {
        ...SERVED,
        listeners: [
          ...SERVED.listeners,
          {
            name: "lan",
            url: "https://192.0.2.5:6723/dashboard/",
            fingerprint: Array.from({ length: 32 }, () => "AB").join(":"),
          },
        ],
        sessions: { open: 0, max: 16 },
      },
      sessions: { sessions: [{ ...SESSIONS.sessions[0]!, remote: undefined }] },
      methods: ALL.filter((method) => method !== "dashboard.signin.approve" && method !== "dashboard.signin.deny"),
      pending: [{ requests: [request("K7QM-4XRT")] }],
    });
    await waitFor(() => expect(screen.getByText(/^certificate AB:AB/)).toBeTruthy());
    expect(screen.getByText("credential Q2FzZXlDcmVk")).toBeTruthy();
    // Listed without approve and deny: the row shows the request and offers nothing.
    expect(within(row("K7QM-4XRT")).queryByRole("button")).toBeNull();
  });

  it("says when nobody is signed in", async () => {
    show({ sessions: { sessions: [] } });
    await waitFor(() => expect(screen.getByText("No browser is signed in.")).toBeTruthy());
  });

  it("sends one answer for one row however often it is pressed, and says when a deny or sign-out found nothing", async () => {
    let release: (() => void) | undefined;
    const { sent } = show({
      pending: [{ requests: [request("K7QM-4XRT")] }],
      overrides: {
        deny: (params) => {
          sent.push({ method: "deny", params });
          return new Promise((resolve) => {
            release = () => resolve({ ok: true, result: { denied: false } });
          });
        },
        revokeSession: () => ok({ id: "ds_AAAAAAAAAAAAAAAA", revoked: false }),
      },
    });
    const deny = await waitFor(() => within(row("K7QM-4XRT")).getByRole("button", { name: "Deny K7QM-4XRT" }));
    fireEvent.click(deny);
    fireEvent.click(deny);
    expect(sent).toHaveLength(1);
    await act(async () => release?.());
    await waitFor(() => expect(screen.getByText("No browser waits with K7QM-4XRT any more.")).toBeTruthy());
    fireEvent.click(screen.getByRole("button", SIGN_OUT));
    fireEvent.click(screen.getByRole("button", CONFIRM));
    await waitFor(() => expect(screen.getByText("That session had already ended.")).toBeTruthy());
  });

  it("puts focus on the list when the last waiting browser is answered", async () => {
    show({ pending: [{ requests: [request("K7QM-4XRT")] }, { requests: [] }] });
    const deny = await waitFor(() => within(row("K7QM-4XRT")).getByRole("button", { name: "Deny K7QM-4XRT" }));
    deny.focus();
    fireEvent.click(deny);
    await waitFor(() => expect(screen.getByText(/No browser is waiting/)).toBeTruthy());
    expect(document.activeElement).toBe(screen.getByRole("group", { name: "Browsers waiting to sign in" }));
  });

  it("names the connection it was drawn for on every read, and reads again under a new grant", async () => {
    const { reads, calls, fake } = show({});
    await waitFor(() => expect(calls).toEqual({ status: 1, sessions: 1, pending: 1 }));
    expect(reads).toEqual([DRAWN, DRAWN, DRAWN]);
    act(() => fake.connect({ ...fake.connection, authority: 2 }));
    await waitFor(() => expect(calls.status).toBe(2));
    await waitFor(() => expect(reads.slice(3)).toEqual([2, 2, 2].map((grant) => ({ ...DRAWN, grant }))));
  });

  it("says plainly when the main process refused an act drawn for another daemon or grant", async () => {
    const { said } = show({
      pending: [{ requests: [request("K7QM-4XRT")] }],
      approve: () =>
        refused("CONNECTION_STALE", "This daemon or your access changed since this was shown. Refresh and try again."),
    });
    fireEvent.click(await waitFor(() => within(row("K7QM-4XRT")).getByRole("button", { name: "Approve K7QM-4XRT" })));
    await waitFor(() =>
      expect(within(row("K7QM-4XRT")).getByText(/your access changed since this was shown/)).toBeTruthy(),
    );
    expect(document.body.textContent).not.toMatch(/CONNECTION_STALE/);
    expect(said.some((sentence) => sentence.startsWith("This daemon or your access changed"))).toBe(true);
  });

  it("reads and sends nothing while the app has no grant on this daemon", async () => {
    const { calls } = show({ authority: null, pending: [{ requests: [request("K7QM-4XRT")] }] });
    await waitFor(() => expect(screen.getAllByText(/no current access to this daemon/).length).toBeGreaterThan(0));
    expect(calls).toEqual({ status: 0, sessions: 0, pending: 0 });
  });
});
