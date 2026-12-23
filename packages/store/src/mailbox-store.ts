/**
 * The mailbox journal (#375, experimental flag `peer-collaboration`, ADR 0013): the ninth store seam,
 * one append-only log per collaboration scope holding its participants and messages together, so
 * that one lock gives one order for registration, admission, quota counts and fencing.
 *
 * It is a thin wrapper over the shared `DurableInbox` base (durable-inbox.ts, #450), never a second
 * inbox: every journal event is one inbox item whose body is the event and whose key is
 * `seq:<n>`, so the inbox's gap-free item order is the journal's `seq`. The inbox gives the
 * durability (file and directories synced before a write is acknowledged), the per-log lock, the
 * `expectedSeq` check and the `guard` hook; this module adds the reducer. An event another writer
 * left without its newline is not committed: an append meets it as `tail-unsettled`, settles it
 * through the inbox's `settleTail` under its own guard, and decides again.
 *
 * Every append is decided against the journal as it stands: the caller's `decide` sees the folded
 * state at the exact `seq` the write will take, the event is checked by `applyPeerEvent` (with the
 * admission rules, `limits`), and the inbox writes it only if the log has not moved since
 * (`expectedSeq`). When another writer took that `seq` first, the append folds again and decides
 * again. An event that does not apply is refused with its peer code and nothing is written, so a
 * stored journal always replays.
 *
 * Files on every durable backend: `<store>/peers/<scope id, lower case>.jsonl`, also beside a
 * SQLite database (the memory journal's precedent): no table, no migration, no store format epoch.
 * The memory backend keeps it in memory and does not offer `mailbox.durable`, so a production
 * daemon refuses collaboration on it (`requireDurableMailbox`). Nothing touches this journal while
 * the flag is off.
 */
import { join } from "node:path";
import {
  applyPeerEvent,
  EMPTY_PEER_SCOPE_STATE,
  OrreryError,
  PeerEventSchema,
  PeerScopeIdSchema,
  replayPeerEvents,
  systemClock,
  type Clock,
  type Logger,
  type PeerEvent,
  type PeerEventDraft,
  type PeerLimits,
  type PeerScopeState,
} from "@orrery/core";
import { InMemoryDurableInbox, JsonlDurableInbox, type DurableInbox, type InboxItem } from "./durable-inbox.js";
import type { StoreCapabilityMatrix } from "./store-contracts.js";

/** The directory under a store root that holds mailbox journals. */
export const MAILBOX_JOURNAL_DIR = "peers";

/** How many times an append decides again after another writer took its `seq` first. */
const APPEND_ATTEMPTS = 8;

export interface MailboxAppendOptions {
  /** Apply the reducer's admission rules with these limits (the writer's, at this moment). */
  readonly limits?: PeerLimits;
  /**
   * The place to check that this process still holds the run's lease. Called before the journal
   * is touched at all, and again under the journal's lock before any byte changes: with the event
   * built and nothing written (the last point a write can be refused), and before another writer's
   * unterminated last line is committed (`settleTail`). A refusal at any of these changes no byte
   * and nothing a reader sees.
   */
  readonly guard?: () => void;
}

/** What `decide` returns: the event to write, or `undefined` when there is nothing to write. */
export type MailboxDecision = PeerEventDraft | undefined;

export interface MailboxAppendResult {
  /** The event written, or `undefined` when `decide` wrote nothing. Deeply frozen. */
  readonly event?: PeerEvent;
  /** The journal's state after the write (or as it stood, when nothing was written). Deeply frozen. */
  readonly state: PeerScopeState;
}

