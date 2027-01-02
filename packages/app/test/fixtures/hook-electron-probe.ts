/**
 * Run as Electron acting as Node, the way the packaged app runs its daemon, by
 * `hook-holder-electron-2736.test.ts`: starts one command hook in each containment route this host
 * has, and prints what each gave as one line of JSON. For a Job Object that includes what Windows
 * answered at the end, since a result of `unknown` does not say which part of the end was not seen.
 *
 * `process.argv`: the hook's program, the Node that interprets it, the file its `probe` mode writes
 * to, the `run.finished` envelope, and the Job Object addon (Windows).
 */
import { existsSync, readFileSync, rmSync } from "node:fs";
import { createRequire } from "node:module";
import { serializeHookEnvelope } from "../../../core/src/index.js";
import {
  hookJobObjectContainment,
  hookProcessSlots,
  hookProgramDigest,
  probeHookCgroup,
  probeHookJobObject,
  probeHookPidNamespace,
  runHookCommand,
  type HookJobAddon,
} from "../../../agents/src/hook-runner/index.js";
import type { HookContainmentProbe } from "../../../agents/src/hook-runner/containment.js";

const [program, interpreter, seen, envelopeFile, addon] = process.argv.slice(2) as [
  string,
  string,
  string,
  string,
  string,
];
/** What the addon answered from `terminate` on: how it went, and each new count of the job's processes, with its ms. */
const end: string[] = [];
let ended: number | undefined;
function watched(real: HookJobAddon): HookJobAddon {
  const note = (what: string) => {
    const at = Math.round(performance.now() - (ended ?? performance.now()));
    if (end.at(-1)?.startsWith(`${what} `) !== true) end.push(`${what} at ${at}`);
  };
  const noted = <T>(call: string, run: () => T, say: (value: T) => string): T => {
    try {
      const value = run();
      note(say(value));
      return value;
    } catch (error) {
      note(`${call}: ${(error as Error).message}`);
      throw error;
    }
  };
  return {
    create: () => real.create(),
    assign: (job, pid) => real.assign(job, pid),
    others: (job, pid) => real.others(job, pid),
    close: (job) => real.close(job),
    active: (job) =>
      noted(
        "active",
        () => real.active(job),
        (count) => `active ${count}`,
      ),
    terminate: (job) => {
      ended = performance.now();
      noted(
        "terminate",
        () => real.terminate(job),
        () => "terminated",
      );
    },
  };
}
function jobObject(): HookContainmentProbe {
  const probe = probeHookJobObject(addon);
  if (!("launch" in probe)) return probe;
  return hookJobObjectContainment(watched(createRequire(import.meta.url)(addon) as HookJobAddon), addon);
}
const probes = process.platform === "win32" ? [jobObject()] : [probeHookPidNamespace(), probeHookCgroup()];
const deliveryId = "hd_01JF8ZC003D3E4F5G6H7J8K9MN";
const envelope = {
  ...(JSON.parse(readFileSync(envelopeFile, "utf8")) as Record<string, unknown>),
  hookId: "fixture",
  deliveryId,
};
const routes = [];
for (const probe of probes) {
  if (!("launch" in probe)) continue;
  rmSync(seen, { force: true });
  const result = await runHookCommand(
    {
      hookId: "fixture",
      event: "run.finished",
      deliveryId,
      program: { path: program, digest: await hookProgramDigest(program) },
      interpreter,
      args: ["probe", seen],
      envelope: serializeHookEnvelope(envelope),
      timeoutSeconds: 20,
    },
    { slots: hookProcessSlots(1), containment: { containment: probe } },
  );
  // Absent when the program did not run.
  const env = existsSync(seen) ? (JSON.parse(readFileSync(seen, "utf8")) as { env: object }).env : undefined;
  routes.push({
    kind: probe.kind,
    completion: result.completion,
    problem: result.outcome === "ok" ? undefined : (result.message ?? result.outcome),
    env: env && Object.keys(env),
    end: probe.kind === "job-object" ? end : undefined,
  });
}
process.stdout.write(`${JSON.stringify({ electron: process.versions.electron, routes })}\n`);
