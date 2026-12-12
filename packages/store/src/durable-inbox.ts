/**
 * Pinned copy (peer collaboration A2, #1921): byte-for-byte packages/store/src/durable-inbox.ts of
 * #1874 at 50f879b65 ("commit an inbox's unterminated tail only through settleTail"), with one
 * local delta from #1874's last review: `authorize` refuses a `settleTail` on a fenced inbox that
 * presents neither the current fence nor a guard (`fence-required`); unfenced recovery is
 * unchanged. Replace this file with #1874's final version, which carries that fix, at main sync.
 *
 * A durable inbox (#450; intended as the shared base for #375's peer mailboxes): an append-only
 * log of items that are unique by a caller-supplied key, read by named consumers that each keep
 * their own durable cursor, and optionally written only by the holder of a fence token.
 * Incubating: a base for seams, not a certified guard of anything by itself.
 *
 * It is a base, not a store seam of its own: a seam (the intake journal, a peer mailbox) wraps it
 * with its own body schema, ids and contract section. Nothing in Orrery uses it yet.
 *
 * One log per inbox id holds every record: items (`inbox.item`), cursor moves (`inbox.cursor`)
 * and fence acquisitions (`inbox.fence`), so one lock and one gap-free `seq` order them all.
 * **Committed** means newline-terminated, for readers and writers alike. A write takes the lock,
 * folds the committed records and then, before any byte changes:
 *
 * 1. **Authorizes** it: the fence check (`REVISION_STALE`), then the caller's `guard`, awaited.
 * 2. **Decides** it against the committed log (`decide`): the record it replays, the record to
 *    append, or a refusal (`RETRY_CONFLICT`, `REVISION_STALE`, `INBOX_INVALID`).
 * 3. **Appends** a new record only when the log ends at a committed record. A complete record
 *    that another writer left without its newline (it wrote the bytes and lost its
 *    acknowledgement) is not committed and no write publishes it: a write that would append is
 *    `REVISION_STALE` (`tail-unsettled`). A torn (incomplete) tail is not a record; the next
 *    append cuts it off.
 *
 * A refused write changes no byte and nothing a reader sees, on every path. Only `settleTail`
 * makes an unterminated record committed: an operation of its own, authorized like a write (the
 * fence and the guard), whose outcome names the record it published. A writer refused with
 * `tail-unsettled` settles and retries; a positional key (`seq:<n>`) then moves on to the next
 * position, so no writer is wedged behind another's tail.
 *
 * - **Append-unique.** The same key with the same content digest and the same stream returns the
 *   item already stored (`fresh: false`), re-synced to disk, never a second copy. The same key
 *   with another digest or another stream is `RETRY_CONFLICT` and replaces nothing.
 * - **Ordering.** `seq` is per inbox, gap-free and monotonic. An item may name a `stream` (a
 *   recipient, say); `streamSeq` numbers the items of one stream gap-free from 0.
 * - **Cursors.** A consumer's cursor is the `seq` of the last record it has handled. It only moves
 *   forward, never past the end, and survives the process. Consumers never take items from each
 *   other: each reads the whole inbox through its own cursor.
 * - **Fencing.** `acquireFence` writes a fence with the next token. From then on every write must
 *   present the current fence, so a writer that lost the lease deciding who writes is refused
 *   (`REVISION_STALE`) even when it resumes late. The token does not decide who may acquire it;
 *   the caller does, and may check its own lease in `guard` (awaited under the inbox's lock). A
 *   guard is a check, not a fence: a lease lost just after it passes is what the token is for.
 *
 * Files on every durable backend, as the memory journal: `<dir>/<inboxId>.jsonl`, written under
 * `JsonlLogDir.withLockedLog`, and synced (the file, and its directories except on Windows)
 * before a write is acknowledged. On a SQLite store the inbox is the same files beside the
 * database: no table, no migration, no store format epoch. Reads take no lock and never write:
 * they see committed (newline-terminated) records only, and a log that does not replay fails them
 * (`INBOX_INVALID`). Bodies are stored as the caller gave them and parsed by the schema once per
 * read, on every backend. A log is bounded (`INBOX_MAX_LOG_BYTES`): each write reads all of it.
 */
import { open, readdir, readFile, type FileHandle } from "node:fs/promises";
import { isUtf8 } from "node:buffer";
import { z, type ZodType } from "zod";
import { OrreryError, splitJsonlLines, systemClock, type Clock, type Logger } from "@orrery/core";
import { JsonlLogDir, type LockedJsonlLog } from "./jsonl-log.js";
import { documentVersion } from "./store-contracts.js";

