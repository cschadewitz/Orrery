/**
 * A coordinator decision is bound to the connection its card was read on (#1886, review of
 * #2137). Two harmless targets hold an action with the same id and the same digest; a card read on
 * one must never decide on the other, Approve or Deny, and a grant that moves under the card, or
 * under the list read itself, refuses too. Driven through the Electron-free module that
 * `main/index.ts` dispatches through, with fake daemons, a switchable target and delayed answers.
 */
import { readFileSync } from "node:fs";
import { describe, expect, it, vi } from "vitest";
import type {
  CoordinatorActionDetailView,
  CoordinatorActionsDecideParams,
  CoordinatorActionsDecideResult,
  CoordinatorActionsListResult,
} from "@orrery/protocol";
import {
  BindingRefusal,
  currentBinding,
  decideBound,
  listBound,
  type ActionsClient,
  type BindingSource,
} from "../src/main/coordinator-actions-binding.js";

const AT = "2026-12-10T09:00:00.000Z";
const THREAD = "thr_01M4MA2C7QZ8Y5D3N0K6WXR4TB";
/** One id and one digest, on both targets. */
const ACTION_ID = "act_1";
const DIGEST = `sha256:${"a".repeat(64)}`;

const ACTION: CoordinatorActionDetailView = {
  id: ACTION_ID,
  changedSeq: 4,
  callId: "call_1",
  tool: "cancel_run",
  effect: "mutate",
  argsDigest: DIGEST,
  expiresAt: "2026-12-11T09:00:00.000Z",
  status: "proposed",
  proposedAt: AT,
  threadId: THREAD,
  args: { runId: "run_01M4M8A1WDAQMMX98Q6KJH7X8P", reason: "harmless" },
};

/** A fake daemon: answers the list with the one action, and records every decision it is sent. */
function daemon(name: string) {
  const decided: CoordinatorActionsDecideParams[] = [];
  let hold: Promise<void> | undefined;
  const client: ActionsClient = {
    coordinatorActionsList: async (): Promise<CoordinatorActionsListResult> => {
      await hold;
      return { actions: [ACTION], total: 1, asOf: AT };
    },
    coordinatorActionsDecide: async (params): Promise<CoordinatorActionsDecideResult> => {
      decided.push(params);
      return {
        action: { ...ACTION, status: params.decision === "approve" ? "approved" : "denied", decidedBy: name },
        asOf: AT,
      };
    },
  };
  return {
    client,
    decided,
    /** Hold the next list answer until the returned release is called. */
    holdList(): () => void {
      let release!: () => void;
      hold = new Promise((resolve) => (release = resolve));
      return release;
    },
  };
}

/** The app's connection: one focused target at a time, as `workspace` and `connection` are. */
function app() {
  const a = daemon("a");
  const b = daemon("b");
  const targets = {
    a: { epoch: 1, identity: { workspaceId: "ws-a", instanceId: "in-a" }, daemon: a },
    b: { epoch: 2, identity: { workspaceId: "ws-b", instanceId: "in-b" }, daemon: b },
  };
  let focused: keyof typeof targets = "a";
  let grant: number | undefined = 1;
  const selected = vi.fn((): ActionsClient => targets[focused].daemon.client);
  const source: BindingSource = {
    epoch: () => targets[focused].epoch,
    grant: () => grant,
    identity: () => targets[focused].identity,
  };
  return {
    a,
    b,
    source,
    /** `client()`: counted, so a refusal can be shown to come before it is read. */
    client: selected,
    focus(to: keyof typeof targets) {
      focused = to;
    },
    setGrant(to: number | undefined) {
      grant = to;
    },
  };
}

/** The binding of a view that is up to date: what the renderer names when nothing has moved. */
const view = (t: ReturnType<typeof app>) => currentBinding(t.source)!;

const approve = { threadId: THREAD, actionId: ACTION_ID, decision: "approve" as const, argsDigest: DIGEST };
const deny = { threadId: THREAD, actionId: ACTION_ID, decision: "deny" as const, note: "no" };

