// @vitest-environment happy-dom
/**
 * The coordinator's approval cards (#1886, incubating flag `coordinator`, over protocol 2.85's
 * action gate): inline in the panel where the coordinator proposed the action, in their own
 * Attention section, in the waiting badge and the alerts report. Mounted through the chrome, like
 * `coordinator-panel-1883.test.tsx`, because the dock, Attention and the count are the app's.
 */
import { afterEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, screen, waitFor, within } from "@testing-library/react";
import {
  COORDINATOR_ACTIONS_DECIDE_METHOD,
  COORDINATOR_ACTIONS_LIST_METHOD,
  COORDINATOR_THREADS_GET_METHOD,
  COORDINATOR_THREADS_LIST_METHOD,
  type CoordinatorActionDetailView,
  type CoordinatorActionView,
  type CoordinatorMandateView,
  type CoordinatorThreadView,
} from "@orrery/protocol";
import type { ConnectionSnapshot } from "../../src/bridge.js";
import type { DaemonTargetSnapshot } from "../../src/daemon-connection.js";
import { coordinatorUrl } from "../src/route-table.js";
import {
  actionAlertItems,
  actionKindLabel,
  actionOutcome,
  actionQuestion,
  argRows,
  mirroredInput,
} from "../src/coordinator/actions-model.js";
import { mandatesLeft } from "../src/coordinator/coordinator-model.js";
import { HELLO, INPUTS } from "./fixtures.js";
import { harness, installBridge, renderChrome, stubMatchMedia } from "./harness.js";
import { authoritativeDaemonTarget, type FakeBridge } from "./fake-bridge.js";

const AT = "2026-12-10T09:00:00.000Z";
const LATER = "2026-12-10T09:00:05.000Z";
const EXPIRES = "2026-12-11T09:00:00.000Z";
const THREAD = "thr_01M4MA2C7QZ8Y5D3N0K6WXR4TB";
const RUN = "run_01M4M8A1WDAQMMX98Q6KJH7X8P";
const DIGEST_A = `sha256:${"a".repeat(64)}`;
const DIGEST_B = `sha256:${"b".repeat(64)}`;
const METHODS = [
  COORDINATOR_THREADS_LIST_METHOD,
  COORDINATOR_THREADS_GET_METHOD,
  COORDINATOR_ACTIONS_LIST_METHOD,
  COORDINATOR_ACTIONS_DECIDE_METHOD,
];

/** The exact text an agent would be sent: markup and spacing are data, and must arrive as is. */
const VERBATIM = "Cancel it  <b>now</b>\n  and tell nobody";

const view = (id: string, callId: string, digest: string, extra: Partial<CoordinatorActionView> = {}) => ({
  id,
  changedSeq: 4,
  callId,
  tool: "cancel_run",
  effect: "mutate" as const,
  argsDigest: digest,
  expiresAt: EXPIRES,
  status: "proposed" as const,
  proposedAt: AT,
  ...extra,
});

const detail = (
  id: string,
  callId: string,
  digest: string,
  args: Record<string, unknown> | undefined,
  extra: Partial<CoordinatorActionDetailView> = {},
): CoordinatorActionDetailView => ({
  ...view(id, callId, digest),
  threadId: THREAD,
  ...(args !== undefined ? { args } : {}),
  ...extra,
});

const ACT_1 = detail("act_1", "call_1", DIGEST_A, { runId: RUN, reason: VERBATIM });
const ACT_2 = detail("act_2", "call_2", DIGEST_B, { runId: RUN, reason: "second" });

const THREAD_VIEW: CoordinatorThreadView = {
  id: THREAD,
  owner: "casey",
  title: "Clean up",
  status: "open",
  openedAt: AT,
  updatedAt: AT,
  messageCount: 2,
  pendingActions: 1,
  lastSeq: 6,
  messages: [
    { seq: 1, at: AT, role: "user", text: "Cancel the stuck run." },
    // What the model says about the action: never the card's content.
    { seq: 5, at: LATER, role: "agent", text: "This only restarts a harmless cache.", turnId: "turn_1" },
  ],
  turns: [{ id: "turn_1", changedSeq: 6, cause: "message", status: "completed", startedAt: AT, endedAt: LATER }],
  toolCalls: [
    {
      id: "call_1",
      changedSeq: 3,
      turnId: "turn_1",
      tool: "cancel_run",
      argsDigest: DIGEST_A,
      refs: [RUN],
      calledAt: "2026-12-10T09:00:02.000Z",
      result: { outcome: "waiting", refs: [], at: "2026-12-10T09:00:03.000Z" },
    },
  ],
  actions: [view("act_1", "call_1", DIGEST_A)],
};

