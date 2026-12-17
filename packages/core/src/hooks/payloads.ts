/**
 * Hooks (#1950, experimental flag `hooks`; docs/hooks.md): each event's payload, beyond the run,
 * step and daemon context the envelope carries. A lifecycle event carries the same payload, so
 * building an envelope bounds and redacts it but never reshapes it.
 *
 * What a payload never holds: configuration text, credentials or credential ids, tokens, sidecar
 * digests, launch input values (only their names), and the text of a prompt, tool output or
 * memory note except where the hook set `payload: full` (otherwise only its length and digest).
 * Every object is strict, so a field not listed here is refused rather than passed on.
 *
 * Each payload comes in two modes, `summary` and `full` (`HookPayloadModeSchema`, the values of a
 * definition's `payload` setting). A summary payload cannot hold content text or a path outside
 * the workspace: its content is length and digest only (`HookSummaryContentSchema`) and its paths
 * are workspace-relative or `<outside>` (`HookSummaryPathSchema`). `HOOK_FULL_PAYLOAD_SCHEMAS` is
 * the full form and `HOOK_SUMMARY_PAYLOAD_SCHEMAS` the summary form.
 *
 * `HOOK_PAYLOAD_SCHEMAS` is what a lifecycle event carries, inside Orrery, before an envelope is
 * built from it: the full form, except that `artifact.recorded` must carry the store's `digest`.
 * That digest is of the content as stored, which is not what any redaction of the envelope saw, so
 * on an envelope (either mode) `artifact.recorded.digest` is optional, and the envelope builder
 * omits it: no path from the store to a hook yet attests that a digest reflects the content after
 * delivery redaction (docs/hooks.md, "The envelope").
 */
import { z } from "zod";
import { RunOutcomeSchema } from "../model/run.js";
import { HOOK_EVENTS, type HookEventName } from "./events.js";
import { HOOK_LIMITS } from "./limits.js";

const id = z.string().min(1);
const count = z.number().int().nonnegative();
/** An error code, as `OrreryError.code` spells it. */
const code = z.string().min(1).max(64);

/** A text field cut to its bound, with the length it had before. */
export const HookTextSchema = z
  .strictObject({ text: z.string().max(HOOK_LIMITS.textChars), length: count })
  .refine((value) => value.text.length <= value.length, { error: "text is longer than its stated length" });
export type HookText = z.infer<typeof HookTextSchema>;

/** How much of the run a payload carries: a hook definition's `payload` setting; absent is `summary`. */
export const HookPayloadModeSchema = z.enum(["summary", "full"]);
export type HookPayloadMode = z.infer<typeof HookPayloadModeSchema>;

const digest = z.string().regex(/^sha256:[0-9a-f]{64}$/, "a digest is sha256:<64 hex digits>");

/** Content that travels as its length and SHA-256 digest, and as text only with `payload: full`. */
export const HookContentSchema = z.strictObject({ length: count, digest, text: z.string().optional() });
export type HookContent = z.infer<typeof HookContentSchema>;

/** Content in a `summary` payload: its length and digest, and never its text. */
export const HookSummaryContentSchema = z.strictObject({ length: count, digest });

/** What a path outside the workspace is in a `summary` payload. */
export const HOOK_OUTSIDE_PATH = "<outside>";

/** An absolute path on any platform: `/x`, `\\x`, `C:/x`, `C:\\x`. */
const ABSOLUTE_PATH = /^(?:[\\/]|[A-Za-z]:[\\/])/;

/** A path in a `summary` payload: workspace-relative, or `<outside>`. Never absolute. */
export const HookSummaryPathSchema = z
  .string()
  .min(1)
  .refine((path) => !ABSOLUTE_PATH.test(path), {
    error: `a summary payload's paths are workspace-relative or ${HOOK_OUTSIDE_PATH}; absolute paths need payload: full`,
  });

/** Where a run is being admitted from. `trigger` is for feedback triggers, when they land. */
export const HookRunOriginSchema = z.enum(["local", "delegated", "trigger"]);
/** How a step ended. */
export const HookStepEndSchema = z.enum(["completed", "failed", "cancelled", "skipped"]);
/** How a tool call ended. */
export const HookToolEndSchema = z.enum(["completed", "failed"]);
/** What decided a tool call: the values of `agent.permission`'s `rule.basis`. */
export const HookPermissionBasisSchema = z.enum([
  "protected",
  "rule",
  "default",
  "command-restricted",
  "unverified-identity",
  "judged",
]);
/** The kind of a person's input. */
export const HookInputKindSchema = z.enum(["decision", "permission", "question"]);
/**
 * A memory note's kind, level, owner and place (by kind only), spelled as project memory spells
 * them (`model/memory.ts`). Listed here rather than imported, so that nothing in core outside the
 * barrels imports project memory while its flag is off; a test keeps the lists equal.
 */
