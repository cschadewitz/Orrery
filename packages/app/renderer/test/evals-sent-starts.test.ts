// @vitest-environment happy-dom
/** What is kept of a start whose answer is late (#2475): only its own sending's answer may change it. */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, renderHook } from "@testing-library/react";
import type { BridgeResult } from "../../src/bridge.js";
import { forgetSentStarts, useSentStart } from "../src/evals/sent-starts.js";
import { LOST, SUITE_ID, experimentId, installEvals, planView } from "./fixtures-evals.js";
import { installBridge } from "./harness.js";

type Reply = BridgeResult<never>;
const STARTED = { ok: true, result: {} } as Reply;
const lost: Reply = { ok: false, error: LOST };
const A = planView({ experimentId: experimentId(50) });
const B = planView({ experimentId: experimentId(51) });

let uninstall: () => void;
/** One for each start sent, in order: answers it. */
let replies: ((reply: Reply) => void)[];

beforeEach(() => {
  const fake = installBridge();
  uninstall = fake.install();
  installEvals(fake);
  replies = [];
  vi.spyOn(window.orrery.evals!, "start").mockImplementation(
    () => new Promise((resolve) => void replies.push(resolve)),
  );
});
afterEach(() => {
  cleanup();
  forgetSentStarts();
  vi.restoreAllMocks();
  uninstall();
});

const answer = (at: number, reply: Reply): Promise<void> =>
  act(async () => {
    replies[at]!(reply);
    await Promise.resolve();
  });

/** A is lost and sent again; it is found while that is on its way, and B is sent. */
async function overlapping() {
  const { result } = renderHook(() => useSentStart(SUITE_ID));
  act(() => void result.current.send(A, "binding"));
  await answer(0, lost);
  act(() => void result.current.send(A, "binding"));
  act(() => result.current.found(A.experimentId));
  expect(result.current.start).toBeUndefined();
  act(() => void result.current.send(B, "binding"));
  return result;
}

describe("a late answer to a start that was found", () => {
  it.each<[string, Reply]>([
    ["success", STARTED],
    ["loss", lost],
    ["refusal", { ok: false, error: { code: "AUTH_FORBIDDEN", message: "no" } }],
    ["stale plan", { ok: false, error: { code: "REVISION_STALE", message: "changed" } }],
  ])("leaves a newer one as it is: %s", async (_, late) => {
    const result = await overlapping();
    await answer(1, late);
    expect(result.current.start).toMatchObject({ plan: { experimentId: B.experimentId }, sending: true });
    await answer(2, lost);
    expect(result.current.start).toMatchObject({ plan: { experimentId: B.experimentId }, sending: false, lost: LOST });
  });

  it("brings nothing back when there is no newer one", async () => {
    const { result } = renderHook(() => useSentStart(SUITE_ID));
    act(() => void result.current.send(A, "binding"));
    act(() => result.current.found(A.experimentId));
    await answer(0, lost);
    expect(result.current.start).toBeUndefined();
  });

  it("is not cleared by finding another experiment", async () => {
    const result = await overlapping();
    act(() => result.current.found(A.experimentId));
    expect(result.current.start?.plan.experimentId).toBe(B.experimentId);
  });
});
