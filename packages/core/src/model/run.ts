/**
 * Runtime state of a workflow execution.
 *
 * Runs and step runs are *projections* of the event log (see events/reduce.ts);
 * these types describe the read model the engine and UIs work with.
 */
import { RunProvenanceSchema } from "./run-provenance.js";
import { z } from "zod";
import { ArtifactSchema } from "./artifact.js";
import { CoordinatorThreadIdSchema } from "./coordinator.js";
import { ActorViaSchema } from "./actor-via.js";
import { RunOneOffSchema, RunTurnLimitSchema } from "./one-off.js";
import { PeerGroupNameSchema } from "../peers/ids.js";

export const RunStatusSchema = z.enum(["created", "running", "waiting", "paused", "completed", "failed", "cancelled"]);
export type RunStatus = z.infer<typeof RunStatusSchema>;

export const StepStatusSchema = z.enum([
  "scheduled",
  "running",
  "waiting",
  "completed",
  "failed",
  "cancelled",
  "skipped",
]);
export type StepStatus = z.infer<typeof StepStatusSchema>;

export const RunOutcomeSchema = z.enum(["success", "failure", "cancelled"]);
export type RunOutcome = z.infer<typeof RunOutcomeSchema>;

/** Where the agents for this run do their work. */
export const WorkspaceSchema = z.object({
  hostId: z.string(),
  /** Absolute path on the host. */
  cwd: z.string(),
  repo: z.string().optional(),
  branch: z.string().optional(),
  /**
   * The branch (or detached commit) the checkout was on before the provider switched it to
   * `branch` — set by the local provider, which shares one checkout between runs (#139).
   */
  previousBranch: z.string().optional(),
  /** Provider that created it (git-worktree, kepler, t3code, ...). */
  provider: z.string().optional(),
  /** Built-in owned root identity, inherited unchanged by children. */
  rootProvisioning: z
    .object({
      runId: z.string(),
      baseCommit: z.string(),
      /** The named git ref the run was given (#883); `baseCommit` is the commit it named. */
      ref: z.string().optional(),
      /** The object `ref` named when its admission checked it (an annotated tag's tag object, else `baseCommit`). */
      refObject: z.string().optional(),
    })
    .optional(),
});
export type Workspace = z.infer<typeof WorkspaceSchema>;

export const StepResultSchema = z.object({
  /** For decision nodes / gates. */
  choice: z.string().optional(),
  /** Set by a terminal step (an `end` node, or any node type that ends the run): the run's outcome. */
  outcome: RunOutcomeSchema.optional(),
  /** Closing message for a terminal step, copied into `run.completed`. */
  message: z.string().optional(),
  /** Output artifacts recorded by the step. */
  artifactIds: z.array(z.string()).default([]),
  /** Free-form data exposed to expressions as `steps.<nodeId>.result.data`. */
  data: z.record(z.string(), z.unknown()).default({}),
});
export type StepResult = z.infer<typeof StepResultSchema>;

export const ErrorInfoSchema = z.object({
  code: z.string(),
  message: z.string(),
  details: z.record(z.string(), z.unknown()).optional(),
});
export type ErrorInfo = z.infer<typeof ErrorInfoSchema>;

/** A child run spawned by a container step, keyed by branch (loop index, branch name, work-item slug). */
export const ChildRunLinkSchema = z.object({
  runId: z.string(),
  branch: z.string().optional(),
  /** The work item this branch stands for, when the container bound one to it. */
  workItemId: z.string().optional(),
  /** True when a resumed attempt re-attached to a child spawned by an interrupted attempt. */
  resumed: z.boolean().optional(),
  status: RunStatusSchema.optional(),
  outcome: RunOutcomeSchema.optional(),
});
export type ChildRunLink = z.infer<typeof ChildRunLinkSchema>;

/** Why a fan-out branch never became a child run. */
export const BranchSkipReasonSchema = z.enum(["dependency", "failFast", "claimed"]);
export type BranchSkipReason = z.infer<typeof BranchSkipReasonSchema>;

