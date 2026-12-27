/**
 * The effect outbox (#1852, experimental flag `feedback-triggers`; shaped for #350's tracker outbox):
 * one immutable intent per external write, durable before the write is made, then exactly one
 * settled outcome. A seam on the durable inbox base (`durable-inbox.ts`), not a second ledger.
 *
 * One inbox per outbox id holds two kinds of item:
 *
 * - `intent:<effectId>`: the intent. Written before the external call and never replaced: the
 *   same intent again (whatever its `createdAt`) replays it, another intent under the id is
 *   `RETRY_CONFLICT`.
 * - `outcome:<effectId>`: the settled outcome, `success`, `failed` or `held`. At most one: the same
 *   outcome again (whatever its `at`) replays, another is `RETRY_CONFLICT`. It needs the intent,
 *   and the same `kind`.
 * - `uncertain:<effectId>`: the first time the outcome could not be decided (a lost response, a
 *   failed read). It does not settle the effect: the caller reconciles by reading the provider
 *   before any retry, and records the settled outcome when it knows it. Refused once settled.
 *
 * An intent with no outcome is `pending`: after a crash nobody knows whether the write happened,
 * so a pending effect is reconciled exactly as an uncertain one is. Nothing here makes a call or
 * decides an outcome; the publishers do (engine `triggers/`).
 *
 * Writes take the inbox's write options, so a publisher that holds the outbox's fence is the only
 * writer, and a holder that lost its lease is refused under the lock. Reads never write.
 *
 * A write the inbox refuses because another writer left a complete record without its newline
 * (`tail-unsettled`: it wrote the record and lost its acknowledgement) settles that record with
 * the same fence and guard (`settleTail`) and is decided again against the log that now includes
 * it: the same record replays, a conflicting one is refused, an `uncertain` record re-checks.
 */
import { z, type ZodType } from "zod";
import {
  FeedbackEffectIntentSchema,
  FeedbackEffectOutcomeSchema,
  HookHttpEffectIntentSchema,
  HookHttpEffectOutcomeSchema,
  HookMcpEffectIntentSchema,
  HookMcpEffectOutcomeSchema,
  OrreryError,
  type FeedbackEffectIntent,
  type FeedbackEffectOutcome,
  type HookHttpEffectIntent,
  type HookHttpEffectOutcome,
  type HookMcpEffectIntent,
  type HookMcpEffectOutcome,
} from "@orrery/core";
import { inboxDigest, type DurableInbox, type InboxAppend, type InboxWriteOptions } from "./durable-inbox.js";

/** The directory under a store root that holds effect outboxes, one log per outbox id. */
export const EFFECT_OUTBOX_DIR = "effects";

/** What every intent the outbox keeps has. */
export interface EffectIntentShape {
  effectId: string;
  kind: string;
  /** When the intent was made; not part of what makes two intents the same. */
  createdAt: string;
}

/** What every outcome the outbox keeps has. */
export interface EffectOutcomeShape {
  effectId: string;
  kind: string;
  outcome: "success" | "failed" | "held" | "uncertain";
  /** When it was decided; not part of what makes two outcomes the same. */
  at: string;
}

export type EffectRecord<I, O> = { type: "intent"; intent: I } | { type: "outcome"; outcome: O };

/**
 * Where one effect is.
 * - `pending`: the intent is durable and nothing is known of the write. Reconcile before retrying.
 * - `uncertain`: an attempt's outcome could not be decided. Reconcile before retrying.
 * - `success`, `failed`, `held`: settled; never written again.
 */
export type EffectState = "pending" | "uncertain" | "success" | "failed" | "held";

export interface EffectView<I, O> {
  intent: I;
  state: EffectState;
  /** The settled outcome, once there is one. */
  outcome?: O;
  /** The first `uncertain` record, kept after settling as history. */
  uncertain?: O;
  /** The intent's position in the outbox; effects list in this order. */
  seq: number;
}

