/**
 * Peer collaboration limits (ADR 0013, "Limits"): every bound the mailbox, the tools, checkpoint
 * delivery and steering enforce, with its default and the ceiling no configuration may raise it
 * past. A refusal names the limit it hit by the key used here.
 *
 * The configuration (`collaboration.limits` in `orrery.config.yaml`, #373) may set any of them
 * within `[1, ceiling]` (`inboxTurns` and the steering bounds may be 0, which turns that path off).
 * Defaults are conservative on purpose: two agents can answer each other indefinitely, and only
 * these bounds stop it (ADR 0013, "Risks").
 *
 * Node-free: re-exported by `@orrery/core/schemas`.
 */
import { z } from "zod";

export interface PeerLimits {
  /** How long a message lives unreceived. */
  readonly ttlMs: number;
  /** A message body, in UTF-8 bytes, after redaction. */
  readonly maxBodyBytes: number;
  /** Artifact references on one message. */
  readonly maxArtifactRefs: number;
  /** Live deliveries (`pending` or `claimed`, `PEER_LIVE_DELIVERY_STATES`) queued for one recipient. */
  readonly mailboxDepth: number;
  /** Messages one participant may send in any minute. */
  readonly sendsPerMinute: number;
  /** Recipients of one message. */
  readonly maxFanOut: number;
  /** Claims of one delivery before it is `failed`. */
  readonly maxDeliveryAttempts: number;
  /** Messages one scope may admit over its whole life. Bounds the journal. */
  readonly maxMessagesPerScope: number;
  /** How long a claim may stay unconfirmed before it lapses back to `pending`. */
  readonly claimTtlMs: number;
  /** How long an idempotency key is kept after its message ends. */
  readonly idempotencyRetentionMs: number;
  /** `inbox_wait` when the agent names no timeout. */
  readonly inboxWaitDefaultMs: number;
  /** The longest `inbox_wait`. Must sit under every route's tool-call deadline. */
  readonly inboxWaitMaxMs: number;
  /** Messages handed over in one claim (one `inbox_read`, one checkpoint block). */
  readonly maxBatchMessages: number;
  /** Body bytes handed over in one claim. */
  readonly maxBatchBytes: number;
  /** Extra inbox turns a step may take (per node, `collaboration.inboxTurns`). 0 turns them off. */
  readonly inboxTurns: number;
  /** Steers one step visit may take into a running turn (#1854). 0 turns steering off. */
  readonly steersPerStep: number;
  /** Steers one recipient may take in any minute (#1854). */
  readonly steersPerMinute: number;
}
export type PeerLimitName = keyof PeerLimits;

const MINUTE = 60_000;
const HOUR = 60 * MINUTE;

export const PEER_LIMIT_DEFAULTS: PeerLimits = Object.freeze({
  ttlMs: HOUR,
  maxBodyBytes: 16 * 1024,
  maxArtifactRefs: 8,
  mailboxDepth: 64,
  sendsPerMinute: 30,
  maxFanOut: 8,
  maxDeliveryAttempts: 5,
  maxMessagesPerScope: 5_000,
  claimTtlMs: 2 * MINUTE,
  idempotencyRetentionMs: 24 * HOUR,
  inboxWaitDefaultMs: MINUTE,
  inboxWaitMaxMs: 5 * MINUTE,
  maxBatchMessages: 16,
  maxBatchBytes: 64 * 1024,
  inboxTurns: 1,
  steersPerStep: 3,
  steersPerMinute: 2,
});

/** The most any configuration may set. The schemas' own bounds (envelope.ts) are these. */
export const PEER_LIMIT_CEILINGS: PeerLimits = Object.freeze({
  ttlMs: 24 * HOUR,
  maxBodyBytes: 64 * 1024,
  maxArtifactRefs: 32,
  mailboxDepth: 1_024,
  sendsPerMinute: 600,
  maxFanOut: 32,
  maxDeliveryAttempts: 20,
  maxMessagesPerScope: 100_000,
  claimTtlMs: 30 * MINUTE,
  idempotencyRetentionMs: 7 * 24 * HOUR,
  inboxWaitDefaultMs: 5 * MINUTE,
  inboxWaitMaxMs: 5 * MINUTE,
  maxBatchMessages: 64,
  maxBatchBytes: 256 * 1024,
  inboxTurns: 3,
  steersPerStep: 10,
  steersPerMinute: 10,
});

/** The limits that may be 0, which turns their path off rather than refusing everything. */
const MAY_BE_ZERO: ReadonlySet<PeerLimitName> = new Set(["inboxTurns", "steersPerStep", "steersPerMinute"]);

/** A partial set of limits as configuration states them. Each within its ceiling. */
export const PeerLimitsSchema = z
  .object(
    Object.fromEntries(
      (Object.keys(PEER_LIMIT_DEFAULTS) as PeerLimitName[]).map((name) => [
        name,
        z
          .number()
          .int()
          .min(MAY_BE_ZERO.has(name) ? 0 : 1)
          .max(PEER_LIMIT_CEILINGS[name])
          .optional(),
      ]),
    ) as { [K in PeerLimitName]: z.ZodOptional<z.ZodNumber> },
  )
  .strict()
  .superRefine((limits, ctx) => {
    // Checked where both are stated; `resolvePeerLimits` checks the effective pair.
    const { inboxWaitDefaultMs: waitDefault, inboxWaitMaxMs: waitMax } = limits;
    if (waitDefault !== undefined && waitMax !== undefined && waitDefault > waitMax)
      ctx.addIssue({
        code: "custom",
        path: ["inboxWaitDefaultMs"],
        message: "inboxWaitDefaultMs must not exceed inboxWaitMaxMs",
      });
  });
export type PeerLimitsInput = z.infer<typeof PeerLimitsSchema>;

/**
 * The effective limits for one participant. The workspace's configuration (`collaboration.limits`)
 * overlays the defaults within the ceilings; a node's own settings may then only lower a limit,
 * never raise it past the workspace's.
 */
export function resolvePeerLimits(workspace?: PeerLimitsInput, node?: PeerLimitsInput): PeerLimits {
  const base: Record<string, number> = { ...PEER_LIMIT_DEFAULTS };
  for (const [name, value] of Object.entries(PeerLimitsSchema.parse(workspace ?? {})))
    if (value !== undefined) base[name] = value;
  // A shorter longest wait, stated alone, shortens the default wait with it.
  base.inboxWaitDefaultMs = Math.min(base.inboxWaitDefaultMs!, base.inboxWaitMaxMs!);
  const out: Record<string, number> = { ...base };
  for (const [name, value] of Object.entries(PeerLimitsSchema.parse(node ?? {})))
    if (value !== undefined) out[name] = Math.min(value, base[name]!);
  out.inboxWaitDefaultMs = Math.min(out.inboxWaitDefaultMs!, out.inboxWaitMaxMs!);
  return Object.freeze(PeerLimitsSchema.parse(out) as PeerLimits);
}
