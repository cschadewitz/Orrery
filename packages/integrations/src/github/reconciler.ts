/**
 * The intake reconciler (#451; feedback triggers #1852, incubating flag `feedback-triggers`): one
 * scan of one enrolled repository, from the provider into the intake journal. It is the pure core
 * of the poller: no timers, no leases, no retries; the client, the journal and the payload store
 * are injected.
 *
 * One scan:
 * 1. Read the repository by id. If its full name is not the one the binding expects, stop with
 *    `repository-mismatch` (the caller suspends the binding). Names decide nothing else.
 * 2. List the open pull requests. Only those whose head is in this repository are scanned; a fork's
 *    is skipped (its head repository id differs).
 * 3. For each, list its reviews, review comments and (when asked) conversation comments, and
 *    normalize each one from an enrolled reviewer into an observation, journaled with its payload
 *    (payload first). Anything from another account is counted and dropped, never journaled.
 * 4. Compare with what the journal holds for that pull request: an edit is a new observation (a new
 *    content digest), a dismissal a new observation suppressed as `review-dismissed`, and an item
 *    that is gone from a list read in full is tombstoned (`event-deleted`). A list that was not
 *    read in full (over its bound, or failed) never implies that anything is gone.
 * 5. Only when every step succeeded and nothing was over a bound: write the checkpoint, last.
 *
 * Time never decides whether something is new; identity and content digests do.
 */
import {
  type FeedbackActor,
  type FeedbackEvent,
  type FeedbackEventKind,
  type FeedbackReasonCode,
  OrreryError,
} from "@orrery/core";
import {
  feedbackContentDigest,
  INTAKE_PAYLOAD_MAX_BYTES,
  observeWithPayload,
  type FeedbackPayload,
  type IntakeCheckpoint,
  type IntakeJournal,
  type IntakeObservation,
  type IntakePayloadStore,
  type IntakeWriteOptions,
} from "@orrery/store";
import type {
  GitHubAccount,
  GitHubIssueComment,
  GitHubList,
  GitHubListOptions,
  GitHubPullRequest,
  GitHubRepository,
  GitHubReview,
  GitHubReviewComment,
} from "./read-client.js";
import { GitHubRequestError } from "./transport.js";

/** What the reconciler reads. `GitHubReadClient` is one; a test may hand in another. */
export interface FeedbackSourceReader {
  repository(repositoryId: number, signal?: AbortSignal): Promise<GitHubRepository>;
  openPullRequests(repositoryId: number, options?: GitHubListOptions): Promise<GitHubList<GitHubPullRequest>>;
  reviews(repositoryId: number, number: number, options?: GitHubListOptions): Promise<GitHubList<GitHubReview>>;
  reviewComments(
    repositoryId: number,
    number: number,
    options?: GitHubListOptions,
  ): Promise<GitHubList<GitHubReviewComment>>;
  issueComments(
    repositoryId: number,
    number: number,
    options?: GitHubListOptions,
  ): Promise<GitHubList<GitHubIssueComment>>;
}

/** The scan bounds (docs/feedback-triggers.md). Over one, the scan reports it and writes no checkpoint. */
export interface ReconcileLimits {
  maxPullRequests: number;
  /** Per pull request. */
  maxReviews: number;
  /** Per pull request and list. */
  maxComments: number;
}

export const RECONCILE_DEFAULTS: Readonly<ReconcileLimits> = {
  maxPullRequests: 50,
  maxReviews: 100,
  maxComments: 1_000,
};

/** What a scan needs to know about the binding. Every decision binds to the ids. */
export interface ReconcileBinding {
  bindingId: string;
  repositoryId: number;
  /** `owner/name` as enrolled; compared, case-insensitively, with what the provider reports now. */
  repositoryName: string;
  /** Enrolled reviewers by numeric id. Only their feedback is journaled. */
  reviewerIds: ReadonlySet<number>;
}

export interface ReconcileOptions {
  /** Read conversation comments too. Off by default: they do not trigger in v1. */
  issueComments?: boolean;
  limits?: Partial<ReconcileLimits>;
  /** The intake fence the caller holds. */
  fence?: IntakeWriteOptions["fence"];
  signal?: AbortSignal;
  /** The writer's clock, for the checkpoint's `completedAt`. */
  now?: () => Date;
}

export interface ReconcileCounts {
  /** Pull requests whose lists were read. */
  scanned: number;
  /** Open pull requests from forks, not scanned. */
  forks: number;
  /** New observations written (new events, edits, dismissals). */
  observed: number;
  /** Observations already in the journal. */
  unchanged: number;
  tombstoned: number;
  /** Items from accounts that are not enrolled: counted, never journaled. */
  dropped: number;
  /** Items over the payload bound: journaled as `suppressed` without a payload. */
  tooLarge: number;
  /** Pending reviews and inline comments that name no review: not feedback yet. */
  skipped: number;
  /** Items seen again after their tombstone: refused by the journal, counted here. */
  afterTombstone: number;
}

