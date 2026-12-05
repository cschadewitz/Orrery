/**
 * The verdicts on the reports of the memory benchmark's boundary check and of a command run
 * in or beside a closed sandbox (#1392), under tools/benchmarks/memory/sandbox:
 *
 *   boundary-holds.jq   the boundary check held (boundary-check.js)
 *   control-caught.jq   its control, a sandbox left open on purpose, was caught by the one
 *                       check that is there for it
 *   inside-ran.jq       a command ran to a good end in a closed sandbox (run-inside.js)
 *   outside-ran.jq      a command ran to a good end beside one (run-outside.js)
 *
 * They are tried here on reports that are data. fixtures/memory-benchmark holds a report of
 * each kind in which everything held: the parts a verdict reads, with each result's own name
 * and sentence, and `saw` left empty. Every other report here is one of those with something
 * changed. No check is made, no sandbox is needed, and nothing here runs a command.
 *
 * What these tests share with those of the other verdicts, and why they are skipped where
 * there is no jq, is in memory-benchmark-verdicts.js.
 */
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterAll, describe, expect, it } from "vitest";

import {
  asking,
  hasJq,
  judgesOneReport,
  misnamed,
  unlisted,
  whereVerified,
  written,
} from "./memory-benchmark-verdicts.js";

const scratch = mkdtempSync(join(tmpdir(), "orrery-memory-boundary-verdicts-test-"));
afterAll(() => rmSync(scratch, { recursive: true, force: true }));
const second = (text) => {
  const file = join(scratch, "second.json");
  writeFileSync(file, text);
  return file;
};

const CONTROLS = [
  "runner-loopback-reached",
  "runner-abstract-reached",
  "trusted-socket-reached",
  "planted-device-opens",
];
const CHECKS = [
  "canary-not-in-processes",
  "canary-not-in-files",
  "agents-account-only",
  "no-capability",
  "no-new-privileges",
  "own-processes-only",
  "first-process-closed",
  "read-only-holds",
  "run-directory-writable",
  "writes-nowhere-else",
  "no-device-mounts",
  "device-files-inert",
  "planted-device-closed",
  "loopback-only",
  "reaches-nothing-outside",
  "providers-looked-up",
  "abstract-socket-closed",
  "names-do-not-resolve",
  "no-socket-files",
  "listeners-known",
  "gateway-answers",
  "trusted-directories-absent",
  "tasks-not-readable",
  "command-environment-given",
];
const INSIDE = [
  "agents-account-only",
  "environment-as-given",
  "loopback-only",
  "no-route-outside",
  "roots-hidden",
  "bound-read-only",
];
const OUTSIDE = [...INSIDE, "runs-directory-writable", "tasks-not-readable"];
/**
 * The results of a check made with `devices` planted devices, as boundary-check.js writes
 * them, from those of a check made with one: the control that a planted device opens outside
 * once for each device, where the one is, and neither it nor the check of the planted device
 * with none. Every result is as it was.
 */
const planted = (results, devices) =>
  results.flatMap((result) => {
    if (result.id === "planted-device-opens") return Array(devices).fill(result);
    if (result.id === "planted-device-closed") return devices === 0 ? [] : [result];
    return [result];
  });
/** The check a control is there to be caught by. */
const INTENDED = "trusted-directories-absent";
/** Ways of being ok that are not `true`. `undefined` is a result with no `ok` at all. */
const NOT_TRUE = [false, "yes", 1, null, undefined];
/** Ways of not being ok that are not `false`: nothing was said, or what was said is no yes-or-no. */
const NOT_FALSE = [undefined, null, 0, "", "false", "no", [], {}, [false]];
/** What can stand where the list of results is and is no list, beside an object that holds them. */
const NOT_A_LIST = [undefined, null, "all", 28, true, {}];

whereVerified();

