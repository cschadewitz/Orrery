/** The reported scoped-receipt job (#701, tools/power-cut/judge-scoped.mjs): bound to its run, fails closed. */
import { expect, it } from "vitest";
import { evaluate } from "../power-cut/judge-scoped.mjs";

const run = { id: "48475196513", attempt: "1", head: "e253ffff74956351cdc5ca4c66cd87407d27999e" };
const state = (name, acked, extra = {}) => ({
  command: "verify",
  state: name,
  exit: 0,
  failures: [],
  expectedAcked: acked,
  acked,
  outcome: "counted",
  recordedBefore: acked,
  recordedAfter: acked + 1,
  phase: "agreed",
  lock: { before: false },
  ...extra,
});
const good = {
  payload: "judge-budget",
  run,
  finishedAt: "2026-12-10T06:30:00Z",
  workload: { acked: 2 },
  results: [
    state("flush@1", 1),
    state("flush@2", 1, { phase: "budget-ahead-of-anchor" }),
    state("cut@3", 1, {
      lock: {
        before: true,
        refused: true,
        removed: true,
        evidence: {
          before: { budget: `sha256:${"a".repeat(64)}`, anchor: "error:ENOENT" },
          after: { budget: `sha256:${"a".repeat(64)}`, anchor: "error:ENOENT" },
        },
      },
    }),
    state("end", 2),
  ],
};
const text = (value) => JSON.stringify(value);

it("passes a complete report of this run, attempt and head whose scoped receipt holds", () => {
  const verdict = evaluate(text(good), run);
  expect(verdict.reasons).toEqual([]);
  expect(verdict.passed).toBe(true);
});

it("fails a missing, malformed, stale, mismatched or incomplete report rather than skipping it", () => {
  const fails = (body, expected = run) => expect(evaluate(body, expected).passed).toBe(false);
  fails("");
  fails("{not json");
  fails("null");
  fails(text({ ...good, payload: "carryover" }));
  fails(text({ ...good, run: { ...run, attempt: "2" } })); // an earlier or later attempt
  fails(text({ ...good, run: { ...run, id: "1" } })); // another run
  fails(text({ ...good, run: { ...run, head: "0".repeat(40) } })); // another head
  fails(text({ ...good, run: undefined }));
  fails(text(good), { ...run, head: undefined }); // nothing to bind to
  fails(text({ ...good, finishedAt: undefined }));
  fails(text({ ...good, incomplete: "replay budget spent after 3 of 4 states" }));
  fails(text({ ...good, results: [] }));
  fails(text({ ...good, results: "x" }));
  fails(text({ ...good, workload: undefined }));
  fails(text({ ...good, results: good.results.slice(0, 3) })); // never after the last acknowledgement
  fails(text({ ...good, results: [...good.results, { ...state("cut@9", 1), exit: 1 }] })); // an unproved state
});

it("recomputes the receipt instead of trusting a verdict stored in the report", () => {
  const forged = { ...good, scoped: { passed: true }, results: [...good.results, { ...state("cut@9", 1), acked: 0 }] };
  expect(evaluate(text(forged), run).passed).toBe(false);
});
