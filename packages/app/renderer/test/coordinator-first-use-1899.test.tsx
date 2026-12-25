// @vitest-environment happy-dom
/**
 * A first-use card (#1899, incubating flag `coordinator`): the first call a thread makes on a linked
 * daemon is proposed as an action whose arguments carry, under `firstUse`, the store that daemon's
 * discovery named. The card asks to let the coordinator use that daemon, names it, and shows the
 * store among the arguments the approval binds.
 */
import { afterEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { ActionCard } from "../src/coordinator/action-card.js";
import {
  actionQuestion,
  cardRows,
  isFirstUseAction,
  type BoundCoordinatorAction,
} from "../src/coordinator/actions-model.js";

afterEach(cleanup);

const AT = "2026-12-10T09:00:00.000Z";
const EXPIRES = "2026-12-11T09:00:00.000Z";
const DIGEST = `sha256:${"b".repeat(64)}`;
const TARGET = {
  workspaceId: "6f1f0d8e-4f5e-4b8a-9a43-0d1c2b3a4f5e",
  instanceId: "1d2c3b4a-5f6e-4d7c-8b9a-0f1e2d3c4b5a",
};

const firstUse = (extra: Partial<BoundCoordinatorAction> = {}): BoundCoordinatorAction => ({
  id: "act_1",
  changedSeq: 4,
  callId: "call_1",
  tool: "list_runs",
  effect: "mutate",
  argsDigest: DIGEST,
  daemon: "box",
  expiresAt: EXPIRES,
  status: "proposed",
  proposedAt: AT,
  threadId: "thr_01M4MA2C7QZ8Y5D3N0K6WXR4TB",
  args: { daemon: "box", firstUse: { target: TARGET } },
  binding: { epoch: 1, grant: 1 },
  ...extra,
});

describe("a first-use card (#1899)", () => {
  it("is told apart from the call itself only by the daemon's own key and a linked daemon", () => {
    expect(isFirstUseAction(firstUse())).toBe(true);
    expect(actionQuestion(firstUse())).toBe("Let the coordinator use a linked daemon in this thread");
    // Without a daemon, or without the key, it is the tool's own card.
    const { daemon: _daemon, ...here } = firstUse();
    expect(isFirstUseAction(here)).toBe(false);
    expect(isFirstUseAction(firstUse({ args: { daemon: "box" } }))).toBe(false);
    expect(isFirstUseAction({ daemon: "box", args: ["firstUse"] })).toBe(false);
    expect(isFirstUseAction({ daemon: "box", args: null })).toBe(false);
    expect(isFirstUseAction({ daemon: "box" })).toBe(false);
    expect(actionQuestion({ tool: "cancel_run", daemon: "box", args: { runId: "r" } })).toBe("Cancel a run");
  });

  it("says when it asks again because the daemon is not the one approved (#2255)", () => {
    const replaces = { ...TARGET, instanceId: "5b4a3c2d-6f5e-4c7d-9b8a-3e2d1f0c5a4b" };
    const again = firstUse({ args: { daemon: "box", firstUse: { target: TARGET, replaces } } });
    expect(actionQuestion(again)).toBe("Let the coordinator use a linked daemon again: it restarted or changed");
    render(<ActionCard action={again} announce={false} pending={false} onDecide={vi.fn()} />);
    expect(screen.getByRole("region").textContent).toContain(replaces.instanceId);
  });

  it("names the daemon and shows the store it would bind, and approves that digest", () => {
    const onDecide = vi.fn();
    render(<ActionCard action={firstUse()} announce={false} pending={false} onDecide={onDecide} />);
    const card = screen.getByRole("region", {
      name: /coordinator action, Let the coordinator use a linked daemon in this thread/,
    });
    expect(card.textContent).toContain("on box");
    const paths = cardRows(firstUse()).map((row) => row.path);
    expect(paths).toEqual(
      expect.arrayContaining(["daemon", "firstUse.target.workspaceId", "firstUse.target.instanceId"]),
    );
    expect(card.textContent).toContain(TARGET.instanceId);
    fireEvent.click(within(card).getByRole("button", { name: "Approve" }));
    expect(onDecide).toHaveBeenCalledWith(expect.objectContaining({ argsDigest: DIGEST }), "approve", "");
  });
});
