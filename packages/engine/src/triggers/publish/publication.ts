/**
 * Publication of a finished feedback run (#1852, incubating flag `feedback-triggers`; design 9.1,
 * 9.3 to 9.5): the gates, then the push, then the summary comment, each once, through the outbox.
 *
 * `FeedbackPublication.publish` takes one batch whose run is terminal and moves its effects as far
 * as they can go now. It is idempotent: every effect id is derived from the batch id, every
 * intent replays, and a settled effect is returned as it is, so calling it again for the same
 * batch (after a crash, or from the reconcile sweep) never publishes twice.
 *
 * - A run that did not complete publishes nothing and posts nothing; the lane ends it.
 * - A completed run with a candidate: the gates decide. Passing, the push is published (C2);
 *   refused, the push is held with the gate's reason and nothing is sent.
 * - Without a candidate, or with failed verification, there is no push.
 * - Then one summary comment, whatever happened to the push, but only once the push is settled:
 *   the comment says what was published, so it waits while the push is pending or uncertain.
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
  systemClock,
  type Clock,
  type FeedbackBatch,
  type FeedbackBinding,
  type FeedbackEffectOutcome,
  type FeedbackReasonCode,
} from "@orrery/core";
import type { FeedbackEffectOutbox, InboxWriteOptions } from "@orrery/store";
import type { FeedbackPullRequestFacts } from "../router.js";
import {
  CommentPublisher,
  renderFeedbackComment,
  type FeedbackCommentPort,
  type FeedbackCommentReport,
  type FeedbackItemStatus,
} from "./comment-publisher.js";
import { checkFeedbackPublicationGates, type FeedbackGateOptions, type FeedbackPublicationEvidence } from "./gates.js";
import { GitPublisher, type FeedbackPushIntent, type GitRunner, type PublishResult } from "./git-publisher.js";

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
  /** Values of the secrets the daemon can read, now, for the secret-value gate. */
  secretValues(): Promise<readonly string[]>;
  /** The publisher token, read at the moment of use. */
  publisherToken(binding: FeedbackBinding): Promise<string | undefined>;
  /** Where the binding's pushes go, and the object directory holding the run's candidate. */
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
    if (end.status !== "completed") return { complete: true, reason: "run-interrupted" };
    const evidence = await this.o.source.evidence(runId, batch);
    if (!evidence) return { complete: true, reason: "no-candidate" };
    const ids = feedbackEffectIds(batch.batchId);
    const base = { batchId: batch.batchId, runId, lane: batch.lane };

    // The push, when there is something to push.
    let push: PublishResult | undefined;
    let reason: FeedbackReasonCode | undefined;
    const verified = evidence.verify.every((v) => v.exitCode === 0);
    if (!evidence.candidate) reason = verified ? (evidence.candidateReason ?? "no-candidate") : "verify-failed";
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
      const existing = await this.o.outbox.get(this.o.outboxId, ids.push);
      if (existing?.intent.kind === "push") {
        // Decided before (or in flight): settle or reconcile it, never gate it again.
        push = existing.outcome
          ? { state: existing.state, outcome: existing.outcome }
          : binding
            ? await this.pushes.reconcile(existing.intent, await this.target(binding, runId))
            : { state: existing.state, ...(existing.uncertain ? { outcome: existing.uncertain } : {}) };
      } else if (!binding) push = await this.pushes.hold(intent, "binding-not-current");
      else {
        const target = await this.o.source.pushTarget(binding, runId);
        const gate = await checkFeedbackPublicationGates(
          {
            intent,
            batch,
            binding,
            profileDigest: await this.o.source.profileDigest(binding),
            pr,
            evidence,
            secrets: await this.o.source.secretValues(),
            objectsDir: target.objectsDir,
          },
          { scratchRoot: this.o.scratchRoot, ...(this.o.git ? { git: this.o.git } : {}), ...this.o.gates },
        );
        push = gate.ok
          ? await this.pushes.publish(intent, await this.target(binding, runId))
          : await this.pushes.hold(intent, gate.reason);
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

  /** The batches with an effect not yet settled, by id with their run: the sweep's work. */
  async openBatches(): Promise<{ batchId: string; runId: string }[]> {
    const open = await this.o.outbox.list(this.o.outboxId, { open: true });
    const seen = new Map<string, string>();
    for (const view of open) seen.set(view.intent.batchId, view.intent.runId);
    return [...seen].map(([batchId, runId]) => ({ batchId, runId }));
  }

  private async target(binding: FeedbackBinding, runId: string) {
    const target = await this.o.source.pushTarget(binding, runId);
    return { ...target, credential: () => this.o.source.publisherToken(binding) };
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
      verify: evidence.verify.map((v, i) => ({
        label: evidence.verifyLabels[i] ?? `verify ${i + 1}`,
        passed: v.exitCode === 0,
      })),
      items: evidence.items,
      batchId: batch.batchId,
      runId,
    });
    const { intent, body } = this.commentPublisher.prepare(
      { effectId, batchId: batch.batchId, runId, lane: batch.lane },
      text,
    );
    const target = { repositoryId: batch.lane.repositoryId, prNumber: batch.lane.prNumber };
    const existing = await this.o.outbox.get(this.o.outboxId, effectId);
    if (existing?.intent.kind === "comment" && existing.intent.bodyDigest !== intent.bodyDigest) {
      // The text came out differently this time (a login or a note changed): the stored intent
      // stands; only a read can settle it, and nothing new is posted.
      if (existing.outcome) return { state: existing.state, outcome: existing.outcome };
      return { state: existing.state, ...(existing.uncertain ? { outcome: existing.uncertain } : {}) };
    }
    return this.commentPublisher.publish(intent, body, target);
  }
}
