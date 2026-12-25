/** Fold a run's events into a RunState. Pure and deterministic. */
import { OrreryError } from "../errors.js";
import type { HumanInputRequest, RunState, RunSummary, StepRun } from "../model/run.js";
import { publicActor, type OrreryEvent } from "./events.js";

// Event-indexed dictionaries (steps, artifacts, human inputs, vars) are plain objects keyed by
// ids and names that arrive in events. Read them by own key only and write them by defining an
// own property, so a key such as "__proto__" or "constructor" is an ordinary record and can never
// reach or replace a prototype.
function own<T>(dict: Record<string, T>, key: string): T | undefined {
  return Object.hasOwn(dict, key) ? dict[key] : undefined;
}
function put<T>(dict: Record<string, T>, key: string, value: T): void {
  Object.defineProperty(dict, key, { value, writable: true, enumerable: true, configurable: true });
}
function putAll<T>(dict: Record<string, T>, from: Record<string, T>): void {
  for (const [key, value] of Object.entries(from)) put(dict, key, value);
}

export function reduceRun(events: readonly OrreryEvent[]): RunState {
  const first = events[0];
  if (!first || first.type !== "run.created") {
    throw new OrreryError("RUN_STATE", "cannot reduce: first event must be run.created", { first: first?.type });
  }
  const state: RunState = {
    run: {
      id: first.runId,
      workflowId: first.payload.workflowId,
      workflowVersion: first.payload.workflowVersion,
      status: "created",
      workspace: first.payload.workspace,
      vars: { ...first.payload.vars },
      createdAt: first.at,
      ...(first.payload.requestId ? { requestId: first.payload.requestId } : {}),
      ...(first.payload.workItemId ? { workItemId: first.payload.workItemId } : {}),
      ...(first.payload.parentRunId ? { parentRunId: first.payload.parentRunId } : {}),
      ...(first.payload.parentStepRunId ? { parentStepRunId: first.payload.parentStepRunId } : {}),
      ...(first.payload.overrides ? { overrides: first.payload.overrides } : {}),
      ...(first.payload.provenance ? { provenance: first.payload.provenance } : {}),
      ...(first.payload.checkpoint
        ? { checkpoint: { runId: first.payload.checkpoint.runId, stepRunId: first.payload.checkpoint.stepRunId } }
        : {}),
      ...(first.payload.origin ? { origin: { ...first.payload.origin } } : {}),
      ...(first.payload.coordinator ? { coordinator: { ...first.payload.coordinator } } : {}),
      ...(first.payload.collaboration ? { collaboration: { ...first.payload.collaboration } } : {}),
      ...(first.payload.dryRun ? { dryRun: { ...first.payload.dryRun } } : {}),
      ...(first.payload.oneOff ? { oneOff: { ...first.payload.oneOff } } : {}),
      ...(first.payload.turnLimit ? { turnLimit: { ...first.payload.turnLimit } } : {}),
      ...(first.payload.evalTrial ? { evalTrial: { ...first.payload.evalTrial } } : {}),
      ...(first.payload.actor ? { startedBy: publicActor(first.payload.actor) } : {}),
    },
    steps: {},
    stepOrder: [],
    artifacts: {},
    humanInputs: {},
    lastSeq: first.seq,
  };
  const checkpoint = first.payload.checkpoint;
  if (checkpoint) {
    // A checkpoint attempt (#357) starts from the source's state at its checkpoint: the reused
    // steps completed, in history order, and the run continues by routing from the last one.
    putAll(state.run.vars, checkpoint.vars);
    for (const artifact of checkpoint.artifacts) put(state.artifacts, artifact.id, artifact);
    for (const reused of checkpoint.steps) {
      put(state.steps, reused.stepRunId, {
        id: reused.stepRunId,
        runId: first.runId,
        nodeId: reused.nodeId,
        nodeType: reused.nodeType,
        attempt: reused.attempt,
        status: "completed",
        inputArtifactIds: [],
        result: structuredClone(reused.result),
        // The source's children stay the source's: an attempt owns none of them.
        childRunIds: [],
        children: [],
        ...(reused.children.length ? { reusedChildren: structuredClone(reused.children) } : {}),
        skippedBranches: [],
        scheduledAt: first.at,
        completedAt: reused.completedAt,
        reusedFrom: reused.from,
        ...(reused.iteration !== undefined ? { iteration: reused.iteration } : {}),
      });
      state.stepOrder.push(reused.stepRunId);
    }
  }
  for (let i = 1; i < events.length; i++) applyEvent(state, events[i]!);
  return state;
}

