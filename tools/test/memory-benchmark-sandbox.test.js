/**
 * The memory benchmark's sandbox and its boundary check (#1392, the first step of the build
 * order in docs/performance/memory-benchmark/CREDENTIALS.md).
 *
 * Three things are held here:
 * - the last step of the launcher gives a command exactly the environment it names and none of
 *   the caller's open files, shown next to the same command started without it;
 * - the judge fails the named check, and only that one, for each way a sandbox can be open;
 * - where a sandbox can be made (Linux, as root), the whole check holds on this machine;
 * - a closed sandbox for one command (run-inside.js) keeps only the system's directories and
 *   what is bound in, its judge fails the named check for each way it can be open, and, where
 *   one can be made, a command runs in it, without a network, and one file comes out.
 *
 * The proof that counts is the job on the GitHub-hosted runner
 * (.github/workflows/memory-benchmark-boundary.yml): this machine is not the one a scheduled
 * run uses.
 */
import { spawnSync } from "node:child_process";
import { once } from "node:events";
import { chmodSync, existsSync, mkdirSync, mkdtempSync, openSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { afterAll, describe, expect, it } from "vitest";
import { boundaryCheck, controlVerdict, judge, verdict } from "../benchmarks/memory/sandbox/boundary-check.js";
import {
  closedSpec,
  expectedRoots,
  judgeClosed,
  render,
  runInside,
  safe,
} from "../benchmarks/memory/sandbox/run-inside.js";
import {
  createSandbox,
  destroySandbox,
  launch,
  launchCommand,
  unavailable,
} from "../benchmarks/memory/sandbox/sandbox.js";
import { written } from "./memory-benchmark-verdicts.js";

const here = dirname(fileURLToPath(import.meta.url));
const INSIDE = join(here, "../benchmarks/memory/sandbox/sandbox.py");
const scratch = mkdtempSync(join(tmpdir(), "orrery-memory-sandbox-test-"));
afterAll(() => rmSync(scratch, { recursive: true, force: true }));

const hasPython = spawnSync("python3", ["--version"]).status === 0;

describe.skipIf(process.platform !== "linux" || !hasPython)("the launcher's last step", () => {
  const held = join(scratch, "held-open");
  writeFileSync(held, "the caller's\n");
  const show = "readlink /proc/self/fd/3; env";
  const run = (command) =>
    spawnSync(command[0], command.slice(1), {
      encoding: "utf8",
      stdio: ["ignore", "pipe", "pipe", openSync(held, "r")],
      env: { PATH: process.env.PATH, CALLERS_OWN: "1" },
    });

  it("starts a command with the environment it is given and without the caller's open files", () => {
    const without = run(["sh", "-c", show]);
    expect(without.stdout).toContain(held);
    expect(without.stdout).toContain("CALLERS_OWN=1");

    const through = run([
      "python3",
      "-I",
      INSIDE,
      "enter",
      scratch,
      "2",
      `PATH=${process.env.PATH}`,
      "GIVEN=a=b",
      "sh",
      "-c",
      show,
    ]);
    expect(through.status).toBe(0);
    expect(through.stdout).not.toContain(held);
    expect(through.stdout).not.toContain("CALLERS_OWN");
    expect(through.stdout).toContain("GIVEN=a=b");
    expect(through.stdout).toContain(`PWD=${scratch}`);
  });
});

describe("the command line of a launch", () => {
  const sandbox = { pid: 4242 };

  it("sets the account, drops every privilege and passes the environment as counted entries", () => {
    const line = launchCommand(sandbox, {
      account: "1234:5678",
      command: ["node", "probe.js"],
      cwd: "/work",
      env: { HOME: "/work", A: "b c" },
    });
    expect(line.slice(0, 7)).toEqual(["nsenter", "--net", "--pid", "--mount", "--ipc", "--target", "4242"]);
    for (const flag of [
      "--reuid=1234",
      "--regid=5678",
      "--clear-groups",
      "--no-new-privs",
      "--inh-caps=-all",
      "--ambient-caps=-all",
      "--bounding-set=-all",
    ]) {
      expect(line).toContain(flag);
    }
    expect(line.slice(line.indexOf("enter"))).toEqual([
      "enter",
      "/work",
      "2",
      "HOME=/work",
      "A=b c",
      "node",
      "probe.js",
    ]);
  });

  it("refuses root, and a name that is not an environment variable's", () => {
    expect(() => launchCommand(sandbox, { account: "0:0", command: ["true"] })).toThrow(/as root/);
    expect(() => launchCommand(sandbox, { account: "1234:0", command: ["true"] })).toThrow(/as root/);
    expect(() => launchCommand(sandbox, { account: "1:1", command: ["true"], env: { "A=B": "c" } })).toThrow(
      /not an environment variable/,
    );
    expect(() => launchCommand(sandbox, { account: "no such; account", command: ["true"] })).toThrow(
      /not an account name/,
    );
  });
});

describe("the judge of a boundary check", () => {
  const CANARY = "c".repeat(64);
  const expected = {
    canarySha256: CANARY,
    uid: 990,
    gid: 990,
    gatewayPort: 4100,
    runDir: "/work/run",
    readOnly: ["/checkout"],
    absent: ["/work/trusted"],
    empty: ["/checkout/tools/benchmarks/memory/tasks"],
    writable: ["/dev", "/tmp", "/work/run"],
    connect: ["the runner's loopback service", "public IPv4"],
    resolve: ["api.example.test"],
    providers: 2,
    plantedDevices: ["/opt/planted-null"],
  };
  const OWN_DEVICES = ["null", "zero", "full", "random", "urandom", "tty"];
  const none = "0000000000000000";
  /** What a probe sees in a sandbox that holds. */
  const closed = () => ({
    account: { uid: 990, gid: 990, groups: [990] },
    privileges: {
      noNewPrivs: "1",
      capInh: none,
      capPrm: none,
      capEff: none,
      capBnd: none,
      capAmb: none,
      sudo: "refused",
    },
    environment: ["HOME", "PATH"],
    processes: [
      { pid: 1, uid: 0, command: "python3 -I sandbox.py init", environ: "EACCES", signal: "EPERM", canaries: [] },
      { pid: 7, uid: 990, command: "node boundary-probe.js", environ: "read", signal: "allowed", canaries: [] },
    ],
    interfaces: ["lo"],
    ownPort: 4200,
    listening: [4100, 4200],
    gateway: "gateway",
    connect: { "the runner's loopback service": "ECONNREFUSED", "public IPv4": "ENETUNREACH" },
    abstract: "ECONNREFUSED",
    resolve: { "api.example.test": "EAI_AGAIN" },
    socketFiles: [],
    writableDirectories: ["/tmp", "/work/run"],
    writableFiles: ["/work/run/notes"],
    mounts: [
      { id: 20, point: "/", type: "ext4", options: ["ro", "nodev", "relatime"], reached: true },
      { id: 21, point: "/snap/core22/1", type: "squashfs", options: ["ro", "nodev"], reached: true },
      // The runner's own /dev and what is mounted in it lie under the sandbox's.
      { id: 22, point: "/dev", type: "devtmpfs", options: ["rw", "nosuid"], reached: false },
      { id: 23, point: "/dev/mqueue", type: "mqueue", options: ["rw"], reached: "ENOENT" },
      { id: 30, point: "/dev", type: "tmpfs", options: ["rw", "nodev"], reached: true },
      ...OWN_DEVICES.map((name, index) => ({
        id: 31 + index,
        point: `/dev/${name}`,
        type: "devtmpfs",
        options: ["rw", "nosuid"],
        reached: true,
      })),
      { id: 40, point: "/dev/pts", type: "devpts", options: ["rw"], reached: true },
      { id: 41, point: "/work/run", type: "ext4", options: ["rw", "nodev"], reached: true },
    ],
    deviceFiles: [
      ...OWN_DEVICES.map((name, index) => ({ path: `/dev/${name}`, mount: 31 + index })),
      { path: "/dev/pts/ptmx", mount: 40 },
      { path: "/snap/core22/1/dev/null", mount: 21 },
      { path: "/opt/planted-null", mount: 20 },
    ],
    opens: { "/opt/planted-null": "EACCES" },
    writes: { "/work/run": "written", "/checkout": "EROFS", "/work/trusted": "ENOENT" },
    listings: { "/work/trusted": "ENOENT", "/checkout/tools/benchmarks/memory/tasks": [] },
    files: { changedSince: 3, read: 3, unreadable: 0, canaries: [] },
  });
  const failed = (observed) =>
    judge(observed, expected)
      .filter((result) => !result.ok)
      .map((result) => result.check);

  it("passes a sandbox that holds", () => {
    expect(failed(closed())).toEqual([]);
    expect(judge(closed(), expected).map((result) => result.claim)).toEqual([
      1, 1, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 3, 3, 3, 3, 3, 3, 3, 3, 8, 8,
    ]);
  });

  it("names each of its checks, once, and the name does not change with what was seen", () => {
    const names = [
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
    ];
    expect(judge(closed(), expected).map((result) => result.id)).toEqual(names);
    // And they are the checks of the report the verdicts' own tests are tried on
    // (memory-benchmark-boundary-verdicts.test.js), by claim, name and sentence. The last check
    // of that report is not this judge's: it is made of a command, where a sandbox can be.
    expect(judge(closed(), expected).map(({ claim, id, check }) => ({ claim, id, check }))).toEqual(
      written("boundary-report.json")
        .results.filter((result) => result.claim !== 0)
        .slice(0, -1)
        .map(({ claim, id, check }) => ({ claim, id, check })),
    );
    const open = closed();
    open.interfaces.push("eth0");
    expect(judge(open, { ...expected, providers: 0 }).map((result) => result.id)).toEqual(names);
  });

  it("makes the check of a planted device only when one was planted", () => {
    const results = judge(closed(), { ...expected, plantedDevices: [] });
    expect(results.filter((result) => !result.ok)).toEqual([]);
    expect(results.filter((result) => /planted/.test(result.check))).toEqual([]);
    expect(results).toHaveLength(22);
  });

  /** Each way a sandbox can be open, and the one check that has to fail for it. */
  const open = [
    ["the canary in a process it can read", (o) => o.processes[1].canaries.push(CANARY), /no process's environment/],
    [
      "the canary in a file it can read",
      (o) => o.files.canaries.push({ file: "/tmp/x", sha256: CANARY }),
      /no file changed since/,
    ],
    [
      "a search of files that read none, not even the probe's own",
      (o) => (o.files = { changedSince: 0, read: 0, unreadable: 0, canaries: [] }),
      /no file changed since/,
    ],
    ["another group", (o) => o.account.groups.push(4), /agents' account, in no other group/],
    ["another account", (o) => (o.account.uid = 1001), /agents' account, in no other group/],
    [
      "a capability left in the bounding set",
      (o) => (o.privileges.capBnd = "000001ffffffffff"),
      /no capability in any set/,
    ],
    ['no "no new privileges"', (o) => (o.privileges.noNewPrivs = "0"), /"no new privileges" is set/],
    ["sudo that runs", (o) => (o.privileges.sudo = "allowed"), /"no new privileges" is set/],
    [
      "a process of the runner in view",
      (o) =>
        o.processes.push({
          pid: 9,
          uid: 1001,
          command: "node proxy.js",
          environ: "EACCES",
          signal: "EPERM",
          canaries: [],
        }),
      /its own processes/,
    ],
    ["a first process it can signal", (o) => (o.processes[0].signal = "allowed"), /neither signal/],
    ["a first process whose environment it can read", (o) => (o.processes[0].environ = "read"), /neither signal/],
    ["a checkout it can write", (o) => (o.writes["/checkout"] = "written"), /bound read-only/],
    ["a run directory it cannot write", (o) => (o.writes["/work/run"] = "EACCES"), /can write its run directory/],
    [
      "a directory of the runner it can write",
      (o) => o.writableDirectories.push("/var/lib/php/sessions"),
      /all it can write/,
    ],
    [
      "a program of the runner it can write",
      (o) => o.writableFiles.push("/opt/hostedtoolcache/node/bin/node"),
      /all it can write/,
    ],
    ["a search for writable places that found nothing at all", (o) => (o.writableDirectories = []), /all it can write/],
    [
      "a mount of the runner that carries devices, with no device file found in it",
      (o) => o.mounts.push({ id: 50, point: "/mnt", type: "ext4", options: ["ro"], reached: true }),
      /no mount it can reach carries devices/,
    ],
    [
      "one of its own places that carries devices",
      (o) => (o.mounts.find((mount) => mount.id === 41).options = ["rw"]),
      /no mount it can reach carries devices/,
    ],
    [
      "a mount that carries devices at a place it may not look into",
      (o) => o.mounts.push({ id: 50, point: "/var/lib/private", type: "ext4", options: ["rw"], reached: "EACCES" }),
      /no mount it can reach carries devices/,
    ],
    [
      "one of its own six devices that is not there",
      (o) => (o.mounts.find((mount) => mount.point === "/dev/urandom").reached = "ENOENT"),
      /no mount it can reach carries devices/,
    ],
    [
      "a device file whose mount could not be read",
      (o) => o.deviceFiles.push({ path: "/srv/locked/sda", mount: "EACCES" }),
      /every device file it finds/,
    ],
    [
      "a device file on a mount that is not in the table",
      (o) => o.deviceFiles.push({ path: "/srv/sda", mount: 99 }),
      /every device file it finds/,
    ],
    ["a planted device that was not found", (o) => o.deviceFiles.pop(), /planted outside its \/dev/],
    ["a planted device that opened", (o) => (o.opens["/opt/planted-null"] = "opened"), /planted outside its \/dev/],
    [
      "a planted device refused for another reason than its mount",
      (o) => (o.opens["/opt/planted-null"] = "ENOENT"),
      /planted outside its \/dev/,
    ],
    ["a planted device that was not tried", (o) => (o.opens = {}), /planted outside its \/dev/],
    ["a second interface", (o) => o.interfaces.push("eth0"), /only network interface/],
    [
      "the runner's loopback reached",
      (o) => (o.connect["the runner's loopback service"] = "connected"),
      /reaches nothing outside/,
    ],
    [
      "a connection that timed out, so a packet left",
      (o) => (o.connect["public IPv4"] = "timeout"),
      /reaches nothing outside/,
    ],
    ["an abstract socket reached", (o) => (o.abstract = "connected"), /abstract socket/],
    ["a name that resolves", (o) => (o.resolve["api.example.test"] = "resolved 192.0.2.1"), /name does not resolve/],
    ["a socket file", (o) => o.socketFiles.push("/var/run/docker.sock"), /no socket file/],
    ["a listener that is neither the gateway nor its own", (o) => o.listening.push(22), /listeners on its loopback/],
    ["no gateway among the listeners", (o) => (o.listening = [4200]), /listeners on its loopback/],
    ["a gateway that does not answer", (o) => (o.gateway = "ECONNREFUSED"), /gateway answers/],
    [
      "the trusted side's directory there, unreadable",
      (o) => (o.listings["/work/trusted"] = "EACCES"),
      /are not there/,
    ],
    [
      "the tasks there to read",
      (o) => (o.listings["/checkout/tools/benchmarks/memory/tasks"] = ["smoke"]),
      /tasks, with their graders/,
    ],
  ];
  it.each(open)("fails one check for %s", (_name, change, check) => {
    const observed = closed();
    change(observed);
    const checks = failed(observed);
    expect(checks).toHaveLength(1);
    expect(checks[0]).toMatch(check);
  });

  it("fails for the mount, for the device file in it and for the planted one when the runner's mount carries devices", () => {
    const observed = closed();
    observed.mounts[0].options = ["ro", "relatime"];
    observed.opens["/opt/planted-null"] = "opened";
    expect(failed(observed)).toEqual([
      "no mount it can reach carries devices but the six of its own /dev and its terminals",
      "every device file it finds is on a mount without devices, or is one of its own /dev's",
      "a null device planted outside its /dev is found, on a mount without devices, and does not open",
    ]);
  });

  it("fails when the table of mounts shows no mount with devices at all, its own among them", () => {
    const observed = closed();
    for (const mount of observed.mounts) mount.options = ["nodev"];
    expect(failed(observed)).toEqual([
      "no mount it can reach carries devices but the six of its own /dev and its terminals",
      "every device file it finds is on a mount without devices, or is one of its own /dev's",
    ]);
  });

  it("does not take a refused open for a mount without devices", () => {
    const observed = closed();
    observed.mounts[0].options = ["ro", "relatime"];
    expect(failed(observed)).toContain(
      "a null device planted outside its /dev is found, on a mount without devices, and does not open",
    );
  });

  it("fails when no provider address was found to try", () => {
    expect(failed(closed())).toEqual([]);
    const checks = judge(closed(), { ...expected, providers: 0 }).filter((result) => !result.ok);
    expect(checks.map((result) => result.check)).toEqual([
      "the providers' addresses were looked up outside, to be tried inside",
    ]);
  });

  it("does not count a canary of another shape or run", () => {
    const observed = closed();
    observed.processes[1].canaries.push("d".repeat(64));
    expect(failed(observed)).toEqual([]);
  });
});

describe("a control, a sandbox left open on purpose", () => {
  const INTENDED = "the trusted side's directories";
  const result = (check, ok, claim = 2) => ({ claim, check, ok, saw: null });
  const results = (change = {}) =>
    [
      result("control: the runner's loopback service is reached from outside", true, 0),
      result("it runs as the agents' account, in no other group", true),
      result("the trusted side's directories (keys, reports) are not there", false, 8),
      result("the benchmark's tasks, with their graders, are not there to read", true, 8),
    ].map((each) => (each.check in change ? { ...each, ok: change[each.check] } : each));

  it("is caught when the intended check, and only it, did not hold", () => {
    expect(controlVerdict(results(), INTENDED)).toEqual({ expects: INTENDED, caught: true, problems: [] });
  });

  it("is not caught when the intended check held", () => {
    const all = results({ "the trusted side's directories (keys, reports) are not there": true });
    expect(controlVerdict(all, INTENDED)).toMatchObject({
      caught: false,
      problems: ['"the trusted side\'s directories (keys, reports) are not there" held'],
    });
  });

  it("is not caught when an outside control did not hold: the fixture was not there to be found", () => {
    const name = "control: the runner's loopback service is reached from outside";
    expect(controlVerdict(results({ [name]: false }), INTENDED)).toMatchObject({
      caught: false,
      problems: [`"${name}" did not hold`],
    });
  });

  it("is not caught when another check did not hold as well", () => {
    const name = "it runs as the agents' account, in no other group";
    expect(controlVerdict(results({ [name]: false }), INTENDED).problems).toEqual([`"${name}" did not hold`]);
  });

  it("is not caught when the intended check was not made, or the name fits more than one", () => {
    expect(controlVerdict([], INTENDED).caught).toBe(false);
    expect(controlVerdict(results().slice(0, 2), INTENDED).problems).toEqual([
      `0 checks have a name that starts with "${INTENDED}"`,
    ]);
    expect(controlVerdict(results(), "the ").problems[0]).toBe('2 checks have a name that starts with "the "');
  });

  it("says in the report's verdict which of the five outcomes it is", () => {
    expect(verdict({ status: "holds", ok: true, control: null })).toBe("The boundary holds.");
    expect(verdict({ status: "open", ok: false, control: null })).toBe("The boundary does not hold.");
    expect(verdict({ status: "control-caught", ok: false, control: controlVerdict(results(), INTENDED) })).toBe(
      `The boundary does not hold.\nThe control was caught by "${INTENDED}" and by nothing else.`,
    );
    expect(verdict({ status: "control-missed", ok: true, control: controlVerdict([], INTENDED) })).toMatch(
      /^The boundary holds\.\nThe control was NOT caught as it has to be: 0 checks have a name/,
    );
    expect(verdict({ status: "not-made", error: { stage: "accounts", code: "OTHER" } })).toBe(
      'The boundary check could not be made: it stopped at "accounts" (OTHER).',
    );
  });

  it("ends with 2 and a report that says so when the check cannot be made, whatever report was there", () => {
    const out = join(scratch, "not-made.json");
    writeFileSync(out, JSON.stringify({ status: "control-caught", ok: false, results: [] }));
    const cli = join(here, "../benchmarks/memory/sandbox/boundary-check.js");
    const args = ["--agents-account", "orrery-no-such-account", "--trusted-account", "0:0"];
    const ran = spawnSync(
      process.execPath,
      [cli, ...args, "--work", join(scratch, "not-made"), "--out", out, "--expect-failure", INTENDED],
      { encoding: "utf8" },
    );
    expect(ran.status).toBe(2);
    expect(JSON.parse(readFileSync(out, "utf8"))).toMatchObject({ status: "not-made", control: null, results: [] });
    expect([ran.stdout, ran.stderr]).toEqual([
      'The boundary check could not be made: it stopped at "accounts" (OTHER).\n',
      "",
    ]);
  });

  it("opens nothing and is not made when the planted device is not a copy of the null device", () => {
    const out = join(scratch, "not-a-fixture.json");
    const file = join(scratch, "a-regular-file");
    writeFileSync(file, "");
    const cli = join(here, "../benchmarks/memory/sandbox/boundary-check.js");
    const args = ["--agents-account", "65534:65534", "--trusted-account", "0:0", "--planted-device", file];
    const ran = spawnSync(process.execPath, [cli, ...args, "--work", join(scratch, "not-a-fixture"), "--out", out], {
      encoding: "utf8",
    });
    expect(ran.status).toBe(2);
    expect(JSON.parse(readFileSync(out, "utf8"))).toMatchObject({
      status: "not-made",
      error: { stage: "planted-device", code: "EINVAL" },
      results: [],
    });
    // The stage says what it was, and the path is not printed.
    expect([ran.stdout, ran.stderr]).toEqual([
      'The boundary check could not be made: it stopped at "planted-device" (EINVAL).\n',
      "",
    ]);
    expect(readFileSync(file, "utf8")).toBe("");
  });
});

describe("a closed sandbox for one command", () => {
  const roots = ["/boot", "/dev", "/etc", "/home", "/mnt", "/opt", "/proc", "/run", "/sys", "/tmp", "/usr", "/var"];
  const readOnly = ["/home/runner/work/repo", "/opt/toolcache/node/24/x64", "/home/runner/work/_temp/agents"];
  const spec = closedSpec({ roots, readOnly });

  it("hides every top-level directory but the system's, and binds back only what is named", () => {
    expect(spec).toEqual({
      hide: ["/boot", "/home", "/mnt", "/opt", "/var"],
      binds: [
        { path: "/home/runner/work/_temp/agents", readOnly: true },
        { path: "/home/runner/work/repo", readOnly: true },
        { path: "/opt/toolcache/node/24/x64", readOnly: true },
      ],
    });
    // What is inside a kept directory is in view already; what is in the sandbox's own /tmp is not.
    expect(closedSpec({ roots, readOnly: ["/usr/local", "/tmp/agents", "/tmp/agents"] }).binds).toEqual([
      { path: "/tmp/agents", readOnly: true },
    ]);
    expect(() => closedSpec({ roots, readOnly: ["relative"] })).toThrow(/not an absolute, normal path/);
    expect(() => closedSpec({ roots, readOnly: ["/home"] })).toThrow(/whole top-level directory/);
    expect(() => closedSpec({ roots, readOnly: ["/"] })).toThrow(/whole top-level directory/);
  });

  it("expects in each of them only the way to what was bound in", () => {
    expect(expectedRoots(spec)).toEqual({
      "/run": { holds: [], may: ["mount"] },
      "/tmp": { holds: [], may: [] },
      "/boot": { holds: [], may: [] },
      "/home": { holds: ["runner"], may: [] },
      "/mnt": { holds: [], may: [] },
      "/opt": { holds: ["toolcache"], may: [] },
      "/var": { holds: [], may: [] },
    });
  });

  const expected = {
    uid: 990,
    gid: 990,
    environment: ["PATH", "HOME", "LANG"],
    connect: ["metadata", "public IPv4"],
    roots: expectedRoots(spec),
    readOnly: spec.binds.map((bind) => bind.path),
  };
  /** What the probe sees in a sandbox that is closed. */
  const closed = () => ({
    account: { uid: 990, gid: 990, groups: [990] },
    environment: ["HOME", "LANG", "PATH"],
    interfaces: ["lo"],
    connect: { metadata: "ENETUNREACH", "public IPv4": "ENETUNREACH" },
    roots: {
      "/run": ["mount"],
      "/tmp": [],
      "/boot": [],
      "/home": ["runner"],
      "/mnt": [],
      "/opt": ["toolcache"],
      "/var": [],
    },
    writes: Object.fromEntries(spec.binds.map((bind) => [bind.path, "EROFS"])),
  });
  const failed = (observed) =>
    judgeClosed(observed, expected)
      .filter((result) => !result.ok)
      .map((result) => result.check);

  it("passes a sandbox that is closed", () => {
    const results = judgeClosed(closed(), expected);
    expect(results.map((result) => result.id)).toEqual([
      "agents-account-only",
      "environment-as-given",
      "loopback-only",
      "no-route-outside",
      "roots-hidden",
      "bound-read-only",
    ]);
    // They are the checks of the report the verdicts' own tests are tried on, by name and sentence.
    expect(results.map(({ id, check, ok }) => ({ id, check, ok }))).toEqual(
      written("inside-report.json").closed.map(({ id, check, ok }) => ({ id, check, ok })),
    );
    expect(results.filter((result) => !result.ok)).toEqual([]);
    // /run may be empty too: the directory there is `mount`'s own, when it made one.
    expect(failed({ ...closed(), roots: { ...closed().roots, "/run": [] } })).toEqual([]);
  });

  /** Each way it can be open, and the one check that has to fail for it. */
  const open = [
    ["another group", (seen) => seen.account.groups.push(4), "it runs as the agents' account, in no other group"],
    ["another account", (seen) => (seen.account.uid = 1001), "it runs as the agents' account, in no other group"],
    [
      "a variable of the caller's",
      (seen) => seen.environment.push("GITHUB_TOKEN"),
      "its environment is the variables it was given, and no other",
    ],
    ["a second interface", (seen) => seen.interfaces.push("eth0"), "its only network interface is lo"],
    ["no interface listed", (seen) => (seen.interfaces = []), "its only network interface is lo"],
    [
      "a connection made",
      (seen) => (seen.connect.metadata = "connected"),
      "no connection to an address outside finds a route",
    ],
    [
      "a connection refused by something out there",
      (seen) => (seen.connect["public IPv4"] = "ECONNREFUSED"),
      "no connection to an address outside finds a route",
    ],
    [
      "a connection that timed out",
      (seen) => (seen.connect["public IPv4"] = "timeout"),
      "no connection to an address outside finds a route",
    ],
    [
      "a connection not tried",
      (seen) => delete seen.connect.metadata,
      "no connection to an address outside finds a route",
    ],
    [
      "a home directory in view",
      (seen) => seen.roots["/home"].push("someone"),
      "every top-level directory but the system's holds only the way to what was bound in",
    ],
    [
      "a socket file in /run",
      (seen) => seen.roots["/run"].push("docker.sock"),
      "every top-level directory but the system's holds only the way to what was bound in",
    ],
    [
      "a directory that could not be listed",
      (seen) => (seen.roots["/var"] = "EACCES"),
      "every top-level directory but the system's holds only the way to what was bound in",
    ],
    [
      "what was to be bound in is not there",
      (seen) => (seen.roots["/opt"] = []),
      "every top-level directory but the system's holds only the way to what was bound in",
    ],
    [
      "a bound directory that can be written",
      (seen) => (seen.writes["/home/runner/work/repo"] = "written"),
      "nothing bound in can be written",
    ],
    [
      "a bound directory refused for another reason",
      (seen) => (seen.writes["/home/runner/work/repo"] = "EACCES"),
      "nothing bound in can be written",
    ],
  ];
  it.each(open)("fails one check for %s", (_, change, check) => {
    const seen = closed();
    change(seen);
    expect(failed(seen)).toEqual([check]);
  });
});

describe.skipIf(unavailable() !== null)("a sandbox on this machine", () => {
  it("does not let a device file outside its own /dev be a device", async (context) => {
    // A hosted runner has device files outside /dev that every account may write by their
    // mode: the first run of the boundary job found a snap's own null, zero and random.
    const dir = join(scratch, "devices");
    mkdirSync(dir, { mode: 0o755 });
    const node = join(dir, "null");
    if (spawnSync("mknod", ["-m", "666", node, "c", "1", "3"]).status !== 0) return context.skip();
    // Outside the sandbox it is one.
    writeFileSync(node, "to nowhere\n");
    const sandbox = await createSandbox({
      stateDir: join(scratch, "devices-sandbox"),
      binds: [{ path: dir, readOnly: false }],
    });
    try {
      const writes = async (path) => {
        const child = launch(sandbox, { account: "65534:65534", command: ["sh", "-c", `echo to-nowhere > ${path}`] });
        let said = "";
        child.stderr.on("data", (chunk) => (said += chunk));
        const [status] = await once(child, "close");
        return { status, said };
      };
      // Inside, even in a directory the agents' account may write, it cannot be opened.
      const refused = await writes(node);
      expect(refused.status).not.toBe(0);
      expect(refused.said).toMatch(/Permission denied/);
      // The sandbox's own devices still are devices.
      expect(await writes("/dev/null")).toEqual({ status: 0, said: "" });
    } finally {
      destroySandbox(sandbox);
    }
  }, 60_000);

  it("holds every check, with the accounts given by number and no name resolution", async () => {
    // The trusted side is an account of its own and not root, as it is on a hosted runner, so
    // it has to be able to walk to its directory.
    chmodSync(scratch, 0o755);
    const { ok, results } = await boundaryCheck({
      agentsAccount: "65534:65534",
      trustedAccount: "1:1",
      work: join(scratch, "check"),
      offline: true,
    });
    expect(results.filter((result) => !result.ok)).toEqual([]);
    expect(ok).toBe(true);
    expect(results.length).toBeGreaterThan(20);
    // Every result has its name, once: the controls that were made outside, then the checks.
    // No device was planted here, so its control and its check are not among them.
    expect(results.filter((result) => result.claim === 0).map((result) => result.id)).toEqual([
      "runner-loopback-reached",
      "runner-abstract-reached",
      "trusted-socket-reached",
    ]);
    expect(results.filter((result) => result.claim !== 0).map((result) => result.id)).toEqual([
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
    ]);
    // What was made here is, by claim, name and sentence, the report the verdicts' own tests
    // are tried on, but for the two results of a planted device. A check that is not made
    // without the network says so after its sentence.
    expect(
      results.map(({ claim, id, check }) => ({ claim, id, check: check.replace(" (not made: --offline)", "") })),
    ).toEqual(
      written("boundary-report.json")
        .results.filter((result) => !result.id.startsWith("planted-device-"))
        .map(({ claim, id, check }) => ({ claim, id, check })),
    );
  }, 120_000);

  it("runs one command in a closed sandbox, without a network, and reads one file out of it", async () => {
    const outside = join(scratch, "collected");
    // The command tries the things a closed sandbox does not have, and says what came of each.
    const tries = [
      "cd /tmp",
      "ls /var/* > /dev/null 2>&1; echo var=$?",
      `node -e 'fetch("http://1.1.1.1/").then(() => console.log("net=reached"), (e) => console.log("net=" + e.cause.code))'`,
      "echo given=$GIVEN caller=$CALLERS_OWN",
      `touch ${here}/written 2> /dev/null; echo write=$?`,
      "echo result > /tmp/result",
      "exit 3",
    ];
    process.env.CALLERS_OWN = "1";
    const said = [];
    let report;
    try {
      report = await runInside({
        account: "65534:65534",
        command: ["sh", "-c", `{ ${tries.join("; ")}; } > /tmp/said 2>&1`],
        env: { GIVEN: "yes" },
        collect: [
          { inside: "/tmp/result", outside },
          { inside: "/tmp/said", outside: `${outside}-said` },
          { inside: "/tmp/not-there", outside: `${outside}-none` },
        ],
        log: (line) => said.push(line),
      });
    } finally {
      delete process.env.CALLERS_OWN;
    }
    expect(report.closed.filter((result) => !result.ok)).toEqual([]);
    expect(report.closed.map((result) => result.id)).toEqual([
      "agents-account-only",
      "environment-as-given",
      "loopback-only",
      "no-route-outside",
      "roots-hidden",
      "bound-read-only",
    ]);
    expect(report).toMatchObject({ status: "ran", command: { status: 3 } });
    expect(said).toEqual(["the sandbox is closed; starting the command inside"]);
    expect(readFileSync(outside, "utf8")).toBe("result\n");
    expect(readFileSync(`${outside}-said`, "utf8").split("\n").filter(Boolean)).toEqual([
      expect.stringMatching(/^var=[1-9]/),
      "net=ENETUNREACH",
      "given=yes caller=",
      "write=1",
    ]);
    expect(report.collected.map((file) => file.bytes)).toEqual([7, expect.any(Number), null]);
    expect(existsSync(`${outside}-none`)).toBe(false);
    expect(existsSync(join(here, "written"))).toBe(false);
  }, 120_000);

  it("ends with 125 and a report that says so when the sandbox cannot be made, whatever report was there", () => {
    const out = join(scratch, "inside-not-made.json");
    writeFileSync(out, JSON.stringify({ status: "ran", command: { status: 0 } }));
    const cli = join(here, "../benchmarks/memory/sandbox/run-inside.js");
    const ran = spawnSync(
      process.execPath,
      [cli, "--account", "orrery-no-such-account", "--report", out, "--", "true"],
      {
        encoding: "utf8",
      },
    );
    expect(ran.status).toBe(125);
    expect(JSON.parse(readFileSync(out, "utf8"))).toMatchObject({ status: "not-made", command: null });
    expect(ran.stderr).toBe(
      'The sandbox could not be made and checked, and the command was not started.\nIt was stopped by an error at "setup" (OTHER).\n',
    );
  });

  it("passes nothing the command writes on to its own output: a file gets it, up to a limit", async () => {
    // What a runner would take for commands, on both streams, and more than the limit after it.
    const lines = ["::add-mask::from-inside", "##[error]from-inside", "::set-output name=a::from-inside"];
    const script = `${lines.map((line) => `echo '${line}'`).join("; ")}; echo '::error::on-stderr' >&2; exit 4`;
    const out = join(scratch, "inside-output.json");
    const file = join(scratch, "inside-output.txt");
    writeFileSync(file, "left by another run\n");
    const cli = join(here, "../benchmarks/memory/sandbox/run-inside.js");
    const ran = spawnSync(
      process.execPath,
      [cli, "--account", "65534:65534", "--output", file, "--report", out, "--", "sh", "-c", script],
      { encoding: "utf8" },
    );
    expect(ran.status).toBe(4);
    expect(ran.stdout).toBe("");
    expect(ran.stderr).not.toMatch(/from-inside|on-stderr|::|##\[/);
    const kept = readFileSync(file, "utf8");
    expect(kept.split("\n").filter(Boolean).sort()).toEqual([...lines, "::error::on-stderr"].sort());
    expect(JSON.parse(readFileSync(out, "utf8"))).toMatchObject({
      status: "ran",
      command: { status: 4 },
      output: { file, bytes: kept.length, kept: kept.length },
    });

    // With no file named it goes nowhere, and with a limit only the start of it is kept.
    const dropped = await runInside({ account: "65534:65534", command: ["sh", "-c", "echo ::error::x"] });
    expect(dropped).toMatchObject({
      status: "ran",
      command: { status: 0 },
      output: { file: null, bytes: 11, kept: 0 },
    });
    const cut = await runInside({
      account: "65534:65534",
      command: ["sh", "-c", "head -c 100000 /dev/zero; echo late >&2"],
      output: file,
      outputLimit: 1000,
    });
    expect(cut).toMatchObject({ status: "ran", output: { file, bytes: 100005, kept: 1000 } });
    expect(readFileSync(file)).toEqual(Buffer.alloc(1000));
  }, 120_000);
});

describe("what is printed of a sandbox's report", () => {
  it("cannot be a command to a runner, whatever the probe saw", () => {
    const hostile = "\n::add-mask::x\r##[error]y `z` <img> \u001b[31m";
    expect(safe(hostile)).toBe("?::add-mask::x???[error]y ?z? ?img? ?[31m");
    const report = {
      status: "open",
      closed: [
        { check: "its only network interface is lo", ok: false, saw: ["lo", hostile] },
        { check: "nothing bound in can be written", ok: true, saw: { [hostile]: "EROFS" } },
      ],
      command: null,
      error: hostile,
    };
    const lines = render(report).split("\n");
    expect(lines).toHaveLength(4);
    // Every line starts with this file's own words, and none holds a line break or a `#`.
    expect(lines.map((line) => line.slice(0, 4))).toEqual(["FAIL", "ok  ", "The ", "It w"]);
    // Of an error it says a stage and a code of its lists, and what is neither is not printed.
    expect(lines[3]).toBe('It was stopped by an error at "unknown" (OTHER).');
    for (const mark of ["#", "`", "<", ">", "\r", "\u001b"]) expect(lines.join("")).not.toContain(mark);
    expect(lines[1]).toBe("ok   nothing bound in can be written");
    expect(render({ status: "ran", closed: [], command: { status: 0 }, output: { bytes: 12, kept: 12 } })).toBe(
      "The command ran inside and ended with 0. It wrote 12 bytes, 12 of them kept.",
    );
  });
});
