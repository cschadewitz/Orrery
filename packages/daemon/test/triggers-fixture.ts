/**
 * In-memory `TriggersReadSource` and `IntakeReadSource` for the trigger reads (#1852), until the
 * binding, lane, outbox and journal stores are wired. Every record is parsed with its core
 * schema, then deeply frozen: a read model that tried to change one would throw. Synthetic ids
 * only.
 */
import {
  FeedbackBatchSchema,
  FeedbackBindingSchema,
  FeedbackDispatchIntentSchema,
  FeedbackEffectIntentSchema,
  FeedbackEffectOutcomeSchema,
  FeedbackEventSchema,
  FeedbackLaneSchema,
  type FeedbackBatch,
  type FeedbackBinding,
  type FeedbackBindingInput,
  type FeedbackDispatchIntent,
  type FeedbackEffectIntent,
  type FeedbackEffectOutcome,
  type FeedbackEvent,
  type FeedbackLane,
} from "@orrery/core";
import type { TriggerEventCountsView } from "@orrery/protocol";
import type { RunTriggerView, TriggerChange, TriggerSourceHealth, TriggersReadSource } from "../src/triggers-model.js";
import type { IntakeBinding, IntakePayload, IntakeReadSource } from "../src/intake-model.js";

export const sha = (c: string) => c.repeat(40);
export const digest = (c: string) => `sha256:${c.repeat(64)}`;
export const AT = "2026-12-10T12:00:00.000Z";
export const WORKSPACE = "ws_triggers";
/** Words that must never reach a reader: a secret id, a command and reviewer prose. */
export const NEVER_SHOWN = ["feedback-source-token", "feedback-publish-token", "pnpm-verify-cmd", "please rename"];

function frozen<T>(value: T): T {
  if (value && typeof value === "object") {
    for (const inner of Object.values(value)) frozen(inner);
    Object.freeze(value);
  }
  return value;
}

export function binding(overrides: Partial<FeedbackBindingInput> = {}): FeedbackBinding {
  return FeedbackBindingSchema.parse({
    v: 1,
    bindingId: "fb_widgets",
    revision: 3,
    provider: "github",
    repositoryId: 7001,
    repositoryName: "acme/widgets",
    workspaceId: WORKSPACE,
    state: "enabled",
    reviewers: [{ id: 5001, login: "reviewer-one" }],
    tokenAccountId: 5999,
    sourceSecret: "feedback-source-token",
    publishSecret: "feedback-publish-token",
    workflowId: "address-feedback",
    agentId: "codex",
    verify: [["pnpm-verify-cmd", "test"]],
    profileDigest: digest("d"),
    baseline: { maxPrNumber: 40, completedAt: AT },
    ...overrides,
  });
}

export function lane(prNumber: number, overrides: Partial<FeedbackLane> = {}): FeedbackLane {
  return FeedbackLaneSchema.parse({
    v: 1,
    key: { workspaceId: WORKSPACE, repositoryId: 7001, prNumber },
    generation: 1,
    fence: 1,
    state: "idle",
    lastSequence: 0,
    pending: [],
    rounds: 0,
    quota: { day: "2026-12-10", batches: 0 },
    updatedAt: AT,
    ...overrides,
  });
}

export function batch(prNumber: number, sequence: number, c: string): FeedbackBatch {
  return FeedbackBatchSchema.parse({
    v: 1,
    batchId: digest(c),
    lane: { workspaceId: WORKSPACE, repositoryId: 7001, prNumber },
    sequence,
    headSha: sha("a"),
    bindingId: "fb_widgets",
    bindingRevision: 3,
    profileDigest: digest("d"),
    ruleVersion: 1,
    events: [{ eventId: `fev_${c}`, kind: "review", nativeId: 900000 + sequence, contentDigest: digest("e") }],
    sealedAt: AT,
  });
}

export function dispatch(b: FeedbackBatch, receipt?: FeedbackDispatchIntent["receipt"]): FeedbackDispatchIntent {
  return FeedbackDispatchIntentSchema.parse({
    v: 1,
    batchId: b.batchId,
    lane: b.lane,
    idempotencyKey: `feedback:${b.batchId}`,
    principalId: "feedback-trigger:fb_widgets",
    command: {
      workflowId: "address-feedback",
      expectedWorkflowRevision: "rev-1",
      gitRef: "refs/heads/feature/x",
      expectedGitRefObject: b.headSha,
      vars: { batchId: b.batchId, repositoryId: b.lane.repositoryId, prNumber: b.lane.prNumber },
    },
    createdAt: AT,
    ...(receipt ? { receipt } : {}),
  });
}

export function pushEffect(b: FeedbackBatch, runId: string): FeedbackEffectIntent {
  return FeedbackEffectIntentSchema.parse({
    v: 1,
    effectId: `eff_push_${b.sequence}`,
    batchId: b.batchId,
    runId,
    lane: b.lane,
    createdAt: AT,
    kind: "push",
    ref: "refs/heads/feature/x",
    expectedHead: b.headSha,
    candidate: sha("f"),
  });
}

