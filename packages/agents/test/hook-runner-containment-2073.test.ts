/**
 * Command hook containment (#2073, docs/hooks.md "Containment"): which route a host gets, why one
 * is refused, and, in each route this host has, that a descendant which leaves the hook's session
 * and process group with an empty environment from `/` (the gap the `/proc` scan of #1935 could
 * not see) is caught and ended. The result is `verified` only from the pid namespace, once
 * the kernel showed that end; a Windows Job Object's is `observed` with `assurance: job`, which
 * counts too; a cgroup leaf's is `observed` alone, which does not, since the
 * hook's account may move a descendant out of the leaf. On Windows it also shows that a breakaway
 * request stays in the job, and the one known way out of it. A synthetic supervisor (no kernel containment, no escape
 * attempt: a harmless program and a scripted observation) checks that verdict on every host. The
 * `/proc` scan stays as a diagnostic route, whose most is `observed`, and the suite shows it still
 * misses that descendant.
 *
 * CI names the routes its host is set up for in `ORRERY_HOOK_TEST_CONTAINMENT` (`cgroup`,
 * `pid-namespace`, both comma-separated, `job-object`, or `none`); the suite then fails unless this host has
 * exactly those. Every case runs on every host: a route this host lacks is checked through its
 * refusal instead.
 */
