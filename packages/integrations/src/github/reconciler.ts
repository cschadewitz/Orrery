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
 *    (payload first). Anything else from another account is counted and dropped, never journaled.
 * 4. Compare with what the journal holds for that pull request: an edit is a new observation (a new
 *    content digest), a dismissal a new observation suppressed as `review-dismissed`, and an item
 *    that is gone from a list read in full is tombstoned (`event-deleted`). A list that was not
 *    read in full (over its bound, or failed) never implies that anything is gone.
 * 5. Only when every step succeeded and nothing was over a bound: write the checkpoint, last.
 *
 * Baseline without backfill (design 6.2): `baselineRepository` takes the same scan at enrollment
 * and records every item on every open pull request, from any account, as `baseline` (ids and
 * digests, no payload, never dispatched). Then it writes the binding's baseline record: the pull
 * requests it read in full and the highest pull request number of any state. Until that record
 * exists the binding is enrolling, and `reconcileRepository` refuses to scan it. A resumed
 * baseline rescans and journals only what is missing. Afterwards:
 * - an item already observed as `baseline` stays `baseline` when it is edited;
 * - on a pull request in the baseline, or numbered above it, new items are observed as usual;
 * - a pull request at or below the number and not in the baseline (closed or not yet open at
 *   enrollment) is adopted the first time a scan reads it in full: what it holds then is baselined,
 *   and the adoption is recorded after it.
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
  type IntakeBaselineView,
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
  latestPullRequestNumber(repositoryId: number, signal?: AbortSignal): Promise<number>;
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
  /** Enrolled reviewers by numeric id. Only their feedback is journaled outside the baseline. */
  reviewerIds: ReadonlySet<number>;
}

export interface ReconcileOptions {
  /** Read conversation comments too. Off by default: they do not trigger in v1. */
  issueComments?: boolean;
  limits?: Partial<ReconcileLimits>;
  /** The intake fence the caller holds. */
  fence?: IntakeWriteOptions["fence"];
  signal?: AbortSignal;
  /** The writer's clock, for the checkpoint's and the baseline's `completedAt`. */
  now?: () => Date;
}

export interface ReconcileCounts {
  /** Pull requests whose lists were read. */
  scanned: number;
  /** Open pull requests from forks, not scanned. */
  forks: number;
  /** New observations written (new events, edits, dismissals), baseline ones excepted. */
  observed: number;
  /** New `baseline` observations written. */
  baselined: number;
  /** Observations already in the journal. */
  unchanged: number;
  tombstoned: number;
  /** Pull requests adopted into the baseline by this scan. */
  adopted: number;
  /** Items from accounts that are not enrolled: counted, never journaled. */
  dropped: number;
  /** Items over the payload bound: journaled as `suppressed` without a payload. */
  tooLarge: number;
  /** Pending reviews and inline comments that name no review: not feedback yet. */
  skipped: number;
  /** Items seen again after their tombstone: refused by the journal, counted here. */
  afterTombstone: number;
}

/**
 * Some of it was journaled, but not all of it was read: a list over its bound (`saturated` names
 * where) or a request that failed. Nothing was inferred from what was missing, and no checkpoint
 * or baseline was written.
 */
export interface PartialScan {
  status: "partial";
  counts: ReconcileCounts;
  saturated: { pullRequests: boolean; prNumbers: number[] };
  error?: GitHubRequestError;
}

/** The repository is not the enrolled one (renamed or transferred, by name). Nothing was journaled. */
export interface MismatchedScan {
  status: "mismatch";
  reason: Extract<FeedbackReasonCode, "repository-mismatch">;
  counts: ReconcileCounts;
}

export type ReconcileOutcome =
  /** Everything was read in full and journaled; the checkpoint was written. */
  | { status: "complete"; checkpoint: IntakeCheckpoint; counts: ReconcileCounts }
  /** The binding has no baseline yet: nothing was read or written. Take the baseline first. */
  | { status: "enrolling"; counts: ReconcileCounts }
  | PartialScan
  | MismatchedScan;

export type BaselineOutcome =
  /** The baseline is complete: taken now, or earlier (then nothing was read). */
  { status: "complete"; baseline: IntakeBaselineView; counts: ReconcileCounts } | PartialScan | MismatchedScan;

type Deps = { reader: FeedbackSourceReader; journal: IntakeJournal; payloads: IntakePayloadStore };
type Lists = {
  reviews: GitHubList<GitHubReview>;
  comments: GitHubList<GitHubReviewComment>;
  issueComments?: GitHubList<GitHubIssueComment>;
};
/** How one pull request's items are recorded: as usual, or all as `baseline`. */
type Mode = "watch" | "baseline";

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

const zeroCounts = (): ReconcileCounts => ({
  scanned: 0,
  forks: 0,
  observed: 0,
  baselined: 0,
  unchanged: 0,
  tombstoned: 0,
  adopted: 0,
  dropped: 0,
  tooLarge: 0,
  skipped: 0,
  afterTombstone: 0,
});

