/**
 * Publication of a finished feedback run (#1852, experimental flag `feedback-triggers`; design 9.1,
 * 9.3 to 9.5): the gates, then the push, then the summary comment, each once, through the outbox.
 *
 * `FeedbackPublication.publish` takes one batch whose run is terminal and moves its effects as far
 * as they can go now. It is idempotent: every effect id is derived from the batch id, every
 * intent replays, and a settled effect is returned as it is, so calling it again for the same
 * batch (after a crash, or from the reconcile sweep) never publishes twice.
 *
 * - A push already in the outbox for the batch is decided first, whatever the run's evidence says
 *   now (none, no candidate, another one, or a run that did not complete): it is reconciled by
 *   reading, sent again only as below, and until it settles the lane stays occupied and no
 *   comment is posted. Once settled, the comment (if any) reports it as it happened.
 * - A run that did not complete publishes nothing and posts nothing; the lane ends it.
 * - A completed run with a candidate: the gates decide. Passing, the push is published (C2);
 *   refused, the push is held with the gate's reason and nothing is sent.
 * - Without a candidate, or with failed verification, there is no push.
 * - A provisional candidate (`evidence.inputsBound` false: every one today, see `feedbackRunEvidence`)
 *   is held by the gates with `verify-provisional`, and the comment makes no verification claim:
 *   it lists no check as passed or failed.
 * - Then one summary comment, whatever happened to the push, but only once the push is settled:
 *   the comment says what was published, so it waits while the push is pending or uncertain.
 *
 * Every write is authorized again at its boundary, by the binding and pull request as they are
 * then (gate 7, `feedbackPublicationRefusal`), never by what was true when the run finished: the
 * push target's and the comment scope's `authority` read them fresh before the provider is
 * contacted and again right before each write. A new effect they refuse is `held`, the comment
 * included (no candidate, a held push): nothing is posted for a binding that is gone, disabled or
 * changed. An effect already in flight is never gated again and never retried without that
 * authority: it is reconciled by reading only, and left open (`blocked`) when the authority fails.
 * An open push is also never sent again unless the run's current evidence names exactly its
 * candidate and passes the verify gate (`feedbackVerifyRefusal`: input-bound, so not today);
 * otherwise it is read, an earlier push is recorded as it happened, and a push never applied is
 * left open, `blocked` with the gate's reason (`verify-provisional`, say).
 *
 * The batch is `complete` only when every effect it needs has a settled outcome. A pending or
 * uncertain effect keeps the lane occupied (`complete: false`); no timeout frees it, and
 * `sweep` retries the reads later. Whether a run finished is never reported as "published".
 *
 * Everything outside the publisher comes through `FeedbackPublicationSource`: the binding and
 * batch as stored, the run's evidence, the pull request as the provider says now, and the
 * secret values and token at the moment of use.
 */
import {
  OrreryError,
  systemClock,
  type Clock,
  type FeedbackBatch,
  type FeedbackBinding,
  type FeedbackEffectIntent,
  type FeedbackEffectOutcome,
  type FeedbackReasonCode,
} from "@orrery/core";
import type { FeedbackEffectOutbox, InboxWriteOptions } from "@orrery/store";
import type { FeedbackPullRequestFacts } from "../router.js";
import {
  CommentPublisher,
  renderFeedbackComment,
  type CommentScope,
  type FeedbackCommentPort,
  type FeedbackCommentReport,
  type FeedbackItemStatus,
} from "./comment-publisher.js";
import {
  checkFeedbackPublicationGates,
  feedbackVerifyRefusal,
  feedbackPublicationRefusal,
  type FeedbackGateOptions,
  type FeedbackPublicationEvidence,
} from "./gates.js";
import {
  GitPublisher,
  type FeedbackPushIntent,
  type GitPushTarget,
  type GitRunner,
  type PublishResult,
} from "./git-publisher.js";