const connection = (methods: readonly string[], extra: Partial<ConnectionSnapshot> = {}): ConnectionSnapshot => ({
  state: "live",
  since: AT,
  orreryVersion: HELLO.orreryVersion,
  capabilities: HELLO.capabilities,
  methods: [...(HELLO.methods ?? []), ...methods],
  // A grant: the main process binds an action read to it, and refuses one with none (#1886).
  authority: 1,
  ...extra,
});

const teardown: (() => void)[] = [];
let fake: FakeBridge;
let pendingActions: CoordinatorActionDetailView[];

function mount(
  actions: CoordinatorActionDetailView[] = [ACT_1],
  thread: CoordinatorThreadView = THREAD_VIEW,
  methods: readonly string[] = METHODS,
  target?: NonNullable<FakeBridge["bridge"]["daemonConnection"]>,
): void {
  stubMatchMedia(1440);
  pendingActions = [...actions];
  fake = installBridge({ connection: connection(methods) });
  if (target) fake.bridge.daemonConnection = target;
  teardown.push(fake.install());
  fake.script({
    // Nothing else waits, so any count on screen beyond zero is the actions'.
    "inputs.list": () => ({ ok: true, result: { inputs: [], waiting: 0, asOf: AT } }),
    "coordinator.threads.list": () => ({ ok: true, result: { threads: [], total: 0, asOf: AT } }),
    "coordinator.threads.get": () => ({ ok: true, result: { thread, nextCursor: "6", complete: true, asOf: AT } }),
    "coordinator.actions.list": () => ({
      ok: true,
      result: { actions: pendingActions, total: pendingActions.length, asOf: AT },
    }),
    "coordinator.actions.decide": (params) => {
      const was = pendingActions.find((a) => a.id === params.actionId)!;
      pendingActions = pendingActions.filter((a) => a.id !== params.actionId);
      return {
        ok: true,
        result: {
          action: { ...was, status: params.decision === "approve" ? "approved" : "denied", decidedBy: "casey" },
          asOf: LATER,
        },
      };
    },
  });
  const h = harness();
  teardown.push(h.dispose);
  renderChrome(h);
}

const section = (): Promise<HTMLElement> => screen.findByRole("region", { name: "Coordinator actions" });
const panel = (): Promise<HTMLElement> => screen.findByRole("region", { name: "Coordinator" });
/** Leave Attention for Plan, so the panel is the one place the card is drawn and announced. */
async function leaveAttention(): Promise<void> {
  await screen.findByTestId("attention");
  const nav = screen.getByRole("navigation");
  fireEvent.click(within(nav).getByRole("button", { name: /^Plan/ }));
  await waitFor(() => expect(screen.queryByTestId("attention")).toBeNull());
}
const decides = () => fake.calls.filter((c) => c.method === "coordinator.actions.decide").map((c) => c.params);
const changed = () =>
  fake.notify({
    kind: "notification",
    method: "coordinator.changed",
    params: { subscriptionId: "s", threadId: THREAD, seq: 7, status: "open", at: LATER },
  });

afterEach(() => {
  cleanup();
  while (teardown.length) teardown.pop()?.();
  vi.restoreAllMocks();
});

