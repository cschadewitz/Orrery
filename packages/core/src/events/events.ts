/**
 * The event log is Orrery's source of truth. Every state change in a run is an
 * appended, immutable event; run state is a projection (reduce.ts). This makes
 * runs resumable after a crash, auditable ("which artifact did the reviewer
 * actually see?"), and streamable to UIs or upstream ACP clients.
 */
import { RunProvenanceSchema } from "../model/run-provenance.js";

import { z } from "zod";
import { AgentOwnMemoryRecordSchema } from "../model/agent-own-memory.js";
import { HOOK_RAN_HOOKS_PER_GATE, HookRanPayloadSchema, HookStricterEntrySchema } from "./hook-ran.js";
import { ArtifactSchema } from "../model/artifact.js";
import { AgentMediaOmittedSchema, AgentMediaSchema } from "../model/agent-media.js";
import { ActorViaSchema } from "../model/actor-via.js";
import { RunOneOffSchema, RunTurnLimitSchema } from "../model/one-off.js";
import {
  BranchSkipReasonSchema,
  DryRunSchema,
  EvalTrialSchema,
  EffectReviewDecisionSchema,
  ErrorInfoSchema,
  FileCheckpointSchema,
  FileDigestSchema,
  FileRestoreSchema,
  GateOptionSchema,
  HumanInputLiveIdentitySchema,
  RunOutcomeSchema,
  RunCheckpointSchema,
  RunOriginSchema,
  RunCoordinatorSchema,
  RunCollaborationSchema,
  RunActorSchema,
  RunOverridesSchema,
  RunStatusSchema,
  StepResultSchema,
  WorkspaceSchema,
  type RunActor,
} from "../model/run.js";

/** Safe stable correlation for atomic journal publication; never a client retry key. */
export const EventJournalCorrelationSchema = z.strictObject({
  kind: z.enum(["continuation", "revision"]),
  id: z.string().min(1).max(128),
  revision: z.number().int().nonnegative(),
});
export type EventJournalCorrelation = z.infer<typeof EventJournalCorrelationSchema>;

const base = <T extends string, P extends z.ZodTypeAny>(type: T, payload: P) =>
  z.object({
    id: z.string(),
    /** Per-run monotonic sequence number, assigned by the event store. */
    seq: z.number().int().nonnegative(),
    runId: z.string(),
    at: z.string(),
    type: z.literal(type),
    payload,
    /** Opaque reference to a private authoritative payload; never a public retrieval capability. */
    executionPayloadRef: z.string().optional(),
    journal: EventJournalCorrelationSchema.optional(),
  });

/** Verified server-side actor; never accepted from workflow vars or caller-supplied RPC fields. */
export const MutationActorSchema = z.object({
  principalId: z.string(),
  credentialId: z.string().optional(),
  /**
   * Set only by the daemon itself: its coordinator execution path (#1885: the thread and action it ran
   * for), or an `orrery` hook's call (#1943: the hook and delivery; `ActorViaSchema`).
   */
  via: ActorViaSchema.optional(),
});
export type MutationActor = z.infer<typeof MutationActorSchema>;

/**
 * The public form of a verified actor (#365): its principal id only. The credential that
 * authenticated the call stays in the sealed execution record, where resume and admission
 * checks need it; a reader of the public log learns who, never which credential.
 */
export function publicActor(actor: MutationActor): RunActor {
  return { principalId: actor.principalId, ...(actor.via ? { via: { ...actor.via } } : {}) };
}

/**
 * A payload as the public log and every public view of it show it (#365): a top-level `actor`
 * and a journal `decision.actor` keep their principal id only. Returns the same object when
 * there is nothing to scrub. Appends apply it before writing; readers that disclose events
 * apply it again, because logs written before #365 still hold credential ids on disk.
 */
