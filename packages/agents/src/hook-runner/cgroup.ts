/**
 * Hooks (#2073, experimental flag `hooks`; docs/hooks.md "Containment"): the `cgroup` route. Each
 * command hook runs in a cgroup v2 leaf of its own, and its end is the kernel's word that the
 * leaf holds no process (`populated 0` in `cgroup.events`).
 *
 * **Where.** The leaf is made in the daemon's own cgroup, as the unified hierarchy names it in
 * `/proc/self/cgroup` and the mount table places it. That needs a cgroup the daemon's account may
 * write: a systemd unit with `Delegate=yes` (the unit's cgroup is then the account's), or a daemon
 * running as root. The probe (`probeHookCgroup`) makes and removes one leaf and checks that the
 * kernel gives it `cgroup.kill` (Linux 5.14 and later) and `cgroup.events`.
 *
 * **In the leaf before it runs.** The program is not started directly. Orrery's holder
 * (`holder.ts`) is started first; Orrery writes its pid into the leaf's `cgroup.procs` and reads
 * `/proc/<pid>/cgroup` back to see it there, in the same turn of its event loop as the start (so
 * the pid cannot yet have been reaped and is the holder's), and only then tells the holder to start
 * the program. Everything the program starts is born in the leaf.
 *
 * **The end.** When the program exits, the holder says so, and the leaf's `cgroup.procs` is
 * read: any process in it but the holder is a failure (`left-running`). Otherwise Orrery closes the
 * holder's channel and the holder leaves; `populated 0` then, with both of the hook's pipes closed,
 * is `observed` (never `verified`: see below). A stop (that failure, the timeout, a cancellation,
 * output over the bound) writes `1` to `cgroup.kill`, which the kernel turns into SIGKILL for every
 * process in the leaf, including any forked meanwhile, and is `observed` once `populated 0` and the
 * closing of both pipes are both seen within `HOOK_STOP_GRACE_MS`; otherwise `unknown`
 * (`hookEndCompletion`). Orrery waits for `cgroup.events` through
 * the kernel's change notice (inotify), not by polling. The leaf is removed afterwards.
 *
 * **What it does not hold.** A process may leave a cgroup only by writing its pid into another
 * cgroup's `cgroup.procs`, and only where its account may write the common parent's. The hook runs
 * as the daemon's account, which may write the daemon's delegated cgroup: a descendant that writes
 * its own pid there, or asks the account's service manager to move it (`systemd-run --user
 * --scope` under a user manager), leaves the leaf, and the leaf's `populated 0` no longer covers
 * it. Such a process that still holds one of the hook's pipes keeps the stop from being `verified`;
 * one that closed them is not seen. An empty leaf and closed pipes therefore show only what stayed
 * observable, not that every descendant stopped: membership of the leaf is not enforced
 * independently of the hook's account. So this route's best is `completion: observed`, with
 * `HOOK_CGROUP_OBSERVED_REASON`, which `requireVerifiedCompletion` refuses; it is chosen only on a
 * host without the pid namespace (`HOOK_CONTAINMENT_ORDER`), which has no such exit and is the
 * only route that gives `verified`. docs/hooks.md "Containment" says so.
 */
import { spawn } from "node:child_process";
import {
  accessSync,
  constants,
  existsSync,
  mkdirSync,
  readFileSync,
  rmdirSync,
  watch,
  writeFileSync,
  type FSWatcher,
} from "node:fs";
import { randomBytes } from "node:crypto";
import type { Socket } from "node:net";
// Kernel paths: `/` whatever the platform this module is loaded on (the probe's tests run on Windows too).
import { join } from "node:path/posix";
import type { ProcessExit } from "../host.js";
import { parseMountInfo } from "../codex-exec-isolation.js";
import type { HookCommandLine } from "./command-line.js";
import { HOOK_CGROUP_OBSERVED_REASON, hookEndCompletion, type HookCompletion } from "./completion.js";
import type { HookContainment, HookContainmentProbe, HookLaunch, HookLaunchSettled } from "./containment.js";
import { HOOK_HOLDER, HOOK_HOLDER_ENV, hookHolderChannel } from "./holder.js";
import { HOOK_STOP_GRACE_MS } from "./process-tree.js";

/** Leaves are named so; never anything else in the daemon's cgroup. */
const LEAF_PREFIX = "orrery-hook-";

/** A cgroup v2 directory and its path as `/proc/<pid>/cgroup` names it. */
export interface HookCgroupPlace {
  readonly dir: string;
  readonly path: string;
}

/**
 * The daemon's own cgroup in the unified hierarchy, from `/proc/self/cgroup` (`0::<path>`) and the
 * mount table, or why there is none to use.
 */