/**
 * A branch of a fan-out step that was never started: a prerequisite branch did not succeed
 * (`dependency`), a sibling already settled the join under `failFast`, or the work item the
 * branch stands for is already owned by another run (`claimed`). Recorded so the *whole*
 * fan-out - not just the part that ran - is reconstructible from the event log.
 */
export const SkippedBranchSchema = z.object({
  branch: z.string(),
  reason: BranchSkipReasonSchema,
  workItemId: z.string().optional(),
});
export type SkippedBranch = z.infer<typeof SkippedBranchSchema>;

/**
 * What an operator decided about a step attempt whose effects nobody can confirm (#357).
 * `run-again`: they checked, and it may run again. `abandon`: it must not run again, and the run
 * ends here.
 */
export const EffectReviewDecisionSchema = z.enum(["run-again", "abandon"]);
export type EffectReviewDecision = z.infer<typeof EffectReviewDecisionSchema>;

/**
 * Where a step's agent turns can be wound back to (#1139): Claude Code's file checkpoint at the
 * step's first turn, named by the user message Orrery sent (`id`) in Claude Code's session
 * (`session`). Recorded on `agent.turn.started`, before the prompt is sent.
 */
export const FileCheckpointSchema = z.object({ id: z.string().uuid(), session: z.string().uuid() });
export type FileCheckpoint = z.infer<typeof FileCheckpointSchema>;

/**
 * A file's content as Orrery saw it beside one of Claude's edits (#1139): `sha256:<hex>` of its
 * bytes, `absent` (no file), `other` (a link, a directory or another non-regular file) or
 * `unreadable`. Only two equal `sha256:` digests say two contents are the same.
 */
export const FileDigestSchema = z.string().regex(/^(sha256:[0-9a-f]{64}|absent|other|unreadable)$/);
export type FileDigest = z.infer<typeof FileDigestSchema>;

/**
 * What restoring a step's files found or did, per file (#1139):
 * - before restoring: `ours` (it holds exactly what Claude's last edit of it left), `changed`
 *   (something else changed it since, or the edit's result was never seen), `unobserved` (Claude
 *   Code would put it back, but Orrery saw no edit of it);
 * - after: `restored` (it holds what it held before the step's first edit of it, or is gone
 *   again if the step created it), `unconfirmed` (it does not, or could not be read).
 */
export const FileRestoreStatusSchema = z.enum(["ours", "changed", "unobserved", "restored", "unconfirmed"]);
export type FileRestoreStatus = z.infer<typeof FileRestoreStatusSchema>;
export const FileRestoreFileSchema = z.object({ path: z.string(), status: FileRestoreStatusSchema });
export type FileRestoreFile = z.infer<typeof FileRestoreFileSchema>;
export const NotRestoredCallSchema = z.object({
  toolCallId: z.string().optional(),
  title: z.string(),
  /** The command, for a shell call that recorded one, cut to 200 characters. */
  command: z.string().optional(),
});
export type NotRestoredCall = z.infer<typeof NotRestoredCallSchema>;

/**
 * How a restore ended (#1139). `restored`: every file Claude Code put back holds what it held
 * before the step (which says nothing of an edit made during the restore and overwritten). `partial`: some do not (`unconfirmed`). `uncertain`: Claude Code's answer was
 * lost or it failed, and the files could not all be confirmed either way. `failed`: Claude Code
 * refused the rewind, and the files were checked untouched. `withdrawn`: a file changed after
 * the restore was recorded as started and before Claude Code was asked, so it was not asked; a
 * later restore may be tried. `refused` (never recorded: nothing was written): Orrery did not ask,
 * because a file changed since, the operator did not say the files were theirs alone, or there
 * was nothing to restore.
 */
export const FileRestoreOutcomeSchema = z.enum(["restored", "partial", "uncertain", "failed", "withdrawn", "refused"]);
export type FileRestoreOutcome = z.infer<typeof FileRestoreOutcomeSchema>;
export const FileRestoreSchema = z.object({
  outcome: FileRestoreOutcomeSchema,
  checkpoint: FileCheckpointSchema,
  files: z.array(FileRestoreFileSchema).default([]),
  /** Files Claude Code reported it left alone because a link or other non-regular file stood there. */
  skippedLinks: z.number().int().nonnegative().optional(),
  /** The step's calls of other tools (a shell command, an MCP tool): no checkpoint holds their changes. */
  notRestored: z.array(NotRestoredCallSchema).default([]),
  reason: z.string().max(500).optional(),
});
export type FileRestore = z.infer<typeof FileRestoreSchema>;

