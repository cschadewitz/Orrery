/**
 * Artifacts are the unit of hand-off between SDLC steps.
 *
 * Following the AI-native SDLC playbook, each stage ends by committing a
 * durable artifact (intent.md -> spec.md -> plan.md -> code/PR -> test report
 * -> review -> deploy report). The next stage's prompt is rendered from a
 * template *plus* the previous artifacts. Orrery never forwards raw chat
 * transcripts between agents; only artifacts cross step boundaries.
 */
import { z } from "zod";

/** Kinds shipped with Orrery. Plugins may register additional kinds. */
export const BUILTIN_ARTIFACT_KINDS = [
  "request", // the user's original feature/system request, normalised
  "decomposition", // request broken into work items (front matter: items[])
  "intent", // Plan stage: intent.md
  "spec", // Design stage: spec.md (requirements + design)
  "plan", // Build stage: implementation plan
  "implementation", // Build stage: summary of code changes (branch, commits, files)
  "test-report", // Test stage
  "review", // Deploy stage: review report (front matter: verdict)
  "deploy-report", // Deploy stage
  "metrics-report", // Maintain stage
  "decision", // any agent- or human-made decision (front matter: choice)
  "risk-register", // planning: risks with likelihood/impact (front matter: risks[])
  "decision-matrix", // planning: weighted options for one decision (front matter: criteria[], options[])
  "schedule", // planning: the computed dispatch order with reasons
  "generic",
] as const;

export type BuiltinArtifactKind = (typeof BUILTIN_ARTIFACT_KINDS)[number];

export const ArtifactKindSchema = z
  .string()
  .min(1)
  .regex(/^[a-z0-9][a-z0-9-]*$/, "artifact kinds are kebab-case");
export type ArtifactKind = z.infer<typeof ArtifactKindSchema>;

export const ArtifactProvenanceSchema = z.object({
  runId: z.string(),
  stepRunId: z.string().optional(),
  nodeId: z.string().optional(),
  agentSessionId: z.string().optional(),
  agentId: z.string().optional(),
  hostId: z.string().optional(),
});
export type ArtifactProvenance = z.infer<typeof ArtifactProvenanceSchema>;

export const ArtifactSchema = z.object({
  id: z.string(),
  kind: ArtifactKindSchema,
  /** Logical name within a run, e.g. "spec" or "review-2". Defaults to kind. */
  name: z.string(),
  /** Absolute path on the host where the artifact was materialised, if any. */
  path: z.string().optional(),
  mediaType: z.string().default("text/markdown"),
  contentHash: z.string(),
  size: z.number().int().nonnegative(),
  /** Monotonic per (run, name); a re-run of a step produces version+1. */
  version: z.number().int().positive(),
  producedBy: ArtifactProvenanceSchema,
  /** Artifacts this one was derived from (inputs to the producing step). */
  parents: z.array(z.string()).default([]),
  /** Structured data lifted from front matter / JSON body. */
  data: z.record(z.string(), z.unknown()).default({}),
  createdAt: z.string(),
});
export type Artifact = z.infer<typeof ArtifactSchema>;

/** Validation rules a node can attach to an artifact it expects. */
export const ArtifactValidationSchema = z.object({
  /** Front-matter fields that must be present and non-empty. Exact keys precede dotted paths. */
  requiredFields: z.array(z.string()).optional(),
  /** Allowed values per front-matter field (exact key or dotted path), e.g. { verdict: ["approve"] }. */
  fieldValues: z.record(z.string(), z.array(z.string())).optional(),
  /** Minimum body length in characters (guards against empty files). */
  minBodyLength: z.number().int().nonnegative().optional(),
});
export type ArtifactValidation = z.infer<typeof ArtifactValidationSchema>;

/**
 * What a node promises to produce. `path` is a template rendered against the
 * step context, e.g. ".orrery/artifacts/{{workItem.slug}}/spec.md".
 */
export const ArtifactSpecSchema = z.object({
  kind: ArtifactKindSchema,
  name: z.string().optional(),
  path: z.string(),
  mediaType: z.string().optional(),
  required: z.boolean().default(true),
  validate: ArtifactValidationSchema.optional(),
});
export type ArtifactSpec = z.infer<typeof ArtifactSpecSchema>;

/**
 * How a node refers to artifacts it consumes. Resolution order: an explicit
 * `fromNode` beats `kind`/`name` lookups; `latest` picks the highest version
 * visible to the run (including parent runs, so sub-workflows see their
 * caller's artifacts).
 */