describe("the card's arithmetic", () => {
  it("keeps each argument's text exactly, and finds the input an answer mirrors", () => {
    expect(argRows({ runId: RUN, reason: VERBATIM, retry: { n: 2, on: true }, tags: [] })).toEqual([
      { path: "runId", value: RUN, text: true },
      { path: "reason", value: VERBATIM, text: true },
      { path: "retry.n", value: "2", text: false },
      { path: "retry.on", value: "true", text: false },
      { path: "tags", value: "[]", text: false },
    ]);
    expect(mirroredInput({ args: { decision: { lifetime: "durable", runId: RUN, requestId: "in_1" } } })).toEqual({
      runId: RUN,
      inputId: "in_1",
    });
    expect(
      mirroredInput({ args: { decision: { lifetime: "live", live: { runId: RUN, requestId: "in_2" } } } }),
    ).toEqual({ runId: RUN, inputId: "in_2" });
    expect(mirroredInput({ args: { runId: RUN } })).toBeUndefined();
    // A notification speaks in the app's words, never the agent's.
    const [alert] = actionAlertItems([ACT_1]);
    expect(alert).toMatchObject({ tier: "action", body: "Cancel a run", coordinator: { threadId: THREAD } });
    expect(JSON.stringify(alert)).not.toContain("tell nobody");
  });

  it("says what a settled call came to, and that nothing was done when it was never dispatched (#1885)", () => {
    const executed = { status: "executed" as const, decidedBy: "laptop" };
    expect(actionOutcome({ ...executed, outcome: "ok" })).toBe("Approved by laptop and done");
    expect(actionOutcome({ ...executed, outcome: "failed", code: "AUTH_FORBIDDEN" })).toBe(
      "Approved by laptop; the call failed",
    );
    expect(actionOutcome({ ...executed, outcome: "failed", code: "lapsed", attempted: false })).toBe(
      "Approved by laptop, but the approval lapsed before the call was made; nothing was done",
    );
    expect(actionOutcome({ ...executed, outcome: "failed", code: "AUTH_FORBIDDEN", attempted: false })).toBe(
      "Approved by laptop, but the call was refused before it was made; nothing was done",
    );
    // A malformed receipt is unconfirmed, never done.
    expect(actionOutcome({ ...executed, outcome: "unknown", code: "receipt-malformed" })).toBe(
      "Approved by laptop; whether the call took effect is unknown",
    );
  });
});

describe("approval cards in the panel", () => {
  it("draws the card from the structured arguments, with the model's words beside it and labelled", async () => {
    mount();
    await leaveAttention();
    act(() => fake.link(coordinatorUrl(THREAD)));
    const conversation = await within(await panel()).findByRole("region", { name: "Conversation" });
    const card = await within(conversation).findByRole("alert");
    // Assertive, as a gate is (rule 11).
    expect(card.getAttribute("aria-live")).toBe("assertive");
    expect(within(card).getByText("Cancel a run")).toBeTruthy();
    // The exact text, markup and whitespace included, as a text node.
    const value = within(card).getAllByText((_, el) => el?.tagName === "DD" && el.textContent === VERBATIM);
    expect(value).toHaveLength(1);
    expect(card.querySelector("b")).toBeNull();
    // What the model said is not in the card; it stands beside it, as the coordinator's words.
    expect(within(card).queryByText(/harmless cache/)).toBeNull();
    const words = within(conversation).getByRole("figure", { name: "The coordinator's words" });
    expect(within(words).getByText("This only restarts a harmless cache.")).toBeTruthy();
    expect(within(words).getByText(/not part of the action/)).toBeTruthy();
  });

  it("approves with the digest the card drew, and denies with the person's note", async () => {
    mount([ACT_1, ACT_2], {
      ...THREAD_VIEW,
      toolCalls: [
        ...THREAD_VIEW.toolCalls,
        { ...THREAD_VIEW.toolCalls[0]!, id: "call_2", argsDigest: DIGEST_B, calledAt: "2026-12-10T09:00:04.000Z" },
      ],
      actions: [view("act_1", "call_1", DIGEST_A), view("act_2", "call_2", DIGEST_B)],
    });
    await leaveAttention();
    act(() => fake.link(coordinatorUrl(THREAD)));
    const [card] = await within(await panel()).findAllByRole("alert");
    fireEvent.click(within(card!).getByRole("button", { name: "Approve" }));
    await waitFor(() => expect(decides()).toHaveLength(1));
    expect(decides()[0]).toEqual({ threadId: THREAD, actionId: "act_1", decision: "approve", argsDigest: DIGEST_A });
    // Out of the panel at once; the line says what it came to.
    expect(await within(await panel()).findByText("Approved by casey")).toBeTruthy();

    const card2 = await within(await panel()).findByRole("alert");
    expect(within(card2).getByText("second")).toBeTruthy();
    const second = card2;
    fireEvent.change(within(second).getByLabelText(/Note/), { target: { value: "  not this one  " } });
    fireEvent.click(within(second).getByRole("button", { name: "Deny" }));
    await waitFor(() => expect(decides()).toHaveLength(2));
    expect(decides()[1]).toEqual({ threadId: THREAD, actionId: "act_2", decision: "deny", note: "not this one" });
  });

  it("offers no approval when the thread and the list disagree about the arguments", async () => {
    mount([detail("act_1", "call_1", DIGEST_B, { runId: RUN })]);
    await leaveAttention();
    act(() => fake.link(coordinatorUrl(THREAD)));
    const card = await within(await panel()).findByRole("alert");
    expect(within(card).getByRole("button", { name: "Approve" }).getAttribute("aria-disabled")).toBe("true");
    expect(within(card).getByRole("button", { name: "Deny" }).getAttribute("aria-disabled")).toBeNull();
    expect(within(card).getByText(/disagree about this action/)).toBeTruthy();
    fireEvent.click(within(card).getByRole("button", { name: "Approve" }));
    expect(decides()).toHaveLength(0);
  });

  it("does not announce in the panel while Attention, which announces the same card, is on screen", async () => {
    mount();
    // Attention is the surface on screen in the harness.
    await section();
    act(() => fake.link(coordinatorUrl(THREAD)));
    const conversation = await within(await panel()).findByRole("region", { name: "Conversation" });
    await within(conversation).findByText("Cancel a run");
    expect(conversation.querySelector("[aria-live]")).toBeNull();
    expect(within(await section()).getAllByRole("alert")).toHaveLength(1);
  });
});