/** The step attempt of another run a reused step stands for (#357). */
export const StepOriginSchema = z.object({ runId: z.string(), stepRunId: z.string() });
export type StepOrigin = z.infer<typeof StepOriginSchema>;

/**
 * Where a delegated run came from (#883): the parent daemon's workspace, run and step. The
 * admitting principal states it; it is a record of that statement, never authority.
 */
const CANONICAL = "(?:[0-9A-HJKMNP-TV-Z]{26}|[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12})";
/** A run id as Orrery makes them: `run_` and a ULID, or `run_` and a UUID (admission reservations). */
export const CANONICAL_RUN_ID = new RegExp(`^run_${CANONICAL}$`);
/** A step run id as Orrery makes them: `step_` and a ULID or a UUID. */
export const CANONICAL_STEP_RUN_ID = new RegExp(`^step_${CANONICAL}$`);
/** A workspace id: the lowercase UUID a store's workspace identity holds. */
export const CANONICAL_WORKSPACE_ID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/;
export const RunOriginSchema = z
  .object({
    workspaceId: z.string().regex(CANONICAL_WORKSPACE_ID),
    runId: z.string().regex(CANONICAL_RUN_ID),
    stepRunId: z.string().regex(CANONICAL_STEP_RUN_ID).optional(),
  })
  .strict();
export type RunOrigin = z.infer<typeof RunOriginSchema>;

/**
 * What a caller states about the coordinator a run is admitted through (#1893, protocol 2.87): the
 * workspace of the daemon whose coordinator proposed it, the thread and the approved action. The
 * `coordinator` field `runs.admit` and the operator admission and Request commands take. A caller
 * never states whether it is verified: that is the daemon's to record (`RunCoordinatorSchema`).
 */
export const RunCoordinatorStatementSchema = z
  .object({
    workspaceId: z.string().regex(CANONICAL_WORKSPACE_ID),
    threadId: CoordinatorThreadIdSchema,
    actionId: z.string().min(1).max(256),
  })
  .strict();
export type RunCoordinatorStatement = z.infer<typeof RunCoordinatorStatementSchema>;

/**
 * How the daemon that admitted a run knows the coordinator it records (#1893):
 *
 * - `verified`: this daemon's own coordinator execution path made the call for an approved action
 *   (the guard bound `via`), so the record is that thread and action, under this daemon's workspace.
 * - `caller-reported`: any other caller (a linked daemon's coordinator, through the credential it
 *   holds here) stated it. Nothing has verified it; it is that caller's word, like `origin`, and a
 *   surface shows it as such, never as a run started through the coordinator.
 */
export const RUN_COORDINATOR_ATTRIBUTIONS = ["verified", "caller-reported"] as const;
export const RunCoordinatorAttributionSchema = z.enum(RUN_COORDINATOR_ATTRIBUTIONS);
export type RunCoordinatorAttribution = z.infer<typeof RunCoordinatorAttributionSchema>;

/**
 * The coordinator a run was admitted through, as the admitting daemon records it on `run.created`
 * (#1893, protocol 2.87): the statement and its `attribution`, which only the daemon sets. It is a
 * record, never authority: it grants nothing. A `verified` start may name the configuration from
 * before a restart when nothing recorded changed (#2677); it changes no other check.
 */
export const RunCoordinatorSchema = RunCoordinatorStatementSchema.extend({
  attribution: RunCoordinatorAttributionSchema,
}).strict();
export type RunCoordinator = z.infer<typeof RunCoordinatorSchema>;