export function ownHookCgroup(
  read: (file: string) => string = (file) => readFileSync(file, "utf8"),
): HookCgroupPlace | { readonly unavailable: string } {
  let line: string | undefined;
  try {
    line = read("/proc/self/cgroup")
      .split("\n")
      .find((entry) => entry.startsWith("0::"));
  } catch {
    return { unavailable: "/proc/self/cgroup cannot be read" };
  }
  if (line === undefined) return { unavailable: "this process is in no cgroup v2 (unified) hierarchy" };
  const path = line.slice(3);
  if (!path.startsWith("/") || path.endsWith(" (deleted)"))
    return { unavailable: `this process's cgroup is not usable (${path})` };
  let mounts;
  try {
    mounts = parseMountInfo(read("/proc/self/mountinfo")).filter((mount) => mount.type === "cgroup2");
  } catch {
    return { unavailable: "/proc/self/mountinfo cannot be read" };
  }
  for (const mount of mounts) {
    const root = mount.root === "/" ? "" : mount.root;
    if (root !== "" && path !== root && !path.startsWith(`${root}/`)) continue;
    return { dir: join(mount.point, path.slice(root.length)), path };
  }
  return { unavailable: "no cgroup2 file system is mounted where this process's cgroup can be reached" };
}

/** `populated` from a leaf's `cgroup.events`. Throws when it cannot be read as one. */
function populated(leaf: string): boolean {
  const found = /^populated ([01])$/m.exec(readFileSync(join(leaf, "cgroup.events"), "utf8"));
  if (!found) throw new Error("cgroup.events has no populated line");
  return found[1] === "1";
}

/**
 * True once the kernel says `leaf` is empty, false at `ms` or when it cannot be read. Waits on the
 * kernel's change notice for `cgroup.events`; the file is read again after the watch is armed, so
 * a change between the two is not missed.
 */
function whenEmpty(leaf: string, ms: number): Promise<boolean> {
  return new Promise((resolve) => {
    let watcher: FSWatcher | undefined;
    let settled = false;
    const done = (empty: boolean) => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      watcher?.close();
      resolve(empty);
    };
    const check = () => {
      try {
        if (!populated(leaf)) done(true);
      } catch {
        done(false);
      }
    };
    const timer = setTimeout(() => done(false), ms);
    try {
      watcher = watch(join(leaf, "cgroup.events"), check);
      watcher.on("error", () => done(false));
    } catch {
      done(false);
      return;
    }
    check();
  });
}

/**
 * The `cgroup` route on this host, or why it is not available: the daemon's cgroup can be written,
 * and a leaf made in it has `cgroup.kill` and `cgroup.events`. The probe leaf is removed again.
 */
export function probeHookCgroup(
  place: HookCgroupPlace | { readonly unavailable: string } = ownHookCgroup(),
): HookContainmentProbe {
  if ("unavailable" in place) return place;
  try {
    accessSync(join(place.dir, "cgroup.procs"), constants.W_OK);
    accessSync(place.dir, constants.W_OK | constants.X_OK);
  } catch {
    return {
      unavailable: `the daemon's cgroup (${place.path}) is not delegated to its account (run the daemon in a unit with Delegate=yes)`,
    };
  }
  const probe = join(place.dir, `${LEAF_PREFIX}probe-${randomBytes(6).toString("hex")}`);
  try {
    mkdirSync(probe);
  } catch (error) {
    return {
      unavailable: `a cgroup cannot be made in the daemon's cgroup (${(error as NodeJS.ErrnoException).code ?? "an error"})`,
    };
  }
  try {
    if (!existsSync(join(probe, "cgroup.kill")))
      return { unavailable: "the kernel has no cgroup.kill (Linux 5.14 or later is needed)" };
    if (!existsSync(join(probe, "cgroup.events"))) return { unavailable: "the kernel has no cgroup.events" };
  } finally {
    try {
      rmdirSync(probe);
    } catch {
      // Left empty; the next probe makes another name.
    }
  }
  return hookCgroupContainment(place);
}

/** The `cgroup` route in `place`, without probing. */
export function hookCgroupContainment(place: HookCgroupPlace): HookContainment {
  return {
    kind: "cgroup",
    best: "observed",
    completionReason: HOOK_CGROUP_OBSERVED_REASON,
    launch: (line, o) => launchInCgroup(place, line, o),
  };
}

