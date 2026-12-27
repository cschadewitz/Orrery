/**
 * A fake GitHub REST API for tests of the feedback-trigger reader and publisher (part of #1852) and
 * of the issue reader (#349).
 *
 * `startFakeGitHub` serves the subset the feature uses on `127.0.0.1` at an ephemeral port, from
 * in-memory state the test scripts: the authenticated user, users by login, repositories by ID and by name, open
 * pull requests (head SHA, head repository ID for fork detection, draft, labels, base ref), their
 * reviews, review comments and issue comments, and creating an issue comment; and issues, listed
 * by last update with the pull requests among them, with their parent and what they wait for. An
 * issue's times are whole seconds, as GitHub's are. Responses carry
 * the headers a client has to honour: `Link` paging, weak `ETag` with `304 Not Modified` on a
 * matching `If-None-Match` (which, as on GitHub, costs no rate budget), and `x-ratelimit-*`. A
 * renamed repository answers its old name with a redirect to `/repositories/{id}`: `301` for a
 * read, `307` for a write, which keeps its method and body.
 *
 * Everything is deterministic: IDs come from per-kind counters, timestamps from a fake clock
 * that moves only when the test calls `advanceClock`, and nothing leaves the process. Faults are
 * queued with `fail` (401, 403 or 429 with retry guidance, 5xx, a reset connection, or a lost
 * response after the write took effect). Every request is kept in `requests` for assertions.
 *
 * It is a test double, not a model of GitHub: it implements what the feature reads and writes,
 * with GitHub's shapes and status codes for those, and nothing else. It fails closed on the rest:
 * an unknown route is 404, and a query parameter a route does not implement (`sort`, `since`, …)
 * or a `state` it does not know is 422, so a client cannot pass against behaviour the fake lacks.
 * Scripted mutations refuse states GitHub cannot reach (dismissing a review that is not an
 * approval or a change request, a reply across pull requests).
 */
import { createHash } from "node:crypto";
import { createServer, type IncomingMessage, type ServerResponse } from "node:http";
import type { AddressInfo } from "node:net";

export type ReviewState = "APPROVED" | "CHANGES_REQUESTED" | "COMMENTED" | "DISMISSED" | "PENDING";

export interface FakeUser {
  id: number;
  nodeId: string;
  login: string;
  type: "User" | "Bot" | "Organization";
}
export interface FakeRepository {
  id: number;
  nodeId: string;
  ownerId: number;
  owner: string;
  name: string;
  defaultBranch: string;
  /** Earlier `owner/name`s, lower-cased; each answers 301 to `/repositories/{id}`. */
  formerNames: string[];
}
export interface FakeLabel {
  id: number;
  nodeId: string;
  repositoryId: number;
  name: string;
}
export interface FakePullRequest {
  id: number;
  nodeId: string;
  repositoryId: number;
  number: number;
  state: "open" | "closed";
  draft: boolean;
  title: string;
  authorId: number;
  /** `repositoryId` is another repository's for a fork, `null` when the fork was deleted. */
  head: { ref: string; sha: string; repositoryId: number | null };
  base: { ref: string };
  labelIds: number[];
  createdAt: string;
  updatedAt: string;
}
export interface FakeReview {
  id: number;
  nodeId: string;
  repositoryId: number;
  pullNumber: number;
  userId: number;
  state: ReviewState;
  body: string;
  commitId: string;
  /** Absent while `PENDING`. */
  submittedAt?: string;
}
export interface FakeReviewComment {
  id: number;
  nodeId: string;
  repositoryId: number;
  pullNumber: number;
  reviewId: number;
  userId: number;
  body: string;
  path: string;
  line: number;
  commitId: string;
  inReplyToId?: number;
  createdAt: string;
  updatedAt: string;
}
export interface FakeIssueComment {
  id: number;
  nodeId: string;
  repositoryId: number;
  number: number;
  userId: number;
  body: string;
  createdAt: string;
  updatedAt: string;
}

/** An issue. It shares its repository's numbers with the pull requests. */
export interface FakeIssue {
  id: number;
  nodeId: string;
  repositoryId: number;
  number: number;
  state: "open" | "closed";
  stateReason: string | null;
  title: string;
  body: string | null;
  authorId: number;
  labelIds: number[];
  assigneeIds: number[];
  milestone: string | null;
  type: string | null;
  /** Issue ids, in any repository. */
  blockedBy: number[];
  parentId: number | null;
  createdAt: string;
  updatedAt: string;
}
export interface FakeIssueEdit {
  title?: string;
  body?: string | null;
  state?: "open" | "closed";
  stateReason?: string | null;
  labels?: readonly string[];
  assigneeIds?: readonly number[];
  milestone?: string | null;
  type?: string | null;
}

export interface TokenOptions {
  /** May create comments. Without it a write answers 403. Defaults to true. */
  write?: boolean;
  /** Repository IDs the token can see; others answer 404, as GitHub hides them. Defaults to all. */
  repositories?: readonly number[];
  /** Requests per window. Defaults to 5000, GitHub's for a user token. */
  rateLimit?: number;
}

/** A fault for the next `times` requests that match. */
export interface FaultSpec {
  method?: string;
  /** The URL path, exactly, or a pattern it must match. Any path when absent. */
  path?: string | RegExp;
  /** Defaults to 500. Ignored with `reset`. */
  status?: number;
  /** Destroy the connection instead of answering. */
  reset?: boolean;
  /** Let the request take effect first, then lose or replace its answer (a lost response). */
  afterEffect?: boolean;
  /** Seconds, sent as `retry-after`. */
  retryAfter?: number;
  /**
   * A primary rate limit: spends the token's budget for the window, so this and every later
   * request answer `x-ratelimit-remaining: 0` until the window resets (`advanceClock`).
   */
  rateLimitExhausted?: boolean;
  message?: string;
  /** Defaults to 1. */
  times?: number;
}

export interface LoggedRequest {
  /** From 1, unique for the server's life: `clearRequests` does not restart it. */
  seq: number;
  method: string;
  path: string;
  query: Record<string, string>;
  /** The bearer token as sent, if any. */
  token?: string;
  ifNoneMatch?: string;
  /** The parsed JSON body of a write. */
  body?: unknown;
  status: number | "reset";
}

