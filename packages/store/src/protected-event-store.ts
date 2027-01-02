/** Public event facade: save secret-bearing originals privately before publishing a scrubbed durable event. */
import { randomUUID } from "node:crypto";
import { isDeepStrictEqual } from "node:util";
import {
  OrreryError,
  sensitiveInputNames,
  OrreryEventSchema,
  EventJournalCorrelationSchema,
  type EventJournalCorrelation,
  HookRanPayloadSchema,
  HumanInputLiveIdentitySchema,
  type OrreryEvent,
  EffectReviewDecisionSchema,
  type OrreryEventInput,
  publicActors,
} from "@orrery/core";
import type { WorkflowVersionStore } from "./workflow-store.js";
import type {
  DurableEventAppend,
  EventFilter,
  EventListener,
  EventObservation,
  EventRange,
  EventStore,
} from "./event-store.js";
import { RunMemo } from "./run-memo.js";
import { publicInputVars, redactExecutionValue, unavailable, type ExecutionStore } from "./execution-store.js";

/** What a run's `run.created` says about where its definition and its inputs are. */
interface Creation {
  runId: string;
  workflowId: string;
  workflowVersion: string;
  parentRunId: string | undefined;
  inputsStored: boolean;
}
const creationOf = (event: OrreryEvent | OrreryEventInput | undefined): Creation | undefined =>
  event?.type === "run.created"
    ? {
        runId: event.runId,
        workflowId: event.payload.workflowId,
        workflowVersion: event.payload.workflowVersion,
        parentRunId: event.payload.parentRunId,
        inputsStored: event.payload.executionInputsStored === true,
      }
    : undefined;

/** What the two ends of a run's public log say about its private records. */
interface Ends {
  created: Creation | undefined;
  /** The last event's private payload, when it has one. */
  sealed: { ref: string; type: OrreryEvent["type"] } | undefined;
}
const endsOf = (first: OrreryEvent | undefined, last: OrreryEvent | undefined): Ends => ({
  created: creationOf(first),
  sealed: last?.executionPayloadRef ? { ref: last.executionPayloadRef, type: last.type } : undefined,
});

/**
 * What one kind of event holds besides free text: ids, digests, fixed words and counters. They stay as they
 * are, like the fields every event may have (`append`). A short value would leave gaps in them that give it
 * away: `waitingOn: "hum[REDACTED]n-input"` says that it is "a". Where a schema asks for a fixed word or a
 * number, the event could not be recorded at all.
 */
const STRUCTURE: Partial<Record<OrreryEvent["type"], readonly string[]>> = {
  "run.created": [
    // What the caller selected, which the provenance shows too.
    "overrides",
    "collaboration",
    "dryRun",
    "evalTrial",
    "turnLimit",
  ],
  "run.cancelled": ["commandId"],
  "step.waiting": ["on"],
  "agent.session.opened": ["continuity", "ownMemory", "acpSessionId", "fork"],
  // A file checkpoint names Claude Code's own records (#1139): two UUIDs, and counters.
  "agent.turn.started": ["promptHash", "forkPoint", "fileCheckpoint", "memory", "hookContext"],
  // Restore records (#1139): enum tags, digests and counters stay structural; paths do not.
  "agent.file.observed": ["phase", "digest", "toolCallId"],
  "step.files.restore.started": ["checkpoint"],
  "step.files.restored": ["checkpoint", "skippedLinks"],
  "agent.session.controlled": ["control", "route", "guidance"],
  "agent.peer.delivered": ["participantId", "mode", "messageIds", "redeliveries"],
  "agent.permission": ["toolCallId", "decision", "rule"],
  "agent.fs.authorized": ["turnId", "operationId", "access", "linked", "io", "decision", "rule"],
  "agent.fs.completed": ["turnId", "operationId"],
  "agent.turn.completed": ["stopReason", "forkPoint"],
  "hook.ran": Object.keys(HookRanPayloadSchema.shape),
  "artifact.rejected": ["kind"],
  "decision.resolved": ["source"],
  "human.answered": ["commandId"],
};
/** What of an artifact's record is structure. Its name, its path and its data are not. */
const ARTIFACT_STRUCTURE = [
  "id",
  "kind",
  "mediaType",
  "version",
  "size",
  "contentHash",
  "createdAt",
  "producedBy",
  "parents",
] as const;
/** Waits whose detail names the request or the child runs that are waited for. Others tell it in words. */
const WAITS_NAMING_IDS: ReadonlySet<string> = new Set(["human-input", "child-run"]);