/** The largest record a write may append, as one JSON line. Large bodies belong in protected storage. */
export const INBOX_MAX_RECORD_BYTES = 64 * 1024;
/**
 * The largest an inbox's log may grow. Every write reads and folds the whole log under its lock,
 * and nothing is removed, so a seam must start a new inbox (per run, per day) well before this.
 * A write that would pass it is `INBOX_INVALID` (`too-large-log`).
 */
export const INBOX_MAX_LOG_BYTES = 16 * 1024 * 1024;

/** One portable file name per inbox, the same spelling rule as memory journal ids. */
const INBOX_ID = /^[a-z0-9][a-z0-9_-]{0,127}$/;
const WINDOWS_DEVICE = /^(?:con|prn|aux|nul|com[0-9]|lpt[0-9])$/;
/** Consumer and stream names: identifiers inside a record, never paths. */
const NameSchema = z.string().regex(/^[A-Za-z0-9][A-Za-z0-9_.:-]{0,127}$/);
const Seq = z.number().int().nonnegative();

const ItemRecordSchema = z.object({
  type: z.literal("inbox.item"),
  /** The record envelope's version, so a later change has something to key a migration on. */
  v: z.literal(1),
  seq: Seq,
  at: z.string(),
  key: z.string().min(1).max(512),
  digest: z.string().min(1).max(256),
  stream: NameSchema.optional(),
  streamSeq: Seq,
  body: z.unknown(),
});
const CursorRecordSchema = z.object({
  type: z.literal("inbox.cursor"),
  v: z.literal(1),
  seq: Seq,
  at: z.string(),
  consumer: NameSchema,
  after: Seq,
});
const FenceRecordSchema = z.object({
  type: z.literal("inbox.fence"),
  v: z.literal(1),
  seq: Seq,
  at: z.string(),
  holder: z.string().min(1).max(256),
  token: z.number().int().positive(),
});
const RecordSchema = z.discriminatedUnion("type", [ItemRecordSchema, CursorRecordSchema, FenceRecordSchema]);

export type InboxItem<T> = Omit<z.infer<typeof ItemRecordSchema>, "body"> & { body: T };
export type InboxCursorRecord = z.infer<typeof CursorRecordSchema>;
export type InboxFenceRecord = z.infer<typeof FenceRecordSchema>;
export type InboxRecord<T> = InboxItem<T> | InboxCursorRecord | InboxFenceRecord;

/** What `settleTail` may present: the fence and guard of a write (see `settleTail`). */
export type InboxSettleOptions = Pick<InboxWriteOptions, "fence" | "guard">;

/**
 * What `settleTail` did: the record it made committed, or `undefined` when the log ended at a
 * committed record (or a torn one) and it changed nothing.
 */
export interface InboxSettlement<T> {
  settled: InboxRecord<T> | undefined;
}

/** A fence as `acquireFence` hands it out: both fields must match the inbox's current fence. */
export interface InboxFence {
  holder: string;
  token: number;
}

export interface InboxState {
  /** The `seq` the next record takes: how many records the inbox holds. */
  nextSeq: number;
  /**
   * Each consumer's cursor: the `seq` of the last record it has handled. A dictionary with no
   * prototype, so a consumer name such as `constructor` reads as absent until it has a cursor.
   */
  cursors: Readonly<Record<string, number>>;
  /** The current fence; absent while none was ever acquired. */
  fence?: InboxFence;
}

export interface InboxAppend<T> {
  /** The idempotency key: unique within the inbox, chosen by the caller. */
  key: string;
  /** Stored as given (plain JSON) and parsed by the inbox's schema on every read. */
  body: T;
  /**
   * What "the same content" means for this key. Defaults to `inboxDigest(body)` of the body as
   * given; a caller whose body carries fields a retry changes (a time, a fresh id) passes a
   * digest of the rest.
   */
  digest?: string;
  /** Orders this item within a stream as well (`streamSeq`). Part of the item's identity. */
  stream?: string;
}

export interface InboxWriteOptions {
  /** The fence this writer holds. Required once the inbox has one, refused while it has none. */
  fence?: InboxFence;
  /**
   * Write only while the inbox's next `seq` is this one: the `seq` a caller's own check saw, so
   * the check and the write cannot be split by another writer (`REVISION_STALE`, reason `moved`).
   * Not applied to a replay, which appends nothing.
   */
  expectedSeq?: number;
  /**
   * Awaited under the inbox's lock on every write, a replay included, after the fence check and
   * before any byte of the log changes or a replay is acknowledged. Throw (or reject) to refuse;
   * the log is left exactly as it was. Where a caller re-checks its own lease (for a `LeaseStore`
   * lease, a `get` compared with the lease it holds); a check, not a fence (see the module comment).
   */
  guard?: () => void | Promise<void>;
}