export function publicActors<P>(payload: P): P {
  if (!payload || typeof payload !== "object") return payload;
  const record = payload as Record<string, unknown>;
  const decision = record.decision;
  const decided =
    decision && typeof decision === "object"
      ? MutationActorSchema.safeParse((decision as { actor?: unknown }).actor)
      : undefined;
  const actor = "actor" in record ? MutationActorSchema.safeParse(record.actor) : undefined;
  const scrubActor = actor?.success && Object.keys(actor.data).length > 1 ? actor.data : undefined;
  const scrubDecision = decided?.success && Object.keys(decided.data).length > 1 ? decided.data : undefined;
  if (!scrubActor && !scrubDecision) return payload;
  return {
    ...record,
    ...(scrubActor ? { actor: publicActor(scrubActor) } : {}),
    ...(scrubDecision
      ? { decision: { ...(decision as Record<string, unknown>), actor: publicActor(scrubDecision) } }
      : {}),
  } as P;
}

/** An event as a public reader receives it: `publicActors` applied to its payload (#365). */
export function publicEvent<E extends { payload: unknown }>(event: E): E {
  const payload = publicActors(event.payload);
  return payload === event.payload ? event : { ...event, payload };
}

/**
 * The most characters of one tool call body - its args, or its result - that go
 * into the event log. A tool that reads a 48,000-character file must not put the
 * file in the log: the log is replayed in full on every read of a run, and it is
 * the same bound #158 puts on a rendered line.
 */
/** The longest mark label and line an agent may leave (#1401). */
export const MEMORY_MARK_LABEL_CHARS = 80;
export const MEMORY_MARK_LINE_CHARS = 300;

export const TOOL_BODY_MAX_CHARS = 2_000;

/**
 * One side of a tool call as stored: the args the agent sent, or the result it
 * got back, JSON-encoded and capped at `TOOL_BODY_MAX_CHARS`.
 *
 * `length` is the length the body had *before* the cap, so a reader can say
 * "this was 48,000 characters, you are seeing 2,000" without guessing and
 * without the answer drifting if the cap is ever changed. When nothing was
 * dropped, `length === text.length`; `toolBodyTruncated` is that comparison.
 */
export const ToolCallBodySchema = z.object({
  text: z.string(),
  length: z.number().int().nonnegative(),
});
export type ToolCallBody = z.infer<typeof ToolCallBodySchema>;

/** True when `text` is a prefix of a longer body and `length` says how much longer. */
export function toolBodyTruncated(body: ToolCallBody): boolean {
  return body.length > body.text.length;
}

/**
 * Cap a tool call body for the log. Emitters call this; readers never do, so
 * what is on disk is what was decided at write time and replay is deterministic.
 *
 * Nothing to store - absent, null, empty, or a value JSON cannot encode (a
 * cycle, a BigInt) - is `undefined`, which is a tool call row with nothing to
 * expand rather than an empty one.
 */
export function toolCallBody(value: unknown, max: number = TOOL_BODY_MAX_CHARS): ToolCallBody | undefined {
  if (value === undefined || value === null) return undefined;
  let text: string;
  if (typeof value === "string") text = value;
  else {
    try {
      const encoded = JSON.stringify(value);
      if (encoded === undefined) return undefined;
      text = encoded;
    } catch {
      return undefined;
    }
  }
  if (!text.length) return undefined;
  return { text: text.length > max ? text.slice(0, max) : text, length: text.length };
}

const TokenCount = z.number().int().nonnegative().max(Number.MAX_SAFE_INTEGER);

/** The model tokens an agent says its session has used so far (#345): running totals, by kind. */
export const AgentTokensSchema = z.object({
  /** Every input token, those read from and written to a cache included. */
  input: TokenCount,
  /** The part of `input` read from the provider's cache. */
  cachedInput: TokenCount,
  /** The part of `input` written to it. Absent from an agent that does not say. */
  cacheWrite: TokenCount.optional(),
  output: TokenCount,
  /** The session did work these totals leave out, so they are a lower bound. */
  partial: z.literal(true).optional(),
});
export type AgentTokens = z.infer<typeof AgentTokensSchema>;