/** Put the named fields of `original` back into `target`. */
function keep(target: unknown, original: object, names: readonly string[]): void {
  for (const name of names)
    if (Object.hasOwn(original, name))
      (target as Record<string, unknown>)[name] = structuredClone((original as Record<string, unknown>)[name]);
}
/** A branch is a key of the workflow or a loop's count, unless it has a work item: then an agent named it. */
function keepBranch(target: unknown, original: { branch?: string | undefined; workItemId?: string | undefined }): void {
  if (original.workItemId === undefined) keep(target, original, ["branch"]);
}

export class ProtectedEventStore implements EventStore {
  private readonly publicOnlyRuns = new Set<string>();
  /** Which private records to look at when a log's revision is asked for, without reading the log again. */
  private readonly ends = new RunMemo<Ends>(() => this.publicEvents);
  constructor(
    private readonly publicEvents: EventStore,
    private readonly execution: ExecutionStore,
    private readonly workflows?: WorkflowVersionStore,
  ) {}

  /** Known typed plaintext histories require explicit migration, including inherited legacy children. */
  private async requireSafeLegacy(
    runId: string,
    created?: Creation,
    readCreation = (id: string) => this.creation(id),
  ): Promise<void> {
    if (!this.workflows) return;
    let first = created ?? (await readCreation(runId));
    if (!first || first.inputsStored) return;
    // A parent promoted after a sensitive child has a private input record and protected
    // suffix, despite its originally ordinary run.created. The integrity guard checks it.
    if (await this.hasInputs(runId)) return;
    const seen = new Set<string>();
    const refuse = () =>
      new OrreryError("RUN_STATE", "legacy sensitive execution requires explicit migration before reading or resuming");
    while (first) {
      if (seen.has(first.runId)) throw unavailable();
      seen.add(first.runId);
      const { workflowId, workflowVersion, parentRunId }: Creation = first;
      // Inline definitions are stored only under their enclosing registered root.
      const definition =
        (await this.workflows.get(workflowId, workflowVersion)) ??
        (workflowId.includes("::") ? await this.workflows.get(workflowId.split("::")[0]!, workflowVersion) : undefined);
      if (definition && sensitiveInputNames(definition.inputSchema).length > 0) throw refuse();
      if (!parentRunId) break;
      first = await readCreation(parentRunId);
    }
  }

  /** The latest authenticated payload seals every sensitivity overlay used by this run. */
  private async requireIntegrity(runId: string, observed?: Ends): Promise<void> {
    const { sealed } = observed ?? endsOf(undefined, await this.last(runId));
    if (sealed) {
      await this.checkPayload(runId, sealed.ref, sealed.type);
      return;
    }
    const created = observed ? observed.created : await this.creation(runId);
    if (created?.inputsStored && !(await this.hasInputs(runId))) throw unavailable();
  }

  private async checkPayload(runId: string, ref: string, type: string): Promise<void> {
    if (this.execution.checkPayload) await this.execution.checkPayload(runId, ref, type);
    else await this.execution.getPayload(runId, ref, type);
  }
  private async hasInputs(runId: string): Promise<boolean> {
    if (this.execution.hasInputs) return this.execution.hasInputs(runId);
    return (await this.execution.getInputs(runId)) !== undefined;
  }

  private async creation(runId: string): Promise<Creation | undefined> {
    return creationOf((await this.publicEvents.readRange(runId, { limit: 1 }))[0]);
  }
  private async last(runId: string): Promise<OrreryEvent | undefined> {
    return (await this.publicEvents.readRange(runId, { before: Number.MAX_SAFE_INTEGER, limit: 1 }))[0];
  }

