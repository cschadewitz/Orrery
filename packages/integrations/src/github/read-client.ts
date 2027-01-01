/**
 * The read-only GitHub client (#1852; reusable by the tracker import #349): the authenticated
 * account, users and repositories, open pull requests, and their reviews, review comments and
 * conversation comments; and issues with what they wait for (#349). It only ever sends `GET`.
 *
 * Everything is addressed by numeric id where GitHub allows it (`/repositories/{id}/…`), so a
 * renamed or transferred repository is still the same repository, and a name never decides
 * anything. Names are resolved to ids once, by `user(login)` and `repositoryByName`.
 *
 * Answers are validated: an id JavaScript cannot hold exactly, a commit id that is not a full
 * object id, or a field of the wrong type fails the whole call (`invalid-response`) rather than
 * being guessed at. Lists are paged up to a bound; a list over its bound says so (`complete:
 * false`), and a caller must not read anything into what it did not get.
 */
import { z } from "zod";
import { GitHubNumericIdSchema, GitObjectIdSchema, FeedbackReviewStateSchema } from "@orrery/core";
import { GitHubRequestError, GitHubTransport, type GitHubRateLimit, type GitHubTransportOptions } from "./transport.js";

/** GitHub's largest page. */
export const GITHUB_MAX_PER_PAGE = 100;
/** The bound on one list when a caller names none. */
export const GITHUB_DEFAULT_LIST_LIMIT = 1_000;

const Id = GitHubNumericIdSchema;
const Text = z.string().max(1_000_000);
const Time = z.string().datetime({ offset: true });

const AccountWire = z.object({ id: Id, login: z.string().min(1).max(100), type: z.string().max(50) });
const RepositoryWire = z.object({
  id: Id,
  node_id: z.string().min(1).max(200),
  name: z.string().min(1).max(200),
  full_name: z.string().min(1).max(300),
  owner: AccountWire,
  private: z.boolean(),
  fork: z.boolean(),
  default_branch: z.string().min(1).max(500),
});
const LabelWire = z.object({ id: Id, name: z.string().min(1).max(200) });
const PullRequestWire = z.object({
  id: Id,
  node_id: z.string().min(1).max(200),
  number: Id,
  state: z.enum(["open", "closed"]),
  draft: z.boolean().optional(),
  user: AccountWire.nullable(),
  labels: z.array(z.object({ id: Id, name: z.string().max(200) })),
  head: z.object({ ref: z.string().min(1).max(500), sha: GitObjectIdSchema, repo: z.object({ id: Id }).nullable() }),
  base: z.object({ ref: z.string().min(1).max(500), repo: z.object({ id: Id }) }),
  updated_at: Time,
});
const ReviewWire = z.object({
  id: Id,
  node_id: z.string().min(1).max(200),
  user: AccountWire.nullable(),
  body: Text.nullable(),
  state: FeedbackReviewStateSchema,
  commit_id: GitObjectIdSchema.nullable(),
  submitted_at: Time.optional(),
});
const ReviewCommentWire = z.object({
  id: Id,
  node_id: z.string().min(1).max(200),
  pull_request_review_id: Id.nullable(),
  in_reply_to_id: Id.optional(),
  user: AccountWire.nullable(),
  body: Text,
  path: z.string().min(1).max(4096),
  line: z.number().int().nullable().optional(),
  commit_id: GitObjectIdSchema,
  updated_at: Time,
});
const IssueCommentWire = z.object({
  id: Id,
  node_id: z.string().min(1).max(200),
  user: AccountWire.nullable(),
  body: Text.nullable().optional(),
  updated_at: Time,
});
const Count = z.number().int().nonnegative();
/**
 * An issue as every issue route renders it. A pull request is listed as an issue too, with
 * `pull_request`. The summaries, `parent_issue_url`, `type` and `issue_field_values` are missing on a
 * server that does not have the feature, which is not the same as none.
 */
