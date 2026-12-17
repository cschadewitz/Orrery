// The lifecycle bus (#1932, experimental flag `hooks`; docs/hooks.md): every observe event in the
// catalogue is mapped from a recorded record to exactly one expected `LifecycleEvent`, and every
// event the mappers make is a valid version 1 lifecycle event.
import { createHash } from "node:crypto";
import { describe, expect, it } from "vitest";
import {
  HOOK_LIMITS,
  HOOK_OBSERVE_EVENTS,
  LifecycleEventSchema,
  type LifecycleEvent,
  type OrreryEvent,
} from "@orrery/core";
import {
  checkLifecycleEvent,
  mapDaemonRecord,
  mapMemoryEvent,
  mapPlanEvent,
  mapRunEvent,
  MemoryLifecycleFold,
  RunLifecycleFold,
} from "@orrery/engine";
import {
  artifact,
  at,
  created,
  fullRunLog,
  memoryEntry,
  memoryRecord,
  planRecord,
  RUN,
  runLog,
  scheduled,
  SESSION,
  STEP,
} from "./lifecycle-fixtures.js";

const covered = new Set<string>();

/** What the last of `records` yields, after folding the ones before it. Checks every event it yields. */
function lastYields(records: readonly OrreryEvent[]): LifecycleEvent[] {
  const fold = new RunLifecycleFold(records[0]!.runId);
  let out: LifecycleEvent[] = [];
  for (const record of records) out = mapRunEvent(fold, record);
  return checked(out);
}

function checked(events: LifecycleEvent[]): LifecycleEvent[] {
  for (const event of events) {
    expect(LifecycleEventSchema.parse(event)).toEqual(event);
    expect(checkLifecycleEvent(event)).toEqual(event);
    covered.add(event.name);
  }
  return events;
}

const event = (name: string, second: number, ids: { runId?: string; stepRunId?: string }, payload: object) => ({
  version: 1,
  name,
  at: at(second),
  ...ids,
  payload,
});
const run = { runId: RUN };
const step = { runId: RUN, stepRunId: STEP };