export interface MailboxJournal {
  /** Whether an acknowledged append survives the process (`mailbox.durable`). */
  readonly durable: boolean;
  /**
   * Fold the journal, call `decide` with its state at the `seq` the write will take, check the
   * event it returns with the reducer and append it durably. `decide` may run more than once when
   * another writer appends first; it must not have side effects. A refused event throws its peer
   * code and writes nothing. `scopeId` must be a scope id (`PEER_INVALID` otherwise), and a
   * journal's `scope.opened` must name the scope it is stored under.
   */
  append(
    scopeId: string,
    decide: (state: PeerScopeState) => MailboxDecision,
    options?: MailboxAppendOptions,
  ): Promise<MailboxAppendResult>;
  /**
   * Every event of the scope, in `seq` order; `[]` for a scope never written. Served only from a
   * journal that replays: one that does not fails the read, as `state` does.
   */
  read(scopeId: string): Promise<PeerEvent[]>;
  /**
   * The scope's journal folded (structural rules only). The empty state for a scope never written.
   * Deeply frozen: a caller cannot change what a later decision sees.
   */
  state(scopeId: string): Promise<PeerScopeState>;
  /** The scope ids with a journal in this store. */
  list(): Promise<string[]>;
}

/** The inbox id of a scope: scope ids are Crockford base32, so lower case names the same scope. */
export function mailboxInboxId(scopeId: string): string {
  return scopeId.toLowerCase();
}

const PEER_SCOPE_INBOX = /^psc_[0-9a-hjkmnp-tv-z]{26}$/;

/** How many scopes' folded states one handle keeps; the least recently used go first. */
const CACHED_SCOPES = 256;

interface Cached {
  readonly count: number;
  /** The inbox digest of item `count - 1`: the cache is used only while the log still begins with it. */
  readonly lastDigest: string | undefined;
  readonly state: PeerScopeState;
  readonly events: readonly PeerEvent[];
}

/** The scope id as given, if it is one; `PEER_INVALID` otherwise. Scope ids have one spelling. */
function checkedScopeId(scopeId: string): string {
  if (!PeerScopeIdSchema.safeParse(scopeId).success)
    throw new OrreryError("PEER_INVALID", `mailbox: "${scopeId}" is not a peer scope id`, { scopeId });
  return scopeId;
}

/** Objects `deepFreeze` has frozen with everything under them. */
const deeplyFrozen = new WeakSet<object>();

/**
 * Freeze `value` and everything reachable from it. The reducer is copy-on-write, so a state shares
 * most of its objects with the one before it; those are already in `deeplyFrozen` and are skipped,
 * and only what the last fold made is walked.
 */
function deepFreeze<T>(value: T): T {
  if (typeof value !== "object" || value === null || deeplyFrozen.has(value)) return value;
  deeplyFrozen.add(value);
  for (const key of Reflect.ownKeys(value)) deepFreeze((value as Record<PropertyKey, unknown>)[key]);
  return Object.freeze(value);
}

/** The reducer over a `DurableInbox`; the backends differ only in the inbox they wrap. */
export class InboxMailboxJournal implements MailboxJournal {
  /** The folded state of each scope as of its last `count` items, so a read folds only what is new. */
  private readonly cache = new Map<string, Cached>();
  /** Appends to one scope from this handle run one at a time; other processes are met by `expectedSeq`. */
  private readonly queues = new Map<string, Promise<unknown>>();

  constructor(
    private readonly inbox: DurableInbox<PeerEvent>,
    readonly durable: boolean,
  ) {}

  async append(
    scopeId: string,
    decide: (state: PeerScopeState) => MailboxDecision,
    options: MailboxAppendOptions = {},
  ): Promise<MailboxAppendResult> {
    checkedScopeId(scopeId);
    const previous = this.queues.get(scopeId) ?? Promise.resolve();
    const run = previous.then(
      () => this.appendNow(scopeId, decide, options),
      () => this.appendNow(scopeId, decide, options),
    );
    const settled = run.then(
      () => undefined,
      () => undefined,
    );
    this.queues.set(scopeId, settled);
    void settled.then(() => {
      if (this.queues.get(scopeId) === settled) this.queues.delete(scopeId);
    });
    return run;
  }

