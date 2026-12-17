/**
 * A daemon's hook dispatcher in a process of its own, for the at-least-once suite (#1948, H6):
 * `hooks-acceptance-kill.test.ts` starts it, kills it with SIGKILL in the middle of a delivery, and
 * starts it again over the same store to recover. It loads the built packages (`dist`), as a
 * daemon does. One argument, a JSON object:
 *
 * - `mode`: `deliver` (open the run's `run.started` delivery, print `accepted`, then wait to be
 *   killed) or `recover` (`recover()`, wait until every delivery settles, print a JSON summary and
 *   exit 0).
 * - `storeDir`, `configDir`, `workspace`: the daemon's store, configuration and workspace.
 * - `hook`: the hook definition (`HookDefinitionSchema`), declared at daemon scope.
 * - `allowedUrls`: `hooks.http.allowedUrls`.
 * - `backoffMs`: the delay before every retry.
 * - `trust`: `store` (the real trust store under `storeDir`) or `stub` (every hook trusted by one
 *   unchanging grant; for an `http` hook, and off Linux, where the store needs the packaged boundary
 *   on Windows). `pinned` (`{ path, digest }`) is then the program a command hook runs.
 *
 * Only ids and fixed codes are printed. The signing key comes from the environment (`HOOK_SIGNING`)
 * through the secret catalogue, as a configured `env` secret does.
 */
import { createHash } from "node:crypto";
import { join } from "node:path";
import { hookProcessSlots } from "@orrery/agents";
import { hookCommandVariables, HookDefinitionSchema, hookRef } from "@orrery/core";
import { HookDispatcher, HookHttpEffects, replayLifecycle } from "@orrery/engine";
import {
  EffectOutbox,
  HOOK_EFFECT_OUTBOX_DIR,
  HookHttpEffectRecordSchema,
  InMemoryEventStore,
  JsonlDurableInbox,
  openHookJournal,
  openHookTrustStore,
} from "@orrery/store";

const o = JSON.parse(process.argv[2]);
const RUN = "run_01JF8Z6W3K2M4N5P6Q7R8S9T0V";
const STEP = "step_01JF8Z7A1B2C3D4E5F6G7H8J9K";
const sha = (text) => `sha256:${createHash("sha256").update(text).digest("hex")}`;

// The run's log, the same in every process: the recovering daemon reads it back from the cursor.
const events = new InMemoryEventStore();
for (const record of [
  {
    type: "run.created",
    payload: { workflowId: "ai-sdlc", workflowVersion: "3", workspace: { hostId: "local", cwd: "/w" }, vars: {} },
  },
  { type: "run.started", payload: {} },
  { type: "step.scheduled", payload: { stepRunId: STEP, nodeId: "build", nodeType: "agent", attempt: 1 } },
  { type: "step.started", payload: { stepRunId: STEP, inputArtifactIds: [] } },
])
  await events.append({ ...record, runId: RUN });

const origin = { scope: "daemon" };
const definition = HookDefinitionSchema.parse(o.hook);
const hook = { origin, sourceId: "daemon", ref: hookRef(origin, definition.id), definition };
const variables = hookCommandVariables(o.configDir, process.platform === "win32" ? "win32" : "posix");

const grant = { ref: hook.ref, trustHash: sha("t"), trustedAt: "2026-12-11T00:00:00.000Z", by: "owner" };
const trust =
  o.trust === "store"
    ? openHookTrustStore(o.storeDir)
    : {
        check: async (h) => ({
          trusted: true,
          ref: h.ref,
          trustHash: grant.trustHash,
          ...(o.pinned
            ? { program: o.pinned.path, programDigest: o.pinned.digest, interpreter: process.execPath }
            : {}),
        }),
        currentSync: (ref) => (ref === hook.ref ? grant : undefined),
      };

const outbox = new EffectOutbox(
  new JsonlDurableInbox(join(o.storeDir, HOOK_EFFECT_OUTBOX_DIR), HookHttpEffectRecordSchema),
);
const problems = [];
const ran = [];
const dispatcher = new HookDispatcher({
  journal: openHookJournal(o.storeDir),
  trust,
  scope: async (event) => ({
    hooks: [hook],
    variables,
    allowedUrls: o.allowedUrls,
    ...(event.runId
      ? {
          run: {
            run: { id: event.runId, rootRunId: event.runId, workflowId: "ai-sdlc", workflowVersion: "3" },
            secrets: { redactSecrets: (value) => value },
          },
        }
      : {}),
  }),
  writableRoots: async () => [{ source: "workspace.root", path: o.workspace }],
  replay: (log) => replayLifecycle({ events }, log),
  daemon: { instanceId: "inst_1", workspaceId: "ws_1", orreryVersion: "0.10.0", protocol: "2.131" },
  workspaceRoot: o.workspace,
  bootId: `boot-${process.pid}`,
  slots: hookProcessSlots(2),
  secrets: {
    catalog: { sign: { host: "local", provider: "env", name: "HOOK_SIGNING" } },
    hostId: "local",
    authorize: async () => undefined,
  },
  http: { effects: new HookHttpEffects(outbox, () => new Date().toISOString()) },
  backoffMs: () => o.backoffMs,
  problem: (p) => problems.push(p.code),
  ran: (r) => ran.push({ deliveryId: r.delivery.deliveryId, state: r.delivery.state, handler: r.handler }),
});

if (o.mode === "deliver") {
  const deliveries = await replayLifecycle({ events }, { source: "run", key: RUN });
  void dispatcher.accept(deliveries.find((d) => d.event.name === "run.started"));
  process.stdout.write("accepted\n");
  // Wait to be killed.
  setInterval(() => undefined, 1 << 30);
} else {
  await dispatcher.recover();
  await dispatcher.settled();
  // `settled` does not wait out a backoff: wait until every delivery is final (at most 30 s).
  const journal = openHookJournal(o.storeDir);
  const open = async () =>
    (await Promise.all((await journal.list()).map((id) => journal.deliveries(id))))
      .flat()
      .some((d) => d.state === "pending" || d.state === "running");
  for (let waited = 0; (await open()) && waited < 30_000; waited += 50) {
    await new Promise((resolve) => setTimeout(resolve, 50));
    await dispatcher.settled();
  }
  await dispatcher.close();
  process.stdout.write(`${JSON.stringify({ problems, ran })}\n`);
}
