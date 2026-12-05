/** A person's note beside a live answer reaches the session that asked, before the answer (#1174). */
import { expect, it, vi } from "vitest";
import { memoryStores } from "@orrery/store";
import type { HumanInputQuery } from "../src/human-input.js";
import { LiveHumanInput, type LiveDecisionTarget, type LiveInputBinding } from "../src/live-input.js";

async function ask(onNote: (note: string) => void) {
  const stores = memoryStores();
  const lease = await stores.leases.acquire({ resource: "run:run", holder: "owner" });
  const port = new LiveHumanInput("boot");
  const emitOwned = vi.fn(async () => ({ type: "human.answered", id: "evt_1", runId: "run" }));
  const live: LiveInputBinding = {
    identity: { instanceId: "boot", sessionId: "session", turnId: "turn", invocationId: "invocation" },
    signal: new AbortController().signal,
    withOwnership: (operation) => stores.leases.withOwnership(lease, operation),
    emitOwned,
  };
  const query: HumanInputQuery = {
    runId: "run",
    stepRunId: "step",
    requestId: "request",
    kind: "permission",
    question: "Execute?",
    options: [
      { id: "accept", label: "Allow once" },
      { id: "decline", label: "Decline", destructive: true },
    ],
    context: {},
    live,
    onNote,
  };
  const target: LiveDecisionTarget = { ...live.identity, runId: "run", stepRunId: "step", requestId: "request" };
  const result = port.ask(query);
  const answer = (optionId: string, note?: string) =>
    port.answer(
      { target, optionId, ...(note !== undefined ? { note } : {}) },
      { actor: { principalId: "alice", credentialId: "credential" }, authorize: async () => {} },
    );
  return { result, answer, emitOwned };
}

it("hands the note to the asker before the answer settles, and records it on the answer", async () => {
  const order: string[] = [];
  const f = await ask((note) => order.push(`note:${note}`));
  void f.result.then((answer) => order.push(`answer:${answer}`));
  await f.answer("decline", "use the fixture instead");
  await f.result;
  expect(order).toEqual(["note:use the fixture instead", "answer:decline"]);
  expect(f.emitOwned).toHaveBeenCalledWith(
    expect.objectContaining({ payload: expect.objectContaining({ note: "use the fixture instead" }) }),
  );
});

it("calls nothing for an answer without a note", async () => {
  const onNote = vi.fn();
  const f = await ask(onNote);
  await f.answer("decline");
  await expect(f.result).resolves.toBe("decline");
  expect(onNote).not.toHaveBeenCalled();
});