const IssueWire = z.object({
  id: Id,
  node_id: z.string().min(1).max(200),
  number: Id,
  title: z.string().max(2_000),
  body: Text.nullable().optional(),
  state: z.enum(["open", "closed"]),
  state_reason: z.string().max(100).nullable().optional(),
  labels: z.array(z.union([z.string().max(200), z.object({ name: z.string().max(200) })])),
  assignees: z.array(AccountWire).nullable().optional(),
  milestone: z
    .object({ title: z.string().max(1_000) })
    .nullable()
    .optional(),
  type: z
    .object({ name: z.string().max(500) })
    .nullable()
    .optional(),
  issue_field_values: z.array(z.unknown()).nullable().optional(),
  html_url: z.string().url().max(2_000),
  repository_url: z.string().url().max(2_000),
  parent_issue_url: z.string().url().max(2_000).nullable().optional(),
  issue_dependencies_summary: z.object({ total_blocked_by: Count }).optional(),
  sub_issues_summary: z.object({ total: Count }).optional(),
  pull_request: z.unknown().optional(),
  created_at: Time,
  updated_at: Time,
});

/** A user, bot or organization. Decisions use `id`; `login` is display only. */
export interface GitHubAccount {
  id: number;
  login: string;
  type: "user" | "bot" | "other";
}
export interface GitHubRepository {
  id: number;
  nodeId: string;
  /** `owner/name` as GitHub reports it now. Display and the fetch-remote check only. */
  fullName: string;
  owner: GitHubAccount;
  private: boolean;
  fork: boolean;
  defaultBranch: string;
}
export interface GitHubPullRequest {
  id: number;
  nodeId: string;
  number: number;
  state: "open" | "closed";
  draft: boolean;
  /** `null` for a deleted account. */
  author: GitHubAccount | null;
  labels: { id: number; name: string }[];
  head: { ref: string; sha: string; repositoryId: number | null };
  base: { ref: string; repositoryId: number };
  updatedAt: string;
}
export interface GitHubReview {
  id: number;
  nodeId: string;
  author: GitHubAccount | null;
  /** `""` when the review has none. */
  body: string;
  state: z.infer<typeof FeedbackReviewStateSchema>;
  commitId: string | null;
  submittedAt?: string;
}
export interface GitHubReviewComment {
  id: number;
  nodeId: string;
  reviewId: number | null;
  inReplyToId?: number;
  author: GitHubAccount | null;
  body: string;
  path: string;
  /** `null` when the comment is outdated. */
  line: number | null;
  commitId: string;
  updatedAt: string;
}
export interface GitHubIssueComment {
  id: number;
  nodeId: string;
  author: GitHubAccount | null;
  body: string;
  updatedAt: string;
}

export interface GitHubIssue {
  id: number;
  nodeId: string;
  number: number;
  title: string;
  body: string;
  state: "open" | "closed";
  /** GitHub's word for why it is in that state, when it has one. */
  stateReason: string | null;
  labels: string[];
  assignees: GitHubAccount[];
  milestone: string | null;
  /** The organization's issue type. */
  type: string | null;
  /** How many custom issue fields have a value. */
  fieldValues: number;
  /** The page a person opens. */
  url: string;
  /** Its repository's API URL, by name as it is now: only for telling whether two issues share one. */
  repositoryUrl: string;
  /** The parent's API URL; `null` for none, `undefined` when the server does not say. */
  parentUrl: string | null | undefined;
  /** How many issues it waits for, finished ones included; `undefined` when the server does not say. */
  blockedByCount: number | undefined;
  subIssueCount: number | undefined;
  isPullRequest: boolean;
  createdAt: string;
  updatedAt: string;
}

/** What GitHub says of one issue number. A number is never given to a second issue. */
export type GitHubIssueLookup =
  | { state: "present"; issue: GitHubIssue }
  /** Transferred; `url` is the API URL GitHub points to, which is not followed. */
  | { state: "moved"; url: string }
  /** Deleted (410). */
  | { state: "gone" }
  /** 404: GitHub does not say whether it never existed or this token may not see it. */
  | { state: "not-visible" };