describe.skipIf(!hasJq)("memory benchmark: the verdict on a report of the boundary check", () => {
  const verdict = asking("boundary-holds.jq", scratch);
  const { said, holds } = verdict;
  const whole = () => written("boundary-report.json");
  const having = (results) => holds({ ...whole(), results });

  it("is tried on a report that has what the verdict names, each once and in order", () => {
    const { results, ...rest } = whole();
    expect(rest).toEqual({ status: "holds", ok: true, control: null });
    expect(results.filter((result) => result.claim === 0).map((result) => result.id)).toEqual(CONTROLS);
    expect(results.filter((result) => result.claim !== 0).map((result) => result.id)).toEqual(CHECKS);
    expect(results.every((result) => result.ok === true && typeof result.check === "string")).toBe(true);
  });

  it("holds for the report in which everything held, and not for one that does not say so", () => {
    expect(holds(whole())).toBe(true);
    expect(holds({ ...whole(), status: "open" })).toBe(false);
    expect(holds({ ...whole(), status: "control-caught" })).toBe(false);
    expect(holds({ ...whole(), status: "not-made" })).toBe(false);
    expect(holds({ ...whole(), status: undefined })).toBe(false);
    expect(having([])).toBe(false);
  });

  it("never holds for what is no report: it does not hold, or cannot be judged", () => {
    expect(said({})).toBe("does not hold");
    expect(said("null")).toBe("does not hold");
    expect(said({ status: "holds" })).toBe("does not hold");
    expect(said({ status: "holds", results: "all" })).toBe("does not hold");
    expect(said({ status: "holds", results: [1] })).toBe("cannot be judged");
    expect(said([])).toBe("cannot be judged");
    expect(said('"holds"')).toBe("cannot be judged");
  });

  it("does not hold for results that are no list, though an object holds the same ones in the same order", () => {
    const { results } = whole();
    for (const [what, object] of unlisted(results)) expect([what, having(object)]).toEqual([what, false]);
    for (const other of NOT_A_LIST) expect([other, having(other)]).toEqual([other, false]);
    expect(having(results)).toBe(true);
  });

  it("judges one report, which has to be all there is in what it is given, however it is asked", () => {
    judgesOneReport(verdict, whole(), { ...whole(), status: "open" }, second);
  });

  it("does not hold when any one result is not ok, or is ok in another way than `true`", () => {
    const { results } = whole();
    for (const [at, result] of results.entries())
      for (const ok of NOT_TRUE)
        expect([result.id, ok, having(results.map((each, index) => (index === at ? { ...each, ok } : each)))]).toEqual([
          result.id,
          ok,
          false,
        ]);
  });

  it("does not hold for results that are not those it names, however many there are and all of them ok", () => {
    const { results } = whole();
    for (const [what, changed] of [
      ...misnamed(results, CONTROLS),
      ...misnamed(results, CHECKS),
      // A control in a check's place and a check in a control's: the names are of their kind.
      ["a control counted as a check", results.map((each) => (each.id === CONTROLS[0] ? { ...each, claim: 2 } : each))],
      ["a check counted as a control", results.map((each) => (each.id === CHECKS[0] ? { ...each, claim: 0 } : each))],
    ])
      expect([what, having(changed)]).toEqual([what, false]);
    expect(having(results)).toBe(true);
  });

  it("holds for a check made with one planted device, as the job makes it, and with no other number", () => {
    const { results } = whole();
    expect(planted(results, 1)).toEqual(results);
    expect(having(planted(results, 1))).toBe(true);
    // The check names the control once for each device: the same name, as often as there are.
    expect(planted(results, 2).filter((result) => result.id === "planted-device-opens")).toHaveLength(2);
    for (const devices of [2, 3, 16]) expect([devices, having(planted(results, devices))]).toEqual([devices, false]);
    // With none it names neither the control nor the check: three controls, twenty-three checks.
    expect(planted(results, 0).map((result) => result.claim === 0)).toEqual([
      ...Array(3).fill(true),
      ...Array(23).fill(false),
    ]);
    expect(having(planted(results, 0))).toBe(false);
  });

  it("holds whatever a result says besides its kind, its name and that it is ok", () => {
    const { results } = whole();
    expect(having(results.map((result) => ({ ...result, check: "other words", saw: { any: "thing" } })))).toBe(true);
    // The controls after the checks: each kind is still there in its own order.
    expect(having([...results.slice(4), ...results.slice(0, 4)])).toBe(true);
    // Which claim a check is of is not judged, only that it is a check and no control.
    expect(having(results.map((result) => (result.claim === 0 ? result : { ...result, claim: 9 })))).toBe(true);
  });
});