  /** Authenticate existing sensitivity guards while keeping this snapshot entirely public. */
  async readObservation(runId: string, limits: { maxEvents: number; maxBytes: number }): Promise<EventObservation> {
    const read = this.publicEvents.readObservation?.bind(this.publicEvents);
    if (!read) throw new OrreryError("RUN_STATE", "This event store has no complete event observation");
    const bounds = { ...limits };
    // Read first: even a missing directory must fail without an ordinary reader's init.
    const observation = await read(runId, bounds);
    const { events } = observation;
    const verify = [observation.verifyUnchanged];
    let remainingEvents = bounds.maxEvents - events.length;
    let ancestors = 0;
    await this.requireSafeLegacy(runId, creationOf(events[0]), async (id) => {
      if (id === runId) return creationOf(events[0]);
      // Legacy ancestry shares the event budget. Its explicit depth limit also bounds
      // total bytes to at most 33 files, each with the caller's byte ceiling.
      if (++ancestors > 32 || remainingEvents < 1)
        throw new OrreryError("RUN_STATE", "Event observation ancestry exceeds its read limit");
      const parent = await read(id, { maxEvents: remainingEvents, maxBytes: bounds.maxBytes });
      remainingEvents -= parent.events.length;
      verify.push(parent.verifyUnchanged);
      return creationOf(parent.events[0]);
    });
    await this.requireIntegrity(runId, endsOf(events[0], events.at(-1)));
    return {
      events,
      // Public verifiers only: private authentication belongs to the first observation
      // and the caller's separate identity check, never to this second public scan.
      verifyUnchanged: async () => {
        for (const check of verify) await check();
      },
    };
  }

  /** Private admission evidence only: public readers and subscribers keep the scrubbed event. */
  async synchronizeEvent(expected: OrreryEvent): Promise<OrreryEvent> {
    if (!this.publicEvents.synchronizeEvent)
      throw new OrreryError("NOT_SUPPORTED", "this event store has no exact event synchronization");
    const snapshot = OrreryEventSchema.parse(structuredClone(expected));
    const authenticate = async () => {
      await this.requireSafeLegacy(snapshot.runId);
      await this.requireIntegrity(snapshot.runId);
      const events = await this.publicEvents.readRange(snapshot.runId, {
        limit: 2,
        match: (event) => event.id === snapshot.id || event.seq === snapshot.seq,
      });
      const event = events[0];
      if (events.length !== 1 || !event || !isDeepStrictEqual(event, snapshot)) throw unavailable();
      // Protected admission events cannot be downgraded to a public-only payload.
      // Refuse older pre-promotion events too: this seam cannot reconstruct originals.
      if (
        !event.executionPayloadRef &&
        ((event.type === "run.created" && event.payload.executionInputsStored) ||
          (await this.execution.getInputs(snapshot.runId)))
      )
        throw unavailable();
      const [restored] = await executionEvents([event], this.execution);
      if (!restored) throw unavailable();
      return restored;
    };
    const before = await authenticate();
    const synchronized = await this.publicEvents.synchronizeEvent(snapshot);
    if (!isDeepStrictEqual(synchronized, snapshot)) throw unavailable();
    const after = await authenticate();
    if (!isDeepStrictEqual(before, after)) throw unavailable();
    return after;
  }

  /** Inspection confirms durability without allocating another private payload or public marker. */
  async synchronizeJournal(runId: string, correlation: EventJournalCorrelation): Promise<void> {
    if (!this.publicEvents.synchronizeJournal)
      throw new OrreryError("NOT_SUPPORTED", "this event store has no journal synchronization");
    const expected = EventJournalCorrelationSchema.parse(correlation);
    const authenticate = async () => {
      await this.requireSafeLegacy(runId);
      await this.requireIntegrity(runId);
      const events = await this.publicEvents.readRange(runId, {
        limit: 2,
        match: (event) =>
          event.journal?.kind === expected.kind &&
          event.journal.id === expected.id &&
          event.journal.revision === expected.revision,
      });
      const event = events[0];
      if (
        events.length !== 1 ||
        !event ||
        event.runId !== runId ||
        event.type !== `${expected.kind}.recorded` ||
        !event.executionPayloadRef
      )
        throw unavailable();
      const [restored] = await executionEvents([event], this.execution);
      if (
        !restored ||
        (restored.type !== "continuation.recorded" && restored.type !== "revision.recorded") ||
        !restored.payload.entry
      )
        throw unavailable();
      return restored;
    };
    const before = await authenticate();
    await this.publicEvents.synchronizeJournal(runId, expected);
    // Fail closed if either the immutable marker or current key/material changed while
    // syncing. This is not authority to recover a missing marker from private records.
    if (!isDeepStrictEqual(before, await authenticate())) throw unavailable();
  }