describe("run log records", () => {
  it("run.started, run.paused, run.resumed", () => {
    expect(lastYields(runLog([created, { type: "run.started", payload: {} }]))).toEqual([
      event("run.started", 1, run, {}),
    ]);
    expect(lastYields(runLog([created, { type: "run.paused", payload: { reason: "paused by the owner" } }]))).toEqual([
      event("run.paused", 1, run, { reason: { text: "paused by the owner", length: 19 } }),
    ]);
    expect(lastYields(runLog([created, { type: "run.paused", payload: {} }]))).toEqual([
      event("run.paused", 1, run, {}),
    ]);
    expect(lastYields(runLog([created, { type: "run.resumed", payload: {} }]))).toEqual([
      event("run.resumed", 1, run, {}),
    ]);
  });

  it("run.finished from each terminal record, timed from run.created", () => {
    const finished = (body: { type: string; payload: Record<string, unknown> }) =>
      lastYields(runLog([created, { ...body, second: 482 }]));
    expect(finished({ type: "run.completed", payload: { outcome: "success" } })).toEqual([
      event("run.finished", 482, run, { status: "completed", outcome: "success", durationMs: 482_000 }),
    ]);
    expect(finished({ type: "run.failed", payload: { error: { code: "AGENT_TRANSPORT", message: "x" } } })).toEqual([
      event("run.finished", 482, run, {
        status: "failed",
        outcome: "failure",
        errorCode: "AGENT_TRANSPORT",
        durationMs: 482_000,
      }),
    ]);
    expect(finished({ type: "run.cancelled", payload: { reason: "stop" } })).toEqual([
      event("run.finished", 482, run, { status: "cancelled", outcome: "cancelled", durationMs: 482_000 }),
    ]);
    // A code longer than a payload's code is left out, not cut.
    expect(
      finished({ type: "run.failed", payload: { error: { code: "X".repeat(65), message: "x" } } })[0]?.payload,
    ).not.toHaveProperty("errorCode");
  });

  it("node.transition from step.scheduled and the edge it came along, first attempts only", () => {
    const edge = { from: "build", label: "built" };
    expect(lastYields(runLog([created, scheduled("review", { viaEdge: edge })]))).toEqual([
      event("node.transition", 1, run, { from: "build", to: "review", label: "built" }),
    ]);
    expect(lastYields(runLog([created, scheduled("review", { viaEdge: { from: "build" } })]))).toEqual([
      event("node.transition", 1, run, { from: "build", to: "review" }),
    ]);
    // The start node comes along no edge; a retry repeats the edge but traverses nothing.
    expect(lastYields(runLog([created, scheduled("build")]))).toEqual([]);
    expect(lastYields(runLog([created, scheduled("review", { attempt: 2, viaEdge: edge })]))).toEqual([]);
  });

  it("step.started and step.waiting", () => {
    expect(
      lastYields(
        runLog([created, { type: "step.started", payload: { stepRunId: STEP, inputArtifactIds: ["art_1"] } }]),
      ),
    ).toEqual([event("step.started", 1, step, { inputArtifactIds: ["art_1"] })]);
    expect(
      lastYields(
        runLog([
          created,
          { type: "step.waiting", payload: { stepRunId: STEP, on: "human", detail: "Waiting for a decision" } },
        ]),
      ),
    ).toEqual([
      event("step.waiting", 1, step, { on: "human", detail: { text: "Waiting for a decision", length: 22 } }),
    ]);
  });

  it("step.finished from each end of a step", () => {
    const ended = (type: string, payload: Record<string, unknown>) =>
      lastYields(runLog([created, { type, payload: { stepRunId: STEP, ...payload } }]));
    expect(ended("step.completed", { result: { artifactIds: [], data: {} } })).toEqual([
      event("step.finished", 1, step, { status: "completed" }),
    ]);
    expect(ended("step.failed", { error: { code: "STEP_TIMEOUT", message: "late" }, willRetry: true })).toEqual([
      event("step.finished", 1, step, { status: "failed", errorCode: "STEP_TIMEOUT", retryable: true }),
    ]);
    expect(ended("step.cancelled", {})).toEqual([event("step.finished", 1, step, { status: "cancelled" })]);
    expect(ended("step.skipped", { reason: "not needed" })).toEqual([
      event("step.finished", 1, step, { status: "skipped" }),
    ]);
  });

  it("agent.session.opened and agent.session.closed", () => {
    const opened = {
      type: "agent.session.opened",
      payload: { stepRunId: STEP, sessionId: SESSION, agentId: "claude", hostId: "local", cwd: "/w", model: "sonnet" },
    };
    expect(lastYields(runLog([created, opened]))).toEqual([
      event("agent.session.opened", 1, step, { sessionId: SESSION, model: "sonnet" }),
    ]);
    expect(
      lastYields(
        runLog([
          created,
          {
            type: "agent.session.closed",
            payload: { stepRunId: STEP, sessionId: SESSION, error: { code: "AGENT_TRANSPORT", message: "exit 1" } },
          },
        ]),
      ),
    ).toEqual([event("agent.session.closed", 1, step, { sessionId: SESSION, errorCode: "AGENT_TRANSPORT" })]);
  });

  describe("tool.post", () => {
    const update = (second: number, fields: Record<string, unknown>, sessionId = SESSION) => ({
      type: "agent.update",
      second,
      payload: { stepRunId: STEP, sessionId, update: { toolCallId: "toolu_01", ...fields } },
    });
    const call = update(10, { kind: "tool_call", title: "Run the tests", toolKind: "execute", status: "pending" });

    it("once the call completes or fails, with its title, kind, duration and whole output", () => {
      const done = update(12, { kind: "tool_call_update", status: "completed", result: { text: '"ok"', length: 4 } });
      const digest = `sha256:${createHash("sha256").update('"ok"').digest("hex")}`;
      expect(lastYields(runLog([created, call, done]))).toEqual([
        event("tool.post", 12, step, {
          toolCallId: "toolu_01",
          kind: "execute",
          title: { text: "Run the tests", length: 13 },
          status: "completed",
          durationMs: 2000,
          output: { length: 4, digest },
        }),
      ]);
      const failed = update(11, { kind: "tool_call_update", status: "failed" });
      expect(lastYields(runLog([created, call, failed]))).toEqual([
        event("tool.post", 11, step, {
          toolCallId: "toolu_01",
          kind: "execute",
          title: { text: "Run the tests", length: 13 },
          status: "failed",
          durationMs: 1000,
        }),
      ]);
    });

    it("leaves out what the log does not hold: a cut output, the duration of a one-update call", () => {
      const cut = update(12, {
        kind: "tool_call_update",
        status: "completed",
        result: { text: "a".repeat(10), length: 48_000 },
      });
      expect(lastYields(runLog([created, call, cut]))[0]?.payload).not.toHaveProperty("output");
      const once = update(10, { kind: "tool_call", title: "Read a file", status: "completed" });
      expect(lastYields(runLog([created, once]))).toEqual([
        event("tool.post", 10, step, {
          toolCallId: "toolu_01",
          title: { text: "Read a file", length: 11 },
          status: "completed",
        }),
      ]);
    });

    it("reports a call once, keyed by session, and nothing for updates that are not tool calls", () => {
      const done = update(12, { kind: "tool_call_update", status: "completed" });
      expect(
        lastYields(runLog([created, call, done, update(13, { kind: "tool_call_update", status: "completed" })])),
      ).toEqual([]);
      // The same tool call id in another session is another call.
      expect(
        lastYields(runLog([created, call, done, update(13, { kind: "tool_call", status: "completed" }, "sess_2")])),
      ).toHaveLength(1);
      expect(lastYields(runLog([created, update(10, { kind: "agent_message_chunk", status: "completed" })]))).toEqual(
        [],
      );
      expect(
        lastYields(runLog([created, call, update(11, { kind: "tool_call_update", status: "in_progress" })])),
      ).toEqual([]);
    });

    it("cuts a long title to the run log's bound and keeps its length", () => {
      const long = update(10, { kind: "tool_call", title: "t".repeat(5000), status: "completed" });
      expect(lastYields(runLog([created, long]))[0]?.payload).toMatchObject({
        title: { text: "t".repeat(HOOK_LIMITS.textChars), length: 5000 },
      });
    });
  });

  it("permission.decided from agent.permission", () => {
    const permission = (rule?: Record<string, unknown>) =>
      lastYields(
        runLog([
          created,
          {
            type: "agent.permission",
            payload: {
              stepRunId: STEP,
              sessionId: SESSION,
              toolCallId: "toolu_01",
              title: "t",
              decision: "deny",
              ...(rule ? { rule } : {}),
            },
          },
        ]),
      );
    expect(permission({ basis: "rule", layer: "config", index: 2 })).toEqual([
      event("permission.decided", 1, step, {
        toolCallId: "toolu_01",
        decision: "deny",
        basis: "rule",
        rule: { layer: "config", index: 2 },
      }),
    ]);
    expect(permission({ basis: "protected" })).toEqual([
      event("permission.decided", 1, step, { toolCallId: "toolu_01", decision: "deny", basis: "protected" }),
    ]);
    expect(permission()).toEqual([event("permission.decided", 1, step, { toolCallId: "toolu_01", decision: "deny" })]);
  });

  it("input.opened and input.answered, answered once per request", () => {
    const requested = {
      type: "human.requested",
      payload: {
        stepRunId: STEP,
        requestId: "hi_1",
        kind: "permission",
        question: "Allow Edit src/config.ts?",
        options: [{ id: "allow-once", label: "Allow once", consequence: "edits it" }, "reject"],
      },
    };
    expect(lastYields(runLog([created, requested]))).toEqual([
      event("input.opened", 1, step, {
        requestId: "hi_1",
        kind: "permission",
        question: { text: "Allow Edit src/config.ts?", length: 25 },
        options: [
          { id: "allow-once", label: "Allow once" },
          { id: "reject", label: "reject" },
        ],
      }),
    ]);
    const answered = {
      type: "human.answered",
      payload: { stepRunId: STEP, requestId: "hi_1", answer: "reject", actor: { principalId: "owner" } },
    };
    const expected = event("input.answered", 2, step, {
      requestId: "hi_1",
      kind: "permission",
      answer: "reject",
      answeredByPrincipalId: "owner",
    });
    expect(lastYields(runLog([created, requested, answered]))).toEqual([expected]);
    // A live gate's answer is recorded on its continuation instead; the same answer is reported once.
    const continuation = {
      type: "continuation.recorded",
      payload: {
        continuationId: "c1",
        state: "accepted",
        decision: { requestId: "hi_1", stepRunId: STEP, answer: "reject", actor: { principalId: "owner" } },
      },
    };
    expect(lastYields(runLog([created, requested, continuation]))).toEqual([{ ...expected, at: at(2) }]);
    expect(lastYields(runLog([created, requested, continuation, answered]))).toEqual([]);
    // An answer to a request the log never opened has no kind, so it yields nothing.
    expect(lastYields(runLog([created, answered]))).toEqual([]);
  });

  it("artifact.recorded", () => {
    expect(
      lastYields(runLog([created, { type: "artifact.recorded", payload: { stepRunId: STEP, artifact } }])),
    ).toEqual([
      event("artifact.recorded", 1, step, {
        artifactId: artifact.id,
        kind: "review",
        name: "review",
        size: 4120,
        digest: `sha256:${artifact.contentHash}`,
      }),
    ]);
  });

  it("refuses a record of another run or out of sequence", () => {
    const [first, second] = runLog([created, { type: "run.started", payload: {} }]);
    expect(() => mapRunEvent(new RunLifecycleFold("run_other"), first!)).toThrow(/folded into run/);
    expect(() => mapRunEvent(new RunLifecycleFold(RUN), second!)).toThrow(/folded after/);
  });

  it("maps a whole run to valid events only", () => {
    const fold = new RunLifecycleFold(RUN);
    const names = fullRunLog().flatMap((record) => checked(mapRunEvent(fold, record)).map((e) => e.name));
    expect(names).toEqual([
      "run.started",
      "step.started",
      "agent.session.opened",
      "permission.decided",
      "tool.post",
      "input.opened",
      "step.waiting",
      "input.answered",
      "artifact.recorded",
      "agent.session.closed",
      "step.finished",
      "node.transition",
      "step.started",
      "step.finished",
      "run.finished",
    ]);
  });
});

