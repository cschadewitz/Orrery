/**
 * The mailbox journal (#375, incubating flag `peer-collaboration`, ADR 0013): the ninth store seam,
 * one append-only log per collaboration scope holding its participants and messages together, so
 * that one lock gives one order for registration, admission, quota counts and fencing.
 *
 * It is a thin wrapper over the shared `DurableInbox` base (durable-inbox.ts, #450), never a second
 * inbox: every journal event is one inbox item whose body is the event and whose key is
 * `seq:<n>`, so the inbox's gap-free item order is the journal's `seq`. The inbox gives the
 * durability (file and directories synced before a write is acknowledged), the per-log lock, the
 * `expectedSeq` check and the `guard` hook; this module adds the reducer.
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
   * Called under the journal's lock with the event built and nothing written: the last point a
   * write can be refused. The place to check that this process still holds the run's lease.
   */
  readonly guard?: () => void;
}

/** What `decide` returns: the event to write, or `undefined` when there is nothing to write. */
export type MailboxDecision = PeerEventDraft | undefined;

export interface MailboxAppendResult {
  /** The event written, or `undefined` when `decide` wrote nothing. */
  readonly event?: PeerEvent;
  /** The journal's state after the write (or as it stood, when nothing was written). */
  readonly state: PeerScopeState;
}

export interface MailboxJournal {
  /** Whether an acknowledged append survives the process (`mailbox.durable`). */
  readonly durable: boolean;
  /**
   * Fold the journal, call `decide` with its state at the `seq` the write will take, check the
   * event it returns with the reducer and append it durably. `decide` may run more than once when
   * another writer appends first; it must not have side effects. A refused event throws its peer
   * code and writes nothing.
   */
  append(
    scopeId: string,
    decide: (state: PeerScopeState) => MailboxDecision,
    options?: MailboxAppendOptions,
  ): Promise<MailboxAppendResult>;
  /** Every event of the scope, in `seq` order; `[]` for a scope never written. */
  read(scopeId: string): Promise<PeerEvent[]>;
  /** The scope's journal folded (structural rules only). The empty state for a scope never written. */
  state(scopeId: string): Promise<PeerScopeState>;
  /** The scope ids with a journal in this store. */
  list(): Promise<string[]>;
}

/** The inbox id of a scope: scope ids are Crockford base32, so lower case names the same scope. */
export function mailboxInboxId(scopeId: string): string {
  return scopeId.toLowerCase();
}

const PEER_SCOPE_INBOX = /^psc_[0-9a-hjkmnp-tv-z]{26}$/;

interface Cached {
  readonly count: number;
  readonly state: PeerScopeState;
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
      const [state, inboxSeq] = await this.fold(scopeId);
      const draft = decide(state);
      if (!draft) return { state };
      const event = PeerEventSchema.parse({ ...draft, seq: state.nextSeq });
      const next = applyPeerEvent(state, event, options.limits ? { limits: options.limits } : {});
      try {
        const { item, fresh } = await this.inbox.append(
          inboxId,
          { key: `seq:${event.seq}`, body: event },
          { expectedSeq: inboxSeq, ...(options.guard ? { guard: options.guard } : {}) },
        );
        if (!fresh || item.streamSeq !== event.seq) continue; // another writer's event: decide again
        this.cache.set(scopeId, { count: event.seq + 1, state: next });
        return { event, state: next };
      } catch (error) {
        if (moved(error)) continue;
        if (error instanceof OrreryError && error.code === "INBOX_INVALID" && reasonOf(error) === "too-large")
          throw new OrreryError("PEER_LIMIT", `mailbox ${scopeId}: the event is larger than one journal record`, {
            limit: "maxBodyBytes",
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
    return (await this.items(scopeId)).map((item) => item.body);
  }

  async state(scopeId: string): Promise<PeerScopeState> {
    return (await this.fold(scopeId))[0];
  }

  async list(): Promise<string[]> {
    return (await this.inbox.list())
      .filter((id) => PEER_SCOPE_INBOX.test(id))
      .map((id) => `psc_${id.slice(4).toUpperCase()}`);
  }

  private async items(scopeId: string): Promise<InboxItem<PeerEvent>[]> {
    return this.inbox.items(mailboxInboxId(scopeId));
  }

  /** The folded state and the inbox's next `seq`, from one read, folding only what the cache lacks. */
  private async fold(scopeId: string): Promise<[PeerScopeState, number]> {
    const inboxId = mailboxInboxId(scopeId);
    const records = await this.inbox.read(inboxId);
    const items = records.filter((record): record is InboxItem<PeerEvent> => record.type === "inbox.item");
    for (const [i, item] of items.entries())
      if (item.streamSeq !== i || item.body.seq !== i || item.key !== `seq:${i}`)
        throw new OrreryError("PEER_INVALID", `mailbox ${scopeId}: item ${item.seq} is out of sequence`, {
          scopeId,
          seq: item.seq,
        });
    const cached = this.cache.get(scopeId);
    const base = cached && cached.count <= items.length ? cached : { count: 0, state: EMPTY_PEER_SCOPE_STATE };
    const state = replayPeerEvents(
      items.slice(base.count).map((item) => item.body),
      base.state,
    );
    this.cache.set(scopeId, { count: items.length, state });
    return [state, records.length];
  }
}

const reasonOf = (error: OrreryError): unknown => (error.details as { reason?: unknown } | undefined)?.reason;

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
