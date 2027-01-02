/**
 * Reading one source into its links (#349, incubating flag `planning-trackers`; ADR 0018): the
 * record kept for a source, and `syncTracker`, which brings it up to date and can be interrupted
 * anywhere.
 *
 * The links and the reading position are one record and are saved together, so a position is never
 * ahead of the links it stands for. A run that stops (a crash, a rate limit, a lost connection) goes
 * on from the last save and may read some items again, which changes nothing.
 *
 * Either way it ends by looking up the links whose newest state the reads could not tell.
 *
 * An incremental read continues from the position. A full scan reads everything again and then looks
 * up each link it did not come across, because a deleted or transferred item leaves a tracker's list
 * without a word. The scan's own progress is in the record too, and a scan once begun is finished
 * before anything else is read.
 */
import { z } from "zod";
import {
  TrackerCheckpointSchema,
  TrackerError,
  TrackerSourceSchema,
  trackerItemKey,
  trackerSourceKey,
  type TrackerAdapter,
  type TrackerCallOptions,
  type TrackerSource,
} from "../model/trackers.js";
import { sha256 } from "../util/hash.js";
import {
  foldTrackerItems,
  trackerChanges,
  TrackerMappingSchema,
  unsettledMappings,
  type TrackerImportChange,
  type TrackerObservation,
} from "./import.js";

const Timestamp = z.string().datetime({ offset: true });

/** One source this workspace reads, with every link made from it. */
export const TrackerSourceRecordSchema = z
  .strictObject({
    version: z.literal(1),
    /** `trackerRecordId(source)`: one record for each source. */
    id: z.string().regex(/^trk-[0-9a-f]{16}$/),
    /**
     * Which adding of the source this is. The id is the source's, so one that was removed and added
     * again has the same id and starts at revision 1 again; this is new each time.
     */
    creation: z.string().uuid(),
    /** Goes up by one with each save, and is what the next save names. */
    revision: z.number().int().positive(),
    source: TrackerSourceSchema,
    /** What people call it, such as `acme/widgets`. Display only: it can be renamed. */
    name: z.string().min(1).max(500),
    /** The id of the configured secret its token is read from. Never the token. */
    secret: z.string().min(1).max(200),
    /** Only an `on` source is synced. */
    state: z.enum(["off", "on"]),
    /** When an import was last shown in full. A source is turned on only after one. */
    previewedAt: Timestamp.optional(),
    createdAt: Timestamp,
    /** Everything before this is in `mappings`. Absent until a first read finishes. */
    checkpoint: TrackerCheckpointSchema.optional(),
    /** A full scan that is not finished: how far it is, and the keys it has come across. */
    scan: z.strictObject({ checkpoint: TrackerCheckpointSchema, seen: z.array(z.string()) }).optional(),
    lastSyncAt: Timestamp.optional(),
    lastFullAt: Timestamp.optional(),
    mappings: z.array(TrackerMappingSchema),
  })
  .superRefine((record, ctx) => {
    const bad = (message: string) => ctx.addIssue({ code: "custom", message });
    if (record.id !== trackerRecordId(record.source)) bad("the id is not its source's");
    const key = trackerSourceKey(record.source);
    for (const at of [record.checkpoint, record.scan?.checkpoint])
      if (at && trackerSourceKey(at.source) !== key) bad("a checkpoint is another source's");
    if (record.mappings.some((m) => m.key !== trackerItemKey(m.item.ref) || !m.key.startsWith(`${key}:`)))
      bad("a link is not to an item of its source");
    for (const field of ["key", "slug"] as const)
      if (new Set(record.mappings.map((m) => m[field])).size !== record.mappings.length)
        bad(`two links share a ${field}`);
  });
export type TrackerSourceRecord = z.infer<typeof TrackerSourceRecordSchema>;

export function trackerRecordId(source: TrackerSource): string {
  return `trk-${sha256(trackerSourceKey(source)).slice(0, 16)}`;
}

export interface TrackerSyncOptions extends TrackerCallOptions {
  /**
   * Read everything again and look up what is missing. Done anyway for a source never read before,
   * and when the last full scan is `fullEveryMs` old and the adapter's incremental read is only
   * `best-effort`.
   */
  full?: boolean;
  /** Slugs used by other sources. */
  takenSlugs?: Iterable<string>;
  /**
   * Keep the record. It answers with the record as kept, whose revision the next save starts from,
   * and throws when it was changed meanwhile, which ends the sync.
   */
  save: (record: TrackerSourceRecord) => Promise<TrackerSourceRecord>;
  /**
   * Told why a read failed, before what was read so far is saved. That save can fail too, when the
   * record was changed meanwhile, and its error is then the one thrown.
   */
  onReadFailure?: (error: unknown) => void;
  /** Save when this long has passed since the last save, and always at the end. Default 5 s. */
  saveEveryMs?: number;
  /** Default a week. */
  fullEveryMs?: number;
  /** The longest to wait for a tracker that asks to be called later. Default 60 s. */
  maxWaitMs?: number;
  now?: () => number;
  sleep?: (ms: number, signal?: AbortSignal) => Promise<void>;
}

