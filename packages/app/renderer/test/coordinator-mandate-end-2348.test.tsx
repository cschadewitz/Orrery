// @vitest-environment happy-dom
/**
 * Ending a mandate from the coordinator thread view (#2348, `coordinator.mandates.revoke`, protocol
 * 2.88): each mandate that still covers calls is a row with the coordinator's words and what is left;
 * it is ended only after the row asks, only where the daemon lists the method, and the answer is said.
 * Mounted through the chrome, like `coordinator-watch-panel-1895.test.tsx`.
 */
import { afterEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, screen, waitFor, within } from "@testing-library/react";
import {
  COORDINATOR_MANDATES_REVOKE_METHOD,
  COORDINATOR_SEND_METHOD,
  COORDINATOR_THREADS_GET_METHOD,
  COORDINATOR_THREADS_LIST_METHOD,
  type CoordinatorMandateView,
  type CoordinatorThreadView,
} from "@orrery/protocol";
import { coordinatorUrl } from "../src/route-table.js";
import { HELLO } from "./fixtures.js";
import { authoritativeDaemonTarget, type FakeBridge } from "./fake-bridge.js";
import { harness, installBridge, renderChrome, stubMatchMedia } from "./harness.js";

const NOW = new Date().toISOString();
const TOMORROW = new Date(Date.now() + 86_000_000).toISOString();
const THREAD = "thr_01M4MA2C7QZ8Y5D3N0K6WXR4TB";
const READS = [COORDINATOR_THREADS_LIST_METHOD, COORDINATOR_THREADS_GET_METHOD, COORDINATOR_SEND_METHOD];
const METHODS = [...READS, COORDINATOR_MANDATES_REVOKE_METHOD];

const MANDATE: CoordinatorMandateView = {
  id: "mnd_01M4MA2C7QZ8Y5D3N0K6WXR4AA",
  actionId: "act_1",
  approver: "casey",
  summary: "Restart the <b>nightlies</b>",
  scope: { tools: ["cancel_run"], runs: ["run_1"] } as CoordinatorMandateView["scope"],
  startedRuns: [],
  maxActions: 5,
  used: 3,
  remaining: 2,
  grantedAt: NOW,
  expiresAt: TOMORROW,
  state: "active",
  actions: [],
};
/** Overlaps `MANDATE`: the same tool on the same run, so it still covers those calls once that one ends. */
const OTHER = { ...MANDATE, id: "mnd_01M4MA2C7QZ8Y5D3N0K6WXR4BB", summary: "Message the reviewers" };

const VIEW: CoordinatorThreadView = {
  id: THREAD,
  owner: "casey",
  title: "Nightly builds",
  status: "open",
  openedAt: NOW,
  updatedAt: NOW,
  messageCount: 1,
  pendingActions: 0,
  lastSeq: 9,
  mandates: [MANDATE, OTHER],
  messages: [{ seq: 1, at: NOW, role: "user", text: "Look after the nightlies" }],
  turns: [],
  toolCalls: [],
  actions: [],
};

const teardown: (() => void)[] = [];
let fake: FakeBridge;
let shown: CoordinatorThreadView;

function mount(methods: readonly string[] = METHODS, view: CoordinatorThreadView = VIEW): void {
  shown = view;
  stubMatchMedia(1440);
  fake = installBridge({
    connection: {
      state: "live",
      since: NOW,
      orreryVersion: HELLO.orreryVersion,
      capabilities: HELLO.capabilities,
      methods: [...(HELLO.methods ?? []), ...methods],
    },
  });
  teardown.push(fake.install());
  fake.bridge.daemonConnection = authoritativeDaemonTarget();
  fake.script({
    "coordinator.threads.list": () => ({ ok: true, result: { threads: [shown], total: 1, asOf: NOW } }),
    "coordinator.threads.get": () => ({
      ok: true,
      result: { thread: shown, nextCursor: "9", complete: true, asOf: NOW },
    }),
  });
  const h = harness();
  teardown.push(h.dispose);
  renderChrome(h);
  act(() => fake.link(coordinatorUrl(THREAD)));
}