/** One bounded list. */
export interface GitHubList<T> {
  items: T[];
  /** False when the list has more than the bound: `items` is then a prefix, never the whole. */
  complete: boolean;
  /** True when the provider answered every page `304 Not Modified` (served from the cache). */
  notModified: boolean;
}

export interface GitHubListOptions {
  /** At most this many items. Defaults to `GITHUB_DEFAULT_LIST_LIMIT`. */
  limit?: number;
  signal?: AbortSignal;
}

/** Validators for paged answers, kept with the URL they came from. */
export interface GitHubEtagEntry {
  etag: string;
  data: unknown;
  /** The page after this one, when there was one. */
  next?: string;
  /** Whether the page held a full `per_page` of items. */
  full: boolean;
}
export interface GitHubEtagCache {
  get(url: string): GitHubEtagEntry | undefined;
  set(url: string, entry: GitHubEtagEntry): void;
}

/** A bounded in-memory cache, least recently used out first. Nothing is written anywhere. */
export class MemoryEtagCache implements GitHubEtagCache {
  private readonly entries = new Map<string, GitHubEtagEntry>();
  constructor(private readonly max = 2_000) {}
  get(url: string) {
    const entry = this.entries.get(url);
    if (entry) {
      this.entries.delete(url);
      this.entries.set(url, entry);
    }
    return entry;
  }
  set(url: string, entry: GitHubEtagEntry) {
    this.entries.delete(url);
    this.entries.set(url, entry);
    while (this.entries.size > this.max) this.entries.delete(this.entries.keys().next().value!);
  }
}

export interface GitHubReadClientOptions extends GitHubTransportOptions {
  /** Defaults to a fresh `MemoryEtagCache`. */
  etags?: GitHubEtagCache;
  /** Items per page, 1 to 100 (the default). Smaller pages are for tests of paging. */
  perPage?: number;
}

const account = (wire: z.infer<typeof AccountWire>): GitHubAccount => ({
  id: wire.id,
  login: wire.login,
  type: wire.type === "User" ? "user" : wire.type === "Bot" ? "bot" : "other",
});
const maybeAccount = (wire: z.infer<typeof AccountWire> | null) => (wire === null ? null : account(wire));

/** A login or repository name segment as GitHub spells them; anything else never reaches a URL. */
const NAME = /^[A-Za-z0-9](?:[A-Za-z0-9._-]{0,99})$/;

export class GitHubReadClient {
  readonly transport: GitHubTransport;
  private readonly etags: GitHubEtagCache;
  private readonly perPage: number;

  constructor(
    options: GitHubReadClientOptions | { transport: GitHubTransport; etags?: GitHubEtagCache; perPage?: number },
  ) {
    this.transport = "transport" in options ? options.transport : new GitHubTransport(options);
    this.etags = options.etags ?? new MemoryEtagCache();
    this.perPage = options.perPage ?? GITHUB_MAX_PER_PAGE;
    if (!Number.isSafeInteger(this.perPage) || this.perPage < 1 || this.perPage > GITHUB_MAX_PER_PAGE)
      throw new RangeError(`perPage is 1 to ${GITHUB_MAX_PER_PAGE}`);
  }

  /** The rate budget the last answer reported. */
  get rate(): GitHubRateLimit | undefined {
    return this.transport.lastRate;
  }

  /** The token's own account. */
  async authenticatedUser(signal?: AbortSignal): Promise<GitHubAccount> {
    return account(await this.one("/user", AccountWire, signal));
  }

  /** Resolve a login to its account, once (enrollment). */
  async user(login: string, signal?: AbortSignal): Promise<GitHubAccount> {
    return account(await this.one(`/users/${this.name(login, "login")}`, AccountWire, signal));
  }

  async repository(repositoryId: number, signal?: AbortSignal): Promise<GitHubRepository> {
    return repository(await this.one(`/repositories/${this.id(repositoryId)}`, RepositoryWire, signal));
  }