import { spawn } from "node:child_process";
import {
  existsSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  readlinkSync,
  realpathSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import { serializeHookEnvelope, type HookEventName } from "@orrery/core";
import {
  chooseHookContainment,
  HOOK_CGROUP_OBSERVED_REASON,
  HOOK_JOB_OBSERVED_REASON,
  HOOK_CONTAINMENT_ORDER,
  hookContainmentOrder,
  hookCgroupContainment,
  HookCompletionNotAccepted,
  hookContainment,
  hookEndCompletion,
  hookJobObjectContainment,
  hookProcessSlots,
  hookProcScanObservation,
  hookProgramDigest,
  ownHookCgroup,
  probeHookCgroup,
  probeHookJobObject,
  probeHookPidNamespace,
  requireAcceptedCompletion,
  runHookCommand,
  type HookCommandRequest,
  type HookContainment,
  type HookContainmentKind,
  type HookContainmentProbe,
  type HookEndSeen,
  type HookJobAddon,
  type HookLaunchSettled,
} from "../src/hook-runner/index.js";

const LINUX = process.platform === "linux";
const FIXTURES = fileURLToPath(new URL("./fixtures/hook-runner/", import.meta.url));
const HOOK = join(FIXTURES, "hook.mjs");
const ENVELOPES = new URL("../../core/test/fixtures/hooks/", import.meta.url);
const DELIVERY_ID = "hd_01JF8ZC003D3E4F5G6H7J8K9MN";
const OWN_NS = LINUX ? readlinkSync("/proc/self/ns/pid") : undefined;

const WINDOWS = process.platform === "win32";
const ROUTES: readonly HookContainmentKind[] = [...HOOK_CONTAINMENT_ORDER, "job-object"];
/** Each route's probe on this host; only its own system's are looked for. */
const PROBES: Record<HookContainmentKind, HookContainmentProbe> = {
  cgroup: LINUX ? probeHookCgroup() : { unavailable: "not Linux" },
  "pid-namespace": LINUX ? probeHookPidNamespace() : { unavailable: "not Linux" },
  "job-object": WINDOWS ? probeHookJobObject() : { unavailable: "not Windows" },
};
const AVAILABLE = hookContainmentOrder(process.platform).filter((kind) => "launch" in PROBES[kind]);
/** The completion a clean end in each route amounts to. */
const BEST: Record<HookContainmentKind, "verified" | "observed"> = {
  "pid-namespace": "verified",
  cgroup: "observed",
  "job-object": "observed",
};

let work: string;
let digest: string;
const leftovers: number[] = [];

beforeAll(async () => {
  work = realpathSync(mkdtempSync(join(tmpdir(), "hook-containment-2073-")));
  digest = await hookProgramDigest(HOOK);
});
afterAll(() => {
  for (const pid of leftovers)
    try {
      process.kill(pid, "SIGKILL");
    } catch {
      // Already gone.
    }
  rmSync(work, { recursive: true, force: true, maxRetries: 3 });
});
beforeEach(() => {
  vi.stubEnv("ORRERY_EXPERIMENTAL", "hooks");
});
afterEach(() => {
  vi.unstubAllEnvs();
});

let files = 0;
const outFile = () => join(work, `out-${++files}.json`);

function request<E extends HookEventName>(event: E, args: string[]): HookCommandRequest<E> {
  const envelope = JSON.parse(readFileSync(new URL(`${event}.json`, ENVELOPES), "utf8")) as Record<string, unknown>;
  Object.assign(envelope, { hookId: "fixture", deliveryId: DELIVERY_ID });
  return {
    hookId: "fixture",
    event,
    deliveryId: DELIVERY_ID,
    program: { path: HOOK, digest },
    interpreter: process.execPath,
    args,
    envelope: serializeHookEnvelope(envelope),
    timeoutSeconds: 10,
  };
}

/** Whether a process is live (a zombie holds nothing and does not count). */
function running(pid: number): boolean {
  if (!LINUX) {
    try {
      process.kill(pid, 0);
      return true;
    } catch {
      return false;
    }
  }
  try {
    const stat = readFileSync(`/proc/${pid}/stat`, "utf8");
    const state = stat.slice(stat.lastIndexOf(")") + 2, stat.lastIndexOf(")") + 3);
    return state !== "Z" && state !== "X";
  } catch {
    return false;
  }
}

/** Whether the process a fixture named, or anything else in its pid namespace when that is not ours, runs. */
function stillRunning({ pid, ns }: { pid: number; ns?: string }): boolean {
  if (ns === undefined || ns === OWN_NS) return running(pid);
  return readdirSync("/proc").some((name) => {
    if (!/^\d+$/.test(name)) return false;
    try {
      return readlinkSync(`/proc/${name}/ns/pid`) === ns && running(Number(name));
    } catch {
      return false;
    }
  });
}

/** The `orrery-hook-` leaves in the daemon's own cgroup. */
function leaves(): string[] {
  const own = ownHookCgroup();
  if ("unavailable" in own) return [];
  return readdirSync(own.dir).filter((name) => name.startsWith("orrery-hook-"));
}

describe("which route a host gets", () => {
  const route = (kind: HookContainmentKind): HookContainment => ({
    kind,
    best: BEST[kind],
    launch: () => {
      throw new Error("not run");
    },
  });
  const both = (kind: HookContainmentKind) => route(kind);
  const none = (kind: HookContainmentKind) => ({ unavailable: `no ${kind} here` });

  it("the order is pid namespace, then cgroup: a host with both gets the route that can verify", () => {
    expect(HOOK_CONTAINMENT_ORDER).toEqual(["pid-namespace", "cgroup"]);
    expect(chooseHookContainment({ platform: "linux", probe: both }).containment?.kind).toBe("pid-namespace");
  });

  it("a host without the pid namespace falls back to the cgroup, whose ends are only observed", () => {
    const choice = chooseHookContainment({
      platform: "linux",
      probe: (kind) => (kind === "pid-namespace" ? none(kind) : route(kind)),
    });
    expect(choice.containment?.kind).toBe("cgroup");
    expect(hookCgroupContainment({ dir: "/nowhere", path: "/nowhere" })).toMatchObject({
      kind: "cgroup",
      best: "observed",
      completionReason: HOOK_CGROUP_OBSERVED_REASON,
    });
  });

  it("the order can be changed in one place", () => {
    const choice = chooseHookContainment({ platform: "linux", order: ["cgroup", "pid-namespace"], probe: both });
    expect(choice.containment?.kind).toBe("cgroup");
  });

  it("Linux with neither is refused before anything starts, naming each route's reason", () => {
    const choice = chooseHookContainment({ platform: "linux", probe: none });
    expect(choice.refusal?.code).toBe("HOOK_CONTAINMENT_UNAVAILABLE");
    expect(choice.refusal?.message).toMatch(/pid-namespace: no pid-namespace here; cgroup: no cgroup here/);
  });

  it("Windows gets the Job Object and nothing else, and is refused without it", () => {
    expect(hookContainmentOrder("win32")).toEqual(["job-object"]);
    expect(chooseHookContainment({ platform: "win32", probe: both }).containment?.kind).toBe("job-object");
    const choice = chooseHookContainment({ platform: "win32", probe: none });
    expect(choice.refusal?.code).toBe("HOOK_CONTAINMENT_UNAVAILABLE");
    expect(choice.refusal?.message).toMatch(/job-object: no job-object here/);
  });

  it.each(["darwin", "freebsd"] as const)("%s is refused, whatever it has", (platform) => {
    const probe = vi.fn(both);
    const choice = chooseHookContainment({ platform, probe });
    expect(choice.refusal?.code).toBe("HOOK_CONTAINMENT_PLATFORM");
    expect(choice.refusal?.message).toMatch(/only on Linux and Windows/);
    expect(probe).not.toHaveBeenCalled();
  });

  it(`this host has exactly the routes it is set up for (${AVAILABLE.join(", ") || "none"})`, () => {
    const expected = process.env.ORRERY_HOOK_TEST_CONTAINMENT;
    if (expected !== undefined) expect(AVAILABLE.join(",") || "none").toBe(expected);
    const choice = hookContainment();
    if (AVAILABLE.length > 0) expect(choice.containment?.kind).toBe(AVAILABLE[0]);
    else
      expect(choice.refusal?.code).toBe(
        LINUX || WINDOWS ? "HOOK_CONTAINMENT_UNAVAILABLE" : "HOOK_CONTAINMENT_PLATFORM",
      );
  });
});

describe("the probes", () => {
  const reader =
    (files: Record<string, string>) =>
    (file: string): string => {
      const text = files[file];
      if (text === undefined) throw new Error(`ENOENT ${file}`);
      return text;
    };
  const mountinfo = (root: string, point: string) =>
    `30 25 0:26 ${root} ${point} rw,nosuid,nodev,noexec,relatime shared:4 - cgroup2 cgroup2 rw,nsdelegate\n`;

  it("finds the daemon's cgroup under the unified mount", () => {
    expect(
      ownHookCgroup(
        reader({
          "/proc/self/cgroup": "0::/system.slice/orrery.service\n",
          "/proc/self/mountinfo": mountinfo("/", "/sys/fs/cgroup"),
        }),
      ),
    ).toEqual({ dir: "/sys/fs/cgroup/system.slice/orrery.service", path: "/system.slice/orrery.service" });
    // A hybrid host mounts it elsewhere; a bound subtree shows only part of the hierarchy.
    expect(
      ownHookCgroup(
        reader({
          "/proc/self/cgroup": "1:cpu:/\n0::/user.slice/a.scope\n",
          "/proc/self/mountinfo": mountinfo("/user.slice", "/sys/fs/cgroup/unified"),
        }),
      ),
    ).toEqual({ dir: "/sys/fs/cgroup/unified/a.scope", path: "/user.slice/a.scope" });
  });

  it.each([
    ["no unified hierarchy", { "/proc/self/cgroup": "1:cpu:/\n", "/proc/self/mountinfo": "" }, /no cgroup v2/],
    [
      "a removed cgroup",
      { "/proc/self/cgroup": "0::/gone (deleted)\n", "/proc/self/mountinfo": mountinfo("/", "/sys/fs/cgroup") },
      /not usable/,
    ],
    [
      "no mount that reaches it",
      { "/proc/self/cgroup": "0::/a/b\n", "/proc/self/mountinfo": mountinfo("/c", "/sys/fs/cgroup") },
      /no cgroup2 file system/,
    ],
  ])("refuses %s", (_, files, why) => {
    const found = ownHookCgroup(reader(files));
    expect("unavailable" in found && found.unavailable).toMatch(why);
  });

  it("a cgroup the daemon's account cannot write is not used", () => {
    const probe = probeHookCgroup({ dir: work, path: "/not-a-cgroup" });
    // A plain directory has no cgroup.procs to write.
    expect("unavailable" in probe && probe.unavailable).toMatch(/not delegated/);
    expect(probeHookCgroup({ unavailable: "none here" })).toEqual({ unavailable: "none here" });
  });

  it("without the addon, or with one that is not it, there is no Job Object", () => {
    const gone = probeHookJobObject(join(work, "gone.node"));
    expect("unavailable" in gone && gone.unavailable).toMatch(/hook_job\.node did not load \(MODULE_NOT_FOUND\)/);
    const other = join(work, "other-addon.cjs");
    writeFileSync(other, "exports.hookJobVersion = 0;");
    expect(probeHookJobObject(other)).toEqual({ unavailable: "Orrery's hook_job.node is another version's" });
    const failing = join(work, "failing-addon.cjs");
    writeFileSync(failing, 'exports.hookJobVersion = 1; exports.create = () => { throw new Error("create: 5"); };');
    expect(probeHookJobObject(failing)).toEqual({ unavailable: "Windows made no Job Object (create: 5)" });
  });

  it("without a system bubblewrap, or one that cannot make the namespaces, there is no pid namespace", () => {
    expect(probeHookPidNamespace({})).toEqual({
      unavailable: "the system has no bubblewrap (bwrap) that only root can change",
    });
    if (!LINUX) return;
    // `false` stands in for a bubblewrap the kernel or AppArmor refuses.
    const refused = probeHookPidNamespace({
      bubblewrap: existsSync("/usr/bin/false") ? "/usr/bin/false" : "/bin/false",
    });
    expect("unavailable" in refused && refused.unavailable).toMatch(/could not make a user and pid namespace/);
  });
});

describe.each(ROUTES)("in the %s route", (kind) => {
  const probe = PROBES[kind];
  const has = "launch" in probe;
  const containment = has
    ? { containment: probe }
    : { refusal: { code: "HOOK_CONTAINMENT_UNAVAILABLE" as const, message: `no ${kind}: ${probe.unavailable}` } };
  const options = () => ({ slots: hookProcessSlots(4), scratchRoot: work, containment });

  it(`${has ? "catches and ends" : "refuses, so never misses,"} a descendant that left with no trace of the hook`, async () => {
    const file = outFile();
    const result = await runHookCommand(
      request("step.completing", ["detach", file, "20000", "setsid", "scrub", "away"]),
      options(),
    );
    if (!has) {
      expect(result).toMatchObject({
        failure: "refused",
        completion: "not-started",
        refusal: "HOOK_CONTAINMENT_UNAVAILABLE",
      });
      expect(existsSync(file)).toBe(false);
      return;
    }
    const detached = JSON.parse(readFileSync(file, "utf8")) as { pid: number; ns?: string; cgroup?: string };
    if (detached.ns === OWN_NS) leftovers.push(detached.pid);
    expect(result).toMatchObject({
      outcome: "failed",
      decision: "fail",
      failure: "left-running",
      exitCode: 0,
      completion: BEST[kind],
      containment: kind,
      scratchRemoved: true,
    });
    // The descendant stayed where it was born, so the end the route saw covers it.
    expect(stillRunning(detached)).toBe(false);
    if (kind === "pid-namespace") expect(detached.ns).not.toBe(OWN_NS);
    if (kind === "cgroup") {
      // Born in a leaf of its own, which is removed once it is empty.
      const leaf = detached.cgroup!.split("/").at(-1)!;
      expect(leaf).toMatch(/^orrery-hook-[0-9a-f]+$/);
      expect(leaves()).not.toContain(leaf);
    }
  });

  it(`${has ? `gives a clean hook's own answer as ${BEST[kind]}` : "refuses a clean hook too"}`, async () => {
    const result = await runHookCommand(request("tool.pre", ["print", '{"decision":"ask","reason":"r"}']), options());
    if (!has) {
      expect(result).toMatchObject({ failure: "refused", completion: "not-started" });
      expect(() => requireAcceptedCompletion(result)).toThrow(HookCompletionNotAccepted);
      return;
    }
    expect(result).toMatchObject({ outcome: "blocked", decision: "ask", completion: BEST[kind], containment: kind });
    if (kind === "job-object") {
      expect(requireAcceptedCompletion(result).reason).toBe("r");
      expect(result).toMatchObject({ assurance: "job", completionReason: HOOK_JOB_OBSERVED_REASON });
    } else if (BEST[kind] === "verified") {
      expect(requireAcceptedCompletion(result).reason).toBe("r");
      expect(result.completionReason).toBeUndefined();
      expect(result.assurance).toBeUndefined();
    } else {
      expect(result.assurance).toBeUndefined();
      expect(result.completionReason).toBe(HOOK_CGROUP_OBSERVED_REASON);
      expect(() => requireAcceptedCompletion(result)).toThrow(/only observed/);
    }
  });

  it(`${has ? "ends a hook at its timeout, with everything it started" : "refuses before any timeout"}`, async () => {
    const file = outFile();
    const result = await runHookCommand({ ...request("tool.pre", ["grandchild", file]), timeoutSeconds: 1 }, options());
    if (!has) {
      expect(result).toMatchObject({ failure: "refused", completion: "not-started" });
      return;
    }
    const grandchild = JSON.parse(readFileSync(file, "utf8")) as { pid: number; ns?: string };
    if (grandchild.ns === OWN_NS) leftovers.push(grandchild.pid);
    expect(result).toMatchObject({ outcome: "timeout", failure: "timeout", completion: BEST[kind], containment: kind });
    expect(stillRunning(grandchild)).toBe(false);
  });
});

