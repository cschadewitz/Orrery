// @vitest-environment happy-dom
/**
 * The Runs surface's Triggers view (#1852, incubating flag `feedback-triggers`): absent unless the
 * daemon lists the reads, every enrolled repository with its source, intake and lanes, pause and
 * resume with the daemon's answer said beside the control, and a re-read when the daemon says a
 * trigger moved.
 */
import { afterEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { TriggerSummaryViewSchema, type TriggerSummaryView, type TriggersListResult } from "@orrery/protocol";
import type { ConnectionSnapshot } from "../../src/bridge.js";
import { RunsSurface } from "../src/runs/runs-surface.js";
import { HELLO } from "./fixtures.js";
import { harness, installBridge } from "./harness.js";
import { FAKE_TRIGGERS_BINDING, type FakeBridge } from "./fake-bridge.js";

const AT = "2026-12-10T12:00:00.000Z";

const summary: TriggerSummaryView = TriggerSummaryViewSchema.parse({
  bindingId: "fbd_widgets",
  revision: 2,
  provider: "github",
  repositoryId: 4242,
  repositoryName: "acme/widgets",
  state: "enabled",
  workflowId: "wf_fix",
  agentId: "agent_fixer",
  reviewers: [{ id: 7, login: "casey" }],
  omittedReviewers: 0,
  source: { state: "healthy", lastCompleteScanAt: AT, lastScanAt: AT, dropped: 2, saturatedPrs: 0 },
  events: { baseline: 4, accepted: 3, suppressed: 1, superseded: 0, tombstoned: 0 },
  lanes: { held: 1, running: 1, idle: 3 },
});
const suspended: TriggerSummaryView = {
  ...summary,
  bindingId: "fbd_gadgets",
  repositoryId: 4343,
  repositoryName: "acme/gadgets",
  state: "suspended",
  reason: "profile-changed",
  lanes: {},
};
const tools: TriggerSummaryView = {
  ...summary,
  bindingId: "fbd_tools",
  revision: 5,
  repositoryId: 4444,
  repositoryName: "acme/tools",
  lanes: {},
};
const LIST: TriggersListResult = { triggers: [summary, suspended], asOf: AT };
const READS = ["triggers.list", "triggers.get"];
const ALL = [...READS, "triggers.setEnabled"];
const connection = (methods: readonly string[]): ConnectionSnapshot => ({
  state: "live",
  since: AT,
  orreryVersion: HELLO.orreryVersion,
  capabilities: HELLO.capabilities,
  methods: [...(HELLO.methods ?? []), ...methods],
});

let fake: FakeBridge;
const teardown: (() => void)[] = [];

function mount(methods: readonly string[] = ALL): void {
  fake = installBridge({ connection: connection(methods) });
  fake.script({
    "triggers.list": () => ({ ok: true, result: LIST }),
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

  it("follows the daemon's pages and shows them by name, and says when there are more than it read", async () => {
    mount();
    const asked: unknown[] = [];
    fake.script({
      "triggers.list": (params) => {
        asked.push(params);
        return params.cursor === undefined
          ? { ok: true, result: { triggers: [tools, summary], nextCursor: "fbd_widgets", asOf: AT } }
          : { ok: true, result: { triggers: [suspended], asOf: AT } };
      },
    });
    await openTriggers();
    await card("acme/gadgets");
    expect(asked).toEqual([{}, { cursor: "fbd_widgets" }]);
    const names = screen.getAllByRole("article").map((a) => a.getAttribute("aria-label")!.split(",")[0]);
    expect(names).toEqual(["acme/gadgets", "acme/tools", "acme/widgets"]);
    expect(screen.queryByText(/More repositories are enrolled/)).toBeNull();

    fake.script({
      "triggers.list": () => ({ ok: true, result: { triggers: [summary], nextCursor: "fbd_widgets", asOf: AT } }),
    });
    act(() => {
      fake.notify({
        jsonrpc: "2.0",
        method: "triggers.changed",
        params: { subscriptionId: "sub_1", bindingId: "fbd_widgets", kind: "binding", at: AT },
      } as never);
    });
    expect(await screen.findByText(/More repositories are enrolled than are shown here/)).toBeTruthy();
  });

  it("says a read the bridge rejected, never stays on Loading, and reads again when asked", async () => {
    mount();
    fake.script({ "triggers.list": () => Promise.reject(new Error("bridge closed")) });
    await openTriggers();
    expect(await screen.findByText("Could not read feedback triggers")).toBeTruthy();
    expect(screen.getByText(/The app got no answer from the daemon: bridge closed/)).toBeTruthy();
    fake.script({ "triggers.list": () => ({ ok: true, result: LIST }) });
    fireEvent.click(screen.getByRole("button", { name: "Try again" }));
    expect(await card("acme/widgets")).toBeTruthy();
  });

  it("settles a pause whose reply was lost: says the outcome is unknown, reads again, and never retries", async () => {
    mount();
    const setEnabled = vi.fn(() => Promise.reject(new Error("socket closed")));
    fake.script({ "triggers.setEnabled": setEnabled });
    await openTriggers();
    const widgets = await card("acme/widgets");
    const before = reads("triggers.list");
    fireEvent.click(within(widgets).getByRole("button", { name: "Pause" }));
    expect(await within(widgets).findByText(/Could not confirm whether the pause took effect/)).toBeTruthy();
    await waitFor(() => expect(reads("triggers.list")).toBeGreaterThan(before));
    // Not busy any more, and asked exactly once.
    const pause = within(await card("acme/widgets")).getByRole("button", { name: "Pause" });
    expect(pause.getAttribute("aria-disabled")).not.toBe("true");
    expect(setEnabled).toHaveBeenCalledTimes(1);
  });

  it("keeps each card's pause apart: one answer never clears another card still in flight", async () => {
    mount();
    fake.script({ "triggers.list": () => ({ ok: true, result: { triggers: [tools, summary], asOf: AT } }) });
    const answers = new Map<string, (ok: boolean) => void>();
    fake.script({
      "triggers.setEnabled": ({ bindingId, revision }) =>
        new Promise((resolve, reject) =>
          answers.set(bindingId, (ok) =>
            ok
              ? resolve({
                  ok: true,
                  result: { bindingId, revision: revision + 1, state: "disabled", cancelled: [], notCancelled: [] },
                })
              : reject(new Error("socket closed")),
          ),
        ),
    });
    await openTriggers();
    const pauseOf = async (name: string) => within(await card(name)).getByRole("button", { name: "Pause" });
    fireEvent.click(await pauseOf("acme/widgets"));
    fireEvent.click(await pauseOf("acme/tools"));
    await waitFor(() => expect(answers.size).toBe(2));
    // A second click on a card in flight sends nothing.
    fireEvent.click(await pauseOf("acme/widgets"));
    expect(fake.calls.filter((c) => c.method === "triggers.setEnabled")).toHaveLength(2);

    act(() => answers.get("fbd_widgets")!(true));
    expect(await within(await card("acme/widgets")).findByText("Paused. Running work is left alone.")).toBeTruthy();
    // The other card is still waiting, and says nothing yet.
    expect((await pauseOf("acme/tools")).getAttribute("title")).toBe("Waiting for the daemon to answer");
    expect(within(await card("acme/tools")).queryByRole("status")).toBeNull();

    act(() => answers.get("fbd_tools")!(false));
    expect(
      await within(await card("acme/tools")).findByText(/Could not confirm whether the pause took effect/),
    ).toBeTruthy();
    // And the first card's report is still its own.
    expect(within(await card("acme/widgets")).getByText("Paused. Running work is left alone.")).toBeTruthy();
  });

  it("drops an answer or a rejection that arrives under a grant that has since moved", async () => {
    mount();
    let fail!: (error: Error) => void;
    fake.script({ "triggers.setEnabled": () => new Promise((_resolve, reject) => (fail = reject)) });
    await openTriggers();
    fireEvent.click(within(await card("acme/widgets")).getByRole("button", { name: "Pause" }));
    await waitFor(() => expect(fail).toBeDefined());
    act(() =>
      fake.connect({
        ...fake.connection,
        authority: (fake.connection.authority ?? 0) + 1,
        generation: (fake.connection.generation ?? 0) + 1,
      }),
    );
    const widgets = await card("acme/widgets");
    await act(async () => fail(new Error("socket closed")));
    expect(within(widgets).queryByRole("status")).toBeNull();
    // Under the new grant nothing is in flight: the card takes a pause again.
    expect(within(widgets).getByRole("button", { name: "Pause" }).getAttribute("aria-disabled")).not.toBe("true");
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
    // With the revision the person was shown, so a binding that moved since is refused.
    expect(setEnabled).toHaveBeenCalledWith({
      bindingId: "fbd_widgets",
      revision: 2,
      enabled: false,
      binding: FAKE_TRIGGERS_BINDING,
    });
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