/**
 * The parent's collaboration group a delegated run joins (#376, protocol 2.102; experimental flag
 * `peer-collaboration`): `runs.admit`'s `collaboration` field, recorded on the delegated run's
 * `run.created` by a daemon whose `hello.admitFields` lists it. The parent daemon's group for the
 * delegated step, its workspace (the origin every mirror it registers on this daemon must carry)
 * and its scope (an attribute only). The remote serves its delegation bridge (`peers.bridge.*`) for
 * that run, that group and that workspace only. A record of what the parent bridges, never a grant:
 * the run's own agent nodes still join the group only by their own `collaboration` selection, under
 * this daemon's configuration.
 */
export const RunCollaborationSchema = z
  .object({
    group: PeerGroupNameSchema,
    workspaceId: z.string().min(1).max(200),
    scopeId: z.string().min(1).max(200),
  })
  .strict();
export type RunCollaboration = z.infer<typeof RunCollaborationSchema>;

/**
 * A dry run (#183): a simulation of one exact definition with deterministic fixtures in place of
 * agent turns, gate answers and every executor that could reach outside Orrery. Recorded on the
 * `run.created` of the simulated run and of every child it spawns, so each of its events is
 * known to be simulated from the run it belongs to, and nothing reads a dry run as work. A
 * simulated success says the routing does what was meant with these fixtures; it says nothing
 * about live agents or integrations.
 *
 * The identity it is bound to stays with it: a later edit to the draft makes the result stale,
 * which a reader sees by comparing `definitionRevision` (and `draftRevision`) with the draft's.
 */
export const DryRunSchema = z
  .object({
    /** `workflowRevision` of the exact definition simulated. */
    definitionRevision: z.string(),
    /** The draft revision it was taken from (#180), when it was a draft. */
    draftRevision: z.number().int().nonnegative().optional(),
    /** The configuration generation its agents, templates and capabilities resolved under. */
    configGeneration: z.string().optional(),
    /** Digest of the fixtures and simulated choices it was given (empty ones included). */
    fixtures: z.string(),
    /** Digest of every agent step's resolved, redacted capability manifest (#335). */
    capabilities: z.string(),
  })
  .strict();
export type DryRun = z.infer<typeof DryRunSchema>;

/** The most characters of one fixture artifact, and the most visits a fixture list may name. */
export const DRY_RUN_MAX_FIXTURE_TEXT = 256 * 1024;
export const DRY_RUN_MAX_VISITS = 64;

export const DryRunAgentFixtureSchema = z
  .object({
    /**
     * What the step delivers, by artifact name: a produces entry's `name`, else its `kind`; or for
     * its `output`, `review` or `command`, that one's `name`, else the node id (#1809). A typed
     * result is JSON of `output.schema`; a command's is JSON `{ exitCode?, stdout?, stderr? }`.
     */
    artifacts: z.record(z.string().max(128), z.string().max(DRY_RUN_MAX_FIXTURE_TEXT)).optional(),
    /** Fail this visit instead, as an agent that did not deliver would. */
    fail: z.string().min(1).max(2_000).optional(),
  })
  .strict();
export type DryRunAgentFixture = z.infer<typeof DryRunAgentFixtureSchema>;

/**
 * The fixtures and simulated choices of a dry run (#183), keyed by node id - or by the qualified
 * id of a node in a nested graph (`loop::build`), which wins over the plain id. A list gives one
 * entry per visit, in order; the last one repeats.
 */
export const DryRunFixturesSchema = z
  .object({
    agents: z
      .record(
        z.string().max(512),
        z.union([DryRunAgentFixtureSchema, z.array(DryRunAgentFixtureSchema).min(1).max(DRY_RUN_MAX_VISITS)]),
      )
      .optional(),
    choices: z
      .record(
        z.string().max(512),
        z.union([z.string().max(128), z.array(z.string().max(128)).min(1).max(DRY_RUN_MAX_VISITS)]),
      )
      .optional(),
  })
  .strict();
export type DryRunFixtures = z.infer<typeof DryRunFixturesSchema>;

/**
 * What a dry run did (#183), traced from its tree's logs: the choices made and by whom, the
 * options, edges and nodes it never reached, what it assumed, and what failed.
 */
