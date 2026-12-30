/**
 * The control methods: the first four calls on this wire that *write*.
 *
 * Everything before them projected a store somebody else was driving. These make the daemon
 * one of the drivers, which is a real change of role and is why they are gated behind their
 * own capability (`runs.control`) and can be switched off (`orrery serve --read-only`). The
 * guard against two writers is the run's single-writer lease, not this table: a run another
 * live process is interpreting refuses here with `RUN_LEASED_ELSEWHERE` and the holder's pid
 * and host, immediately, rather than queueing behind it (ADR 0008, #101).
 *
 * Three shapes worth knowing before the schemas:
 *
 * - **An answer is an option id.** Never a label - a label may be reworded between the ask
 *   and the answer, and what is compared against the options when the run is re-driven is
 *   what was recorded. `OpenInputView.options` carries both (protocol 1.4).
 * - **"Always" is stated, not inferred.** A permission ask answered "allow always" writes a
 *   standing rule into the workspace sidecar (`orrery.permissions.json`, ADR 0009), and the
 *   client says which way the rule goes in `always.decision`. Orrery will not read an agent's
 *   own option ids and guess that `allow_always` means allow: those ids are the agent's, a
 *   standing permission grant is the last place to guess, and the result says exactly what
 *   was written so a button can promise it honestly.
 * - **`runs.start` writes no Request documents.** Request submission is the separate
 *   `requests.submit` application service. Supplied associations are validated before launch.
 */
import { z } from "zod";
import { LiveDecisionTargetSchema } from "./live-input.js";
// The node-free subpath, not the package root: the renderer bundles this package. See runs.ts.
import { MAX_PERMISSION_RULE_LIFETIME_MS, PermissionRuleSchema } from "@orrery/core/schemas";
import { RunSummaryViewSchema } from "./runs.js";

export const INPUTS_ANSWER_METHOD = "inputs.answer";
export const RUNS_RESUME_METHOD = "runs.resume";
export const RUNS_CANCEL_METHOD = "runs.cancel";
export const RUNS_START_METHOD = "runs.start";

// ----------------------------------------------------------------- inputs.answer

/**
 * What an "always" answer means, said by the client rather than derived from an option id.
 * `allow` and `deny` are the two rule decisions a sidecar can hold; `ask` is what a rule
 * produces, never what one records.
 */
export const AlwaysDecisionSchema = z.object({
  decision: z.enum(["allow", "deny"]),
  /**
   * How long the standing rule lasts, in milliseconds from when the daemon writes it
   * (protocol 2.8, #702). Absent: until somebody removes it. A duration rather than an
   * instant so the client's clock never decides when a grant ends; the daemon stamps the
   * rule's `expiresAt` from its own. Capped at `MAX_PERMISSION_RULE_LIFETIME_MS` (90 days).
   */
  durationMs: z.number().int().positive().max(MAX_PERMISSION_RULE_LIFETIME_MS).optional(),
  /**
   * The `ref` of the `OpenInputView.standing` preview the person reviewed for this direction
   * (protocol 2.8, #702). Required by a 2.8 daemon: it saves the rule that preview showed or
   * nothing, refusing with `CONFIG_STALE` when the rule changed so the person reviews again.
   * Optional in the schema only so a 2.7 client's answer parses and is refused by name.
   */
  previewRef: z.string().min(1).optional(),
});
export type AlwaysDecision = z.infer<typeof AlwaysDecisionSchema>;

export const InputsAnswerParamsSchema = z.object({
  /** Required for live callbacks; copied exactly from inputs.list, never inferred. */
  live: LiveDecisionTargetSchema.optional(),
  /** The `OpenInputView.id` being answered. */
  requestId: z.string().min(1),
  /** Narrows the search to one run and its descendants. Optional: an id is unique either way. */
  runId: z.string().min(1).optional(),
  /** An option's `id`. For a free-text question (no options) it is the text. */
  optionId: z.string().min(1),
  /**
   * A free-text note the person added: why this option, not which one. It does not reach the
   * workflow, which branches on the option id alone.
   *
   * It does reach the run's log, as of #238 - `human.answered` carries it beside the answer -
   * so a client may show it as something the run recorded, because it is. This comment used
   * to say the opposite and it is worth keeping the reason: the event payload was
   * `{ stepRunId, requestId, answer }` and had nowhere to put it, so the daemon wrote the
   * note to the *operator's* log. A person who typed their reasoning into a gate had attached
   * it to whichever terminal the daemon was logging to, and to nothing that outlived the run.
   */
  note: z.string().optional(),
  /**
   * Only meaningful on a `permission` ask: also write the standing rule this answer
   * justifies into the workspace sidecar. Absent means answer this one call and nothing more,
   * which is "allow once" / "deny once".
   */
  always: AlwaysDecisionSchema.optional(),
  /**
   * Re-drive the run afterwards, under this daemon's lease, and return once it is parked
   * again or finished. False answers without continuing, which is `orrery answer --no-resume`.
   */
  resume: z.boolean().default(true),
});
export type InputsAnswerParams = z.infer<typeof InputsAnswerParamsSchema>;

