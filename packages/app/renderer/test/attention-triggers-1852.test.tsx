// @vitest-environment happy-dom
/**
 * Feedback triggers in Attention (#1852, incubating flag `feedback-triggers`): absent and unread
 * without the reads, absent when nothing asks for a person, a suspended binding with what to do
 * about it, each held or uncertain pull request with its reason and its run, `triggers.get` read
 * only for a binding whose counts name such a lane, and a re-read when the daemon says a trigger
 * moved. Mounted through a small host, as `attention-cards.test.tsx` is.
 */
import { afterEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import type { JSX } from "react";
import { AttentionSurface } from "../src/attention/attention-surface.js";
import { useAttention } from "../src/attention/use-attention.js";
import { harness, installBridge, stubMatchMedia } from "./harness.js";
import type { FakeBridge } from "./fake-bridge.js";
import { AT, LIST, READS, detail, summary, triggersConnection } from "./fixtures-triggers.js";

let fake: FakeBridge;
let opened: string[] = [];
const teardown: (() => void)[] = [];

function Host(): JSX.Element {
  const feed = useAttention();
  return <AttentionSurface connection="live" feed={feed} onOpenRun={(id) => opened.push(id)} />;
}

function mount(methods: readonly string[] = READS): void {
  stubMatchMedia(1440);
  opened = [];
  fake = installBridge({ connection: triggersConnection(methods) });
  teardown.push(fake.install());
  fake.script({
    "triggers.list": () => ({ ok: true, result: LIST }),
    "triggers.get": () => ({ ok: true, result: { trigger: detail, asOf: AT } }),
  });
  const h = harness();
  teardown.push(h.dispose);
  render(
    <h.Providers>
      <Host />
    </h.Providers>,
  );
}

const section = (): Promise<HTMLElement> => screen.findByRole("region", { name: "Feedback triggers" });
const reads = (method: string): unknown[] => fake.calls.filter((c) => c.method === method).map((c) => c.params);

afterEach(() => {
  cleanup();
  while (teardown.length) teardown.pop()?.();
  vi.restoreAllMocks();
});

describe("feedback triggers in Attention", () => {
  it("is absent when the daemon does not serve the reads, and never asks for them", async () => {
    mount([]);
    await screen.findByTestId("attention");
    expect(screen.queryByRole("region", { name: "Feedback triggers" })).toBeNull();
    expect(reads("triggers.list")).toEqual([]);
  });

  it("is absent when no binding asks for a person", async () => {
    mount();
    fake.script({
      "triggers.list": () => ({
        ok: true,
        result: { triggers: [{ ...summary, lanes: { running: 1, idle: 2 } }], asOf: AT },
      }),
    });
    await screen.findByTestId("attention");
    await waitFor(() => expect(reads("triggers.list")).toHaveLength(1));
    expect(screen.queryByRole("region", { name: "Feedback triggers" })).toBeNull();
    expect(reads("triggers.get")).toEqual([]);
  });

  it("names a suspended binding and what to do, and each held pull request with its reason and run", async () => {
    mount();
    const triggers = await section();
    expect(
      await within(triggers).findByText("Pull request #41: Held: touches a protected path (protected-path)"),
    ).toBeTruthy();
    expect(
      within(triggers).getByText("Re-verify it on the daemon's machine with orrery triggers enroll --update."),
    ).toBeTruthy();
    // Only the binding whose counts name a held or uncertain lane is read in detail.
    expect(reads("triggers.get")).toEqual([{ bindingId: "fbd_widgets" }]);
    fireEvent.click(within(triggers).getByRole("button", { name: /Open run/ }));
    expect(opened).toEqual(["run-gate"]);
    // A trigger blocks no run: nothing is counted.
    expect(screen.queryByRole("button", { name: /waiting/ })).toBeNull();
  });

  it("says how many it could not name when the detail read fails", async () => {
    mount();
    fake.script({
      "triggers.get": () => ({ ok: false, error: { code: "TRIGGER_NOT_FOUND", message: "gone" } }),
    });
    const triggers = await section();
    expect(
      await within(triggers).findByText(
        "1 pull request held or uncertain; could not read which: TRIGGER_NOT_FOUND: gone",
      ),
    ).toBeTruthy();
  });

  it("reads again when the daemon says a trigger changed", async () => {
    mount();
    await section();
    const before = reads("triggers.list").length;
    act(() => {
      fake.notify({
        jsonrpc: "2.0",
        method: "triggers.changed",
        params: { subscriptionId: "sub_1", bindingId: "fbd_widgets", kind: "lane", prNumber: 41, at: AT },
      } as never);
    });
    await waitFor(() => expect(reads("triggers.list").length).toBeGreaterThan(before));
  });
});
