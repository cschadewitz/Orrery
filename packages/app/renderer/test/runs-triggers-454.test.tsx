// @vitest-environment happy-dom
/**
 * The Triggers view's cancel and feedback (#454, experimental flag `feedback-triggers`): cancelling
 * asks on the card first with Keep focused, says what was and was not cancelled, and never leaves
 * focus on the page; a trigger's feedback is read only when asked for, newest first, with what is
 * left out said, and its text is one observation's, as plain text.
 */
import { afterEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { IntakeEventViewSchema, type IntakeEventView, type TriggerSummaryView } from "@orrery/protocol";
import { RunsSurface } from "../src/runs/runs-surface.js";
import { FEEDBACK_PAGES_MAX, FEEDBACK_SHOWN_MAX, readFeedback } from "../src/runs/triggers/feedback-model.js";
import { NBSP } from "../src/ui/index.js";
import { ALL, AT, detail, summary, triggersConnection as connection } from "./fixtures-triggers.js";
import { harness, installBridge } from "./harness.js";
import { FAKE_TRIGGERS_BINDING, type FakeBridge } from "./fake-bridge.js";

const INTAKE = ["intake.list", "intake.get"];
let fake: FakeBridge;
const teardown: (() => void)[] = [];

const event = (seq: number, more: Partial<IntakeEventView> = {}): IntakeEventView =>
  IntakeEventViewSchema.parse({
    eventId: `fev_${seq}`,
    bindingId: "fbd_widgets",
    provider: "github",
    repositoryId: 4242,
    prNumber: 41,
    prNodeId: "PR_41",
    kind: "review",
    nativeId: 900 + seq,
    reviewState: "CHANGES_REQUESTED",
    actor: { id: 7, login: "casey", type: "user" },
    observedAt: AT,
    observationSeq: seq,
    headSha: "c".repeat(40),
    contentDigest: `sha256:${"e".repeat(64)}`,
    state: "accepted",
    hasPayload: true,
    ...more,
  });

function showing(...triggers: TriggerSummaryView[]): void {
  fake.script({ "triggers.list": () => ({ ok: true, result: { triggers, asOf: AT } }) });
}

async function mount(view: TriggerSummaryView = summary, methods: readonly string[] = [...ALL, ...INTAKE]) {
  fake = installBridge({ connection: connection(methods) });
  showing(view);
  fake.script({ "triggers.get": () => ({ ok: true, result: { trigger: detail, asOf: AT } }) });
  const h = harness();
  teardown.push(h.dispose);
  render(
    <h.Providers>
      <RunsSurface connection="live" />
    </h.Providers>,
  );
  await screen.findByRole("tree", { name: "Run tree" });
  fireEvent.click(screen.getByRole("button", { name: "Triggers" }));
  return card();
}

const card = (): Promise<HTMLElement> => screen.findByRole("article", { name: /^acme\/widgets, / });
const button = (within_: HTMLElement, name: string | RegExp) => within(within_).getByRole("button", { name });
const calls = (method: string) => fake.calls.filter((c) => c.method === method).map((c) => c.params);
const changed = () =>
  act(() =>
    fake.notify({
      jsonrpc: "2.0",
      method: "triggers.changed",
      params: { subscriptionId: "sub_1", bindingId: "fbd_widgets", kind: "binding", at: AT },
    } as never),
  );

afterEach(() => {
  cleanup();
  while (teardown.length) teardown.pop()?.();
  vi.restoreAllMocks();
});

describe("cancelling a trigger's runs", () => {
  const paused = { ...summary, revision: 3, state: "disabled" as const, reason: "binding-disabled" };

  it("asks on the card with Keep focused and the consequence described, and Keep changes nothing", async () => {
    const widgets = await mount();
    button(widgets, "Pause and cancel runs").focus();
    fireEvent.click(button(widgets, "Pause and cancel runs"));
    expect(document.activeElement).toBe(button(widgets, "Keep"));
    const confirm = button(widgets, /Confirm pause and cancel/);
    expect(document.getElementById(confirm.getAttribute("aria-describedby")!)?.textContent).toContain(
      `Pauses acme/widgets and cancels 1${NBSP}run.`,
    );
    fireEvent.click(button(widgets, "Keep"));
    expect(within(widgets).queryByRole("button", { name: /Confirm/ })).toBeNull();
    expect(document.activeElement).toBe(button(widgets, "Pause and cancel runs"));
    expect(calls("triggers.setEnabled")).toEqual([]);
  });

  it("keeps the runs when focus moves elsewhere, and leaves focus there", async () => {
    const widgets = await mount();
    fireEvent.click(button(widgets, "Pause and cancel runs"));
    act(() => button(widgets, "Pause").focus());
    await waitFor(() => expect(within(widgets).queryByRole("button", { name: "Keep" })).toBeNull());
    expect(document.activeElement).toBe(button(widgets, "Pause"));
  });

  it("pauses and cancels at the revision shown, and says which runs it could not cancel", async () => {
    const widgets = await mount();
    fake.script({
      "triggers.setEnabled": ({ bindingId }) => ({
        ok: true,
        result: {
          bindingId,
          revision: 3,
          state: "disabled",
          reason: "binding-disabled",
          cancelled: ["run_a"],
          notCancelled: [{ runId: "run_b", reason: "run-leased-elsewhere" }],
        },
      }),
    });
    fireEvent.click(button(widgets, "Pause and cancel runs"));
    fireEvent.click(button(widgets, /Confirm pause and cancel/));
    expect(calls("triggers.setEnabled")).toEqual([
      expect.objectContaining({ bindingId: "fbd_widgets", revision: 2, enabled: false, cancel: true }),
    ]);
    expect(
      await within(widgets).findByText("Paused. Cancelled 1 run. 1 run not cancelled: another process is driving it."),
    ).toBeTruthy();
    // The question left with its answer, and focus stayed on the card.
    expect(document.activeElement).toBe(button(widgets, "Show details"));
  });

  it("offers a paused trigger the runs its pause left alone, and nothing once none is running", async () => {
    const widgets = await mount(paused);
    expect(button(widgets, "Resume")).toBeTruthy();
    fireEvent.click(button(widgets, "Cancel runs"));
    expect(document.activeElement).toBe(button(widgets, "Keep"));
    // The runs ended while the question was open: it goes, and focus stays on the card.
    showing({ ...paused, lanes: { idle: 1 } });
    changed();
    await waitFor(() => expect(within(widgets).queryByRole("button", { name: "Keep" })).toBeNull());
    expect(within(widgets).queryByRole("button", { name: "Cancel runs" })).toBeNull();
    expect(document.activeElement).toBe(button(widgets, "Show details"));
    // A later run does not bring the question back by itself.
    showing(paused);
    changed();
    await waitFor(() => expect(button(widgets, "Cancel runs")).toBeTruthy());
    expect(within(widgets).queryByRole("button", { name: "Keep" })).toBeNull();
    // And the resting control hands its focus on when it leaves.
    button(widgets, "Cancel runs").focus();
    showing({ ...paused, lanes: { idle: 1 } });
    changed();
    await waitFor(() => expect(within(widgets).queryByRole("button", { name: "Cancel runs" })).toBeNull());
    expect(document.activeElement).toBe(button(widgets, "Show details"));
  });

  it("says a lost reply as an unknown outcome, asked once", async () => {
    const widgets = await mount();
    fake.script({ "triggers.setEnabled": () => Promise.reject(new Error("socket closed")) });
    fireEvent.click(button(widgets, "Pause and cancel runs"));
    fireEvent.click(button(widgets, /Confirm pause and cancel/));
    expect(await within(widgets).findByText(/Could not confirm whether the cancel took effect/)).toBeTruthy();
    expect(calls("triggers.setEnabled")).toHaveLength(1);
  });
});

describe("stopping a push left open", () => {
  const SETTLE = [...ALL, "triggers.settleEffect"];
  const lane = detail.laneViews[0]!;
  const batch = lane.batches[0]!;
  const push = batch.effects[0]!;
  const stuck = {
    ...detail,
    laneViews: [
      {
        ...lane,
        state: "publishing" as const,
        reason: "effect-uncertain",
        batches: [
          {
            ...batch,
            effects: [{ ...push, outcome: { outcome: "uncertain" as const, reason: "effect-uncertain", at: AT } }],
          },
        ],
      },
    ],
  };
  const openLane = async (methods: readonly string[], trigger = stuck) => {
    const widgets = await mount(summary, methods);
    fake.script({ "triggers.get": () => ({ ok: true, result: { trigger, asOf: AT } }) });
    fireEvent.click(button(widgets, "Show details"));
    await within(widgets).findByRole("region", { name: "Pull requests" });
    return widgets;
  };

  it("asks first, sends the reason shown, says it stopped, and keeps focus on the card", async () => {
    const widgets = await openLane(SETTLE);
    fake.script({
      "triggers.settleEffect": ({ bindingId, effectId }) => ({
        ok: true,
        result: {
          bindingId,
          effectId,
          settledBy: "person",
          kind: "push",
          outcome: "failed",
          reason: "settled-by-person",
        },
      }),
    });
    fireEvent.click(button(widgets, "Stop trying this push"));
    expect(document.activeElement).toBe(button(widgets, "Keep"));
    const confirm = button(widgets, /Confirm stop/);
    expect(document.getElementById(confirm.getAttribute("aria-describedby")!)?.textContent).toContain(
      "Check the pull request on GitHub first",
    );
    fireEvent.click(button(widgets, "Keep"));
    expect(document.activeElement).toBe(button(widgets, "Stop trying this push"));
    expect(calls("triggers.settleEffect")).toEqual([]);

    fireEvent.click(button(widgets, "Stop trying this push"));
    fireEvent.click(button(widgets, /Confirm stop/));
    expect(await within(widgets).findByText("Stopped. Orrery will not send this push again.")).toBeTruthy();
    expect(calls("triggers.settleEffect")).toEqual([
      { bindingId: "fbd_widgets", effectId: push.effectId, reason: "effect-uncertain" },
    ]);
    expect(document.activeElement).toBe(button(widgets, "Hide details"));
  });

  it("drops a question whose reason changed, and asks again before it sends the new one", async () => {
    const widgets = await openLane(SETTLE);
    fireEvent.click(button(widgets, "Stop trying this push"));
    expect(button(widgets, /Confirm stop/)).toBeTruthy();
    const provisional = {
      ...stuck,
      laneViews: [{ ...stuck.laneViews[0]!, reason: "verify-provisional" }],
    };
    fake.script({ "triggers.get": () => ({ ok: true, result: { trigger: provisional, asOf: AT } }) });
    changed();
    await waitFor(() => expect(within(widgets).queryByRole("button", { name: /Confirm stop/ })).toBeNull());
    expect(calls("triggers.settleEffect")).toEqual([]);
    expect(widgets.contains(document.activeElement)).toBe(true);
    fireEvent.click(button(widgets, "Stop trying this push"));
    fireEvent.click(button(widgets, /Confirm stop/));
    await waitFor(() =>
      expect(calls("triggers.settleEffect")).toEqual([
        { bindingId: "fbd_widgets", effectId: push.effectId, reason: "verify-provisional" },
      ]),
    );
  });

  it("is offered only for an open effect, by a daemon that takes it", async () => {
    // Held and settled: nothing to stop.
    const settled = await openLane(SETTLE, detail as typeof stuck);
    expect(within(settled).queryByRole("button", { name: /Stop trying/ })).toBeNull();
    cleanup();
    const older = await openLane(ALL);
    expect(within(older).queryByRole("button", { name: /Stop trying/ })).toBeNull();
  });
});

describe("a trigger's feedback", () => {
  const openLog = async (widgets: HTMLElement) => {
    fireEvent.click(button(widgets, "Show details"));
    fireEvent.click(button(widgets, "Show feedback"));
    return within(widgets).findByRole("region", { name: "Feedback" });
  };

  it("is not offered by a daemon that does not list both reads", async () => {
    const widgets = await mount(summary, [...ALL, "intake.list"]);
    fireEvent.click(button(widgets, "Show details"));
    await within(widgets).findByRole("region", { name: "Pull requests" });
    expect(within(widgets).queryByRole("button", { name: "Show feedback" })).toBeNull();
  });

  it("is read when opened, newest first, with what became of each, and again when asked", async () => {
    const widgets = await mount();
    fake.script({
      "intake.list": () => ({
        ok: true,
        result: {
          events: [
            event(1, { state: "baseline", hasPayload: false }),
            event(2, {
              kind: "review_comment",
              reviewState: undefined,
              state: "suppressed",
              reason: "binding-disabled",
            }),
          ],
          asOf: AT,
        },
      }),
    });
    fireEvent.click(button(widgets, "Show details"));
    expect(calls("intake.list")).toEqual([]);
    fireEvent.click(button(widgets, "Show feedback"));
    const log = await within(widgets).findByRole("region", { name: "Feedback" });
    const items = await within(log).findAllByRole("article");
    expect(items.map((item) => item.getAttribute("aria-label"))).toEqual([
      "Review comment by casey",
      "Review by casey",
    ]);
    expect(within(items[0]!).getByText("Not acted on: paused (binding-disabled)")).toBeTruthy();
    expect(within(items[1]!).getByText("There before enrollment")).toBeTruthy();
    expect(within(items[1]!).queryByRole("button", { name: "Show text" })).toBeNull();
    expect(calls("intake.get")).toEqual([]);
    fireEvent.click(button(log, "Read again"));
    await waitFor(() => expect(calls("intake.list")).toHaveLength(2));
  });

  it("shows one observation's text as plain text, and says when it is gone", async () => {
    const widgets = await mount();
    const body = "Please <b>rename</b> this. [link](https://example.com)";
    fake.script({
      "intake.list": () => ({ ok: true, result: { events: [event(1), event(2)], asOf: AT } }),
      "intake.get": ({ eventId }) => ({
        ok: true,
        result:
          eventId === "fev_2"
            ? { event: event(2), payload: { state: "present", body, path: "src/a.ts", line: 4 }, asOf: AT }
            : { event: event(1), payload: { state: "gone" }, asOf: AT },
      }),
    });
    const items = await within(await openLog(widgets)).findAllByRole("article");
    fireEvent.click(button(items[0]!, "Show text"));
    const text = await within(items[0]!).findByRole("region", { name: "Text of Review by casey" });
    expect(text.textContent).toBe(body);
    expect(text.querySelector("a, b")).toBeNull();
    expect(within(items[0]!).getByText("src/a.ts:4")).toBeTruthy();
    expect(calls("intake.get")).toEqual([{ bindingId: "fbd_widgets", eventId: "fev_2", payload: true }]);
    fireEvent.click(button(items[1]!, "Show text"));
    expect(await within(items[1]!).findByText("The daemon no longer keeps this text.")).toBeTruthy();
  });

  it("says a refused or unanswered read, never an empty list", async () => {
    const widgets = await mount();
    fake.script({
      "intake.list": () => ({ ok: false, error: { code: "FORBIDDEN", message: "needs triggers.read" } }),
    });
    const log = await openLog(widgets);
    expect(await within(log).findByText("Could not read this trigger's feedback: needs triggers.read")).toBeTruthy();
    fake.script({ "intake.list": () => Promise.reject(new Error("socket closed")) });
    fireEvent.click(button(log, "Read again"));
    expect(await within(log).findByText(/The app got no answer from the daemon: socket closed/)).toBeTruthy();
  });

  it("follows the journal's pages to the newest, and counts or says what it leaves out", async () => {
    const at = { bindingId: "fbd_widgets", binding: FAKE_TRIGGERS_BINDING };
    const page = (from: number, count: number, next?: number) => ({
      ok: true as const,
      result: {
        events: Array.from({ length: count }, (_, i) => event(from + i)),
        asOf: AT,
        ...(next === undefined ? {} : { next }),
      },
    });
    const intakeList = vi.fn(({ after }: { after?: number | undefined }) =>
      Promise.resolve(after === undefined ? page(1, 40, 40) : page(41, 20)),
    );
    const read = await readFeedback({ intakeList }, at);
    if (!read.ok) throw new Error("refused");
    expect(read.result.events.map((e) => e.observationSeq)).toEqual(
      Array.from({ length: FEEDBACK_SHOWN_MAX }, (_, i) => 60 - i),
    );
    expect(read.result).toMatchObject({ older: 10, more: false });

    let seq = 0;
    const endless = vi.fn(() => Promise.resolve(page(++seq, 1, seq)));
    const cut = await readFeedback({ intakeList: endless }, at);
    expect(endless).toHaveBeenCalledTimes(FEEDBACK_PAGES_MAX);
    expect(cut).toMatchObject({ ok: true, result: { more: true } });
  });
});
