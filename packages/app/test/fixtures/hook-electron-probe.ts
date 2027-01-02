/**
 * Run as Electron acting as Node, the way the packaged app runs its daemon, by
 * `hook-holder-electron-2736.test.ts`: starts one command hook in each containment route this host
 * has, and prints what each gave as one line of JSON.
 *
 * `process.argv`: the hook's program, the Node that interprets it, the file its `probe` mode writes
 * to, the `run.finished` envelope, and the Job Object addon (Windows).
 */
import { existsSync, readFileSync, rmSync } from "node:fs";
import { serializeHookEnvelope } from "../../../core/src/index.js";
import {
  hookProcessSlots,
  hookProgramDigest,
  probeHookCgroup,
  probeHookJobObject,
  probeHookPidNamespace,
  runHookCommand,
} from "../../../agents/src/hook-runner/index.js";

const [program, interpreter, seen, envelopeFile, addon] = process.argv.slice(2) as [
  string,
  string,
  string,
  string,
  string,
];
const probes =
  process.platform === "win32" ? [probeHookJobObject(addon)] : [probeHookPidNamespace(), probeHookCgroup()];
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
  });
}
process.stdout.write(`${JSON.stringify({ electron: process.versions.electron, routes })}\n`);
