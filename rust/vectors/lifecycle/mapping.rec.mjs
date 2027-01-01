// The lifecycle bus's mappers (packages/engine/src/lifecycle), as orrery_hooks::lifecycle ports them:
// every record of packages/engine/test/lifecycle-mapping-1932.test.ts and more, with what each yields.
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
} from "../../../packages/engine/test/lifecycle-fixtures.ts";

/** What a record yields, and which of it the bus would publish: an event its own schema refuses goes nowhere. */
const shown = (events) => events.map((event) => ({ event, published: checkLifecycleEvent(event) !== undefined }));

const OTHER = "sess_2";
const long = (n, c = "t") => c.repeat(n);
const step = (type, payload = {}) => ({ type, payload: { stepRunId: STEP, ...payload } });
const update = (second, fields, sessionId = SESSION) => ({
  ...step("agent.update", { sessionId, update: { toolCallId: "toolu_01", ...fields } }),
  second,
});
const call = update(10, { kind: "tool_call", title: "Run the tests", toolKind: "execute", status: "pending" });
const ended = (second, status, fields = {}, sessionId = SESSION) =>
  update(second, { kind: "tool_call_update", status, ...fields }, sessionId);
const permission = (rule, fields = {}) =>
  step("agent.permission", {
    sessionId: SESSION,
    toolCallId: "toolu_01",
    title: "t",
    decision: "deny",
    ...(rule ? { rule } : {}),
    ...fields,
  });
const requested = (requestId, kind) =>
  step("human.requested", {
    requestId,
    kind,
    question: "Allow Edit src/config.ts?",
    options: [{ id: "allow-once", label: "Allow once", consequence: "edits it", destructive: true }, "reject"],
  });
const answered = (requestId, actor = { principalId: "owner" }) =>
  step("human.answered", { requestId, answer: "reject", ...(actor ? { actor } : {}) });
const decision = { requestId: "hi_1", stepRunId: STEP, answer: "allow-once", actor: { principalId: "owner" } };
const continuation = (withDecision) => ({
  type: "continuation.recorded",
  payload: { continuationId: "c1", state: "accepted", ...(withDecision ? { decision } : {}) },
});
const revision = (withDecision) => ({
  type: "revision.recorded",
  payload: { destinationId: "d1", ...(withDecision ? { decision } : {}) },
});
const error = (code) => ({ error: { code, message: "x" } });

