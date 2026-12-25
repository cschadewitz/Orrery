/**
 * Writing eval suites over the daemon (#2476, protocol 2.177; incubating flag `evals`). Design:
 * docs/adr/0017-evals.md. The rest of `evals.*` is evals.ts.
 *
 * A **document** here is a suite as its file says it: no default filled in, and it may not be a
 * whole suite yet. A client changes the document and sends it back, and the daemon changes only
 * what differs in the file, so comments, order and layout stay as somebody wrote them.
 *
 * - `evals.suites.get`: one file's document, and the `revision` of its bytes.
 * - `evals.suites.choices`: what a suite here can name: workflows, prompts, packs, agents, roles.
 * - `evals.suites.check`: what is wrong with a document, and what the workflows it names take, ask
 *   and make. Writes nothing.
 * - `evals.suites.save`: write it. Refused with `REVISION_STALE` when the file is no longer the one
 *   that was read, and with `EVAL_INVALID` when the document is not a suite.
 * - `evals.cases.fromRun`: a finished run as a case to add to a document. Writes nothing.
 *
 * All five are absent on a `--read-only` daemon and answer only a person. They need `config.write`
 * (and `config.read`), since a suite is a workspace file; `evals.cases.fromRun` needs
 * `runs.read` and `artifacts.read`, for a run the caller may see.
 */
import { z } from "zod";
import { EvalIdSchema } from "@orrery/core/schemas";
import { EvalProblemViewSchema, EvalSuiteViewSchema } from "./evals.js";
import { WorkflowInputSchemaViewSchema } from "./workflow-inputs.js";

export const EVALS_SUITES_GET_METHOD = "evals.suites.get";
export const EVALS_SUITES_CHOICES_METHOD = "evals.suites.choices";
export const EVALS_SUITES_CHECK_METHOD = "evals.suites.check";
export const EVALS_SUITES_SAVE_METHOD = "evals.suites.save";
export const EVALS_CASES_FROM_RUN_METHOD = "evals.cases.fromRun";
export const EVALS_EDIT_METHODS = [
  EVALS_SUITES_GET_METHOD,
  EVALS_SUITES_CHOICES_METHOD,
  EVALS_SUITES_CHECK_METHOD,
  EVALS_SUITES_SAVE_METHOD,
  EVALS_CASES_FROM_RUN_METHOD,
] as const;

/** The largest document read or written this way, as UTF-8 JSON, and the largest file. A larger suite is edited by hand. */
export const EVALS_DOCUMENT_MAX_BYTES = 512 * 1024;

/** A file directly in `evals/`. */
export const EvalSuiteFileNameSchema = z
  .string()
  .max(200)
  .regex(/^[^./\\\p{Cc}][^/\\\p{Cc}]*\.(?:yaml|yml|json)$/u, "a file name in evals/");

export const EvalSuiteDocumentSchema = z.record(z.string(), z.unknown());
export type EvalSuiteDocument = z.infer<typeof EvalSuiteDocumentSchema>;

const Revision = z.string().regex(/^sha256:[0-9a-f]{64}$/);

export const EvalsSuitesGetParamsSchema = z.object({ file: EvalSuiteFileNameSchema }).strict();
export type EvalsSuitesGetParams = z.infer<typeof EvalsSuitesGetParamsSchema>;

export const EvalsSuitesGetResultSchema = z
  .object({ file: EvalSuiteFileNameSchema, revision: Revision, document: EvalSuiteDocumentSchema })
  .strict();
export type EvalsSuitesGetResult = z.infer<typeof EvalsSuitesGetResultSchema>;

export const EvalsSuitesChoicesParamsSchema = z.object({}).strict();
export type EvalsSuitesChoicesParams = z.infer<typeof EvalsSuitesChoicesParamsSchema>;

export const EvalsSuitesChoicesResultSchema = z
  .object({
    /** Those the caller's scope has. */
    workflows: z.array(z.object({ id: z.string(), name: z.string() }).strict()),
    /** Prompt templates. A pack's own copy of one is not listed: a variant chooses the pack. */
    templates: z.array(z.string()),
    packs: z.array(z.string()),
    agents: z.array(z.object({ id: z.string(), model: z.string().optional() }).strict()),
    roles: z.array(z.string()),
  })
  .strict();
