// @vitest-environment happy-dom
/**
 * The Runs surface's Triggers view (#1852, incubating flag `feedback-triggers`): absent unless the
 * daemon lists the reads, every enrolled repository with its source, intake and lanes, a binding's
 * lanes, batches and effects on demand, a batch's run opened in the tree, pause and resume with
 * the daemon's answer said beside the control, and a re-read when the daemon says a trigger moved.
 */
import { afterEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { RunsSurface } from "../src/runs/runs-surface.js";
import { ALL, AT, LIST, READS, detail, triggersConnection as connection } from "./fixtures-triggers.js";
import { harness, installBridge } from "./harness.js";
import type { FakeBridge } from "./fake-bridge.js";

let fake: FakeBridge;
const teardown: (() => void)[] = [];

function mount(methods: readonly string[] = ALL): void {
  fake = installBridge({ connection: connection(methods) });
  fake.script({
    "triggers.list": () => ({ ok: true, result: LIST }),
    "triggers.get": () => ({ ok: true, result: { trigger: detail, asOf: AT } }),
  });
  const h = harness();
  teardown.push(h.dispose);
  render(
    <h.Providers>
      <RunsSurface connection="live" />
    </h.Providers>,
  );
}

const reads = (method: string): number => fake.calls.filter((c) => c.method === method).length;
const card = (name: string): Promise<HTMLElement> => screen.findByRole("article", { name: new RegExp(`^${name}, `) });
const openTriggers = async (): Promise<void> => {
  await screen.findByRole("tree", { name: "Run tree" });
  fireEvent.click(screen.getByRole("button", { name: "Triggers" }));
};

afterEach(() => {
  cleanup();
  while (teardown.length) teardown.pop()?.();
  vi.restoreAllMocks();
});

describe("the Triggers view", () => {
  it("is absent when the daemon does not list the reads, and nothing is read", async () => {
    mount([]);
    await screen.findByRole("tree", { name: "Run tree" });
    expect(screen.queryByRole("button", { name: "Triggers" })).toBeNull();
    expect(reads("triggers.list")).toBe(0);
  });

  it("reads nothing until it is opened", async () => {
    mount();
    await screen.findByRole("tree", { name: "Run tree" });
    expect(reads("triggers.list")).toBe(0);
    fireEvent.click(screen.getByRole("button", { name: "Triggers" }));
    await card("acme/widgets");
    expect(reads("triggers.list")).toBe(1);
  });

  it("shows each binding's source, intake, lanes and what asks for a person", async () => {
    mount();
    await openTriggers();
    const widgets = await card("acme/widgets");
    expect(within(widgets).getByText("On")).toBeTruthy();
    expect(within(widgets).getByText(/^Polling/)).toBeTruthy();
    expect(within(widgets).getByText("2 reviews from accounts not enrolled")).toBeTruthy();
    expect(within(widgets).getByText("3 accepted events · 1 suppressed · 4 baseline")).toBeTruthy();
    expect(within(widgets).getByText("1 held · 1 running · 3 idle")).toBeTruthy();
    expect(within(widgets).getByText("1 lane held")).toBeTruthy();
    expect(within(widgets).getByRole("button", { name: "Pause" })).toBeTruthy();

    // Suspended over its profile: resume would be refused, so it is not offered.
    const gadgets = await card("acme/gadgets");
    expect(within(gadgets).getByText("Suspended: execution profile changed (profile-changed)")).toBeTruthy();
    expect(within(gadgets).getByText("suspended until you act")).toBeTruthy();
    expect(within(gadgets).queryByRole("button", { name: /Pause|Resume/ })).toBeNull();
  });

  it("shows a binding's lanes, batches and effects, and opens a batch's run in the tree", async () => {
    mount();
    await openTriggers();
    const widgets = await card("acme/widgets");
    fireEvent.click(within(widgets).getByRole("button", { name: "Show pull requests" }));
    const lanes = await within(widgets).findByRole("region", { name: "Pull requests" });
    expect(fake.calls.filter((c) => c.method === "triggers.get").map((c) => c.params)).toEqual([
      { bindingId: "fbd_widgets" },
    ]);
    expect(within(lanes).getByText("Held: touches a protected path (protected-path)")).toBeTruthy();
    expect(within(lanes).getByText("round 1 of 4 · 1 of 3 batches today")).toBeTruthy();
    expect(within(lanes).getByText("Run admitted")).toBeTruthy();
    expect(within(lanes).getByText("Push: held, touches a protected path (protected-path)")).toBeTruthy();
    // An effect with no outcome is never shown as done.
    expect(within(lanes).getByText("Comment: not decided yet")).toBeTruthy();
    expect(within(lanes).getByText("3 more idle or older pull requests are not shown.")).toBeTruthy();

    fireEvent.click(within(lanes).getByTitle("Open in the run tree"));
    const tree = await screen.findByRole("tree", { name: "Run tree" });
    await waitFor(() => expect(within(tree).getByRole("treeitem", { selected: true }).id).toBe("tree-row-run-gate"));
  });

  it("pauses, says what happened beside the control, and reads again", async () => {
    mount();
    const setEnabled = vi.fn(() => ({
      ok: true as const,
      result: {
        bindingId: "fbd_widgets",
        revision: 3,
        state: "disabled" as const,
        reason: "binding-disabled",
        cancelled: [],
        notCancelled: [],
      },
    }));
    fake.script({ "triggers.setEnabled": setEnabled });
    await openTriggers();
    const widgets = await card("acme/widgets");
    const before = reads("triggers.list");
    fireEvent.click(within(widgets).getByRole("button", { name: "Pause" }));
    expect(await within(widgets).findByText("Paused. Running work is left alone.")).toBeTruthy();
    expect(setEnabled).toHaveBeenCalledWith({ bindingId: "fbd_widgets", enabled: false });
    await waitFor(() => expect(reads("triggers.list")).toBeGreaterThan(before));
  });

  it("says a refusal beside the control, and changes nothing on screen", async () => {
    mount();
    fake.script({
      "triggers.setEnabled": () => ({
        ok: false,
        error: { code: "INVALID_PARAMS", message: "the binding is enrolling" },
      }),
    });
    await openTriggers();
    const widgets = await card("acme/widgets");
    fireEvent.click(within(widgets).getByRole("button", { name: "Pause" }));
    expect(await within(widgets).findByText("Nothing changed: the binding is enrolling")).toBeTruthy();
    expect(within(widgets).getByText("On")).toBeTruthy();
  });

  it("offers pause and resume only to a daemon that takes them", async () => {
    mount(READS);
    await openTriggers();
    const pause = within(await card("acme/widgets")).getByRole("button", { name: "Pause" });
    expect(pause.getAttribute("aria-disabled")).toBe("true");
    expect(pause.getAttribute("title")).toBe("This daemon does not take pause or resume from this app");
    fireEvent.click(pause);
    expect(fake.calls.some((c) => c.method === "triggers.setEnabled")).toBe(false);
  });

  it("reads again when the daemon says a trigger changed", async () => {
    mount();
    await openTriggers();
    await card("acme/widgets");
    const before = reads("triggers.list");
    act(() => {
      fake.notify({
        jsonrpc: "2.0",
        method: "triggers.changed",
        params: { subscriptionId: "sub_1", bindingId: "fbd_widgets", kind: "lane", prNumber: 41, at: AT },
      } as never);
    });
    await waitFor(() => expect(reads("triggers.list")).toBeGreaterThan(before));
  });

  it("says when nothing is enrolled", async () => {
    mount();
    fake.script({ "triggers.list": () => ({ ok: true, result: { triggers: [], asOf: AT } }) });
    await openTriggers();
    expect(await screen.findByText("No repository is enrolled")).toBeTruthy();
  });
});
