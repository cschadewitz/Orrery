/**
 * Hooks over the daemon (#1938, protocol 2.130; experimental flag `hooks`, docs/hooks.md): which hooks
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
import { ProtocolVersionSchema, type ProtocolVersion } from "./version.js";
// The node-free subpath, not the package root: the renderer bundles this package. See runs.ts.
import {
  HOOK_DECISION_VALUES,
  HookAssuranceSchema,
  HookEnvelopeRunSchema,
  HookEnvelopeStepSchema,
  HookEventNameSchema,
  LifecycleEventSchema,
  HookRefSchema,
  HookRanIdSchema,
  HookReasonCodeSchema,
  HOOK_SCOPES,
  HOOK_LIMITS,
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
    handler: z.enum(["command", "http", "mcp", "orrery"]),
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

/**
 * The notes `permission.request` hooks answered an ask with (2.163, #2251), on its own
 * `context.hookNotes` (`inputs.list`, `inputs.open`, the run log's `human.requested`): each hook by
 * reference and id, and the text it answered `continue` with, for the person to read on the ask's
 * card. A hook's own words, never Orrery's: redacted of the run's secrets, at most
 * `HOOK_LIMITS.noteChars` characters, at most 8, and never an answer to the ask (a hook never
 * answers one). Its own key, not part of `context.hook`, so a client before 2.163 that parses
 * `context.hook` strictly still reads it and ignores this. A note this build does not know is not shown.
 */
export const HookAskNotesSchema = z
  .object({
    notes: z
      .array(
        z
          .object({
            hookRef: HookRefSchema,
            hookId: HookRanIdSchema,
            note: z.string().min(1).max(HOOK_LIMITS.noteChars),
          })
          .strict(),
      )
      .min(1)
      .max(8),
  })
  .strict();
export type HookAskNotes = z.infer<typeof HookAskNotesSchema>;

/**
 * Hooks over the daemon, the owner's acts (#1944, protocol 2.132-2.134; experimental flag `hooks`,
 * docs/hooks.md "Permissions and protocol"). All behind the flag, as the reads are: with it off
 * they are `PROTOCOL_METHOD` and not in `hello.methods`.
 *
 * - 2.132 `hooks.trust`, `hooks.revoke` (`hooks.trust`, owner preset only): trust is two steps, as
 *   `orrery hooks trust` is. Without `reviewed`, `hooks.trust` trusts nothing and answers the
 *   review (definition digest, program path and digest, interpreter path); with it, the store
 *   trusts exactly that or refuses `REVISION_STALE` if the definition or program changed since.
 *   Applying a configuration never trusts anything. Each act is audited by reference and digests
 *   only. The error codes `HOOK_UNTRUSTED`, `HOOK_REFUSED` and `HOOK_BLOCKED` are this minor's.
 * - 2.133 `hooks.test` (`hooks.trust`): one run of a trusted hook against a fixture event or a
 *   recorded one, through the delivery's own launch checks, runner and containment. Its decision
 *   is reported, never applied; nothing is recorded. Fixed codes and ids only. It runs the real
 *   program, which may have external effects: no journal or gate change is not "no effects". Only
 *   after the daemon's authoritative writable-roots check: a daemon without one does not offer it,
 *   and a missing or failing check is `HOOK_REFUSED` (`writable-roots-unavailable`).
 * - 2.134 `hooks.deliveries.list` (`config.read`; a delivery in a run only to a caller that may
 *   read that run, as `hooks.list`'s last outcome) and `hooks.deliveries.retry` (`hooks.trust`):
 *   a `failed` delivery with an attempt left goes back to `pending` under the same `deliveryId`.
 *
 * The acts (`hooks.trust`, `hooks.revoke`, `hooks.test`, `hooks.deliveries.retry`) are absent from
 * a `--read-only` daemon; `hooks.deliveries.list` is a read and is not.
 */
export const HOOKS_TRUST_METHOD = "hooks.trust";
export const HOOKS_REVOKE_METHOD = "hooks.revoke";
export const HOOKS_TEST_METHOD = "hooks.test";
export const HOOKS_DELIVERIES_LIST_METHOD = "hooks.deliveries.list";
export const HOOKS_DELIVERIES_RETRY_METHOD = "hooks.deliveries.retry";
/** The acts: owner-only (`hooks.trust`), and absent from a `--read-only` daemon. */
export const HOOK_ACT_METHODS = [
  HOOKS_TRUST_METHOD,
  HOOKS_REVOKE_METHOD,
  HOOKS_TEST_METHOD,
  HOOKS_DELIVERIES_RETRY_METHOD,
] as const;

/** The hook error codes (2.132). `details.hookRef` names the hook; `details.reason` is a fixed code. */
export const HOOK_ERROR_CODES = ["HOOK_UNTRUSTED", "HOOK_REFUSED", "HOOK_BLOCKED"] as const;