  private async appendNow(
    scopeId: string,
    decide: (state: PeerScopeState) => MailboxDecision,
    options: MailboxAppendOptions,
  ): Promise<MailboxAppendResult> {
    const inboxId = mailboxInboxId(scopeId);
    for (let attempt = 0; attempt < APPEND_ATTEMPTS; attempt++) {
      const { state, inboxSeq, events } = await this.fold(scopeId);
      const draft = decide(state);
      if (!draft) return { state };
      const parsed = PeerEventSchema.safeParse({ ...draft, seq: state.nextSeq });
      if (!parsed.success)
        throw new OrreryError("PEER_INVALID", `mailbox ${scopeId}: the proposed event is malformed`, {
          scopeId,
          issues: parsed.error.issues.map((issue) => ({ path: issue.path.map(String), message: issue.message })),
        });
      const event = parsed.data;
      if (event.type === "scope.opened" && event.scope.scopeId !== scopeId)
        throw new OrreryError("PEER_INVALID", `mailbox ${scopeId}: the journal cannot open another scope`, {
          scopeId,
          opened: event.scope.scopeId,
        });
      const next = deepFreeze(applyPeerEvent(state, event, options.limits ? { limits: options.limits } : {}));
      // Refuse before touching the journal; the inbox calls the guard again under its lock before
      // any byte changes, on the append and on a settle alike.
      options.guard?.();
      try {
        const { item, fresh } = await this.inbox.append(
          inboxId,
          { key: `seq:${event.seq}`, body: event },
          { expectedSeq: inboxSeq, ...(options.guard ? { guard: options.guard } : {}) },
        );
        if (!fresh || item.streamSeq !== event.seq) continue; // another writer's event: decide again
        this.remember(scopeId, {
          count: event.seq + 1,
          lastDigest: item.digest,
          state: next,
          events: [...events, event],
        });
        return { event, state: next };
      } catch (error) {
        if (moved(error)) continue;
        // Another writer left a whole event without its newline. Only `settleTail` commits it, and
        // only once this writer's guard passes under the lock; a refusal changes no byte. Then the
        // event is folded and decided again like any other writer's.
        if (tailUnsettled(error)) {
          await this.inbox.settleTail(inboxId, options.guard ? { guard: options.guard } : {});
          continue;
        }
        // Not a configured limit: the record bound counts the event as JSON, so escaping can make a
        // body within `maxBodyBytes` too large for one record. Said as itself, never as a limit.
        if (error instanceof OrreryError && error.code === "INBOX_INVALID" && reasonOf(error) === "too-large")
          throw new OrreryError("PEER_LIMIT", `mailbox ${scopeId}: the event is larger than one journal record`, {
            reason: "record-too-large",
            scopeId,
          });
        throw error;
      }
    }
    throw new OrreryError("RETRY_CONFLICT", `mailbox ${scopeId} kept moving under this write; try again`, {
      reason: "contended",
      scopeId,
    });
  }

  async read(scopeId: string): Promise<PeerEvent[]> {
    return [...(await this.fold(checkedScopeId(scopeId))).events];
  }

  async state(scopeId: string): Promise<PeerScopeState> {
    return (await this.fold(checkedScopeId(scopeId))).state;
  }

  async list(): Promise<string[]> {
    return (await this.inbox.list())
      .filter((id) => PEER_SCOPE_INBOX.test(id))
      .map((id) => `psc_${id.slice(4).toUpperCase()}`);
  }

  private remember(scopeId: string, cached: Cached): void {
    this.cache.delete(scopeId);
    this.cache.set(scopeId, cached);
    if (this.cache.size > CACHED_SCOPES) this.cache.delete(this.cache.keys().next().value!);
  }