const panel = (): Promise<HTMLElement> => screen.findByRole("region", { name: "Coordinator" });
const mandates = async (): Promise<HTMLElement> => within(await panel()).findByRole("region", { name: "Mandates" });
const rowOf = (region: HTMLElement, id: string) => region.querySelector<HTMLElement>(`[data-mandate-id="${id}"]`)!;
const answered = (revoked: boolean) => ({
  ok: true as const,
  result: { mandate: { ...MANDATE, threadId: THREAD, state: "revoked" as const, remaining: 0 }, revoked, asOf: NOW },
});

afterEach(() => {
  cleanup();
  while (teardown.length) teardown.pop()?.();
  window.localStorage.clear();
  vi.restoreAllMocks();
});

describe("a thread's mandates (#2348)", () => {
  it("draws each with the coordinator's words, inert, and what is left, never its id", async () => {
    mount();
    const region = await mandates();
    expect(within(region).getByText(/2\smandates: what they cover runs without a card/)).toBeTruthy();
    const row = rowOf(region, MANDATE.id);
    expect(within(row).getByText("The coordinator's words: Restart the <b>nightlies</b>")).toBeTruthy();
    expect(row.textContent).toContain("2 of 5 actions left, expires ");
    expect(region.textContent).not.toContain("mnd_");
  });

  it("ends only the one asked about, and only after the row asks", async () => {
    mount();
    const revoke = vi.fn(() => {
      shown = { ...VIEW, mandates: [OTHER] };
      return answered(true);
    });
    fake.script({ "coordinator.mandates.revoke": revoke });
    const region = await mandates();
    const row = rowOf(region, MANDATE.id);
    fireEvent.click(within(row).getByRole("button", { name: "End" }));
    const keep = within(row).getByRole("button", { name: "Keep" });
    await waitFor(() => expect(document.activeElement).toBe(keep));
    // Mandates may overlap, so neither text promises a card for what this one covered.
    expect(
      within(row).getByText(
        "Ends only this mandate. Another mandate can still cover the same actions without a card. An action this one already approved is not undone.",
      ),
    ).toBeTruthy();
    // Keep and Esc withdraw the question and hand focus back; nothing was sent.
    fireEvent.click(keep);
    await waitFor(() => expect(document.activeElement).toBe(within(row).getByRole("button", { name: "End" })));
    fireEvent.click(within(row).getByRole("button", { name: "End" }));
    await waitFor(() => expect(document.activeElement).toBe(within(row).getByRole("button", { name: "Keep" })));
    fireEvent.keyDown(document.activeElement ?? window, { key: "Escape", code: "Escape" });
    await waitFor(() => expect(within(row).queryByRole("button", { name: "Keep" })).toBeNull());
    expect(revoke).not.toHaveBeenCalled();

    fireEvent.click(within(row).getByRole("button", { name: "End" }));
    fireEvent.click(within(row).getByRole("button", { name: /End mandate/ }));
    await waitFor(() => expect(revoke).toHaveBeenCalledWith({ threadId: THREAD, mandateId: MANDATE.id }));
    expect(
      await within(await panel()).findByText(
        "Mandate ended. It approves nothing more; another mandate can still cover the same actions.",
      ),
    ).toBeTruthy();
    await waitFor(() => expect(rowOf(region, MANDATE.id)).toBeNull());
    // The overlapping one stands, still said to run without a card.
    expect(rowOf(region, OTHER.id).textContent).toContain("2 of 5 actions left");
    expect(within(region).getByText(/1\smandate: what it covers runs without a card/)).toBeTruthy();
  });

  it("leaves focus in the conversation when the last one ends", async () => {
    mount(METHODS, { ...VIEW, mandates: [MANDATE] });
    fake.script({
      "coordinator.mandates.revoke": () => {
        const { mandates: _m, ...none } = VIEW;
        shown = none;
        return answered(true);
      },
    });
    const region = await mandates();
    fireEvent.click(within(region).getByRole("button", { name: "End" }));
    fireEvent.click(within(region).getByRole("button", { name: /End mandate/ }));
    const inPanel = within(await panel());
    await waitFor(() => expect(inPanel.queryByRole("region", { name: "Mandates" })).toBeNull());
    expect(document.activeElement).toBe(inPanel.getByRole("region", { name: "Conversation" }));
  });

  it.each([
    ["an end", () => answered(true), /Mandate ended/],
    ["a refusal", () => ({ ok: false as const, error: { code: "COORDINATOR_INVALID", message: "no" } }), /not ended/],
  ])("does not say %s that arrives once another thread is on screen", async (_what, answer, words) => {
    mount();
    const elsewhere: CoordinatorThreadView = {
      ...VIEW,
      id: "thr_01M4MA2C7QZ8Y5D3N0K6WXR4ZZ",
      title: "Another thread",
      messages: [{ seq: 1, at: NOW, role: "user", text: "Something else" }],
    };
    let release = (): void => undefined;
    const held = new Promise<void>((resolve) => (release = resolve));
    const reads = vi.fn();
    fake.script({
      "coordinator.threads.get": ({ threadId }) => {
        reads(threadId);
        const thread = threadId === elsewhere.id ? elsewhere : shown;
        return { ok: true, result: { thread, nextCursor: "9", complete: true, asOf: NOW } };
      },
    });
    const revoke = vi.fn((_params: { threadId: string; mandateId: string }) => held.then((): unknown => answer()));
    fake.bridge.coordinator!.mandatesRevoke = revoke as never;
    const row = rowOf(await mandates(), MANDATE.id);
    fireEvent.click(within(row).getByRole("button", { name: "End" }));
    fireEvent.click(within(row).getByRole("button", { name: /End mandate/ }));
    act(() => fake.link(coordinatorUrl(elsewhere.id)));
    await screen.findByText("Something else");
    const before = reads.mock.calls.length;
    await act(async () => release());
    // The answer landed (it asks for a fresh read), and nothing of it is said in this thread.
    await waitFor(() => expect(reads.mock.calls.length).toBeGreaterThan(before));
    expect(revoke).toHaveBeenCalledWith({ threadId: THREAD, mandateId: MANDATE.id });
    expect(screen.queryByText(words)).toBeNull();
  });

  it("says a refusal, and one that had already ended", async () => {
    mount();
    fake.script({
      "coordinator.mandates.revoke": () => ({
        ok: false,
        error: { code: "COORDINATOR_INVALID", message: "no mandate" },
      }),
    });
    const row = rowOf(await mandates(), MANDATE.id);
    const end = () => {
      fireEvent.click(within(row).getByRole("button", { name: "End" }));
      fireEvent.click(within(row).getByRole("button", { name: /End mandate/ }));
    };
    end();
    expect(await screen.findByText("Mandate not ended: no mandate.")).toBeTruthy();
    fake.script({ "coordinator.mandates.revoke": () => answered(false) });
    end();
    expect(await screen.findByText(/already ended; nothing changed/)).toBeTruthy();
  });

  it("lets go of the thread when the daemon refuses for want of access", async () => {
    mount();
    fake.script({
      "coordinator.mandates.revoke": () => ({ ok: false, error: { code: "AUTH_FORBIDDEN", message: "not yours" } }),
    });
    const row = rowOf(await mandates(), MANDATE.id);
    fireEvent.click(within(row).getByRole("button", { name: "End" }));
    fireEvent.click(within(row).getByRole("button", { name: /End mandate/ }));
    expect(await screen.findByText("Could not read the thread")).toBeTruthy();
  });

  it("offers no End where the daemon does not list the method, or the thread is closed", async () => {
    mount(READS);
    expect(within(await mandates()).queryByRole("button", { name: "End" })).toBeNull();
    cleanup();
    while (teardown.length) teardown.pop()?.();
    mount(METHODS, { ...VIEW, status: "closed" });
    expect(within(await mandates()).queryByRole("button", { name: "End" })).toBeNull();
  });
});
