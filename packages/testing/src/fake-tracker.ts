/**
 * A tracker in memory that meets the tracker contract in full (#348): the reference adapter for
 * `tracker-conformance`, and the one provider so far that can be written to. Tests script what
 * people do in the tracker (`edit`, `remove`, `hide`, `move`) and what goes wrong (`failNext`).
 *
 * The clock is the test's: it moves only with `advanceClock`, so items changed without a tick
 * between them share a time, as they do in a tracker that keeps whole seconds.
 */
import {
  TRACKER_CONTRACT_VERSION,
  TRACKER_FIELDS,
  TrackerError,
  trackerItemKey,
  trackerSourceKey,
  type TrackerAdapter,
  type TrackerCapabilities,
  type TrackerDraft,
  type TrackerErrorKind,
  type TrackerField,
  type TrackerItem,
  type TrackerItemRef,
  type TrackerLookup,
  type TrackerPage,
  type TrackerCheckpoint,
  type TrackerSource,
  type TrackerTarget,
} from "@orrery/core";

interface Stored {
  item: TrackerItem;
  /** Orders changes that share a time. */
  change: number;
  correlation?: string;
  fate?: { state: "moved"; url: string } | { state: "gone" } | { state: "not-visible" };
}

export interface FakeTrackerOptions {
  source?: Partial<TrackerSource>;
  /** Items per page. Defaults to 2, so that paging is always exercised. */
  perPage?: number;
  /** Fields the tracker does not offer: unread, unwritable and noted on every item. */
  unsupported?: readonly TrackerField[];
  /** Whether items can be found by correlation. */
  correlation?: boolean;
}

export class FakeTracker implements TrackerAdapter {
  readonly source: TrackerSource;
  readonly capabilities: TrackerCapabilities;
  /** How many items were created or changed through the adapter. */
  writes = 0;
  private readonly stored = new Map<string, Stored>();
  private readonly perPage: number;
  private readonly unsupported: readonly TrackerField[];
  private readonly faults: {
    call: "read" | "write";
    kind: TrackerErrorKind;
    afterEffect: boolean;
    retryAt?: number;
  }[] = [];
  private clock = Date.UTC(2026, 0, 1);
  private lastChange = 0;
  private lastNumber = 0;
  /** When set, `findByCorrelation` misses what was created and says that it cannot be sure. */
  indexLags = false;

  constructor(options: FakeTrackerOptions = {}) {
    this.source = { provider: "fake", instance: "memory", namespace: "project:1", ...options.source };
    this.perPage = options.perPage ?? 2;
    this.unsupported = options.unsupported ?? [];
    const field = (name: TrackerField) =>
      this.unsupported.includes(name)
        ? { read: "none" as const, write: false, detail: "this tracker has no such field" }
        : { read: "full" as const, write: true };
    this.capabilities = {
      contract: TRACKER_CONTRACT_VERSION,
      fields: Object.fromEntries(TRACKER_FIELDS.map((name) => [name, field(name)])) as TrackerCapabilities["fields"],
      create: true,
      update: true,
      precondition: "atomic",
      incremental: "complete",
      correlation: options.correlation ?? true,
    };
  }

  // ---- what people do in the tracker ----

  advanceClock(ms: number): void {
    this.clock += ms;
  }
  add(draft: TrackerDraft & { title: string }): TrackerItem {
    return structuredClone(this.insert(draft).item);
  }
  edit(ref: TrackerItemRef, draft: TrackerDraft): TrackerItem {
    const stored = this.need(ref);
    this.apply(stored, draft);
    return structuredClone(stored.item);
  }
  remove(ref: TrackerItemRef): void {
    this.need(ref).fate = { state: "gone" };
  }
  hide(ref: TrackerItemRef): void {
    this.need(ref).fate = { state: "not-visible" };
  }
  /** Undo `hide`, as when access is given back. */
  show(ref: TrackerItemRef): void {
    delete this.need(ref).fate;
  }
  move(ref: TrackerItemRef, url: string): void {
    this.need(ref).fate = { state: "moved", url };
  }
  /** Fail the next read or write. With `afterEffect` a write is made first, and its answer lost. */
  failNext(
    call: "read" | "write",
    kind: TrackerErrorKind,
    options: { afterEffect?: boolean; retryAt?: number } = {},
  ): void {
    this.faults.push({
      call,
      kind,
      afterEffect: options.afterEffect ?? false,
      ...(options.retryAt === undefined ? {} : { retryAt: options.retryAt }),
    });
  }
  /** Every item the tracker holds, whoever made it. */
  all(): TrackerItem[] {
    return [...this.stored.values()].filter((s) => !s.fate).map((s) => structuredClone(s.item));
  }

  // ---- the adapter ----

  start(): TrackerCheckpoint {
    return { contract: TRACKER_CONTRACT_VERSION, source: this.source, cursor: "0" };
  }