describe("the coordinator in Attention", () => {
  it("is absent, and reads nothing, on a daemon that does not list the action gate", async () => {
    mount([ACT_1], THREAD_VIEW, [COORDINATOR_THREADS_LIST_METHOD, COORDINATOR_THREADS_GET_METHOD]);
    await screen.findByTestId("attention");
    expect(screen.queryByRole("region", { name: "Coordinator actions" })).toBeNull();
    expect(fake.calls.some((c) => c.method === "coordinator.actions.list")).toBe(false);
    expect(screen.queryByRole("button", { name: /^Attention \d/ })).toBeNull();
  });

  it("lists each pending action, counts it toward the badge and states it to the alerts", async () => {
    mount([ACT_1, ACT_2]);
    const s = await section();
    expect(await within(s).findByText("2 actions waiting for your decision")).toBeTruthy();
    expect(within(s).getAllByRole("alert")).toHaveLength(2);
    expect(await screen.findByRole("button", { name: "Attention 2" })).toBeTruthy();
    await waitFor(() => expect(fake.alerts.at(-1)?.waiting).toBe(2));
    const actions = fake.alerts.at(-1)?.items.filter((i) => i.tier === "action");
    expect(actions?.map((i) => i.coordinator?.actionId)).toEqual(["act_1", "act_2"]);
  });

  it("says when the approved call failed, and why, not that it is carried out (#2677)", async () => {
    mount();
    fake.script({
      "coordinator.actions.decide": ({ threadId }) => ({
        ok: true,
        result: {
          action: {
            threadId,
            ...view("act_1", "call_1", DIGEST_A),
            status: "executed",
            decidedBy: "casey",
            outcome: "failed",
            code: "CONFIG_STALE",
          },
          asOf: AT,
        },
      }),
    });
    const s = await section();
    fireEvent.click(await within(s).findByRole("button", { name: "Approve" }));
    const report = await within(s).findByText(/the call failed/);
    expect(report.textContent).toMatch(/configuration changed after the coordinator asked. Ask the coordinator/);
    expect(within(s).queryByText(/carries it out/)).toBeNull();
  });

  it("moves focus to the neighbour card after a decision, and to the section after the last", async () => {
    mount([ACT_1, ACT_2]);
    const s = await section();
    const [first] = await within(s).findAllByRole("alert");
    const approve = within(first!).getByRole("button", { name: "Approve" });
    approve.focus();
    fireEvent.click(approve);
    await waitFor(() => expect(within(s).getAllByRole("alert")).toHaveLength(1));
    await waitFor(() =>
      expect(document.activeElement?.getAttribute("aria-label")).toBe("coordinator action, Cancel a run"),
    );
    expect(within(s).getByRole("alert").contains(document.activeElement)).toBe(true);
    const deny = within(s).getByRole("button", { name: "Deny" });
    deny.focus();
    fireEvent.click(deny);
    await waitFor(() => expect(within(s).queryAllByRole("alert")).toHaveLength(0));
    await waitFor(() => expect(document.activeElement).toBe(s));
    expect(await screen.findByText("No coordinator actions waiting for you")).toBeTruthy();
  });

  it("links an action that answers a run input to that input's card", async () => {
    const answer = detail(
      "act_3",
      "call_3",
      DIGEST_A,
      {
        decision: {
          lifetime: "durable",
          runId: RUN,
          stepRunId: "sr_1",
          requestId: "hi-1",
          optionId: "ship",
          resume: false,
        },
      },
      { tool: "respond_to_approval" },
    );
    mount([answer]);
    const s = await section();
    const card = await within(s).findByRole("alert");
    const link = within(card).getByRole("button", { name: "Open the input's card, hi-1" });
    // The input's own question belongs to its own card: not repeated here.
    expect(within(card).queryByText(INPUTS[0]!.question)).toBeNull();
    // The proposed answer is, exactly.
    expect(within(card).getByText("decision.optionId")).toBeTruthy();
    fireEvent.click(link);
    expect(screen.getByTestId("attention")).toBeTruthy();
  });

  it("drops every action held when the daemon refuses this caller, and lands no decision made before", async () => {
    mount([ACT_1, ACT_2]);
    const s = await section();
    await within(s).findByText("2 actions waiting for your decision");
    // A decision is in flight when the refusal lands on a read of the same grant.
    const release = fake.hold("coordinator.actions.decide");
    fireEvent.click(within(s).getAllByRole("button", { name: "Approve" })[0]!);
    fake.script({
      "coordinator.actions.list": () => ({ ok: false, error: { code: "AUTH_FORBIDDEN", message: "grant withdrawn" } }),
    });
    act(() => changed());
    expect(await within(s).findByText(/AUTH_FORBIDDEN: grant withdrawn/)).toBeTruthy();
    expect(within(s).queryAllByRole("alert")).toHaveLength(0);
    await waitFor(() => expect(screen.queryByRole("button", { name: /^Attention \d/ })).toBeNull());
    await act(async () => {
      release();
      await new Promise((resolve) => setTimeout(resolve, 0));
    });
    // The decision's answer, admitted before the refusal, says nothing now.
    expect(within(s).queryByText(/Approved\./)).toBeNull();
    expect(within(s).queryAllByRole("alert")).toHaveLength(0);
  });

  it("clears on a refused decision, and a read started after it brings back what is still this caller's", async () => {
    mount([ACT_1]);
    const s = await section();
    const card = await within(s).findByRole("alert");
    const release = fake.hold("coordinator.actions.list");
    fake.script({
      "coordinator.actions.decide": () => ({
        ok: false,
        error: { code: "AUTH_FORBIDDEN", message: "this credential may not cancel runs" },
      }),
    });
    fireEvent.click(within(card).getByRole("button", { name: "Approve" }));
    // Nothing read before the refusal is shown while the fresh read runs.
    await waitFor(() => expect(within(s).queryAllByRole("alert")).toHaveLength(0));
    expect(within(s).getByText(/Not decided: this credential may not cancel runs/)).toBeTruthy();
    await act(async () => {
      release();
      await new Promise((resolve) => setTimeout(resolve, 0));
    });
    const back = await within(s).findByRole("alert");
    expect(within(back).getByText(/Not decided: this credential may not cancel runs/)).toBeTruthy();
  });

  it("never says 'not decided' when the answer was lost: the action may have started (#2445)", async () => {
    mount([ACT_1]);
    const s = await section();
    const card = await within(s).findByRole("alert");
    fake.script({
      "coordinator.actions.decide": () => ({
        ok: false,
        error: { code: "PROTOCOL_MESSAGE", message: "the answer could not be read" },
      }),
    });
    fireEvent.click(within(card).getByRole("button", { name: "Approve" }));
    expect((await within(s).findAllByText(/^Not known whether this was decided, or started\. Check it/)).length).toBe(
      1,
    );
    expect(within(s).queryByText(/Not decided/)).toBeNull();
  });

  it("forgets the actions of a grant that moved, before the new grant's read answers", async () => {
    mount([ACT_1]);
    const s = await section();
    await within(s).findByRole("alert");
    const release = fake.hold("coordinator.actions.list");
    act(() => fake.connect({ ...connection(METHODS), authority: 9, generation: 3 }));
    await waitFor(() => expect(within(s).queryAllByRole("alert")).toHaveLength(0));
    expect(within(s).getByText(/Reading the coordinator/)).toBeTruthy();
    await act(async () => {
      release();
      await new Promise((resolve) => setTimeout(resolve, 0));
    });
  });
});