/** Why `hooks.test` (or `hooks.trust`, `hooks.deliveries.retry`) refused, `HOOK_REFUSED`'s `details.reason`. */
export const HOOK_REFUSAL_REASONS = [
  "not-declared",
  "disabled",
  "handler-unavailable",
  "event-not-handled",
  "event-invalid",
  "event-unavailable",
  "context-unavailable",
  "envelope-too-large",
  "program-in-writable-root",
  "trust-check-failed",
  "writable-roots-unavailable",
  "no-containment",
  "delivery-unknown",
] as const;

const Digest = z.string().regex(/^sha256:[0-9a-f]{64}$/, "a sha256:<hex> digest");

/** What trusting a hook would record (`HookTrustStore.inspect`): what the owner reviews. */
export const HookTrustReviewViewSchema = z
  .object({
    hookRef: HookRefSchema,
    definitionDigest: Digest,
    /** The program's real path on the daemon's host. */
    programPath: z.string().min(1).optional(),
    programDigest: Digest.optional(),
    /** The interpreter's or shell's absolute path. */
    interpreterPath: z.string().min(1).optional(),
  })
  .strict();
export type HookTrustReviewView = z.infer<typeof HookTrustReviewViewSchema>;

export const HooksTrustParamsSchema = z
  .object({
    hookRef: HookRefSchema,
    /**
     * Exactly what was reviewed, from a `hooks.trust` answer without it. Absent: nothing is
     * trusted, and the answer is the review.
     */
    reviewed: z
      .object({
        definitionDigest: Digest,
        programDigest: Digest.optional(),
        interpreterPath: z.string().min(1).optional(),
      })
      .strict()
      .optional(),
  })
  .strict();
export type HooksTrustParams = z.infer<typeof HooksTrustParamsSchema>;

export const HooksTrustResultSchema = z.discriminatedUnion("trusted", [
  z.object({ trusted: z.literal(false), review: HookTrustReviewViewSchema, asOf: z.string() }).strict(),
  z
    .object({
      trusted: z.literal(true),
      hookRef: HookRefSchema,
      trustHash: Digest,
      programDigest: Digest.optional(),
      trustedAt: z.string(),
      asOf: z.string(),
    })
    .strict(),
]);
export type HooksTrustResult = z.infer<typeof HooksTrustResultSchema>;

export const HooksRevokeParamsSchema = z.object({ hookRef: HookRefSchema }).strict();
export type HooksRevokeParams = z.infer<typeof HooksRevokeParamsSchema>;
/** `revoked: false` when the hook was not trusted. Applies at every run's next hook call. */
export const HooksRevokeResultSchema = z
  .object({ hookRef: HookRefSchema, revoked: z.boolean(), asOf: z.string() })
  .strict();
export type HooksRevokeResult = z.infer<typeof HooksRevokeResultSchema>;

/**
 * The event `hooks.test` runs a hook against: a fixture (a version 1 lifecycle event, with the run
 * and step context its envelope needs when it names them), or a recorded event of a run the caller
 * may read, by its log's `seq` (and `index` among the lifecycle events that record maps to).
 */
export const HookTestFixtureSchema = z
  .object({
    event: LifecycleEventSchema,
    run: HookEnvelopeRunSchema.optional(),
    step: HookEnvelopeStepSchema.optional(),
  })
  .strict();
export const HookTestRecordedSchema = z
  .object({
    runId: z.string().min(1),
    seq: z.number().int().nonnegative(),
    index: z.number().int().nonnegative().optional(),
  })
  .strict();

export const HooksTestParamsSchema = z
  .object({
    hookRef: HookRefSchema,
    fixture: HookTestFixtureSchema.optional(),
    recorded: HookTestRecordedSchema.optional(),
    /**
     * Protocol 2.178: the protocol this client reads the answer in. The answer's schema is strict, so
     * the route and assurance of a Windows run are left out for one that does not say it knows them
     * (`hooksTestForReader`). An older daemon refuses the parameter, so it is sent only to one at
     * 2.178 or later.
     */
    protocol: ProtocolVersionSchema.optional(),
  })
  .strict()
  .refine((params) => (params.fixture === undefined) !== (params.recorded === undefined), {
    message: "name exactly one of fixture and recorded",
  });
export type HooksTestParams = z.infer<typeof HooksTestParamsSchema>;

/**
 * One test run. `decision` only from an end a delivery would accept (`verified` in the
 * pid-namespace route on Linux, `observed` with `assurance: job` in the job-object route on
 * Windows); elsewhere `outcome` is `failed` with `completion-unverified`, as a delivery would not take the answer either. Never
 * stdout, stderr, a reason, context or note the hook wrote.
 */
export const HooksTestResultSchema = z
  .object({
    hookRef: HookRefSchema,
    /** The test's own delivery id; never a recorded delivery's. */
    deliveryId: z.string(),
    event: HookEventNameSchema,
    /** Whether its matcher and scope take the event; it runs either way. */
    matched: z.boolean(),
    outcome: z.enum(["ok", "failed"]),
    decision: z.enum(HOOK_DECISION_VALUES).optional(),
    reasonCode: HookReasonCodeSchema.optional(),
    completion: z.enum(["verified", "observed", "unknown", "not-started"]),
    /** What an `observed` end still assures. Only to a client that asks at 2.178 or later (`hooksTestForReader`). */
    assurance: HookAssuranceSchema.optional(),
    /** The route it ran in. `job-object` only to a client that asks at 2.178 or later (`hooksTestForReader`). */
    containment: z.enum(["pid-namespace", "cgroup", "job-object"]).optional(),
    exitCode: z.number().int().nullable(),
    durationMs: z.number().int().nonnegative(),
    asOf: z.string(),
  })
  .strict();
