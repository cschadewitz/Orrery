/**
 * Hooks (#2073, experimental flag `hooks`; docs/hooks.md "Containment"): where a command hook's
 * processes run, so that Orrery can prove that every one of them has ended.
 *
 * A route is chosen once per daemon, in `HOOK_CONTAINMENT_ORDER`, before any hook starts:
 *
 * - `pid-namespace` (Linux, `hook-runner/pid-namespace.ts`): each hook runs in a user and pid
 *   namespace of its own, made by the system's bubblewrap, under a small first process of
 *   Orrery's. Its end is that first process's end, which the kernel does not let happen before
 *   every other process in the namespace has gone; nothing the hook starts can leave the
 *   namespace. The only Linux route that gives `completion: verified`, and that only about process
 *   lifetime (not file system or network isolation).
 * - `cgroup` (Linux, `hook-runner/cgroup.ts`): each hook runs in a cgroup v2 leaf of its own,
 *   made under the daemon's own cgroup where the daemon may make one and move a process into it
 *   (a delegated subtree: a systemd unit with `Delegate=yes`, or a daemon running as root). The
 *   program is in the leaf before it runs, and the leaf's `populated 0` is watched. But the hook's
 *   own account may move a descendant out of the leaf, so an empty leaf shows only what stayed
 *   in it: this route's best is `completion: observed` (`HOOK_CGROUP_OBSERVED_REASON`), which
 *   `requireAcceptedCompletion` refuses. A cgroup-only host runs command hooks, but never to an
 *   end that counts.
 *
 * - `job-object` (Windows, `hook-runner/job-object.ts`): each hook runs in a Job Object of its own
 *   that ends with the daemon and allows no breakaway. When Windows shows the job empty and
 *   the hook's pipes closed, it gives `completion: observed` with `assurance: job`. A program
 *   written to start a process under another process of the account gets out of the job: a
 *   documented limit, so the end is not `verified`, and one the owner accepted for the programs
 *   they trust, so `requireAcceptedCompletion` passes it.
 *
 * Where a host has none of its system's routes, and on every other system (macOS included), command
 * hooks are refused before anything starts, with a fixed code (`HookContainmentRefusalCode`).
 *
 * The `/proc` scan of #1935 (`hookProcScanObservation`) is kept for diagnostics and tests only:
 * it is never chosen, and the most it gives is `completion: observed`.
 */
import type { ChildProcess } from "node:child_process";
import type { HookAssurance } from "@orrery/core";
import type { ProcessExit } from "../host.js";
import type { HookCommandLine } from "./command-line.js";
import type { HookCompletion } from "./completion.js";
import { probeHookCgroup } from "./cgroup.js";
import { probeHookJobObject } from "./job-object.js";
import { probeHookPidNamespace } from "./pid-namespace.js";

/** A route a command hook can run in for a dispatch. */
export type HookContainmentKind = "cgroup" | "pid-namespace" | "job-object";

/**
 * The order the routes are tried in on Linux. The first one this host has is the one every hook runs in.
 * Change it here and nowhere else.
 *
 * The pid namespace comes first because it is the only Linux route that can verify a hook's end: no
 * process can leave a pid namespace, and its first process cannot end before every other one in
 * it has. A cgroup leaf can be left by any process whose account may write the delegated parent,
 * which includes the hook's, so its empty leaf is only `observed` (review of #2073). The cgroup is
 * kept as the fallback for hosts without bubblewrap or user namespaces: there it still kills and
 * accounts for what stays in the leaf, but no result it gives authorizes a dispatch.
 */
export const HOOK_CONTAINMENT_ORDER: readonly HookContainmentKind[] = ["pid-namespace", "cgroup"];

/** The routes tried on `platform`, in order; none where Orrery has no route for it. */
export function hookContainmentOrder(platform: NodeJS.Platform): readonly HookContainmentKind[] {
  if (platform === "linux") return HOOK_CONTAINMENT_ORDER;
  return platform === "win32" ? ["job-object"] : [];
}

/**
 * Why command hooks are refused before anything starts.
 * - `HOOK_CONTAINMENT_PLATFORM`: an operating system Orrery has no containment route for
 *   (macOS, anything but Linux and Windows).
 * - `HOOK_CONTAINMENT_UNAVAILABLE`: Linux or Windows, but none of its routes
 *   (`hookContainmentOrder`) is available on this host (each one's reason is in the message).
 */