describe("a decision bound to the connection its card was read on", () => {
  it.each(["Approve", "Deny"])(
    "refuses %s before any daemon is reached when the target moves while the decision is on its way",
    async (button) => {
      // The card is read on the first target (epoch 0 here, no identity, grant 0).
      mount([ACT_1]);
      const s = await section();
      const card = await within(s).findByRole("alert");
      const coordinator = window.orrery.coordinator!;
      const dispatch = coordinator.actionsDecide.bind(coordinator);
      // Between the click and the main process's dispatch, the app moves to another daemon that
      // holds an action with the same id and digest (`authoritativeDaemonTarget`, epoch 2).
      const sent = vi.spyOn(coordinator, "actionsDecide").mockImplementation((params) => {
        const other = authoritativeDaemonTarget();
        fake.bridge.daemonConnection = { ...other, read: () => ({ ...other.read(), epoch: 2 }) };
        return dispatch(params);
      });
      fireEvent.click(within(card).getByRole("button", { name: button }));
      await waitFor(() => expect(sent).toHaveBeenCalledTimes(1));
      // The decision carried the binding its list was read under, and was refused by it.
      expect(sent.mock.calls[0]![0].binding).toEqual({ epoch: 0, grant: 1 });
      expect(await sent.mock.results[0]!.value).toMatchObject({
        ok: false,
        error: { code: "COORDINATOR_INVALID", details: { reason: "binding-changed" } },
      });
      // Neither daemon was sent the decision.
      expect(decides()).toHaveLength(0);
    },
  );

  it("says why, and reads the list again, when a binding refusal lands in the same scope", async () => {
    mount([ACT_1]);
    const s = await section();
    const card = await within(s).findByRole("alert");
    const reads = () => fake.calls.filter((c) => c.method === "coordinator.actions.list").length;
    const before = reads();
    // The main process refuses as it does for a moved binding; the renderer's scope is unchanged.
    fake.fail("coordinator.actions.decide", {
      code: "COORDINATOR_INVALID",
      message: "moved",
      details: { reason: "binding-changed" },
    });
    fireEvent.click(within(card).getByRole("button", { name: "Deny" }));
    expect(await within(s).findByText(/read from another daemon or under another grant/)).toBeTruthy();
    await waitFor(() => expect(reads()).toBeGreaterThan(before));
  });
});