/** What a finished run recorded, read from its artifacts (the report, the candidate node). */
export interface FeedbackRunEvidence extends FeedbackPublicationEvidence {
  /** One per batch item, from the report node, which checked them against the batch. */
  items: readonly {
    kind: FeedbackCommentReport["items"][number]["kind"];
    nativeId: number;
    status: FeedbackItemStatus;
    note?: string;
  }[];
  /** Display labels of the verify steps, in the order of `verify`. */
  verifyLabels: readonly string[];
  /** Why there is no candidate, as the run recorded it. */
  candidateReason?: Extract<FeedbackReasonCode, "no-candidate" | "verify-failed" | "candidate-mismatch">;
}

export interface FeedbackPublicationSource {
  /** The binding as stored now; undefined when it is gone. */
  binding(bindingId: string): Promise<FeedbackBinding | undefined>;
  /** The execution profile's digest, recomputed now. */
  profileDigest(binding: FeedbackBinding): Promise<string>;
  /**
   * What the run recorded for the batch (`feedbackRunEvidence` over the run's artifacts);
   * undefined when its report is missing (nothing is then published).
   */
  evidence(runId: string, batch: FeedbackBatch): Promise<FeedbackRunEvidence | undefined>;
  /** The pull request as the provider reports it now. */
  pullRequest(repositoryId: number, prNumber: number): Promise<FeedbackPullRequestFacts>;
  /** The reviewers whose events are in the batch, by id, with the login observed for that id. */
  reviewers(batch: FeedbackBatch): Promise<readonly { id: number; login: string }[]>;
  /**
   * Values of the secrets the daemon can read, now, for the secret-value gate. Read only when a
   * push has passed every gate before it, never for one already held.
   */
  secretValues(): Promise<readonly string[]>;
  /**
   * The publisher token for git to send to `remoteUrl`, read at the moment of use (`GitPushTarget`'s
   * `credential`); `undefined` when there is none for that remote (not granted, not readable, or
   * a remote the token's pinned destination does not serve).
   */
  publisherToken(binding: FeedbackBinding, remoteUrl: string): Promise<string | undefined>;
  /**
   * The publisher token's own account, by numeric id, verified from the provider (the
   * authenticated-user endpoint). Throws when it cannot be read.
   */
  publisherAccountId(binding: FeedbackBinding): Promise<number>;
  /** Where the binding's pushes go (resolved for its repository), and the object directory holding the run's candidate. */
  pushTarget(binding: FeedbackBinding, runId: string): Promise<{ remoteUrl: string; objectsDir: string }>;
}

export interface FeedbackPublicationOptions {
  outbox: FeedbackEffectOutbox;
  outboxId: string;
  source: FeedbackPublicationSource;
  comments: FeedbackCommentPort;
  effectKey: Uint8Array;
  scratchRoot: string;
  writeOptions?: () => InboxWriteOptions;
  git?: GitRunner;
  gates?: Omit<FeedbackGateOptions, "scratchRoot" | "git">;
  clock?: Clock;
}

export interface FeedbackRunEnd {
  batch: FeedbackBatch;
  runId: string;
  /** Only `completed` publishes. */
  status: "completed" | "failed" | "cancelled" | "interrupted";
}

export interface FeedbackPublicationResult {
  /** Every effect the batch needs has a settled outcome. */
  complete: boolean;
  push?: PublishResult;
  comment?: PublishResult;
  /** Why nothing was pushed, when nothing was. */
  reason?: FeedbackReasonCode;
}

/** One open effect a person asked to stop, as they were shown it. */
export interface FeedbackSettleOpen {
  batch: FeedbackBatch;
  effectId: string;
  /** The reason the lane showed for it. */
  reason: string;
  /** Throws unless the person may still do this: asked first, after the provider is read, and as the stop is written. */
  authorize: () => void;
}

export interface FeedbackSettled {
  /** `person`: stopped as asked. `read`: the provider showed what became of it, and that stands. */
  by: "person" | "read";
  outcome: FeedbackEffectOutcome;
}