export type ReconcileOutcome =
  /** Everything was read in full and journaled; the checkpoint was written. */
  | { status: "complete"; checkpoint: IntakeCheckpoint; counts: ReconcileCounts }
  /**
   * Some of it was journaled, but not all of it was read: a list over its bound (`saturated`
   * names where) or a request that failed. No checkpoint; nothing was inferred from what was missing.
   */
  | {
      status: "partial";
      counts: ReconcileCounts;
      saturated: { pullRequests: boolean; prNumbers: number[] };
      error?: GitHubRequestError;
    }
  /** The repository is not the enrolled one (renamed or transferred, by name). Nothing was journaled. */
  | { status: "mismatch"; reason: Extract<FeedbackReasonCode, "repository-mismatch">; counts: ReconcileCounts };

const key = (kind: FeedbackEventKind, nativeId: number) => `${kind}:${nativeId}`;

function actorOf(account: GitHubAccount): FeedbackActor {
  return { id: account.id, login: account.login, type: account.type };
}

/** One normalized item: its observation (less digest and payload ref) and its payload. */
interface Normalized {
  observation: Omit<IntakeObservation, "contentDigest" | "payloadRef">;
  payload: FeedbackPayload;
}

const tooLarge = (payload: FeedbackPayload) => Buffer.byteLength(JSON.stringify(payload)) > INTAKE_PAYLOAD_MAX_BYTES;

/**
 * Scan one repository once. Throws only for a journal or payload store failure (the caller treats
 * the scan as failed); provider failures come back as a `partial` outcome with the error.
 */
export async function reconcileRepository(
  deps: { reader: FeedbackSourceReader; journal: IntakeJournal; payloads: IntakePayloadStore },
  binding: ReconcileBinding,
  options: ReconcileOptions = {},
): Promise<ReconcileOutcome> {
  const limits = { ...RECONCILE_DEFAULTS, ...options.limits };
  const signal = options.signal;
  const write: IntakeWriteOptions = options.fence ? { fence: options.fence } : {};
  const counts: ReconcileCounts = {
    scanned: 0,
    forks: 0,
    observed: 0,
    unchanged: 0,
    tombstoned: 0,
    dropped: 0,
    tooLarge: 0,
    skipped: 0,
    afterTombstone: 0,
  };
  const saturated = { pullRequests: false, prNumbers: [] as number[] };
  const { reader, journal } = deps;
  const repositoryId = binding.repositoryId;
  const partial = (error?: GitHubRequestError): ReconcileOutcome => ({
    status: "partial",
    counts,
    saturated,
    ...(error ? { error } : {}),
  });

  let pulls: GitHubList<GitHubPullRequest>;
  try {
    const repository = await reader.repository(repositoryId, signal);
    if (repository.id !== repositoryId || repository.fullName.toLowerCase() !== binding.repositoryName.toLowerCase())
      return { status: "mismatch", reason: "repository-mismatch", counts };
    pulls = await reader.openPullRequests(repositoryId, {
      limit: limits.maxPullRequests,
      ...(signal ? { signal } : {}),
    });
  } catch (error) {
    if (error instanceof GitHubRequestError) return partial(error);
    throw error;
  }
  if (!pulls.complete) saturated.pullRequests = true;

  // The journal's current observation of every event, per pull request.
  const current = new Map<number, Map<string, FeedbackEvent>>();
  for (const { event } of await journal.events(repositoryId)) {
    const byPr = current.get(event.subject.prNumber) ?? new Map<string, FeedbackEvent>();
    byPr.set(key(event.kind, event.nativeId), event);
    current.set(event.subject.prNumber, byPr);
  }

  const record = async (item: Normalized) => {
    const { observation, payload } = item;
    try {
      const result =
        observation.state === "accepted"
          ? await observeWithPayload(deps, observation, payload, write)
          : await journal.observe({ ...observation, contentDigest: feedbackContentDigest(payload) }, write);
      if (result.fresh) counts.observed++;
      else counts.unchanged++;
    } catch (error) {
      if (error instanceof OrreryError && error.code === "RETRY_CONFLICT" && error.details?.reason === "tombstoned") {
        counts.afterTombstone++;
        return;
      }
      throw error;
    }
  };

  const scannedPrs: IntakeCheckpoint["prs"] = [];
  let failure: GitHubRequestError | undefined;
  for (const pr of pulls.items) {
    if (pr.head.repositoryId !== repositoryId) {
      counts.forks++;
      continue;
    }
    let lists: {
      reviews: GitHubList<GitHubReview>;
      comments: GitHubList<GitHubReviewComment>;
      issueComments?: GitHubList<GitHubIssueComment>;
    };
    try {
      const list = (limit: number) => ({ limit, ...(signal ? { signal } : {}) });
      lists = {
        reviews: await reader.reviews(repositoryId, pr.number, list(limits.maxReviews)),
        comments: await reader.reviewComments(repositoryId, pr.number, list(limits.maxComments)),
        ...(options.issueComments
          ? { issueComments: await reader.issueComments(repositoryId, pr.number, list(limits.maxComments)) }
          : {}),
      };
    } catch (error) {
      // Keep what earlier pull requests journaled; infer nothing about this one.
      if (error instanceof GitHubRequestError) {
        failure = error;
        break;
      }
      throw error;
    }
    counts.scanned++;
    const items = normalize(binding, pr, lists, counts);
    for (const item of items) await record(item);

    // Deletions, only from lists read in full: an event the journal holds that is gone now.
    const complete = {
      review: lists.reviews.complete,
      review_comment: lists.comments.complete,
      issue_comment: lists.issueComments?.complete === true,
    } satisfies Record<FeedbackEventKind, boolean>;
    if (!lists.reviews.complete || !lists.comments.complete || lists.issueComments?.complete === false)
      saturated.prNumbers.push(pr.number);
    const present = new Set([
      ...lists.reviews.items.map((r) => key("review", r.id)),
      ...lists.comments.items.map((c) => key("review_comment", c.id)),
      ...(lists.issueComments?.items.map((c) => key("issue_comment", c.id)) ?? []),
    ]);
    for (const event of current.get(pr.number)?.values() ?? []) {
      if (event.state === "tombstoned" || !complete[event.kind] || present.has(key(event.kind, event.nativeId)))
        continue;
      const gone = await journal.tombstone(
        { repositoryId, kind: event.kind, nativeId: event.nativeId, reason: "event-deleted" },
        write,
      );
      if (gone?.fresh) counts.tombstoned++;
    }
    scannedPrs.push({ number: pr.number, headSha: pr.head.sha });
  }

  if (failure || saturated.pullRequests || saturated.prNumbers.length > 0) return partial(failure);
  const generation = (await journal.checkpoint(repositoryId))?.generation ?? 0;
  const checkpoint = await journal.writeCheckpoint(
    {
      repositoryId,
      bindingId: binding.bindingId,
      completedAt: (options.now?.() ?? new Date()).toISOString(),
      prs: scannedPrs,
    },
    generation,
    write,
  );
  return { status: "complete", checkpoint, counts };
}