/**
 * What an `always` answer actually wrote - `recordAlwaysDecision`'s own result, verbatim.
 * `added` is the subset this call appended and `refused` is set when nothing could be
 * derived at all, in which case the answer was honoured once and no rule exists. A client
 * that promises "Orrery will not ask again" must read both before saying so.
 */
export const PermissionRecordViewSchema = z.object({
  /** Absolute path of the sidecar written, so the person can go and read the diff. */
  file: z.string(),
  agentId: z.string(),
  /** Every rule this answer implies, appended now or already there. */
  rules: z.array(PermissionRuleSchema),
  /** The subset this call appended. */
  added: z.array(PermissionRuleSchema),
  /** The subset that was already recorded; the file was not rewritten for them. */
  alreadyPresent: z.array(PermissionRuleSchema),
  /** Set when nothing could be derived: the answer held for this one call only. */
  refused: z.object({ reason: z.string(), detail: z.string() }).optional(),
});
export type PermissionRecordView = z.infer<typeof PermissionRecordViewSchema>;

export const InputsAnswerResultSchema = z.object({
  requestId: z.string(),
  runId: z.string(),
  /** What was recorded in the log - the option id, or the free text. */
  answer: z.string(),
  /** Present exactly when `always` was asked for and the request was a permission ask. */
  permission: PermissionRecordViewSchema.optional(),
  /**
   * The run as it stands now. Present when `resume` was true: the call returns once the run
   * is parked again or finished, so this is a settled status and not a snapshot mid-flight.
   */
  run: RunSummaryViewSchema.optional(),
  asOf: z.string(),
});
export type InputsAnswerResult = z.infer<typeof InputsAnswerResultSchema>;

// ------------------------------------------------------------------ runs.resume

export const RunsResumeParamsSchema = z.object({ runId: z.string().min(1) });
export type RunsResumeParams = z.infer<typeof RunsResumeParamsSchema>;

/**
 * The run once it has stopped again. `runs.resume` re-drives it in this process under the
 * lease and answers when it parks or finishes, so this is never "resuming" - a client that
 * wants the steps in between watches the notification stream while the call is open.
 */
export const RunsResumeResultSchema = z.object({
  run: RunSummaryViewSchema,
  asOf: z.string(),
});
export type RunsResumeResult = z.infer<typeof RunsResumeResultSchema>;

// ------------------------------------------------------------------ runs.cancel

export const RunsCancelParamsSchema = z.object({
  runId: z.string().min(1),
  /** Recorded on `run.cancelled`, and shown wherever the run's ending is explained. */
  reason: z.string().optional(),
});
export type RunsCancelParams = z.infer<typeof RunsCancelParamsSchema>;

export const RunsCancelResultSchema = z.object({
  run: RunSummaryViewSchema,
  asOf: z.string(),
});
export type RunsCancelResult = z.infer<typeof RunsCancelResultSchema>;

// ------------------------------------------------------------------- runs.start

/**
 * Explicit workflow launch, independent of Request submission. No Request is created.
 * Optional Request/work-item associations must exist and agree before admission; the
 * daemon authorizes those workspace resources before their validation diagnostics.
 * `requests.submit` is the separate program/decomposition admission operation.
 */
export const RunsStartParamsSchema = z.object({
  idempotencyKey: z.string().optional(),
  workflowId: z.string().min(1),
  /** Merged over the workflow's own `vars`, exactly as `orrery run --var` merges them. */
  vars: z.record(z.string(), z.unknown()).default({}),
  /** Exact version and revision returned by workflows.validateInputs. */
  workflowVersion: z.string().min(1).optional(),
  expectedConfigGeneration: z.string().optional(),
  expectedWorkflowRevision: z.string().min(1).optional(),
  /**
   * Recorded on `run.created` and carried into the `run.changed` notification, so a client
   * that started the run can find it. **No request document is written or read** - see the
   * block above for why that is still true now that the store is multi-process safe (#196).
   */
  requestId: z.string().min(1).optional(),
  /** The same, for a work item. No work-item document is written or read. */
  workItemId: z.string().min(1).optional(),
  /**
   * Never taken from a caller (#2465): only the daemon's own experiment runner marks a run as an
   * eval trial. Named here so that a launch that sends one is refused, not started without it.
   * The strict schemas built on this one leave it out: they refuse any field they do not name, and
   * would otherwise publish this one to MCP clients.
   */
  evalTrial: z.never({ error: "a client cannot mark a run as an eval trial" }).optional(),
  /**
   * Never taken from a caller (#2444): only an approved coordinator action starts a one-off
   * workflow. The strict schemas leave it out too.
   */
  oneOff: z.never({ error: "a client cannot start a one-off workflow" }).optional(),
});
export type RunsStartParams = z.infer<typeof RunsStartParamsSchema>;

export const RunsStartResultSchema = z.object({
  runId: z.string(),
  run: RunSummaryViewSchema,
  asOf: z.string(),
});
export type RunsStartResult = z.infer<typeof RunsStartResultSchema>;