async function refusal(run: Promise<unknown>): Promise<BindingRefusal> {
  const e = await run.then(
    () => undefined,
    (error: unknown) => error,
  );
  expect(e).toBeInstanceOf(BindingRefusal);
  const refused = e as BindingRefusal;
  expect(refused.error.code).toBe("COORDINATOR_INVALID");
  expect(refused.error.details).toEqual({ reason: "binding-changed" });
  return refused;
}

describe("the list carries the connection it was read on", () => {
  it("returns the target epoch, grant and identity beside the daemon's answer", async () => {
    const t = app();
    const read = await listBound(t.source, t.client, { status: ["proposed"], expected: view(t) });
    expect(read.actions).toEqual([ACTION]);
    expect(read.binding).toEqual({ epoch: 1, grant: 1, workspaceId: "ws-a", instanceId: "in-a" });
  });

  it("is refused, and reads no daemon, with no grant to bind to", async () => {
    const t = app();
    const expected = view(t);
    t.setGrant(undefined);
    await refusal(listBound(t.source, t.client, { expected }));
    expect(t.client).not.toHaveBeenCalled();
  });

  it("is refused when the grant moves while the read is in flight", async () => {
    const t = app();
    const release = t.a.holdList();
    const reading = listBound(t.source, t.client, { expected: view(t) });
    t.setGrant(2);
    release();
    await refusal(reading);
  });

  it("is refused when the target moves while the read is in flight", async () => {
    const t = app();
    const release = t.a.holdList();
    const reading = listBound(t.source, t.client, { expected: view(t) });
    t.focus("b");
    release();
    await refusal(reading);
  });
});

describe("a read names the view's binding, and is refused before a client is selected on any other", () => {
  it("main has switched to B but the view has not heard yet: the read reaches neither daemon", async () => {
    const t = app();
    // The view is drawn for A.
    const onA = await listBound(t.source, t.client, { expected: view(t) });
    t.client.mockClear();
    // Main switches to B; the renderer's connection update is still on its way, so a read started
    // now still names A.
    t.focus("b");
    const read = vi.spyOn(t.b.client, "coordinatorActionsList");
    await refusal(listBound(t.source, t.client, { status: ["proposed"], expected: onA.binding }));
    expect(t.client).not.toHaveBeenCalled();
    expect(read).not.toHaveBeenCalled();
    // Once the view is told of B, a read naming B is answered under B.
    const onB = await listBound(t.source, t.client, { expected: view(t) });
    expect(onB.binding).toEqual({ epoch: 2, grant: 1, workspaceId: "ws-b", instanceId: "in-b" });
  });

  it("is refused when the grant or the identity named is not the one of the moment", async () => {
    const t = app();
    const { binding } = await listBound(t.source, t.client, { expected: view(t) });
    t.client.mockClear();
    t.setGrant(2);
    await refusal(listBound(t.source, t.client, { expected: binding }));
    t.setGrant(1);
    await refusal(listBound(t.source, t.client, { expected: { ...binding, instanceId: "in-other" } }));
    // A view that has not yet heard the identity names none; main, which has it, refuses.
    await refusal(listBound(t.source, t.client, { expected: { epoch: 1, grant: 1 } }));
    expect(t.client).not.toHaveBeenCalled();
  });

  it("refuses a missing or malformed expected binding, and never sends it to the daemon", async () => {
    const t = app();
    const bad: unknown[] = [
      undefined,
      null,
      "1:1",
      { epoch: 1 },
      { epoch: "1", grant: 1, workspaceId: "ws-a", instanceId: "in-a" },
      { epoch: 1, grant: 1, workspaceId: "ws-a", instanceId: "in-a", extra: true },
    ];
    for (const expected of bad) await refusal(listBound(t.source, t.client, { expected }));
    await refusal(listBound(t.source, t.client, {}));
    expect(t.client).not.toHaveBeenCalled();
    const read = vi.spyOn(t.a.client, "coordinatorActionsList");
    await listBound(t.source, t.client, { status: ["proposed"], expected: view(t) });
    expect(read).toHaveBeenCalledWith({ status: ["proposed"] });
  });
});