/** An effect that is not what the person was shown any more: nothing was read or written for it. */
export const effectMoved = (effectId: string) =>
  new OrreryError(
    "REVISION_STALE",
    `effect ${effectId} is no longer open for the reason shown; read the trigger again`,
    { effectId },
  );

/** Every reason a comment can be left open for (`CommentPublisher.reconcileStored`). */
const COMMENT_OPEN_REASONS: ReadonlySet<string> = new Set<FeedbackReasonCode>([
  "effect-uncertain",
  "binding-not-current",
  "repository-mismatch",
  "publisher-secret-unavailable",
]);

/** The effect ids of a batch: one push, one comment, never more. */
export function feedbackEffectIds(batchId: string): { push: string; comment: string } {
  const hex = batchId.replace(/^sha256:/, "");
  return { push: `push-${hex}`, comment: `comment-${hex}` };
}

const settled = (result: PublishResult | undefined) =>
  result !== undefined && result.state !== "pending" && result.state !== "uncertain";

export class FeedbackPublication {
  private readonly pushes: GitPublisher;
  private readonly commentPublisher: CommentPublisher;

  constructor(private readonly o: FeedbackPublicationOptions) {
    this.pushes = new GitPublisher({
      ...(o.clock ? { clock: o.clock } : {}),
      outbox: o.outbox,
      outboxId: o.outboxId,
      scratchRoot: o.scratchRoot,
      ...(o.writeOptions ? { writeOptions: o.writeOptions } : {}),
      ...(o.git ? { git: o.git } : {}),
    });
    this.commentPublisher = new CommentPublisher({
      ...(o.clock ? { clock: o.clock } : {}),
      outbox: o.outbox,
      outboxId: o.outboxId,
      port: o.comments,
      effectKey: o.effectKey,
      ...(o.writeOptions ? { writeOptions: o.writeOptions } : {}),
    });
  }

  async publish(end: FeedbackRunEnd): Promise<FeedbackPublicationResult> {
    const { batch, runId } = end;
    const ids = feedbackEffectIds(batch.batchId);
    const base = { batchId: batch.batchId, runId, lane: batch.lane };
    const evidence = end.status === "completed" ? await this.o.source.evidence(runId, batch) : undefined;

    // A push already recorded for this batch comes first, whatever the run's evidence says now
    // (missing, without a candidate, or another one): a settled one is returned; an open one is
    // read, and pushed again only if the current authority still allows exactly it and the run's
    // current evidence for exactly that candidate still passes the verify gate (input-bound).
    // Until it settles nothing else happens: the lane stays occupied and no summary is posted.
    const existing = await this.o.outbox.get(this.o.outboxId, ids.push);
    let push: PublishResult | undefined =
      existing?.intent.kind === "push"
        ? await this.recordedPush(batch, runId, existing, existing.intent, evidence)
        : undefined;
    if (push && !settled(push)) return { complete: false, push };
    const pushReason = (p: PublishResult) =>
      p.state === "success" ? undefined : (p.outcome?.reason ?? "provider-refused");
    const settledReason = push ? pushReason(push) : undefined;
    const decided = push ? { push, ...(settledReason ? { reason: settledReason } : {}) } : undefined;

    if (end.status !== "completed") return { complete: true, ...(decided ?? { reason: "run-interrupted" }) };
    if (!evidence) return { complete: true, ...(decided ?? { reason: "no-candidate" }) };

    // The push, when there is something to push.
    let reason: FeedbackReasonCode | undefined;
    const verified = evidence.verify.every((v) => v.exitCode === 0);
    if (push) reason = settledReason;
    else if (!evidence.candidate) reason = verified ? (evidence.candidateReason ?? "no-candidate") : "verify-failed";
    else {
      const binding = await this.o.source.binding(batch.bindingId);
      const pr = await this.o.source.pullRequest(batch.lane.repositoryId, batch.lane.prNumber);
      const intent: FeedbackPushIntent = {
        v: 1,
        ...base,
        effectId: ids.push,
        kind: "push",
        ref: `refs/heads/${pr.headBranch}`,
        expectedHead: batch.headSha,
        candidate: evidence.candidate.commit,
        createdAt: (this.o.clock ?? systemClock).isoNow(),
      };
      const target = binding ? await this.pushTarget(batch, runId, binding) : undefined;
      if (!binding || !target) push = await this.pushes.hold(intent, "binding-not-current");
      else {
        const gate = await checkFeedbackPublicationGates(
          {
            intent,
            batch,
            binding,
            profileDigest: await this.o.source.profileDigest(binding),
            pr,
            evidence,
            secrets: () => this.o.source.secretValues(),
            objectsDir: target.objectsDir,
          },
          { scratchRoot: this.o.scratchRoot, ...(this.o.git ? { git: this.o.git } : {}), ...this.o.gates },
        );
        // Passing, the publisher still reads the authority again at the push itself.
        push = gate.ok ? await this.pushes.publish(intent, target) : await this.pushes.hold(intent, gate.reason);
      }
      if (!settled(push)) return { complete: false, push };
      if (push.state !== "success") reason = push.outcome?.reason ?? "provider-refused";
    }

    // The comment, once what it reports is settled.
    const comment = await this.comment(batch, runId, evidence, ids.comment, push, reason);
    return {
      complete: settled(comment),
      ...(push ? { push } : {}),
      comment,
      ...(reason ? { reason } : {}),
    };
  }

