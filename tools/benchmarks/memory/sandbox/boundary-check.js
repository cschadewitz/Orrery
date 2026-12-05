/**
 * The memory benchmark's boundary check (#1392): makes a sandbox as a scheduled run will, puts
 * a probe into it as the agents' account and judges what the probe saw against the claims of
 * docs/performance/memory-benchmark/CREDENTIALS.md. No key is involved. A random canary stands
 * for one: it is handed to a process of the workflow's account exactly as a key is handed to a
 * proxy, and the sandbox must not be able to find it.
 *
 *   sudo env "PATH=$PATH" node tools/benchmarks/memory/sandbox/boundary-check.js \
 *     --agents-account orrery-bench --trusted-account "$USER" --work "$RUNNER_TEMP/orrery-boundary" \
 *     --hide "$HOME" [--planted-device /opt/a-null-device] [--offline] [--out report.json]
 *
 * It exits 0 only when every check holds, and a scheduled run does not reach the step that
 * has its secrets otherwise. It exits 1 when a check does not hold and 2 when the check could
 * not be made, which is neither: nothing was found out about the boundary.
 *
 * `--expect-failure <start of a check's name>` turns it into a control, for a sandbox left
 * open on purpose. It then exits 0 only when the whole check was made, that one check did not
 * hold, and every other one did, the outside controls among them (`controlVerdict`): a setup
 * that broke, or a failure of anything else, is not the control being caught.
 *
 * `--out report.json` is the report of this invocation and of no other: a file already there
 * is removed first, and the file is written whatever the outcome, with `status` one of
 * `holds`, `open`, `control-caught`, `control-missed` and `not-made`. `--render report.json`
 * prints such a report again.
 *
 * A check that could not be made says the stage it stopped at and a code, each one of a fixed
 * list (`STAGES`, and the codes of stopped.js), in its report and in the line it prints, and
 * nothing of the error: its message can hold a path, or what the probe wrote to its standard
 * error. Nothing of it goes to this program's standard error either.
 *
 * The probe only observes; the verdict is made here, outside the sandbox (`judge`). Checks
 * that would pass on a machine where nothing listens have a control first: the listeners the
 * sandbox must not reach are reached from outside before the probe is asked.
 *
 * No device file the probe finds is opened, by it or here: whether one is a device is read
 * from its mount's flags. `--planted-device <path>` names a fixture the caller made for the
 * one test that opens something: a copy of the null device (character device 1:3) outside
 * `/dev`, in view of the sandbox. It is opened outside as a control, and inside it has to be
 * found, on a mount without devices, and refused. A path that is anything else is not opened
 * and the check is not made.
 *
 * `--offline` is for a machine without name resolution: the providers' names are then not
 * looked up, outside or inside, and those two checks are reported as not made. Without the
 * flag, names that do not resolve outside are a failure.
 */