/** Apply one event in place. Exported so live projections can stay incremental. */
export function applyEvent(state: RunState, e: OrreryEvent): RunState {
  state.lastSeq = e.seq;
  const step = (id: string): StepRun => {
    const s = own(state.steps, id);
    if (!s) throw new OrreryError("RUN_STATE", `event ${e.type} refers to unknown step ${id}`, { seq: e.seq });
    return s;
  };
  switch (e.type) {
    case "run.created":
      break;
    case "run.started":
      state.run.status = "running";
      state.run.startedAt = e.at;
      break;
    case "run.paused":
      state.run.status = "paused";
      // The open attempt paused on purpose; resume re-attempts it by design (#357).
      for (const id of state.stepOrder) {
        const open = own(state.steps, id);
        if (open && (open.status === "scheduled" || open.status === "running" || open.status === "waiting"))
          open.parked = true;
      }
      break;
    case "run.resumed":
      state.run.status = "running";
      break;
    case "run.completed":
      state.run.status = "completed";
      state.run.outcome = e.payload.outcome;
      state.run.completedAt = e.at;
      break;
    case "run.failed":
      state.run.status = "failed";
      state.run.outcome = "failure";
      state.run.error = e.payload.error;
      state.run.completedAt = e.at;
      break;
    case "run.cancelled":
      state.run.status = "cancelled";
      state.run.outcome = "cancelled";
      state.run.completedAt = e.at;
      if (e.payload.actor) state.run.cancelledBy = publicActor(e.payload.actor);
      break;
    case "vars.set":
      putAll(state.run.vars, e.payload.vars);
      break;
    case "step.scheduled": {
      const s: StepRun = {
        id: e.payload.stepRunId,
        runId: e.runId,
        nodeId: e.payload.nodeId,
        nodeType: e.payload.nodeType,
        attempt: e.payload.attempt,
        status: "scheduled",
        inputArtifactIds: [],
        childRunIds: [],
        children: [],
        skippedBranches: [],
        scheduledAt: e.at,
        ...(e.payload.iteration !== undefined ? { iteration: e.payload.iteration } : {}),
      };
      put(state.steps, s.id, s);
      state.stepOrder.push(s.id);
      break;
    }
    case "step.started": {
      const s = step(e.payload.stepRunId);
      s.status = "running";
      s.startedAt = e.at;
      s.inputArtifactIds = e.payload.inputArtifactIds;
      delete s.waitingOn;
      delete s.waitingDetail;
      break;
    }
    case "step.inputs": {
      const s = step(e.payload.stepRunId);
      for (const id of e.payload.artifactIds) if (!s.inputArtifactIds.includes(id)) s.inputArtifactIds.push(id);
      break;
    }
    case "step.waiting": {
      const s = step(e.payload.stepRunId);
      s.status = "waiting";
      s.waitingOn = e.payload.on;
      if (e.payload.detail === undefined) delete s.waitingDetail;
      else s.waitingDetail = e.payload.detail;
      if (state.run.status === "running") state.run.status = "waiting";
      break;
    }
    case "step.completed": {
      const s = step(e.payload.stepRunId);
      s.status = "completed";
      // Keep the union of artifact ids already recorded during the step (via
      // artifact.recorded) and those the executor's result repeats. Executors
      // such as decision nodes or plugins may record artifacts and then return
      // a result whose artifactIds is empty; the recorded ones must survive.
      const recorded = s.result?.artifactIds ?? [];
      const artifactIds = [...recorded];
      for (const id of e.payload.result.artifactIds) if (!artifactIds.includes(id)) artifactIds.push(id);
      s.result = { ...e.payload.result, artifactIds };
      s.completedAt = e.at;
      delete s.waitingOn;
      delete s.waitingDetail;
      if (state.run.status === "waiting") state.run.status = "running";
      break;
    }
    case "step.failed": {
      const s = step(e.payload.stepRunId);
      s.status = "failed";
      s.error = e.payload.error;
      if (e.payload.effect === "none") s.noEffect = true;
      s.completedAt = e.at;
      delete s.waitingOn;
      delete s.waitingDetail;
      if (state.run.status === "waiting") state.run.status = "running";
      break;
    }
    case "step.cancelled": {
      const s = step(e.payload.stepRunId);
      s.status = "cancelled";
      s.completedAt = e.at;
      break;
    }
    case "step.skipped": {
      const s = step(e.payload.stepRunId);
      s.status = "skipped";
      s.completedAt = e.at;
      break;
    }
    case "step.effect.reviewed": {
      const s = step(e.payload.stepRunId);
      s.effectReview = {
        decision: e.payload.decision,
        at: e.at,
        ...(e.payload.note !== undefined ? { note: e.payload.note } : {}),
        ...(e.payload.actor ? { actor: e.payload.actor } : {}),
      };
      break;
    }
    case "agent.session.opened": {
      const s = step(e.payload.stepRunId);
      s.agentSessionId = e.payload.sessionId;
      const fork = e.payload.fork;
      if (fork)
        s.forkedFrom = {
          stepRunId: fork.fromStepRunId,
          ...(fork.point ? { point: fork.point } : {}),
          ...(fork.empty ? { empty: true as const } : {}),
        };
      break;
    }
    case "agent.turn.started":
      // Recorded before the prompt is sent, on whichever step the (possibly pooled) session
      // serves: durable evidence this attempt dispatched work to an agent (#357).
      step(e.payload.stepRunId).dispatched = true;
      // The step's first checkpoint is where its files go back to.
      if (e.payload.fileCheckpoint) step(e.payload.stepRunId).fileCheckpoint ??= e.payload.fileCheckpoint;
      break;
    case "step.files.restore.started":
      step(e.payload.stepRunId).filesRestore = { state: "started", at: e.at, files: e.payload.files };
      break;
    case "step.files.restored": {
      const { stepRunId, ...restore } = e.payload;
      step(stepRunId).filesRestore = { ...restore, state: "ended", at: e.at };
      break;
    }
    case "agent.update":
    case "agent.file.observed":
    case "agent.session.controlled":
    case "agent.permission":
    case "agent.memory.marked":
    case "agent.peer.delivered":
    case "hook.ran":
    case "agent.fs.authorized":
    case "agent.fs.completed":
    case "agent.turn.completed":
    case "agent.session.closed":
    case "artifact.rejected":
    case "plan.signals.rejected":
    case "loop.iteration":
      break;
    case "artifact.recorded": {
      put(state.artifacts, e.payload.artifact.id, e.payload.artifact);
      const s = own(state.steps, e.payload.stepRunId);
      if (s) {
        s.result ??= { artifactIds: [], data: {} };
        if (!s.result.artifactIds.includes(e.payload.artifact.id)) s.result.artifactIds.push(e.payload.artifact.id);
      }
      break;
    }
    case "decision.resolved": {
      const s = step(e.payload.stepRunId);
      s.result ??= { artifactIds: [], data: {} };
      s.result.choice = e.payload.choice;
      break;
    }
    case "child.spawned": {
      const s = step(e.payload.stepRunId);
      s.childRunIds.push(e.payload.childRunId);
      s.children.push({
        runId: e.payload.childRunId,
        ...(e.payload.branch !== undefined ? { branch: e.payload.branch } : {}),
        ...(e.payload.workItemId ? { workItemId: e.payload.workItemId } : {}),
        ...(e.payload.resumed ? { resumed: true } : {}),
      });
      // A branch skipped by an earlier pass of this step is no longer skipped once it starts.
      s.skippedBranches = s.skippedBranches.filter((b) => b.branch !== e.payload.branch);
      break;
    }
    case "branch.skipped": {
      const s = step(e.payload.stepRunId);
      const entry = {
        branch: e.payload.branch,
        reason: e.payload.reason,
        ...(e.payload.workItemId ? { workItemId: e.payload.workItemId } : {}),
      };
      const at = s.skippedBranches.findIndex((b) => b.branch === entry.branch);
      if (at >= 0) s.skippedBranches[at] = entry;
      else s.skippedBranches.push(entry);
      break;
    }
    case "child.finished": {
      const link = step(e.payload.stepRunId).children.find((c) => c.runId === e.payload.childRunId);
      if (link) {
        link.status = e.payload.status;
        if (e.payload.outcome) link.outcome = e.payload.outcome;
      }
      break;
    }
    case "human.requested": {
      const r: HumanInputRequest = {
        id: e.payload.requestId,
        runId: e.runId,
        stepRunId: e.payload.stepRunId,
        kind: e.payload.kind,
        question: e.payload.question,
        options: e.payload.options,
        context: e.payload.context,
        ...(e.payload.liveDecision ? { liveDecision: e.payload.liveDecision } : {}),
        requestedAt: e.at,
      };
      put(state.humanInputs, r.id, r);
      break;
    }
    case "continuation.recorded":
    case "revision.recorded": {
      const decision = e.payload.decision;
      if (decision) {
        const input = own(state.humanInputs, decision.requestId);
        if (!input || input.stepRunId !== decision.stepRunId || input.answer !== undefined)
          throw new OrreryError("RUN_STATE", "journal gate decision does not match its boundary");
        input.answer = decision.answer;
        input.answeredAt = e.at;
      }
      break;
    }
    case "human.answered": {
      const r = own(state.humanInputs, e.payload.requestId);
      if (r) {
        r.answer = e.payload.answer;
        r.answeredAt = e.at;
        if (e.payload.actor) r.answeredBy = publicActor(e.payload.actor);
      }
      break;
    }
    default: {
      const never: never = e;
      throw new OrreryError("INTERNAL", `unhandled event ${(never as OrreryEvent).type}`);
    }
  }
  return state;
}