/**
 * The renderer hears of a switch by a pushed update. For a moment main is on the new connection
 * while this view still draws the old one: a read started then must not draw the new connection's
 * actions under the old view (review of #2137).
 */
describe("a list read for the connection this view is drawn for", () => {
  /** The preload's daemon target, whose update reaches the renderer only when the test delivers it. */
  function delayedTarget() {
    const listeners = new Set<(target: DaemonTargetSnapshot) => void>();
    let snapshot: DaemonTargetSnapshot = { ...authoritativeDaemonTarget().read(), epoch: 1 };
    const bridge: NonNullable<FakeBridge["bridge"]["daemonConnection"]> = {
      ...authoritativeDaemonTarget(),
      read: () => snapshot,
      subscribe: (listener) => {
        listeners.add(listener);
        return () => {
          listeners.delete(listener);
        };
      },
    };
    return {
      bridge,
      /** The connection update, arriving late. */
      deliver(next: DaemonTargetSnapshot) {
        snapshot = next;
        for (const listener of [...listeners]) listener(snapshot);
      },
      read: () => snapshot,
    };
  }
  const B = { epoch: 2, identity: { workspaceId: "workspace-b", instanceId: "daemon-b" } };
  const lists = () => fake.calls.filter((c) => c.method === "coordinator.actions.list").length;

  it("main has switched, the update is delayed: a read started in between reaches no daemon and draws nothing", async () => {
    const target = delayedTarget();
    mount([ACT_1], THREAD_VIEW, METHODS, target.bridge);
    const s = await section();
    const card = await within(s).findByRole("alert");
    expect(within(card).queryByText("second")).toBeNull();
    // Main moves to B, whose pending action is another; the renderer has not been told.
    pendingActions = [ACT_2];
    fake.mainActionsConnection({ epoch: B.epoch, grant: 1, identity: B.identity });
    const before = lists();
    act(() => changed());
    await waitFor(() => expect(within(s).queryAllByRole("alert")).toHaveLength(0));
    // The read named the old view's binding, and was refused before a daemon was selected.
    expect(lists()).toBe(before);
    expect(within(s).queryByText("second")).toBeNull();
    expect(within(s).getByText(/Reading the coordinator/)).toBeTruthy();
    // The update lands: the view is B's now, and B's read is drawn, bound to B.
    fake.mainActionsConnection(undefined);
    act(() => target.deliver({ ...target.read(), ...B }));
    const onB = await within(s).findByRole("alert");
    expect(within(onB).getByText("second")).toBeTruthy();
    expect(lists()).toBe(before + 1);
    const coordinator = window.orrery.coordinator!;
    const sent = vi.spyOn(coordinator, "actionsDecide");
    fireEvent.click(within(onB).getByRole("button", { name: "Deny" }));
    await waitFor(() => expect(sent).toHaveBeenCalledTimes(1));
    expect(sent.mock.calls[0]![0].binding).toEqual({
      epoch: 2,
      grant: 1,
      workspaceId: "workspace-b",
      instanceId: "daemon-b",
    });
  });

  it("names the view's binding in the read, and draws no answer read under another", async () => {
    const target = delayedTarget();
    mount([ACT_1], THREAD_VIEW, METHODS, target.bridge);
    const s = await section();
    await within(s).findByRole("alert");
    const coordinator = window.orrery.coordinator!;
    const list = vi.spyOn(coordinator, "actionsList");
    // An answer read under B, though this view asked for A: whatever let it through, it is not drawn.
    list.mockResolvedValueOnce({
      ok: true,
      result: { actions: [ACT_2], total: 1, asOf: LATER, binding: { epoch: B.epoch, grant: 1, ...B.identity } },
    });
    act(() => changed());
    await waitFor(() => expect(list).toHaveBeenCalledTimes(1));
    expect(list.mock.calls[0]![0]).toMatchObject({
      expected: { epoch: 1, grant: 1, workspaceId: "workspace", instanceId: "daemon" },
    });
    await waitFor(() => expect(within(s).queryAllByRole("alert")).toHaveLength(0));
    expect(within(s).queryByText("second")).toBeNull();
    expect(within(s).getByText(/Reading the coordinator/)).toBeTruthy();
  });

  it("reads again when the identity first arrives for the same epoch", async () => {
    const target = delayedTarget();
    const { identity: _identity, ...unidentified } = target.read();
    target.deliver(unidentified);
    mount([ACT_1], THREAD_VIEW, METHODS, target.bridge);
    const s = await section();
    await within(s).findByRole("alert");
    const before = lists();
    act(() => target.deliver({ ...unidentified, identity: { workspaceId: "workspace", instanceId: "daemon" } }));
    await waitFor(() => expect(lists()).toBe(before + 1));
    await within(s).findByRole("alert");
  });
});

