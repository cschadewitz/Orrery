/**
 * #1938 (protocol 2.131): the run log's side of hooks. The dispatcher tells its `ran` listener of
 * each delivery it ends, once; `hookRanEvent` turns a run's into a `hook.ran` payload holding ids
 * and fixed codes only; daemon-level deliveries stay in the journal; and `hook.ran` itself is not a
 * lifecycle event, so a hook never runs for a hook. The bus carries an `agent.permission` rule's
 * `hooks` into `permission.decided`.
 */
import { mkdtemp, realpath, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { hookProcessSlots, type HookCommandResult } from "@orrery/agents";
import {
  hookCommandVariables,
  HookDefinitionSchema,
  HookRanPayloadSchema,
  hookRef,
  type DeclaredHook,
  type OrreryEvent,
} from "@orrery/core";
import { InMemoryEventStore, InMemoryHookJournal, type HookDelivery } from "@orrery/store";
import {
  HookDispatcher,
  hookRanEvent,
  mapRunEvent,
  replayLifecycle,
  RunLifecycleFold,
  type HookRan,
} from "../src/index.js";
import { created, RUN, runLog, SESSION, STEP } from "./lifecycle-fixtures.js";

const CANARY = "canary-1938-not-for-the-log";
let base: string;
beforeEach(async () => {
  vi.stubEnv("ORRERY_EXPERIMENTAL", "hooks");
  base = await realpath(await mkdtemp(join(tmpdir(), "orrery-hook-ran-")));
  await writeFile(join(base, "pinned"), "#!/bin/sh\n");
});
afterEach(async () => {
  vi.unstubAllEnvs();
  await rm(base, { recursive: true, force: true });
});

function hook(id: string, definition: Record<string, unknown>): DeclaredHook {
  const parsed = HookDefinitionSchema.parse({
    id,
    command: { program: "${ORRERY_HOOKS_DIR}/notify.sh" },
    ...definition,
  });
  return { origin: { scope: "daemon" }, sourceId: "daemon", ref: hookRef({ scope: "daemon" }, id), definition: parsed };
}

const result: HookCommandResult = {
  outcome: "ok",
  decision: "continue",
  exitCode: 0,
  signal: null,
  completion: "observed",
  stderr: `stderr ${CANARY}`,
  scratchRemoved: true,
  durationMs: 7,
};

async function dispatch(hooks: DeclaredHook[]) {
  const events = new InMemoryEventStore();
  for (const { id: _id, seq: _seq, at: _at, ...record } of runLog([created, { type: "run.started", payload: {} }]))
    await events.append(record);
  const journal = new InMemoryHookJournal();
  const told: HookRan[] = [];
  const dispatcher = new HookDispatcher({
    journal,
    trust: {
      check: async (h) => ({
        trusted: true,
        ref: h.ref,
        trustHash: "sha256:t",
        program: join(base, "pinned"),
        programDigest: "sha256:p",
      }),
    },
    scope: async () => ({
      hooks,
      variables: hookCommandVariables(base, "posix"),
      run: {
        run: { id: RUN, rootRunId: RUN, workflowId: "ai-sdlc", workflowVersion: "3" },
        secrets: { redactSecrets: <T>(value: T): T => value },
      },
    }),
    writableRoots: async () => [],
    replay: (log) => replayLifecycle({ events }, log),
    daemon: { instanceId: "inst_1", workspaceId: "ws_1", orreryVersion: "0.10.0", protocol: "2.131" },
    workspaceRoot: base,
    bootId: "boot-1",
    slots: hookProcessSlots(2),
    runner: async () => result,
    ran: (ran) => told.push(ran),
  });
  const deliver = async () => {
    for (const delivery of await replayLifecycle({ events }, { source: "run", key: RUN }))
      await dispatcher.accept(delivery);
    await dispatcher.settled();
  };
  await deliver();
  return { told, journal, dispatcher, deliver };
}

describe("the dispatcher's ran seam and hook.ran (#1938)", () => {
  it("tells each ended delivery once, with its handler, and builds a payload of ids and codes only", async () => {
    const { told, dispatcher, deliver } = await dispatch([
      hook("notify", { event: "run.started" }),
      hook("webhook", { event: "run.started", command: undefined, http: { url: "https://h.example.test/x" } }),
    ]);
    expect(told.map((ran) => [ran.delivery.hook.ref, ran.handler, ran.delivery.state, ran.delivery.reason])).toEqual([
      ["daemon/webhook", "http", "skipped", "handler-unavailable"],
      ["daemon/notify", "command", "failed", "completion-unverified"],
    ]);
    const built = told.map((ran) => hookRanEvent(ran)!);
    expect(built.map((event) => event.runId)).toEqual([RUN, RUN]);
    expect(built[1]!.payload).toEqual({
      hookRef: "daemon/notify",
      hookId: "notify",
      event: "run.started",
      deliveryId: told[1]!.delivery.deliveryId,
      handler: "command",
      outcome: "failed",
      reasonCode: "completion-unverified",
      attempts: 1,
      completion: "observed",
      exitCode: 0,
      durationMs: 7,
    });
    expect(built[0]!.payload).toMatchObject({ outcome: "skipped", attempts: 0, handler: "http" });
    for (const event of built) expect(HookRanPayloadSchema.parse(event.payload)).toEqual(event.payload);
    expect(JSON.stringify(built)).not.toContain(CANARY);

    // Seeing the events again finds them final in the journal: nothing is told twice.
    await deliver();
    expect(told).toHaveLength(2);
    await dispatcher.close();
  });

  it("maps outcomes, and keeps daemon and unfinished deliveries out of a run log", () => {
    const delivery: HookDelivery = {
      journalId: "run-x",
      deliveryId: "hd_01JFZ0000000000000000000AB",
      hook: { ref: "daemon/notify", id: "notify" },
      event: "run.finished",
      cursor: { source: "run", key: RUN, seq: 4, index: 0 },
      runId: RUN,
      state: "failed",
      attempts: 5,
      reason: "timeout",
      openedAt: "t0",
      updatedAt: "t1",
      redeliveries: 0,
    };
    expect(hookRanEvent({ delivery })!.payload).toMatchObject({ outcome: "timeout", redelivery: true, attempts: 5 });
    expect(
      hookRanEvent({ delivery: { ...delivery, state: "succeeded", reason: undefined, attempts: 1 } })!.payload,
    ).toMatchObject({ outcome: "ok" });
    expect(hookRanEvent({ delivery: { ...delivery, state: "running" } })).toBeUndefined();
    const { runId: _runId, ...daemonLevel } = delivery;
    expect(
      hookRanEvent({ delivery: { ...daemonLevel, cursor: { source: "daemon", key: "boot-1", seq: 0, index: 0 } } }),
    ).toBeUndefined();
  });
});

describe("the bus and the run log's hook records (#1938)", () => {
  const fold = (events: OrreryEvent[]) => {
    const f = new RunLifecycleFold(RUN);
    return events.flatMap((event) => mapRunEvent(f, event));
  };

  it("carries the hooks that made a permission stricter into permission.decided, ids and decisions only", () => {
    const mapped = fold(
      runLog([
        created,
        {
          type: "agent.permission",
          payload: {
            stepRunId: STEP,
            sessionId: SESSION,
            toolCallId: "call-1",
            title: "Run tests",
            decision: "ask",
            rule: {
              basis: "rule",
              layer: "config",
              index: 0,
              hooks: [{ hookRef: "daemon/guard", hookId: "guard", decision: "ask" }],
            },
          },
        },
      ]),
    );
    const decided = mapped.find((event) => event.name === "permission.decided")!;
    expect(decided.payload).toMatchObject({ decision: "ask", hooks: [{ hookId: "guard", decision: "ask" }] });
  });

  it("maps hook.ran to no lifecycle event, so no hook runs for a hook", () => {
    const mapped = fold(
      runLog([
        created,
        {
          type: "hook.ran",
          payload: {
            hookRef: "daemon/notify",
            hookId: "notify",
            event: "run.created",
            deliveryId: "hd_01JFZ0000000000000000000AB",
            outcome: "ok",
            attempts: 1,
          },
        },
      ]),
    );
    expect(mapped).toHaveLength(fold(runLog([created])).length);
  });
});