  /** Resolve `owner/name` to the repository, once (enrollment). A renamed one is followed to its id. */
  async repositoryByName(owner: string, name: string, signal?: AbortSignal): Promise<GitHubRepository> {
    const path = `/repos/${this.name(owner, "owner")}/${this.name(name, "repository name")}`;
    return repository(await this.one(path, RepositoryWire, signal));
  }

  /** Resolve a label by its name in one repository, once (enrollment's opt-out label). */
  async label(repositoryId: number, name: string, signal?: AbortSignal): Promise<{ id: number; name: string }> {
    if (typeof name !== "string" || name.length === 0 || name.length > 200) throw new TypeError("not a GitHub label");
    const path = `/repositories/${this.id(repositoryId)}/labels/${encodeURIComponent(name)}`;
    const wire = await this.one(path, LabelWire, signal);
    return { id: wire.id, name: wire.name };
  }

  async pullRequest(repositoryId: number, number: number, signal?: AbortSignal): Promise<GitHubPullRequest> {
    const path = `/repositories/${this.id(repositoryId)}/pulls/${this.id(number)}`;
    return pullRequest(await this.one(path, PullRequestWire, signal));
  }

  /**
   * Open pull requests, newest first: GitHub's default order for this list (created, descending),
   * so no `sort` or `direction` is sent.
   */
  openPullRequests(repositoryId: number, options?: GitHubListOptions): Promise<GitHubList<GitHubPullRequest>> {
    const path = `/repositories/${this.id(repositoryId)}/pulls`;
    return this.list(path, { state: "open" }, PullRequestWire, pullRequest, options);
  }

  /**
   * The highest pull request number of any state, or 0 when the repository has none: one request
   * for the newest pull request (GitHub's default order for this list is created, newest first,
   * so no `sort` or `direction` is sent). A baseline records it so that a pull request closed at
   * enrollment and reopened later is not taken for a new one.
   */
  async latestPullRequestNumber(repositoryId: number, signal?: AbortSignal): Promise<number> {
    const path = `/repositories/${this.id(repositoryId)}/pulls`;
    const response = await this.transport.request({
      path,
      query: { state: "all", per_page: 1 },
      ...(signal ? { signal } : {}),
    });
    const page = parse(z.array(z.object({ number: Id })), response.data, path);
    return Math.max(0, ...page.map((pr) => pr.number));
  }

  /** Submitted reviews, oldest first (a token's own pending review too, as GitHub shows it). */
  reviews(repositoryId: number, number: number, options?: GitHubListOptions): Promise<GitHubList<GitHubReview>> {
    const path = `/repositories/${this.id(repositoryId)}/pulls/${this.id(number)}/reviews`;
    return this.list(path, {}, ReviewWire, review, options);
  }

  /** Inline review comments, oldest first: GitHub's default order for this list. */
  reviewComments(
    repositoryId: number,
    number: number,
    options?: GitHubListOptions,
  ): Promise<GitHubList<GitHubReviewComment>> {
    const path = `/repositories/${this.id(repositoryId)}/pulls/${this.id(number)}/comments`;
    return this.list(path, {}, ReviewCommentWire, reviewComment, options);
  }

  /** Conversation comments on the pull request, oldest first. */
  issueComments(
    repositoryId: number,
    number: number,
    options?: GitHubListOptions,
  ): Promise<GitHubList<GitHubIssueComment>> {
    const path = `/repositories/${this.id(repositoryId)}/issues/${this.id(number)}/comments`;
    return this.list(path, {}, IssueCommentWire, issueComment, options);
  }