describe.each(ROUTES)("when Orrery goes away, the %s route", (kind) => {
  const probe = PROBES[kind];
  it(`${"launch" in probe ? "leaves nothing of the hook's running" : "is not on this host, so nothing was started"}`, async () => {
    if (!("launch" in probe)) {
      expect(AVAILABLE).not.toContain(kind);
      return;
    }
    const scratch = mkdtempSync(join(work, "gone-"));
    const launch = probe.launch(
      { file: process.execPath, args: [HOOK, "flood", "16"], windowsVerbatimArguments: false },
      { cwd: scratch, env: { PATH: process.env.PATH ?? "" } },
    );
    launch.child.stdin!.end();
    const closed = new Promise<void>((resolve) => launch.child.once("close", () => resolve()));
    // The program is running (it wrote its output and waits) and holds the hook's stdout.
    await new Promise((resolve) => launch.child.stdout!.once("data", resolve));
    // What a daemon's death does to the holder: its end of the channel closes, nothing else.
    (launch.child.stdio[3] as unknown as { destroy(): void }).destroy();
    // stdout closes only once nothing holds it: the program has gone, with the holder.
    await closed;
    // Bounded by the test's own timeout: a program left running would hold stdout open forever.
    expect(launch.child.stdout!.readableEnded || launch.child.stdout!.destroyed).toBe(true);
    await launch.dispose();
  });
});