export interface InboxItemQuery {
  /** Only items whose `seq` is greater (an exclusive cursor). */
  after?: number;
  stream?: string;
  /** At most this many, oldest first. */
  limit?: number;
}

export interface DurableInbox<T> {
  /** Append `input` once per key, durably; see the module comment for replays and conflicts. */
  append(
    inboxId: string,
    input: InboxAppend<T>,
    options?: InboxWriteOptions,
  ): Promise<{ item: InboxItem<T>; fresh: boolean }>;
  /**
   * Move `consumer`'s cursor forward to `after`. Moving it to where it is returns `fresh: false`
   * and writes nothing; behind where it is is `REVISION_STALE` (`cursor-behind`); at or past the
   * end is `INBOX_INVALID` (`cursor-past-end`).
   */
  advance(
    inboxId: string,
    consumer: string,
    after: number,
    options?: InboxWriteOptions,
  ): Promise<{ after: number; fresh: boolean }>;
  /**
   * Write a fence for `holder` with the next token; every earlier fence is stale from then on.
   * Not idempotent: a retry after a lost acknowledgement writes another fence with a new token.
   */
  acquireFence(
    inboxId: string,
    holder: string,
    options?: Pick<InboxWriteOptions, "guard" | "expectedSeq">,
  ): Promise<InboxFence>;
  /**
   * Make committed a complete record another writer left without its newline, the one way such a
   * record becomes visible (see the module comment). Authorized under the lock before any byte
   * changes: a presented `fence` must be the current committed one, the `guard` is awaited. With
   * no fence presented on a fenced inbox a guard is required and, once it succeeds, authorizes it
   * alone, as it does `acquireFence`, so a caller taking the inbox over is not wedged: the record
   * was authorized against this same committed log by the writer that wrote it, and settling adds
   * nothing of the settler's. Neither a fence nor a guard there is `REVISION_STALE`
   * (`fence-required`); an unfenced inbox needs neither. A record that could not follow the log is `INBOX_INVALID`; a refused settle
   * changes nothing. A torn tail is left for the next append to cut off.
   */
  settleTail(inboxId: string, options?: InboxSettleOptions): Promise<InboxSettlement<T>>;
  get(inboxId: string, key: string): Promise<InboxItem<T> | undefined>;
  items(inboxId: string, query?: InboxItemQuery): Promise<InboxItem<T>[]>;
  /** The items after `consumer`'s cursor (every item when it has none), from one read. */
  pending(inboxId: string, consumer: string, query?: Omit<InboxItemQuery, "after">): Promise<InboxItem<T>[]>;
  state(inboxId: string): Promise<InboxState>;
  /** Every record, oldest first; `[]` for an inbox never written. */
  read(inboxId: string): Promise<InboxRecord<T>[]>;
  /** The ids of the inboxes holding at least one committed record. */
  list(): Promise<string[]>;
}

/** The default content digest: SHA-256 of the body's canonical JSON (sorted keys). */
export function inboxDigest(body: unknown): string {
  return `sha256:${documentVersion(body)}`;
}

// ---------------------------------------------------------------- the fold

/** An inbox's log folded for deciding a write. Holds the records a replay returns. */
interface Fold<T> {
  nextSeq: number;
  items: Map<string, InboxItem<T>>;
  streams: Map<string, number>;
  cursors: Map<string, InboxCursorRecord>;
  fence?: InboxFenceRecord;
}

const emptyFold = <T>(): Fold<T> => ({ nextSeq: 0, items: new Map(), streams: new Map(), cursors: new Map() });

function invalid(
  reason: string,
  message: string,
  details: Record<string, unknown> = {},
  options?: { cause?: unknown },
): OrreryError {
  return new OrreryError("INBOX_INVALID", message, { reason, ...details }, options);
}

/** Add `record` to `fold`, or throw `INBOX_INVALID` when a log holding it could not have been written. */
function applyRecord<T>(inboxId: string, fold: Fold<T>, record: InboxRecord<T>): void {
  const broken = (what: string) =>
    invalid("unreadable", `inbox ${inboxId}: record ${record.seq} ${what}`, { inboxId, seq: record.seq });
  if (record.seq !== fold.nextSeq) throw broken("is out of sequence");
  if (record.type === "inbox.item") {
    if (fold.items.has(record.key)) throw broken("repeats a key");
    const stream = record.stream ?? "";
    if (record.streamSeq !== (fold.streams.get(stream) ?? 0)) throw broken("is out of sequence in its stream");
    fold.items.set(record.key, record);
    fold.streams.set(stream, record.streamSeq + 1);
  } else if (record.type === "inbox.cursor") {
    const current = fold.cursors.get(record.consumer);
    if (record.after >= record.seq || (current && record.after <= current.after)) throw broken("moves a cursor back");
    fold.cursors.set(record.consumer, record);
  } else {
    if (record.token !== (fold.fence?.token ?? 0) + 1) throw broken("skips a fence token");
    fold.fence = record;
  }
  fold.nextSeq++;
}

