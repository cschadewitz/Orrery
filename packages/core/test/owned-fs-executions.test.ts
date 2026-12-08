/** Reading Orrery's own file executor's record (#703). */
import { describe, expect, it } from "vitest";
import { ownedFsExecutions, ownedFsIoProvesTarget, type OrreryEvent } from "../src/index.js";

let seq = 0;
const ev = (type: string, payload: Record<string, unknown>): OrreryEvent =>
  ({ id: `evt_${seq}`, seq: seq++, runId: "run_1", at: "2026-01-01T00:00:00.000Z", type, payload }) as OrreryEvent;
const authorized = (operationId: string) =>
  ev("agent.fs.authorized", {
    stepRunId: "s",
    sessionId: "x",
    turnId: "t",
    operationId,
    access: "write",
    display: "a",
    io: "bound",
    decision: "allow",
  });
const completed = (operationId: string, outcome: string, at: { stepRunId?: string; turnId?: string } = {}) =>
  ev("agent.fs.completed", { stepRunId: "s", sessionId: "x", turnId: "t", ...at, operationId, outcome });

describe("ownedFsExecutions", () => {
  it("gives each authorization its outcome, and none is execution-unknown", () => {
    const ops = ownedFsExecutions([
      authorized("a"),
      completed("a", "completed"),
      authorized("b"),
      completed("b", "failed"),
      authorized("c"),
      completed("c", "not-dispatched"),
      authorized("d"),
    ]);
    expect(ops.map((o) => [o.operationId, o.state])).toEqual([
      ["a", "completed"],
      ["b", "failed"],
      ["c", "not-dispatched"],
      ["d", "execution-unknown"],
    ]);
  });

  it("takes an outcome once, only after its authorization, and never lets a repeat reset it", () => {
    const ops = ownedFsExecutions([
      completed("a", "completed"),
      authorized("a"),
      authorized("b"),
      completed("b", "failed"),
      completed("b", "completed"),
      authorized("b"),
    ]);
    expect(ops.map((o) => [o.operationId, o.state])).toEqual([
      ["a", "execution-unknown"],
      ["b", "failed"],
    ]);
  });

  it("reads a write whose effect is unknown as execution-unknown, and marks it", () => {
    const [op] = ownedFsExecutions([authorized("a"), completed("a", "effect-unknown"), completed("a", "completed")]);
    expect(op).toMatchObject({ state: "execution-unknown", effectUnknown: true });
  });

  it("takes an outcome only from the step and turn its authorization was made in", () => {
    const ops = ownedFsExecutions([
      authorized("a"),
      completed("a", "completed", { stepRunId: "other" }),
      authorized("b"),
      completed("b", "completed", { turnId: "other" }),
    ]);
    expect(ops.map((o) => o.state)).toEqual(["execution-unknown", "execution-unknown"]);
  });
});

describe("which recorded I/O proves it reached the authorized file (#1032)", () => {
  it("counts only bound I/O: compatibility and remote unbound I/O are best effort, never proof", () => {
    expect(ownedFsIoProvesTarget("bound")).toBe(true);
    expect(ownedFsIoProvesTarget("compatibility")).toBe(false);
    expect(ownedFsIoProvesTarget("unbound")).toBe(false);
  });
});