export interface TrackerSyncResult {
  record: TrackerSourceRecord;
  /** What is different from before the sync. */
  changes: TrackerImportChange[];
  full: boolean;
}

/** How often one call is made before `retry-later` is passed on, and the wait when it names no time. */
const ATTEMPTS = 3;
const BACKOFF_MS = 1_000;
const WEEK_MS = 7 * 24 * 60 * 60 * 1_000;

/**
 * Bring `start` up to date. When a read fails, what was read so far is saved and the error thrown:
 * the same call later goes on from there.
 */
export async function syncTracker(
  adapter: TrackerAdapter,
  start: TrackerSourceRecord,
  options: TrackerSyncOptions,
): Promise<TrackerSyncResult> {
  if (trackerSourceKey(adapter.source) !== trackerSourceKey(start.source))
    throw new TrackerError("invalid", "the adapter reads another source");
  const now = options.now ?? Date.now;
  const call = options.signal ? { signal: options.signal } : {};
  const taken = [...(options.takenSlugs ?? [])];
  const ask = <T>(read: () => Promise<T>) => patiently(read, options, now);

  let record = start;
  let savedAt = now();
  let unsaved = false;
  const save = async () => {
    unsaved = false;
    record = await options.save(record);
    savedAt = now();
  };
  const advance = async (observations: TrackerObservation[], progress: Partial<TrackerSourceRecord>) => {
    const mappings = foldTrackerItems(record.mappings, observations, { takenSlugs: taken });
    record = { ...record, ...progress, mappings };
    unsaved = true;
    if (now() - savedAt >= (options.saveEveryMs ?? 5_000)) await save();
  };

  const overdue =
    adapter.capabilities.incremental === "best-effort" &&
    now() - Date.parse(record.lastFullAt ?? record.createdAt) >= (options.fullEveryMs ?? WEEK_MS);
  const full = options.full === true || overdue || record.scan !== undefined || record.checkpoint === undefined;
  try {
    if (full) {
      if (!record.scan) record = { ...record, scan: { checkpoint: adapter.start(), seen: [] } };
      const seen = new Set(record.scan!.seen);
      for (let caughtUp = false; !caughtUp;) {
        const page = await ask(() => adapter.changes(record.scan!.checkpoint, call));
        for (const item of page.items) seen.add(trackerItemKey(item.ref));
        await advance(asItems(page.items), { scan: { checkpoint: page.checkpoint, seen: [...seen] } });
        caughtUp = page.caughtUp;
      }
      for (const { key, item } of record.mappings.filter((m) => !seen.has(m.key))) {
        const { ref, displayId } = item;
        const lookup = await ask(() => adapter.lookup({ ref, displayId }, call));
        seen.add(key);
        await advance([{ kind: "lookup", ref, lookup }], {
          scan: { checkpoint: record.scan!.checkpoint, seen: [...seen] },
        });
      }
      const { scan, ...rest } = record;
      record = { ...rest, checkpoint: scan!.checkpoint, lastFullAt: new Date(now()).toISOString() };
    } else {
      for (let caughtUp = false; !caughtUp;) {
        const page = await ask(() => adapter.changes(record.checkpoint!, call));
        await advance(asItems(page.items), { checkpoint: page.checkpoint });
        caughtUp = page.caughtUp;
      }
    }
    for (const { item } of unsettledMappings(record.mappings)) {
      const { ref, displayId } = item;
      const lookup = await ask(() => adapter.lookup({ ref, displayId }, call));
      await advance([{ kind: "lookup", ref, lookup }], {});
    }
  } catch (error) {
    options.onReadFailure?.(error);
    if (unsaved) await save();
    throw error;
  }
  record = { ...record, lastSyncAt: new Date(now()).toISOString() };
  await save();
  return { record, changes: trackerChanges(start.mappings, record.mappings), full };
}

const asItems = (items: readonly Extract<TrackerObservation, { kind: "item" }>["item"][]): TrackerObservation[] =>
  items.map((item) => ({ kind: "item", item }));

/** `read`, made again when the tracker asks for that, not before it said, and only a few times. */
async function patiently<T>(read: () => Promise<T>, options: TrackerSyncOptions, now: () => number): Promise<T> {
  for (let attempt = 1; ; attempt++) {
    options.signal?.throwIfAborted();
    try {
      return await read();
    } catch (error) {
      if (!(error instanceof TrackerError) || error.kind !== "retry-later" || attempt >= ATTEMPTS) throw error;
      const { retryAt } = error.details;
      const wait = retryAt === undefined ? BACKOFF_MS * 4 ** (attempt - 1) : Math.max(0, retryAt - now());
      if (wait > (options.maxWaitMs ?? 60_000)) throw error;
      await (options.sleep ?? sleep)(wait, options.signal);
    }
  }
}

function sleep(ms: number, signal?: AbortSignal): Promise<void> {
  return new Promise((resolve, reject) => {
    const stop = () => {
      clearTimeout(timer);
      reject(signal!.reason as Error);
    };
    const timer = setTimeout(() => {
      signal?.removeEventListener("abort", stop);
      resolve();
    }, ms);
    signal?.addEventListener("abort", stop, { once: true });
  });
}