export interface EffectListQuery<I> {
  /** Only effects that are not settled (`pending` or `uncertain`): the reconcile sweep's work. */
  open?: boolean;
  where?: (intent: I) => boolean;
}

const intentKey = (effectId: string) => `intent:${effectId}`;
const outcomeKey = (effectId: string) => `outcome:${effectId}`;
const uncertainKey = (effectId: string) => `uncertain:${effectId}`;

/** How many times an `uncertain` record re-checks after another writer moved the outbox. */
const UNCERTAIN_ATTEMPTS = 8;

/** The schema of an outbox's items, from its intent and outcome schemas. */
export function effectRecordSchema<I, O>(intent: ZodType<I>, outcome: ZodType<O>): ZodType<EffectRecord<I, O>> {
  return z.discriminatedUnion("type", [
    z.strictObject({ type: z.literal("intent"), intent }),
    z.strictObject({ type: z.literal("outcome"), outcome }),
  ]);
}

export class EffectOutbox<I extends EffectIntentShape, O extends EffectOutcomeShape> {
  constructor(private readonly inbox: DurableInbox<EffectRecord<I, O>>) {}

  /**
   * Make `intent` durable. Call before the external write, and make the write only after this
   * resolves. A replay returns the stored intent (`fresh: false`), whose `createdAt` wins.
   */
  async recordIntent(
    outboxId: string,
    intent: I,
    options: InboxWriteOptions = {},
  ): Promise<{ intent: I; fresh: boolean }> {
    const { createdAt: _at, ...same } = intent;
    const { item, fresh } = await this.append(
      outboxId,
      { key: intentKey(intent.effectId), body: { type: "intent", intent }, digest: inboxDigest(same) },
      options,
    );
    return { intent: (item.body as { intent: I }).intent, fresh };
  }

  /**
   * Record `outcome` for an effect whose intent is stored. A settled outcome is final; an
   * `uncertain` one is kept once, and refused after the effect settled (`REVISION_STALE`,
   * reason `effect-settled`). A replay returns the stored record (`fresh: false`).
   *
   * `options` hold for both: the fence is checked on a write and on a replay. A caller's
   * `expectedSeq` on an `uncertain` record is kept as given: the write happens only at that
   * revision, and a replay succeeds only when the stored marker was written at it or the outbox
   * has not moved since (`REVISION_STALE`, reason `moved`, otherwise).
   */
  async recordOutcome(
    outboxId: string,
    outcome: O,
    options: InboxWriteOptions = {},
  ): Promise<{ outcome: O; fresh: boolean }> {
    const stored = await this.inbox.get(outboxId, intentKey(outcome.effectId));
    if (!stored)
      throw new OrreryError("INBOX_INVALID", `outbox ${outboxId}: no intent for effect ${outcome.effectId}`, {
        reason: "effect-unknown",
        outboxId,
        effectId: outcome.effectId,
      });
    const intent = (stored.body as { intent: I }).intent;
    if (intent.kind !== outcome.kind)
      throw new OrreryError(
        "INBOX_INVALID",
        `outbox ${outboxId}: a ${outcome.kind} outcome for a ${intent.kind} effect`,
        {
          reason: "effect-kind",
          outboxId,
          effectId: outcome.effectId,
        },
      );
    const { at: _at, ...same } = outcome;
    const body: EffectRecord<I, O> = { type: "outcome", outcome };
    const digest = inboxDigest(same);
    if (outcome.outcome !== "uncertain") {
      const { item, fresh } = await this.append(outboxId, { key: outcomeKey(outcome.effectId), body, digest }, options);
      return { outcome: (item.body as { outcome: O }).outcome, fresh };
    }
    // Checked and written at one `seq`, so a settled outcome cannot land in between. A caller's
    // own `expectedSeq` is its compare-and-swap: it is kept, never replaced by a later read, and
    // a stale one is refused rather than retried at the outbox's new revision.
    const callerSeq = options.expectedSeq;
    for (let attempt = 0; attempt < (callerSeq === undefined ? UNCERTAIN_ATTEMPTS : 1); attempt++) {
      const records = await this.inbox.read(outboxId);
      const keyed = (key: string) => records.find((record) => record.type === "inbox.item" && record.key === key);
      const first = keyed(uncertainKey(outcome.effectId));
      if (first?.type === "inbox.item") {
        // A replay holds the caller's revision only if the marker is the write that revision
        // described, or the outbox is still exactly where the caller saw it.
        if (callerSeq !== undefined && first.seq !== callerSeq && records.length !== callerSeq)
          throw movedSince(outboxId, callerSeq, records.length);
        // Replayed through the inbox, so a stale or missing fence is refused as a write would be.
        const { item } = await this.append(
          outboxId,
          { key: first.key, body: first.body, digest: first.digest },
          { ...(options.fence ? { fence: options.fence } : {}) },
        );
        return { outcome: (item.body as { outcome: O }).outcome, fresh: false };
      }
      if (keyed(outcomeKey(outcome.effectId)))
        throw new OrreryError("REVISION_STALE", `outbox ${outboxId}: effect ${outcome.effectId} is already settled`, {
          reason: "effect-settled",
          outboxId,
          effectId: outcome.effectId,
        });
      try {
        const { item, fresh } = await this.append(
          outboxId,
          { key: uncertainKey(outcome.effectId), body, digest },
          { ...options, expectedSeq: callerSeq ?? records.length },
        );
        return { outcome: (item.body as { outcome: O }).outcome, fresh };
      } catch (error) {
        const moved =
          error instanceof OrreryError && error.code === "REVISION_STALE" && error.details?.reason === "moved";
        if (!moved || callerSeq !== undefined) throw error;
      }
    }
    throw new OrreryError("RETRY_CONFLICT", `outbox ${outboxId} kept moving under this write; try again`, {
      reason: "contended",
      outboxId,
    });
  }