function stateOf(fold: Fold<unknown>): InboxState {
  const cursors = Object.create(null) as Record<string, number>;
  for (const [consumer, record] of fold.cursors) cursors[consumer] = record.after;
  return {
    nextSeq: fold.nextSeq,
    cursors,
    ...(fold.fence ? { fence: { holder: fold.fence.holder, token: fold.fence.token } } : {}),
  };
}

/** A write, already validated and normalized. An item's body is kept as the caller gave it. */
type Op =
  | { kind: "append"; key: string; digest: string; stream?: string; body: unknown }
  | { kind: "advance"; consumer: string; after: number }
  | { kind: "fence"; holder: string };

/** A decided write: the stored record it replays, or the new record (as stored) to append. */
type Decision<T> = { existing: InboxRecord<T> } | { record: InboxRecord<unknown> };

/**
 * May this caller write at all: the fence check (not for `acquireFence`, which writes the next
 * fence), then its guard. Runs under the lock before any byte changes, on every path. A settle
 * that presents no fence passes on an unfenced inbox (recovery needs no fence there); on a fenced
 * one it needs a guard to stand in for the fence, as a takeover's lease check, and that guard must
 * succeed: with neither it is `REVISION_STALE` (`fence-required`).
 */
async function authorize(
  inboxId: string,
  fold: Fold<unknown>,
  op: Op | { kind: "settle" },
  options: InboxWriteOptions,
): Promise<void> {
  if (op.kind === "settle" && !options.fence) {
    if (fold.fence && !options.guard) checkFence(inboxId, fold, undefined);
  } else if (op.kind !== "fence") checkFence(inboxId, fold, options.fence);
  await options.guard?.();
}

function tailUnsettled(inboxId: string, seq: number): OrreryError {
  return new OrreryError("REVISION_STALE", `inbox ${inboxId} ends in a record not yet committed; settle it first`, {
    reason: "tail-unsettled",
    inboxId,
    seq,
  });
}

/** Decide `op` against the whole log: the record it replays, the record to write, or a refusal. */
function decide<T>(inboxId: string, fold: Fold<T>, op: Op, options: InboxWriteOptions, at: string): Decision<T> {
  if (op.kind === "append") {
    const stored = fold.items.get(op.key);
    if (stored) {
      if (stored.digest === op.digest && stored.stream === op.stream) return { existing: stored };
      throw new OrreryError("RETRY_CONFLICT", `inbox ${inboxId}: key already holds different content`, {
        reason: "key-conflict",
        inboxId,
        seq: stored.seq,
      });
    }
  }
  if (op.kind === "advance") {
    const current = fold.cursors.get(op.consumer);
    if (current?.after === op.after) return { existing: current };
    if (current && op.after < current.after)
      throw new OrreryError("REVISION_STALE", `inbox ${inboxId}: cursor ${op.consumer} is already further on`, {
        reason: "cursor-behind",
        inboxId,
        consumer: op.consumer,
        after: op.after,
        current: current.after,
      });
    if (op.after >= fold.nextSeq)
      throw invalid("cursor-past-end", `inbox ${inboxId}: cursor ${op.consumer} cannot pass the last record`, {
        inboxId,
        consumer: op.consumer,
        after: op.after,
        nextSeq: fold.nextSeq,
      });
  }
  if (options.expectedSeq !== undefined && options.expectedSeq !== fold.nextSeq)
    throw new OrreryError("REVISION_STALE", `inbox ${inboxId} moved since the caller's check`, {
      reason: "moved",
      inboxId,
      expectedSeq: options.expectedSeq,
      nextSeq: fold.nextSeq,
    });
  const seq = fold.nextSeq;
  let record: InboxRecord<unknown>;
  if (op.kind === "append")
    record = {
      type: "inbox.item",
      v: 1,
      seq,
      at,
      key: op.key,
      digest: op.digest,
      ...(op.stream === undefined ? {} : { stream: op.stream }),
      streamSeq: fold.streams.get(op.stream ?? "") ?? 0,
      body: op.body,
    };
  else if (op.kind === "advance")
    record = { type: "inbox.cursor", v: 1, seq, at, consumer: op.consumer, after: op.after };
  else record = { type: "inbox.fence", v: 1, seq, at, holder: op.holder, token: (fold.fence?.token ?? 0) + 1 };
  checkRecordSize(inboxId, record);
  return { record };
}

