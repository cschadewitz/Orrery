// Recorded records for the lifecycle bus tests (#1932): one run log that touches every run event
// the bus maps, and builders for plan and memory journal records. Each record is parsed by its own
// schema, so it is shaped exactly as a store would hand it back.
import {
  MemoryEntrySchema,
  MemoryEventSchema,
  OrreryEventSchema,
  PlanEventSchema,
  type MemoryEntry,
  type MemoryEvent,
  type OrreryEvent,
  type PlanEvent,
} from "@orrery/core";

/** A time `seconds` after a fixed start, as Orrery's clock spells it. */
export const at = (seconds: number): string =>
  new Date(Date.UTC(2026, 11, 10, 21, 0, 0) + seconds * 1000).toISOString();

export const RUN = "run_01JF8Z6W3K2M4N5P6Q7R8S9T0V";
export const STEP = "step_01JF8Z7A1B2C3D4E5F6G7H8J9K";
export const SESSION = "sess_01JF8Z7Q0R1S2T3V4W5X6Y7Z8A";

type Body = { type: string; payload: Record<string, unknown> };

/** `bodies` as run `runId`'s log from seq 0, one second apart unless a body names its own second. */
export function runLog(bodies: readonly (Body & { second?: number })[], runId = RUN): OrreryEvent[] {
  return bodies.map((body, seq) =>
    OrreryEventSchema.parse({
      id: `evt_${String(seq).padStart(4, "0")}`,
      runId,
      seq,
      at: at(body.second ?? seq),
      type: body.type,
      payload: body.payload,
    }),
  );
}

export const created: Body = {
  type: "run.created",
  payload: { workflowId: "ai-sdlc", workflowVersion: "3", workspace: { hostId: "local", cwd: "/w" }, vars: {} },
};

export const scheduled = (
  nodeId: string,
  options: { attempt?: number; viaEdge?: { from: string; label?: string }; stepRunId?: string } = {},
): Body => ({
  type: "step.scheduled",
  payload: {
    stepRunId: options.stepRunId ?? STEP,
    nodeId,
    nodeType: "agent",
    attempt: options.attempt ?? 1,
    ...(options.viaEdge ? { viaEdge: options.viaEdge } : {}),
  },
});

export const artifact = {
  id: "art_01JF8Z9C2D3E4F5G6H7J8K9M0N",
  kind: "review",
  name: "review",
  contentHash: "c97ace4c8fef2cee8fa0f3c9f52aab18dbd4f42438afe362ffb8f75ce4c04b84",
  size: 4120,
  version: 1,
  producedBy: { runId: RUN, stepRunId: STEP },
  createdAt: at(0),
};

/** A run log with every kind of record the bus maps, in an order a run could write them. */
export function fullRunLog(runId = RUN): OrreryEvent[] {
  return runLog(
    [
      created,
      { type: "run.started", payload: {} },
      scheduled("build"),
      { type: "step.started", payload: { stepRunId: STEP, inputArtifactIds: [] } },
      {
        type: "agent.session.opened",
        payload: {
          stepRunId: STEP,
          sessionId: SESSION,
          agentId: "claude",
          hostId: "local",
          cwd: "/w",
          model: "sonnet",
        },
      },
      {
        type: "agent.update",
        payload: {
          stepRunId: STEP,
          sessionId: SESSION,
          update: {
            kind: "tool_call",
            toolCallId: "toolu_01",
            title: "Run the tests",
            toolKind: "execute",
            status: "pending",
          },
        },
      },
      {
        type: "agent.permission",
        payload: {
          stepRunId: STEP,
          sessionId: SESSION,
          toolCallId: "toolu_01",
          title: "Run the tests",
          decision: "allow",
          rule: { basis: "rule", layer: "config", index: 2 },
        },
      },
      {
        type: "agent.update",
        payload: {
          stepRunId: STEP,
          sessionId: SESSION,
          update: {
            kind: "tool_call_update",
            toolCallId: "toolu_01",
            status: "completed",
            result: { text: '"ok"', length: 4 },
          },
        },
      },
      {
        type: "human.requested",
        payload: {
          stepRunId: STEP,
          requestId: "hi_1",
          kind: "permission",
          question: "Allow Edit src/config.ts?",
          options: [
            { id: "allow-once", label: "Allow once", consequence: "edits the file" },
            { id: "reject", label: "Reject" },
          ],
        },
      },
      { type: "step.waiting", payload: { stepRunId: STEP, on: "human", detail: "Waiting for a decision" } },
      {
        type: "human.answered",
        payload: { stepRunId: STEP, requestId: "hi_1", answer: "reject", actor: { principalId: "owner" } },
      },
      { type: "artifact.recorded", payload: { stepRunId: STEP, artifact } },
      { type: "agent.session.closed", payload: { stepRunId: STEP, sessionId: SESSION } },
      { type: "step.completed", payload: { stepRunId: STEP, result: { artifactIds: [artifact.id], data: {} } } },
      scheduled("review", { viaEdge: { from: "build", label: "built" }, stepRunId: "step_2" }),
      { type: "step.started", payload: { stepRunId: "step_2", inputArtifactIds: [artifact.id] } },
      {
        type: "step.failed",
        payload: { stepRunId: "step_2", error: { code: "AGENT_TRANSPORT", message: "gone" }, willRetry: false },
      },
      { type: "run.failed", payload: { error: { code: "AGENT_TRANSPORT", message: "gone" } } },
    ],
    runId,
  );
}

export function planRecord(seq: number, type: string, payload: Record<string, unknown>, planId = "plan_1"): PlanEvent {
  return PlanEventSchema.parse({
    id: `pev_${seq}`,
    seq,
    planId,
    at: at(seq),
    type,
    origin: { kind: "system" },
    payload,
  });
}

export function memoryEntry(
  id: string,
  status: "proposed" | "active",
  overrides: Partial<MemoryEntry> = {},
): MemoryEntry {
  return MemoryEntrySchema.parse({
    id,
    kind: "convention",
    owner: { kind: "shared" },
    place: { kind: "project", workspace: "ws" },
    text: "Run the tests before review",
    sources: [{ kind: "statement", ref: "owner" }],
    trust: "stated",
    status,
    validFrom: at(0),
    origin: { kind: "person", actor: "owner" },
    createdAt: at(0),
    updatedAt: at(0),
    ...overrides,
  });
}

export function memoryRecord(seq: number, type: string, payload: Record<string, unknown>): MemoryEvent {
  return MemoryEventSchema.parse({
    id: `mev_${seq}`,
    seq,
    at: at(seq),
    type,
    origin: { kind: "person", actor: "owner" },
    payload,
  });
}