/**
 * A synthetic supervisor: the `HookContainment` interface with no kernel containment behind it. It
 * runs a harmless program (the fixture's `print`, which leaves nothing behind), and when the
 * program's pipes have closed it reports a scripted observation, as a route would, through
 * `hookEndCompletion`. Nothing tries to leave anything; only the verdict on what was seen is under
 * test, so it runs on every host.
 */
function syntheticSupervisor(kind: HookContainmentKind, seen: (started: boolean) => HookEndSeen): HookContainment {
  return {
    kind,
    best: BEST[kind],
    ...(kind === "cgroup" ? { completionReason: HOOK_CGROUP_OBSERVED_REASON } : {}),
    launch(line, o) {
      let exit = { code: null as number | null, signal: null as NodeJS.Signals | null };
      const child = spawn(line.file, [...line.args], {
        cwd: o.cwd,
        env: o.env,
        stdio: ["pipe", "pipe", "pipe"],
        windowsVerbatimArguments: line.windowsVerbatimArguments,
      });
      let started = false;
      child.once("spawn", () => (started = true));
      const settled = new Promise<HookLaunchSettled>((resolve) => {
        child.once("error", (error: NodeJS.ErrnoException) => {
          if (!started) resolve({ kind: "not-started", reason: error.code ?? "an error", completion: "not-started" });
        });
        child.once("close", (code, signal) => {
          exit = { code, signal };
          resolve({ kind: "ended", completion: hookEndCompletion(seen(started)) });
        });
      });
      return {
        child,
        settled,
        exit: () => exit,
        stop: async () => {
          child.kill("SIGKILL");
          return "unknown";
        },
        dispose: async () => undefined,
      };
    },
  };
}