describe("plan journal records", () => {
  it("plan.changed: the record's type and the plan items it names", () => {
    const item = {
      id: "wi_1",
      requestId: "req_1",
      slug: "auth-api",
      title: "Auth API",
      createdAt: at(0),
      updatedAt: at(0),
    };
    expect(checked(mapPlanEvent(planRecord(3, "work-item.added", { workItem: item })))).toEqual([
      event("plan.changed", 3, {}, { planId: "plan_1", change: "work-item.added", itemIds: ["wi_1"] }),
    ]);
    expect(
      checked(mapPlanEvent(planRecord(4, "dependency.bound", { dependencyId: "dep_1", workItemId: "wi_2" }))),
    ).toEqual([
      event("plan.changed", 4, {}, { planId: "plan_1", change: "dependency.bound", itemIds: ["dep_1", "wi_2"] }),
    ]);
    expect(checked(mapPlanEvent(planRecord(5, "plan.updated", { changes: { name: "x" } })))).toEqual([
      event("plan.changed", 5, {}, { planId: "plan_1", change: "plan.updated", itemIds: [] }),
    ]);
  });
});

describe("memory journal records", () => {
  it("memory.changed: each entry a record names, with its owner and place kinds", () => {
    const fold = new MemoryLifecycleFold("ws");
    const map = (record: ReturnType<typeof memoryRecord>) => checked(mapMemoryEvent(fold, record));
    const changed = (second: number, noteId: string, change: string) =>
      event("memory.changed", second, {}, { noteId, change, owner: "shared", place: "project" });
    expect(map(memoryRecord(0, "memory.added", { entry: memoryEntry("mem_1", "proposed") }))).toEqual([
      changed(0, "mem_1", "proposed"),
    ]);
    expect(map(memoryRecord(1, "memory.activated", { entryId: "mem_1" }))).toEqual([changed(1, "mem_1", "activated")]);
    expect(
      map(
        memoryRecord(2, "memory.added", {
          entry: memoryEntry("mem_2", "active", {
            owner: { kind: "user", principal: "owner" },
            place: { kind: "everywhere" },
          }),
        }),
      ),
    ).toEqual([
      event("memory.changed", 2, {}, { noteId: "mem_2", change: "added", owner: "user", place: "everywhere" }),
    ]);
    expect(
      map(
        memoryRecord(3, "memory.consolidated", {
          key: "k1",
          entries: [memoryEntry("mem_3", "proposed")],
          confirmed: ["mem_1"],
        }),
      ),
    ).toEqual([changed(3, "mem_3", "proposed"), changed(3, "mem_1", "confirmed")]);
    expect(map(memoryRecord(4, "memory.marked-stale", { entryId: "mem_1", reason: "moved" }))).toEqual([
      changed(4, "mem_1", "marked-stale"),
    ]);
    expect(map(memoryRecord(5, "memory.forgotten", { entryId: "mem_3" }))).toEqual([changed(5, "mem_3", "forgotten")]);
  });

  it("yields nothing for a purge's rewrite, nor for an entry whose place a purge removed", () => {
    const fold = new MemoryLifecycleFold("ws");
    const entry = memoryEntry("mem_1", "active");
    const { text: _text, kind: _kind, place: _place, sources: _sources, ...redacted } = entry;
    expect(
      mapMemoryEvent(
        fold,
        memoryRecord(0, "memory.redacted", { was: "memory.added", entry: redacted, purgedAt: at(9) }),
      ),
    ).toEqual([]);
    expect(mapMemoryEvent(fold, memoryRecord(1, "memory.forgotten", { entryId: "mem_1" }))).toEqual([]);
  });
});