/** Compact, storage-friendly form of an ACP session update. */
export const AgentUpdateSummarySchema = z.object({
  kind: z.string(), // ACP sessionUpdate discriminator
  text: z.string().optional(),
  toolCallId: z.string().optional(),
  title: z.string().optional(),
  toolKind: z.string().optional(),
  status: z.string().optional(),
  locations: z.array(z.string()).optional(),
  /** What the tool was called with. Absent on updates that are not tool calls, and on logs written before v0.4.0. */
  args: ToolCallBodySchema.optional(),
  /** What the tool came back with. Absent until the call reports a result. */
  result: ToolCallBodySchema.optional(),
  planEntries: z.array(z.object({ content: z.string(), status: z.string(), priority: z.string() })).optional(),
  /**
   * A `usage_update`'s cost (#1402): what the agent says its session has spent so far, an
   * estimate. Absent on other updates, from an agent that reports none, and on logs written
   * before v0.9.0.
   */
  cost: z.object({ amount: z.number().nonnegative().finite(), currency: z.string() }).optional(),
  /** A `usage_update`'s token totals (#345). Absent as `cost` is, and on logs written before v0.12.0. */
  tokens: AgentTokensSchema.optional(),
  /**
   * The pictures and recordings this update returned (#2536, protocol 2.194; incubating flag
   * `remote-files`), each kept in the store before this event was appended. Never their bytes.
   * Absent when there were none, with the flag off, and on logs written before it.
   */
  media: z.array(AgentMediaSchema).optional(),
  /** The ones that were not kept, and why. */
  mediaOmitted: z.array(AgentMediaOmittedSchema).optional(),
});
export type AgentUpdateSummary = z.infer<typeof AgentUpdateSummarySchema>;