/** Every item of one pull request from an enrolled reviewer, as observations with payloads. */
function normalize(
  binding: ReconcileBinding,
  pr: GitHubPullRequest,
  lists: {
    reviews: GitHubList<GitHubReview>;
    comments: GitHubList<GitHubReviewComment>;
    issueComments?: GitHubList<GitHubIssueComment>;
  },
  counts: ReconcileCounts,
): Normalized[] {
  const out: Normalized[] = [];
  const base = (kind: FeedbackEventKind, nativeId: number, author: GitHubAccount) => ({
    v: 1 as const,
    source: { provider: "github" as const, bindingId: binding.bindingId, repositoryId: binding.repositoryId },
    subject: { prNumber: pr.number, prNodeId: pr.nodeId },
    kind,
    nativeId,
    actor: actorOf(author),
    headSha: pr.head.sha,
  });
  const enrolled = (author: GitHubAccount | null): author is GitHubAccount => {
    if (author !== null && binding.reviewerIds.has(author.id)) return true;
    counts.dropped++;
    return false;
  };
  /** Accepted with its payload, or suppressed: dismissed, or over the payload bound. */
  const state = (payload: FeedbackPayload, dismissed: boolean) => {
    if (dismissed) return { state: "suppressed" as const, reason: "review-dismissed" as const };
    if (tooLarge(payload)) {
      counts.tooLarge++;
      return { state: "suppressed" as const, reason: "batch-too-large" as const };
    }
    return { state: "accepted" as const };
  };

  for (const review of lists.reviews.items) {
    if (review.state === "PENDING") {
      counts.skipped++;
      continue;
    }
    if (!enrolled(review.author)) continue;
    const payload: FeedbackPayload = { kind: "review", nativeId: review.id, state: review.state, body: review.body };
    out.push({
      observation: {
        ...base("review", review.id, review.author),
        reviewState: review.state,
        ...state(payload, review.state === "DISMISSED"),
      },
      payload,
    });
  }
  for (const comment of lists.comments.items) {
    if (comment.reviewId === null) {
      counts.skipped++;
      continue;
    }
    if (!enrolled(comment.author)) continue;
    const payload: FeedbackPayload = {
      kind: "review_comment",
      nativeId: comment.id,
      reviewId: comment.reviewId,
      ...(comment.inReplyToId === undefined ? {} : { inReplyToId: comment.inReplyToId }),
      path: comment.path,
      line: comment.line,
      body: comment.body,
    };
    out.push({
      observation: {
        ...base("review_comment", comment.id, comment.author),
        reviewId: comment.reviewId,
        ...state(payload, false),
      },
      payload,
    });
  }
  for (const comment of lists.issueComments?.items ?? []) {
    if (!enrolled(comment.author)) continue;
    const payload: FeedbackPayload = { kind: "issue_comment", nativeId: comment.id, body: comment.body };
    out.push({
      observation: { ...base("issue_comment", comment.id, comment.author), ...state(payload, false) },
      payload,
    });
  }
  return out;
}
