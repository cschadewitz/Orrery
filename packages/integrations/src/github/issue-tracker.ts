/**
 * GitHub issues through the tracker contract (#348, first part of #349; incubating flag
 * `planning-trackers`): the read side for one repository. It writes nothing and stores nothing.
 *
 * **Paging.** GitHub's issue list is a moving target: an issue edited during a read leaves its place
 * for the end, everything after it moves up, and an offset page then skips one. So a page is not
 * asked for by offset but by time: least recently updated first, `since` the last update already
 * read. `since` is inclusive, so the issues of that second come again, which the contract allows.
 * Only when a whole page shares one second does the cursor also count pages within it. The cursor is
 * `<since>` or `<since>/<page>`, empty at the start.
 *
 * **What an incremental read misses.** GitHub does not document whether a changed dependency or
 * parent moves an issue's update time, and a deleted or transferred issue leaves the list without a
 * word. A full scan from `start()`, with a `lookup` of what it did not come across, finds both.
 *
 * Pull requests share the list and the numbers with issues. They are not planning items.
 */
import {
  TRACKER_CONTRACT_VERSION,
  TrackerError,
  WorkItemPrioritySchema,
  PRIORITY_RANK,
  sha256,
  trackerSourceKey,
  type TrackerAdapter,
  type TrackerCallOptions,
  type TrackerCapabilities,
  type TrackerCheckpoint,
  type TrackerField,
  type TrackerItem,
  type TrackerItemRef,
  type TrackerLookup,
  type TrackerNote,
  type TrackerPage,
  type TrackerRelation,
  type TrackerSource,
  type TrackerState,
  type TrackerTarget,
  type WorkItemPriority,
} from "@orrery/core";
import { GitHubRequestError } from "./transport.js";
import type { GitHubIssue, GitHubReadClient } from "./read-client.js";

export interface GitHubIssueTrackerOptions {
  client: GitHubReadClient;
  /** The repository by its id, so that a rename changes nothing. */
  repositoryId: number;
  /** A label that starts with this names the priority, as in `priority:high`. */
  priorityLabelPrefix?: string;
  /** A label that starts with this names a release group, as in `ship-group:planning`. */
  releaseGroupLabelPrefix?: string;
}

const CURSOR = /^(?:(\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d(?:\.\d+)?Z)(?:\/([1-9]\d{0,5}))?)?$/;
const DISPLAY_ID = /^#([1-9]\d{0,14})$/;

export class GitHubIssueTracker implements TrackerAdapter {
  readonly source: TrackerSource;
  readonly capabilities: TrackerCapabilities;
  private readonly client: GitHubReadClient;
  private readonly repositoryId: number;
  private readonly priorityPrefix: string;
  private readonly releaseGroupPrefix: string;
  /** Issue ids by number, to name a parent. Safe to keep: a number is never given to another issue. */
  private readonly idByNumber = new Map<number, number>();

  constructor(options: GitHubIssueTrackerOptions) {
    this.client = options.client;
    this.repositoryId = options.repositoryId;
    this.priorityPrefix = (options.priorityLabelPrefix ?? "priority:").toLowerCase();
    this.releaseGroupPrefix = (options.releaseGroupLabelPrefix ?? "ship-group:").toLowerCase();
    if (!this.priorityPrefix || !this.releaseGroupPrefix) throw new TypeError("a label prefix is not empty");
    this.source = {
      provider: "github",
      instance: this.client.transport.baseUrl,
      namespace: `repository:${this.repositoryId}`,
    };
    const read = (how: "full" | "partial", detail?: string) => ({
      read: how,
      write: false,
      ...(detail === undefined ? {} : { detail }),
    });
    this.capabilities = {
      contract: TRACKER_CONTRACT_VERSION,
      fields: {
        title: read("full"),
        body: read("full"),
        state: read("full"),
        labels: read("full"),
        dependencies: read("partial", "blocked-by links, on a server that has them"),
        parent: read("partial", "the parent issue, on a server that has sub-issues"),
        assignee: read("full"),
        priority: read("partial", `labels that start with ${this.priorityPrefix}`),
        "release-group": read("partial", `labels that start with ${this.releaseGroupPrefix}; never the milestone`),
      },
      create: false,
      update: false,
      precondition: "none",
      correlation: false,
    };
  }

  start(): TrackerCheckpoint {
    return { contract: TRACKER_CONTRACT_VERSION, source: this.source, cursor: "" };
  }