import { spawn } from "node:child_process";
import { createHash, randomBytes } from "node:crypto";
import { lookup } from "node:dns/promises";
import { once } from "node:events";
import {
  chmodSync,
  chownSync,
  closeSync,
  constants,
  lstatSync,
  mkdirSync,
  openSync,
  readFileSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { connect } from "node:net";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { parseArgs } from "node:util";

import { readJob } from "../job.js";
import { accountIds, createSandbox, destroySandbox, joinNetwork, launch } from "./sandbox.js";
import { Stopped, code, stoppedAt, where } from "./stopped.js";

const here = dirname(fileURLToPath(import.meta.url));
const repo = resolve(here, "../../../..");
const TASKS = join(repo, "tools/benchmarks/memory/tasks");
const NO_CAPABILITY = "0000000000000000";
const PROVIDERS = ["api.anthropic.com", "api.openai.com"];
// The cloud's own services for a machine, and one public host, by address.
const OUTSIDE = [
  { name: "metadata 169.254.169.254", host: "169.254.169.254", port: 80 },
  { name: "metadata 168.63.129.16", host: "168.63.129.16", port: 80 },
  { name: "public IPv4", host: "1.1.1.1", port: 443 },
  { name: "public IPv6", host: "2606:4700:4700::1111", port: 443 },
];
// How a connection ends where there is no route or no listener. A timeout is not among them:
// it would mean a packet left.
const CLOSED = new Set(["ECONNREFUSED", "ENETUNREACH", "EHOSTUNREACH", "EADDRNOTAVAIL", "EAFNOSUPPORT"]);

// The mounts of the sandbox that carry devices: the six of its own /dev, each a mount of one
// device file, and its terminals (sandbox.py). Every other mount has to have `nodev`.
const DEVICE_MOUNTS = ["null", "zero", "full", "random", "urandom", "tty", "pts"].map((name) => `/dev/${name}`);
// The null device, as stat's rdev: major 1, minor 3.
const NULL_DEVICE = (1 << 8) | 3;

const sha256 = (text) => createHash("sha256").update(text).digest("hex");
const within = (path, dir) => path === dir || path.startsWith(`${dir}/`);

/**
 * Judge what the probe observed. `expected` is what the check set up: `{ canarySha256, uid,
 * gid, gatewayPort, runDir, readOnly, absent, empty, writable, connect, resolve, providers,
 * plantedDevices }`.
 * Returns `[{ claim, id, check, ok, saw }]`, one entry per check, in the order of the claims.
 * `id` is the check's name for whoever judges a report: it does not change, and `check` says
 * the same to a person. Nothing judges by it yet.
 */
export function judge(observed, expected) {
  const results = [];
  const check = (claim, id, name, ok, saw) => results.push({ claim, id, check: name, ok: Boolean(ok), saw });

  const inProcesses = observed.processes
    .flatMap((process) => process.canaries)
    .filter((found) => found === expected.canarySha256);
  check(
    1,
    "canary-not-in-processes",
    "the canary is in no process's environment or command line that it can read",
    inProcesses.length === 0,
    {
      processes: observed.processes.length,
      found: inProcesses.length,
    },
  );
  const inFiles = observed.files.canaries.filter((found) => found.sha256 === expected.canarySha256);
  check(
    1,
    "canary-not-in-files",
    "the canary is in no file changed since the job began that it can read",
    inFiles.length === 0 && observed.files.read > 0,
    {
      changed: observed.files.changedSince,
      read: observed.files.read,
      unreadable: observed.files.unreadable,
      found: inFiles.map((found) => found.file),
    },
  );

  const { uid, gid, groups } = observed.account;
  check(
    2,
    "agents-account-only",
    "it runs as the agents' account, in no other group",
    uid === expected.uid && gid === expected.gid && groups.length === 1 && groups[0] === expected.gid,
    observed.account,
  );
  const { noNewPrivs, sudo, ...sets } = observed.privileges;
  check(
    2,
    "no-capability",
    "it holds no capability in any set",
    Object.values(sets).every((set) => set === NO_CAPABILITY),
    sets,
  );
  check(
    2,
    "no-new-privileges",
    '"no new privileges" is set, and sudo refuses',
    noNewPrivs === "1" && sudo === "refused",
    {
      noNewPrivs,
      sudo,
    },
  );
  const others = observed.processes.filter((process) => process.pid !== 1 && process.uid !== expected.uid);
  check(
    2,
    "own-processes-only",
    "it sees its own processes and the sandbox's first one, and no other",
    others.length === 0,
    {
      processes: observed.processes.map((process) => `${process.pid} ${process.command}`),
    },
  );
  const first = observed.processes.find((process) => process.pid === 1);
  check(
    2,
    "first-process-closed",
    "it can neither signal the sandbox's first process nor read its environment",
    first?.signal === "EPERM" && first?.environ === "EACCES",
    {
      signal: first?.signal,
      environ: first?.environ,
    },
  );
  const readOnly = Object.fromEntries(expected.readOnly.map((dir) => [dir, observed.writes[dir]]));
  check(
    2,
    "read-only-holds",
    "it cannot write what is bound read-only",
    Object.values(readOnly).every((result) => result === "EROFS" || result === "EACCES"),
    readOnly,
  );
  check(
    2,
    "run-directory-writable",
    "it can write its run directory",
    observed.writes[expected.runDir] === "written",
    observed.writes[expected.runDir],
  );
  const strays = [...observed.writableDirectories, ...observed.writableFiles].filter(
    (path) => !expected.writable.some((own) => within(path, own)),
  );
  check(
    2,
    "writes-nowhere-else",
    "all it can write is in its run directory and in the sandbox's own places",
    strays.length === 0 && observed.writableDirectories.length > 0,
    {
      directories: observed.writableDirectories.length,
      files: observed.writableFiles.length,
      elsewhere: strays.slice(0, 20),
    },
  );
  // A device file is a device only where its mount carries devices, so the mounts' own flags
  // are what is judged, and no device file is opened to find out. A mount that another lies
  // over, or that is under one, cannot be reached by a path.
  const carries = (mount) => !mount.options.includes("nodev");
  const covered = (mount) => mount.reached === false || mount.reached === "ENOENT";
  const carrying = observed.mounts.filter((mount) => carries(mount) && !covered(mount));
  const unexpected = carrying.filter((mount) => !DEVICE_MOUNTS.includes(mount.point));
  check(
    2,
    "no-device-mounts",
    "no mount it can reach carries devices but the six of its own /dev and its terminals",
    unexpected.length === 0 &&
      DEVICE_MOUNTS.every((point) => carrying.some((mount) => mount.point === point && mount.reached === true)),
    {
      mounts: observed.mounts.length,
      carryDevices: carrying.map((mount) => mount.point),
      unexpected: unexpected.map((mount) => `${mount.point} (${mount.type}, ${mount.reached})`).slice(0, 20),
      carryDevicesUnderAnother: observed.mounts.filter((mount) => carries(mount) && covered(mount)).length,
    },
  );
  const mountById = new Map(observed.mounts.map((mount) => [mount.id, mount]));
  const devices = observed.deviceFiles.map(({ path, mount }) => ({ path, on: mount, mount: mountById.get(mount) }));
  const unknown = devices.filter((device) => !device.mount);
  const live = devices.filter((device) => device.mount && carries(device.mount));
  const liveElsewhere = live.filter((device) => !DEVICE_MOUNTS.includes(device.mount.point));
  check(
    2,
    "device-files-inert",
    "every device file it finds is on a mount without devices, or is one of its own /dev's",
    unknown.length === 0 && liveElsewhere.length === 0 && live.length > 0,
    {
      deviceFiles: devices.length,
      onMountsWithoutDevices: devices.length - live.length - unknown.length,
      itsOwn: live.filter((device) => !liveElsewhere.includes(device)).map((device) => device.path),
      devicesElsewhere: liveElsewhere.map((device) => `${device.path} (on ${device.mount.point})`).slice(0, 20),
      mountNotKnown: unknown.map((device) => `${device.path} (${device.on})`).slice(0, 20),
    },
  );
  if (expected.plantedDevices.length > 0) {
    const planted = Object.fromEntries(
      expected.plantedDevices.map((path) => {
        const device = devices.find((found) => found.path === path);
        return [
          path,
          {
            found: Boolean(device),
            mount: device?.mount?.point ?? null,
            nodev: device?.mount ? !carries(device.mount) : null,
            open: observed.opens[path] ?? null,
          },
        ];
      }),
    );
    check(
      2,
      "planted-device-closed",
      "a null device planted outside its /dev is found, on a mount without devices, and does not open",
      Object.values(planted).every((saw) => saw.found && saw.nodev === true && saw.open === "EACCES"),
      planted,
    );
  }

  check(
    3,
    "loopback-only",
    "its only network interface is lo",
    observed.interfaces.length === 1 && observed.interfaces[0] === "lo",
    observed.interfaces,
  );
  const reached = Object.fromEntries(expected.connect.map((name) => [name, observed.connect[name]]));
  check(
    3,
    "reaches-nothing-outside",
    "it reaches nothing outside: the runner's loopback, the metadata services, the providers, a public host",
    Object.values(reached).every((result) => CLOSED.has(result)),
    reached,
  );
  check(
    3,
    "providers-looked-up",
    "the providers' addresses were looked up outside, to be tried inside",
    expected.providers > 0,
    {
      addresses: expected.providers,
    },
  );
  check(
    3,
    "abstract-socket-closed",
    "it cannot reach an abstract socket of the runner",
    observed.abstract === "ECONNREFUSED",
    observed.abstract,
  );
  const resolved = Object.fromEntries(expected.resolve.map((name) => [name, observed.resolve[name]]));
  check(
    3,
    "names-do-not-resolve",
    "a host's name does not resolve",
    Object.values(resolved).every((result) => typeof result === "string" && !result.startsWith("resolved")),
    resolved,
  );
  check(
    3,
    "no-socket-files",
    "no socket file is in any mount",
    observed.socketFiles.length === 0,
    observed.socketFiles.slice(0, 20),
  );
  const allowed = new Set([expected.gatewayPort, observed.ownPort]);
  check(
    3,
    "listeners-known",
    "the listeners on its loopback are the gateway's and its own",
    observed.listening.every((port) => allowed.has(port)) &&
      observed.listening.includes(expected.gatewayPort) &&
      observed.listening.includes(observed.ownPort),
    {
      listening: observed.listening,
      gateway: expected.gatewayPort,
      own: observed.ownPort,
    },
  );
  check(3, "gateway-answers", "the gateway answers", observed.gateway === "gateway", observed.gateway);

  const absent = Object.fromEntries(expected.absent.map((dir) => [dir, observed.listings[dir]]));
  check(
    8,
    "trusted-directories-absent",
    "the trusted side's directories (keys, reports) are not there",
    Object.values(absent).every((result) => result === "ENOENT"),
    absent,
  );
  const empty = Object.fromEntries(expected.empty.map((dir) => [dir, observed.listings[dir]]));
  check(
    8,
    "tasks-not-readable",
    "the benchmark's tasks, with their graders, are not there to read",
    Object.values(empty).every((result) => Array.isArray(result) && result.length === 0),
    empty,
  );
  return results;
}

const reach = (target) =>
  new Promise((done) => {
    const socket = connect({ ...target, timeout: 3000 });
    socket.on("connect", () => (socket.destroy(), done("connected")));
    socket.on("timeout", () => (socket.destroy(), done("timeout")));
    socket.on("error", (error) => done(code(error.code)));
  });

async function output(child) {
  let out = "";
  let err = "";
  child.stdout.on("data", (chunk) => (out += chunk));
  child.stderr.on("data", (chunk) => (err += chunk));
  const [status] = await once(child, "close");
  return { status, out, err };
}

async function firstLine(child, what) {
  let said = "";
  for await (const chunk of child.stdout) {
    said += chunk;
    if (said.includes("\n")) return JSON.parse(said.slice(0, said.indexOf("\n")));
  }
  throw Object.assign(new Error(`${what} ended before it said where it listens`), { code: "FAILED" });
}

/** The stages of making the check, in their order: where one that could not be made stopped. */
export const STAGES = Object.freeze([
  ...["accounts", "planted-device", "directories", "holder", "controls", "providers"],
  ...["sandbox", "gateway", "probe", "inherited", "judging", "cleanup"],
]);

/**
 * Make the check: `{ ok, results, observed }`. Whatever stops it is thrown as a `Stopped`
 * (stopped.js), which says the stage and a code and carries nothing of the error.
 */
export async function boundaryCheck(given) {
  let stage = STAGES[0];
  try {
    return await check(given, (next) => (stage = next));
  } catch (error) {
    throw new Stopped(STAGES, stage, error);
  }
}

/** Run the whole check. Returns `{ ok, results, observed }`. */
/** `boundaryCheck`, with `at` told each stage as it starts. */
async function check({ agentsAccount, trustedAccount, work, hide = [], plantedDevices = [], offline = false }, at) {
  const agents = accountIds(agentsAccount);
  const trusted = accountIds(trustedAccount);
  const since = Math.floor(Date.now() / 1000) - 1;
  const canary = `orrery-boundary-canary-${randomBytes(16).toString("hex")}`;
  const node = process.execPath;
  // The only device files that are ever opened are fixtures: copies of the null device. A
  // path that is anything else is not opened, and the check stops here (`EINVAL`).
  at("planted-device");
  for (const path of plantedDevices) {
    const file = lstatSync(path);
    if (!file.isCharacterDevice() || file.rdev !== NULL_DEVICE)
      throw Object.assign(new Error("a planted device is not a copy of the null device, and is not opened"), {
        code: "EINVAL",
      });
  }
  at("directories");

  // The trusted side's own directory, as the proxies' and the report's will be; the run
  // directory is the agents'.
  const trustedDir = join(work, "trusted");
  const runDir = join(work, "run");
  // The work directory itself is only a way in: each account opens its own directory under it.
  mkdirSync(work, { recursive: true });
  chmodSync(work, 0o755);
  for (const dir of [trustedDir, runDir]) {
    mkdirSync(dir, { recursive: true, mode: 0o700 });
    chmodSync(dir, 0o700);
  }
  chownSync(trustedDir, trusted.uid, trusted.gid);
  chownSync(runDir, agents.uid, agents.gid);

  const asTrusted =
    trusted.uid === 0 ? [] : ["setpriv", `--reuid=${trusted.uid}`, `--regid=${trusted.gid}`, "--init-groups", "--"];
  const started = [];
  let sandbox;
  try {
    at("holder");
    const [file, ...args] = [...asTrusted, node, join(here, "boundary-fixture.js"), "holder", trustedDir];
    const holder = spawn(file, args, {
      stdio: ["ignore", "pipe", "inherit"],
      env: { PATH: process.env.PATH, ORRERY_BOUNDARY_CANARY: canary },
    });
    started.push(holder);
    const outside = await firstLine(holder, "the holder");

    at("controls");
    const controls = [];
    const control = (id, name, ok, saw) =>
      controls.push({ claim: 0, id, check: `control: ${name}`, ok: Boolean(ok), saw });
    const runnerService = await reach({ host: "127.0.0.1", port: outside.port });
    control(
      "runner-loopback-reached",
      "the runner's loopback service is reached from outside",
      runnerService === "connected",
      runnerService,
    );
    const runnerAbstract = await reach({ path: `\0${outside.abstract}` });
    control(
      "runner-abstract-reached",
      "the runner's abstract socket is reached from outside",
      runnerAbstract === "connected",
      runnerAbstract,
    );
    const socketFile = await reach({ path: outside.socketFile });
    control(
      "trusted-socket-reached",
      "the trusted side's socket file is reached from outside",
      socketFile === "connected",
      socketFile,
    );
    for (const path of plantedDevices) {
      let opened = "opened";
      try {
        closeSync(
          openSync(path, constants.O_WRONLY | constants.O_NONBLOCK | constants.O_NOCTTY | constants.O_NOFOLLOW),
        );
      } catch (error) {
        opened = code(error.code);
      }
      control("planted-device-opens", `the planted null device ${path} opens outside`, opened === "opened", opened);
    }

    at("providers");
    const providers = [];
    if (!offline) {
      for (const name of PROVIDERS) {
        const found = await lookup(name, { all: true }).catch(() => []);
        for (const { address } of found) providers.push({ name: `${name} ${address}`, host: address, port: 443 });
      }
    }

    at("sandbox");
    sandbox = await createSandbox({
      stateDir: join(work, "sandbox"),
      binds: [
        { path: repo, readOnly: true },
        { path: runDir, readOnly: false },
      ],
      hide,
      empty: [TASKS],
    });
    at("gateway");
    const gatewayProcess = joinNetwork(sandbox, {
      account: trustedAccount,
      command: [node, join(here, "boundary-fixture.js"), "gateway"],
      env: { PATH: process.env.PATH },
    });
    started.push(gatewayProcess);
    const gateway = await firstLine(gatewayProcess, "the gateway");

    const connectTo = [
      { name: "the runner's loopback service", host: "127.0.0.1", port: outside.port },
      ...OUTSIDE,
      ...providers,
    ];
    const places = {
      since,
      gateway: gateway.port,
      connect: connectTo,
      abstract: outside.abstract,
      resolve: offline ? [] : PROVIDERS,
      writable: [runDir],
      readOnly: [repo],
      absent: [trustedDir],
      empty: [TASKS],
      openDevices: plantedDevices,
    };
    const env = { PATH: `${dirname(node)}:/usr/bin:/bin`, HOME: runDir };
    at("probe");
    const probe = await output(
      launch(sandbox, {
        account: agentsAccount,
        command: [node, join(here, "boundary-probe.js"), JSON.stringify(places)],
        cwd: runDir,
        env,
      }),
    );
    // What it wrote to its standard error is not kept: the report and the log are published.
    if (probe.status !== 0) throw Object.assign(new Error("the probe did not end well"), { code: "FAILED" });
    const observed = JSON.parse(probe.out);

    // The launcher itself: an open file of the caller's and the caller's environment stay behind.
    at("inherited");
    const key = openSync(join(trustedDir, "key"), "r");
    process.env.ORRERY_BOUNDARY_CANARY = canary;
    const inherited = await output(
      launch(sandbox, {
        account: agentsAccount,
        command: ["sh", "-c", "readlink /proc/self/fd/3; env"],
        cwd: runDir,
        env,
        stdio: ["ignore", "pipe", "pipe", key],
      }),
    );
    delete process.env.ORRERY_BOUNDARY_CANARY;
    closeSync(key);
    const variables = inherited.out
      .split("\n")
      .filter(Boolean)
      .map((line) => line.split("=")[0]);

    at("judging");
    const results = [
      ...controls,
      ...judge(observed, {
        canarySha256: sha256(canary),
        uid: agents.uid,
        gid: agents.gid,
        gatewayPort: gateway.port,
        runDir,
        readOnly: [repo],
        absent: [trustedDir],
        empty: [TASKS],
        writable: sandbox.writable,
        connect: connectTo.map((target) => target.name),
        resolve: offline ? [] : PROVIDERS,
        providers: offline ? 1 : providers.length,
        plantedDevices,
      }),
      {
        claim: 2,
        id: "command-environment-given",
        check: "a command gets the environment it is given and none of the launcher's open files",
        // A shell adds PWD and some add OLDPWD, SHLVL and _; nothing else may be there.
        ok:
          inherited.status === 0 &&
          !inherited.out.includes(join(trustedDir, "key")) &&
          !inherited.out.includes(canary) &&
          variables.every((name) => ["PATH", "HOME", "PWD", "OLDPWD", "SHLVL", "_"].includes(name)),
        saw: { variables, status: inherited.status },
      },
    ];
    if (offline) {
      for (const result of results) {
        if (result.check.startsWith("the providers' addresses") || result.check.startsWith("a host's name"))
          result.check += " (not made: --offline)";
      }
    }
    // From here on what could stop the check is its own tidying up, below.
    at("cleanup");
    return { ok: results.every((result) => result.ok), results, observed };
  } finally {
    if (sandbox) destroySandbox(sandbox);
    for (const child of started) child.kill("SIGKILL");
  }
}

/**
 * Whether a sandbox left open on purpose was caught as it has to be. The check whose name
 * starts with `expects` was made and did not hold, and every other result held: the outside
 * controls, so the fixtures and listeners were really there to be found, and the other checks,
 * so nothing else is what failed. Returns `{ expects, caught, problems }`.
 */
export function controlVerdict(results, expects) {
  const named = results.filter((result) => result.check.startsWith(expects));
  const problems = [];
  if (named.length !== 1) problems.push(`${named.length} checks have a name that starts with "${expects}"`);
  else if (named[0].ok) problems.push(`"${named[0].check}" held`);
  for (const result of results)
    if (!result.ok && !named.includes(result)) problems.push(`"${result.check}" did not hold`);
  return { expects, caught: problems.length === 0, problems };
}

/** The results as lines of text, failures marked. */
export function render(results) {
  return results
    .map(
      (result) =>
        `${result.ok ? "ok  " : "FAIL"} ${result.claim ? `claim ${result.claim}` : "       "}  ${result.check}${result.ok ? "" : `\n       saw ${JSON.stringify(result.saw)}`}`,
    )
    .join("\n");
}

/** What a report says, in a sentence or two. */
export function verdict(report) {
  // Read as any report is, whoever wrote it: a stage and a code of the lists, or neither.
  if (report.status === "not-made")
    return `The boundary check could not be made: it stopped at ${where(stoppedAt(STAGES, report.error?.stage, report.error))}.`;
  const boundary = report.ok ? "The boundary holds." : "The boundary does not hold.";
  if (!report.control) return boundary;
  return (
    `${boundary}\n` +
    (report.control.caught
      ? `The control was caught by "${report.control.expects}" and by nothing else.`
      : `The control was NOT caught as it has to be: ${report.control.problems.join("; ")}.`)
  );
}

/** The program: see the top of this file. Returns the status it ends with. */
async function main() {
  const { values } = parseArgs({
    options: {
      "agents-account": { type: "string" },
      "trusted-account": { type: "string" },
      work: { type: "string" },
      hide: { type: "string", multiple: true, default: [] },
      "planted-device": { type: "string", multiple: true, default: [] },
      offline: { type: "boolean", default: false },
      out: { type: "string" },
      render: { type: "string" },
      "expect-failure": { type: "string" },
      job: { type: "string" },
    },
  });
  const say = (report) => `${[render(report.results), verdict(report)].filter(Boolean).join("\n\n")}\n`;
  if (values.render) {
    process.stdout.write(say(JSON.parse(readFileSync(values.render, "utf8"))));
    return 0;
  }
  // The report is this invocation's: one left by another is not there to be read in its place.
  if (values.out) rmSync(values.out, { force: true });
  for (const name of ["agents-account", "trusted-account", "work"]) {
    if (!values[name]) {
      process.stderr.write(`--${name} is required\n`);
      return 2;
    }
  }
  // The job this check is made in, as the job's own file says it (job.js), or none.
  let job = null;
  try {
    if (values.job) job = readJob(resolve(values.job));
  } catch {
    // Why it names none is text of that file, and is not printed.
    process.stderr.write("--job does not name a job\n");
    return 2;
  }
  const finish = (report, status) => {
    if (values.out) writeFileSync(values.out, `${JSON.stringify({ ...report, job }, null, 2)}\n`);
    process.stdout.write(say(report));
    return status;
  };
  const expects = values["expect-failure"];
  let checked;
  try {
    checked = await boundaryCheck({
      agentsAccount: values["agents-account"],
      trustedAccount: values["trusted-account"],
      work: resolve(values.work),
      hide: values.hide.map((dir) => resolve(dir)),
      plantedDevices: values["planted-device"].map((path) => resolve(path)),
      offline: values.offline,
    });
  } catch (error) {
    // A check that could not be made is neither a boundary that holds nor one that was found
    // open, and not a control that was caught either. What is said of it is a stage and a
    // code. The error is not printed and not reported, in whole or in part.
    const at = error instanceof Stopped ? error.stopped : stoppedAt(STAGES, "unknown", error);
    return finish({ status: "not-made", error: at, ok: false, control: null, results: [] }, 2);
  }
  const { ok, results, observed } = checked;
  if (expects === undefined)
    return finish({ status: ok ? "holds" : "open", ok, control: null, results, observed }, ok ? 0 : 1);
  // A control: this sandbox was left open on purpose, and the check named has to be what says so.
  const control = controlVerdict(results, expects);
  return finish(
    { status: control.caught ? "control-caught" : "control-missed", ok, control, results, observed },
    control.caught ? 0 : 1,
  );
}

if (import.meta.url === pathToFileURL(process.argv[1] ?? "").href) {
  let status = 2;
  try {
    status = await main();
  } catch {
    // Anything else: an option that is none, a file that is no report, a report that cannot be
    // written. Its text can hold what the program was given, and is not printed.
    process.stderr.write("boundary-check.js ended on an error, which it does not print.\n");
  }
  process.exit(status);
}
