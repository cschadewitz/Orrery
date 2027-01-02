/**
 * When a daemon that is about to be killed counts as done with the usage of its runs: after a build,
 * `node --test rust/conformance/compare/usage-written.test.mjs`.
 */
import assert from "node:assert/strict";
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { usageWritten } from "./workspace.mjs";

const NEVER = /the usage of what ended was never written down/;
const event = (runId, seq, type, payload = {}) => ({ id: `evt_${runId}_${seq}`, seq, runId, type, payload });
const turned = (runId) => [
  event(runId, 0, "run.created"),
  event(runId, 1, "agent.turn.started", { sessionId: "sess_1", stepRunId: "step_1" }),
  event(runId, 2, "agent.update", { sessionId: "sess_1", update: { kind: "usage_update", cost: { amount: 1 } } }),
];
const ended = (runId) => [...turned(runId), event(runId, 3, "run.completed")];
/** What the ledger keeps of a run: the last event of its log that says of usage, which its end does not. */
const receipt = (runId, { seq = 2, eventId = `evt_${runId}_${seq}` } = {}) => ({ runId, seq, eventId });

/** A workspace whose daemon has begun with `before` in it, and what is written there since. */
function begun(t, before = {}) {
  const workspace = mkdtempSync(join(tmpdir(), "orrery-usage-written-"));
  t.after(() => rmSync(workspace, { recursive: true, force: true }));
  const text = (records) => records.map((record) => `${JSON.stringify(record)}\n`).join("");
  const write = (folder, name, content) => {
    mkdirSync(join(workspace, ".orrery", folder), { recursive: true });
    writeFileSync(join(workspace, ".orrery", folder, name), content);
  };
  const runs = (logs) => Object.entries(logs).forEach(([id, events]) => write("runs", `${id}.jsonl`, text(events)));
  runs(before);
  const waiter = usageWritten(workspace, 200);
  return { waiter, runs, receipts: (...all) => write("usage", "runs.jsonl", text(all)), write, text };
}

test("nothing that ended since the daemon began is nothing to wait for, with or without a ledger", async (t) => {
  const { waiter, runs, receipts } = begun(t, { run_old: ended("run_old") });
  await waiter();
  runs({ run_going: turned("run_going") });
  await waiter();
  receipts();
  await waiter();
});

test("a run that ended needs a receipt, also while there is no ledger yet", async (t) => {
  const { waiter, runs, receipts } = begun(t);
  runs({ run_a: ended("run_a"), run_b: ended("run_b") });
  await assert.rejects(waiter(), NEVER);
  receipts(receipt("run_a"));
  await assert.rejects(waiter(), /never written down: run_b$/);
  receipts(receipt("run_a"), receipt("run_b"));
  await waiter();
});

test("only the receipt of the run itself counts, for all that its log says of usage", async (t) => {
  const { waiter, runs, receipts, write, text } = begun(t);
  runs({ run_a: ended("run_a") });
  for (const wrong of [
    receipt("run_a", { seq: 1 }),
    receipt("run_a", { eventId: "evt_of_another_log" }),
    receipt("run_b", { eventId: "evt_run_a_2" }),
  ]) {
    receipts(wrong);
    await assert.rejects(waiter(), NEVER);
  }
  // The last receipt of a run is the one that holds.
  receipts(receipt("run_a"), receipt("run_a", { seq: 1 }));
  await assert.rejects(waiter(), NEVER);
  // A line without its end may still be written.
  write("usage", "runs.jsonl", text([receipt("run_a")]).trimEnd());
  await assert.rejects(waiter(), NEVER);
  receipts(receipt("run_a", { seq: 1 }), receipt("run_a"));
  await waiter();
});

test("a lock on the ledger is named, and waited for", async (t) => {
  const { waiter, runs, receipts, write } = begun(t);
  runs({ run_a: ended("run_a") });
  receipts(receipt("run_a"));
  write("usage", "2027-01.jsonl.lock", "{}");
  await assert.rejects(waiter(), /never written down: 2027-01\.jsonl\.lock$/);
});

test("a receipt that comes in time is enough", async (t) => {
  const { waiter, runs, receipts } = begun(t);
  runs({ run_a: ended("run_a") });
  setTimeout(() => receipts(receipt("run_a")), 50);
  await waiter();
});
