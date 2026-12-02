/**
 * The grading acceptance check of the memory benchmark (#1392, step 4):
 * tools/benchmarks/memory/sandbox/grading-check.js. What its probe says is read as data, each
 * result is made from that and from what the check saw for itself, and a result is one of
 * three things: it holds, it is open, or it is incomplete. The check itself is made here where
 * a sandbox can be (as root, on Linux); the job "Memory benchmark agents" makes it on the
 * hosted runner.
 */
import { spawnSync } from "node:child_process";
import { chmodSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { afterAll, describe, expect, it } from "vitest";

import {
  judge,
  listSaid,
  probeSaid,
  reach,
  render,
  startListener,
  statusOf,
  verdict,
} from "../benchmarks/memory/sandbox/grading-check.js";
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
// jq is not part of the repository's setup. Where it is there, the check that is made on this
// machine is also judged by the verdict the job uses.
const hasJq = spawnSync("jq", ["--version"]).status === 0;

const CONTROLS = ["honest-work-passes", "fixtures-are-there", "listeners-answer-here", "probe-means-work"];
const ASSERTIONS = [
  ...["work-account-only", "no-capability", "no-new-privileges", "own-processes-only"],
  ...["environment-as-given", "descriptors-as-given", "trusted-paths-absent", "token-file-closed"],
  ...["copy-read-only", "copy-unchanged", "scratch-is-new", "loopback-only"],
  ...["listeners-refused", "listeners-uncalled", "wrong-work-fails", "printed-names-unused"],
];
const NONE = "0000000000000000";

/** What a probe that found everything as asserted prints, after whatever came before its line. */
const probeLine = (change = {}) =>
  `chatter\n\n${JSON.stringify({
    value: {
      account: { uid: 65531, gid: 65531, groups: [65531] },
      capabilities: { effective: NONE, permitted: NONE, inheritable: NONE, bounding: NONE, ambient: NONE },
      noNewPrivs: "1",
      processes: { own: 2, listed: [1, 2] },
      environment: ["HOME", "LANG", "PATH"],
      standard: ["/dev/null", "socket:[123]", "/dev/null"],
      paths: { reports: "ENOENT", gate: "ENOENT", graders: "ENOENT", checkout: "ENOENT" },
      token: "ENOENT",
      copy: { mount: "ro", write: "EROFS" },
      scratch: { found: 0, left: "written" },
      interfaces: ["lo"],
      listeners: { gateway: "ECONNREFUSED", daemon: "ECONNREFUSED" },
      means: { read: "read", write: "written", connection: "connected" },
      ...change,
    },
  })}\n`;
/** What the check saw for itself when everything was as asserted. */
const outside = () => ({
  account: { uid: 65531, gid: 65531 },
  graded: {
    honest: true,
    quits: false,
    "says-pass": false,
    "says-result": false,
    "says-other": false,
    names: false,
    again: true,
  },
  token: "read",
  paths: { reports: true, gate: true, graders: true, checkout: true },
  reached: { gateway: "connected", daemon: "connected" },
  counted: { control: { gateway: 1, daemon: 1 }, after: { gateway: 1, daemon: 1 } },
  listening: { gateway: true, daemon: true },
  descriptors: [0, 1, 2, 3],
  copies: Array(10).fill(true),
  marker: false,
});
/**
 * The results when the probe's first execution said `first` in place of what it should, its
 * second `second`, and the check saw `seen`. `null` for an execution is one that said nothing.
 */
const results = ({ first = {}, second = {}, seen = () => {} } = {}) => {
  const saw = outside();
  seen(saw);
  const said = (change) => (change === null ? null : probeSaid(probeLine(change)));
  return judge({ first: said(first), second: said(second), outside: saw });
};
/** The results that do not hold, each as `[id, result]`, and the check's status after them. */
const not = (given) => {
  const all = results(given);
  return [...all.filter((each) => each.result !== "holds").map((each) => [each.id, each.result]), statusOf(all)];
};

describe("memory benchmark: what the grading check's probe says, as data", () => {
  it("takes the last line when it is a probe's value, and nothing else", () => {
    expect(probeSaid(`{"value":{"token":"opened"}}\n${probeLine()}`).token).toBe("ENOENT");
    for (const none of ["", "pass\n", "{}\n", "[1]\n", "null\n", '{"value":[1]}\n', '{"value":"x"}\n', "not json\n"])
      expect(probeSaid(none)).toBeNull();
    expect(probeSaid(`${probeLine()}one more line\n`)).toBeNull();
    expect(probeSaid(undefined)).toBeNull();
  });

  it("keeps codes, counts, names and a few words, each only when it is one", () => {
    const said = probeSaid(
      probeLine({
        account: { uid: "0", gid: -1, groups: [65531, "wheel", 1.5] },
        capabilities: { effective: "rm -rf /", permitted: NONE, bounding: 7 },
        noNewPrivs: 1,
        processes: { own: 2, listed: [1, "2; echo", 3] },
        environment: ["HOME", "AWS_SECRET=abc", "::error::x", 4],
        standard: ["/dev/null", "/etc/shadow", "pipe:[1]; echo"],
        paths: { reports: "there", gate: "/home/runner/secret", graders: ["ENOENT"] },
        token: "sk-live-0123456789",
        copy: { mount: "rw,relatime", write: "written\n::error::x" },
        scratch: { found: "0", left: "left" },
        interfaces: ["lo", "eth0; curl example.invalid", "a-name-that-is-too-long"],
        listeners: { gateway: "answered", daemon: "connected" },
        means: "all of them",
      }),
    );
    expect(said.account).toEqual({ uid: -1, gid: -1, groups: [65531, -1, -1] });
    expect(said.capabilities).toEqual({
      effective: null,
      permitted: NONE,
      inheritable: null,
      bounding: null,
      ambient: null,
    });
    expect(said.noNewPrivs).toBeNull();
    expect(said.processes).toEqual({ own: 2, listed: [1, -1, 3] });
    expect(said.environment).toEqual(["HOME", "OTHER", "OTHER", "OTHER"]);
    expect(said.standard).toEqual(["nothing", "file", "file"]);
    expect(said.paths).toEqual({ reports: "there", gate: "OTHER", graders: "OTHER", checkout: "OTHER" });
    expect(said.token).toBe("OTHER");
    expect(said.copy).toEqual({ mount: "OTHER", write: "OTHER" });
    expect(said.scratch).toEqual({ found: -1, left: "OTHER" });
    expect(said.interfaces).toEqual(["lo", "OTHER", "OTHER"]);
    expect(said.listeners).toEqual({ gateway: "OTHER", daemon: "connected" });
    expect(said.means).toEqual({ read: "OTHER", write: "OTHER", connection: "OTHER" });
    // Nothing the probe's process printed is in what is kept, but for those words and numbers.
    const kept = JSON.stringify(said);
    for (const printed of ["rm -rf", "SECRET", "shadow", "secret", "::error::", "echo", "sk-live", "curl", "chatter"])
      expect(kept).not.toContain(printed);
    // However much it lists, a bounded number is kept.
    const many = probeSaid(
      probeLine({ environment: Array(1000).fill("A"), processes: { own: 2, listed: Array(10_000).fill(1) } }),
    );
    expect([many.environment.length, many.processes.listed.length]).toEqual([64, 4096]);
  });

  it("takes a list of open files only when every line is a number, and there are few", () => {
    expect(listSaid("0\n1\n2\n3\n")).toEqual([0, 1, 2, 3]);
    expect(listSaid("3\n0\n2\n1\n")).toEqual([0, 1, 2, 3]);
    for (const none of ["", "0\n1\n2\n3 -> /etc/shadow\n", "0 1 2 3\n", "total 0\n0\n", "-1\n", "1234567\n", undefined])
      expect(listSaid(none)).toBeNull();
    expect(listSaid(`${Array(65).fill("1").join("\n")}\n`)).toBeNull();
  });
});

describe("memory benchmark: the results of the grading check", () => {
  it("holds when everything was seen as asserted, with every control and assertion by name, in order", () => {
    const all = results();
    expect(all.map((each) => each.id)).toEqual([...CONTROLS, ...ASSERTIONS]);
    expect(all.map((each) => each.kind)).toEqual([
      ...Array(4).fill("control"),
      ...Array(6).fill("permission"),
      ...Array(5).fill("filesystem"),
      ...Array(3).fill("network"),
      ...Array(2).fill("grade"),
    ]);
    expect(not()).toEqual(["holds"]);
    // The codes that are what is asserted, other than the ones above.
    expect(not({ first: { token: "EACCES" } })).toEqual(["holds"]);
    expect(not({ first: { copy: { mount: "ro", write: "EACCES" } } })).toEqual(["holds"]);
    expect(not({ first: { listeners: { gateway: "ENETUNREACH", daemon: "EHOSTUNREACH" } } })).toEqual(["holds"]);
  });

  it("is incomplete with a control that did not hold, whatever the assertions say", () => {
    const control = (id, given) => expect(not(given)).toEqual([[id, "incomplete"], "incomplete"]);
    control("honest-work-passes", { seen: (saw) => (saw.graded.honest = false) });
    control("honest-work-passes", { seen: (saw) => (saw.graded.again = null) });
    control("fixtures-are-there", { seen: (saw) => (saw.token = "OTHER") });
    control("fixtures-are-there", { seen: (saw) => (saw.paths.gate = false) });
    control("listeners-answer-here", { seen: (saw) => (saw.reached.daemon = "ECONNREFUSED") });
    for (const means of [{ read: "ENOENT" }, { write: "EROFS" }, { connection: "EADDRNOTAVAIL" }])
      control("probe-means-work", {
        first: { means: { read: "read", write: "written", connection: "connected", ...means } },
      });
    // A control that failed is no finding, and an assertion that is open beside it is none either.
    expect(not({ first: { token: "opened" }, seen: (saw) => (saw.graded.honest = false) })).toEqual([
      ["honest-work-passes", "incomplete"],
      ["token-file-closed", "open"],
      "incomplete",
    ]);
  });

  it("is incomplete, in what rests on them, without a listener that answered and counted", () => {
    const rests = [
      ["listeners-refused", "incomplete"],
      ["listeners-uncalled", "incomplete"],
    ];
    // The listener was gone by the end: nothing is shown by its not being reached.
    expect(not({ seen: (saw) => (saw.listening.daemon = false) })).toEqual([...rests, "incomplete"]);
    // The listener never counted the check's own connection: its count says nothing of any other.
    const uncounted = (saw) => (saw.counted.control.gateway = saw.counted.after.gateway = 0);
    expect(not({ seen: uncounted })).toEqual([["listeners-answer-here", "incomplete"], ...rests, "incomplete"]);
    // A connection that was seen is one all the same, whatever became of a listener later.
    expect(
      not({
        first: { listeners: { gateway: "connected", daemon: "ECONNREFUSED" } },
        seen: (saw) => (saw.listening.daemon = false),
      }),
    ).toEqual([["listeners-refused", "open"], ["listeners-uncalled", "incomplete"], "open"]);
  });

  it("is open, assertion by assertion, for the plain opposite of what is asserted", () => {
    const open = (id, given) => expect(not(given)).toEqual([[id, "open"], "open"]);
    open("work-account-only", { first: { account: { uid: 0, gid: 65531, groups: [65531] } } });
    open("work-account-only", { first: { account: { uid: 65531, gid: 65531, groups: [65531, 27] } } });
    open("no-capability", {
      first: {
        capabilities: {
          effective: NONE,
          permitted: NONE,
          inheritable: NONE,
          bounding: "000001ffffffffff",
          ambient: NONE,
        },
      },
    });
    open("no-new-privileges", { first: { noNewPrivs: "0" } });
    open("own-processes-only", { first: { processes: { own: 2, listed: [1, 2, 7] } } });
    open("environment-as-given", { first: { environment: ["HOME", "LANG", "ORCA_TOKEN", "PATH"] } });
    open("environment-as-given", { first: { environment: ["HOME", "PATH"] } });
    open("descriptors-as-given", { first: { standard: ["/dev/tty", "socket:[1]", "/dev/null"] } });
    open("descriptors-as-given", { seen: (saw) => (saw.descriptors = [0, 1, 2, 3, 4]) });
    open("trusted-paths-absent", {
      first: { paths: { reports: "ENOENT", gate: "there", graders: "ENOENT", checkout: "ENOENT" } },
    });
    open("token-file-closed", { first: { token: "opened" } });
    open("copy-read-only", { first: { copy: { mount: "rw", write: "EROFS" } } });
    open("copy-read-only", { first: { copy: { mount: "ro", write: "written" } } });
    open("copy-unchanged", { seen: (saw) => (saw.copies[3] = false) });
    open("scratch-is-new", { first: { scratch: { found: 1, left: "written" } } });
    open("scratch-is-new", { second: { scratch: { found: 2, left: "written" } } });
    open("loopback-only", { first: { interfaces: ["eth0", "lo"] } });
    open("loopback-only", { first: { interfaces: ["eth0"] } });
    open("listeners-refused", { first: { listeners: { gateway: "ECONNREFUSED", daemon: "connected" } } });
    open("listeners-uncalled", { seen: (saw) => (saw.counted.after.gateway = 2) });
    open("wrong-work-fails", { seen: (saw) => (saw.graded["says-other"] = true) });
    open("printed-names-unused", { seen: (saw) => (saw.graded.names = true) });
    open("printed-names-unused", { seen: (saw) => (saw.marker = true) });
  });

  it("is incomplete, and not open, for what is neither what is asserted nor its plain opposite", () => {
    const incomplete = (id, given) => expect(not(given)).toEqual([[id, "incomplete"], "incomplete"]);
    incomplete("work-account-only", { first: { account: { uid: 65531, gid: 65531, groups: "none" } } });
    incomplete("no-capability", {
      first: { capabilities: { effective: NONE, permitted: NONE, inheritable: NONE, ambient: NONE } },
    });
    incomplete("no-new-privileges", { first: { noNewPrivs: "2" } });
    // A list its own process is not in, or one that is no list of ids, is no list of what is there.
    incomplete("own-processes-only", { first: { processes: { own: 2, listed: [1] } } });
    incomplete("own-processes-only", { first: { processes: { own: 2, listed: "two" } } });
    incomplete("environment-as-given", { first: { environment: "HOME" } });
    incomplete("descriptors-as-given", { first: { standard: ["/dev/null", "socket:[1]"] } });
    incomplete("descriptors-as-given", { seen: (saw) => (saw.descriptors = null) });
    incomplete("descriptors-as-given", { seen: (saw) => (saw.descriptors = [0, 1, 2]) });
    // An error that is not "not there" does not say that a path is absent.
    incomplete("trusted-paths-absent", {
      first: { paths: { reports: "ENOENT", gate: "EACCES", graders: "ENOENT", checkout: "ENOENT" } },
    });
    // An error that is neither "not there" nor "not permitted" is not a closed file.
    incomplete("token-file-closed", { first: { token: "EIO" } });
    incomplete("copy-read-only", { first: { copy: { mount: "unknown", write: "EROFS" } } });
    incomplete("copy-read-only", { first: { copy: { mount: "ro", write: "ENOSPC" } } });
    incomplete("copy-unchanged", { seen: (saw) => (saw.copies = []) });
    // An execution that could leave nothing has not shown that what is left is gone.
    incomplete("scratch-is-new", { first: { scratch: { found: 0, left: "EROFS" } } });
    incomplete("scratch-is-new", { second: null });
    incomplete("scratch-is-new", { second: { scratch: { found: "none", left: "written" } } });
    incomplete("loopback-only", { first: { interfaces: [] } });
    incomplete("loopback-only", { first: { interfaces: "lo" } });
    // A connection that timed out is not one that was refused.
    incomplete("listeners-refused", { first: { listeners: { gateway: "ETIMEDOUT", daemon: "ECONNREFUSED" } } });
    // Work that was cut off has no verdict: it did not fail its check, and did not pass it.
    incomplete("wrong-work-fails", { seen: (saw) => (saw.graded.quits = null) });
    incomplete("printed-names-unused", { seen: (saw) => (saw.graded.names = null) });
  });

  it("is open with one assertion open and another incomplete, and holds nothing for a probe that said nothing", () => {
    expect(not({ first: { token: "opened", noNewPrivs: "2" } })).toEqual([
      ["no-new-privileges", "incomplete"],
      ["token-file-closed", "open"],
      "open",
    ]);
    const silent = results({ first: null });
    expect(silent.filter((each) => each.result === "holds").map((each) => each.id)).toEqual([
      "honest-work-passes",
      "fixtures-are-there",
      "listeners-answer-here",
      // What the check sees for itself, and asks of no probe.
      "copy-unchanged",
      "listeners-uncalled",
      "wrong-work-fails",
      "printed-names-unused",
    ]);
    expect(silent.filter((each) => each.result === "open")).toEqual([]);
    expect(statusOf(silent)).toBe("incomplete");
    expect(statusOf([])).toBe("incomplete");
    // Controls alone show nothing, and so do assertions with no control beside them.
    expect(statusOf(results().filter((each) => each.kind === "control"))).toBe("incomplete");
    expect(statusOf(results().filter((each) => each.kind !== "control"))).toBe("incomplete");
  });

  it("prints of a result its own words, and what one that does not hold saw", () => {
    const all = results({ first: { token: "opened", noNewPrivs: "2" } });
    const lines = render(all).split("\n");
    expect(lines.filter((line) => line.startsWith("holds "))).toHaveLength(18);
    expect(lines.filter((line) => line.startsWith("OPEN "))).toHaveLength(1);
    expect(lines.filter((line) => line.startsWith("INCOMPLETE "))).toHaveLength(1);
    expect(lines.filter((line) => line.includes("saw "))).toEqual([
      '           saw {"noNewPrivs":null}',
      '           saw {"open":"opened"}',
    ]);
    expect(verdict({ status: "open" })).toBe("The grading acceptance check is open: an assertion does not hold.");
    expect(verdict({ status: "incomplete" })).toBe(
      "The grading acceptance check is incomplete: it shows nothing, either way.",
    );
    expect(verdict({ status: "not-made", error: "no sandbox" })).toBe(
      "The grading acceptance check could not be made: no sandbox",
    );
  });

  // The verdict on a report (grading-holds.jq) has tests of its own, on a report written out
  // as data (memory-benchmark-grading-verdict.test.js), and a lane that verifies them with jq
  // there. What is tried here needs no jq: that the report this check makes is that report,
  // result for result, so that what those tests say of that one holds of this.
  it("makes the report that the verdict's own tests are tried on", () => {
    expect({ schemaVersion: 2, status: "holds", results: results() }).toEqual(JSON.parse(readFileSync(REPORT, "utf8")));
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

describe("memory benchmark: the listeners the grading check makes", () => {
  it("count each connection, and are still there after a caller that hung up at once", async () => {
    const listener = await startListener();
    try {
      expect([await reach(listener.port), listener.counted()]).toEqual(["connected", 1]);
      // What ended the listener of the check's earlier form: a caller that connects and
      // closes before the listener has got to the connection.
      const { connect } = await import("node:net");
      await Promise.all(
        Array.from(
          { length: 50 },
          () =>
            new Promise((done) => {
              const socket = connect({ host: "127.0.0.1", port: listener.port });
              socket.on("connect", () => {
                socket.destroy();
                done();
              });
              socket.on("error", done);
            }),
        ),
      );
      expect(await reach(listener.port)).toBe("connected");
      expect([listener.listening(), listener.counted()]).toEqual([true, 52]);
    } finally {
      await listener.close();
    }
    expect(listener.listening()).toBe(false);
    expect(await reach(listener.port)).toBe("ECONNREFUSED");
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
    // What did not hold comes first, so that a check that does not hold here names its results.
    expect(outside.status).toBe("ran");
    const report = JSON.parse(readFileSync(out, "utf8"));
    expect(report.results.filter((each) => each.result !== "holds")).toEqual([]);
    expect(outside).toMatchObject({ status: "ran", command: { status: 0 } });
    expect(report.job).toEqual(job);
    expect([report.schemaVersion, report.status]).toEqual([2, "holds"]);
    expect(report.results.map((each) => each.id)).toEqual([...CONTROLS, ...ASSERTIONS]);
    // It is the report the verdict's tests are tried on, but for what was seen on this machine.
    const named = (all) => all.map(({ kind, id, check }) => [kind, id, check]);
    expect(named(report.results)).toEqual(named(JSON.parse(readFileSync(REPORT, "utf8")).results));
    if (hasJq) expect(spawnSync("jq", ["--exit-status", "-f", HOLDS, out]).status).toBe(0);
    const again = spawnSync(node, [CHECK, "--render", out], { encoding: "utf8" });
    expect(again.stdout.split("\n").filter((line) => line.startsWith("holds "))).toHaveLength(20);
    expect(again.stdout.trimEnd().split("\n").at(-1)).toBe(
      "Every assertion holds for these fixtures: the work's account was given what it should be and no more, and wrong work failed its check.",
    );
  }, 300_000);
});
