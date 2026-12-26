// @vitest-environment happy-dom
/**
 * Feedback triggers in Attention (#1852, experimental flag `feedback-triggers`): absent and unread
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
import { AT, LIST, READS, detail as onePage, summary, tools, triggersConnection } from "./fixtures-triggers.js";

/** The fixture's lanes as the only page: Attention follows `nextLaneCursor` to the end. */
const detail = { ...onePage, nextLaneCursor: undefined };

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
    expect(reads("triggers.get")).toEqual([
      { bindingId: "fbd_widgets", laneStates: ["held", "uncertain", "publishing"], laneLimit: 200 },
    ]);
    fireEvent.click(within(triggers).getByRole("button", { name: /Open run/ }));
    expect(opened).toEqual(["run-gate"]);
    // A trigger blocks no run: nothing is counted.
    expect(screen.queryByRole("button", { name: /waiting/ })).toBeNull();
  });

  it("names a pull request still publishing with an effect left open, and not one that is only publishing (#2152)", async () => {
    mount();
    const lane = detail.laneViews[0]!;
    fake.script({
      "triggers.list": () => ({
        ok: true,
        result: {
          triggers: [
            { ...summary, lanes: { publishing: 2 } },
            { ...tools, lanes: { publishing: 1 } },
          ],
          asOf: AT,
        },
      }),
      "triggers.get": ({ bindingId }: { bindingId: string }) =>
        bindingId === "fbd_widgets"
          ? {
              ok: true,
              result: {
                trigger: {
                  ...detail,
                  laneViews: [
                    { ...lane, prNumber: 52, state: "publishing", reason: "effect-uncertain" },
                    { ...lane, prNumber: 51, state: "publishing", reason: undefined },
                  ],
                },
                asOf: AT,
              },
            }
          : {
              ok: true,
              result: {
                trigger: {
                  ...detail,
                  ...tools,
                  laneViews: [{ ...lane, prNumber: 9, state: "publishing", reason: undefined }],
                },
                asOf: AT,
              },
            },
    });
    const triggers = await section();
    expect(await within(triggers).findByText(/Pull request #52: Publishing: /)).toBeTruthy();
    expect(within(triggers).queryByText(/Pull request #51/)).toBeNull();
    expect(within(triggers).queryByText(/not shown/)).toBeNull();
    // A binding whose publishing lanes have no open effect asks for nobody.
    expect(within(triggers).queryByText("acme/tools")).toBeNull();
  });

  it("follows the lane pages: a stuck lane after a page of ordinary publishing ones is still named (#2152)", async () => {
    mount();
    const lane = detail.laneViews[0]!;
    const ordinary = Array.from({ length: 3 }, (_, i) => ({
      ...lane,
      prNumber: 90 - i,
      state: "publishing" as const,
      reason: undefined,
    }));
    fake.script({
      "triggers.list": () => ({
        ok: true,
        result: { triggers: [{ ...summary, lanes: { publishing: 4 } }], asOf: AT },
      }),
      "triggers.get": ({ laneCursor }: { laneCursor?: number | undefined }) => ({
        ok: true,
        result: {
          trigger:
            laneCursor === undefined
              ? { ...detail, laneViews: ordinary, lanesTotal: 4, nextLaneCursor: 88 }
              : {
                  ...detail,
                  laneViews: [{ ...lane, prNumber: 12, state: "publishing", reason: "verify-provisional" }],
                  lanesTotal: 4,
                  nextLaneCursor: undefined,
                },
          asOf: AT,
        },
      }),
    });
    const triggers = await section();
    expect(await within(triggers).findByText(/Pull request #12: Publishing: /)).toBeTruthy();
    expect(reads("triggers.get")).toEqual([
      { bindingId: "fbd_widgets", laneStates: ["held", "uncertain", "publishing"], laneLimit: 200 },
      { bindingId: "fbd_widgets", laneStates: ["held", "uncertain", "publishing"], laneLimit: 200, laneCursor: 88 },
    ]);
  });

  it("keeps a binding whose lane pages it could not all read, and says so", async () => {
    mount();
    const lane = { ...detail.laneViews[0]!, state: "publishing" as const, reason: undefined };
    fake.script({
      "triggers.list": () => ({
        ok: true,
        result: { triggers: [{ ...summary, lanes: { publishing: 900 } }], asOf: AT },
      }),
      // Every page has more after it.
      "triggers.get": ({ laneCursor }: { laneCursor?: number | undefined }) => ({
        ok: true,
        result: {
          trigger: {
            ...detail,
            laneViews: [{ ...lane, prNumber: (laneCursor ?? 1000) - 1 }],
            nextLaneCursor: (laneCursor ?? 1000) - 1,
          },
          asOf: AT,
        },
      }),
    });
    const triggers = await section();
    expect(await within(triggers).findByText("Not every pull request was read.")).toBeTruthy();
    expect(reads("triggers.get")).toHaveLength(5);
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

  describe("when a read gets no answer", () => {
    const toolsDetail = {
      ...detail,
      ...tools,
      laneViews: [{ ...detail.laneViews[0]!, prNumber: 77, state: "uncertain" as const, reason: "effect-uncertain" }],
      lanesTotal: 1,
      nextLaneCursor: undefined,
    };
    const changed = () =>
      act(() => {
        fake.notify({
          jsonrpc: "2.0",
          method: "triggers.changed",
          params: { subscriptionId: "sub_1", bindingId: "fbd_widgets", kind: "lane", prNumber: 41, at: AT },
        } as never);
      });
    const card = async (name: string) =>
      (await within(await section()).findByText(name)).closest(".orrery-card") as HTMLElement;

    it("fails only that binding's detail, shows the others, and recovers on a later notification", async () => {
      mount();
      let widgetsAnswers = false;
      fake.script({
        "triggers.list": () => ({
          ok: true,
          result: { triggers: [summary, { ...tools, lanes: { uncertain: 1 } }], asOf: AT },
        }),
        "triggers.get": ({ bindingId }) =>
          bindingId === "fbd_tools"
            ? { ok: true, result: { trigger: toolsDetail, asOf: AT } }
            : widgetsAnswers
              ? { ok: true, result: { trigger: detail, asOf: AT } }
              : Promise.reject(new Error("socket closed")),
      });
      const triggers = await section();
      expect(
        await within(triggers).findByText(
          "Pull request #77: Uncertain: publication outcome unknown (effect-uncertain)",
        ),
      ).toBeTruthy();
      expect(
        within(await card("acme/widgets")).getByText(
          "1 pull request held or uncertain; could not read which: The app got no answer from the daemon: socket closed",
        ),
      ).toBeTruthy();

      widgetsAnswers = true;
      changed();
      expect(
        await within(await section()).findByText("Pull request #41: Held: touches a protected path (protected-path)"),
      ).toBeTruthy();
      expect(screen.queryByText(/could not read which/)).toBeNull();
    });

    it("fails the section when the list gets no answer, and reads again when asked", async () => {
      mount();
      fake.script({ "triggers.list": () => Promise.reject(new Error("bridge closed")) });
      const triggers = await section();
      expect(
        await within(triggers).findByText(
          "Could not read the feedback triggers: The app got no answer from the daemon: bridge closed",
        ),
      ).toBeTruthy();
      fake.script({ "triggers.list": () => ({ ok: true, result: LIST }) });
      fireEvent.click(within(triggers).getByRole("button", { name: "Try again" }));
      expect(
        await within(await section()).findByText("Pull request #41: Held: touches a protected path (protected-path)"),
      ).toBeTruthy();
    });

    it("drops a rejection that arrives under a grant that has since moved", async () => {
      mount();
      let fail!: (error: Error) => void;
      let first = true;
      fake.script({
        "triggers.list": () => {
          if (!first) return { ok: true, result: LIST };
          first = false;
          return new Promise((_resolve, reject) => (fail = reject));
        },
      });
      await waitFor(() => expect(fail).toBeDefined());
      act(() =>
        fake.connect({
          ...fake.connection,
          authority: (fake.connection.authority ?? 0) + 1,
          generation: (fake.connection.generation ?? 0) + 1,
        }),
      );
      const triggers = await section();
      await within(triggers).findByText("Pull request #41: Held: touches a protected path (protected-path)");
      await act(async () => fail(new Error("late")));
      expect(screen.queryByText(/Could not read the feedback triggers/)).toBeNull();
    });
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