describe("the verdict, from a synthetic supervisor and observation", () => {
  const supervised = (containment: HookContainment) =>
    runHookCommand(request("tool.pre", ["print", '{"decision":"ask","reason":"r"}']), {
      slots: hookProcessSlots(2),
      scratchRoot: work,
      containment: { containment },
    });

  it("a cgroup observation alone (leaf empty, pipes closed) is observed, with its reason, and is refused", async () => {
    const result = await supervised(
      syntheticSupervisor("cgroup", (started) => ({ route: "cgroup", started, leafEmpty: true, pipesClosed: true })),
    );
    expect(result).toMatchObject({
      outcome: "blocked",
      decision: "ask",
      completion: "observed",
      completionReason: HOOK_CGROUP_OBSERVED_REASON,
      containment: "cgroup",
    });
    expect(() => requireAcceptedCompletion(result)).toThrow(HookCompletionNotAccepted);
    expect(() => requireAcceptedCompletion(result)).toThrow(/only observed/);
  });

  it("a pid namespace's holder-confirmed end is verified, and passes", async () => {
    const result = await supervised(
      syntheticSupervisor("pid-namespace", (started) => ({ route: "pid-namespace", started, holderEnded: true })),
    );
    expect(result).toMatchObject({ outcome: "blocked", decision: "ask", completion: "verified" });
    expect(result.completionReason).toBeUndefined();
    expect(requireAcceptedCompletion(result).reason).toBe("r");
  });

  it("a pid namespace whose holder's end was not shown is unknown, and is refused", async () => {
    const result = await supervised(
      syntheticSupervisor("pid-namespace", (started) => ({ route: "pid-namespace", started, holderEnded: false })),
    );
    expect(result.completion).toBe("unknown");
    expect(() => requireAcceptedCompletion(result)).toThrow(HookCompletionNotAccepted);
  });

  it.each<[string, HookEndSeen, string]>([
    [
      "a cgroup leaf empty, pipes closed",
      { route: "cgroup", started: true, leafEmpty: true, pipesClosed: true },
      "observed",
    ],
    [
      "a cgroup leaf empty, a pipe open",
      { route: "cgroup", started: true, leafEmpty: true, pipesClosed: false },
      "unknown",
    ],
    ["a cgroup leaf not empty", { route: "cgroup", started: true, leafEmpty: false, pipesClosed: true }, "unknown"],
    [
      "a cgroup leaf, never started",
      { route: "cgroup", started: false, leafEmpty: true, pipesClosed: true },
      "not-started",
    ],
    ["a pid namespace's holder ended", { route: "pid-namespace", started: true, holderEnded: true }, "verified"],
    [
      "a pid namespace's holder not shown ended",
      { route: "pid-namespace", started: true, holderEnded: false },
      "unknown",
    ],
    [
      "a Job Object empty, pipes closed",
      { route: "job-object", started: true, jobEmpty: true, pipesClosed: true },
      "observed",
    ],
    [
      "a Job Object empty, a pipe open",
      { route: "job-object", started: true, jobEmpty: true, pipesClosed: false },
      "unknown",
    ],
    ["a Job Object not empty", { route: "job-object", started: true, jobEmpty: false, pipesClosed: true }, "unknown"],
    [
      "a Job Object, never started",
      { route: "job-object", started: false, jobEmpty: true, pipesClosed: true },
      "not-started",
    ],
    ["a pid namespace, never started", { route: "pid-namespace", started: false, holderEnded: true }, "not-started"],
  ])("%s amounts to %s", (_, seen, completion) => {
    expect(hookEndCompletion(seen)).toBe(completion);
  });
});