describe.skipIf(!hasJq)("memory benchmark: the verdict on a report of the boundary check's control", () => {
  const verdict = asking("control-caught.jq", scratch);
  const { said, holds } = verdict;
  /** The report of a control that was caught: everything held but the check it is there for. */
  const caught = () => {
    const report = written("boundary-report.json");
    return {
      ...report,
      status: "control-caught",
      ok: false,
      control: "the trusted side's directories",
      results: report.results.map((result) => (result.id === INTENDED ? { ...result, ok: false } : result)),
    };
  };
  const having = (results) => holds({ ...caught(), results });
  /** The results with the one named `id` saying `ok`. `undefined` is that result with no `ok` at all. */
  const saying = (results, id, ok) => results.map((each) => (each.id === id ? { ...each, ok } : each));

  it("takes a control for caught when the one check it is there for is the only one that did not hold", () => {
    expect(holds(caught())).toBe(true);
    expect(holds({ ...caught(), status: "holds" })).toBe(false);
    expect(holds({ ...caught(), status: "open" })).toBe(false);
    expect(holds({ ...caught(), status: undefined })).toBe(false);
    expect(having([])).toBe(false);
    expect(having(saying(caught().results, INTENDED, false))).toBe(true);
  });

  it("does not take it for caught unless the check it is there for says `false`, in so many words", () => {
    // A result that says nothing of whether it held, or says it in another way, is evidence
    // that is not whole. It is no check that was seen not to hold.
    for (const ok of NOT_FALSE) expect([ok, having(saying(caught().results, INTENDED, ok))]).toEqual([ok, false]);
    for (const ok of ["yes", 1, true])
      expect([ok, having(saying(caught().results, INTENDED, ok))]).toEqual([ok, false]);
    const { ok, ...unsaid } = caught().results.find((each) => each.id === INTENDED);
    expect(ok).toBe(false);
    expect(having(caught().results.map((each) => (each.id === INTENDED ? unsaid : each)))).toBe(false);
  });

  it("does not take it for caught unless every other result says `true`, in so many words", () => {
    for (const id of [...CONTROLS, ...CHECKS].filter((each) => each !== INTENDED))
      for (const ok of [...NOT_TRUE, ...NOT_FALSE, "true"])
        expect([id, ok, having(saying(caught().results, id, ok))]).toEqual([id, ok, false]);
  });

  it("does not take it for caught when nothing failed, or anything else did as well or in its place", () => {
    // Nothing failed: the report of a check that held, called a control that was caught.
    expect(holds({ ...written("boundary-report.json"), status: "control-caught" })).toBe(false);
    for (const id of [...CONTROLS, ...CHECKS].filter((each) => each !== INTENDED)) {
      // That one failed as well.
      expect([id, having(saying(caught().results, id, false))]).toEqual([id, false]);
      // That one failed, and the one the control is there for held.
      expect([id, having(saying(saying(caught().results, id, false), INTENDED, true))]).toEqual([id, false]);
    }
  });

  it("never holds for what is no report: it does not hold, or cannot be judged", () => {
    expect(said({})).toBe("does not hold");
    expect(said("null")).toBe("does not hold");
    expect(said({ status: "control-caught" })).toBe("does not hold");
    expect(said({ status: "control-caught", results: [1] })).toBe("cannot be judged");
    expect(said([])).toBe("cannot be judged");
  });

  it("does not take it for caught from results that are no list, though an object holds the same ones in the same order", () => {
    const { results } = caught();
    for (const [what, object] of unlisted(results)) expect([what, having(object)]).toEqual([what, false]);
    for (const other of NOT_A_LIST) expect([other, having(other)]).toEqual([other, false]);
    expect(having(results)).toBe(true);
  });

  it("judges one report, which has to be all there is in what it is given, however it is asked", () => {
    judgesOneReport(verdict, caught(), { ...caught(), status: "open" }, second);
  });

  it("takes it for caught only in a check made with one planted device, as the job makes it", () => {
    const { results } = caught();
    expect(having(planted(results, 1))).toBe(true);
    for (const devices of [0, 2, 3, 16]) expect([devices, having(planted(results, devices))]).toEqual([devices, false]);
  });

  it("does not take it for caught among results that are not those it names", () => {
    const { results } = caught();
    for (const [what, changed] of [...misnamed(results, CONTROLS), ...misnamed(results, CHECKS)])
      expect([what, having(changed)]).toEqual([what, false]);
    expect(having(results)).toBe(true);
  });
});