export interface FakeGitHubOptions {
  /** The fake clock's start. Defaults to 2026-01-01T00:00:00Z. */
  startTime?: number;
  /** Page size when a request names none. Defaults to 30, as GitHub's. */
  defaultPerPage?: number;
  /** False for a server without issue dependencies, sub-issues or issue types: their fields are absent. */
  issueRelations?: boolean;
  /** Whether an issue list's `since` leaves out that very time, as GitHub's docs say. Default: it includes it. */
  sinceExclusive?: boolean;
}

export interface FakeGitHub {
  /** `http://127.0.0.1:<port>`: the API base URL, with no trailing slash. */
  readonly url: string;
  readonly port: number;
  /** Every request answered or failed so far, oldest first. */
  readonly requests: readonly LoggedRequest[];
  clearRequests(): void;
  now(): number;
  advanceClock(ms: number): void;

  addUser(login: string, options?: { type?: FakeUser["type"] }): FakeUser;
  /** Give a user a new login; the old one is free for another user, as on GitHub. */
  renameUser(userId: number, login: string): FakeUser;
  /** Accept `token` as `userId`. A token not added answers 401. */
  addToken(token: string, userId: number, options?: TokenOptions): void;
  revokeToken(token: string): void;
  /** Set what is left of a token's rate budget in the current window. */
  setRateRemaining(token: string, remaining: number): void;

  /** Add `owner/name`, creating the owner user if it does not exist. */
  addRepository(owner: string, name: string, options?: { defaultBranch?: string }): FakeRepository;
  renameRepository(repositoryId: number, owner: string, name: string): FakeRepository;
  /** The repository's label called `name`, created on first use. */
  label(repositoryId: number, name: string): FakeLabel;

  openPullRequest(
    repositoryId: number,
    options: {
      head: { ref: string; sha: string; repositoryId?: number | null };
      base?: string;
      authorId?: number;
      title?: string;
      draft?: boolean;
      labels?: readonly string[];
      number?: number;
    },
  ): FakePullRequest;
  moveHead(repositoryId: number, number: number, sha: string): FakePullRequest;
  setDraft(repositoryId: number, number: number, draft: boolean): FakePullRequest;
  setLabels(repositoryId: number, number: number, labels: readonly string[]): FakePullRequest;
  closePullRequest(repositoryId: number, number: number): FakePullRequest;
  reopenPullRequest(repositoryId: number, number: number): FakePullRequest;
  pullRequest(repositoryId: number, number: number): FakePullRequest;

  openIssue(repositoryId: number, options: FakeIssueEdit & { title: string; authorId?: number }): FakeIssue;
  editIssue(repositoryId: number, number: number, change: FakeIssueEdit): FakeIssue;
  /**
   * Set what an issue waits for, by issue id. Its `updatedAt` stays: whether GitHub moves it is not
   * documented, so a reader may not count on it.
   */
  setBlockedBy(repositoryId: number, number: number, issueIds: readonly number[]): FakeIssue;
  setParent(repositoryId: number, number: number, parentId: number | null): FakeIssue;
  /** Its number then answers 410 and is never used again. */
  deleteIssue(repositoryId: number, number: number): void;
  /** A new issue in the other repository; the old number then answers 301 to it. */
  transferIssue(repositoryId: number, number: number, toRepositoryId: number): FakeIssue;
  issue(repositoryId: number, number: number): FakeIssue;

  /** Submit a review (or leave it `PENDING`), with its inline comments; `commitId` defaults to the head. */
  submitReview(
    repositoryId: number,
    number: number,
    options: {
      userId: number;
      state: ReviewState;
      body?: string;
      commitId?: string;
      id?: number;
      comments?: readonly { path: string; line: number; body: string; id?: number }[];
    },
  ): FakeReview;
  editReview(reviewId: number, body: string): FakeReview;
  /** Only a submitted `APPROVED` or `CHANGES_REQUESTED` review can be dismissed. */
  dismissReview(reviewId: number): FakeReview;
  /** Remove a review and its comments. */
  deleteReview(reviewId: number): void;
  /**
   * A comment outside a review gets a `COMMENTED` review of its own, as on GitHub. `reviewId` and
   * `inReplyToId` must be on the same pull request.
   */
  addReviewComment(
    repositoryId: number,
    number: number,
    options: {
      userId: number;
      body: string;
      path: string;
      line: number;
      reviewId?: number;
      inReplyToId?: number;
      id?: number;
    },
  ): FakeReviewComment;
  editReviewComment(commentId: number, body: string): FakeReviewComment;
  deleteReviewComment(commentId: number): void;
  addIssueComment(
    repositoryId: number,
    number: number,
    options: { userId: number; body: string; id?: number },
  ): FakeIssueComment;
  editIssueComment(commentId: number, body: string): FakeIssueComment;
  deleteIssueComment(commentId: number): void;

  reviews(repositoryId: number, number: number): FakeReview[];
  reviewComments(repositoryId: number, number: number): FakeReviewComment[];
  issueComments(repositoryId: number, number: number): FakeIssueComment[];

  /** Queue a fault; faults are tried in the order queued. */
  fail(fault: FaultSpec): void;
  close(): Promise<void>;
}

const HOUR = 3_600_000;
const MAX_PER_PAGE = 100;
const SHA = /^[0-9a-f]{40}([0-9a-f]{24})?$/;
/** IDs per kind start far apart, so a value in a log says what it is; `id` options may collide on purpose. */
const ID_BASE = {
  user: 100,
  repository: 2_000,
  label: 30_000,
  pull: 400_000,
  review: 5_000_000,
  reviewComment: 60_000_000,
  issueComment: 700_000_000,
  issue: 8_000_000_000,
};
type Kind = keyof typeof ID_BASE;

class HttpError extends Error {
  constructor(
    readonly status: number,
    message: string,
    readonly headers: Record<string, string> = {},
  ) {
    super(message);
  }
}