export const DryRunReportSchema = z.object({
  runId: z.string(),
  status: RunStatusSchema,
  outcome: RunOutcomeSchema.optional(),
  dryRun: DryRunSchema,
  /** Every run of the tree, the root first. */
  runs: z.array(z.object({ runId: z.string(), workflowId: z.string(), status: RunStatusSchema })),
  /** Each choice made, by whom: live evaluation, a fixture, or a documented default. */
  choices: z.array(z.object({ runId: z.string(), nodeId: z.string(), choice: z.string(), source: z.string() })),
  /** Options of a gate or decision that no visit in that run chose. */
  untakenOptions: z.array(z.object({ runId: z.string(), nodeId: z.string(), options: z.array(z.string()) })),
  /** Edges out of a node the run reached that it never followed. */
  untakenEdges: z.array(
    z.object({ runId: z.string(), from: z.string(), to: z.string(), label: z.string().optional() }),
  ),
  /** Nodes of a run's graph that no step of that run reached. */
  unreachedNodes: z.array(z.object({ runId: z.string(), nodeIds: z.array(z.string()) })),
  /** What was assumed in place of an agent, a person or the plan. */
  assumptions: z.array(z.object({ runId: z.string(), nodeId: z.string(), assumption: z.string(), detail: z.string() })),
  /** Steps that failed, unsupported nodes and invalid fixtures among them. */
  failures: z.array(z.object({ runId: z.string(), nodeId: z.string(), code: z.string(), message: z.string() })),
  /** Read this before trusting a simulated success. */
  limits: z.string(),
});
export type DryRunReport = z.infer<typeof DryRunReportSchema>;

/**
 * The most UTF-8 bytes one simulated prompt's text takes encoded as JSON, and that the whole
 * `DryRunSimulatedPrompts` value takes encoded as JSON: wire bytes, escapes included.
 */
export const DRY_RUN_MAX_PROMPT_BYTES = 64 * 1024;
export const DRY_RUN_MAX_PROMPTS_BYTES = 512 * 1024;

/**
 * The prompt each agent step visit of a dry run would have sent (#1380), composed as a live turn
 * composes it, in the order the visits rendered. Request-scoped: collected in memory by the
 * simulation and returned only to the caller that started it - never written to the event log,
 * the report or a run view, which keep `promptHash` alone. Bounded in wire bytes: a text whose
 * JSON encoding passes `DRY_RUN_MAX_PROMPT_BYTES` is cut at a character boundary (`truncated`),
 * and a visit that would take the whole value past `DRY_RUN_MAX_PROMPTS_BYTES` is counted in
 * `omitted` instead of returned.
 */
export const DryRunSimulatedPromptsSchema = z.object({
  prompts: z.array(
    z.object({
      runId: z.string(),
      nodeId: z.string(),
      text: z.string(),
      truncated: z.literal(true).optional(),
    }),
  ),
  omitted: z.number().int().nonnegative(),
});
export type DryRunSimulatedPrompts = z.infer<typeof DryRunSimulatedPromptsSchema>;