  /** Only journal adapters under the run fence may publish an authoritative acceptance marker. */
  async appendDurableUnique(input: OrreryEventInput, options: DurableEventAppend): Promise<OrreryEvent> {
    if (!this.publicEvents.appendDurableUnique)
      throw new OrreryError("NOT_SUPPORTED", "this event store has no durable journal publication");
    if (input.type !== "revision.recorded" && input.type !== "continuation.recorded")
      throw new OrreryError("NOT_SUPPORTED", "durable journal publication requires a journal event");
    const inputs = await this.execution.getInputs(input.runId);
    if (!inputs || !input.payload.entry) throw unavailable();
    await this.requireSafeLegacy(input.runId);
    await this.requireIntegrity(input.runId);
    const executionPayloadRef = randomUUID();
    await this.execution.putPayload(executionPayloadRef, input);
    const { entry: _entry, ...metadata } = input.payload;
    return this.publicEvents.appendDurableUnique(
      { ...input, payload: publicActors(metadata), executionPayloadRef } as OrreryEventInput,
      {
        ...options,
        equivalent: async (existing) => {
          if (!existing.executionPayloadRef || existing.type !== input.type) return false;
          const [restored] = await executionEvents([existing], this.execution);
          return restored !== undefined && (await options.equivalent(restored));
        },
      },
    );
  }