export const ArtifactRefSchema = z.object({
  kind: ArtifactKindSchema.optional(),
  name: z.string().optional(),
  fromNode: z.string().optional(),
  /** Alias used in the template context (`inputs.<as>`). Defaults to the resolved artifact's name. */
  as: z.string().optional(),
  required: z.boolean().default(true),
});
export type ArtifactRef = z.infer<typeof ArtifactRefSchema>;

/**
 * A typed step result (#1172): the agent's final answer, as JSON that matches `schema`.
 * A driver that supports it asks the agent for that shape (Codex's `turn/start`
 * `outputSchema`); the engine checks the answer and records it as an artifact of `kind`,
 * named `name` (default: the node id), with media type `application/json`.
 */
export const StepOutputSchema = z.object({
  /** A JSON Schema whose root is `type: object`. */
  schema: z.record(z.string(), z.unknown()),
  kind: ArtifactKindSchema.default("generic"),
  name: z.string().min(1).optional(),
});
export type StepOutput = z.infer<typeof StepOutputSchema>;

const StepReviewBase = {
  kind: ArtifactKindSchema.default("review"),
  name: z.string().min(1).optional(),
};

/**
 * A code review step (#1176): the agent runs its own code review of `target` in a session that
 * cannot write, instead of a prompt, and the engine records the findings as an artifact of
 * `kind` (default `review`), named `name` (default: the node id), with media type
 * `text/markdown`. Only drivers that run a review read-only take it (`codex-app-server`).
 */
export const StepReviewSchema = z.discriminatedUnion("target", [
  /** The workspace's staged, unstaged and untracked changes. */
  z.object({ target: z.literal("uncommitted-changes"), ...StepReviewBase }),
  /** The changes against `branch` (its merge base with HEAD). */
  z.object({
    target: z.literal("base-branch"),
    branch: z
      .string()
      .min(1)
      .regex(/^[^-\s][^\s]*$/, "a branch name, not an option"),
    ...StepReviewBase,
  }),
  /** The changes one commit introduced. */
  z.object({
    target: z.literal("commit"),
    sha: z.string().regex(/^[0-9a-fA-F]{4,64}$/, "a commit sha"),
    title: z.string().min(1).optional(),
    ...StepReviewBase,
  }),
]);
export type StepReview = z.infer<typeof StepReviewSchema>;

/**
 * A command step (#1180): the agent's own sandbox runs `run` (an argv vector, no shell unless
 * it names one) without a model turn, once Orrery's policy allows it as it would the agent's
 * command. The engine records `{ exitCode, stdout, stderr }` as an artifact of `kind` (default
 * `command`), named `name` (default: the node id), with media type `application/json`; a
 * command that exits non-zero fails the step after that. Only drivers that run one take it
 * (`codex-app-server`).
 */
export const StepCommandSchema = z.object({
  run: z
    .array(z.string())
    .min(1)
    .refine((argv) => argv[0] !== "", "the command's first word is the program to run"),
  kind: ArtifactKindSchema.default("command"),
  name: z.string().min(1).optional(),
});
export type StepCommand = z.infer<typeof StepCommandSchema>;

/** Why `schema` cannot be a step's output schema, or undefined when it can. */
export function stepOutputSchemaProblem(schema: Record<string, unknown>): string | undefined {
  if (schema.type !== "object") return "the output schema's root must be 'type: object'";
  try {
    z.fromJSONSchema(schema);
  } catch (error) {
    return `the output schema is not a JSON Schema Orrery can check: ${error instanceof Error ? error.message : String(error)}`;
  }
  return undefined;
}

/**
 * Checks an agent's final answer against a step's output schema: the parsed value, or why it
 * does not match (not JSON, or JSON of another shape).
 */
export function checkStepOutput(
  schema: Record<string, unknown>,
  answer: string | undefined,
): { value: Record<string, unknown> } | { problem: string } {
  if (answer === undefined || !answer.trim()) return { problem: "the agent gave no final answer" };
  let value: unknown;
  try {
    value = JSON.parse(answer);
  } catch {
    return { problem: "the agent's final answer is not JSON" };
  }
  const result = z.fromJSONSchema(schema).safeParse(value);
  if (!result.success) {
    const issues = result.error.issues
      .slice(0, 5)
      .map((i) => `${i.path.length ? i.path.join(".") : "(root)"}: ${i.message}`);
    return { problem: `the agent's final answer does not match the output schema (${issues.join("; ")})` };
  }
  return { value: result.data as Record<string, unknown> };
}