describe("the /proc scan, kept for diagnostics", () => {
  // Never chosen for a dispatch: only named here. Its most is `observed`.
  const options = () => ({
    slots: hookProcessSlots(4),
    scratchRoot: work,
    containment: { containment: hookProcScanObservation },
  });

  it("is never what a host is given", () => {
    expect(hookContainment().containment?.kind).not.toBe("proc-scan");
  });

  it(`${LINUX ? "misses" : "is Linux only: it is not run here, and would miss"} the descendant the containments catch, and stays observed`, async () => {
    if (!LINUX) return;
    const file = outFile();
    const result = await runHookCommand(
      request("step.completing", ["detach", file, "20000", "setsid", "scrub", "away"]),
      options(),
    );
    const { pid } = JSON.parse(readFileSync(file, "utf8")) as { pid: number };
    leftovers.push(pid);
    expect(result).toMatchObject({
      outcome: "ok",
      decision: "continue",
      completion: "observed",
      containment: "proc-scan",
    });
    expect(running(pid)).toBe(true);
    expect(() => requireAcceptedCompletion(result)).toThrow(/only observed/);
    process.kill(pid, "SIGKILL");
  });
});

describe("a cgroup route in a cgroup that is not one", () => {
  it("starts nothing when the program cannot be placed", async () => {
    if (!LINUX) return;
    const file = outFile();
    // A plain directory: its `cgroup.procs` is an ordinary file, and the kernel never shows the
    // holder in it, so the program is never started.
    const fake = hookCgroupContainment({ dir: work, path: "/orrery-not-a-cgroup" });
    const result = await runHookCommand(request("tool.pre", ["probe", file]), {
      slots: hookProcessSlots(1),
      scratchRoot: work,
      containment: { containment: fake },
    });
    expect(result).toMatchObject({
      outcome: "failed",
      failure: "spawn",
      completion: "not-started",
      containment: "cgroup",
    });
    expect(result.message).toMatch(/not seen in its cgroup/);
    expect(existsSync(file)).toBe(false);
  });
});

/**
 * The Job Object route's own steps, on every host, over a stand-in for the addon: the real holder and
 * channel, with a job that is only a list. What Windows itself does is checked by the route's cases
 * above and below, on Windows.
 */