describe("a decision is refused on any other connection, before a client is selected", () => {
  it("two targets, one action id and one digest: a card read on A decides neither A nor B once B is focused", async () => {
    const t = app();
    const { binding } = await listBound(t.source, t.client, { expected: view(t) });
    t.client.mockClear();
    // The person switches to B, which holds an action with the very same id and digest.
    t.focus("b");
    expect((await listBound(t.source, t.client, { expected: view(t) })).actions[0]).toMatchObject({
      id: ACTION_ID,
      argsDigest: DIGEST,
    });
    t.client.mockClear();

    await refusal(decideBound(t.source, t.client, { ...approve, binding }));
    await refusal(decideBound(t.source, t.client, { ...deny, binding }));
    expect(t.client).not.toHaveBeenCalled();
    expect(t.a.decided).toEqual([]);
    expect(t.b.decided).toEqual([]);

    // B's own card, read on B, decides on B only; the binding is not sent to the daemon.
    const onB = await listBound(t.source, t.client, { expected: view(t) });
    await decideBound(t.source, t.client, { ...approve, binding: onB.binding });
    expect(t.b.decided).toEqual([approve]);
    expect(t.a.decided).toEqual([]);
  });

  it("refuses Approve and Deny when the grant moved on the same target", async () => {
    const t = app();
    const { binding } = await listBound(t.source, t.client, { expected: view(t) });
    t.client.mockClear();
    t.setGrant(2);
    await refusal(decideBound(t.source, t.client, { ...approve, binding }));
    await refusal(decideBound(t.source, t.client, { ...deny, binding }));
    t.setGrant(undefined);
    await refusal(decideBound(t.source, t.client, { ...deny, binding }));
    expect(t.client).not.toHaveBeenCalled();
    expect(t.a.decided).toEqual([]);
  });

  it("refuses when the same epoch answers with another daemon identity", async () => {
    const t = app();
    const { binding } = await listBound(t.source, t.client, { expected: view(t) });
    t.client.mockClear();
    await refusal(decideBound(t.source, t.client, { ...approve, binding: { ...binding, instanceId: "in-other" } }));
    await refusal(decideBound(t.source, t.client, { ...approve, binding: { epoch: 1, grant: 1 } }));
    expect(t.client).not.toHaveBeenCalled();
  });

  it("refuses a missing or malformed binding", async () => {
    const t = app();
    const bad: unknown[] = [
      undefined,
      null,
      "1:1",
      { epoch: 1 },
      { epoch: "1", grant: 1, workspaceId: "ws-a", instanceId: "in-a" },
      { epoch: 1, grant: 1, workspaceId: "ws-a" },
      { epoch: 1, grant: 1, workspaceId: "ws-a", instanceId: "in-a", extra: true },
    ];
    for (const binding of bad) await refusal(decideBound(t.source, t.client, { ...deny, binding }));
    expect(t.client).not.toHaveBeenCalled();
    expect(t.a.decided).toEqual([]);
  });

  it("decides on the connection the card was read on, sending the daemon's params alone", async () => {
    const t = app();
    const { binding } = await listBound(t.source, t.client, { expected: view(t) });
    expect(currentBinding(t.source)).toEqual(binding);
    await decideBound(t.source, t.client, { ...deny, binding });
    expect(t.a.decided).toEqual([deny]);
  });
});

it("main dispatches both action channels through the binding, and answers its refusal", () => {
  const main = readFileSync(new URL("../src/main/index.ts", import.meta.url), "utf8");
  expect(main).toMatch(/handle\("orrery:coordinator\.actions\.list",[^;]*listBound\(actionsBinding, client,/);
  expect(main).toMatch(/handle\("orrery:coordinator\.actions\.decide",[^;]*decideBound\(actionsBinding, client,/);
  expect(main).not.toContain("client().coordinatorActionsDecide");
  expect(main).toContain("if (e instanceof BindingRefusal) return { ok: false, error: e.error };");
});