  async append(input: OrreryEventInput): Promise<OrreryEvent> {
    const inputs = await this.execution.getInputs(input.runId);
    if (
      input.type === "revision.recorded" ||
      input.type === "continuation.recorded" ||
      (input.type === "agent.permission" &&
        (input.payload.scopedApprovalRef !== undefined || input.payload.entry !== undefined))
    ) {
      // Journal and explicit scoped Save material are always private, including non-sensitive runs.
      // Runtime boundary setup must promote inputs through the existing protected store.
      if (!inputs || !input.payload.entry) throw unavailable();
      if (input.type === "agent.permission" && !input.payload.scopedApprovalRef) throw unavailable();
      const executionPayloadRef = randomUUID();
      await this.execution.putPayload(executionPayloadRef, input);
      const { entry: _entry, ...metadata } = input.payload;
      // The shared permission API accepts free-form metadata, even though the current
      // scoped producer uses fixed text. Neither strings nor UUID-shaped caller refs
      // are disclosure authority. Keep their original values in the encrypted payload.
      const publicMetadata =
        input.type === "agent.permission" ? redactExecutionValue(metadata, inputs.secrets) : metadata;
      // The step, its session and the policy's own record are this daemon's, as for any other permission.
      if (input.type === "agent.permission") keep(publicMetadata, metadata, ["stepRunId", "sessionId", "rule"]);
      return this.publicEvents.append({
        ...input,
        payload: publicActors(publicMetadata),
        executionPayloadRef,
      } as OrreryEventInput);
    }
    if (!inputs) {
      if (!this.publicOnlyRuns.has(input.runId)) {
        await this.requireSafeLegacy(input.runId, creationOf(input));
        const first =
          input.type === "run.created" ? input : (await this.publicEvents.readRange(input.runId, { limit: 1 }))[0];
        const latest = (
          await this.publicEvents.readRange(input.runId, { before: Number.MAX_SAFE_INTEGER, limit: 1 })
        )[0];
        if ((first?.type === "run.created" && first.payload.executionInputsStored) || latest?.executionPayloadRef)
          throw unavailable();
        if (this.publicOnlyRuns.size >= 256) this.publicOnlyRuns.clear();
        this.publicOnlyRuns.add(input.runId);
      }
      // No sealed record here: nothing reads a credential back from a public-only run's log.
      return this.publicEvents.append({ ...input, payload: publicActors(input.payload) } as OrreryEventInput);
    }
    this.publicOnlyRuns.delete(input.runId);
    const previous = (await this.publicEvents.readRange(input.runId, { before: Number.MAX_SAFE_INTEGER, limit: 1 }))[0];
    // Every overlay there is was read with the inputs above.
    if (previous?.executionPayloadRef)
      await this.checkPayload(input.runId, previous.executionPayloadRef, previous.type);
    const payload = redactExecutionValue(input.payload, inputs.secrets);
    // Structural identifiers, enum tags and counters are runtime metadata, not free-form
    // values. Coincidental matches (a secret of "a", true or 1) must not corrupt replay.
    const original = input.payload as Record<string, unknown>;
    const publicPayload = payload as Record<string, unknown>;
    for (const key of [
      "actor",
      "workflowId",
      "workflowVersion",
      // Provenance is schema-limited metadata with all input values already withheld.
      "provenance",
      "requestId",
      "workItemId",
      "parentRunId",
      "parentStepRunId",
      "stepRunId",
      "nodeId",
      "nodeType",
      "childRunId",
      "agentId",
      "hostId",
      "sessionId",
      "artifactId",
      "artifactIds",
      "inputArtifactIds",
      "attempt",
      "iteration",
      "followUp",
      "durationMs",
      "willRetry",
      "resumed",
      "workflowStored",
      "executionInputsStored",
      "outcome",
      "status",
      "choice",
    ])
      if (Object.hasOwn(original, key)) publicPayload[key] = original[key];
    keep(publicPayload, original, STRUCTURE[input.type] ?? []);
    if (Object.hasOwn(original, "actor")) publicPayload.actor = publicActors(original).actor;
    for (const key of ["context", "raw", "item"])
      if (Object.hasOwn(original, key)) publicPayload[key] = redactExecutionValue(original[key], inputs.secrets, true);
    if (original.error && publicPayload.error) {
      const error = original.error as Record<string, unknown>;
      const publicError = publicPayload.error as Record<string, unknown>;
      publicError.code = error.code;
      if (error.details) publicError.details = redactExecutionValue(error.details, inputs.secrets, true);
    }
    if (input.type === "human.requested") {
      publicPayload.kind = input.payload.kind;
      // Only the typed runtime identity is structural. Never restore arbitrary
      // context (including context.liveDecision) or extra properties from this object.
      if (input.payload.liveDecision)
        publicPayload.liveDecision = HumanInputLiveIdentitySchema.parse(input.payload.liveDecision);
      if (input.payload.agent) publicPayload.agent = input.payload.agent;
      const options = publicPayload.options as Record<string, unknown>[];
      input.payload.options.forEach((option, index) => {
        options[index]!.id = option.id;
        if (option.destructive !== undefined) options[index]!.destructive = option.destructive;
      });
    }
    if (input.type === "human.answered") {
      const requests = await this.publicEvents.readTypes(input.runId, ["human.requested"]);
      const matching = requests.findLast(
        (event) => event.type === "human.requested" && event.payload.requestId === input.payload.requestId,
      );
      if (
        matching?.type === "human.requested" &&
        matching.payload.options.some((option) => option.id === input.payload.answer)
      )
        publicPayload.answer = input.payload.answer;
    }
    if (input.type === "branch.skipped") publicPayload.reason = input.payload.reason;
    if (input.type === "branch.skipped" || input.type === "child.spawned") keepBranch(publicPayload, input.payload);
    if (input.type === "step.waiting" && WAITS_NAMING_IDS.has(input.payload.on))
      keep(publicPayload, input.payload, ["detail"]);
    // Side-effect evidence and decisions (#357) are schema-limited enum tags; the note stays redacted.
    if (input.type === "step.failed" && input.payload.effect === "none") publicPayload.effect = "none";
    if (input.type === "step.effect.reviewed")
      publicPayload.decision = EffectReviewDecisionSchema.parse(input.payload.decision);
    if (input.type === "step.completed") {
      const result = publicPayload.result as Record<string, unknown>;
      if (input.payload.result.outcome) result.outcome = input.payload.result.outcome;
      result.artifactIds = input.payload.result.artifactIds;
      if (input.payload.result.choice !== undefined) result.choice = input.payload.result.choice;
      result.data = redactExecutionValue(input.payload.result.data, inputs.secrets, true);
    }
    if (input.type === "artifact.recorded") {
      const artifact = publicPayload.artifact as Record<string, unknown>;
      keep(artifact, input.payload.artifact, ARTIFACT_STRUCTURE);
      artifact.data = redactExecutionValue(input.payload.artifact.data, inputs.secrets, true);
    }
    if (input.type === "agent.update") {
      const update = publicPayload.update as Record<string, unknown>;
      for (const field of ["args", "result"] as const)
        if (input.payload.update[field])
          (update[field] as Record<string, unknown>).length = input.payload.update[field].length;
      keep(update, input.payload.update, ["kind", "toolCallId", "status", "toolKind", "cost", "tokens"]);
      input.payload.update.planEntries?.forEach((entry, i) =>
        keep((update.planEntries as object[])[i], entry, ["status", "priority"]),
      );
      // Of stored media (#2536) only the agent's name for it, and of one left out the sentence, are text.
      input.payload.update.media?.forEach(({ id, mediaType, size, contentHash }, i) =>
        Object.assign((update.media as object[])[i]!, { id, mediaType, size, contentHash }),
      );
      input.payload.update.mediaOmitted?.forEach(({ reason }, i) =>
        Object.assign((update.mediaOmitted as object[])[i]!, { reason }),
      );
    }
    if (input.type === "step.files.restored") {
      const { files, notRestored } = publicPayload as Record<string, object[]>;
      input.payload.files.forEach((file, i) => keep(files![i], file, ["status"]));
      input.payload.notRestored.forEach((call, i) => keep(notRestored![i], call, ["toolCallId"]));
    }
    if (input.type === "agent.turn.started" && inputs.sensitiveNames.length)
      // A rendered prompt can hold a sensitive value transformed (a YAML-formatted object,
      // function output) or cut by the preview bound, which literal scrubbing cannot see.
      // The digest still identifies the exact prompt; the encrypted original keeps the text.
      publicPayload.promptPreview = "[REDACTED]";
    if (input.type === "run.created") {
      const workspace = publicPayload.workspace as Record<string, unknown>;
      workspace.hostId = input.payload.workspace.hostId;
      if (input.payload.workspace.provider !== undefined) workspace.provider = input.payload.workspace.provider;
      if (input.payload.workspace.rootProvisioning)
        keep(workspace.rootProvisioning, input.payload.workspace.rootProvisioning, [
          "runId",
          "baseCommit",
          "refObject",
        ]);
      // A run can be handed this daemon's own id of its admission as a sensitive value. It stays hidden then.
      for (const id of ["requestAdmissionId", "directAdmissionId"])
        if (publicPayload[id] !== "[REDACTED]") keep(publicPayload, input.payload, [id]);
      // Which action a caller names is its own word, until this daemon has found it in its own thread.
      const { coordinator, oneOff } = input.payload;
      if (coordinator)
        keep(publicPayload.coordinator, coordinator, [
          "workspaceId",
          "threadId",
          "attribution",
          ...(coordinator.attribution === "verified" ? ["actionId"] : []),
        ]);
      if (oneOff) keep(publicPayload.oneOff, oneOff, ["graphRevision"]);
      // launchProvenance copies vars.itemWorkflow as the dispatch default. When that input is
      // sensitive its value is withheld; an explicit override is a selection and stays visible.
      const item = input.payload.provenance?.itemWorkflow;
      if (item && item.source !== "run.overrides.itemWorkflow" && inputs.sensitiveNames.includes("itemWorkflow"))
        publicPayload.provenance = { ...input.payload.provenance, itemWorkflow: { ...item, value: "[REDACTED]" } };
    }
    if (input.type === "step.scheduled" && input.payload.viaEdge) {
      const viaEdge = publicPayload.viaEdge as Record<string, unknown>;
      viaEdge.from = input.payload.viaEdge.from;
    }
    if (input.type === "vars.set") publicPayload.vars = publicInputVars({ ...inputs, vars: input.payload.vars });
    if (input.type === "run.created" && input.payload.checkpoint) {
      // A checkpoint attempt's seed (#357): its identities, routing results and artifact records
      // are structural, as in step.completed and artifact.recorded; data and vars are not.
      const checkpoint = input.payload.checkpoint;
      const publicCheckpoint = publicPayload.checkpoint as Record<string, unknown>;
      publicCheckpoint.runId = checkpoint.runId;
      publicCheckpoint.stepRunId = checkpoint.stepRunId;
      const steps = publicCheckpoint.steps as Record<string, unknown>[];
      checkpoint.steps.forEach((step, index) => {
        const target = steps[index]!;
        for (const key of ["stepRunId", "from", "nodeId", "nodeType", "attempt", "iteration", "completedAt"] as const)
          if (Object.hasOwn(step, key)) target[key] = structuredClone(step[key]);
        const result = target.result as Record<string, unknown>;
        result.artifactIds = [...step.result.artifactIds];
        if (step.result.outcome) result.outcome = step.result.outcome;
        if (step.result.choice !== undefined) result.choice = step.result.choice;
        result.data = redactExecutionValue(step.result.data, inputs.secrets, true);
        const children = target.children as Record<string, unknown>[];
        step.children.forEach((child, at) => {
          for (const key of ["runId", "workItemId", "resumed", "status", "outcome"] as const)
            if (Object.hasOwn(child, key)) children[at]![key] = child[key];
          keepBranch(children[at], child);
        });
      });
      const artifacts = publicCheckpoint.artifacts as Record<string, unknown>[];
      checkpoint.artifacts.forEach((artifact, index) => {
        const target = artifacts[index]!;
        keep(target, artifact, ARTIFACT_STRUCTURE);
        target.data = redactExecutionValue(artifact.data, inputs.secrets, true);
      });
      publicCheckpoint.vars = publicInputVars({ ...inputs, vars: checkpoint.vars });
    }
    if (input.type === "run.created")
      Object.assign(payload, { vars: publicInputVars(inputs), executionInputsStored: true });
    // A delegated run's stated origin (#883) is redacted like any value. One that a secret
    // touched is left off the public projection whole (it would no longer be canonical ids);
    // the encrypted original keeps it for replay.
    if (
      input.type === "run.created" &&
      input.payload.origin &&
      !isDeepStrictEqual(publicPayload.origin, input.payload.origin)
    )
      delete publicPayload.origin;
    // A future field must fail closed rather than persist a projection that readers cannot parse.
    if (!OrreryEventSchema.safeParse({ ...input, payload, id: "projection", seq: 0, at: "projection" }).success)
      throw new OrreryError("RUN_STATE", "sensitive event projection could not be represented safely");
    const executionPayloadRef = randomUUID();
    await this.execution.putPayload(executionPayloadRef, input);
    return this.publicEvents.append({ ...input, payload, executionPayloadRef } as OrreryEventInput);
  }
  async read(runId: string): Promise<OrreryEvent[]> {
    await this.requireSafeLegacy(runId);
    await this.requireIntegrity(runId);
    return this.publicEvents.read(runId);
  }
  async readTypes(runId: string, types: readonly OrreryEvent["type"][]): Promise<OrreryEvent[]> {
    await this.requireSafeLegacy(runId);
    await this.requireIntegrity(runId);
    return this.publicEvents.readTypes(runId, types);
  }
  async readRange(runId: string, range?: EventRange): Promise<OrreryEvent[]> {
    await this.requireSafeLegacy(runId);
    await this.requireIntegrity(runId);
    return this.publicEvents.readRange(runId, range);
  }
  lastSeq(runId: string): Promise<number | undefined> {
    return this.publicEvents.lastSeq(runId);
  }
  /**
   * The public log's: a run's private records are written before the event that names them. Who asks
   * may go on with what it read before, so the run is refused here as a read of it would be: its
   * private records are looked at each time, and only the log is not read again.
   */
  async revision(runId: string): Promise<string | undefined> {
    const revision = await this.publicEvents.revision?.(runId);
    if (revision === undefined) return undefined;
    const ends = (id: string) =>
      this.ends.get(id, async () => ({ ...endsOf(undefined, await this.last(id)), created: await this.creation(id) }));
    await this.requireSafeLegacy(runId, undefined, async (id) => (await ends(id)).created);
    await this.requireIntegrity(runId, await ends(runId));
    return revision;
  }
  listRuns(): Promise<string[]> {
    return this.publicEvents.listRuns();
  }
  subscribe(listener: EventListener, filter?: EventFilter): () => void {
    return this.publicEvents.subscribe(listener, filter);
  }
}

/** Only the interpreter calls this. Public readers and subscriptions always use the public log. */
export async function executionEvents(events: OrreryEvent[], execution: ExecutionStore): Promise<OrreryEvent[]> {
  const references = events.flatMap((event) =>
    event.executionPayloadRef ? [{ runId: event.runId, ref: event.executionPayloadRef, type: event.type }] : [],
  );
  const payloads = execution.getPayloads
    ? await execution.getPayloads(references)
    : await Promise.all(references.map(({ runId, ref, type }) => execution.getPayload(runId, ref, type)));
  if (payloads.length !== references.length) throw unavailable();
  let index = 0;
  return events.map((event) => {
    if (!event.executionPayloadRef) return event;
    const restored = OrreryEventSchema.safeParse({ ...event, payload: payloads[index++] });
    if (!restored.success) throw unavailable();
    return restored.data;
  });
}