/**
 * Human-input requests still waiting for an answer. A request is no longer
 * pending once its run finished (e.g. was cancelled while parked) or its step
 * was cancelled (the run was resumed without an answer and asked again), even
 * though it never got an answer.
 */
export function pendingHumanInputs(state: RunState): HumanInputRequest[] {
  const { status } = state.run;
  if (status === "completed" || status === "failed" || status === "cancelled") return [];
  return Object.values(state.humanInputs).filter(
    (h) => h.answer === undefined && own(state.steps, h.stepRunId)?.status === "waiting",
  );
}

/** Latest step run for a node (highest attempt / most recently scheduled). */
export function latestStepForNode(state: RunState, nodeId: string): StepRun | undefined {
  for (let i = state.stepOrder.length - 1; i >= 0; i--) {
    const s = own(state.steps, state.stepOrder[i]!);
    if (s && s.nodeId === nodeId) return s;
  }
  return undefined;
}

/** Artifacts visible in a run, newest version per name first. */
export function artifactsByName(state: RunState): Map<string, RunState["artifacts"][string]> {
  const out = new Map<string, RunState["artifacts"][string]>();
  for (const a of Object.values(state.artifacts)) {
    const cur = out.get(a.name);
    if (!cur || cur.version < a.version || (cur.version === a.version && cur.createdAt < a.createdAt))
      out.set(a.name, a);
  }
  return out;
}