  /**
   * The batch's push as the outbox holds it: settled, returned as it is; open, reconciled
   * (`GitPublisher.reconcile`) with `resendRefusal` deciding whether a push never applied may be
   * sent again; open with no binding to reach the remote by, returned open and `blocked`.
   */
  private async recordedPush(
    batch: FeedbackBatch,
    runId: string,
    existing: NonNullable<Awaited<ReturnType<FeedbackEffectOutbox["get"]>>>,
    intent: FeedbackPushIntent,
    evidence: FeedbackRunEvidence | undefined,
  ): Promise<PublishResult> {
    if (existing.outcome) return { state: existing.state, outcome: existing.outcome };
    const target = await this.pushTarget(batch, runId);
    if (!target)
      return {
        state: existing.state,
        ...(existing.uncertain ? { outcome: existing.uncertain } : {}),
        blocked: "binding-not-current",
      };
    return this.pushes.reconcile(intent, target, {
      resendRefusal: await this.resendRefusal(batch, intent, evidence),
    });
  }

  /**
   * Why the open push `intent` may not be sent again now, or `undefined` when it may: the run's
   * current evidence must name exactly the intent's candidate and pass gate 1 against the binding
   * as stored now (`feedbackVerifyRefusal`). Reading and reporting an earlier push need neither.
   */
  private async resendRefusal(
    batch: FeedbackBatch,
    intent: FeedbackPushIntent,
    evidence: FeedbackRunEvidence | undefined,
  ): Promise<FeedbackReasonCode | undefined> {
    // No report, or no candidate in it: nothing proves this push, so it is only ever read.
    if (!evidence?.candidate) return "no-candidate";
    if (evidence.candidate.commit !== intent.candidate) return "candidate-mismatch";
    const binding = await this.o.source.binding(batch.bindingId);
    if (!binding) return "binding-not-current";
    return feedbackVerifyRefusal(evidence, binding.verify);
  }