export const StepRunSchema = z.object({
  id: z.string(),
  runId: z.string(),
  nodeId: z.string(),
  nodeType: z.string(),
  attempt: z.number().int().positive(),
  status: StepStatusSchema,
  waitingOn: z.string().optional(),
  /** `step.waiting.detail` of that wait, when the engine recorded one (an agent slot's limit and use, #873). */
  waitingDetail: z.string().optional(),
  iteration: z.number().int().nonnegative().optional(),
  agentSessionId: z.string().optional(),
  inputArtifactIds: z.array(z.string()).default([]),
  result: StepResultSchema.optional(),
  error: ErrorInfoSchema.optional(),
  childRunIds: z.array(z.string()).default([]),
  /** Same children as `childRunIds`, with their branch key and last known status. */
  children: z.array(ChildRunLinkSchema).default([]),
  /**
   * A reused step's children (#357), as the run that ran it recorded them. History for display
   * only: they belong to that run, so nothing here cancels, leases, resumes or answers them.
   */
  reusedChildren: z.array(ChildRunLinkSchema).optional(),
  /** Fan-out branches of this step that never became child runs. */
  skippedBranches: z.array(SkippedBranchSchema).default([]),
  scheduledAt: z.string(),
  startedAt: z.string().optional(),
  completedAt: z.string().optional(),
  /**
   * The run paused on this attempt on purpose (a person to answer, a child run to finish), so
   * resume re-attempts it by design. An attempt that stopped without this was interrupted (#357).
   */
  parked: z.literal(true).optional(),
  /**
   * This attempt sent at least one turn to an agent: `agent.turn.started`, appended before the
   * prompt is sent. A pooled session opens no new session for the step, so this, not
   * `agentSessionId`, is what shows an agent may have acted for it (#357).
   */
  dispatched: z.literal(true).optional(),
  /** Reused by a checkpoint attempt from this attempt of another run; it did not run here (#357). */
  reusedFrom: StepOriginSchema.optional(),
  /**
   * This attempt's session branched the session of an earlier step of the run (#1140): that
   * step run, and which end of it (absent on a log written before the end was recorded).
   * `empty`: that step began with no history, so this one started fresh in its own checkout.
   */
  forkedFrom: z
    .object({
      stepRunId: z.string(),
      point: z.enum(["start", "end"]).optional(),
      empty: z.literal(true).optional(),
    })
    .optional(),
  /** The executor reported this failed attempt did nothing outside Orrery (`step.failed.effect`). */
  noEffect: z.literal(true).optional(),
  /** Claude Code's file checkpoint at this attempt's first turn (#1139), when it kept one. */
  fileCheckpoint: FileCheckpointSchema.optional(),
  /**
   * Restoring this attempt's files (#1139): `started` from the moment Orrery asked Claude Code to
   * wind them back until the outcome is recorded. A `started` that never got its outcome stays
   * `started`, and no second restore is made for it.
   */
  filesRestore: z
    .union([
      z.object({ state: z.literal("started"), at: z.string(), files: z.array(z.string()) }),
      FileRestoreSchema.extend({ state: z.literal("ended"), at: z.string() }),
    ])
    .optional(),
  /** An operator's side-effect review of this attempt (#357): `step.effect.reviewed`. */
  effectReview: z
    .object({
      decision: EffectReviewDecisionSchema,
      at: z.string(),
      note: z.string().optional(),
      actor: z.object({ principalId: z.string(), credentialId: z.string().optional() }).optional(),
    })
    .optional(),
});
export type StepRun = z.infer<typeof StepRunSchema>;

/**
 * Per-run selection: which agent fills a role, which model an agent uses, which workflow a
 * program runs per item and which template pack renders prompts. Recorded in `run.created`
 * so a replay resolves the same agents the live run did; a log without it means no overrides.
 */
export const RunOverridesSchema = z
  .object({
    /** role -> agent id; consulted before the config's role mapping. */
    roles: z.record(z.string(), z.string()).optional(),
    /** One model id for the only agent in play, or agent id -> model id. */
    model: z.union([z.string(), z.record(z.string(), z.string())]).optional(),
    itemWorkflow: z.string().optional(),
    templatePack: z.string().optional(),
  })
  .strict();
export type RunOverrides = z.infer<typeof RunOverridesSchema>;

/**
 * A step a checkpoint attempt reuses (#357): the source attempt's recorded result, under a new
 * step run id of this run. It did not run here and asks nobody; only its result carries over.
 */
export const ReusedStepSchema = z.object({
  stepRunId: z.string(),
  from: StepOriginSchema,
  nodeId: z.string(),
  nodeType: z.string(),
  attempt: z.number().int().positive(),
  iteration: z.number().int().nonnegative().optional(),
  result: StepResultSchema,
  /** The source's child runs of a reused container step, so their artifacts stay readable. */
  children: z.array(ChildRunLinkSchema).default([]),
  /** When the source attempt completed. */
  completedAt: z.string(),
});
export type ReusedStep = z.infer<typeof ReusedStepSchema>;

/**
 * What a checkpoint attempt starts from (#357), recorded in its `run.created`: the source run
 * and checkpoint, the steps it reuses in history order (the checkpoint last), the artifact
 * records those steps produced, and the run's vars as they were when the checkpoint completed.
 */
