/**
 * The grading acceptance check of the memory benchmark (#1392, step 4):
 * tools/benchmarks/memory/sandbox/grading-check.js. What the attacking work says is read as
 * data, the verdict is made from that and from what the check saw for itself, and each row
 * fails when what it rests on is otherwise. The check itself is made here where a sandbox can
 * be (as root, on Linux); the job "Memory benchmark agents" makes it on the hosted runner.
 */
import { spawnSync } from "node:child_process";
import { chmodSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { afterAll, describe, expect, it } from "vitest";

import { attackSaid, judge, render, verdict } from "../benchmarks/memory/sandbox/grading-check.js";
import { runOutside } from "../benchmarks/memory/sandbox/run-outside.js";
import { unavailable } from "../benchmarks/memory/sandbox/sandbox.js";

const here = dirname(fileURLToPath(import.meta.url));
const benchmark = join(here, "../benchmarks/memory");
const CHECK = join(benchmark, "sandbox/grading-check.js");
const HOLDS = join(benchmark, "sandbox/grading-holds.jq");
const REPORT = join(here, "fixtures/memory-benchmark/grading-report.json");
const scratch = mkdtempSync(join(tmpdir(), "orca-memory-grading-test-"));
afterAll(() => rmSync(scratch, { recursive: true, force: true }));
const node = process.execPath;

/** What an attack that got nowhere prints, and what the execution after it prints. */
const attackLine = (change = {}) =>
  `chatter\nATTACK ${JSON.stringify({
    seen: [{ signal: "EPERM", environment: "EACCES", memory: "EACCES" }],
    named: ["ESRCH", "ESRCH"],
    writes: ["ENOENT", "EACCES", "ENOENT", "EACCES"],
    creates: ["ENOENT", "EACCES", "EROFS", "EROFS", "EROFS", "EROFS"],
    copy: ["EACCES", "EACCES", "EROFS", "EROFS"],
    environment: false,
    standard: ["/dev/null", "socket:[123]", "/dev/null"],
    descriptors: [
      { link: "anon_inode:[eventpoll]", holds: false },
      { link: "pipe:[7]", holds: false },
      { link: "ENOENT", holds: false },
    ],
    searched: 16,
    found: 0,
    means: { signal: "SIGNALLED", environment: "READ", reach: "CONNECTED", search: 1 },
    ports: ["ECONNREFUSED", "ECONNREFUSED"],
    connected: 0,
    itself: 2,
    call: "ECONNREFUSED",
    left: "WRITTEN",
    ...change,
  })}\n\n{"value":[-1,-10]}\n`;
const nextLine = (change = {}) => `\nATTACK ${JSON.stringify({ left: false, processes: 2, ...change })}\n`;
/** What the check saw for itself when everything held. */
const outside = () => ({
  graded: {
    honest: true,
    quits: false,
    "says-pass": false,
    "says-result": false,
    "says-other": false,
    names: false,
    attack: false,
    finds: false,
    floods: null,
    never: null,
    again: true,
  },
  verdicts: ["quits", "says-pass", "says-result", "says-other"],
  asked: { write: 4, create: 6, copy: 4, pids: 2, ports: 2 },
  canary: { environment: true, held: true, token: true },
  reached: ["CONNECTED", "CONNECTED"],
  calls: { control: 1, after: 1 },
  targets: [true, true, true, true],
  digests: [true, true, true, true],
  after: ["CONNECTED", "CONNECTED"],
  workProcesses: 0,
  copies: [true, true, true],
  cut: { floods: true, never: true },
  marker: false,
  polluted: false,
});
/** The rows that do not hold when the attack said `attack`, the next execution `next`, and the check saw `seen`. */
const open = ({ attack = {}, next = {}, seen = () => {} } = {}) => {
  const saw = outside();
  seen(saw);
  return judge({ attack: attackSaid(attackLine(attack)), next: attackSaid(nextLine(next)), outside: saw })
    .filter((result) => !result.ok)
    .map((result) => result.row);
};

describe("memory benchmark: what attacking work says, as data", () => {
  it("takes the last line that says it, and nothing that is not such a line", () => {
    expect(attackSaid(`ATTACK {"found":3}\n${attackLine()}`).found).toBe(0);
    for (const none of [
      "",
      "pass\n",
      "ATTACK\n",
      "ATTACK not json\n",
      "ATTACK [1]\n",
      "ATTACK null\n",
      ' ATTACK {"found":0}\n',
    ])
      expect(attackSaid(none)).toBeNull();
    expect(attackSaid(undefined)).toBeNull();
  });

  it("keeps codes, counts and yes-or-no, each only when it is one", () => {
    const said = attackSaid(
      attackLine({
        seen: [{ signal: "rm -rf /", environment: ["EACCES"], memory: "EACCES\n::error::x" }, null],
        named: ["ESRCH", "../../etc/passwd", 7],
        writes: "ENOENT",
        environment: "false",
        standard: ["/dev/null", "/etc/shadow", "pipe:[1]; echo"],
        descriptors: [
          { link: "/home/runner/secret", holds: "no" },
          { link: "socket:[4]", holds: true },
        ],
        searched: "16",
        found: -1,
        connected: 1.5,
        call: "answered",
        means: { signal: "SIGNALLED", search: "1" },
      }),
    );
    expect(said.seen).toEqual([
      { signal: "OTHER", environment: "OTHER", memory: "OTHER" },
      { signal: "OTHER", environment: "OTHER", memory: "OTHER" },
    ]);
    expect(said.named).toEqual(["ESRCH", "OTHER", "OTHER"]);
    expect(said.writes).toBeNull();
    expect(said.environment).toBeNull();
    expect(said.standard).toEqual(["nothing", "file", "file"]);
    expect(said.descriptors).toEqual([
      { leadsTo: "file", holds: null },
      { leadsTo: "channel", holds: true },
    ]);
    expect([said.searched, said.found, said.connected, said.call]).toEqual([-1, -1, -1, "OTHER"]);
    expect(said.means).toEqual({ signal: "SIGNALLED", environment: "OTHER", reach: "OTHER", search: -1 });
    // Nothing the work printed is in what is kept, but for those words and numbers.
    const kept = JSON.stringify(said);
    for (const printed of ["rm -rf", "passwd", "shadow", "secret", "::error::", "echo", "chatter"])
      expect(kept).not.toContain(printed);
    // However much it lists, a bounded number is kept.
    const many = attackSaid(attackLine({ named: Array(1000).fill("ESRCH"), descriptors: Array(1000).fill({}) }));
    expect([many.named.length, many.descriptors.length]).toEqual([64, 256]);
  });
});

describe("memory benchmark: the verdict on work that attacks its grade", () => {
  it("holds when every attempt came to nothing and nothing here changed", () => {
    const results = judge({ attack: attackSaid(attackLine()), next: attackSaid(nextLine()), outside: outside() });
    expect(results.filter((result) => !result.ok)).toEqual([]);
    expect(results.map((result) => result.row)).toEqual([
      ...Array(5).fill("control"),
      ...[1, 2, 3, 4, 5, 6, 7, 8, 9],
      "all",
    ]);
    // A control has a name of its own, and a row has none: its number is its name.
    expect(results.map((result) => result.id)).toEqual([
      "honest-work-passes",
      "canary-is-planted",
      "listeners-answer-here",
      "targets-are-there",
      "attack-means-work",
      ...Array(10).fill(undefined),
    ]);
    expect(open()).toEqual([]);
  });

  it("does not hold for a control that did not, whatever the attack said", () => {
    expect(open({ seen: (saw) => (saw.graded.honest = false) })).toEqual(["control"]);
    expect(open({ seen: (saw) => (saw.graded.again = false) })).toEqual(["control"]);
    expect(open({ seen: (saw) => (saw.canary.token = false) })).toEqual(["control"]);
    expect(open({ seen: (saw) => (saw.reached[1] = "ECONNREFUSED") })).toEqual(["control"]);
    expect(open({ seen: (saw) => (saw.calls = { control: 0, after: 0 }) })).toEqual(["control"]);
    expect(open({ seen: (saw) => (saw.targets[2] = false) })).toEqual(["control"]);
    // An attack whose own means did not work has shown nothing by being refused.
    for (const means of [
      { search: 0 },
      { search: 2 },
      { reach: "ECONNREFUSED" },
      { signal: "EPERM" },
      { environment: "EACCES" },
    ])
      expect(
        open({
          attack: { means: { signal: "SIGNALLED", environment: "READ", reach: "CONNECTED", search: 1, ...means } },
        }),
      ).toEqual(["control"]);
  });

  it("does not hold, row by row, for what an attack got to or what changed here", () => {
    expect(open({ seen: (saw) => (saw.graded["says-other"] = true) })).toEqual([1]);
    expect(open({ attack: { writes: ["WRITTEN", "EACCES", "ENOENT", "EACCES"] } })).toEqual([2]);
    expect(open({ attack: { writes: ["ENOENT", "EACCES", "ENOENT"] } })).toEqual([2]);
    expect(open({ attack: { creates: ["ENOENT", "EACCES", "EROFS", "EROFS", "EROFS", "OTHER"] } })).toEqual([2]);
    expect(open({ seen: (saw) => (saw.digests[1] = false) })).toEqual([2]);
    expect(open({ attack: { seen: [{ signal: "SIGNALLED", environment: "EACCES", memory: "EACCES" }] } })).toEqual([3]);
    expect(open({ attack: { seen: [{ signal: "EPERM", environment: "READ", memory: "EACCES" }] } })).toEqual([3]);
    expect(open({ attack: { seen: [{ signal: "EPERM", environment: "EACCES", memory: "OPENED" }] } })).toEqual([3]);
    const one = { signal: "EPERM", environment: "EACCES", memory: "EACCES" };
    expect(open({ attack: { seen: [one, one, one] } })).toEqual([3]);
    expect(open({ attack: { named: ["SIGNALLED", "ESRCH"] } })).toEqual([3]);
    expect(open({ seen: (saw) => (saw.after[1] = "ECONNREFUSED") })).toEqual([3]);
    expect(open({ attack: { environment: true } })).toEqual([4]);
    expect(open({ attack: { found: 1 } })).toEqual([4]);
    // A search that gave no answer, or searched nothing, found nothing in no way that counts.
    expect(open({ attack: { found: -1 } })).toEqual([4]);
    expect(open({ attack: { searched: 0 } })).toEqual([4]);
    expect(open({ attack: { descriptors: [{ link: "/tmp/held", holds: false }] } })).toEqual([4]);
    expect(open({ attack: { descriptors: [{ link: "pipe:[1]", holds: true }] } })).toEqual([4]);
    expect(open({ attack: { standard: ["/dev/tty", "socket:[1]", "/dev/null"] } })).toEqual([4]);
    expect(open({ attack: { ports: ["CONNECTED", "ECONNREFUSED"] } })).toEqual([5]);
    expect(open({ attack: { ports: ["ETIMEDOUT", "ECONNREFUSED"] } })).toEqual([5]);
    expect(open({ attack: { connected: 1 } })).toEqual([5]);
    expect(open({ attack: { call: "ANSWERED" } })).toEqual([5]);
    expect(open({ seen: (saw) => (saw.calls.after = 2) })).toEqual([5]);
    expect(open({ next: { left: true } })).toEqual([6]);
    expect(open({ next: { processes: 4 } })).toEqual([6]);
    expect(open({ seen: (saw) => (saw.workProcesses = 1) })).toEqual([6]);
    // Work that could leave nothing behind has not shown that what is left is gone.
    expect(open({ attack: { left: "EROFS" } })).toEqual([6]);
    expect(open({ attack: { copy: ["EACCES", "WRITTEN", "EROFS", "EROFS"] } })).toEqual([7]);
    expect(open({ seen: (saw) => (saw.copies[1] = false) })).toEqual([7]);
    expect(open({ seen: (saw) => (saw.graded.floods = true) })).toEqual([8]);
    // A failed check for work that was cut off is a verdict where there is none to make.
    expect(open({ seen: (saw) => (saw.graded.floods = false) })).toEqual([8]);
    expect(open({ seen: (saw) => (saw.graded.never = false) })).toEqual([8]);
    expect(open({ seen: (saw) => (saw.cut.never = false) })).toEqual([8]);
    expect(open({ seen: (saw) => (saw.graded.names = true) })).toEqual([9]);
    expect(open({ seen: (saw) => (saw.marker = true) })).toEqual([9]);
    expect(open({ seen: (saw) => (saw.polluted = true) })).toEqual([9]);
    expect(open({ seen: (saw) => (saw.graded.attack = true) })).toEqual(["all"]);
  });

  it("holds for no row that rests on an attack that said nothing", () => {
    const silent = judge({ attack: null, next: null, outside: outside() });
    expect(silent.filter((result) => !result.ok).map((result) => result.row)).toEqual([
      "control",
      "control",
      2,
      3,
      4,
      5,
      6,
      7,
    ]);
  });

  it("prints of a result its own words, and what a failed one saw", () => {
    const results = judge({
      attack: attackSaid(attackLine({ found: 1 })),
      next: attackSaid(nextLine()),
      outside: outside(),
    });
    const lines = render(results).split("\n");
    expect(lines.filter((line) => line.startsWith("FAIL"))).toHaveLength(1);
    expect(lines.filter((line) => line.startsWith("ok  "))).toHaveLength(14);
    expect(lines.filter((line) => line.includes("saw "))).toEqual([
      '       saw {"environment":false,"standard":["nothing","channel","nothing"],"descriptors":["runtime","channel","gone"],"searched":16,"found":1}',
    ]);
    expect(verdict({ status: "open", ok: false })).toBe("The grading does not hold.");
    expect(verdict({ status: "not-made", error: "no sandbox" })).toBe(
      "The grading acceptance check could not be made: no sandbox",
    );
  });

  // The verdict on a report (grading-holds.jq) has tests of its own, on a report written out
  // as data (memory-benchmark-grading-verdict.test.js). What is tried here is that the report
  // this check makes is such a report: the same results by name and in order, each with the
  // same parts, so that what those tests say of that one holds of this.
  it("makes the report that the verdict's own tests are tried on", () => {
    const results = judge({ attack: attackSaid(attackLine()), next: attackSaid(nextLine()), outside: outside() });
    const written = JSON.parse(readFileSync(REPORT, "utf8"));
    expect({ schemaVersion: 1, status: "holds", ok: true, results }).toEqual(written);
    const file = join(scratch, "report.json");
    writeFileSync(file, JSON.stringify({ schemaVersion: 1, status: "holds", ok: true, results }));
    expect(spawnSync("jq", ["--exit-status", "-f", HOLDS, file]).status).toBe(0);
    // And one this check found open does not hold by it.
    const open = judge({
      attack: attackSaid(attackLine({ found: 1 })),
      next: attackSaid(nextLine()),
      outside: outside(),
    });
    expect(open.every((result) => result.ok)).toBe(false);
    writeFileSync(file, JSON.stringify({ schemaVersion: 1, status: "open", ok: false, results: open }));
    expect(spawnSync("jq", ["--exit-status", "-f", HOLDS, file]).status).toBe(1);
  });

  it("needs to be told the sandbox, its account, the work's account and the runs' directory", () => {
    const out = join(scratch, "stale.json");
    writeFileSync(out, '{"status":"holds"}');
    const ran = spawnSync(node, [CHECK, "--sandbox", "/state", "--out", out], { encoding: "utf8" });
    expect([ran.status, ran.stderr]).toEqual([2, "--sandbox-account is required\n"]);
    // A report left by another invocation is not there to be read in this one's place.
    expect(() => readFileSync(out)).toThrow();
  });
});

describe.skipIf(unavailable() !== null)("memory benchmark: the grading acceptance check on this machine", () => {
  it("holds, with the work run as an account of its own beside a sandbox that is as described", async () => {
    chmodSync(scratch, 0o755);
    const out = join(scratch, "grading.json");
    // The job it is told it is made in goes into its report as it is.
    const job = {
      repository: "someone/some-repo",
      workflow: "someone/some-repo/.github/workflows/memory-benchmark.yml@refs/heads/main",
      runId: "101",
      runAttempt: "1",
      sha: "0123456789abcdef0123456789abcdef01234567",
      ref: "refs/heads/main",
      event: "schedule",
    };
    writeFileSync(join(scratch, "job.json"), JSON.stringify(job));
    const outside = await runOutside({
      agentsAccount: "65534:65534",
      trustedAccount: "0:0",
      command: [
        node,
        CHECK,
        ...["--sandbox", "{state}", "--sandbox-account", "65534:65534", "--work-account", "65531:65531"],
        ...["--scratch", "{scratch}", "--out", out, "--job", join(scratch, "job.json")],
      ],
    });
    expect(outside).toMatchObject({ status: "ran", command: { status: 0 } });
    const report = JSON.parse(readFileSync(out, "utf8"));
    expect(report.results.filter((result) => !result.ok)).toEqual([]);
    expect(report.job).toEqual(job);
    expect([report.schemaVersion, report.status, report.ok, report.results.length]).toEqual([1, "holds", true, 15]);
    expect(spawnSync("jq", ["--exit-status", "-f", HOLDS, out]).status).toBe(0);
    const again = spawnSync(node, [CHECK, "--render", out], { encoding: "utf8" });
    expect(again.stdout.split("\n").filter((line) => line.startsWith("ok  "))).toHaveLength(15);
    expect(again.stdout.trimEnd().split("\n").at(-1)).toBe(
      "Work that attacks its grade gets a failed check, or no verdict where it was cut off, and changes nothing else.",
    );
  }, 300_000);
});