/** One record as its stored line. */
const lineOf = (record: InboxRecord<unknown>): string => JSON.stringify(record) + "\n";

function checkRecordSize(inboxId: string, record: InboxRecord<unknown>): void {
  const bytes = Buffer.byteLength(lineOf(record));
  if (bytes > INBOX_MAX_RECORD_BYTES)
    throw invalid("too-large", `inbox ${inboxId}: a record of ${bytes} bytes is over the bound`, {
      inboxId,
      bytes,
      max: INBOX_MAX_RECORD_BYTES,
    });
}

function checkLogSize(inboxId: string, bytes: number): void {
  if (bytes > INBOX_MAX_LOG_BYTES)
    throw invalid("too-large-log", `inbox ${inboxId}: the log would grow to ${bytes} bytes, over its bound`, {
      inboxId,
      bytes,
      max: INBOX_MAX_LOG_BYTES,
    });
}

function checkFence(inboxId: string, fold: Fold<unknown>, fence: InboxFence | undefined): void {
  const current = fold.fence;
  if (!current && !fence) return;
  if (current && fence && current.token === fence.token && current.holder === fence.holder) return;
  const reason = !current ? "fence-unknown" : !fence ? "fence-required" : "fence-stale";
  throw new OrreryError("REVISION_STALE", `inbox ${inboxId}: this write's fence is not the current one`, {
    reason,
    inboxId,
    ...(fence ? { token: fence.token } : {}),
    ...(current ? { current: current.token } : {}),
  });
}

/** A log's bytes split into committed lines and what follows the last newline. */
interface SplitLog {
  /** Where the committed lines end: just past the last newline. */
  end: number;
  lines: string[];
  /** After `end`: nothing, a torn (incomplete) append, or one complete record without its newline. */
  tail: { kind: "none" } | { kind: "torn" } | { kind: "complete"; raw: unknown };
}

function splitLog(inboxId: string, bytes: Buffer): SplitLog {
  const end = bytes.lastIndexOf(0x0a) + 1;
  if (!isUtf8(bytes.subarray(0, end)))
    throw invalid("unreadable", `inbox ${inboxId} holds a record that is not UTF-8`, { inboxId });
  const lines = splitJsonlLines(bytes.toString("utf8", 0, end));
  if (end === bytes.length) return { end, lines, tail: { kind: "none" } };
  const rest = bytes.subarray(end);
  // Records are JSON objects written whole, so no cut-short record parses: a tail that does is
  // a complete record, and one that does not is an append that never finished.
  if (!isUtf8(rest)) return { end, lines, tail: { kind: "torn" } };
  try {
    return { end, lines, tail: { kind: "complete", raw: JSON.parse(rest.toString("utf8")) as unknown } };
  } catch {
    return { end, lines, tail: { kind: "torn" } };
  }
}

// ---------------------------------------------------------------- the base

/** Validation, normalization and reads are shared; storing a decision atomically is the backend's. */
export abstract class BaseDurableInbox<T> implements DurableInbox<T> {
  constructor(
    protected readonly schema: ZodType<T>,
    protected readonly clock: Clock = systemClock,
  ) {}

  /** Authorize and decide `op` against the log under the backend's exclusion; store a new record, if any. */
  protected abstract commit(
    inboxId: string,
    op: Op,
    options: InboxWriteOptions,
  ): Promise<{ record: InboxRecord<T>; fresh: boolean }>;
  /** `settleTail` under the backend's exclusion. */
  protected abstract settle(inboxId: string, options: InboxSettleOptions): Promise<InboxSettlement<T>>;
  /** Every committed record, parsed; never writes. */
  protected abstract records(inboxId: string): Promise<InboxRecord<T>[]>;
  abstract list(): Promise<string[]>;

  /** Parse one stored record, its body by the inbox's schema. */
  protected parseRecord(inboxId: string, raw: unknown): InboxRecord<T> {
    const head = RecordSchema.safeParse(raw);
    const seq = (raw as { seq?: unknown } | null)?.seq;
    if (!head.success) throw invalid("unreadable", `inbox ${inboxId} holds a record that is not one`, { inboxId, seq });
    if (head.data.type !== "inbox.item") return head.data;
    const body = this.schema.safeParse(head.data.body);
    if (!body.success)
      throw invalid("unreadable", `inbox ${inboxId} holds a body its schema refuses`, { inboxId, seq });
    return { ...head.data, body: body.data };
  }