  /**
   * Settle the open effect of `batch` a person was shown, without ever sending it. In order:
   *
   * 1. Nothing is read from the provider or written unless `effectId` is the effect the batch is
   *    waiting for now and `reason` can be its (`openEffect`); otherwise `REVISION_STALE`.
   * 2. The effect alone is read from the provider (`readOpen`), which cannot push or post whatever
   *    the current authority allows. What it decides is the daemon's own reconciliation: it is recorded
   *    and stands (`read`), but a caller who lost the right meanwhile is refused (`authorize`).
   * 3. Still undecided, or unreadable (no token, provider down): a `failed` outcome with
   *    `settled-by-person` (`person`), with `authorize` asked under the outbox's lock, after the fence.
   *    The effect is never sent again; nothing says it was not applied.
   *
   * The batch's other effects are not touched: the caller publishes again for those.
   */
  async settleOpen({ batch, effectId, reason, authorize }: FeedbackSettleOpen): Promise<FeedbackSettled> {
    authorize();
    const open = await this.openEffect(batch, effectId, reason);
    let read: PublishResult | undefined;
    try {
      read = await this.readOpen(batch, open);
    } catch (error) {
      // This writer no longer holds the outbox. Any other failure does not keep a person from stopping it.
      if (error instanceof OrreryError && error.code === "REVISION_STALE") throw error;
    }
    // What the provider showed is recorded as a sweep would record it, whoever asked. The answer and
    // the stop are the caller's, who may have lost the right to them while it was read.
    authorize();
    if (read && settled(read) && read.outcome) return { by: "read", outcome: read.outcome };
    const options = this.o.writeOptions?.() ?? {};
    const { outcome } = await this.o.outbox.recordOutcome(
      this.o.outboxId,
      {
        v: 1,
        kind: open.kind,
        effectId,
        outcome: "failed",
        reason: "settled-by-person",
        at: (this.o.clock ?? systemClock).isoNow(),
      },
      {
        ...options,
        guard: async () => {
          await options.guard?.();
          authorize();
        },
      },
    );
    return { by: "person", outcome };
  }

  /**
   * The intent of `effectId`, when it is the one the batch is waiting for: its push while that is
   * open, else its comment. A comment is only ever left open for `COMMENT_OPEN_REASONS`, so any other
   * reason was the push's.
   */
  private async openEffect(batch: FeedbackBatch, effectId: string, reason: string): Promise<FeedbackEffectIntent> {
    const ids = feedbackEffectIds(batch.batchId);
    const view = async (id: string) => this.o.outbox.get(this.o.outboxId, id);
    const push = await view(ids.push);
    const open = push && !push.outcome ? push : await view(ids.comment);
    const shown = open?.intent.kind === "push" || COMMENT_OPEN_REASONS.has(reason);
    if (!open || open.outcome || open.intent.effectId !== effectId || !shown) throw effectMoved(effectId);
    return open.intent;
  }

  /** Read one open effect from the provider, as a sweep would, with no way to send it. */
  private async readOpen(batch: FeedbackBatch, intent: FeedbackEffectIntent): Promise<PublishResult> {
    if (intent.kind === "comment")
      return this.commentPublisher.reconcileStored(intent.effectId, this.commentScope(batch));
    const target = await this.pushTarget(batch, intent.runId);
    // A resend refusal given by the caller is final in `reconcile`: it reads, and never pushes.
    return target
      ? this.pushes.reconcile(intent, target, { resendRefusal: "settled-by-person" })
      : { state: "pending", blocked: "binding-not-current" };
  }

  /** The batches with an effect not yet settled, by id with their run: the sweep's work. */
  async openBatches(): Promise<{ batchId: string; runId: string }[]> {
    const open = await this.o.outbox.list(this.o.outboxId, { open: true });
    const seen = new Map<string, string>();
    for (const view of open) seen.set(view.intent.batchId, view.intent.runId);
    return [...seen].map(([batchId, runId]) => ({ batchId, runId }));
  }

  /**
   * The current authority for this batch's effects, read fresh at each call: the binding as
   * stored now (`undefined` when it is gone), the pull request as the provider says now, and gate
   * 7 over both (`feedbackPublicationRefusal`).
   */
  private async authority(
    batch: FeedbackBatch,
  ): Promise<
    { binding: FeedbackBinding; pr: FeedbackPullRequestFacts; refusal: FeedbackReasonCode | undefined } | undefined
  > {
    const binding = await this.o.source.binding(batch.bindingId);
    if (!binding) return undefined;
    const pr = await this.o.source.pullRequest(batch.lane.repositoryId, batch.lane.prNumber);
    const profileDigest = await this.o.source.profileDigest(binding);
    return { binding, pr, refusal: feedbackPublicationRefusal({ batch, binding, profileDigest, pr }) };
  }