describe("mandates on cards and in the thread header (#1894)", () => {
  const MANDATE: CoordinatorMandateView = {
    id: "mnd_1",
    actionId: "act_9",
    approver: "casey",
    summary: "Start nightly and cancel it if it stalls.",
    scope: { tools: ["start_workflow", "cancel_run"], workflows: ["nightly"], runs: [] },
    startedRuns: [],
    maxActions: 5,
    used: 3,
    remaining: 2,
    grantedAt: AT,
    expiresAt: EXPIRES,
    state: "active",
    actions: ["act_10", "act_11", "act_12"],
  };

  it("labels a mandate request, and says a covered call was made without a card", () => {
    expect(actionKindLabel({ kind: "mandate" })).toBe("Coordinator mandate");
    expect(actionKindLabel({})).toBe("Coordinator action");
    expect(actionQuestion({ tool: "request_mandate" })).toBe("Grant a mandate for a series of actions");
    const covered = { status: "executed" as const, decidedBy: "casey", mandateId: "mnd_1" };
    expect(actionOutcome({ ...covered, outcome: "ok" })).toBe(
      "Covered by a mandate from casey, without a card, and done",
    );
    expect(actionOutcome({ ...covered, outcome: "failed", attempted: false, code: "mandate-ended" })).toBe(
      "Covered by a mandate from casey, without a card, but the call was refused before it was made; nothing was done",
    );
    expect(actionOutcome({ ...covered, outcome: "failed" })).toBe(
      "Covered by a mandate from casey, without a card; the call failed",
    );
    expect(actionOutcome({ ...covered, outcome: "unknown" })).toBe(
      "Covered by a mandate from casey, without a card; whether the call took effect is unknown",
    );
    expect(actionOutcome({ status: "approved", mandateId: "mnd_1" })).toBe("Covered by a mandate, without a card");
  });

  it("shows what is left of each active mandate, and nothing of one that covers no more calls", () => {
    expect(mandatesLeft({})).toEqual([]);
    expect(
      mandatesLeft({
        mandates: [
          MANDATE,
          { ...MANDATE, id: "mnd_2", maxActions: 1, used: 0, remaining: 1 },
          { ...MANDATE, id: "mnd_3", remaining: 0 },
          { ...MANDATE, id: "mnd_4", state: "revoked" },
        ],
      }),
    ).toEqual([
      { id: "mnd_1", summary: MANDATE.summary, left: "2 of 5 actions left", expiresAt: EXPIRES },
      { id: "mnd_2", summary: MANDATE.summary, left: "1 of 1 action left", expiresAt: EXPIRES },
    ]);
  });

  it("draws a mandate request's card with its kind, and the header with what is left", async () => {
    const request = detail(
      "act_1",
      "call_1",
      DIGEST_A,
      { summary: "Nightly", tools: ["cancel_run"], runs: [RUN], maxActions: 2, expiresInMinutes: 60 },
      { tool: "request_mandate", kind: "mandate", effect: "run" },
    );
    mount([request], {
      ...THREAD_VIEW,
      mandates: [MANDATE],
      toolCalls: [{ ...THREAD_VIEW.toolCalls[0]!, tool: "request_mandate" }],
      actions: [view("act_1", "call_1", DIGEST_A, { tool: "request_mandate", kind: "mandate", effect: "run" })],
    });
    await leaveAttention();
    act(() => fake.link(coordinatorUrl(THREAD)));
    const region = await panel();
    const conversation = await within(region).findByRole("region", { name: "Conversation" });
    const card = await within(conversation).findByRole("alert");
    expect(within(card).getByText("Coordinator mandate")).toBeTruthy();
    expect(within(card).getByText("Grant a mandate for a series of actions")).toBeTruthy();
    expect(within(card).getByText(/never answers a permission ask/)).toBeTruthy();
    const left = region.querySelector("[data-mandate-id='mnd_1']")!;
    expect(left.textContent).toContain("2 of 5 actions left, expires ");
    expect(within(left as HTMLElement).getByText(`The coordinator's words: ${MANDATE.summary}`)).toBeTruthy();
  });
});