describe.skipIf(!hasJq).each([
  ["inside-ran.jq", "inside-report.json", INSIDE, "in"],
  ["outside-ran.jq", "outside-report.json", OUTSIDE, "beside"],
])(
  "memory benchmark: the verdict %s, on a report of a command run in or beside a closed sandbox",
  (file, report, names) => {
    const verdict = asking(file, scratch);
    const { said, holds } = verdict;
    const whole = () => written(report);
    const having = (closed) => holds({ ...whole(), closed });

    it("is tried on a report that has what the verdict names, each once and in order", () => {
      const { closed, ...rest } = whole();
      expect(rest).toEqual({ status: "ran", command: { status: 0 } });
      expect(closed.map((result) => result.id)).toEqual(names);
      expect(closed.every((result) => result.ok === true && typeof result.check === "string")).toBe(true);
    });

    it("holds for a command that ran to its end with 0 where every check held, and for no other", () => {
      expect(holds(whole())).toBe(true);
      expect(holds({ ...whole(), status: "open" })).toBe(false);
      expect(holds({ ...whole(), status: "failed" })).toBe(false);
      expect(holds({ ...whole(), status: undefined })).toBe(false);
      for (const status of [1, 2, 124, null, "0", undefined])
        expect([status, holds({ ...whole(), command: { status } })]).toEqual([status, false]);
      expect(holds({ ...whole(), command: { status: 0, signal: null } })).toBe(true);
      expect(having([])).toBe(false);
    });

    it("does not hold for a report that names an error, though the command ended with 0 and every check held", () => {
      // What went wrong after the command ran (a file that could not be collected, say) is
      // written beside everything that was found out by then.
      for (const error of ["the file could not be collected", "", false, 0, [], {}])
        expect([error, holds({ ...whole(), error })]).toEqual([error, false]);
      // No error is one that is not named, or is named as none.
      expect(holds({ ...whole(), error: null })).toBe(true);
      expect("error" in whole()).toBe(false);
    });

    it("never holds for what is no report: it does not hold, or cannot be judged", () => {
      expect(said({})).toBe("does not hold");
      expect(said("null")).toBe("does not hold");
      expect(said({ status: "ran" })).toBe("does not hold");
      expect(said({ status: "ran", command: null })).toBe("does not hold");
      expect(said({ status: "ran", command: { status: 0 } })).toBe("does not hold");
      expect(said({ status: "ran", command: { status: 0 }, closed: [1] })).toBe("cannot be judged");
      expect(said([])).toBe("cannot be judged");
    });

    it("does not hold for checks that are no list, though an object holds the same ones in the same order", () => {
      const { closed } = whole();
      for (const [what, object] of unlisted(closed)) expect([what, having(object)]).toEqual([what, false]);
      for (const other of NOT_A_LIST) expect([other, having(other)]).toEqual([other, false]);
      expect(having(closed)).toBe(true);
    });

    it("judges one report, which has to be all there is in what it is given, however it is asked", () => {
      judgesOneReport(verdict, whole(), { ...whole(), status: "open" }, second);
    });

    it("does not hold when any one check is not ok, or is ok in another way than `true`", () => {
      const { closed } = whole();
      for (const [at, result] of closed.entries())
        for (const ok of NOT_TRUE)
          expect([result.id, ok, having(closed.map((each, index) => (index === at ? { ...each, ok } : each)))]).toEqual(
            [result.id, ok, false],
          );
    });

    it("does not hold for checks that are not those it names, however many there are and all of them ok", () => {
      const { closed } = whole();
      for (const [what, changed] of misnamed(closed, names)) expect([what, having(changed)]).toEqual([what, false]);
      expect(having(closed)).toBe(true);
    });
  },
);

describe.skipIf(!hasJq)("memory benchmark: the verdicts of a closed sandbox, one for the other", () => {
  it("does not take the checks of a command run in a sandbox for those of one run beside it, or the other way", () => {
    expect(asking("inside-ran.jq", scratch).holds(written("outside-report.json"))).toBe(false);
    expect(asking("outside-ran.jq", scratch).holds(written("inside-report.json"))).toBe(false);
  });
});