function launchInCgroup(
  place: HookCgroupPlace,
  line: HookCommandLine,
  o: { readonly cwd: string; readonly env: Readonly<Record<string, string>> },
): HookLaunch {
  const name = `${LEAF_PREFIX}${randomBytes(9).toString("hex")}`;
  const leaf = join(place.dir, name);
  const leafPath = `${place.path === "/" ? "" : place.path}/${name}`;
  let exit: ProcessExit = { code: null, signal: null };
  let isSettled = false;
  let settle: (value: HookLaunchSettled) => void = () => undefined;
  const settled = new Promise<HookLaunchSettled>(
    (resolve) =>
      (settle = (value) => {
        if (isSettled) return;
        isSettled = true;
        resolve(value);
      }),
  );
  let made = false;
  const removeLeaf = async () => {
    if (!made) return;
    try {
      rmdirSync(leaf);
    } catch {
      // Not empty, or already gone: left for the daemon's account to see.
    }
  };
  try {
    mkdirSync(leaf);
    made = true;
  } catch {
    // Settled below as not started.
  }
  const child = spawn(process.execPath, ["-e", HOOK_HOLDER], {
    cwd: "/",
    env: HOOK_HOLDER_ENV,
    stdio: ["pipe", "pipe", "pipe", "pipe"],
    shell: false,
    detached: true,
  });
  child.on("error", () => undefined);
  const control = child.stdio[3] as Socket | null;
  const closed = new Promise<void>((resolve) => child.once("close", () => resolve()));
  let started = false;
  /** The kernel showed the holder in the leaf. */
  let placed = false;
  let stopping: Promise<HookCompletion> | undefined;

  /** Whether the leaf holds a process but the holder; one that cannot be read counts as holding one. */
  const leftBesides = (holder: number): boolean => {
    try {
      return readFileSync(join(leaf, "cgroup.procs"), "utf8")
        .split("\n")
        .some((pid) => pid !== "" && pid !== String(holder));
    } catch {
      return true;
    }
  };
  /**
   * What is seen of the end of everything in the leaf: the kernel's `populated 0`, and both pipes
   * closed (nothing outside the leaf still holds them). At most `observed` (`hookEndCompletion`).
   */
  const ended = async (): Promise<HookCompletion> => {
    const [leafEmpty, pipesClosed] = await Promise.all([
      whenEmpty(leaf, HOOK_STOP_GRACE_MS),
      within(closed, HOOK_STOP_GRACE_MS),
    ]);
    return hookEndCompletion({ route: "cgroup", started, leafEmpty, pipesClosed });
  };
  const stop = (): Promise<HookCompletion> =>
    (stopping ??= (async () => {
      control?.destroy();
      if (!placed) {
        // The holder is outside any leaf and ran nothing of the hook's: it is Orrery's child to end.
        child.kill("SIGKILL");
        return (await within(closed, HOOK_STOP_GRACE_MS)) ? "not-started" : "unknown";
      }
      try {
        writeFileSync(join(leaf, "cgroup.kill"), "1");
      } catch {
        return "unknown";
      }
      return ended();
    })());
  const notStarted = (reason: string) =>
    void stop().then((completion) =>
      settle({
        kind: "not-started",
        reason,
        completion: completion === "verified" || completion === "observed" ? "unknown" : completion,
      }),
    );

  const pid = child.pid;
  if (!made || pid === undefined || control === null) {
    notStarted(made ? "the holder could not start" : "its cgroup could not be made");
    return { child, settled, exit: () => exit, stop, dispose: removeLeaf };
  }
  // In this turn, before Node can reap the holder: its pid is still its own.
  try {
    writeFileSync(join(leaf, "cgroup.procs"), `${pid}\n`);
    const seen = readFileSync(`/proc/${pid}/cgroup`, "utf8")
      .split("\n")
      .find((entry) => entry.startsWith("0::"));
    if (seen !== `0::${leafPath}`) {
      notStarted("it was not seen in its cgroup");
      return { child, settled, exit: () => exit, stop, dispose: removeLeaf };
    }
    placed = true;
  } catch (error) {
    notStarted(`it could not be moved into its cgroup (${(error as NodeJS.ErrnoException).code ?? "an error"})`);
    return { child, settled, exit: () => exit, stop, dispose: removeLeaf };
  }

  const channel = hookHolderChannel(control, {
    ready: () => {
      if (stopping === undefined) channel.start(line, { ...o, killOnLeave: join(leaf, "cgroup.kill") });
    },
    started: () => (started = true),
    failed: (reason) => notStarted(reason),
    exited: (exited) => {
      exit = exited;
      if (leftBesides(pid)) return settle({ kind: "left", when: "exit" });
      // Nothing but the holder: it leaves, and the leaf is shown empty.
      control.end();
      void ended().then((completion) => settle({ kind: "ended", completion }));
    },
  });
  // A holder that ends before the program started ran nothing of the hook's.
  child.once("exit", () => {
    if (!started) notStarted("the holder ended before the program started");
  });

  return { child, settled, exit: () => exit, stop, dispose: removeLeaf };
}

/** True when `promise` settles within `ms`. */
export function within(promise: Promise<unknown>, ms: number): Promise<boolean> {
  return new Promise((resolve) => {
    const timer = setTimeout(() => resolve(false), ms);
    void promise.then(() => {
      clearTimeout(timer);
      resolve(true);
    });
  });
}