  async changes(from: TrackerCheckpoint): Promise<TrackerPage> {
    if (trackerSourceKey(from.source) !== trackerSourceKey(this.source) || !/^\d+$/.test(from.cursor))
      throw new TrackerError("invalid", "not a checkpoint of this source");
    this.takeFault("read");
    const waiting = [...this.stored.values()]
      .filter((s) => !s.fate && s.change > Number(from.cursor))
      .sort((a, b) => a.change - b.change);
    const page = waiting.slice(0, this.perPage);
    return {
      items: page.map((s) => structuredClone(s.item)),
      checkpoint: { ...from, cursor: String(page.at(-1)?.change ?? from.cursor) },
      caughtUp: waiting.length <= this.perPage,
    };
  }

  async lookup(target: TrackerTarget): Promise<TrackerLookup> {
    this.takeFault("read");
    const stored = this.stored.get(trackerItemKey(target.ref));
    if (!stored) return { state: "not-visible" };
    return stored.fate ?? { state: "present", item: structuredClone(stored.item) };
  }

  async findByCorrelation(correlation: string): Promise<{ items: TrackerItem[]; conclusive: boolean }> {
    this.takeFault("read");
    if (this.indexLags) return { items: [], conclusive: false };
    const found = [...this.stored.values()].filter((s) => s.correlation === correlation);
    return { items: found.map((s) => structuredClone(s.item)), conclusive: true };
  }

  async create(draft: TrackerDraft, correlation: string): Promise<TrackerItem> {
    if (draft.title === undefined) throw new TrackerError("invalid", "an item needs a title");
    const lost = this.takeFault("write");
    const stored = this.insert({ ...draft, title: draft.title });
    stored.correlation = correlation;
    this.writes++;
    if (lost) throw lost;
    return structuredClone(stored.item);
  }

  async update(target: TrackerTarget, draft: TrackerDraft, expectedRevision: string): Promise<TrackerItem> {
    const lost = this.takeFault("write");
    const stored = this.stored.get(trackerItemKey(target.ref));
    if (!stored || stored.fate) throw new TrackerError("refused", "no such item");
    if (stored.item.revision !== expectedRevision) throw new TrackerError("conflict", "the item changed");
    this.apply(stored, draft);
    this.writes++;
    if (lost) throw lost;
    return structuredClone(stored.item);
  }

  /** Throws a queued fault, or returns the one to throw once the write has been made. */
  private takeFault(call: "read" | "write"): TrackerError | undefined {
    const index = this.faults.findIndex((fault) => fault.call === call);
    if (index < 0) return undefined;
    const [fault] = this.faults.splice(index, 1);
    const error = new TrackerError(
      fault!.kind,
      "a scripted fault",
      fault!.retryAt === undefined ? {} : { retryAt: fault!.retryAt },
    );
    if (fault!.afterEffect) return error;
    throw error;
  }

  private need(ref: TrackerItemRef): Stored {
    const stored = this.stored.get(trackerItemKey(ref));
    if (!stored) throw new Error(`no item ${trackerItemKey(ref)}`);
    return stored;
  }

  private insert(draft: TrackerDraft & { title: string }): Stored {
    const number = ++this.lastNumber;
    const at = new Date(this.clock).toISOString();
    const stored: Stored = {
      change: 0,
      item: {
        ref: { source: this.source, nativeId: String(number) },
        displayId: `FAKE-${number}`,
        url: `https://tracker.test/${encodeURIComponent(this.source.namespace)}/${number}`,
        title: draft.title,
        body: "",
        state: { status: "open" },
        labels: [],
        dependencies: [],
        hasChildren: false,
        assignees: [],
        releaseGroups: [],
        unread: [...this.unsupported],
        notes: this.unsupported.map((field) => ({
          code: "field-unsupported" as const,
          field,
          message: `This tracker does not offer ${field}.`,
        })),
        createdAt: at,
        updatedAt: at,
        revision: "0",
      },
    };
    this.apply(stored, draft);
    this.stored.set(trackerItemKey(stored.item.ref), stored);
    return stored;
  }

  private apply(stored: Stored, draft: TrackerDraft): void {
    const { item } = stored;
    if (draft.title !== undefined) item.title = draft.title;
    if (draft.body !== undefined) item.body = draft.body;
    if (draft.state) item.state = structuredClone(draft.state);
    if (draft.labels) item.labels = [...draft.labels];
    if (draft.dependencies) item.dependencies = draft.dependencies.map((ref) => ({ kind: "item", ref }));
    if (draft.parent) {
      item.parent = { kind: "item", ref: draft.parent };
      const parent = this.stored.get(trackerItemKey(draft.parent));
      if (parent) parent.item.hasChildren = true;
    }
    if (draft.assignee) item.assignees = draft.assignee.map((id) => ({ id, name: id }));
    if (draft.priority) item.priority = draft.priority;
    if (draft["release-group"]) item.releaseGroups = [...draft["release-group"]];
    item.updatedAt = new Date(this.clock).toISOString();
    stored.change = ++this.lastChange;
    item.revision = String(stored.change);
  }
}