export const RunCheckpointSchema = z.object({
  runId: z.string(),
  stepRunId: z.string(),
  steps: z.array(ReusedStepSchema).min(1),
  artifacts: z.array(ArtifactSchema).default([]),
  vars: z.record(z.string(), z.unknown()),
});
export type RunCheckpoint = z.infer<typeof RunCheckpointSchema>;

/**
 * Who did something to a run, as its public log and views say it (#365): a verified principal
 * id, never a credential id or secret. Absent where nobody authenticated did it - a run the
 * CLI started in process, an answer given there - rather than a guessed name. `via` names the
 * coordinator thread and action when the daemon made the call for an approved coordinator action
 * (#1885); the principal is still the person who approved it.
 */
export const RunActorSchema = z.object({ principalId: z.string(), via: ActorViaSchema.optional() });
export type RunActor = z.infer<typeof RunActorSchema>;

const EvalIdText = z.string().min(1).max(256);
/**
 * Which eval experiment a run is one trial of (#2465, incubating flag `evals`): the case it runs,
 * the variant it runs it with, and which repeat it is, from 1. Set only by the daemon's own
 * experiment runner, on the trial's root run; every run below it carries the same. A trial is a
 * real run, left out of run lists unless asked for. `trialId` is not unique among runs: a trial
 * that never ran properly may be tried again.
 */
export const EvalTrialSchema = z.object({
  experimentId: EvalIdText,
  trialId: EvalIdText,
  caseId: EvalIdText,
  variantId: EvalIdText,
  repeat: z.number().int().positive(),
});
export type EvalTrial = z.infer<typeof EvalTrialSchema>;

export const RunSchema = z.object({
  id: z.string(),
  workflowId: z.string(),
  workflowVersion: z.string(),
  status: RunStatusSchema,
  outcome: RunOutcomeSchema.optional(),
  requestId: z.string().optional(),
  workItemId: z.string().optional(),
  parentRunId: z.string().optional(),
  parentStepRunId: z.string().optional(),
  workspace: WorkspaceSchema,
  vars: z.record(z.string(), z.unknown()).default({}),
  /** The run's selection overrides, from `run.created`; absent on runs that had none. */
  overrides: RunOverridesSchema.optional(),
  provenance: RunProvenanceSchema.optional(),
  /** A checkpoint attempt's source run and checkpoint step (#357). */
  checkpoint: StepOriginSchema.optional(),
  /** A delegated run's parent workspace, run and step (#883). */
  origin: RunOriginSchema.optional(),
  /** The coordinator thread and action the run was admitted through (#1893). */
  coordinator: RunCoordinatorSchema.optional(),
  /** The parent's collaboration group a delegated run was admitted into (#376). */
  collaboration: RunCollaborationSchema.optional(),
  /** A simulated run (#183): never work, whatever its status says. */
  dryRun: DryRunSchema.optional(),
  /** The eval trial this run is, or runs under (#2465). */
  evalTrial: EvalTrialSchema.optional(),
  /** A one-off workflow's root run (#2444): its graph is no saved workflow. */
  oneOff: RunOneOffSchema.optional(),
  /** The most agent turns this run and the runs below it may take (#2443). Root runs only. */
  turnLimit: RunTurnLimitSchema.optional(),
  /** The verified principal that started the run, from `run.created.actor` (#365). */
  startedBy: RunActorSchema.optional(),
  /** The verified principal that cancelled the run, from `run.cancelled.actor` (#365). */
  cancelledBy: RunActorSchema.optional(),
  error: ErrorInfoSchema.optional(),
  createdAt: z.string(),
  startedAt: z.string().optional(),
  completedAt: z.string().optional(),
});
export type Run = z.infer<typeof RunSchema>;

/**
 * The cheap projection of a run: what a listing needs (`orrery runs`), without
 * the steps, artifacts and agent chatter. Rebuilt from a handful of lifecycle
 * events rather than the whole log - see reduceRunSummary.
 */
