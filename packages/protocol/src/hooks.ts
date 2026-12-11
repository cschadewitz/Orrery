/**
 * Hooks over the daemon (#1938, protocol 2.130; incubating flag `hooks`, docs/hooks.md): which hooks
 * exist and what each last did.
 *
 * - `hooks.list`, `hooks.get` (`config.read`): every hook the active configuration generation
 *   declares (the daemon's own, and its workflows' and nodes'), each as a `HookView`: its reference
 *   and id, scope, source, events, matcher, handler kind, whether it is enabled and in a counted
 *   source, its trust state, and its last delivery's outcome. A view never carries a command's
 *   program, arguments, environment or an `http` handler's address, headers or signing key: only
 *   the handler's kind. Configuration text beyond that is `config.get`'s to show.
 * - `hooks.changed` (subscriptions.ts): a store-wide scoped invalidation, sent to a subscriber
 *   holding `config.read`, when the hooks a client would read may differ: a generation was
 *   activated, trust changed, a delivery ended. It names no hook. A client re-reads `hooks.list`.
 *
 * A last outcome is the hook journal's own record: ids, the event's name, the delivery's state,
 * attempt numbers and a fixed reason code. Never an envelope, a hook's stdout or stderr, a reason
 * it wrote, or an error's message.
 *
 * The methods are in `hello.methods` only while the flag is on: with it off they answer as an
 * unknown method does (`PROTOCOL_METHOD`), so a 2.129 client and a newer daemon with the flag off
 * see nothing new. Both are reads, so a `--read-only` daemon lists them too. 2.131 adds the run
 * log's side: the `hook.ran` event (`@orrery/core` `HookRanPayloadSchema`), `hooks` on an
 * `agent.permission` rule, and the hook note on a permission ask (`HookAskNoteSchema`).
 */
import { z } from "zod";
// The node-free subpath, not the package root: the renderer bundles this package. See runs.ts.
import {
  HookEventNameSchema,
  HookRefSchema,
  HookRanIdSchema,
  HookReasonCodeSchema,
  HOOK_SCOPES,
} from "@orrery/core/schemas";

export const HOOKS_LIST_METHOD = "hooks.list";
export const HOOKS_GET_METHOD = "hooks.get";
export const HOOK_READ_METHODS = [HOOKS_LIST_METHOD, HOOKS_GET_METHOD] as const;

/**
 * Why a hook may not run (the trust store's `HookUntrustedReason`): never trusted or revoked; its
 * definition, program location or bytes changed since; its program cannot be read; or its pinned
 * copy is damaged.
 */
export const HOOK_UNTRUSTED_REASONS = [
  "untrusted",
  "definition-changed",
  "program-moved",
  "program-changed",
  "program-unreadable",
  "pinned-copy-damaged",
] as const;

/**
 * Whether the trust store would let the hook run now. `unknown`: the check itself could not be
 * made (the store could not be read); a hook in that state does not run either.
 */
export const HookTrustViewSchema = z.discriminatedUnion("state", [
  z.object({ state: z.literal("trusted") }).strict(),
  z.object({ state: z.literal("untrusted"), reason: z.enum(HOOK_UNTRUSTED_REASONS) }).strict(),
  z.object({ state: z.literal("unknown") }).strict(),
]);
export type HookTrustView = z.infer<typeof HookTrustViewSchema>;

/** A hook's most recent delivery, from the hook journal: codes and ids only. */
export const HookLastOutcomeSchema = z
  .object({
    deliveryId: z.string(),
    event: HookEventNameSchema,
    /** `pending` and `running` are not final; the others are. */
    state: z.enum(["pending", "running", "succeeded", "failed", "skipped"]),
    /** Why the last attempt failed or why it was skipped, by fixed code. */
    reasonCode: HookReasonCodeSchema.optional(),
    attempts: z.number().int().nonnegative(),
    runId: z.string().optional(),
    stepRunId: z.string().optional(),
    /** When it last changed, by the daemon's clock. */
    at: z.string(),
  })
  .strict();
export type HookLastOutcome = z.infer<typeof HookLastOutcomeSchema>;

/** A matcher as declared: each field one pattern or a list of them. */
export const HookMatchViewSchema = z.record(z.string(), z.union([z.string(), z.array(z.string())]));

export const HookViewSchema = z
  .object({
    /** The reference that names it uniquely: `daemon/<id>`, `workflow/<wf>/<id>`, `node/<wf>/<node>/<id>`. */
    hookRef: HookRefSchema,
    /** Its id as declared, unique within its scope's list. */
    hookId: HookRanIdSchema,
    scope: z.enum(HOOK_SCOPES),
    /** Where it is declared: `daemon`, `workflow/<workflowId>` or `node/<workflowId>/<nodeId>`. */
    source: z.string(),
    workflowId: z.string().optional(),
    nodeId: z.string().optional(),
    events: z.array(HookEventNameSchema).min(1),
    match: HookMatchViewSchema.optional(),
    /** The handler's kind only; its program, address and environment are not in a view. */
    handler: z.enum(["command", "http"]),
    /** `enabled: false` in its definition: declared, never run. */
    enabled: z.boolean(),
    /** Whether its scope is one `hooks.sources` counts: a hook outside one never runs. */
    counted: z.boolean(),
    trust: HookTrustViewSchema,
    /** Absent when the journal holds no delivery of it. */
    lastOutcome: HookLastOutcomeSchema.optional(),
  })
  .strict();
export type HookView = z.infer<typeof HookViewSchema>;

export const HooksListParamsSchema = z
  .object({
    /** Only hooks declared in this scope. */
    scope: z.enum(HOOK_SCOPES).optional(),
    /** Only hooks that name this event. */
    event: HookEventNameSchema.optional(),
    /** Only hooks of this workflow and its nodes. */
    workflowId: z.string().min(1).optional(),
  })
  .strict();
export type HooksListParams = z.infer<typeof HooksListParamsSchema>;

export const HooksListResultSchema = z.object({
  /** In scope order (daemon, workflow, node), then declaration order. */
  hooks: z.array(HookViewSchema),
  asOf: z.string(),
});
export type HooksListResult = z.infer<typeof HooksListResultSchema>;

export const HooksGetParamsSchema = z.object({ hookRef: HookRefSchema }).strict();
export type HooksGetParams = z.infer<typeof HooksGetParamsSchema>;

/** `hook: null` when the active generation declares no hook by that reference. */
export const HooksGetResultSchema = z.object({ hook: HookViewSchema.nullable(), asOf: z.string() });
export type HooksGetResult = z.infer<typeof HooksGetResultSchema>;

export const HOOKS_CHANGED = "hooks.changed";

/** `hooks.changed`: re-read `hooks.list`. Names no hook; not a cursor. */
export const HooksChangedParamsSchema = z.object({
  subscriptionId: z.string(),
  /** When the change was seen, by the daemon's clock. Not a cursor. */
  at: z.string(),
});
export type HooksChangedParams = z.infer<typeof HooksChangedParamsSchema>;

/**
 * The hooks behind a permission ask (2.131), on its `context.hook` (`inputs.list`, `inputs.open`):
 * each hook whose `tool.pre` answer turned a call Orrery would have allowed into this ask. Ids and
 * the decision only: a reason or note a hook wrote is not carried. A note this build does not know
 * is not shown.
 */
export const HookAskNoteSchema = z
  .object({
    hooks: z
      .array(z.object({ hookRef: HookRefSchema, hookId: HookRanIdSchema, decision: z.literal("ask") }).strict())
      .min(1)
      .max(8),
  })
  .strict();
export type HookAskNote = z.infer<typeof HookAskNoteSchema>;