  /**
   * One page of issues and pull requests, open and closed, least recently updated first. Do not
   * rely on whether one updated exactly at `since` is included. `full` says the page held `perPage` of them, so there may be more.
   */
  async issuesPage(
    repositoryId: number,
    options: { since?: string; page?: number; signal?: AbortSignal } = {},
  ): Promise<{ issues: GitHubIssue[]; full: boolean }> {
    const path = `/repositories/${this.id(repositoryId)}/issues`;
    const response = await this.transport.request({
      path,
      query: {
        state: "all",
        sort: "updated",
        direction: "asc",
        per_page: this.perPage,
        page: this.id(options.page ?? 1),
        ...(options.since === undefined ? {} : { since: options.since }),
      },
      ...(options.signal ? { signal: options.signal } : {}),
    });
    const page = parse(z.array(IssueWire), response.data, path);
    return { issues: page.map(issue), full: page.length >= this.perPage };
  }

  async issue(repositoryId: number, number: number, signal?: AbortSignal): Promise<GitHubIssueLookup> {
    const path = `/repositories/${this.id(repositoryId)}/issues/${this.id(number)}`;
    try {
      const response = await this.transport.request({ path, redirect: "report", ...(signal ? { signal } : {}) });
      if (response.location !== undefined) return { state: "moved", url: response.location };
      return { state: "present", issue: issue(parse(IssueWire, response.data, path)) };
    } catch (error) {
      if (error instanceof GitHubRequestError && error.status === 410) return { state: "gone" };
      if (error instanceof GitHubRequestError && error.kind === "not-found") return { state: "not-visible" };
      throw error;
    }
  }

  /** The issues that issue `number` waits for, in any repository this token can see. */
  blockedBy(repositoryId: number, number: number, options?: GitHubListOptions): Promise<GitHubList<GitHubIssue>> {
    const path = `/repositories/${this.id(repositoryId)}/issues/${this.id(number)}/dependencies/blocked_by`;
    return this.list(path, {}, IssueWire, issue, options);
  }

  private id(value: number): number {
    if (!Id.safeParse(value).success) throw new TypeError("a GitHub id is a positive safe integer");
    return value;
  }

  private name(value: string, what: string): string {
    if (!NAME.test(value)) throw new TypeError(`not a GitHub ${what}`);
    return value;
  }

  private async one<S extends z.ZodType>(path: string, schema: S, signal?: AbortSignal): Promise<z.infer<S>> {
    const response = await this.transport.request({ path, ...(signal ? { signal } : {}) });
    return parse(schema, response.data, path);
  }

  private async list<W extends z.ZodType, T>(
    path: string,
    query: Record<string, string>,
    schema: W,
    map: (wire: z.infer<W>) => T,
    options: GitHubListOptions = {},
  ): Promise<GitHubList<T>> {
    const limit = options.limit ?? GITHUB_DEFAULT_LIST_LIMIT;
    if (!Number.isSafeInteger(limit) || limit < 1) throw new RangeError("a list limit is a positive integer");
    const items: T[] = [];
    let notModified = true;
    let next: string | undefined = this.firstPage(path, query);
    const seen = new Set<string>();
    while (next !== undefined) {
      if (seen.has(next))
        throw new GitHubRequestError("invalid-response", "paging loops back", { method: "GET", path });
      seen.add(next);
      // A 304 says this page is unchanged, not that no page came after it: a full last page can
      // gain a successor without changing. So only a page that cannot have one is asked about.
      const stored = this.etags.get(next);
      const cached = stored && (stored.next !== undefined || !stored.full) ? stored : undefined;
      const response = await this.transport.request({
        path: next,
        ...(cached ? { etag: cached.etag } : {}),
        ...(options.signal ? { signal: options.signal } : {}),
      });
      let data: unknown;
      let following: string | undefined;
      if (response.notModified) {
        if (!cached)
          throw new GitHubRequestError("invalid-response", "304 for a page never read", { method: "GET", path });
        data = cached.data;
        following = cached.next;
      } else {
        notModified = false;
        data = response.data;
        following = response.links.next;
        if (response.etag !== undefined) {
          const full = Array.isArray(data) && data.length >= this.perPage;
          this.etags.set(next, {
            etag: response.etag,
            data,
            full,
            ...(following === undefined ? {} : { next: following }),
          });
        }
      }
      const page = parse(z.array(schema), data, path);
      for (const wire of page) {
        if (items.length >= limit) return { items, complete: false, notModified: false };
        items.push(map(wire));
      }
      next = following;
    }
    return { items, complete: true, notModified };
  }