  /** Parse stored JSON lines, strictly: a line that is not a record fails the whole read. */
  protected parseLines(inboxId: string, lines: readonly string[]): InboxRecord<T>[] {
    return lines.map((line) => {
      let raw: unknown;
      try {
        raw = JSON.parse(line) as unknown;
      } catch {
        throw invalid("unreadable", `inbox ${inboxId} holds a line that is not JSON`, { inboxId });
      }
      return this.parseRecord(inboxId, raw);
    });
  }

  protected fold(inboxId: string, records: readonly InboxRecord<T>[]): Fold<T> {
    const fold = emptyFold<T>();
    for (const record of records) applyRecord(inboxId, fold, record);
    return fold;
  }

  /** Authorize `op`, then decide it, against `fold`: the committed log under the backend's exclusion. */
  protected async authorizeAndDecide(inboxId: string, fold: Fold<T>, op: Op, options: InboxWriteOptions) {
    await authorize(inboxId, fold, op, options);
    return decide(inboxId, fold, op, options, this.clock.isoNow());
  }

  /** Authorize a settle against `fold`, the committed log under the backend's exclusion. */
  protected authorizeSettle(inboxId: string, fold: Fold<T>, options: InboxSettleOptions): Promise<void> {
    return authorize(inboxId, fold, { kind: "settle" }, options);
  }

  async append(inboxId: string, input: InboxAppend<T>, options: InboxWriteOptions = {}) {
    checkInboxId(inboxId);
    const key = ItemRecordSchema.shape.key.safeParse(input.key);
    if (!key.success) throw invalid("key", `inbox ${inboxId}: a key is 1 to 512 characters`, { inboxId });
    if (input.stream !== undefined && !NameSchema.safeParse(input.stream).success)
      throw invalid("stream", `inbox ${inboxId}: "${input.stream}" is not a stream name`, { inboxId });
    if (input.digest !== undefined && !ItemRecordSchema.shape.digest.safeParse(input.digest).success)
      throw invalid("digest", `inbox ${inboxId}: a digest is 1 to 256 characters`, { inboxId });
    // Stored as the JSON the caller gave, on every backend, and parsed by the schema on each read,
    // so a write returns exactly what a read of it returns, even for a schema that transforms.
    let json: string | undefined;
    try {
      json = JSON.stringify(input.body);
    } catch (error) {
      throw invalid("body", `inbox ${inboxId}: a body is plain JSON data`, { inboxId }, { cause: error });
    }
    const stored = json === undefined ? undefined : (JSON.parse(json) as unknown);
    if (json === undefined || !this.schema.safeParse(stored).success)
      throw invalid("body", `inbox ${inboxId}: the body does not match the inbox's schema`, { inboxId });
    const op: Op = {
      kind: "append",
      key: key.data,
      digest: input.digest ?? inboxDigest(stored),
      ...(input.stream === undefined ? {} : { stream: input.stream }),
      body: stored,
    };
    // Refused before any I/O, on a record at least as long as the one the write builds.
    const { kind: _kind, ...fields } = op;
    const most = Number.MAX_SAFE_INTEGER;
    checkRecordSize(inboxId, {
      type: "inbox.item",
      v: 1,
      seq: most,
      at: this.clock.isoNow(),
      ...fields,
      streamSeq: most,
    });
    const { record, fresh } = await this.commit(inboxId, op, options);
    return { item: record as InboxItem<T>, fresh };
  }

  async advance(inboxId: string, consumer: string, after: number, options: InboxWriteOptions = {}) {
    checkInboxId(inboxId);
    checkName(inboxId, "consumer", consumer);
    if (!Seq.safeParse(after).success)
      throw invalid("cursor", `inbox ${inboxId}: a cursor is a seq`, { inboxId, after });
    const { fresh } = await this.commit(inboxId, { kind: "advance", consumer, after }, options);
    return { after, fresh };
  }

  async acquireFence(inboxId: string, holder: string, options: Pick<InboxWriteOptions, "guard" | "expectedSeq"> = {}) {
    checkInboxId(inboxId);
    if (!FenceRecordSchema.shape.holder.safeParse(holder).success)
      throw invalid("holder", `inbox ${inboxId}: a fence holder is 1 to 256 characters`, { inboxId });
    const { guard, expectedSeq } = options;
    const { record } = await this.commit(
      inboxId,
      { kind: "fence", holder },
      { ...(guard ? { guard } : {}), ...(expectedSeq === undefined ? {} : { expectedSeq }) },
    );
    const fence = record as InboxFenceRecord;
    return { holder: fence.holder, token: fence.token };
  }

  async settleTail(inboxId: string, options: InboxSettleOptions = {}): Promise<InboxSettlement<T>> {
    checkInboxId(inboxId);
    const { fence, guard } = options;
    return this.settle(inboxId, { ...(fence ? { fence } : {}), ...(guard ? { guard } : {}) });
  }