export const OrreryEventSchema = z.discriminatedUnion("type", [
  base(
    "run.created",
    z.object({
      actor: MutationActorSchema.optional(),
      workflowId: z.string(),
      workflowVersion: z.string(),
      requestId: z.string().optional(),
      /** Server-owned recovery correlation, authenticated in the private creation payload. */
      requestAdmissionId: z.string().optional(),
      directAdmissionId: z.string().optional(),
      workItemId: z.string().optional(),
      parentRunId: z.string().optional(),
      parentStepRunId: z.string().optional(),
      workspace: WorkspaceSchema,
      vars: z.record(z.string(), z.unknown()),
      /** Selection overrides (#186). Absent in logs written before v0.6.0: no overrides. */
      overrides: RunOverridesSchema.optional(),
      provenance: RunProvenanceSchema.optional(),
      /**
       * The definition the run started on is in the workflow-version store under
       * `(workflowId's root, workflowVersion)` (#179), so a resume runs that and never the file
       * on disk. Absent on runs that predate versioning, which run on whatever file is current.
       */
      workflowStored: z.literal(true).optional(),
      /** Exact launch values require the private execution store; missing records fail closed. */
      executionInputsStored: z.literal(true).optional(),
      /** A checkpoint attempt (#357): the source, and the steps, artifacts and vars it reuses. */
      checkpoint: RunCheckpointSchema.optional(),
      /** A delegated run's parent workspace, run and step (#883, `runs.admit` `origin`). */
      origin: RunOriginSchema.optional(),
      /**
       * The coordinator thread and action the run was admitted through (#1893, `runs.admit` and the
       * operator commands' `coordinator`). A record, never authority.
       */
      coordinator: RunCoordinatorSchema.optional(),
      /**
       * The parent's collaboration group a delegated run joins (#376, `runs.admit` `collaboration`,
       * experimental `peer-collaboration`): what the delegation bridge on this daemon serves the run
       * for. A record, never a grant.
       */
      collaboration: RunCollaborationSchema.optional(),
      /** A dry run (#183): every event of this run is simulated. Children of a dry run carry it too. */
      dryRun: DryRunSchema.optional(),
      /** An eval trial (#2465): which one this run is. Children of a trial carry it too. */
      evalTrial: EvalTrialSchema.optional(),
      /** A one-off workflow's root run (#2444). Set only by the start path of its approved action. */
      oneOff: RunOneOffSchema.optional(),
      /** The most agent turns this run and the runs below it may take (#2443). Root runs only. */
      turnLimit: RunTurnLimitSchema.optional(),
    }),
  ),
  base("run.started", z.object({})),
  base("run.paused", z.object({ reason: z.string().optional() })),
  base("run.resumed", z.object({})),
  base("run.completed", z.object({ outcome: RunOutcomeSchema, message: z.string().optional() })),
  base("run.failed", z.object({ error: ErrorInfoSchema })),
  base(
    "run.cancelled",
    z.object({
      reason: z.string().optional(),
      actor: MutationActorSchema.optional(),
      /**
       * The retry journal operation of the keyed `operator.cancel` whose cancellation this event
       * records (#474), written with the event under the run's lease. A retry of that command
       * after a lost receipt finds its own cancellation by it instead of cancelling again.
       * Absent on every other cancellation; an older reader ignores it.
       */
      commandId: z.string().min(1).optional(),
    }),
  ),
  base("vars.set", z.object({ vars: z.record(z.string(), z.unknown()) })),

  base(
    "step.scheduled",
    z.object({
      stepRunId: z.string(),
      nodeId: z.string(),
      nodeType: z.string(),
      attempt: z.number().int().positive(),
      iteration: z.number().int().nonnegative().optional(),
      /** Edge that led here (for tracing). */
      viaEdge: z.object({ from: z.string(), label: z.string().optional() }).optional(),
    }),
  ),
  base("step.started", z.object({ stepRunId: z.string(), inputArtifactIds: z.array(z.string()).default([]) })),
  /**
   * Artifacts the step actually read, appended as they resolve (a step may resolve inputs more
   * than once). Ids accumulate into `StepRun.inputArtifactIds`; `step.started` cannot carry them
   * because inputs are resolved by the executor, after the step starts.
   */
  base("step.inputs", z.object({ stepRunId: z.string(), artifactIds: z.array(z.string()) })),
  base("step.waiting", z.object({ stepRunId: z.string(), on: z.string(), detail: z.string().optional() })),
  base("step.completed", z.object({ stepRunId: z.string(), result: StepResultSchema })),
  base(
    "step.failed",
    z.object({
      stepRunId: z.string(),
      error: ErrorInfoSchema,
      willRetry: z.boolean(),
      /** The executor stated this attempt did nothing outside Orrery (#357); see `StepRun.noEffect`. */
      effect: z.literal("none").optional(),
    }),
  ),
  base("step.cancelled", z.object({ stepRunId: z.string() })),
  base("step.skipped", z.object({ stepRunId: z.string(), reason: z.string() })),
  /**
   * An operator reviewed a step attempt that started, never reported an outcome and may have
   * acted outside Orrery (#357). Until one is recorded, nothing runs that step again on its own.
   */
  /**
   * Restoring an interrupted step's files to its file checkpoint (#1139), an operator's explicit
   * action, separate from its effect review. `started` is appended before Claude Code is asked,
   * naming the files it said it would put back; `restored` records how it ended. A `started`
   * with no `restored` after it is an outcome nobody knows, and no second restore follows it.
   */
  base(
    "step.files.restore.started",
    z.object({
      stepRunId: z.string(),
      checkpoint: FileCheckpointSchema,
      files: z.array(z.string()),
      actor: MutationActorSchema.optional(),
    }),
  ),
  base(
    "step.files.restored",
    FileRestoreSchema.extend({ stepRunId: z.string(), outcome: FileRestoreSchema.shape.outcome.exclude(["refused"]) }),
  ),
  base(
    "step.effect.reviewed",
    z.object({
      stepRunId: z.string(),
      decision: EffectReviewDecisionSchema,
      note: z.string().max(2000).optional(),
      actor: MutationActorSchema.optional(),
    }),
  ),

  base(
    "agent.session.opened",
    z.object({
      /** Conversation context only; loading never restores a pending tool approval. */
      continuity: z
        .object({
          mode: z.enum(["fresh", "loaded"]),
          reason: z.enum(["new", "load-supported", "load-unsupported", "load-failed"]),
        })
        .optional(),
      stepRunId: z.string(),
      sessionId: z.string(),
      agentId: z.string(),
      hostId: z.string(),
      cwd: z.string(),
      /**
       * The model the session runs on (#187): the run's selection as applied, or the agent's own
       * current model when the run selected none. Absent when neither is known, and on logs
       * written before v0.6.0.
       */
      model: z.string().optional(),
      /**
       * What Orrery did about the agent's own memory (#1399): present only for a session opened
       * with project memory on (experimental flag `project-memory`).
       */
      ownMemory: AgentOwnMemoryRecordSchema.optional(),
      /**
       * The agent's own id for this conversation (#1140), which a later fork of it names: only
       * for a session that can be forked (`driver: claude-agent-sdk`).
       */
      acpSessionId: z.string().optional(),
      /**
       * What this session branched (#1140): the step whose session it forked, that session, and
       * the transcript entry it kept history up to (absent: the source's whole history). `empty`:
       * the source step began with no history, so this session started fresh in its own workspace.
       */
      fork: z
        .object({
          fromStepRunId: z.string(),
          fromSessionId: z.string(),
          at: z.string().optional(),
          /** Which end of that step the fork kept history up to, as the workflow asked (#1140). */
          point: z.enum(["start", "end"]).optional(),
          empty: z.literal(true).optional(),
        })
        .optional(),
    }),
  ),
  base(
    "agent.turn.started",
    z.object({
      stepRunId: z.string(),
      sessionId: z.string(),
      promptHash: z.string(),
      promptPreview: z.string(),
      followUp: z.number().int().nonnegative(),
      /**
       * Where a fork of the session taken before this turn would branch (#1140): the last entry of
       * its transcript, or `null` when it had none yet. Only for a session that can be forked.
       */
      forkPoint: z.string().nullable().optional(),
      /**
       * Claude Code's file checkpoint this turn's message names (#1139): sent only to a session
       * that keeps them (`claudeCode.fileCheckpoints: on`), and recorded before the prompt is.
       */
      fileCheckpoint: FileCheckpointSchema.optional(),
      /**
       * What project memory gave this turn (#1396): the entries' ids and revisions and the
       * brief's hash, never its text. Present only for a turn with project memory on (incubating
       * flag `project-memory`) and a brief to give.
       */
      memory: z
        .object({
          entries: z.array(z.object({ id: z.string(), revision: z.string() })),
          hash: z.string(),
          /** The brief's size in UTF-8 bytes (#1400); absent on turns recorded before it. */
          bytes: z.number().int().nonnegative().optional(),
        })
        .optional(),
      /**
       * Context `prompt.pre` gates appended to this turn's prompt (#1940, protocol 2.131; incubating
       * flag `hooks`): one entry per labelled block, in the order appended, naming the gate (a
       * hook's or a plugin gate's id) and the block's size in UTF-8 bytes, label included. Ids and
       * counts only, never the text; the bytes are part of the prompt this turn sent (its
       * `promptHash` covers them). Absent when no gate added any.
       */
      hookContext: z
        .array(
          z.object({
            gate: z.string().max(64),
            bytes: z.number().int().nonnegative(),
          }),
        )
        .max(HOOK_RAN_HOOKS_PER_GATE * 2)
        .optional(),
    }),
  ),
  base("agent.update", z.object({ stepRunId: z.string(), sessionId: z.string(), update: AgentUpdateSummarySchema })),
  /**
   * A file Claude's edit tools were about to change (`before`) or had changed (`after`), with its
   * content's digest as Orrery read it then (#1139). Recorded for a session that keeps file
   * checkpoints, before the edit is let go and before the result reaches Claude, so a restore
   * can tell Claude's last edit of a file from a later change by somebody else.
   */
  base(
    "agent.file.observed",
    z.object({
      stepRunId: z.string(),
      sessionId: z.string(),
      toolCallId: z.string(),
      phase: z.enum(["before", "after"]),
      path: z.string(),
      digest: FileDigestSchema,
    }),
  ),
  /**
   * A person steered a running agent session (#1144, #1181): a live control on a Claude Agent
   * SDK or Codex app-server session. `record` is Orrery's own line for what changed; nothing in it is the agent's text.
   * `actor` is the verified principal, never a credential.
   */
  base(
    "agent.session.controlled",
    z.object({
      stepRunId: z.string(),
      sessionId: z.string(),
      control: z.enum(["model", "permission-mode", "stop-task", "mcp-reconnect", "mcp-enabled", "effort", "steer"]),
      record: z.string().max(400),
      actor: RunActorSchema.optional(),
      /**
       * The route the control came by, when not a client's own `runs.controlSession` (#1887):
       * `operator` (`operator.controlSession`) or `coordinator` (that method, called for the
       * coordinator on its approver's authority). `actor` is then the approver. Never the words.
       */
      route: z.enum(["operator", "coordinator"]).optional(),
      /**
       * A person's words the step's live delivery held for its next prompt (#1888, protocol 2.162;
       * incubating flag `coordinator`): `held` on the steer that queued them, then at most one later
       * event for the same `actor` saying how they came out: `sent` (the prompt that carried them
       * was answered), `unconfirmed` (that prompt was interrupted after it may have reached the
       * agent), or `dropped` (no prompt sent them before the step let go of its session; nothing
       * carries into another step). Absent on every other control, and on a steer the route took
       * or held itself.
       */
      guidance: z.enum(["held", "sent", "unconfirmed", "dropped"]).optional(),
    }),
  ),
  /**
   * A mark an agent left on the record with `memory_mark` (#1401, protocol 2.16; experimental flag
   * `project-memory`): L0, read by consolidation and never by a brief. Agent output, so
   * untrusted: bounded, and redacted like the rest of the run log.
   */
  base(
    "agent.memory.marked",
    z.object({
      stepRunId: z.string(),
      sessionId: z.string(),
      label: z.string().max(MEMORY_MARK_LABEL_CHARS),
      line: z.string().max(MEMORY_MARK_LINE_CHARS).optional(),
    }),
  ),
  /**
   * Peer messages handed to a step's agent (#376; experimental flag `peer-collaboration`): by a
   * checkpoint block before a prompt, an inbox turn, or a steer into the running turn (#1854). Ids,
   * counts and the mode only, never a body: the mailbox journal holds those.
   */
  base(
    "agent.peer.delivered",
    z.object({
      stepRunId: z.string(),
      sessionId: z.string(),
      participantId: z.string(),
      mode: z.enum(["prompt", "inbox-turn", "steer"]),
      messageIds: z.array(z.string()).max(64),
      /** How many were possibly repeats of an earlier handover. */
      redeliveries: z.number().int().min(0),
    }),
  ),
  base(
    "agent.permission",
    z.object({
      stepRunId: z.string(),
      sessionId: z.string(),
      toolCallId: z.string().optional(),
      title: z.string(),
      decision: z.string(),
      /** The role subagent that made the call (#1141), when one of the step's roles did. */
      subagent: z.string().optional(),
      /**
       * What decided it (#702): the basis, and for a rule its layer and its index in that
       * layer. Absent on events written before this existed and where the policy was not
       * consulted. It deliberately has no sidecar revision: a digest of the whole permission
       * file in an ordinary event would reach every reader and export of the run log and could
       * correlate a workspace's policy across runs (#702 review). Parsing drops one if a
       * writer sends it, so the public log never keeps it.
       */
      rule: z
        .object({
          basis: z.enum(["protected", "rule", "default", "command-restricted", "unverified-identity", "judged"]),
          layer: z.enum(["config", "sidecar", "default"]).optional(),
          index: z.number().int().nonnegative().optional(),
          file: z.number().int().nonnegative().optional(),
          capped: z.boolean().optional(),
          /** What the judged lane said, when it looked (#702): never the rule's content digest. */
          judge: z
            .object({
              verdict: z.string(),
              ruleId: z.string().optional(),
              reasonCode: z.string().optional(),
              judgeConfigRef: z.string().optional(),
              /** The experimental class asked about (#701): absent for a read or search. */
              kind: z
                .enum(["edit", "mcp", "command", "network", "outsidePath", "plan", "elicitation", "prompt"])
                .optional(),
              /** A command verdict: a recommendation shown to the person, never an allow. */
              advisory: z.boolean().optional(),
            })
            .optional(),
          /**
           * The hooks that made this decision stricter, and what each said (#1938, protocol 2.131;
           * experimental flag `hooks`). Ids and the decision only, never a reason a hook wrote.
           */
          hooks: z.array(HookStricterEntrySchema).min(1).max(HOOK_RAN_HOOKS_PER_GATE).optional(),
        })
        .optional(),
      /** Explicit standing-rule Save acceptance; protected entry is never public or a callback answer. */
      scopedApprovalRef: z.string().optional(),
      entry: z.record(z.string(), z.unknown()).optional(),
    }),
  ),
  /**
   * Orrery's own file executor authorized one `fs/*` operation (#703), made durable before its
   * I/O may start. `operationId` pairs it with `agent.fs.completed`; an authorization with no
   * outcome is execution-unknown (`ownedFsExecutions`). The file is named only by a bounded,
   * root-relative `display` reference: the absolute and resolved paths are not recorded.
   */
  base(
    "agent.fs.authorized",
    z.object({
      stepRunId: z.string(),
      sessionId: z.string(),
      turnId: z.string(),
      operationId: z.string(),
      access: z.enum(["read", "write"]),
      display: z.string().max(200),
      linked: z.literal(true).optional(),
      /**
       * How the I/O is carried out: `bound` to the checked file or directory, `compatibility`
       * (a new file the strict path cannot bind; best effort, outside the guarantee), or
       * `unbound` (a remote host: SFTP path checks, or compared as written; best effort, never
       * proof of containment, `ownedFsIoProvesTarget`).
       */
      io: z.enum(["bound", "compatibility", "unbound"]),
      decision: z.string(),
      rule: z
        .object({
          basis: z.enum(["protected", "rule", "default", "command-restricted", "unverified-identity", "judged"]),
          layer: z.enum(["config", "sidecar", "default"]).optional(),
          index: z.number().int().nonnegative().optional(),
          file: z.number().int().nonnegative().optional(),
          capped: z.boolean().optional(),
          /**
           * A read a plain-language rule allowed (#701, decision `judged`): the judge's verdict and the rule by its
           * id, as on `agent.permission`. Never the rule's revision (a content digest).
           */
          judge: z
            .object({
              verdict: z.string(),
              ruleId: z.string().optional(),
              reasonCode: z.string().optional(),
              judgeConfigRef: z.string().optional(),
            })
            .optional(),
        })
        .optional(),
    }),
  ),
  /**
   * What happened to an authorized `fs/*` operation (#703), for the same step, session and
   * turn as its authorization: `not-dispatched` when a check after the record refused it,
   * `effect-unknown` when a write failed after it may have changed the file.
   */
  base(
    "agent.fs.completed",
    z.object({
      stepRunId: z.string(),
      sessionId: z.string(),
      turnId: z.string(),
      operationId: z.string(),
      outcome: z.enum(["completed", "failed", "not-dispatched", "effect-unknown"]),
    }),
  ),
  base(
    "agent.turn.completed",
    z.object({
      stepRunId: z.string(),
      sessionId: z.string(),
      stopReason: z.string(),
      durationMs: z.number(),
      /** The transcript entry this turn ended at (#1140): only for a session that can be forked. */
      forkPoint: z.string().optional(),
    }),
  ),
  base(
    "agent.session.closed",
    z.object({ stepRunId: z.string(), sessionId: z.string(), error: ErrorInfoSchema.optional() }),
  ),

  /**
   * One hook ran, or was skipped, for an event in this run (#1938, protocol 2.131; experimental flag
   * `hooks`). Fixed codes and ids only (`hook-ran.ts`); withheld from a client reading events in
   * 2.130 or earlier (`EVENT_TYPES_SINCE`), keeping cursors.
   */
  base("hook.ran", HookRanPayloadSchema),

  base("artifact.recorded", z.object({ stepRunId: z.string(), artifact: ArtifactSchema })),
  base(
    "artifact.rejected",
    z.object({ stepRunId: z.string(), kind: z.string(), path: z.string(), reason: z.string() }),
  ),

  /** Planning signals the artifact carried that the plan refused; the run keeps going without them. */
  base(
    "plan.signals.rejected",
    z.object({ stepRunId: z.string(), artifactId: z.string(), issues: z.array(z.string()) }),
  ),

  base(
    "decision.resolved",
    z.object({ stepRunId: z.string(), choice: z.string(), source: z.string(), raw: z.unknown().optional() }),
  ),
  base(
    "loop.iteration",
    z.object({
      stepRunId: z.string(),
      iteration: z.number().int().nonnegative(),
      childRunId: z.string().optional(),
      item: z.unknown().optional(),
    }),
  ),
  base(
    "child.spawned",
    z.object({
      stepRunId: z.string(),
      childRunId: z.string(),
      branch: z.string().optional(),
      workItemId: z.string().optional(),
      resumed: z.boolean().optional(),
    }),
  ),
  base(
    "child.finished",
    z.object({
      stepRunId: z.string(),
      childRunId: z.string(),
      status: RunStatusSchema,
      outcome: RunOutcomeSchema.optional(),
    }),
  ),
  /** A fan-out branch that never became a child run (unmet dependency, or a sibling settled the join). */
  base(
    "branch.skipped",
    z.object({
      stepRunId: z.string(),
      branch: z.string(),
      reason: BranchSkipReasonSchema,
      workItemId: z.string().optional(),
    }),
  ),

  base(
    "human.requested",
    z.object({
      stepRunId: z.string(),
      requestId: z.string(),
      kind: z.enum(["decision", "permission", "question"]),
      question: z.string(),
      /**
       * `human.answered.answer` carries the chosen option's `id`. A log written before
       * v0.4.0 holds bare strings here and `GateOptionSchema` reads each one as
       * `{ id: s, label: s }`, so those answers still match - see `toGateOption`.
       */
      options: z.array(GateOptionSchema).default([]),
      /**
       * The agent whose turn this ask is holding open, when one is (#248). A `permission`
       * always has one; a workflow `decision` or `question` has none, and the absence is
       * the answer rather than a gap.
       *
       * It is recorded here as well as derivable from `agent.session.opened` because the
       * `input.opened` notification is a pure function of this one event: a push that had
       * to scan a log to say whose turn is blocked would turn every append into a
       * projection. Only what the moment of asking *knows* is stored - the agent's id and
       * the host it was spawned on. A host's transport is configuration, so it is resolved
       * from the registry on a read and never frozen into the log.
       *
       * An event written before this field existed simply has none; `inputs.list` answers
       * for those logs from the session scan, which is why the read path does not use it.
       */
      agent: z.object({ id: z.string(), hostId: z.string() }).optional(),
      liveDecision: HumanInputLiveIdentitySchema.optional(),
      context: z.record(z.string(), z.unknown()).default({}),
    }),
  ),
  // One durable marker records the exact decision and accepted dispatch intent together.
  base(
    "continuation.recorded",
    z.object({
      continuationId: z.string(),
      state: z.enum(["prepared", "accepted", "blocked", "settled"]),
      decision: z
        .object({ requestId: z.string(), stepRunId: z.string(), answer: z.string(), actor: MutationActorSchema })
        .optional(),
      /** Versioned authoritative record is encrypted and omitted from public projections. */
      entry: z.record(z.string(), z.unknown()).optional(),
    }),
  ),
  // The single commit marker projects both revision acceptance and its gate answer.
  // entry is authoritative protected material, absent from the public projection.
  base(
    "revision.recorded",
    z.object({
      destinationId: z.string(),
      revisionId: z.string().optional(),
      state: z.enum(["pending", "delivered", "rejected", "superseded"]).optional(),
      decision: z
        .object({ requestId: z.string(), stepRunId: z.string(), answer: z.string(), actor: MutationActorSchema })
        .optional(),
      entry: z.record(z.string(), z.unknown()).optional(),
    }),
  ),
  base(
    "human.answered",
    z.object({
      actor: MutationActorSchema.optional(),
      stepRunId: z.string(),
      requestId: z.string(),
      answer: z.string(),
      /**
       * The free-text note the person wrote beside the answer (#238). The run does not
       * branch on it - `answer` is the whole of the decision - but it is the record of
       * *why* that decision was taken, and until now it reached the operator's log and not
       * the run's, which made it something a client had to be told not to display.
       *
       * Absent on every answer recorded before this release, and on every answer given
       * without one; a reader must not turn that into an empty string on screen.
       */
      note: z.string().optional(),
      /**
       * The retry journal operation of the keyed `operator.answer` that recorded this answer
       * (#474). A retry of that command after a lost reply finds its own answer by it instead
       * of answering again. Absent on every other answer; an older reader ignores it.
       */
      commandId: z.string().min(1).optional(),
    }),
  ),
]);

export type OrreryEvent = z.infer<typeof OrreryEventSchema>;
export type OrreryEventType = OrreryEvent["type"];
export type OrreryEventOf<T extends OrreryEventType> = Extract<OrreryEvent, { type: T }>;
export type OrreryEventPayload<T extends OrreryEventType> = OrreryEventOf<T>["payload"];

/** An event before the store assigns id/seq/at. */
export type OrreryEventInput = {
  [T in OrreryEventType]: {
    type: T;
    runId: string;
    payload: OrreryEventPayload<T>;
    executionPayloadRef?: string | undefined;
    journal?: EventJournalCorrelation | undefined;
  };
}[OrreryEventType];