describe("daemon records", () => {
  it("daemon.started, daemon.stopping, config.applied and remote.changed", () => {
    expect(checked(mapDaemonRecord({ type: "daemon.started", at: at(0) }))).toEqual([
      event("daemon.started", 0, {}, {}),
    ]);
    expect(checked(mapDaemonRecord({ type: "daemon.stopping", at: at(1) }))).toEqual([
      event("daemon.stopping", 1, {}, {}),
    ]);
    expect(
      checked(mapDaemonRecord({ type: "config.applied", at: at(2), generationId: "gen_7", revision: "b796" })),
    ).toEqual([event("config.applied", 2, {}, { generationId: "gen_7", revision: "b796" })]);
    expect(
      checked(
        mapDaemonRecord({
          type: "remote.changed",
          at: at(3),
          remoteId: "build-box",
          state: "unreachable",
          reasonCode: "REMOTE_UNREACHABLE",
        }),
      ),
    ).toEqual([
      event("remote.changed", 3, {}, { remoteId: "build-box", state: "unreachable", reasonCode: "REMOTE_UNREACHABLE" }),
    ]);
    expect(
      checked(
        mapDaemonRecord({
          type: "remote.changed",
          at: at(4),
          remoteId: "build-box",
          state: "refused",
          runId: RUN,
          stepRunId: STEP,
        }),
      ),
    ).toEqual([event("remote.changed", 4, step, { remoteId: "build-box", state: "refused" })]);
  });
});

// Last in the file, so it runs after every mapping test above.
describe("the catalogue", () => {
  it("has a mapping test from a recorded record for every observe event", () => {
    expect([...covered].sort()).toEqual([...HOOK_OBSERVE_EVENTS].sort());
  });
});