  /**
   * The folded state, its events and the inbox's next `seq`, from one read, folding only what the
   * cache lacks. Fails closed (`PEER_INVALID`) on a record that is not a journal item in place, and
   * on a journal opened for another scope.
   */
  private async fold(
    scopeId: string,
  ): Promise<{ state: PeerScopeState; inboxSeq: number; events: readonly PeerEvent[] }> {
    const inboxId = mailboxInboxId(scopeId);
    const records = await this.inbox.read(inboxId);
    const items: InboxItem<PeerEvent>[] = [];
    for (const [i, record] of records.entries()) {
      if (
        record.type !== "inbox.item" ||
        record.seq !== i ||
        record.streamSeq !== i ||
        record.body.seq !== i ||
        record.key !== `seq:${i}`
      )
        throw new OrreryError("PEER_INVALID", `mailbox ${scopeId}: record ${i} is not the journal's event ${i}`, {
          scopeId,
          seq: i,
        });
      items.push(record);
    }
    const first = items[0]?.body;
    if (first?.type === "scope.opened" && first.scope.scopeId !== scopeId)
      throw new OrreryError("PEER_INVALID", `mailbox ${scopeId}: the journal stored here opened another scope`, {
        scopeId,
        opened: first.scope.scopeId,
      });
    const cached = this.cache.get(scopeId);
    const usable =
      cached !== undefined &&
      cached.count <= items.length &&
      (cached.count === 0 || items[cached.count - 1]!.digest === cached.lastDigest);
    const base = usable ? cached : { count: 0, state: EMPTY_PEER_SCOPE_STATE, events: [] as readonly PeerEvent[] };
    const added = items.slice(base.count).map((item) => item.body);
    const state = deepFreeze(replayPeerEvents(added, base.state));
    const events = deepFreeze([...base.events, ...added]);
    this.remember(scopeId, { count: items.length, lastDigest: items.at(-1)?.digest, state, events });
    return { state, inboxSeq: records.length, events };
  }
}

const reasonOf = (error: OrreryError): unknown => (error.details as { reason?: unknown } | undefined)?.reason;

function tailUnsettled(error: unknown): boolean {
  return error instanceof OrreryError && error.code === "REVISION_STALE" && reasonOf(error) === "tail-unsettled";
}

function moved(error: unknown): boolean {
  if (!(error instanceof OrreryError)) return false;
  const reason = reasonOf(error);
  return (
    (error.code === "REVISION_STALE" && reason === "moved") ||
    (error.code === "RETRY_CONFLICT" && (reason === "key-conflict" || reason === "contended"))
  );
}

/** `<store>/peers/<scopeId>.jsonl`, durable: the file and SQLite backends. */
export class JsonlMailboxJournal extends InboxMailboxJournal {
  constructor(storeDir: string, clock: Clock = systemClock, logger?: Logger) {
    super(
      new JsonlDurableInbox<PeerEvent>(join(storeDir, MAILBOX_JOURNAL_DIR), PeerEventSchema, {
        clock,
        ...(logger ? { logger } : {}),
      }),
      true,
    );
  }
}

/** In memory only, not durable: for tests and the memory backend. */
export class InMemoryMailboxJournal extends InboxMailboxJournal {
  constructor(clock: Clock = systemClock) {
    super(new InMemoryDurableInbox<PeerEvent>(PeerEventSchema, clock), false);
  }
}

/**
 * Refuse peer collaboration on a store that cannot keep a mailbox durably (`PEER_UNAVAILABLE`):
 * no journal, or a backend without `mailbox.durable`. `allowMemory` lets a test use the memory
 * backend; a production daemon never passes it.
 */
export function requireDurableMailbox(
  stores: { peers?: MailboxJournal; capabilities?: StoreCapabilityMatrix },
  options: { allowMemory?: boolean } = {},
): MailboxJournal {
  const journal = stores.peers;
  const durable = stores.capabilities?.capabilities["mailbox.durable"] === true && journal?.durable === true;
  if (journal && (durable || options.allowMemory === true)) return journal;
  throw new OrreryError("PEER_UNAVAILABLE", "this store cannot keep a peer mailbox durably (mailbox.durable)", {
    capability: "mailbox.durable",
    ...(stores.capabilities ? { backend: stores.capabilities.backend } : {}),
  });
}