interface Token {
  userId: number;
  write: boolean;
  repositories?: ReadonlySet<number>;
  limit: number;
  remaining: number;
  windowStart: number;
}

const copy = <T>(value: T): T => structuredClone(value);

function faultMessage(status: number, exhausted: boolean): string {
  if (status === 401) return "Bad credentials";
  if (exhausted) return "API rate limit exceeded.";
  if (status === 403 || status === 429) return "You have exceeded a secondary rate limit.";
  return status >= 500 ? "Server Error" : "Error";
}

export async function startFakeGitHub(options: FakeGitHubOptions = {}): Promise<FakeGitHub> {
  let clock = options.startTime ?? Date.UTC(2026, 0, 1);
  const defaultPerPage = options.defaultPerPage ?? 30;
  const next: Record<Kind, number> = { ...ID_BASE };
  const users = new Map<number, FakeUser>();
  const tokens = new Map<string, Token>();
  const repositories = new Map<number, FakeRepository>();
  const labels = new Map<number, FakeLabel>();
  const pulls = new Map<string, FakePullRequest>();
  const reviews = new Map<number, FakeReview>();
  const reviewComments = new Map<number, FakeReviewComment>();
  const issueComments = new Map<number, FakeIssueComment>();
  const issues = new Map<string, FakeIssue>();
  /** Numbers whose issue left: `null` when deleted, else where it was transferred to. */
  const departed = new Map<string, FakeIssue | null>();
  const relations = options.issueRelations ?? true;
  const faults: (FaultSpec & { left: number })[] = [];
  const requests: LoggedRequest[] = [];
  let requestSeq = 0;
  const iso = () => new Date(clock).toISOString();
  const isoSeconds = () => iso().replace(/\.\d+Z$/, "Z");

  const allocate = (kind: Kind, taken: ReadonlyMap<number, unknown>, id?: number) => {
    if (id !== undefined) {
      if (taken.has(id)) throw new Error(`${kind} ${id} already exists`);
      return id;
    }
    while (taken.has(next[kind])) next[kind]++;
    return next[kind]++;
  };
  const need = <T>(map: ReadonlyMap<number | string, T>, key: number | string, what: string): T => {
    const value = map.get(key);
    if (!value) throw new Error(`no ${what} ${key}`);
    return value;
  };
  const pullKey = (repositoryId: number, number: number) => `${repositoryId}#${number}`;
  const pull = (repositoryId: number, number: number) => need(pulls, pullKey(repositoryId, number), "pull request");
  const touch = (pr: FakePullRequest) => {
    pr.updatedAt = iso();
    return copy(pr);
  };
  const userByLogin = (login: string) => [...users.values()].find((u) => u.login.toLowerCase() === login.toLowerCase());
  const sorted = <T extends { id: number }>(values: Iterable<T>, keep: (value: T) => boolean) =>
    [...values].filter(keep).sort((a, b) => a.id - b.id);

  const issueById = (id: number) => [...issues.values()].find((i) => i.id === id);
  const nextNumber = (repositoryId: number) => {
    const prefix = `${repositoryId}#`;
    const taken = [...pulls.keys(), ...issues.keys(), ...departed.keys()].filter((key) => key.startsWith(prefix));
    return Math.max(0, ...taken.map((key) => Number(key.slice(prefix.length)))) + 1;
  };

  // ---- JSON as GitHub renders it ----
  const userJson = (id: number) => {
    const u = need(users, id, "user");
    return { login: u.login, id: u.id, node_id: u.nodeId, type: u.type, site_admin: false };
  };
  const repoJson = (r: FakeRepository) => ({
    id: r.id,
    node_id: r.nodeId,
    name: r.name,
    full_name: `${r.owner}/${r.name}`,
    owner: userJson(r.ownerId),
    private: false,
    fork: false,
    default_branch: r.defaultBranch,
    html_url: `https://github.test/${r.owner}/${r.name}`,
  });
  const html = (repositoryId: number, rest: string) => {
    const r = need(repositories, repositoryId, "repository");
    return `https://github.test/${r.owner}/${r.name}/${rest}`;
  };
  const pullJson = (pr: FakePullRequest) => {
    const repo = need(repositories, pr.repositoryId, "repository");
    const headRepo = pr.head.repositoryId === null ? undefined : repositories.get(pr.head.repositoryId);
    return {
      id: pr.id,
      node_id: pr.nodeId,
      number: pr.number,
      state: pr.state,
      draft: pr.draft,
      title: pr.title,
      user: userJson(pr.authorId),
      labels: pr.labelIds.map((id) => {
        const l = need(labels, id, "label");
        return { id: l.id, node_id: l.nodeId, name: l.name };
      }),
      head: {
        label: `${headRepo?.owner ?? "unknown"}:${pr.head.ref}`,
        ref: pr.head.ref,
        sha: pr.head.sha,
        repo: headRepo ? repoJson(headRepo) : null,
      },
      base: { label: `${repo.owner}:${pr.base.ref}`, ref: pr.base.ref, repo: repoJson(repo) },
      html_url: html(pr.repositoryId, `pull/${pr.number}`),
      created_at: pr.createdAt,
      updated_at: pr.updatedAt,
    };
  };
  const apiUrl = (repositoryId: number) => {
    const r = need(repositories, repositoryId, "repository");
    return `${server.url}/repos/${r.owner}/${r.name}`;
  };
  const issueJson = (i: FakeIssue) => {
    const parent = i.parentId === null ? undefined : issueById(i.parentId);
    const subIssues = [...issues.values()].filter((other) => other.parentId === i.id);
    return {
      id: i.id,
      node_id: i.nodeId,
      number: i.number,
      state: i.state,
      state_reason: i.stateReason,
      title: i.title,
      body: i.body,
      user: userJson(i.authorId),
      labels: i.labelIds.map((id) => {
        const l = need(labels, id, "label");
        return { id: l.id, node_id: l.nodeId, name: l.name };
      }),
      assignees: i.assigneeIds.map(userJson),
      milestone: i.milestone === null ? null : { title: i.milestone },
      url: `${apiUrl(i.repositoryId)}/issues/${i.number}`,
      repository_url: apiUrl(i.repositoryId),
      html_url: html(i.repositoryId, `issues/${i.number}`),
      created_at: i.createdAt,
      updated_at: i.updatedAt,
      ...(relations
        ? {
            type: i.type === null ? null : { name: i.type },
            // GitHub leaves the key out of a list for an issue with no parent.
            ...(parent ? { parent_issue_url: `${apiUrl(parent.repositoryId)}/issues/${parent.number}` } : {}),
            sub_issues_summary: {
              total: subIssues.length,
              completed: subIssues.filter((s) => s.state === "closed").length,
            },
            issue_dependencies_summary: {
              blocked_by: i.blockedBy.filter((id) => issueById(id)?.state === "open").length,
              total_blocked_by: i.blockedBy.length,
            },
          }
        : {}),
    };
  };
  /** A pull request as the issue routes render it. */
  const pullAsIssueJson = (pr: FakePullRequest) => {
    const { id, node_id, number, state, title, user, labels: named, html_url, created_at, updated_at } = pullJson(pr);
    const whole = (time: string) => time.replace(/\.\d+Z$/, "Z");
    return {
      ...{ id, node_id, number, state, title, user, labels: named, html_url },
      state_reason: null,
      body: null,
      assignees: [],
      milestone: null,
      repository_url: apiUrl(pr.repositoryId),
      pull_request: { url: `${apiUrl(pr.repositoryId)}/pulls/${pr.number}` },
      created_at: whole(created_at),
      updated_at: whole(updated_at),
    };
  };
  const reviewJson = (r: FakeReview) => ({
    id: r.id,
    node_id: r.nodeId,
    user: userJson(r.userId),
    body: r.body,
    state: r.state,
    commit_id: r.commitId,
    ...(r.submittedAt ? { submitted_at: r.submittedAt } : {}),
    html_url: html(r.repositoryId, `pull/${r.pullNumber}#pullrequestreview-${r.id}`),
  });
  const reviewCommentJson = (c: FakeReviewComment) => ({
    id: c.id,
    node_id: c.nodeId,
    pull_request_review_id: c.reviewId,
    ...(c.inReplyToId === undefined ? {} : { in_reply_to_id: c.inReplyToId }),
    user: userJson(c.userId),
    body: c.body,
    path: c.path,
    line: c.line,
    side: "RIGHT",
    commit_id: c.commitId,
    original_commit_id: c.commitId,
    created_at: c.createdAt,
    updated_at: c.updatedAt,
    html_url: html(c.repositoryId, `pull/${c.pullNumber}#discussion_r${c.id}`),
  });
  const issueCommentJson = (c: FakeIssueComment) => ({
    id: c.id,
    node_id: c.nodeId,
    user: userJson(c.userId),
    body: c.body,
    created_at: c.createdAt,
    updated_at: c.updatedAt,
    html_url: html(c.repositoryId, `pull/${c.number}#issuecomment-${c.id}`),
  });

  // ---- request handling ----
  interface Call {
    method: string;
    path: string;
    query: URLSearchParams;
    token: Token;
    body: unknown;
  }
  interface Answer {
    status: number;
    body: unknown;
    headers?: Record<string, string>;
  }

  const findRepo = (req: Call, prefix: string): FakeRepository => {
    let repo: FakeRepository | undefined;
    const byId = /^\/repositories\/(\d+)$/.exec(prefix);
    if (byId) repo = repositories.get(Number(byId[1]));
    else {
      const name = prefix.slice("/repos/".length).toLowerCase();
      repo = [...repositories.values()].find((r) => `${r.owner}/${r.name}`.toLowerCase() === name);
      const moved = repo ? undefined : [...repositories.values()].find((r) => r.formerNames.includes(name));
      if (moved && (!req.token.repositories || req.token.repositories.has(moved.id))) {
        const rest = req.path.slice(prefix.length);
        const search = req.query.size ? `?${req.query.toString()}` : "";
        // A client following a 301 may turn a POST into a GET; GitHub answers writes with 307.
        const [status, message] = req.method === "GET" ? [301, "Moved Permanently"] : [307, "Temporary Redirect"];
        throw new HttpError(status, message, {
          location: `${server.url}/repositories/${moved.id}${rest}${search}`,
        });
      }
    }
    if (!repo || (req.token.repositories && !req.token.repositories.has(repo.id)))
      throw new HttpError(404, "Not Found");
    return repo;
  };
  const findPull = (repo: FakeRepository, number: string) => {
    const pr = pulls.get(pullKey(repo.id, Number(number)));
    if (!pr) throw new HttpError(404, "Not Found");
    return pr;
  };
  const findIssue = (repo: FakeRepository, number: string) => {
    const key = pullKey(repo.id, Number(number));
    const left = departed.get(key);
    if (left === null) throw new HttpError(410, "This issue was deleted");
    if (left)
      throw new HttpError(301, "Moved Permanently", {
        location: `${server.url}/repositories/${left.repositoryId}/issues/${left.number}`,
      });
    const found = issues.get(key);
    if (!found) throw new HttpError(404, "Not Found");
    return found;
  };
  const page = (req: Call, items: unknown[]): Answer => {
    const perPage = Math.min(MAX_PER_PAGE, Math.max(1, Number(req.query.get("per_page")) || defaultPerPage));
    const current = Math.max(1, Math.floor(Number(req.query.get("page")) || 1));
    const last = Math.max(1, Math.ceil(items.length / perPage));
    const link = (n: number, rel: string) => {
      const query = new URLSearchParams(req.query);
      query.set("page", String(n));
      return `<${server.url}${req.path}?${query.toString()}>; rel="${rel}"`;
    };
    const links = [
      ...(current < last ? [link(current + 1, "next"), link(last, "last")] : []),
      ...(current > 1 ? [link(1, "first"), link(current - 1, "prev")] : []),
    ];
    return {
      status: 200,
      body: items.slice((current - 1) * perPage, current * perPage),
      ...(links.length ? { headers: { link: links.join(", ") } } : {}),
    };
  };

  const REPO = String.raw`(/repos/[^/]+/[^/]+|/repositories/\d+)`;
  /** The query parameters a list route implements; any other is refused, never ignored. */
  const PAGING = ["per_page", "page"] as const;
  type Route = [
    method: string,
    pattern: RegExp,
    route: (req: Call, m: RegExpExecArray) => Answer,
    query?: readonly string[],
  ];
  const routes: Route[] = [
    ["GET", /^\/user$/, (req) => ({ status: 200, body: userJson(req.token.userId) })],
    [
      "GET",
      /^\/users\/([^/]+)$/,
      (_req, m) => {
        const user = userByLogin(decodeURIComponent(m[1]!));
        if (!user) throw new HttpError(404, "Not Found");
        return { status: 200, body: userJson(user.id) };
      },
    ],
    ["GET", new RegExp(`^${REPO}$`), (req, m) => ({ status: 200, body: repoJson(findRepo(req, m[1]!)) })],
    [
      "GET",
      new RegExp(`^${REPO}/labels/([^/]+)$`),
      (req, m) => {
        const repo = findRepo(req, m[1]!);
        const name = decodeURIComponent(m[2]!);
        const label = [...labels.values()].find((l) => l.repositoryId === repo.id && l.name === name);
        if (!label) throw new HttpError(404, "Not Found");
        return { status: 200, body: { id: label.id, node_id: label.nodeId, name: label.name } };
      },
    ],
    [
      "GET",
      new RegExp(`^${REPO}/pulls$`),
      (req, m) => {
        const repo = findRepo(req, m[1]!);
        const state = req.query.get("state") ?? "open";
        if (!["open", "closed", "all"].includes(state)) throw new HttpError(422, "Validation Failed");
        const list = [...pulls.values()]
          .filter((pr) => pr.repositoryId === repo.id && (state === "all" || pr.state === state))
          .sort((a, b) => b.number - a.number);
        return page(req, list.map(pullJson));
      },
      [...PAGING, "state"],
    ],
    [
      "GET",
      new RegExp(`^${REPO}/pulls/(\\d+)$`),
      (req, m) => ({ status: 200, body: pullJson(findPull(findRepo(req, m[1]!), m[2]!)) }),
    ],
    [
      "GET",
      new RegExp(`^${REPO}/pulls/(\\d+)/reviews$`),
      (req, m) => {
        const pr = findPull(findRepo(req, m[1]!), m[2]!);
        const visible = (r: FakeReview) => r.state !== "PENDING" || r.userId === req.token.userId;
        return page(
          req,
          sorted(
            reviews.values(),
            (r) => r.repositoryId === pr.repositoryId && r.pullNumber === pr.number && visible(r),
          ).map(reviewJson),
        );
      },
      PAGING,
    ],
    [
      "GET",
      new RegExp(`^${REPO}/pulls/(\\d+)/comments$`),
      (req, m) => {
        const pr = findPull(findRepo(req, m[1]!), m[2]!);
        const visible = (c: FakeReviewComment) =>
          reviews.get(c.reviewId)?.state !== "PENDING" || c.userId === req.token.userId;
        return page(
          req,
          sorted(
            reviewComments.values(),
            (c) => c.repositoryId === pr.repositoryId && c.pullNumber === pr.number && visible(c),
          ).map(reviewCommentJson),
        );
      },
      PAGING,
    ],
    [
      "GET",
      new RegExp(`^${REPO}/issues$`),
      (req, m) => {
        const repo = findRepo(req, m[1]!);
        // Only the one order the issue reader asks for.
        const { state, sort, direction } = Object.fromEntries(req.query);
        if (state !== "all" || sort !== "updated" || direction !== "asc")
          throw new HttpError(
            422,
            "Validation Failed: the fake lists issues with state=all&sort=updated&direction=asc",
          );
        const since = req.query.get("since");
        const list = [
          ...[...issues.values()].filter((i) => i.repositoryId === repo.id).map(issueJson),
          ...[...pulls.values()].filter((pr) => pr.repositoryId === repo.id).map(pullAsIssueJson),
        ]
          .filter((i) => {
            const past = since === null ? 1 : Date.parse(i.updated_at) - Date.parse(since);
            return options.sinceExclusive ? past > 0 : past >= 0;
          })
          .sort((a, b) => Date.parse(a.updated_at) - Date.parse(b.updated_at) || a.number - b.number);
        return page(req, list);
      },
      [...PAGING, "state", "sort", "direction", "since"],
    ],
    [
      "GET",
      new RegExp(`^${REPO}/issues/(\\d+)$`),
      (req, m) => {
        const repo = findRepo(req, m[1]!);
        const pr = pulls.get(pullKey(repo.id, Number(m[2])));
        return { status: 200, body: pr ? pullAsIssueJson(pr) : issueJson(findIssue(repo, m[2]!)) };
      },
    ],
    [
      "GET",
      new RegExp(`^${REPO}/issues/(\\d+)/dependencies/blocked_by$`),
      (req, m) => {
        const found = findIssue(findRepo(req, m[1]!), m[2]!);
        if (!relations) throw new HttpError(404, "Not Found");
        // A blocker in a repository the token cannot see is left out, though the summary counts it.
        const visible = found.blockedBy
          .map(issueById)
          .filter((i) => i !== undefined)
          .filter((i) => !req.token.repositories || req.token.repositories.has(i.repositoryId));
        return page(req, visible.map(issueJson));
      },
      PAGING,
    ],
    [
      "GET",
      new RegExp(`^${REPO}/issues/(\\d+)/comments$`),
      (req, m) => {
        const pr = findPull(findRepo(req, m[1]!), m[2]!);
        return page(
          req,
          sorted(issueComments.values(), (c) => c.repositoryId === pr.repositoryId && c.number === pr.number).map(
            issueCommentJson,
          ),
        );
      },
      PAGING,
    ],
    [
      "POST",
      new RegExp(`^${REPO}/issues/(\\d+)/comments$`),
      (req, m) => {
        const pr = findPull(findRepo(req, m[1]!), m[2]!);
        if (!req.token.write) throw new HttpError(403, "Resource not accessible by personal access token");
        const body = (req.body as { body?: unknown } | undefined)?.body;
        if (typeof body !== "string" || body === "") throw new HttpError(422, "Validation Failed");
        const comment = fake.addIssueComment(pr.repositoryId, pr.number, { userId: req.token.userId, body });
        return { status: 201, body: issueCommentJson(comment) };
      },
    ],
  ];

  const rateHeaders = (t: Token) => ({
    "x-ratelimit-limit": String(t.limit),
    "x-ratelimit-remaining": String(t.remaining),
    "x-ratelimit-used": String(t.limit - t.remaining),
    "x-ratelimit-reset": String(Math.ceil((t.windowStart + HOUR) / 1000)),
    "x-ratelimit-resource": "core",
  });
  const tokenOf = (req: IncomingMessage) => /^(?:bearer|token)\s+(\S+)$/i.exec(req.headers.authorization ?? "")?.[1];

  const handle = (req: IncomingMessage, raw: string, entry: LoggedRequest): Answer => {
    const token = entry.token === undefined ? undefined : tokens.get(entry.token);
    if (!token) throw new HttpError(401, entry.token === undefined ? "Requires authentication" : "Bad credentials");
    if (clock >= token.windowStart + HOUR) {
      token.windowStart = clock;
      token.remaining = token.limit;
    }
    const rate = () => rateHeaders(token);
    if (token.remaining <= 0) {
      throw new HttpError(403, `API rate limit exceeded for user ID ${token.userId}.`, rate());
    }
    let body: unknown;
    if (raw !== "") {
      try {
        body = JSON.parse(raw);
      } catch {
        throw new HttpError(400, "Problems parsing JSON", rate());
      }
      entry.body = body;
    }
    const url = new URL(req.url ?? "/", server.url);
    const request: Call = { method: entry.method, path: url.pathname, query: url.searchParams, token, body };
    for (const [method, pattern, route, query = []] of routes) {
      const m = method === request.method ? pattern.exec(request.path) : null;
      if (!m) continue;
      let answer: Answer;
      try {
        const unsupported = [...request.query.keys()].filter((key) => !query.includes(key));
        if (unsupported.length)
          throw new HttpError(422, `Validation Failed: the fake does not implement ${unsupported.join(", ")}`);
        answer = route(request, m);
      } catch (error) {
        token.remaining--;
        if (error instanceof HttpError)
          throw new HttpError(error.status, error.message, { ...error.headers, ...rate() });
        throw error;
      }
      const etag = `W/"${createHash("sha256").update(JSON.stringify(answer.body)).digest("hex")}"`;
      const ifNoneMatch = req.headers["if-none-match"];
      const matches =
        request.method === "GET" && ifNoneMatch?.split(",").some((t) => t.trim().replace(/^W\//, "") === etag.slice(2));
      // GitHub does not charge an authenticated 304 to the rate budget.
      if (matches) return { status: 304, body: undefined, headers: { ...answer.headers, etag, ...rate() } };
      token.remaining--;
      return { ...answer, headers: { ...answer.headers, ...(request.method === "GET" ? { etag } : {}), ...rate() } };
    }
    token.remaining--;
    throw new HttpError(404, "Not Found", rate());
  };

  const send = (res: ServerResponse, entry: LoggedRequest, answer: Answer) => {
    entry.status = answer.status;
    const text = answer.body === undefined ? "" : JSON.stringify(answer.body);
    res.writeHead(answer.status, {
      ...(text ? { "content-type": "application/json; charset=utf-8" } : {}),
      "content-length": String(Buffer.byteLength(text)),
      ...answer.headers,
    });
    res.end(text);
  };
  const takeFault = (entry: LoggedRequest) => {
    const index = faults.findIndex(
      (f) =>
        (f.method === undefined || f.method.toUpperCase() === entry.method) &&
        (f.path === undefined || (typeof f.path === "string" ? f.path === entry.path : f.path.test(entry.path))),
    );
    if (index < 0) return undefined;
    const fault = faults[index]!;
    if (--fault.left <= 0) faults.splice(index, 1);
    return fault;
  };

  const http = createServer((req, res) => {
    const chunks: Buffer[] = [];
    req.on("data", (chunk: Buffer) => chunks.push(chunk));
    req.on("end", () => {
      const url = new URL(req.url ?? "/", server.url);
      const token = tokenOf(req);
      const ifNoneMatch = req.headers["if-none-match"];
      const entry: LoggedRequest = {
        seq: ++requestSeq,
        method: (req.method ?? "GET").toUpperCase(),
        path: url.pathname,
        query: Object.fromEntries(url.searchParams),
        ...(token === undefined ? {} : { token }),
        ...(ifNoneMatch === undefined ? {} : { ifNoneMatch }),
        status: 0,
      };
      requests.push(entry);
      const fault = takeFault(entry);
      let answer: Answer = { status: 500, body: undefined };
      if (!fault || fault.afterEffect) {
        try {
          answer = handle(req, Buffer.concat(chunks).toString("utf8"), entry);
        } catch (error) {
          // Anything but an HttpError is a bug in the fake; answer it rather than crash the test process.
          answer =
            error instanceof HttpError
              ? { status: error.status, body: { message: error.message }, headers: error.headers }
              : { status: 500, body: { message: String(error) } };
        }
      }
      if (fault) {
        if (fault.reset) {
          entry.status = "reset";
          req.socket.destroy();
          return;
        }
        const t = token === undefined ? undefined : tokens.get(token);
        if (fault.rateLimitExhausted && t) t.remaining = 0;
        const status = fault.status ?? 500;
        answer = {
          status,
          body: { message: fault.message ?? faultMessage(status, fault.rateLimitExhausted === true) },
          headers: {
            ...(t ? rateHeaders(t) : {}),
            ...(fault.retryAfter === undefined ? {} : { "retry-after": String(fault.retryAfter) }),
          },
        };
      }
      send(res, entry, answer);
    });
  });
  await new Promise<void>((resolve, reject) => {
    http.once("error", reject);
    http.listen(0, "127.0.0.1", () => resolve());
  });
  const port = (http.address() as AddressInfo).port;
  const server = { url: `http://127.0.0.1:${port}` };

  const fake: FakeGitHub = {
    url: server.url,
    port,
    requests,
    clearRequests: () => void requests.splice(0),
    now: () => clock,
    advanceClock(ms) {
      if (!(ms >= 0)) throw new Error("the clock only moves forward");
      clock += ms;
    },

    addUser(login, opts = {}) {
      if (userByLogin(login)) throw new Error(`user ${login} already exists`);
      const id = allocate("user", users);
      const user: FakeUser = { id, nodeId: `U_${id}`, login, type: opts.type ?? "User" };
      users.set(id, user);
      return copy(user);
    },
    renameUser(userId, login) {
      const user = need(users, userId, "user");
      const holder = userByLogin(login);
      if (holder && holder.id !== userId) throw new Error(`user ${login} already exists`);
      user.login = login;
      return copy(user);
    },
    addToken(token, userId, opts = {}) {
      need(users, userId, "user");
      const limit = opts.rateLimit ?? 5000;
      tokens.set(token, {
        userId,
        write: opts.write ?? true,
        ...(opts.repositories ? { repositories: new Set(opts.repositories) } : {}),
        limit,
        remaining: limit,
        windowStart: clock,
      });
    },
    revokeToken: (token) => void tokens.delete(token),
    setRateRemaining(token, remaining) {
      need(tokens, token, "token").remaining = remaining;
    },

    addRepository(owner, name, opts = {}) {
      const ownerId = userByLogin(owner)?.id ?? fake.addUser(owner).id;
      const id = allocate("repository", repositories);
      const repo: FakeRepository = {
        id,
        nodeId: `R_${id}`,
        ownerId,
        owner,
        name,
        defaultBranch: opts.defaultBranch ?? "main",
        formerNames: [],
      };
      repositories.set(id, repo);
      return copy(repo);
    },
    renameRepository(repositoryId, owner, name) {
      const repo = need(repositories, repositoryId, "repository");
      repo.formerNames.push(`${repo.owner}/${repo.name}`.toLowerCase());
      repo.ownerId = userByLogin(owner)?.id ?? fake.addUser(owner).id;
      repo.owner = owner;
      repo.name = name;
      return copy(repo);
    },
    label(repositoryId, name) {
      need(repositories, repositoryId, "repository");
      const found = [...labels.values()].find((l) => l.repositoryId === repositoryId && l.name === name);
      if (found) return copy(found);
      const id = allocate("label", labels);
      const created: FakeLabel = { id, nodeId: `LA_${id}`, repositoryId, name };
      labels.set(id, created);
      return copy(created);
    },

    openPullRequest(repositoryId, opts) {
      const repo = need(repositories, repositoryId, "repository");
      if (!SHA.test(opts.head.sha)) throw new Error(`not a commit id: ${opts.head.sha}`);
      const headRepositoryId = opts.head.repositoryId === undefined ? repositoryId : opts.head.repositoryId;
      if (headRepositoryId !== null) need(repositories, headRepositoryId, "repository");
      const number = opts.number ?? nextNumber(repositoryId);
      const key = pullKey(repositoryId, number);
      if (pulls.has(key) || issues.has(key) || departed.has(key)) throw new Error(`#${number} already exists`);
      const id = allocate("pull", new Map([...pulls.values()].map((p) => [p.id, p])));
      const pr: FakePullRequest = {
        id,
        nodeId: `PR_${id}`,
        repositoryId,
        number,
        state: "open",
        draft: opts.draft ?? false,
        title: opts.title ?? `Pull request ${number}`,
        authorId: opts.authorId ?? repo.ownerId,
        head: { ref: opts.head.ref, sha: opts.head.sha, repositoryId: headRepositoryId },
        base: { ref: opts.base ?? repo.defaultBranch },
        labelIds: (opts.labels ?? []).map((l) => fake.label(repositoryId, l).id),
        createdAt: iso(),
        updatedAt: iso(),
      };
      pulls.set(key, pr);
      return copy(pr);
    },
    moveHead(repositoryId, number, sha) {
      if (!SHA.test(sha)) throw new Error(`not a commit id: ${sha}`);
      const pr = pull(repositoryId, number);
      pr.head.sha = sha;
      return touch(pr);
    },
    setDraft(repositoryId, number, draft) {
      const pr = pull(repositoryId, number);
      pr.draft = draft;
      return touch(pr);
    },
    setLabels(repositoryId, number, names) {
      const pr = pull(repositoryId, number);
      pr.labelIds = names.map((l) => fake.label(repositoryId, l).id);
      return touch(pr);
    },
    closePullRequest(repositoryId, number) {
      const pr = pull(repositoryId, number);
      pr.state = "closed";
      return touch(pr);
    },
    reopenPullRequest(repositoryId, number) {
      const pr = pull(repositoryId, number);
      pr.state = "open";
      return touch(pr);
    },
    pullRequest: (repositoryId, number) => copy(pull(repositoryId, number)),

    openIssue(repositoryId, { authorId, ...opts }) {
      const repo = need(repositories, repositoryId, "repository");
      const id = allocate("issue", new Map([...issues.values()].map((i) => [i.id, i])));
      const number = nextNumber(repositoryId);
      const created: FakeIssue = {
        id,
        nodeId: `I_${id}`,
        repositoryId,
        number,
        state: "open",
        stateReason: null,
        title: opts.title,
        body: null,
        authorId: authorId ?? repo.ownerId,
        labelIds: [],
        assigneeIds: [],
        milestone: null,
        type: null,
        blockedBy: [],
        parentId: null,
        createdAt: isoSeconds(),
        updatedAt: isoSeconds(),
      };
      issues.set(pullKey(repositoryId, number), created);
      return fake.editIssue(repositoryId, number, opts);
    },
    editIssue(repositoryId, number, { labels: names, assigneeIds, ...change }) {
      const found = need(issues, pullKey(repositoryId, number), "issue");
      Object.assign(found, change, { updatedAt: isoSeconds() });
      if (names) found.labelIds = names.map((l) => fake.label(repositoryId, l).id);
      if (assigneeIds) found.assigneeIds = assigneeIds.map((id) => need(users, id, "user").id);
      return copy(found);
    },
    setBlockedBy(repositoryId, number, issueIds) {
      const found = need(issues, pullKey(repositoryId, number), "issue");
      for (const id of issueIds) if (!issueById(id)) throw new Error(`no issue with id ${id}`);
      found.blockedBy = [...issueIds];
      return copy(found);
    },
    setParent(repositoryId, number, parentId) {
      const found = need(issues, pullKey(repositoryId, number), "issue");
      if (parentId !== null && !issueById(parentId)) throw new Error(`no issue with id ${parentId}`);
      found.parentId = parentId;
      return copy(found);
    },
    deleteIssue(repositoryId, number) {
      const key = pullKey(repositoryId, number);
      need(issues, key, "issue");
      issues.delete(key);
      departed.set(key, null);
    },
    transferIssue(repositoryId, number, toRepositoryId) {
      const key = pullKey(repositoryId, number);
      const { title, body, state, stateReason } = need(issues, key, "issue");
      const moved = fake.openIssue(toRepositoryId, { title, body, state, stateReason });
      issues.delete(key);
      departed.set(key, moved);
      return moved;
    },
    issue: (repositoryId, number) => copy(need(issues, pullKey(repositoryId, number), "issue")),

    submitReview(repositoryId, number, opts) {
      const pr = pull(repositoryId, number);
      need(users, opts.userId, "user");
      const id = allocate("review", reviews, opts.id);
      const review: FakeReview = {
        id,
        nodeId: `PRR_${id}`,
        repositoryId,
        pullNumber: number,
        userId: opts.userId,
        state: opts.state,
        body: opts.body ?? "",
        commitId: opts.commitId ?? pr.head.sha,
        ...(opts.state === "PENDING" ? {} : { submittedAt: iso() }),
      };
      reviews.set(id, review);
      for (const c of opts.comments ?? []) {
        fake.addReviewComment(repositoryId, number, { ...c, userId: opts.userId, reviewId: id });
      }
      return copy(review);
    },
    editReview(reviewId, body) {
      const review = need(reviews, reviewId, "review");
      review.body = body;
      return copy(review);
    },
    dismissReview(reviewId) {
      const review = need(reviews, reviewId, "review");
      if (review.state !== "APPROVED" && review.state !== "CHANGES_REQUESTED")
        throw new Error(`a ${review.state} review cannot be dismissed`);
      review.state = "DISMISSED";
      return copy(review);
    },
    deleteReview(reviewId) {
      need(reviews, reviewId, "review");
      reviews.delete(reviewId);
      for (const c of [...reviewComments.values()]) if (c.reviewId === reviewId) reviewComments.delete(c.id);
    },
    addReviewComment(repositoryId, number, opts) {
      const pr = pull(repositoryId, number);
      need(users, opts.userId, "user");
      const onThisPull = (what: string, item: { repositoryId: number; pullNumber: number }) => {
        if (item.repositoryId !== repositoryId || item.pullNumber !== pr.number)
          throw new Error(`${what} is on another pull request`);
      };
      if (opts.inReplyToId !== undefined)
        onThisPull("the comment replied to", need(reviewComments, opts.inReplyToId, "review comment"));
      if (opts.reviewId !== undefined) onThisPull("the review", need(reviews, opts.reviewId, "review"));
      const review =
        opts.reviewId === undefined
          ? fake.submitReview(repositoryId, number, { userId: opts.userId, state: "COMMENTED" })
          : need(reviews, opts.reviewId, "review");
      const id = allocate("reviewComment", reviewComments, opts.id);
      const comment: FakeReviewComment = {
        id,
        nodeId: `PRRC_${id}`,
        repositoryId,
        pullNumber: pr.number,
        reviewId: review.id,
        userId: opts.userId,
        body: opts.body,
        path: opts.path,
        line: opts.line,
        commitId: review.commitId,
        ...(opts.inReplyToId === undefined ? {} : { inReplyToId: opts.inReplyToId }),
        createdAt: iso(),
        updatedAt: iso(),
      };
      reviewComments.set(id, comment);
      return copy(comment);
    },
    editReviewComment(commentId, body) {
      const comment = need(reviewComments, commentId, "review comment");
      comment.body = body;
      comment.updatedAt = iso();
      return copy(comment);
    },
    deleteReviewComment(commentId) {
      need(reviewComments, commentId, "review comment");
      reviewComments.delete(commentId);
    },
    addIssueComment(repositoryId, number, opts) {
      pull(repositoryId, number);
      need(users, opts.userId, "user");
      const id = allocate("issueComment", issueComments, opts.id);
      const comment: FakeIssueComment = {
        id,
        nodeId: `IC_${id}`,
        repositoryId,
        number,
        userId: opts.userId,
        body: opts.body,
        createdAt: iso(),
        updatedAt: iso(),
      };
      issueComments.set(id, comment);
      return copy(comment);
    },
    editIssueComment(commentId, body) {
      const comment = need(issueComments, commentId, "issue comment");
      comment.body = body;
      comment.updatedAt = iso();
      return copy(comment);
    },
    deleteIssueComment(commentId) {
      need(issueComments, commentId, "issue comment");
      issueComments.delete(commentId);
    },

    reviews: (repositoryId, number) =>
      copy(sorted(reviews.values(), (r) => r.repositoryId === repositoryId && r.pullNumber === number)),
    reviewComments: (repositoryId, number) =>
      copy(sorted(reviewComments.values(), (c) => c.repositoryId === repositoryId && c.pullNumber === number)),
    issueComments: (repositoryId, number) =>
      copy(sorted(issueComments.values(), (c) => c.repositoryId === repositoryId && c.number === number)),

    fail(fault) {
      const times = fault.times ?? 1;
      if (!(times >= 1)) throw new Error("a fault needs times >= 1");
      faults.push({ ...fault, left: times });
    },
    close: () =>
      new Promise<void>((resolve) => {
        http.close(() => resolve());
        http.closeAllConnections();
      }),
  };
  return fake;
}