  async changes(from: TrackerCheckpoint, options: TrackerCallOptions = {}): Promise<TrackerPage> {
    const cursor = CURSOR.exec(from.cursor);
    if (trackerSourceKey(from.source) !== trackerSourceKey(this.source) || !cursor)
      throw new TrackerError("invalid", "not a checkpoint of this repository");
    const since = cursor[1];
    const page = Number(cursor[2] ?? 1);
    return this.reading(async () => {
      const { issues, full } = await this.client.issuesPage(this.repositoryId, {
        page,
        ...(since === undefined ? {} : { since }),
        ...options,
      });
      for (const issue of issues) this.idByNumber.set(issue.number, issue.id);
      const items: TrackerItem[] = [];
      for (const issue of issues) if (!issue.isPullRequest) items.push(await this.item(issue, options));

      const last = issues.at(-1)?.updatedAt ?? since;
      const sameSecond = last !== undefined && since !== undefined && Date.parse(last) === Date.parse(since);
      const next = last === undefined ? "" : full && sameSecond ? `${since}/${page + 1}` : utc(last);
      return { items, checkpoint: { ...from, cursor: next }, caughtUp: !full };
    });
  }

  async lookup(target: TrackerTarget, options: TrackerCallOptions = {}): Promise<TrackerLookup> {
    const number = Number(DISPLAY_ID.exec(target.displayId)?.[1]);
    if (trackerSourceKey(target.ref.source) !== trackerSourceKey(this.source) || !number)
      throw new TrackerError("invalid", "not an issue of this repository");
    return this.reading(async () => {
      const found = await this.client.issue(this.repositoryId, number, options.signal);
      if (found.state !== "present") return found;
      const { issue } = found;
      if (issue.isPullRequest || String(issue.id) !== target.ref.nativeId) return { state: "not-visible" };
      return { state: "present", item: await this.item(issue, options) };
    });
  }

  private ref(id: number): TrackerItemRef {
    return { source: this.source, nativeId: String(id) };
  }

  private async item(issue: GitHubIssue, options: TrackerCallOptions): Promise<TrackerItem> {
    const notes: TrackerNote[] = [];
    const unread: TrackerField[] = [];
    const dependencies = await this.dependencies(issue, notes, unread, options);
    const parent = await this.parent(issue, notes, unread, options);
    const priority = this.priority(issue, notes);
    if (issue.milestone !== null)
      notes.push({
        code: "value-unmapped",
        field: "release-group",
        message: "It has a milestone, which does not become a release group or a date.",
        native: issue.milestone,
      });
    if (issue.fieldValues > 0)
      notes.push({
        code: "value-unmapped",
        field: "priority",
        message: `It has values in ${issue.fieldValues} custom issue field(s), which are not read. Use a ${this.priorityPrefix} label for its priority.`,
      });
    const item: Omit<TrackerItem, "revision"> = {
      ref: this.ref(issue.id),
      displayId: `#${issue.number}`,
      url: issue.url,
      title: issue.title.trim() === "" ? `#${issue.number}` : issue.title,
      body: issue.body,
      state: state(issue, notes),
      labels: issue.labels.filter((label) => label !== "").sort(),
      dependencies,
      ...(parent ? { parent } : {}),
      hasChildren: (issue.subIssueCount ?? 0) > 0,
      assignees: issue.assignees.map((user) => ({ id: String(user.id), name: user.login })),
      ...(priority ? { priority } : {}),
      releaseGroups: this.labelled(issue, this.releaseGroupPrefix),
      unread,
      notes,
      createdAt: issue.createdAt,
      updatedAt: issue.updatedAt,
    };
    // GitHub has no revision of an issue, and its update time is a whole second: two edits can share it.
    return { ...item, revision: sha256(JSON.stringify(item)) };
  }

  private async dependencies(
    issue: GitHubIssue,
    notes: TrackerNote[],
    unread: TrackerField[],
    options: TrackerCallOptions,
  ): Promise<TrackerRelation[]> {
    if (issue.blockedByCount === undefined) {
      unread.push("dependencies");
      notes.push({
        code: "field-unsupported",
        field: "dependencies",
        message: "This GitHub server does not report what an issue is blocked by. Add dependencies in the plan.",
      });
      return [];
    }
    if (issue.blockedByCount === 0) return [];
    const { items, complete } = await this.client.blockedBy(this.repositoryId, issue.number, options);
    if (!complete || items.length < issue.blockedByCount)
      notes.push({
        code: "list-truncated",
        field: "dependencies",
        message: `It is blocked by ${issue.blockedByCount} issues, and ${items.length} could be read. The token may not see the others.`,
      });
    return items
      .map((blocker): TrackerRelation =>
        sameUrl(blocker.repositoryUrl, issue.repositoryUrl)
          ? { kind: "item", ref: this.ref(blocker.id) }
          : { kind: "unresolved", url: blocker.url, reason: "other-namespace" },
      )
      .sort((a, b) => (JSON.stringify(a) < JSON.stringify(b) ? -1 : 1));
  }