  async get(outboxId: string, effectId: string): Promise<EffectView<I, O> | undefined> {
    return (await this.list(outboxId)).find((view) => view.intent.effectId === effectId);
  }

  /** Every effect in the outbox, in intent order, from one read. */
  async list(outboxId: string, query: EffectListQuery<I> = {}): Promise<EffectView<I, O>[]> {
    const views = new Map<string, EffectView<I, O>>();
    for (const item of await this.inbox.items(outboxId)) {
      const body = item.body;
      if (body.type === "intent") {
        views.set(body.intent.effectId, { intent: body.intent, state: "pending", seq: item.seq });
        continue;
      }
      const view = views.get(body.outcome.effectId);
      // An outcome is only ever written after its intent; a log that says otherwise is not one.
      if (!view)
        throw new OrreryError("INBOX_INVALID", `outbox ${outboxId}: an outcome before its intent`, {
          reason: "unreadable",
          outboxId,
          seq: item.seq,
        });
      if (body.outcome.outcome === "uncertain") {
        view.uncertain ??= body.outcome;
        if (view.state === "pending") view.state = "uncertain";
      } else {
        view.outcome = body.outcome;
        view.state = body.outcome.outcome;
      }
    }
    return [...views.values()].filter(
      (view) =>
        (!query.open || view.state === "pending" || view.state === "uncertain") &&
        (!query.where || query.where(view.intent)),
    );
  }

  /** The outbox ids written so far. */
  outboxes(): Promise<string[]> {
    return this.inbox.list();
  }