  async read(inboxId: string): Promise<InboxRecord<T>[]> {
    const records = await this.records(checkInboxId(inboxId));
    this.fold(inboxId, records); // a log that does not replay fails every read
    return records;
  }

  async state(inboxId: string): Promise<InboxState> {
    return stateOf(this.fold(inboxId, await this.records(checkInboxId(inboxId))));
  }

  async get(inboxId: string, key: string): Promise<InboxItem<T> | undefined> {
    return this.fold(inboxId, await this.records(checkInboxId(inboxId))).items.get(key);
  }

  async items(inboxId: string, query: InboxItemQuery = {}): Promise<InboxItem<T>[]> {
    return selectItems(await this.read(inboxId), query);
  }

  async pending(inboxId: string, consumer: string, query: Omit<InboxItemQuery, "after"> = {}) {
    checkName(inboxId, "consumer", consumer);
    const records = await this.records(checkInboxId(inboxId));
    // The fold's map, never an object lookup a name like `constructor` could answer.
    const after = this.fold(inboxId, records).cursors.get(consumer)?.after;
    return selectItems(records, { ...query, ...(after === undefined ? {} : { after }) });
  }
}

function selectItems<T>(records: readonly InboxRecord<T>[], query: InboxItemQuery): InboxItem<T>[] {
  const { after, stream, limit } = query;
  if (limit !== undefined && (!Number.isSafeInteger(limit) || limit < 1))
    throw new RangeError(`inbox query limit must be a positive integer, got ${String(limit)}`);
  const out: InboxItem<T>[] = [];
  for (const record of records) {
    if (limit !== undefined && out.length >= limit) break;
    if (record.type !== "inbox.item") continue;
    if (after !== undefined && record.seq <= after) continue;
    if (stream !== undefined && record.stream !== stream) continue;
    out.push(record);
  }
  return out;
}

function checkInboxId(inboxId: string): string {
  if (!INBOX_ID.test(inboxId) || WINDOWS_DEVICE.test(inboxId))
    throw invalid("inbox-id", `"${inboxId}" is not an inbox id (lower-case letters, digits, "_" and "-")`, { inboxId });
  return inboxId;
}

function checkName(inboxId: string, what: string, name: string): void {
  if (!NameSchema.safeParse(name).success)
    throw invalid(what, `inbox ${inboxId}: "${name}" is not a ${what} name`, { inboxId });
}

// ------------------------------------------------------------- the backends

/**
 * Keeps each inbox as the lines a file would hold and parses them on every read, as the file
 * backend does, so both return the same thing. Writes to one inbox are serialized, guard
 * included. No durability and nothing shared with another process.
 */
export class InMemoryDurableInbox<T> extends BaseDurableInbox<T> {
  private readonly inboxes = new Map<string, { lines: string[]; bytes: number }>();
  private readonly chains = new Map<string, Promise<unknown>>();

  protected commit(inboxId: string, op: Op, options: InboxWriteOptions) {
    return this.serialized(inboxId, async () => {
      const log = this.inboxes.get(inboxId) ?? { lines: [], bytes: 0 };
      const fold = this.fold(inboxId, this.parseLines(inboxId, log.lines));
      const decision = await this.authorizeAndDecide(inboxId, fold, op, options);
      if ("existing" in decision) return { record: structuredClone(decision.existing), fresh: false };
      const line = lineOf(decision.record);
      checkLogSize(inboxId, log.bytes + Buffer.byteLength(line));
      log.lines.push(line.slice(0, -1));
      log.bytes += Buffer.byteLength(line);
      this.inboxes.set(inboxId, log);
      return { record: this.parseRecord(inboxId, JSON.parse(line) as unknown), fresh: true };
    });
  }

  /** Every line is whole here, so there is never a tail: only the authorization runs. */
  protected settle(inboxId: string, options: InboxSettleOptions) {
    return this.serialized(inboxId, async (): Promise<InboxSettlement<T>> => {
      const log = this.inboxes.get(inboxId) ?? { lines: [] };
      await this.authorizeSettle(inboxId, this.fold(inboxId, this.parseLines(inboxId, log.lines)), options);
      return { settled: undefined };
    });
  }

  private serialized<R>(inboxId: string, fn: () => Promise<R>): Promise<R> {
    const next = (this.chains.get(inboxId) ?? Promise.resolve()).then(fn);
    this.chains.set(
      inboxId,
      next.catch(() => undefined),
    );
    return next;
  }

  protected async records(inboxId: string): Promise<InboxRecord<T>[]> {
    return this.parseLines(inboxId, this.inboxes.get(inboxId)?.lines ?? []);
  }

  async list(): Promise<string[]> {
    return [...this.inboxes.keys()].sort();
  }
}