export type HookContainmentRefusalCode = "HOOK_CONTAINMENT_PLATFORM" | "HOOK_CONTAINMENT_UNAVAILABLE";

export interface HookContainmentRefusal {
  readonly code: HookContainmentRefusalCode;
  readonly message: string;
}

/** How one start of a hook ended, as far as its containment can say. */
export type HookLaunchSettled =
  /** The program exited, its output is over and nothing of the hook's is running: `completion` says how that is known. */
  | { readonly kind: "ended"; readonly completion: HookCompletion }
  /** Something of the hook's was found running once the program had exited (`when`). Call `stop`. */
  | { readonly kind: "left"; readonly when: "exit" | "close" }
  /** The program never started. `completion` is `not-started` once nothing of the attempt is left, else `unknown`. */
  | { readonly kind: "not-started"; readonly reason: string; readonly completion: HookCompletion };

/** One start of a hook's program inside a containment. */
export interface HookLaunch {
  /** The process Orrery started. Its stdin, stdout and stderr are the hook's. */
  readonly child: ChildProcess;
  /** Settles once; see `HookLaunchSettled`. */
  readonly settled: Promise<HookLaunchSettled>;
  /** The program's own exit, once seen. */
  exit(): ProcessExit;
  /** End everything of the hook's now, and say what is known of that end. */
  stop(): Promise<HookCompletion>;
  /** Remove what the containment made for this start. Called once, after the end. */
  dispose(): Promise<void>;
}

/** A way to start a hook's program. */
export interface HookContainment {
  /** `proc-scan` is the diagnostic observation of #1935, never chosen for a dispatch. */
  readonly kind: HookContainmentKind | "proc-scan";
  /**
   * The most this route can say of a hook's end: `verified` for the pid namespace, `observed`
   * otherwise.
   */
  readonly best: "verified" | "observed";
  /** Why this route's ends are only `observed`; the result's `completionReason` when it gives that. */
  readonly completionReason?: string;
  /** What an `observed` end of this route still assures; the result's `assurance` when it gives that. */
  readonly assurance?: HookAssurance;
  /** Start `line` in `cwd` with exactly `env`. Never throws: a failure to start is `settled`'s `not-started`. */
  launch(
    line: HookCommandLine,
    o: { readonly cwd: string; readonly env: Readonly<Record<string, string>> },
  ): HookLaunch;
}

export type HookContainmentChoice =
  | { readonly containment: HookContainment; readonly refusal?: undefined }
  | { readonly containment?: undefined; readonly refusal: HookContainmentRefusal };

/** What a route's probe found: the route, or why this host does not have it. */
export type HookContainmentProbe = HookContainment | { readonly unavailable: string };

/**
 * The first route in `order` that `probe` finds on `platform`, or the refusal. Pure but for
 * `probe`, which the default (`hookContainment`) runs against this host.
 */
export function chooseHookContainment(o: {
  readonly platform: NodeJS.Platform;
  readonly order?: readonly HookContainmentKind[];
  readonly probe: (kind: HookContainmentKind) => HookContainmentProbe;
}): HookContainmentChoice {
  const order = o.order ?? hookContainmentOrder(o.platform);
  if (order.length === 0)
    return {
      refusal: {
        code: "HOOK_CONTAINMENT_PLATFORM",
        message: `command hooks run only on Linux and Windows for now: on ${o.platform} Orrery cannot contain a hook's processes, so it cannot prove that every one has ended`,
      },
    };
  const why: string[] = [];
  for (const kind of order) {
    const found = o.probe(kind);
    if ("launch" in found) return { containment: found };
    why.push(`${kind}: ${found.unavailable}`);
  }
  return {
    refusal: {
      code: "HOOK_CONTAINMENT_UNAVAILABLE",
      message: `command hooks need a containment and this host has none (${why.join("; ")})`,
    },
  };
}

let chosen: HookContainmentChoice | undefined;

/**
 * This daemon's route, probed once (the first hook to run pays for it) and kept: a namespace made
 * by bubblewrap, then a cgroup leaf made and removed, in `HOOK_CONTAINMENT_ORDER`; on Windows, a
 * Job Object made and closed.
 */
export function hookContainment(): HookContainmentChoice {
  return (chosen ??= chooseHookContainment({
    platform: process.platform,
    probe: (kind) =>
      kind === "cgroup" ? probeHookCgroup() : kind === "job-object" ? probeHookJobObject() : probeHookPidNamespace(),
  }));
}