export type EvalsSuitesChoicesResult = z.infer<typeof EvalsSuitesChoicesResultSchema>;

/** What a workflow the document names offers it. */
export const EvalWorkflowOfferSchema = z
  .object({
    id: z.string(),
    version: z.string(),
    /** Every version that can be named, the current one first. */
    versions: z.array(z.string()),
    /** A sensitive input arrives without its default. A suite cannot hold a value for one, unless it is a `secret`'s id. */
    inputSchema: WorkflowInputSchemaViewSchema.optional(),
    /** The questions it may ask a person, with the options an answer can choose. */
    questions: z.array(z.object({ nodeId: z.string(), options: z.array(z.string()) }).strict()),
    /** Names its steps say they give artifacts. */
    artifacts: z.array(z.string()),
    /** Part of its work is in another workflow or a plugin, so the two lists above may lack some. */
    partial: z.boolean(),
  })
  .strict();
export type EvalWorkflowOffer = z.infer<typeof EvalWorkflowOfferSchema>;

export const EvalsSuitesCheckParamsSchema = z
  .object({
    document: EvalSuiteDocumentSchema,
    /** The file it came from. Absent for a new suite, whose id must then be unused. */
    file: EvalSuiteFileNameSchema.optional(),
  })
  .strict();
export type EvalsSuitesCheckParams = z.infer<typeof EvalsSuitesCheckParamsSchema>;

export const EvalsSuitesCheckResultSchema = z
  .object({
    /** It is a suite, whatever `problems` it has, so it can be saved. */
    savable: z.boolean(),
    problems: z.array(EvalProblemViewSchema),
    warnings: z.array(EvalProblemViewSchema),
    omittedProblems: z.number().int().nonnegative(),
    /** As in `evals.plan`. Absent while it is not a suite. */
    canCompare: z.boolean().optional(),
    /** The target's workflow first, then those of the variants. Without any that cannot be found. */
    workflows: z.array(EvalWorkflowOfferSchema),
  })
  .strict();
export type EvalsSuitesCheckResult = z.infer<typeof EvalsSuitesCheckResultSchema>;

export const EvalsSuitesSaveParamsSchema = z
  .object({
    /** A new suite's file is `<id>.yaml`. */
    file: EvalSuiteFileNameSchema,
    /** The `revision` read with the document; `null` makes a new file and never replaces one. */
    expectedRevision: Revision.nullable(),
    document: EvalSuiteDocumentSchema,
  })
  .strict();
export type EvalsSuitesSaveParams = z.infer<typeof EvalsSuitesSaveParamsSchema>;

export const EvalsSuitesSaveResultSchema = z
  .object({
    file: EvalSuiteFileNameSchema,
    revision: Revision,
    document: EvalSuiteDocumentSchema,
    /** As `evals.suites.list` has it now. It may still have problems that stop it from running. */
    view: EvalSuiteViewSchema,
  })
  .strict();
export type EvalsSuitesSaveResult = z.infer<typeof EvalsSuitesSaveResultSchema>;

export const EvalsCasesFromRunParamsSchema = z
  .object({
    runId: z.string().min(1),
    /** The suite it is for: ids are kept apart from its own, and a check it already makes is not suggested. */
    document: EvalSuiteDocumentSchema.optional(),
  })
  .strict();
export type EvalsCasesFromRunParams = z.infer<typeof EvalsCasesFromRunParamsSchema>;

export const EvalsCasesFromRunResultSchema = z
  .object({
    /** An item for a document's `cases`. */
    case: z.object({ id: EvalIdSchema }).catchall(z.unknown()),
    workflow: z.object({ id: z.string(), version: z.string() }).strict(),
    /** Inputs the run was given that the case does not hold, and why. */
    missing: z.array(z.object({ name: z.string(), message: z.string() }).strict()),
    /** What else a person should know before using it. */
    notes: z.array(z.string()),
  })
  .strict();
export type EvalsCasesFromRunResult = z.infer<typeof EvalsCasesFromRunResultSchema>;