describe("the job-object route over a stand-in for Windows", () => {
  function standIn(change: Partial<HookJobAddon> = {}) {
    const calls: string[] = [];
    let holder = 0;
    let ended = false;
    const addon: HookJobAddon = {
      create: () => (calls.push("create"), {}),
      assign: (_, pid) => {
        calls.push("assign");
        holder = pid;
      },
      others: () => (calls.push("others"), { running: 0, unsure: 0 }),
      active: () => (ended ? 0 : 1),
      terminate: () => {
        calls.push("terminate");
        ended = true;
        try {
          process.kill(holder, "SIGKILL");
        } catch {
          // It has already gone; Windows ends an empty job without complaint too.
        }
      },
      close: () => void calls.push("close"),
      ...change,
    };
    // What the holder itself loads.
    const path = join(work, "stand-in-addon.cjs");
    writeFileSync(path, "exports.inheritable = () => false;");
    return { addon, path, calls };
  }
  const options = (containment: HookContainment) => ({
    slots: hookProcessSlots(1),
    scratchRoot: work,
    containment: { containment },
  });

  it("places the holder, runs the program, ends the job and closes it: an end that counts, job-scoped and not verified", async () => {
    const { addon, path, calls } = standIn();
    const result = await runHookCommand(
      request("tool.pre", ["print", '{"decision":"ask","reason":"r"}']),
      options(hookJobObjectContainment(addon, path)),
    );
    expect(result).toMatchObject({ outcome: "blocked", decision: "ask", completion: "observed", assurance: "job" });
    // What was shown is never the pid namespace's `verified`; the policy takes it all the same.
    expect(result.completionReason).toBe(HOOK_JOB_OBSERVED_REASON);
    expect(requireAcceptedCompletion(result)).toBe(result);
    expect(() => requireAcceptedCompletion({ ...result, assurance: undefined } as never)).toThrow(/only observed/);
    expect(calls).toEqual(["create", "assign", "others", "terminate", "close"]);
  });

  it("anything else in the job when the program exits is a failure, then ended", async () => {
    const { addon, path, calls } = standIn({ others: () => ({ running: 1, unsure: 0 }) });
    const result = await runHookCommand(request("tool.pre", ["empty"]), options(hookJobObjectContainment(addon, path)));
    expect(result).toMatchObject({
      outcome: "failed",
      failure: "left-running",
      completion: "observed",
      assurance: "job",
    });
    expect(calls).toContain("terminate");
  });

  it("a process Windows will not describe is asked about again, and counts if it stays so", async () => {
    let asked = 0;
    const ending = standIn({ others: () => ({ running: 0, unsure: ++asked < 3 ? 1 : 0 }) });
    const ended = await runHookCommand(
      request("tool.pre", ["empty"]),
      options(hookJobObjectContainment(ending.addon, ending.path)),
    );
    expect(ended).toMatchObject({ outcome: "ok", completion: "observed", assurance: "job" });
    expect(asked).toBe(3);
    const stays = standIn({ others: () => ({ running: 0, unsure: 1 }) });
    const left = await runHookCommand(
      request("tool.pre", ["empty"]),
      options(hookJobObjectContainment(stays.addon, stays.path)),
    );
    expect(left).toMatchObject({ outcome: "failed", failure: "left-running" });
  });

  it("a job that cannot be read when the program exits counts as something left running", async () => {
    const { addon, path } = standIn({
      others: () => {
        throw new Error("QueryInformationJobObject: 5");
      },
    });
    const result = await runHookCommand(request("tool.pre", ["empty"]), options(hookJobObjectContainment(addon, path)));
    expect(result).toMatchObject({ outcome: "failed", failure: "left-running" });
  });

  it("a job Windows never shows empty is unknown, and is refused", async () => {
    const { addon, path } = standIn({ active: () => 1 });
    const result = await runHookCommand(request("tool.pre", ["empty"]), options(hookJobObjectContainment(addon, path)));
    expect(result.completion).toBe("unknown");
    expect(result.assurance).toBeUndefined();
    expect(() => requireAcceptedCompletion(result)).toThrow(HookCompletionNotAccepted);
  });

  it.each([
    ["the job cannot be made", { create: () => refuse("CreateJobObjectW: 5") }, /could not be made/],
    ["the holder cannot be placed", { assign: () => refuse("AssignProcessToJobObject: 5") }, /could not be put in/],
  ] as const)("nothing of the hook's starts when %s", async (_, change, why) => {
    const file = outFile();
    const { addon, path } = standIn(change);
    const result = await runHookCommand(
      request("tool.pre", ["probe", file]),
      options(hookJobObjectContainment(addon, path)),
    );
    expect(result).toMatchObject({ outcome: "failed", failure: "spawn", completion: "not-started" });
    expect(result.message).toMatch(why);
    expect(existsSync(file)).toBe(false);
  });

  it("nothing of the hook's starts when a program would get the holder's channel", async () => {
    const file = outFile();
    const { addon, path } = standIn();
    writeFileSync(path, "exports.inheritable = () => true;");
    const result = await runHookCommand(
      request("tool.pre", ["probe", file]),
      options(hookJobObjectContainment(addon, path)),
    );
    expect(result).toMatchObject({ outcome: "failed", failure: "spawn", completion: "not-started" });
    expect(existsSync(file)).toBe(false);
  });
});