export const HookMemoryKindSchema = z.enum(["preference", "convention", "lesson", "person", "rationale", "context"]);
export const HookMemoryLevelSchema = z.enum(["L1", "L2", "L3"]);
export const HookMemoryOwnerSchema = z.enum(["shared", "user"]);
export const HookMemoryPlaceSchema = z.enum(["everywhere", "project", "repo"]);
/** A remote daemon's state, or a step it refused. */
export const HookRemoteStateSchema = z.enum(["reachable", "unreachable", "refused"]);

/** An artifact's digest as the store records it: required inside Orrery, optional on an envelope. */
const storeDigest = z.string().min(1);

/**
 * What tells the forms apart: content, paths, and whether `artifact.recorded` must carry the
 * store's digest (a lifecycle event) or may leave it out (an envelope, in either mode).
 */
interface ModeFields {
  content: typeof HookContentSchema | typeof HookSummaryContentSchema;
  path: z.ZodType<string>;
  artifactDigest: z.ZodString | z.ZodOptional<z.ZodString>;
}

const LIFECYCLE: { content: typeof HookContentSchema; path: z.ZodString; artifactDigest: z.ZodString } = {
  content: HookContentSchema,
  path: z.string().min(1),
  artifactDigest: storeDigest,
};
const FULL: { content: typeof HookContentSchema; path: z.ZodString; artifactDigest: z.ZodOptional<z.ZodString> } = {
  ...LIFECYCLE,
  artifactDigest: storeDigest.optional(),
};
const SUMMARY: {
  content: typeof HookSummaryContentSchema;
  path: typeof HookSummaryPathSchema;
  artifactDigest: z.ZodOptional<z.ZodString>;
} = {
  content: HookSummaryContentSchema,
  path: HookSummaryPathSchema,
  artifactDigest: storeDigest.optional(),
};