/**
 * The only event types that can move a field of RunSummary. Listings project a
 * run from these alone, so they never touch the `agent.update` bulk of a log.
 * Keep in sync with reduceRunSummary (and with applyEvent, which it mirrors).
 */
export const RUN_SUMMARY_EVENT_TYPES = [
  "run.created",
  "run.started",
  "run.paused",
  "run.resumed",
  "run.completed",
  "run.failed",
  "run.cancelled",
  "step.waiting",
  "step.completed",
  "step.failed",
] as const satisfies readonly OrreryEvent["type"][];

/** Narrow a full run projection to its summary. */
export function runSummary(state: RunState): RunSummary {
  const r = state.run;
  return {
    id: r.id,
    workflowId: r.workflowId,
    workflowVersion: r.workflowVersion,
    status: r.status,
    createdAt: r.createdAt,
    ...(r.outcome ? { outcome: r.outcome } : {}),
    ...(r.requestId ? { requestId: r.requestId } : {}),
    ...(r.workItemId ? { workItemId: r.workItemId } : {}),
    ...(r.parentRunId ? { parentRunId: r.parentRunId } : {}),
    ...(r.overrides ? { overrides: r.overrides } : {}),
    ...(r.checkpoint ? { checkpoint: r.checkpoint } : {}),
    ...(r.origin ? { origin: r.origin } : {}),
    ...(r.coordinator ? { coordinator: r.coordinator } : {}),
    ...(r.collaboration ? { collaboration: r.collaboration } : {}),
    ...(r.dryRun ? { dryRun: r.dryRun } : {}),
    ...(r.oneOff ? { oneOff: r.oneOff } : {}),
    ...(r.turnLimit ? { turnLimit: r.turnLimit } : {}),
    ...(r.evalTrial ? { evalTrial: r.evalTrial } : {}),
    ...(r.startedBy ? { startedBy: { ...r.startedBy } } : {}),
    ...(r.cancelledBy ? { cancelledBy: { ...r.cancelledBy } } : {}),
    ...(r.startedAt ? { startedAt: r.startedAt } : {}),
    ...(r.completedAt ? { completedAt: r.completedAt } : {}),
  };
}