/**
 * Scan one enrolled repository once. Throws only for a journal or payload store failure (the
 * caller treats the scan as failed); provider failures come back as a `partial` outcome with the
 * error.
 */
export async function reconcileRepository(
  deps: Deps,
  binding: ReconcileBinding,
  options: ReconcileOptions = {},
): Promise<ReconcileOutcome> {
  const baseline = await deps.journal.baseline(binding.repositoryId, binding.bindingId);
  if (!baseline) return { status: "enrolling", counts: zeroCounts() };
  const inBaseline = new Set([...baseline.prNumbers, ...baseline.adopted]);
  const scan = await scanRepository(deps, binding, options, {
    mode: (pr) => (pr.number <= baseline.maxPrNumber && !inBaseline.has(pr.number) ? "baseline" : "watch"),
    // Adopted after what it held was baselined: a crash in between baselines it again, never less.
    done: async (pr, mode, write) => {
      if (mode !== "baseline") return 0;
      const { fresh } = await deps.journal.adopt(
        { repositoryId: binding.repositoryId, bindingId: binding.bindingId, prNumber: pr.number },
        write,
      );
      return fresh ? 1 : 0;
    },
  });
  if (scan.status !== "read") return scan;
  const { journal } = deps;
  const generation = (await journal.checkpoint(binding.repositoryId))?.generation ?? 0;
  const checkpoint = await journal.writeCheckpoint(
    {
      repositoryId: binding.repositoryId,
      bindingId: binding.bindingId,
      completedAt: (options.now?.() ?? new Date()).toISOString(),
      prs: scan.prs,
    },
    generation,
    scan.write,
  );
  return { status: "complete", checkpoint, counts: scan.counts };
}

/**
 * Take the binding's baseline (design 6.2), or return the one it has. Resumable: a scan that was
 * interrupted, over a bound or failed wrote no baseline record, and the next one journals only
 * what is missing. The caller enables the binding only on `complete`.
 */
export async function baselineRepository(
  deps: Deps,
  binding: ReconcileBinding,
  options: ReconcileOptions = {},
): Promise<BaselineOutcome> {
  const existing = await deps.journal.baseline(binding.repositoryId, binding.bindingId);
  if (existing) return { status: "complete", baseline: existing, counts: zeroCounts() };
  const scan = await scanRepository(deps, binding, options, { mode: () => "baseline", latest: true });
  if (scan.status !== "read") return scan;
  const { baseline } = await deps.journal.writeBaseline(
    {
      repositoryId: binding.repositoryId,
      bindingId: binding.bindingId,
      maxPrNumber: Math.max(scan.latest, ...scan.prs.map((pr) => pr.number)),
      prNumbers: scan.prs.map((pr) => pr.number),
      completedAt: (options.now?.() ?? new Date()).toISOString(),
    },
    scan.write,
  );
  return { status: "complete", baseline: { ...baseline, adopted: [] }, counts: scan.counts };
}

interface ScanPlan {
  mode(pr: GitHubPullRequest): Mode;
  /** After a pull request was read in full and recorded; returns how many were adopted. */
  done?(pr: GitHubPullRequest, mode: Mode, write: IntakeWriteOptions): Promise<number>;
  /** Read the highest pull request number first. */
  latest?: boolean;
}

type ScanResult =
  | PartialScan
  | MismatchedScan
  | {
      status: "read";
      counts: ReconcileCounts;
      prs: IntakeCheckpoint["prs"];
      latest: number;
      write: IntakeWriteOptions;
    };