function refuse(message: string): never {
  throw new Error(message);
}

describe("the console host, on Windows", () => {
  it(`${WINDOWS ? "is never taken for something a clean hook left running" : "is Windows only"}`, async () => {
    if (!WINDOWS || !("launch" in PROBES["job-object"])) return;
    // It ends at its own pace after the program, so once is not enough to show it.
    const o = { slots: hookProcessSlots(8), scratchRoot: work, containment: hookContainment() };
    const results = await Promise.all(
      Array.from({ length: 80 }, () => runHookCommand({ ...request("tool.pre", ["empty"]), timeoutSeconds: 30 }, o)),
    );
    expect(results.map((r) => r.failure ?? r.outcome)).toEqual(results.map(() => "ok"));
  }, 120_000);
});

describe("ways out of a Job Object, on Windows", () => {
  const LEAVE = join(FIXTURES, "leave-job.ps1");
  const powershell = join(process.env.SystemRoot ?? "", "System32", "WindowsPowerShell", "v1.0", "powershell.exe");
  /** Run the fixture as a hook; what it says it started. */
  async function leave(how: "breakaway" | "parent") {
    const file = outFile();
    const args = [how, file, process.execPath, HOOK, ...(how === "parent" ? [String(process.pid)] : [])];
    const result = await runHookCommand(
      {
        ...request("step.completing", args),
        program: { path: LEAVE, digest: await hookProgramDigest(LEAVE) },
        interpreter: powershell,
        shell: "powershell",
        // It compiles its Win32 calls first, which takes half a minute on a hosted runner.
        timeoutSeconds: 120,
      },
      { slots: hookProcessSlots(1), scratchRoot: work, containment: hookContainment() },
    );
    expect(existsSync(file), JSON.stringify(result)).toBe(true);
    const said = JSON.parse(readFileSync(file, "utf8")) as { error: number; pid: number };
    if (said.pid > 0) leftovers.push(said.pid);
    return { result, said };
  }

  it(`${WINDOWS ? "asking to break away does not leave it" : "is Windows only: a breakaway request is not tried here"}`, async () => {
    if (!WINDOWS || !("launch" in PROBES["job-object"])) return;
    const { result, said } = await leave("breakaway");
    // Windows either refuses the start (ERROR_ACCESS_DENIED) or keeps the child in the job.
    if (said.error !== 0) {
      expect(said).toEqual({ error: 5, pid: 0 });
      expect(result).toMatchObject({ outcome: "ok", completion: "observed", assurance: "job" });
    } else {
      expect(result).toMatchObject({
        outcome: "failed",
        failure: "left-running",
        completion: "observed",
        assurance: "job",
      });
      expect(running(said.pid)).toBe(false);
    }
  }, 150_000);

  // The documented limit (docs/hooks.md "Containment"), accepted for programs the owner trusts. A
  // release of Windows or Orrery that closes it fails this case, so the documentation follows.
  it(`${WINDOWS ? "a program that names another process as the parent does leave it, unseen" : "is Windows only: naming another parent is not tried here"}`, async () => {
    if (!WINDOWS || !("launch" in PROBES["job-object"])) return;
    const { result, said } = await leave("parent");
    expect(said.error).toBe(0);
    expect(result).toMatchObject({ outcome: "ok", decision: "continue", completion: "observed", assurance: "job" });
    expect(requireAcceptedCompletion(result)).toBe(result);
    expect(running(said.pid)).toBe(true);
    process.kill(said.pid, "SIGKILL");
  }, 150_000);
});