  private firstPage(path: string, query: Record<string, string>): string {
    const url = new URL(`${this.transport.baseUrl}${path}`);
    for (const [key, value] of Object.entries({ ...query, per_page: String(this.perPage) }))
      url.searchParams.set(key, value);
    return url.href;
  }
}

function parse<S extends z.ZodType>(schema: S, data: unknown, path: string): z.infer<S> {
  const parsed = schema.safeParse(data);
  if (!parsed.success) {
    const where = parsed.error.issues[0]?.path.join(".") ?? "";
    throw new GitHubRequestError("invalid-response", `the answer does not match the API (${where || "body"})`, {
      method: "GET",
      path,
    });
  }
  return parsed.data;
}

const repository = (w: z.infer<typeof RepositoryWire>): GitHubRepository => ({
  id: w.id,
  nodeId: w.node_id,
  fullName: w.full_name,
  owner: account(w.owner),
  private: w.private,
  fork: w.fork,
  defaultBranch: w.default_branch,
});
const pullRequest = (w: z.infer<typeof PullRequestWire>): GitHubPullRequest => ({
  id: w.id,
  nodeId: w.node_id,
  number: w.number,
  state: w.state,
  draft: w.draft ?? false,
  author: maybeAccount(w.user),
  labels: w.labels.map((l) => ({ id: l.id, name: l.name })),
  head: { ref: w.head.ref, sha: w.head.sha, repositoryId: w.head.repo?.id ?? null },
  base: { ref: w.base.ref, repositoryId: w.base.repo.id },
  updatedAt: w.updated_at,
});
const review = (w: z.infer<typeof ReviewWire>): GitHubReview => ({
  id: w.id,
  nodeId: w.node_id,
  author: maybeAccount(w.user),
  body: w.body ?? "",
  state: w.state,
  commitId: w.commit_id,
  ...(w.submitted_at === undefined ? {} : { submittedAt: w.submitted_at }),
});
const reviewComment = (w: z.infer<typeof ReviewCommentWire>): GitHubReviewComment => ({
  id: w.id,
  nodeId: w.node_id,
  reviewId: w.pull_request_review_id,
  ...(w.in_reply_to_id === undefined ? {} : { inReplyToId: w.in_reply_to_id }),
  author: maybeAccount(w.user),
  body: w.body,
  path: w.path,
  line: w.line ?? null,
  commitId: w.commit_id,
  updatedAt: w.updated_at,
});
const issueComment = (w: z.infer<typeof IssueCommentWire>): GitHubIssueComment => ({
  id: w.id,
  nodeId: w.node_id,
  author: maybeAccount(w.user),
  body: w.body ?? "",
  updatedAt: w.updated_at,
});
const issue = (w: z.infer<typeof IssueWire>): GitHubIssue => ({
  id: w.id,
  nodeId: w.node_id,
  number: w.number,
  title: w.title,
  body: w.body ?? "",
  state: w.state,
  stateReason: w.state_reason ?? null,
  labels: w.labels.map((l) => (typeof l === "string" ? l : l.name)),
  assignees: (w.assignees ?? []).map(account),
  milestone: w.milestone?.title ?? null,
  type: w.type?.name ?? null,
  fieldValues: w.issue_field_values?.length ?? 0,
  url: w.html_url,
  repositoryUrl: w.repository_url,
  // A list leaves the key out for an issue with no parent; the summary says the server has parents.
  parentUrl: w.parent_issue_url ?? (w.sub_issues_summary ? null : undefined),
  blockedByCount: w.issue_dependencies_summary?.total_blocked_by,
  subIssueCount: w.sub_issues_summary?.total,
  isPullRequest: w.pull_request !== undefined && w.pull_request !== null,
  createdAt: w.created_at,
  updatedAt: w.updated_at,
});