async function scanRepository(
  deps: Deps,
  binding: ReconcileBinding,
  options: ReconcileOptions,
  plan: ScanPlan,
): Promise<ScanResult> {
  const limits = { ...RECONCILE_DEFAULTS, ...options.limits };
  const signal = options.signal;
  const write: IntakeWriteOptions = options.fence ? { fence: options.fence } : {};
  const counts = zeroCounts();
  const saturated = { pullRequests: false, prNumbers: [] as number[] };
  const { reader, journal } = deps;
  const repositoryId = binding.repositoryId;
  const partial = (error?: GitHubRequestError): PartialScan => ({
    status: "partial",
    counts,
    saturated,
    ...(error ? { error } : {}),
  });

  let pulls: GitHubList<GitHubPullRequest>;
  let latest = 0;
  try {
    const repository = await reader.repository(repositoryId, signal);
    if (repository.id !== repositoryId || repository.fullName.toLowerCase() !== binding.repositoryName.toLowerCase())
      return { status: "mismatch", reason: "repository-mismatch", counts };
    // Before the list: a pull request opened after this read is numbered above it, so it is new.
    if (plan.latest) latest = await reader.latestPullRequestNumber(repositoryId, signal);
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
      if (!result.fresh) counts.unchanged++;
      else if (observation.state === "baseline") counts.baselined++;
      else counts.observed++;
    } catch (error) {
      if (error instanceof OrreryError && error.code === "RETRY_CONFLICT" && error.details?.reason === "tombstoned") {
        counts.afterTombstone++;
        return;
      }
      throw error;
    }
  };

  const prs: IntakeCheckpoint["prs"] = [];
  let failure: GitHubRequestError | undefined;
  for (const pr of pulls.items) {
    if (pr.head.repositoryId !== repositoryId) {
      counts.forks++;
      continue;
    }
    let lists: Lists;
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
    const mode = plan.mode(pr);
    const known = current.get(pr.number);
    const baselined = (kind: FeedbackEventKind, nativeId: number) =>
      mode === "baseline" || known?.get(key(kind, nativeId))?.state === "baseline";
    for (const item of normalize(binding, pr, lists, counts, baselined)) await record(item);

    // Deletions, only from lists read in full: an event the journal holds that is gone now.
    const complete = {
      review: lists.reviews.complete,
      review_comment: lists.comments.complete,
      issue_comment: lists.issueComments?.complete === true,
    } satisfies Record<FeedbackEventKind, boolean>;
    const full = lists.reviews.complete && lists.comments.complete && lists.issueComments?.complete !== false;
    if (!full) saturated.prNumbers.push(pr.number);
    const present = new Set([
      ...lists.reviews.items.map((r) => key("review", r.id)),
      ...lists.comments.items.map((c) => key("review_comment", c.id)),
      ...(lists.issueComments?.items.map((c) => key("issue_comment", c.id)) ?? []),
    ]);
    for (const event of known?.values() ?? []) {
      if (event.state === "tombstoned" || !complete[event.kind] || present.has(key(event.kind, event.nativeId)))
        continue;
      const gone = await journal.tombstone(
        { repositoryId, kind: event.kind, nativeId: event.nativeId, reason: "event-deleted" },
        write,
      );
      if (gone?.fresh) counts.tombstoned++;
    }
    if (full && plan.done) counts.adopted += await plan.done(pr, mode, write);
    prs.push({ number: pr.number, headSha: pr.head.sha });
  }

  if (failure || saturated.pullRequests || saturated.prNumbers.length > 0) return partial(failure);
  return { status: "read", counts, prs, latest, write };
}

/**
 * Every item of one pull request as an observation with its payload: `baseline` for what
 * `baselined` names, whoever wrote it; otherwise only an enrolled reviewer's, accepted or
 * suppressed.
 */
function normalize(
  binding: ReconcileBinding,
  pr: GitHubPullRequest,
  lists: Lists,
  counts: ReconcileCounts,
  baselined: (kind: FeedbackEventKind, nativeId: number) => boolean,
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
  /**
   * Baselined; or accepted with its payload; or suppressed: dismissed, or over the payload bound.
   * Undefined when it is dropped (an account that is not enrolled, or none).
   */
  const state = (
    kind: FeedbackEventKind,
    nativeId: number,
    author: GitHubAccount | null,
    payload: FeedbackPayload,
    dismissed: boolean,
  ) => {
    if (author === null) {
      counts.dropped++;
      return undefined;
    }
    if (baselined(kind, nativeId)) return { state: "baseline" as const };
    if (!binding.reviewerIds.has(author.id)) {
      counts.dropped++;
      return undefined;
    }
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
    const payload: FeedbackPayload = { kind: "review", nativeId: review.id, state: review.state, body: review.body };
    const decided = state("review", review.id, review.author, payload, review.state === "DISMISSED");
    if (!decided || !review.author) continue;
    out.push({
      observation: { ...base("review", review.id, review.author), reviewState: review.state, ...decided },
      payload,
    });
  }
  for (const comment of lists.comments.items) {
    if (comment.reviewId === null) {
      counts.skipped++;
      continue;
    }
    const payload: FeedbackPayload = {
      kind: "review_comment",
      nativeId: comment.id,
      reviewId: comment.reviewId,
      ...(comment.inReplyToId === undefined ? {} : { inReplyToId: comment.inReplyToId }),
      path: comment.path,
      line: comment.line,
      body: comment.body,
    };
    const decided = state("review_comment", comment.id, comment.author, payload, false);
    if (!decided || !comment.author) continue;
    out.push({
      observation: { ...base("review_comment", comment.id, comment.author), reviewId: comment.reviewId, ...decided },
      payload,
    });
  }
  for (const comment of lists.issueComments?.items ?? []) {
    const payload: FeedbackPayload = { kind: "issue_comment", nativeId: comment.id, body: comment.body };
    const decided = state("issue_comment", comment.id, comment.author, payload, false);
    if (!decided || !comment.author) continue;
    out.push({ observation: { ...base("issue_comment", comment.id, comment.author), ...decided }, payload });
  }
  return out;
}