const runBodies = [
  [{ type: "run.started", payload: {} }],
  [{ type: "run.paused", payload: { reason: "paused by the owner" } }],
  [{ type: "run.paused", payload: {} }],
  [{ type: "run.paused", payload: { reason: long(2_000, "é") } }],
  [{ type: "run.paused", payload: { reason: long(2_001, "é") } }],
  // The cut is by UTF-16 unit: a pair is not split into half a character that JSON cannot carry.
  [{ type: "run.paused", payload: { reason: `${long(1_998)}😀😀` } }],
  [{ type: "run.resumed", payload: {} }],
  ...["success", "failure", "cancelled"].map((outcome) => [
    { type: "run.completed", payload: { outcome }, second: 482 },
  ]),
  ...["AGENT_TRANSPORT", "X".repeat(64), "X".repeat(65), "", "é".repeat(64)].map((code) => [
    { type: "run.failed", payload: error(code), second: 482 },
  ]),
  [{ type: "run.cancelled", payload: { reason: "stop" }, second: 482 }],
  [{ type: "run.cancelled", payload: {}, second: -5 }],
  [{ type: "run.cancelled", payload: {}, second: 0 }],
  [scheduled("review", { viaEdge: { from: "build", label: "built" } })],
  [scheduled("review", { viaEdge: { from: "build" } })],
  [scheduled("build")],
  [scheduled("review", { attempt: 2, viaEdge: { from: "build", label: "built" } })],
  [step("step.started", { inputArtifactIds: ["art_1", "art_2"] })],
  [step("step.waiting", { on: "human", detail: "Waiting for a decision" })],
  [step("step.waiting", { on: "human" })],
  [step("step.completed", { result: { artifactIds: [], data: {} } })],
  [step("step.failed", { ...error("STEP_TIMEOUT"), willRetry: true })],
  [step("step.failed", { ...error("X".repeat(65)), willRetry: false })],
  [step("step.cancelled")],
  [step("step.skipped", { reason: "not needed" })],
  [
    step("agent.session.opened", {
      sessionId: SESSION,
      agentId: "claude",
      hostId: "local",
      cwd: "/w",
      model: "sonnet",
    }),
  ],
  [step("agent.session.opened", { sessionId: SESSION, agentId: "claude", hostId: "local", cwd: "/w" })],
  [step("agent.session.closed", { sessionId: SESSION, ...error("AGENT_TRANSPORT") })],
  [step("agent.session.closed", { sessionId: SESSION, ...error("X".repeat(65)) })],
  [step("agent.session.closed", { sessionId: SESSION })],
  // Tool calls.
  [call, ended(12, "completed", { result: { text: '"ok"', length: 4 } })],
  [call, ended(11, "failed")],
  [call, ended(12, "completed", { result: { text: long(10, "a"), length: 48_000 } })],
  [call, ended(12, "completed", { result: { text: "é😀", length: 3 } })],
  [update(10, { kind: "tool_call", title: "Read a file", status: "completed" })],
  [update(10, { kind: "tool_call", status: "failed" })],
  [call, ended(12, "completed"), ended(13, "completed"), ended(14, "failed")],
  [call, ended(12, "completed"), update(13, { kind: "tool_call", status: "completed" }, OTHER)],
  [update(10, { kind: "agent_message_chunk", status: "completed" })],
  [update(10, { kind: "tool_call", status: "completed", toolCallId: undefined })],
  [call, ended(11, "in_progress")],
  [call, ended(9, "completed")],
  [
    call,
    ended(11, "in_progress", { title: "Run them all", toolKind: "read", result: { text: "a", length: 1 } }),
    ended(12, "completed", { result: { text: "b", length: 1 } }),
  ],
  [update(10, { kind: "tool_call", title: long(5_000), status: "completed" })],
  // Permissions.
  [permission({ basis: "rule", layer: "config", index: 2 })],
  [permission({ basis: "rule", layer: "sidecar", index: 0 })],
  [permission({ basis: "default", layer: "default" })],
  [permission({ basis: "rule", index: 2 })],
  [permission({ basis: "protected" })],
  [permission()],
  [permission(undefined, { toolCallId: undefined, decision: "allow-once" })],
  [
    permission({
      basis: "judged",
      hooks: [
        { hookRef: "daemon/no-prod", hookId: "no-prod", decision: "deny" },
        { hookRef: "workflow/a/ask", hookId: "ask", decision: "ask" },
      ],
    }),
  ],
  // Requests and answers.
  ...["decision", "permission", "question"].map((kind) => [requested("hi_1", kind), answered("hi_1")]),
  [requested("hi_1", "permission"), answered("hi_1", null)],
  [requested("hi_1", "permission"), continuation(true), answered("hi_1")],
  [requested("hi_1", "permission"), continuation(false), answered("hi_1")],
  [requested("hi_1", "permission"), revision(true), revision(true)],
  [requested("hi_1", "permission"), revision(false)],
  [requested("hi_1", "permission"), requested("hi_1", "question"), answered("hi_1"), answered("hi_2")],
  [answered("hi_1"), requested("hi_1", "permission"), answered("hi_1")],
  [step("artifact.recorded", { artifact })],
  // Records that yield nothing.
  [{ type: "vars.set", payload: { vars: { a: 1 } } }],
];

const [first, second] = runLog([created, { type: "run.started", payload: {} }]);
const entry = memoryEntry("mem_1", "active");
const { text: _text, kind: _kind, place: _place, sources: _sources, ...redacted } = entry;
const added = (seq, id, status, overrides) =>
  memoryRecord(seq, "memory.added", { entry: memoryEntry(id, status, overrides) });
const purged = { purgedAt: at(9) };

const planItem = {
  id: "wi_1",
  requestId: "req_1",
  slug: "auth-api",
  title: "Auth API",
  createdAt: at(0),
  updatedAt: at(0),
};