export type HooksTestResult = z.infer<typeof HooksTestResultSchema>;

/** The protocol that first carries `containment: job-object`, `assurance`, and the `protocol` parameter that asks for them (#2073). */
export const HOOKS_JOB_OBJECT_SINCE: ProtocolVersion = { major: 2, minor: 178 };

/** Whether a peer on `version` knows `job-object`, `assurance` and the `protocol` parameter. */
export function hooksJobObjectKnown(version: ProtocolVersion | undefined): boolean {
  const since = HOOKS_JOB_OBJECT_SINCE;
  return (
    version !== undefined &&
    (version.major > since.major || (version.major === since.major && version.minor >= since.minor))
  );
}

/**
 * `result` as a client reading in `reader` may be sent it. An older one is not told a route or an
 * assurance it does not know: what is left is the bare `observed`, never `verified`.
 */
export function hooksTestForReader(result: HooksTestResult, reader: ProtocolVersion | undefined): HooksTestResult {
  if (hooksJobObjectKnown(reader)) return result;
  const { containment, assurance: _later, ...known } = result;
  return containment === undefined || containment === "job-object" ? known : { ...known, containment };
}

/** One delivery from the hook journal: ids, states, attempt numbers and fixed codes only. */
export const HookDeliveryViewSchema = z
  .object({
    deliveryId: z.string(),
    hookRef: HookRefSchema,
    hookId: HookRanIdSchema,
    event: HookEventNameSchema,
    /** Which log its event is in. */
    source: z.enum(["run", "plan", "memory", "daemon"]),
    state: z.enum(["pending", "running", "succeeded", "failed", "skipped"]),
    reasonCode: HookReasonCodeSchema.optional(),
    attempts: z.number().int().nonnegative(),
    /** How many times it was retried after failing (`hooks.deliveries.retry`); absent when never. */
    reopened: z.number().int().positive().optional(),
    runId: z.string().optional(),
    stepRunId: z.string().optional(),
    openedAt: z.string(),
    updatedAt: z.string(),
    /** A pending delivery waiting out its backoff: not before this time. */
    notBefore: z.string().optional(),
    completion: z.enum(["verified", "observed", "unknown", "not-started"]).optional(),
    /** What an `observed` end still assures. Only to a client that asks at 2.178 or later (`hookDeliveryForReader`). */
    assurance: HookAssuranceSchema.optional(),
    exitCode: z.number().int().nullable().optional(),
    durationMs: z.number().int().nonnegative().optional(),
  })
  .strict();
export type HookDeliveryView = z.infer<typeof HookDeliveryViewSchema>;

/** `delivery` as a client reading in `reader` may be sent it: as `hooksTestForReader`. */
export function hookDeliveryForReader(
  delivery: HookDeliveryView,
  reader: ProtocolVersion | undefined,
): HookDeliveryView {
  if (delivery.assurance === undefined || hooksJobObjectKnown(reader)) return delivery;
  const { assurance: _later, ...known } = delivery;
  return known;
}

export const HOOK_DELIVERIES_LIMIT = 500;

export const HooksDeliveriesListParamsSchema = z
  .object({
    hookRef: HookRefSchema.optional(),
    runId: z.string().min(1).optional(),
    state: z.enum(["pending", "running", "succeeded", "failed", "skipped"]).optional(),
    /** At most this many, most recently changed first; 100 by default. */
    limit: z.number().int().min(1).max(HOOK_DELIVERIES_LIMIT).optional(),
    /** Protocol 2.178: the protocol this client reads the answer in, as `hooks.test`'s. */
    protocol: ProtocolVersionSchema.optional(),
  })
  .strict();
export type HooksDeliveriesListParams = z.infer<typeof HooksDeliveriesListParamsSchema>;

export const HooksDeliveriesListResultSchema = z.object({
  /** Most recently changed first. */
  deliveries: z.array(HookDeliveryViewSchema),
  /** More matched than `limit`. */
  truncated: z.boolean(),
  asOf: z.string(),
});
export type HooksDeliveriesListResult = z.infer<typeof HooksDeliveriesListResultSchema>;

export const HooksDeliveriesRetryParamsSchema = z.object({ deliveryId: z.string().min(1) }).strict();
export type HooksDeliveriesRetryParams = z.infer<typeof HooksDeliveriesRetryParamsSchema>;
/** The delivery, `pending` again under the same id. Never with `assurance`: the method names no reader. */
export const HooksDeliveriesRetryResultSchema = z
  .object({ delivery: HookDeliveryViewSchema, asOf: z.string() })
  .strict();
export type HooksDeliveriesRetryResult = z.infer<typeof HooksDeliveriesRetryResultSchema>;