  /**
   * One inbox append. Refused for another writer's unsettled tail, it settles that tail under the
   * same fence and guard and is decided once more, so it replays, conflicts or (with an
   * `expectedSeq`, which the settled record moved past) is refused as `moved`.
   */
  private async append(outboxId: string, input: InboxAppend<EffectRecord<I, O>>, options: InboxWriteOptions) {
    try {
      return await this.inbox.append(outboxId, input, options);
    } catch (error) {
      if (!(
        error instanceof OrreryError &&
        error.code === "REVISION_STALE" &&
        error.details?.reason === "tail-unsettled"
      ))
        throw error;
      await this.inbox.settleTail(outboxId, {
        ...(options.fence ? { fence: options.fence } : {}),
        ...(options.guard ? { guard: options.guard } : {}),
      });
      return this.inbox.append(outboxId, input, options);
    }
  }
}

function movedSince(outboxId: string, expectedSeq: number, nextSeq: number): OrreryError {
  return new OrreryError("REVISION_STALE", `outbox ${outboxId} moved since the caller's check`, {
    reason: "moved",
    inboxId: outboxId,
    expectedSeq,
    nextSeq,
  });
}

// ------------------------------------------------------------- feedback triggers

export type FeedbackEffectRecord = EffectRecord<FeedbackEffectIntent, FeedbackEffectOutcome>;
export type FeedbackEffectView = EffectView<FeedbackEffectIntent, FeedbackEffectOutcome>;
export type FeedbackEffectOutbox = EffectOutbox<FeedbackEffectIntent, FeedbackEffectOutcome>;

/** The item schema of the feedback-trigger outbox, for the inbox it is built on. */
export const FeedbackEffectRecordSchema: ZodType<FeedbackEffectRecord> = effectRecordSchema(
  FeedbackEffectIntentSchema,
  FeedbackEffectOutcomeSchema,
);

/** One outbox per enrolled repository, by its provider id (never its name). */
export function feedbackOutboxId(repositoryId: number): string {
  if (!Number.isSafeInteger(repositoryId) || repositoryId < 1)
    throw new OrreryError("INBOX_INVALID", `${String(repositoryId)} is not a repository id`, {
      reason: "inbox-id",
    });
  return `github-${repositoryId}`;
}

// ------------------------------------------------------------- hooks

/** The directory under a store root that holds `http` hooks' effect outboxes (#1942). */
export const HOOK_EFFECT_OUTBOX_DIR = "hook-effects";

export type HookHttpEffectRecord = EffectRecord<HookHttpEffectIntent, HookHttpEffectOutcome>;
export type HookHttpEffectView = EffectView<HookHttpEffectIntent, HookHttpEffectOutcome>;
export type HookHttpEffectOutbox = EffectOutbox<HookHttpEffectIntent, HookHttpEffectOutcome>;

/** The item schema of the hooks' outbox, for the inbox it is built on. */
export const HookHttpEffectRecordSchema: ZodType<HookHttpEffectRecord> = effectRecordSchema(
  HookHttpEffectIntentSchema,
  HookHttpEffectOutcomeSchema,
);

/**
 * One outbox per hook journal (`hookJournalId`): the effects of the deliveries that journal holds.
 * The journal id is already a portable file name, the inbox's own rule.
 */
export function hookOutboxId(journalId: string): string {
  return journalId;
}

/** The directory under a store root that holds `mcp` hooks' effect outboxes (#1943). */
export const HOOK_MCP_EFFECT_OUTBOX_DIR = "hook-mcp-effects";

export type HookMcpEffectRecord = EffectRecord<HookMcpEffectIntent, HookMcpEffectOutcome>;
export type HookMcpEffectView = EffectView<HookMcpEffectIntent, HookMcpEffectOutcome>;
export type HookMcpEffectOutbox = EffectOutbox<HookMcpEffectIntent, HookMcpEffectOutcome>;

/** The item schema of the `mcp` hooks' outbox, one per hook journal (`hookOutboxId`). */
export const HookMcpEffectRecordSchema: ZodType<HookMcpEffectRecord> = effectRecordSchema(
  HookMcpEffectIntentSchema,
  HookMcpEffectOutcomeSchema,
);