export default {
  run: {
    run: ({ runId, records }) => {
      const fold = new RunLifecycleFold(runId);
      return records.map((record) => shown(mapRunEvent(fold, record)));
    },
    cases: [
      ...runBodies.map((bodies) => ({ input: { runId: RUN, records: runLog([created, ...bodies]) } })),
      { name: "a whole run", input: { runId: RUN, records: fullRunLog() } },
      { name: "no run.created", input: { runId: RUN, records: [{ ...second, seq: 0 }] } },
      {
        name: "a run's end without its start",
        input: { runId: RUN, records: runLog([{ type: "run.completed", payload: { outcome: "success" } }]) },
      },
      { name: "a record of another run", input: { runId: "run_other", records: [first] } },
      { name: "a record out of sequence", input: { runId: RUN, records: [second] } },
      { name: "the same record twice", input: { runId: RUN, records: [first, first] } },
    ],
  },
  plan: {
    run: (record) => shown(mapPlanEvent(record)),
    cases: [
      planRecord(3, "work-item.added", { workItem: planItem }),
      planRecord(4, "work-item.updated", { workItemId: "wi_1", changes: { title: "x" } }),
      planRecord(5, "dependency.bound", { dependencyId: "dep_1", workItemId: "wi_2" }),
      planRecord(6, "dependency.resolved", { dependencyId: "dep_1", status: "satisfied" }),
      planRecord(7, "plan.updated", { changes: { name: "x" } }),
      planRecord(8, "request.linked", { requestId: "req_1" }),
      planRecord(9, "risk.updated", { riskId: "risk_1", changes: {} }),
      planRecord(10, "decision.updated", { decisionId: "dec_1", changes: {} }),
      planRecord(11, "decision.resolved", { decisionId: "dec_1", chosen: "a", decidedBy: "human" }),
      planRecord(12, "dispatch.started", { workItemId: "wi_1", runId: RUN, reasons: [] }),
      planRecord(13, "dispatch.finished", { workItemId: "wi_1", runId: RUN, status: "completed" }),
      planRecord(14, "dispatch.deferred", { workItemId: "wi_1", reason: "busy" }),
    ].map((input) => ({ name: input.type, input })),
  },
  memory: {
    run: (records) => {
      const fold = new MemoryLifecycleFold("ws");
      return records.map((record) => shown(mapMemoryEvent(fold, record)));
    },
    cases: [
      [
        added(0, "mem_1", "proposed"),
        memoryRecord(1, "memory.activated", { entryId: "mem_1" }),
        added(2, "mem_2", "active", { owner: { kind: "user", principal: "owner" }, place: { kind: "everywhere" } }),
        memoryRecord(3, "memory.consolidated", {
          key: "k1",
          entries: [memoryEntry("mem_3", "proposed"), memoryEntry("mem_4", "active")],
          confirmed: ["mem_1", "mem_unknown", "mem_2"],
        }),
        memoryRecord(4, "memory.marked-stale", { entryId: "mem_1", reason: "moved" }),
        memoryRecord(5, "memory.forgotten", { entryId: "mem_3" }),
        memoryRecord(6, "memory.confirmed", { entryId: "mem_2" }),
        memoryRecord(7, "memory.superseded", { entryId: "mem_2", by: "mem_4" }),
        memoryRecord(8, "memory.level-moved", { entryId: "mem_4", from: "L1", to: "L2", reason: "used" }),
        memoryRecord(9, "memory.held", { entryId: "mem_1", gate: "daemon/hold", failed: false }),
      ],
      [
        memoryRecord(0, "memory.redacted", { was: "memory.added", entry: redacted, ...purged }),
        memoryRecord(1, "memory.forgotten", { entryId: "mem_1" }),
      ],
      [
        added(0, "mem_1", "active"),
        memoryRecord(1, "memory.redacted", { was: "memory.added", entry: redacted, ...purged }),
        memoryRecord(2, "memory.forgotten", { entryId: "mem_1" }),
      ],
      [
        memoryRecord(0, "memory.redacted", {
          was: "memory.consolidated",
          key: "k1",
          entries: [redacted, memoryEntry("mem_2", "proposed")],
          confirmed: ["mem_1"],
          ...purged,
        }),
        memoryRecord(1, "memory.confirmed", { entryId: "mem_1" }),
        memoryRecord(2, "memory.confirmed", { entryId: "mem_2" }),
        memoryRecord(3, "memory.redacted", { was: "memory.marked-stale", entryId: "mem_2", ...purged }),
        memoryRecord(4, "memory.redacted", {
          was: "memory.level-moved",
          entryId: "mem_2",
          from: "L1",
          to: "L2",
          ...purged,
        }),
        memoryRecord(5, "memory.forgotten", { entryId: "mem_2" }),
      ],
      [memoryRecord(1, "memory.activated", { entryId: "mem_1" })],
      [memoryRecord(0, "memory.activated", { entryId: "mem_1" })],
    ].map((input) => ({ input })),
  },
  daemon: {
    run: (record) => shown(mapDaemonRecord(record)),
    cases: [
      { type: "daemon.started", at: at(0) },
      { type: "daemon.stopping", at: at(1) },
      { type: "config.applied", at: at(2), generationId: "gen_7", revision: "b796" },
      {
        type: "remote.changed",
        at: at(3),
        remoteId: "build-box",
        state: "unreachable",
        reasonCode: "REMOTE_UNREACHABLE",
      },
      { type: "remote.changed", at: at(4), remoteId: "build-box", state: "refused", runId: RUN, stepRunId: STEP },
      { type: "remote.changed", at: at(5), remoteId: "build-box", state: "reachable" },
    ].map((input) => ({ input })),
  },
};