  /** The push target of `batch`: its run's objects, and the authority and token read at each use. */
  private async pushTarget(
    batch: FeedbackBatch,
    runId: string,
    known?: FeedbackBinding,
  ): Promise<GitPushTarget | undefined> {
    const binding = known ?? (await this.o.source.binding(batch.bindingId));
    if (!binding) return undefined;
    const { objectsDir } = await this.o.source.pushTarget(binding, runId);
    return {
      objectsDir,
      bindingRevision: batch.bindingRevision,
      authority: async () => {
        const now = await this.authority(batch);
        if (!now) return undefined;
        const { remoteUrl } = await this.o.source.pushTarget(now.binding, runId);
        return {
          repositoryId: now.binding.repositoryId,
          bindingRevision: now.binding.revision,
          remoteUrl,
          ref: `refs/heads/${now.pr.headBranch}`,
          ...(now.refusal ? { refusal: now.refusal } : {}),
        };
      },
      // Only for the binding at the batch's revision: the one the push was authorized under.
      credential: async (remoteUrl) => {
        const now = await this.o.source.binding(batch.bindingId);
        if (now?.revision !== batch.bindingRevision)
          throw new OrreryError("REVISION_STALE", `binding ${batch.bindingId} is not at the batch's revision`, {
            reason: "binding-not-current",
          });
        return this.o.source.publisherToken(now, remoteUrl);
      },
    };
  }

  /** Where the batch's comment may go: the authority read at each use. */
  private commentScope(batch: FeedbackBatch): CommentScope {
    return {
      bindingRevision: batch.bindingRevision,
      authority: async () => {
        const now = await this.authority(batch);
        if (!now) return undefined;
        return {
          repositoryId: now.binding.repositoryId,
          prNumber: now.pr.prNumber,
          bindingRevision: now.binding.revision,
          publisherAccountId: await this.o.source.publisherAccountId(now.binding),
          ...(now.refusal ? { refusal: now.refusal } : {}),
        };
      },
    };
  }

  private async comment(
    batch: FeedbackBatch,
    runId: string,
    evidence: FeedbackRunEvidence,
    effectId: string,
    push: PublishResult | undefined,
    reason: FeedbackReasonCode | undefined,
  ): Promise<PublishResult> {
    const pushed =
      push?.state === "success" ? (push.outcome as Extract<FeedbackEffectOutcome, { kind: "push" }>) : undefined;
    const pushIntent = pushed ? await this.o.outbox.get(this.o.outboxId, pushed.effectId) : undefined;
    const text = renderFeedbackComment({
      reviewers: await this.o.source.reviewers(batch),
      publication:
        pushed && pushIntent?.intent.kind === "push"
          ? {
              pushed: true,
              commit: pushIntent.intent.candidate,
              branch: pushIntent.intent.ref.slice("refs/heads/".length),
            }
          : { pushed: false, reason: reason ?? "no-candidate" },
      // Provisional receipts are not proof of what a check read: say nothing about them.
      verify:
        evidence.inputsBound === true
          ? evidence.verify.map((v, i) => ({
              label: evidence.verifyLabels[i] ?? `verify ${i + 1}`,
              passed: v.exitCode === 0,
            }))
          : [],
      items: evidence.items,
      batchId: batch.batchId,
      runId,
    });
    const { intent, body } = this.commentPublisher.prepare(
      { effectId, batchId: batch.batchId, runId, lane: batch.lane },
      text,
    );
    const existing = await this.o.outbox.get(this.o.outboxId, effectId);
    if (existing?.intent.kind === "comment" && existing.intent.bodyDigest !== intent.bodyDigest) {
      // The text came out differently this time (a login or a note changed): the stored intent
      // stands. It is reconciled by what was stored (its digest, the publisher's verified account,
      // its own pull request), never by this render, and nothing new is posted.
      return this.commentPublisher.reconcileStored(effectId, this.commentScope(batch));
    }
    return this.commentPublisher.publish(intent, body, this.commentScope(batch));
  }
}