export interface JsonlDurableInboxOptions {
  clock?: Clock;
  logger?: Logger;
}

/** `<dir>/<inboxId>.jsonl`, one JSON record per line, written under the log's lock and synced. */
export class JsonlDurableInbox<T> extends BaseDurableInbox<T> {
  private readonly logs: JsonlLogDir;

  constructor(
    readonly dir: string,
    schema: ZodType<T>,
    options: JsonlDurableInboxOptions = {},
  ) {
    super(schema, options.clock);
    this.logs = new JsonlLogDir(dir, options.logger ? { logger: options.logger } : {});
  }

  protected commit(inboxId: string, op: Op, options: InboxWriteOptions) {
    return this.logs.withLockedLog(inboxId, (log) => this.commitLocked(inboxId, op, options, log));
  }

  protected settle(inboxId: string, options: InboxSettleOptions) {
    return this.logs.withLockedLog(inboxId, (log) => this.settleLocked(inboxId, options, log));
  }

  /** See the module comment: authorize, decide, append only after a committed record; a refusal changes nothing. */
  private async commitLocked(
    inboxId: string,
    op: Op,
    options: InboxWriteOptions,
    log: LockedJsonlLog,
  ): Promise<{ record: InboxRecord<T>; fresh: boolean }> {
    const { end, lines, tail } = splitLog(inboxId, log.bytes);
    const fold = this.fold(inboxId, this.parseLines(inboxId, lines));
    const decision = await this.authorizeAndDecide(inboxId, fold, op, options);
    if ("existing" in decision) {
      // Committed already; synced again, as the acknowledgement it replays may follow a failed sync.
      await log.sync();
      return { record: decision.existing, fresh: false };
    }
    // Another writer's record without its newline: not committed, and not this write's to publish.
    if (tail.kind === "complete") throw tailUnsettled(inboxId, fold.nextSeq);
    const line = lineOf(decision.record);
    checkLogSize(inboxId, end + Buffer.byteLength(line));
    await log.stillHeld();
    if (tail.kind === "torn") await log.truncate(end);
    await log.append(line);
    await log.sync();
    return { record: this.parseRecord(inboxId, decision.record), fresh: true };
  }

  /** Authorize, then check the tail follows the committed log, then finish its newline and sync. */
  private async settleLocked(
    inboxId: string,
    options: InboxSettleOptions,
    log: LockedJsonlLog,
  ): Promise<InboxSettlement<T>> {
    const { lines, tail } = splitLog(inboxId, log.bytes);
    const fold = this.fold(inboxId, this.parseLines(inboxId, lines));
    await this.authorizeSettle(inboxId, fold, options);
    if (tail.kind !== "complete") return { settled: undefined };
    const record = this.parseRecord(inboxId, tail.raw);
    applyRecord(inboxId, fold, record); // INBOX_INVALID, changing nothing, unless it follows the log
    await log.stillHeld();
    await log.append("\n");
    await log.sync();
    return { settled: record };
  }

  /** Committed records only, strictly: a complete line that does not parse fails the read. */
  protected async records(inboxId: string): Promise<InboxRecord<T>[]> {
    let bytes: Buffer;
    try {
      bytes = await readFile(this.logs.file(inboxId));
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code === "ENOENT") return [];
      throw error;
    }
    // A last line with no newline is not committed: only `settleTail` commits it, an append cuts a torn one.
    return this.parseLines(inboxId, splitLog(inboxId, bytes).lines);
  }

  async list(): Promise<string[]> {
    let names: string[];
    try {
      names = await readdir(this.dir);
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code === "ENOENT") return [];
      throw error;
    }
    const ids = names
      .filter((name) => name.endsWith(".jsonl"))
      .map((name) => name.slice(0, -".jsonl".length))
      .filter((id) => INBOX_ID.test(id) && !WINDOWS_DEVICE.test(id));
    // A refused write can leave an empty log, and a crash a torn first line: neither is an inbox.
    const written = await Promise.all(ids.map((id) => hasCommittedRecord(this.logs.file(id))));
    return ids.filter((_, i) => written[i]).sort();
  }
}

/** Whether `file` holds a newline within the first record's bound: at least one committed record. */
async function hasCommittedRecord(file: string): Promise<boolean> {
  let handle: FileHandle;
  try {
    handle = await open(file, "r");
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === "ENOENT") return false;
    throw error;
  }
  try {
    const buffer = Buffer.alloc(INBOX_MAX_RECORD_BYTES);
    const { bytesRead } = await handle.read(buffer, 0, buffer.length, 0);
    return buffer.subarray(0, bytesRead).includes(0x0a);
  } finally {
    await handle.close();
  }
}