/**
 * Fold a run's RUN_SUMMARY_EVENT_TYPES events into a RunSummary. Equivalent to
 * `runSummary(reduceRun(allEvents))` but needs only the filtered events; events
 * of other types are ignored, so a full log works too.
 */
export function reduceRunSummary(events: readonly OrreryEvent[]): RunSummary {
  const first = events[0];
  if (!first || first.type !== "run.created") {
    throw new OrreryError("RUN_STATE", "cannot reduce: first event must be run.created", { first: first?.type });
  }
  const s: RunSummary = {
    id: first.runId,
    workflowId: first.payload.workflowId,
    workflowVersion: first.payload.workflowVersion,
    status: "created",
    createdAt: first.at,
    ...(first.payload.requestId ? { requestId: first.payload.requestId } : {}),
    ...(first.payload.workItemId ? { workItemId: first.payload.workItemId } : {}),
    ...(first.payload.parentRunId ? { parentRunId: first.payload.parentRunId } : {}),
    ...(first.payload.overrides ? { overrides: first.payload.overrides } : {}),
    ...(first.payload.provenance ? { provenance: first.payload.provenance } : {}),
    ...(first.payload.checkpoint
      ? { checkpoint: { runId: first.payload.checkpoint.runId, stepRunId: first.payload.checkpoint.stepRunId } }
      : {}),
    ...(first.payload.origin ? { origin: { ...first.payload.origin } } : {}),
    ...(first.payload.coordinator ? { coordinator: { ...first.payload.coordinator } } : {}),
    ...(first.payload.collaboration ? { collaboration: { ...first.payload.collaboration } } : {}),
    ...(first.payload.dryRun ? { dryRun: { ...first.payload.dryRun } } : {}),
    ...(first.payload.oneOff ? { oneOff: { ...first.payload.oneOff } } : {}),
    ...(first.payload.turnLimit ? { turnLimit: { ...first.payload.turnLimit } } : {}),
    ...(first.payload.evalTrial ? { evalTrial: { ...first.payload.evalTrial } } : {}),
    ...(first.payload.actor ? { startedBy: publicActor(first.payload.actor) } : {}),
  };
  for (let i = 1; i < events.length; i++) {
    const e = events[i]!;
    switch (e.type) {
      case "run.started":
        s.status = "running";
        s.startedAt = e.at;
        break;
      case "run.paused":
        s.status = "paused";
        break;
      case "run.resumed":
        s.status = "running";
        break;
      case "run.completed":
        s.status = "completed";
        s.outcome = e.payload.outcome;
        s.completedAt = e.at;
        break;
      case "run.failed":
        s.status = "failed";
        s.outcome = "failure";
        s.completedAt = e.at;
        break;
      case "run.cancelled":
        s.status = "cancelled";
        s.outcome = "cancelled";
        s.completedAt = e.at;
        if (e.payload.actor) s.cancelledBy = publicActor(e.payload.actor);
        break;
      case "step.waiting":
        if (s.status === "running") s.status = "waiting";
        break;
      case "step.completed":
      case "step.failed":
        if (s.status === "waiting") s.status = "running";
        break;
      default:
        break;
    }
  }
  return s;
}