export function commentEffect(b: FeedbackBatch, runId: string): FeedbackEffectIntent {
  return FeedbackEffectIntentSchema.parse({
    v: 1,
    effectId: `eff_comment_${b.sequence}`,
    batchId: b.batchId,
    runId,
    lane: b.lane,
    createdAt: AT,
    kind: "comment",
    bodyDigest: digest("9"),
  });
}

export function outcome(intent: FeedbackEffectIntent, value: Record<string, unknown>): FeedbackEffectOutcome {
  return FeedbackEffectOutcomeSchema.parse({ v: 1, effectId: intent.effectId, kind: intent.kind, at: AT, ...value });
}

export interface FakeTriggerRecords {
  bindings: FeedbackBinding[];
  lanes?: FeedbackLane[];
  batches?: FeedbackBatch[];
  dispatches?: FeedbackDispatchIntent[];
  effects?: { intent: FeedbackEffectIntent; outcome?: FeedbackEffectOutcome }[];
  health?: Record<string, TriggerSourceHealth>;
  counts?: Record<string, TriggerEventCountsView>;
}

const NO_EVENTS: TriggerEventCountsView = { baseline: 0, accepted: 0, suppressed: 0, superseded: 0, tombstoned: 0 };

/** A read source over frozen records, with its calls counted and a hand-driven change seam. */
export function fakeTriggersSource(input: FakeTriggerRecords) {
  const records = frozen(structuredClone(input));
  const listeners = new Set<(change: TriggerChange) => void>();
  const calls: string[] = [];
  const source: TriggersReadSource = {
    async bindings() {
      calls.push("bindings");
      return records.bindings;
    },
    async binding(id) {
      calls.push("binding");
      return records.bindings.find((b) => b.bindingId === id);
    },
    async lanes(b) {
      calls.push("lanes");
      return (records.lanes ?? []).filter(
        (l) => l.key.repositoryId === b.repositoryId && l.key.workspaceId === b.workspaceId,
      );
    },
    async batches(key, limit) {
      calls.push("batches");
      return (records.batches ?? [])
        .filter((x) => x.lane.prNumber === key.prNumber && x.lane.repositoryId === key.repositoryId)
        .sort((a, b) => b.sequence - a.sequence)
        .slice(0, limit);
    },
    async dispatch(batchId) {
      calls.push("dispatch");
      return (records.dispatches ?? []).find((d) => d.batchId === batchId);
    },
    async effects(batchId) {
      calls.push("effects");
      return (records.effects ?? []).filter((e) => e.intent.batchId === batchId);
    },
    async health(bindingId) {
      calls.push("health");
      return records.health?.[bindingId];
    },
    async eventCounts(bindingId) {
      calls.push("eventCounts");
      return records.counts?.[bindingId] ?? NO_EVENTS;
    },
    async runTriggers(runIds) {
      calls.push("runTriggers");
      const out = new Map<string, RunTriggerView>();
      for (const intent of records.dispatches ?? []) {
        const runId = intent.receipt?.runId;
        const sealed = (records.batches ?? []).find((b) => b.batchId === intent.batchId);
        if (runId && sealed && runIds.includes(runId))
          out.set(runId, {
            bindingId: sealed.bindingId,
            repositoryId: intent.lane.repositoryId,
            prNumber: intent.lane.prNumber,
            batchId: intent.batchId,
          });
      }
      return out;
    },
    onChange(listener) {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
  };
  return {
    source,
    calls,
    /** Tell every listener about a change, as a store's writer would. */
    change: (change: TriggerChange) => {
      for (const listener of listeners) listener(change);
    },
    listeners: () => listeners.size,
  };
}

/** One binding with a lane in each interesting state: what most tests read. */
export function workspaceRecords(): FakeTriggerRecords {
  const running = batch(42, 2, "1");
  const older = batch(42, 1, "2");
  const held = batch(43, 1, "3");
  const push = pushEffect(held, "run-held");
  const comment = commentEffect(held, "run-held");
  return {
    bindings: [
      binding(),
      binding({
        bindingId: "fb_gadgets",
        repositoryId: 7002,
        repositoryName: "acme/gadgets",
        state: "suspended",
        reason: "profile-changed",
      }),
    ],
    lanes: [
      lane(41),
      lane(42, { state: "running", activeBatchId: running.batchId, lastSequence: 2, rounds: 1 }),
      lane(43, {
        state: "held",
        reason: "protected-path",
        activeBatchId: held.batchId,
        lastSequence: 1,
        quota: { day: "2026-12-09", batches: 4 },
      }),
      lane(44, {
        state: "accumulating",
        pending: ["fev_p1", "fev_p2"],
        pendingFirstAt: AT,
        pendingLastAt: AT,
        quota: { day: "2026-12-10", batches: 2 },
      }),
      lane(45, { state: "uncertain", reason: "effect-uncertain", activeBatchId: digest("4"), lastSequence: 1 }),
    ],
    batches: [running, older, held],
    dispatches: [
      dispatch(running, { operationId: "op-2", admissionId: "adm-2", runId: "run-2" }),
      dispatch(older, { operationId: "op-1", admissionId: "adm-1", runId: "run-1" }),
      dispatch(held),
    ],
    effects: [
      { intent: push, outcome: outcome(push, { outcome: "held", reason: "protected-path" }) },
      { intent: comment },
    ],
    health: {
      fb_widgets: {
        state: "saturated",
        reason: "scan-saturated",
        lastCompleteScanAt: AT,
        lastScanAt: AT,
        dropped: 3,
        saturatedPrs: 1,
      },
    },
    counts: { fb_widgets: { baseline: 10, accepted: 4, suppressed: 2, superseded: 1, tombstoned: 0 } },
  };
}

/** One observation of the intake journal, parsed with its schema. */
export function observation(seq: number, overrides: Partial<FeedbackEvent> = {}): FeedbackEvent {
  return FeedbackEventSchema.parse({
    v: 1,
    eventId: `fev_${seq}`,
    source: { provider: "github", bindingId: "fb_widgets", repositoryId: 7001 },
    subject: { prNumber: 42, prNodeId: "PR_kwDOwidgets42" },
    kind: "review",
    nativeId: 900000 + seq,
    reviewState: "CHANGES_REQUESTED",
    actor: { id: 5001, login: "reviewer-one", type: "user" },
    observedAt: AT,
    observationSeq: seq,
    headSha: sha("a"),
    contentDigest: digest("e"),
    payloadRef: `payloads/fev_${seq}`,
    state: "accepted",
    ...overrides,
  });
}

/**
 * An intake source over frozen observations and payloads, with its calls counted. `hold(method)`
 * makes the next `payload` or `current` read wait until released, so a test can revoke a
 * credential, unenroll or rebind the binding or change the observation while the text is being
 * read, or while the final disclosure snapshot is in flight. `current` answers from the state as
 * it stands when it is answered, which is no earlier than the call, as the contract requires.
 */
export function fakeIntakeSource(input: {
  /** Binding id to the repository it watches. */
  bindings: Record<string, number>;
  events: FeedbackEvent[];
  payloads: Record<string, Omit<IntakePayload, "contentDigest"> & { contentDigest?: string }>;
}) {
  const records = frozen(structuredClone(input));
  let generations = 0;
  const enrolled = (repositoryId: number): IntakeBinding => ({ repositoryId, generation: `g${++generations}` });
  const bindings = new Map(Object.entries(records.bindings).map(([id, repo]) => [id, enrolled(repo)]));
  let events = [...records.events];
  const calls: string[] = [];
  type Method = "payload" | "current";
  const held = new Map<Method, { entered: () => void; release: Promise<void> }>();
  const gate = async (method: Method) => {
    const next = held.get(method);
    held.delete(method);
    if (next) {
      next.entered();
      await next.release;
    }
  };
  const source: IntakeReadSource = {
    async binding(bindingId) {
      calls.push("binding");
      const binding = bindings.get(bindingId);
      return binding && { ...binding };
    },
    async events(bindingId, page) {
      calls.push("events");
      return events
        .filter((e) => e.source.bindingId === bindingId && (page.after === undefined || e.observationSeq > page.after))
        .sort((a, b) => a.observationSeq - b.observationSeq)
        .slice(0, page.limit);
    },
    async current(bindingId, eventId) {
      calls.push("current");
      await gate("current");
      // Both from the one state as it stands now, with nothing awaited between them.
      const binding = bindings.get(bindingId);
      return {
        binding: binding && { ...binding },
        event: events.find((e) => e.source.bindingId === bindingId && e.eventId === eventId),
      };
    },
    async payload(event) {
      calls.push("payload");
      await gate("payload");
      const stored = event.payloadRef === undefined ? undefined : records.payloads[event.payloadRef];
      return stored ? { contentDigest: event.contentDigest, ...stored } : undefined;
    },
  };
  return {
    source,
    calls,
    /** The next `method` read waits: `entered` resolves when it starts, `release()` lets it finish. */
    hold(method: Method = "payload") {
      let release!: () => void;
      let entered!: () => void;
      const started = new Promise<void>((resolve) => (entered = resolve));
      held.set(method, { entered, release: new Promise<void>((resolve) => (release = resolve)) });
      return { entered: started, release: () => release() };
    },
    unbind: (bindingId: string) => bindings.delete(bindingId),
    /** Bind the id to a repository: a new enrollment, so a new generation even for the same repository. */
    rebind: (bindingId: string, repositoryId: number) => bindings.set(bindingId, enrolled(repositoryId)),
    /** Any other change to the binding (a pause, a new reviewer): same repository, next generation. */
    change: (bindingId: string) => {
      const binding = bindings.get(bindingId);
      if (binding) bindings.set(bindingId, enrolled(binding.repositoryId));
    },
    /** Replace an observation by id, as compaction or a later scan would. */
    replace: (event: FeedbackEvent) => {
      events = events.map((e) => (e.eventId === event.eventId ? frozen(structuredClone(event)) : e));
    },
  };
}