const shapesFor = <M extends ModeFields>({ content, path, artifactDigest }: M) => {
  /** A tool call as Orrery decides it. Paths are workspace-relative, or `<outside>` in a summary. */
  const toolCall = {
    toolCallId: id.optional(),
    tool: id,
    kind: id.optional(),
    title: HookTextSchema,
    paths: z.array(path),
  };
  return {
    "run.admit": {
      /** Launch input names, never their values. */
      inputNames: z.array(id),
      origin: HookRunOriginSchema,
      /** The verified principal asking, when there is one. Never a credential id. */
      actorPrincipalId: id.optional(),
      parentRunId: id.optional(),
    },
    "step.pre": { inputArtifactIds: z.array(id) },
    "prompt.pre": {
      /** 0 for the step's first prompt, then 1, 2, … for follow-ups. */
      followUp: count,
      prompt: content,
    },
    /** The decision Orrery reached before any hook ran, and what decided it. A deny never gets here. */
    "tool.pre": { ...toolCall, decision: z.enum(["allow", "ask"]), basis: HookPermissionBasisSchema },
    "permission.request": {
      ...toolCall,
      basis: HookPermissionBasisSchema,
      options: z.array(z.strictObject({ id, label: z.string() })),
    },
    "step.completing": {
      /** The deliverables collected, after Orrery's own checks. */
      artifacts: z.array(z.strictObject({ id, kind: id, size: count })),
      /** Follow-ups this step may still send (`completion.maxFollowUps` less those used). */
      followUpsLeft: count,
    },
    "memory.admitting": {
      noteId: id,
      kind: HookMemoryKindSchema,
      owner: HookMemoryOwnerSchema,
      place: HookMemoryPlaceSchema,
      level: HookMemoryLevelSchema,
      text: content,
    },
    "run.started": {},
    "run.paused": { reason: HookTextSchema.optional() },
    "run.resumed": {},
    "run.finished": {
      status: z.enum(["completed", "failed", "cancelled"]),
      outcome: RunOutcomeSchema,
      errorCode: code.optional(),
      durationMs: count,
    },
    "step.started": { inputArtifactIds: z.array(id) },
    "step.waiting": { on: id, detail: HookTextSchema.optional() },
    "step.finished": {
      status: HookStepEndSchema,
      errorCode: code.optional(),
      retryable: z.boolean().optional(),
    },
    "node.transition": {
      from: id,
      to: id,
      /** The edge's label, or the choice that routed here. */
      label: z.string().optional(),
    },
    "agent.session.opened": { sessionId: id, driver: id.optional(), model: id.optional() },
    "agent.session.closed": { sessionId: id, errorCode: code.optional() },
    "tool.post": {
      toolCallId: id.optional(),
      /** Absent when the agent's update names no tool, only a title and kind. */
      tool: id.optional(),
      kind: id.optional(),
      title: HookTextSchema,
      status: HookToolEndSchema,
      durationMs: count.optional(),
      output: content.optional(),
    },
    "permission.decided": {
      toolCallId: id.optional(),
      decision: id,
      basis: HookPermissionBasisSchema.optional(),
      rule: z.strictObject({ layer: z.enum(["config", "sidecar", "default"]), index: count.optional() }).optional(),
      /** The hooks that made this decision stricter, and what each said. */
      hooks: z.array(z.strictObject({ hookId: id, decision: z.enum(["ask", "deny"]) })).optional(),
    },
    "input.opened": {
      requestId: id,
      kind: HookInputKindSchema,
      question: HookTextSchema,
      options: z.array(z.strictObject({ id, label: z.string() })),
    },
    "input.answered": {
      requestId: id,
      kind: HookInputKindSchema,
      /** The chosen option's id. */
      answer: id,
      answeredByPrincipalId: id.optional(),
    },
    "artifact.recorded": {
      artifactId: id,
      kind: id,
      name: id,
      size: count,
      /**
       * The store's digest of the content. A lifecycle event carries it; an envelope may leave it
       * out, and the envelope builder does, because it is not a digest of what was redacted.
       */
      digest: artifactDigest,
    },
    "plan.changed": { planId: id, change: id, itemIds: z.array(id) },
    "memory.changed": {
      noteId: id,
      change: id,
      owner: HookMemoryOwnerSchema,
      place: HookMemoryPlaceSchema,
    },
    "remote.changed": { remoteId: id, state: HookRemoteStateSchema, reasonCode: code.optional() },
    "config.applied": {
      generationId: id,
      /** The applied file's SHA-256 revision. Never its text. */
      revision: id,
    },
    "daemon.started": {},
    "daemon.stopping": {},
  } satisfies Record<HookEventName, z.ZodRawShape>;
};

const lifecycleShapes = shapesFor(LIFECYCLE);
const fullShapes = shapesFor(FULL);
const summaryShapes = shapesFor(SUMMARY);

/**
 * Each event's payload as a lifecycle event carries it, inside Orrery: the full form, with
 * `artifact.recorded`'s store digest required. Never an envelope's payload.
 */
export const HOOK_PAYLOAD_SCHEMAS = Object.fromEntries(
  HOOK_EVENTS.map((event) => [event, z.strictObject(lifecycleShapes[event])]),
) as { readonly [E in HookEventName]: z.ZodObject<(typeof lifecycleShapes)[E], z.core.$strict> };

/** Each event's payload in a `full` envelope: content text optional, paths as given, no store digest needed. */
export const HOOK_FULL_PAYLOAD_SCHEMAS = Object.fromEntries(
  HOOK_EVENTS.map((event) => [event, z.strictObject(fullShapes[event])]),
) as { readonly [E in HookEventName]: z.ZodObject<(typeof fullShapes)[E], z.core.$strict> };

/** Each event's payload in summary form: no content text, no absolute path. */
export const HOOK_SUMMARY_PAYLOAD_SCHEMAS = Object.fromEntries(
  HOOK_EVENTS.map((event) => [event, z.strictObject(summaryShapes[event])]),
) as { readonly [E in HookEventName]: z.ZodObject<(typeof summaryShapes)[E], z.core.$strict> };

export type HookPayload<E extends HookEventName> = z.infer<(typeof HOOK_PAYLOAD_SCHEMAS)[E]>;
export type HookFullPayload<E extends HookEventName> = z.infer<(typeof HOOK_FULL_PAYLOAD_SCHEMAS)[E]>;
export type HookSummaryPayload<E extends HookEventName> = z.infer<(typeof HOOK_SUMMARY_PAYLOAD_SCHEMAS)[E]>;