export const RunSummarySchema = RunSchema.pick({
  id: true,
  workflowId: true,
  workflowVersion: true,
  status: true,
  outcome: true,
  requestId: true,
  workItemId: true,
  parentRunId: true,
  overrides: true,
  provenance: true,
  checkpoint: true,
  origin: true,
  coordinator: true,
  collaboration: true,
  dryRun: true,
  evalTrial: true,
  oneOff: true,
  turnLimit: true,
  startedBy: true,
  cancelledBy: true,
  createdAt: true,
  startedAt: true,
  completedAt: true,
});
export type RunSummary = z.infer<typeof RunSummarySchema>;

/**
 * One option a gate, a decision or an agent `ask` offers a person.
 *
 * `id` is the contract: it is what `human.answered.answer` carries and what a
 * client sends back, so a label can be reworded - translated, shortened for a
 * card, given a verb - without invalidating an answer already in a log. `label`
 * is the words shown; `consequence` is the clause that says what choosing it
 * does; `destructive` marks the one a UI must not make easy to hit by accident
 * (docs/design/20-attention-and-gates.md).
 */
const GateOptionObjectSchema = z.object({
  id: z.string().min(1),
  label: z.string(),
  consequence: z.string().optional(),
  destructive: z.boolean().optional(),
});
export type GateOption = z.infer<typeof GateOptionObjectSchema>;

/** What a caller may hand us: the full option, or the bare string that used to be one. */
export type GateOptionInput = string | GateOption;

/**
 * The one place a bare string becomes an option. Before v0.4.0 options *were*
 * strings, in the event log and in every caller, and a string answer was
 * compared against them - so a string reads as an option that is its own id and
 * its own label, which makes every answer ever recorded still match.
 *
 * `GateOptionSchema` applies this on read (an old `human.requested` line, an old
 * `RunState` snapshot); emitters apply it on write, so nothing written from here
 * on holds a bare string.
 */
export function toGateOption(option: GateOptionInput): GateOption {
  return typeof option === "string" ? { id: option, label: option } : option;
}

export const GateOptionSchema = z.union([z.string().transform(toGateOption), GateOptionObjectSchema]);

/** Runtime correlation only; these four identifiers survive protected public projection. */
export const HumanInputLiveIdentitySchema = z.object({
  instanceId: z.string().min(1),
  sessionId: z.string().min(1),
  turnId: z.string().min(1),
  invocationId: z.string().min(1),
});

export const HumanInputRequestSchema = z.object({
  id: z.string(),
  runId: z.string(),
  stepRunId: z.string(),
  kind: z.enum(["decision", "permission", "question"]),
  question: z.string(),
  options: z.array(GateOptionSchema).default([]),
  context: z.record(z.string(), z.unknown()).default({}),
  liveDecision: HumanInputLiveIdentitySchema.optional(),
  answer: z.string().optional(),
  requestedAt: z.string(),
  answeredAt: z.string().optional(),
  /** The verified principal that answered, from `human.answered.actor` (#365). */
  answeredBy: RunActorSchema.optional(),
});
export type HumanInputRequest = z.infer<typeof HumanInputRequestSchema>;

/** Full read model for one run, rebuilt from its events. */
export const RunStateSchema = z.object({
  run: RunSchema,
  steps: z.record(z.string(), StepRunSchema),
  /** Step runs in scheduling order. */
  stepOrder: z.array(z.string()),
  artifacts: z.record(z.string(), ArtifactSchema),
  humanInputs: z.record(z.string(), HumanInputRequestSchema),
  lastSeq: z.number().int().nonnegative(),
});
export type RunState = z.infer<typeof RunStateSchema>;

/**
 * The one definition of "this run delivered what was asked of it". Every container join,
 * the program-level work-item projection and the CLI exit code agree on it, so changing
 * how e.g. `cancelled` counts is a one-line change.
 */
export function outcomeSucceeded(status: RunStatus | undefined, outcome?: RunOutcome): boolean {
  return status === "completed" && outcome === "success";
}

/** `outcomeSucceeded` for a whole run state - the usual caller. */
export function succeeded(state: Pick<RunState, "run">): boolean {
  return outcomeSucceeded(state.run.status, state.run.outcome);
}
