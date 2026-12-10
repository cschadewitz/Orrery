/**
 * Hooks (#1950, incubating flag `hooks`; docs/hooks.md): each event's payload, beyond the run,
 * step and daemon context the envelope carries. A lifecycle event carries the same payload, so
 * building an envelope bounds and redacts it but never reshapes it.
 *
 * What a payload never holds: configuration text, credentials or credential ids, tokens, sidecar
 * digests, launch input values (only their names), and the text of a prompt, tool output or
 * memory note except where the hook set `payload: full` (otherwise only its length and digest).
 * Every object is strict, so a field not listed here is refused rather than passed on.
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

/** Content that travels as its length and SHA-256 digest, and as text only with `payload: full`. */
export const HookContentSchema = z.strictObject({
  length: count,
  digest: z.string().regex(/^sha256:[0-9a-f]{64}$/, "a digest is sha256:<64 hex digits>"),
  text: z.string().optional(),
});
export type HookContent = z.infer<typeof HookContentSchema>;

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

/** A tool call as Orrery decides it. Paths are workspace-relative, or `<outside>`. */
const toolCall = {
  toolCallId: id.optional(),
  tool: id,
  kind: id.optional(),
  title: HookTextSchema,
  paths: z.array(z.string().min(1)),
};

const shapes = {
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
    prompt: HookContentSchema,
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
    text: HookContentSchema,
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
    output: HookContentSchema.optional(),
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
    digest: z.string().min(1),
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

/** Each event's payload. */
export const HOOK_PAYLOAD_SCHEMAS = Object.fromEntries(
  HOOK_EVENTS.map((event) => [event, z.strictObject(shapes[event])]),
) as { readonly [E in HookEventName]: z.ZodObject<(typeof shapes)[E], z.core.$strict> };

export type HookPayload<E extends HookEventName> = z.infer<(typeof HOOK_PAYLOAD_SCHEMAS)[E]>;