  private async parent(
    issue: GitHubIssue,
    notes: TrackerNote[],
    unread: TrackerField[],
    options: TrackerCallOptions,
  ): Promise<TrackerRelation | undefined> {
    if (issue.parentUrl === undefined) {
      unread.push("parent");
      notes.push({
        code: "field-unsupported",
        field: "parent",
        message: "This GitHub server does not report an issue's parent. Set it in the plan.",
      });
      return undefined;
    }
    if (issue.parentUrl === null) return undefined;
    const [, repositoryUrl, digits] = /^(.*)\/issues\/([1-9]\d{0,14})$/.exec(issue.parentUrl) ?? [];
    if (repositoryUrl === undefined || digits === undefined)
      throw new TrackerError("invalid", "GitHub named a parent that is not an issue URL");
    if (!sameUrl(repositoryUrl, issue.repositoryUrl))
      return { kind: "unresolved", url: issue.parentUrl, reason: "other-namespace" };
    const number = Number(digits);
    let id = this.idByNumber.get(number);
    if (id === undefined) {
      const found = await this.client.issue(this.repositoryId, number, options.signal);
      if (found.state !== "present") return { kind: "unresolved", url: issue.parentUrl, reason: "not-visible" };
      id = found.issue.id;
      this.idByNumber.set(number, id);
    }
    return { kind: "item", ref: this.ref(id) };
  }

  /** What follows `prefix` on the labels that start with it, in any case. */
  private labelled(issue: GitHubIssue, prefix: string): string[] {
    const values = issue.labels
      .filter((label) => label.toLowerCase().startsWith(prefix))
      .map((label) => label.slice(prefix.length).trim());
    return [...new Set(values.filter((value) => value !== ""))].sort();
  }

  private priority(issue: GitHubIssue, notes: TrackerNote[]): WorkItemPriority | undefined {
    let highest: WorkItemPriority | undefined;
    for (const value of this.labelled(issue, this.priorityPrefix)) {
      const known = WorkItemPrioritySchema.safeParse(value.toLowerCase());
      if (!known.success)
        notes.push({
          code: "value-unmapped",
          field: "priority",
          message: `Its priority label is not one of ${WorkItemPrioritySchema.options.join(", ")}.`,
          native: value,
        });
      else if (!highest || PRIORITY_RANK[known.data] > PRIORITY_RANK[highest]) highest = known.data;
    }
    return highest;
  }

  /** Reads only, so a request without an answer changed nothing and can be made again. */
  private async reading<T>(read: () => Promise<T>): Promise<T> {
    try {
      return await read();
    } catch (error) {
      if (!(error instanceof GitHubRequestError)) throw error;
      const { retryAt } = error;
      if (error.retryable)
        throw new TrackerError("retry-later", error.message, retryAt === undefined ? {} : { retryAt }, {
          cause: error,
        });
      throw new TrackerError(
        error.kind === "invalid-response" ? "invalid" : "refused",
        error.message,
        {},
        {
          cause: error,
        },
      );
    }
  }
}

const REASONS: Readonly<Record<string, TrackerState["reason"]>> = {
  completed: "completed",
  not_planned: "not-planned",
  duplicate: "duplicate",
};

function state(issue: GitHubIssue, notes: TrackerNote[]): TrackerState {
  if (issue.state === "open") return { status: "open" };
  if (issue.stateReason === null) return { status: "closed" };
  const reason = REASONS[issue.stateReason];
  if (reason) return { status: "closed", reason };
  notes.push({
    code: "value-unmapped",
    field: "state",
    message: "It was closed for a reason Orrery does not know, so it counts as not done.",
    native: issue.stateReason,
  });
  return { status: "closed", reason: "other" };
}

/** GitHub names are the same in any case. */
const sameUrl = (a: string, b: string) => a.toLowerCase() === b.toLowerCase();
/** GitHub writes UTC already; anything else would not match `CURSOR`. */
const utc = (time: string) => (time.endsWith("Z") ? time : new Date(time).toISOString());
