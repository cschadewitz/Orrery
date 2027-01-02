/**
 * A directory of append-only JSONL logs, one file per key, whose records carry a gap-free
 * `seq` per file. The run event store (`runs/<runId>.jsonl`) and the plan journal
 * (`plans/<planId>.jsonl`) are both this under different names.
 *
 * `seq` is decided on disk, not in memory. Every append takes the file's lock
 * (`<key>.jsonl.lock`, see file-lock.ts) and numbers the record after the last one already
 * in the file, so two processes over one directory - an `orrery acp` facade beside an
 * `orrery resume`, two CLI invocations - extend one log consistently. An in-process counter
 * cannot: it only knows about its own writes. The lock is also what keeps lines whole:
 * `appendJsonl` is a plain `O_APPEND` write, which is atomic per `write(2)` but not per
 * line, and only serialised writers make that distinction moot.
 *
 * Re-reading a multi-megabyte `agent.update` log on every append would be quadratic, so the
 * last `seq` and the file's size and inode are cached per key, and the cache is trusted only
 * while `stat` reports the same size and inode. The file is append-only, so any write by
 * another process grows it and invalidates the cache; a delete-and-recreate changes the inode.
 *
 * A process that dies mid-append leaves a torn last line with no newline. Reads skip lines
 * that are not JSON (logged as warnings) rather than throwing, so a journal with one torn
 * line stays readable. The next append, holding the lock, truncates the torn tail before it
 * writes: the append that produced it never completed, so nothing observed that record as
 * durable, and the sequence continues from the last complete one.
 *
 * Only writers create the directory. A read, scan or list of a directory that does not exist
 * answers empty and leaves the disk alone, so a reader on a read-only store never writes.
 *
 * A caller that wants a slice rather than the whole log scans it: `scanLines` walks forward
 * from the start and `scanLinesBackward` walks backward from the end, both a chunk at a time
 * and both stopping the moment the callback says it has enough. Neither holds the file in
 * memory - only the chunk and the line being assembled across its boundary - which is what
 * lets a page of a multi-megabyte `agent.update` log cost a page's worth of reading.
 */
import { mkdir, open, readdir, readFile, rm, stat, truncate, type FileHandle } from "node:fs/promises";
import { isUtf8 } from "node:buffer";
import { dirname, join } from "node:path";
import {
  OrreryError,
  anyJson,
  appendJsonl,
  parseJsonlLine,
  readJsonl,
  readJsonlLines,
  silentLogger,
  splitJsonlLines,
  type JsonlParser,
  type Logger,
} from "@orrery/core";
import { replaceFile } from "./durable-file.js";
import { withFileLock, type FileLockOptions } from "./file-lock.js";

export interface JsonlLogDirOptions {
  /** Where torn tails, corrupt lines and broken locks are reported. Silent by default. */
  logger?: Logger;
  lock?: FileLockOptions;
}

/** Internal persistence callbacks, never a wire API. Caller holds the run execution fence. */
export interface DurableUniqueAppend<T> {
  /** Next sequence observed at the authorized boundary. Checked only for a new correlation. */
  expectedSeq: number;
  stale?: () => Error;
  /** Return a validated, equivalent existing record or undefined. Conflicts must throw. */
  findExisting(record: unknown): T | undefined | Promise<T | undefined>;
  /** May seal private execution material before returning the public marker. */
  build(seq: number): T | Promise<T>;
}

/**
 * A log held under its lock by `withLockedLog`: the bytes as read under the lock, and the only
 * ways to change them. Nothing is interpreted or repaired on the caller's behalf.
 */
export interface LockedJsonlLog {
  /** The whole file as it was when the lock was taken; empty for a log never written. */
  readonly bytes: Buffer;
  /** Throws `STORE_LOCK_LOST` unless this holder still owns the lock: call it before changing a byte. */
  stillHeld(): Promise<void>;
  /** Cut the file back to `size` bytes. */
  truncate(size: number): Promise<void>;
  /** Append `text` at the end of the file. */
  append(text: string): Promise<void>;
  /** Sync the file and, except on Windows, its directories. */
  sync(): Promise<void>;
}

interface Tail {
  ino: number;
  size: number;
  nextSeq: number;
}

const NEWLINE = 0x0a;
/** How much of a log a scan reads at once. Big enough that a page is one or two reads, small enough to be nothing. */
const SCAN_CHUNK = 64 * 1024;
const EMPTY = Buffer.alloc(0);

export class JsonlLogDir {
  private readonly tails = new Map<string, Tail>();
  /** Appends from this process queue per key, so only one of them contends for the lock file at a time. */
  private readonly chains = new Map<string, Promise<unknown>>();
  private readonly logger: Logger;
  private readonly lock: FileLockOptions;
  private ready: Promise<void> | undefined;

  constructor(
    readonly dir: string,
    options: JsonlLogDirOptions = {},
  ) {
    this.logger = options.logger ?? silentLogger;
    this.lock = {
      ...options.lock,
      onBroken: (holder) => {
        this.logger.warn("jsonl log: broke a stale lock", { dir, pid: holder.pid, ageMs: Date.now() - holder.at });
        options.lock?.onBroken?.(holder);
      },
    };
  }

  file(key: string): string {
    return join(this.dir, `${key}.jsonl`);
  }

  /** Makes the directory; only writers call this. A reader treats a missing directory as empty. */
  private init(): Promise<void> {
    this.ready ??= mkdir(this.dir, { recursive: true }).then(() => undefined);
    return this.ready;
  }

  /**
   * Append the record `build(seq)` to `key`'s log and return it. `build` runs under the
   * lock, so ids and timestamps it assigns are ordered like the records themselves.
   */
  append<T>(key: string, build: (seq: number) => T): Promise<T> {
    const prev = this.chains.get(key) ?? Promise.resolve();
    const next = prev.then(() => this.appendLocked(key, build));
    this.chains.set(
      key,
      next.catch(() => undefined),
    );
    return next;
  }

  /**
   * Opt-in durable CAS append. Ordinary append retains its existing behavior. A complete
   * marker left by a lost acknowledgement is re-synced rather than appended twice. A
   * partial final line cannot be a commit and is repaired under the ordinary log mutex.
   * Complete corruption/gaps fail closed instead of silently rewriting run history.
   * The caller must also hold the run fence: a log lock alone is not execution authority.
   */
  appendDurableUnique<T>(key: string, options: DurableUniqueAppend<T>): Promise<{ record: T; fresh: boolean }> {
    if (!Number.isSafeInteger(options.expectedSeq) || options.expectedSeq < 0)
      return Promise.reject(new OrreryError("RUN_STATE", "Invalid durable journal boundary"));
    const prev = this.chains.get(key) ?? Promise.resolve();
    const next = prev.then(async () => {
      await this.init();
      const file = this.file(key);
      return withFileLock(
        `${file}.lock`,
        async () => {
          const handle = await open(file, "a+");
          try {
            const bytes = await handle.readFile();
            const end = bytes.lastIndexOf(NEWLINE) + 1;
            let nextSeq = 0;
            let existing: T | undefined;
            for (const line of splitJsonlLines(bytes.toString("utf8", 0, end))) {
              let raw: unknown;
              try {
                raw = JSON.parse(line) as unknown;
              } catch {
                throw new OrreryError("RUN_STATE", "Durable journal contains an invalid complete record");
              }
              if ((raw as { seq?: unknown } | null)?.seq !== nextSeq++)
                throw new OrreryError("RUN_STATE", "Durable journal sequence is inconsistent");
              const match = await options.findExisting(raw);
              if (match !== undefined) {
                if (existing !== undefined)
                  throw new OrreryError("RUN_STATE", "Durable journal contains duplicate correlations");
                existing = match;
              }
            }
            // A complete JSON marker can survive a short write that omitted only its
            // newline. Preserve its stable correlation rather than manufacture another
            // marker/private reference. An actually incomplete JSON tail is repairable.
            let finishExistingLine = false;
            if (end !== bytes.length) {
              let tail: unknown;
              try {
                tail = JSON.parse(bytes.toString("utf8", end)) as unknown;
              } catch {
                // Incomplete final JSON is not a record.
              }
              if (tail !== undefined) {
                const match = await options.findExisting(tail);
                if (match === undefined)
                  throw new OrreryError("RUN_STATE", "A complete unrelated journal tail requires explicit recovery");
                if (match !== undefined) {
                  const sequence = typeof tail === "object" && tail !== null && "seq" in tail ? tail.seq : undefined;
                  if (existing !== undefined || sequence !== nextSeq)
                    throw new OrreryError("RUN_STATE", "Durable journal trailing correlation is inconsistent");
                  existing = match;
                  finishExistingLine = true;
                }
              }
            }
            if (existing === undefined && nextSeq !== options.expectedSeq)
              throw options.stale?.() ?? new OrreryError("RUN_STATE", "Durable journal boundary changed");
            let record = existing;
            if (record === undefined) {
              record = await options.build(nextSeq);
              if ((record as { seq?: unknown } | null)?.seq !== nextSeq)
                throw new OrreryError("RUN_STATE", "Durable journal record has an invalid sequence");
              // Prepare completely before touching a torn tail or extending the journal.
              const serialized = JSON.stringify(record) + "\n";
              if (end !== bytes.length) await handle.truncate(end);
              await handle.writeFile(serialized);
            }
            if (finishExistingLine) await handle.writeFile("\n");
            // Even an existing marker might follow a previous sync failure. Never infer
            // durability merely because its complete bytes can currently be read.
            await handle.sync();
            await this.syncDirectories();
            this.tails.delete(key);
            return { record, fresh: existing === undefined };
          } finally {
            // A failed write/sync must not leave an ordinary append trusting an old tail.
            this.tails.delete(key);
            await handle.close();
          }
        },
        this.lock,
      );
    });
    this.chains.set(
      key,
      next.catch(() => undefined),
    );
    return next;
  }

  /**
   * Hold `key`'s lock (and this process's queue for it) over its log, opened for appending, while
   * `fn` decides a write from the whole file itself, its tail included. For a caller with its own
   * rules for what an unterminated tail means and who may settle it (the durable inbox); nothing
   * here reads records or repairs anything. The tail cache is dropped afterwards.
   */
  withLockedLog<R>(key: string, fn: (log: LockedJsonlLog) => Promise<R>): Promise<R> {
    const prev = this.chains.get(key) ?? Promise.resolve();
    const next = prev.then(async () => {
      await this.init();
      const file = this.file(key);
      return withFileLock(
        `${file}.lock`,
        async (stillHeld) => {
          const handle = await open(file, "a+");
          try {
            const bytes = await handle.readFile();
            return await fn({
              bytes,
              stillHeld,
              truncate: (size) => handle.truncate(size),
              append: (text) => handle.writeFile(text),
              sync: async () => {
                await handle.sync();
                await this.syncDirectories();
              },
            });
          } finally {
            this.tails.delete(key);
            await handle.close();
          }
        },
        this.lock,
      );
    });
    this.chains.set(
      key,
      next.catch(() => undefined),
    );
    return next;
  }

  /**
   * Replace `key`'s records with `transform(records)`, under the log's lock, without moving a
   * `seq`: the transform returns one record for each it was given, at the same `seq`, or
   * `undefined` to leave the log as it is. This is how a purge removes content from a log that is
   * otherwise append-only (#1394).
   *
   * Crash-safe by rename: the new records go to `<key>.jsonl.rewrite`, which is synced before it
   * replaces the log, so an interrupted rewrite leaves the old log or the new one, never a torn
   * one, and a leftover `.rewrite` file is never read as a log and is replaced by the next
   * rewrite. The new file has a new inode, so a process whose tail cache still describes the old
   * one reads the log again before its next append.
   *
   * Strict where `read` is forgiving: a complete line that is not valid UTF-8 or does not parse
   * fails the rewrite rather than being changed or dropped, and an interrupted final append (a torn tail) is left out, as the
   * next append would truncate it.
   */
  rewrite<T>(
    key: string,
    parser: JsonlParser<T>,
    transform: (records: T[]) => T[] | undefined | Promise<T[] | undefined>,
  ): Promise<boolean> {
    const prev = this.chains.get(key) ?? Promise.resolve();
    const next = prev.then(async () => {
      const file = this.file(key);
      // A log that does not exist is rewritten as empty without making its directory or lock file:
      // a transform that leaves it alone (or refuses) writes nothing, as if it ran before the log
      // was created. Only a transform that adds records goes on to the locked read below.
      if (!(await fileExists(file))) {
        const replaced = await transform([]);
        if (replaced === undefined || replaced.length === 0) return false;
      }
      await this.init();
      return withFileLock(
        `${file}.lock`,
        async () => {
          let bytes: Buffer;
          try {
            bytes = await readFile(file);
          } catch (error) {
            if ((error as NodeJS.ErrnoException).code !== "ENOENT") throw error;
            bytes = EMPTY;
          }
          const end = bytes.lastIndexOf(NEWLINE) + 1;
          // Decoding would replace invalid UTF-8 and still parse; the rewrite would then commit
          // changed text in records it was never asked to touch.
          if (!isUtf8(bytes.subarray(0, end)))
            throw new OrreryError("STORE_WRITE", `${file}: a record that is not valid UTF-8; nothing was rewritten`);
          const records = splitJsonlLines(bytes.toString("utf8", 0, end)).map((line, seq) => {
            let raw: unknown;
            try {
              raw = JSON.parse(line) as unknown;
            } catch {
              throw new OrreryError("STORE_WRITE", `${file}: a record that is not JSON; nothing was rewritten`, {
                seq,
              });
            }
            if ((raw as { seq?: unknown } | null)?.seq !== seq)
              throw new OrreryError("STORE_WRITE", `${file}: records out of sequence; nothing was rewritten`, { seq });
            return parser.parse(raw);
          });
          const replaced = await transform(records);
          if (replaced === undefined) return false;
          if (
            replaced.length !== records.length ||
            replaced.some((record, seq) => (record as { seq?: unknown } | null)?.seq !== seq)
          )
            throw new OrreryError(
              "STORE_WRITE",
              `${file}: a rewrite keeps every record at its seq; nothing was rewritten`,
            );
          const scratch = `${file}.rewrite`;
          await rm(scratch, { force: true });
          const handle = await open(scratch, "wx");
          try {
            await handle.writeFile(replaced.map((record) => JSON.stringify(record) + "\n").join(""));
            await handle.sync();
          } finally {
            await handle.close();
          }
          // From here the old log's tail is stale whatever happens.
          this.tails.delete(key);
          await replaceFile(scratch, file);
          await this.syncDirectories();
          return true;
        },
        this.lock,
      );
    });
    this.chains.set(
      key,
      next.catch(() => undefined),
    );
    return next;
  }

  /** Read-only confirmation. Missing or incomplete markers cannot be reconstructed here. */
  synchronizeExisting(key: string, matches: (record: unknown) => boolean): Promise<void> {
    const prev = this.chains.get(key) ?? Promise.resolve();
    const next = prev.then(() =>
      withFileLock(
        `${this.file(key)}.lock`,
        async () => {
          // Do not initialize the directory or create/truncate a missing marker.
          // Windows FlushFileBuffers requires a writable handle, but r+ does not
          // create or truncate a file and this confirmation never writes through it.
          const handle = await open(this.file(key), process.platform === "win32" ? "r+" : "r");
          try {
            const bytes = await handle.readFile();
            if (bytes.length > 0 && bytes[bytes.length - 1] !== NEWLINE)
              throw new OrreryError("RUN_STATE", "Journal synchronization requires complete records");
            let seq = 0;
            let found = false;
            for (const line of splitJsonlLines(bytes.toString("utf8"))) {
              let raw: unknown;
              try {
                raw = JSON.parse(line) as unknown;
              } catch {
                throw new OrreryError("RUN_STATE", "Durable journal contains an invalid complete record");
              }
              if ((raw as { seq?: unknown } | null)?.seq !== seq++)
                throw new OrreryError("RUN_STATE", "Durable journal sequence is inconsistent");
              if (matches(raw)) {
                if (found) throw new OrreryError("RUN_STATE", "Durable journal contains duplicate correlations");
                found = true;
              }
            }
            if (!found) throw new OrreryError("RUN_STATE", "The durable journal marker is missing");
            await handle.sync();
            await this.syncDirectories();
          } finally {
            await handle.close();
          }
        },
        this.lock,
      ),
    );
    this.chains.set(
      key,
      next.catch(() => undefined),
    );
    return next;
  }

  private async syncDirectories(): Promise<void> {
    // POSIX directory-entry durability includes newly created ancestors. Windows
    // currently guarantees file synchronization only, as with protected-file.ts.
    if (process.platform === "win32") return;
    let dir = this.dir;
    for (;;) {
      const directory = await open(dir, "r");
      try {
        await directory.sync();
      } finally {
        await directory.close();
      }
      const parent = dirname(dir);
      if (parent === dir) break;
      dir = parent;
    }
  }

  /**
   * A complete bounded snapshot under the append mutex, with no execution lease. Never
   * initializes or repairs persistence, skips corruption, logs, or trusts the tail cache.
   * The callback only parses public records; private hydration happens after this lock.
   */
  readObservation<T>(
    key: string,
    limits: { maxRecords: number; maxBytes: number },
    parser: JsonlParser<T>,
  ): Promise<T[]> {
    const { maxRecords, maxBytes } = limits;
    if (!Number.isSafeInteger(maxRecords) || maxRecords < 1 || !Number.isSafeInteger(maxBytes) || maxBytes < 1)
      return Promise.reject(new OrreryError("RUN_STATE", "Invalid event observation limits"));
    const prev = this.chains.get(key) ?? Promise.resolve();
    // Observations must not emit even the append path's stale-lock warning.
    const { onBroken: _onBroken, ...lock } = this.lock;
    const next = prev
      .then(() =>
        withFileLock(
          `${this.file(key)}.lock`,
          async () => {
            const file = this.file(key);
            // FlushFileBuffers needs write access on Windows; neither flag creates a file.
            const handle = await open(file, process.platform === "win32" ? "r+" : "r");
            try {
              const before = await handle.stat();
              if (!before.isFile() || before.size === 0)
                throw new OrreryError("RUN_STATE", "Event observation requires an existing history");
              if (before.size > maxBytes)
                throw new OrreryError("RUN_STATE", "Event observation exceeds its byte limit");
              const records: T[] = [];
              let pos = 0;
              let fragments: Buffer[] = [];
              while (pos < before.size) {
                const buffer = Buffer.allocUnsafe(Math.min(SCAN_CHUNK, before.size - pos));
                const { bytesRead } = await handle.read(buffer, 0, buffer.length, pos);
                if (bytesRead === 0) throw new OrreryError("RUN_STATE", "Event observation changed during its read");
                pos += bytesRead;
                const chunk = buffer.subarray(0, bytesRead);
                let start = 0;
                for (;;) {
                  const end = chunk.indexOf(NEWLINE, start);
                  if (end < 0) break;
                  if (records.length >= maxRecords)
                    throw new OrreryError("RUN_STATE", "Event observation exceeds its event limit");
                  const last = chunk.subarray(start, end);
                  const bytes = fragments.length ? Buffer.concat([...fragments, last]) : last;
                  if (!isUtf8(bytes)) throw new OrreryError("RUN_STATE", "Event observation contains invalid UTF-8");
                  fragments = [];
                  const raw = JSON.parse(bytes.toString("utf8")) as unknown;
                  if ((raw as { seq?: unknown } | null)?.seq !== records.length)
                    throw new OrreryError("RUN_STATE", "Event observation sequence is inconsistent");
                  records.push(parser.parse(raw));
                  start = end + 1;
                }
                // Retain fragments once, rather than repeatedly copying a large record.
                if (start < chunk.length) fragments.push(chunk.subarray(start));
              }
              if (fragments.length) throw new OrreryError("RUN_STATE", "Event observation requires complete records");
              await handle.sync();
              await this.syncDirectories();
              for (const after of [await handle.stat(), await stat(file)]) {
                if (
                  after.dev !== before.dev ||
                  after.ino !== before.ino ||
                  after.size !== before.size ||
                  after.mtimeMs !== before.mtimeMs ||
                  after.ctimeMs !== before.ctimeMs
                )
                  throw new OrreryError("RUN_STATE", "Event observation changed during its read");
              }
              return records;
            } finally {
              await handle.close();
            }
          },
          lock,
        ),
      )
      .catch((error: unknown) => {
        if (error instanceof OrreryError && error.code === "RUN_STATE") throw error;
        throw new OrreryError("RUN_STATE", "Event observation could not verify complete existing history");
      });
    this.chains.set(
      key,
      next.catch(() => undefined),
    );
    return next;
  }

  private async appendLocked<T>(key: string, build: (seq: number) => T): Promise<T> {
    await this.init();
    const file = this.file(key);
    return withFileLock(
      `${file}.lock`,
      async () => {
        const tail = await this.tail(key, file);
        const record = build(tail.nextSeq);
        await appendJsonl(file, record);
        const { ino, size } = await stat(file);
        this.tails.set(key, { ino, size, nextSeq: tail.nextSeq + 1 });
        return record;
      },
      this.lock,
    );
  }

  /** Where the log ends right now: from the cache when the file is unchanged, otherwise from disk. */
  private async tail(key: string, file: string): Promise<Pick<Tail, "nextSeq">> {
    let ino: number;
    let size: number;
    try {
      ({ ino, size } = await stat(file));
    } catch (e) {
      if ((e as NodeJS.ErrnoException).code !== "ENOENT") throw e;
      this.tails.delete(key);
      return { nextSeq: 0 };
    }
    const cached = this.tails.get(key);
    if (cached && cached.ino === ino && cached.size === size) return cached;

    const buf = await readFile(file);
    let end = buf.length;
    if (end > 0 && buf[end - 1] !== NEWLINE) {
      end = buf.lastIndexOf(NEWLINE) + 1;
      this.logger.warn("jsonl log: discarding torn tail left by an interrupted append", {
        file,
        bytes: buf.length - end,
      });
      await truncate(file, end);
    }
    const lines = splitJsonlLines(buf.toString("utf8", 0, end));
    let nextSeq = 0;
    for (let i = lines.length - 1; i >= 0; i--) {
      const seq = this.seqOf(file, lines[i]!);
      if (seq !== undefined) {
        nextSeq = seq + 1;
        break;
      }
    }
    return { nextSeq };
  }

  private seqOf(file: string, line: string): number | undefined {
    const raw = parseJsonlLine(line, anyJson, this.readOptions(file));
    const seq = (raw as { seq?: unknown } | undefined)?.seq;
    return typeof seq === "number" && Number.isInteger(seq) && seq >= 0 ? seq : undefined;
  }

  private readOptions(file: string) {
    return {
      onCorrupt: (line: string) =>
        this.logger.warn("jsonl log: skipping a line that is not JSON", { file, bytes: Buffer.byteLength(line) }),
    };
  }

  /** Every record of `key`'s log, in file order; a missing log reads as empty. */
  async read<T>(key: string, parser: JsonlParser<T>): Promise<T[]> {
    const file = this.file(key);
    return readJsonl(file, parser, this.readOptions(file));
  }

  /** Only newline-terminated records: an interrupted final append is not committed. */
  async readCommitted<T>(key: string, parser: JsonlParser<T>): Promise<T[]> {
    const file = this.file(key);
    let contents: string;
    try {
      contents = await readFile(file, "utf8");
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code === "ENOENT") return [];
      throw error;
    }
    const end = contents.lastIndexOf("\n") + 1;
    if (end < contents.length) {
      this.logger.warn("jsonl log: skipping uncommitted trailing record", { file });
    }
    const records: T[] = [];
    for (const line of splitJsonlLines(contents.slice(0, end))) {
      const record = parseJsonlLine(line, parser, this.readOptions(file));
      if (record !== undefined) records.push(record);
    }
    return records;
  }

  /** The raw lines of `key`'s log, for callers that want to pre-select before parsing. */
  async lines(key: string): Promise<string[]> {
    return readJsonlLines(this.file(key));
  }

  /**
   * The raw lines of `key`'s log in file order, a chunk at a time. `onLine` returns `false`
   * to stop the scan, and the file is read no further - so a caller that wants the first
   * `n` records of a large log pays for `n` records plus one chunk.
   *
   * Blank lines are skipped and a trailing `\r` trimmed, exactly as {@link lines} does, so a
   * scan and a whole-file read see the same lines. A torn tail is left alone here: it is a
   * line like any other and `parseLine` is what declines it, which is how {@link read}
   * treats it too.
   */
  async scanLines(key: string, onLine: (line: string) => boolean): Promise<void> {
    const handle = await this.openForScan(key);
    if (!handle) return;
    try {
      let rest = EMPTY;
      let pos = 0;
      for (;;) {
        const buf = Buffer.allocUnsafe(SCAN_CHUNK);
        const { bytesRead } = await handle.read(buf, 0, SCAN_CHUNK, pos);
        if (bytesRead === 0) break;
        pos += bytesRead;
        const chunk = rest.length ? Buffer.concat([rest, buf.subarray(0, bytesRead)]) : buf.subarray(0, bytesRead);
        let start = 0;
        for (;;) {
          const nl = chunk.indexOf(NEWLINE, start);
          if (nl < 0) break;
          const line = chunk.toString("utf8", start, nl).trim();
          start = nl + 1;
          if (line.length > 0 && !onLine(line)) return;
        }
        rest = Buffer.from(chunk.subarray(start));
      }
      const last = rest.toString("utf8").trim();
      if (last.length > 0) onLine(last);
    } finally {
      await handle.close();
    }
  }

  /**
   * The same lines as {@link scanLines}, newest first, read backwards from the end of the
   * file a chunk at a time. This is how a backward page is taken: the client's first "load
   * earlier" asks for the events before a sequence number at or past the end of the log, and
   * a backward scan finds them without touching the rest of it.
   *
   * The cost is the distance from the *end* of the log, not the size of the log: paging
   * back to the very first events of a long run walks all of it. That is the trade this
   * makes against a byte-offset index, which the store does not have and which the live
   * event stream (#150) may yet say it needs.
   */
  async scanLinesBackward(key: string, onLine: (line: string) => boolean): Promise<void> {
    const handle = await this.openForScan(key);
    if (!handle) return;
    try {
      let pos = (await handle.stat()).size;
      let rest = EMPTY;
      while (pos > 0) {
        const len = Math.min(SCAN_CHUNK, pos);
        pos -= len;
        const buf = Buffer.allocUnsafe(len);
        await handle.read(buf, 0, len, pos);
        const chunk = rest.length ? Buffer.concat([buf, rest]) : buf;
        let end = chunk.length;
        while (end > 0) {
          const nl = chunk.lastIndexOf(NEWLINE, end - 1);
          if (nl < 0) break;
          const line = chunk.toString("utf8", nl + 1, end).trim();
          end = nl;
          if (line.length > 0 && !onLine(line)) return;
        }
        rest = Buffer.from(chunk.subarray(0, end));
      }
      const first = rest.toString("utf8").trim();
      if (first.length > 0) onLine(first);
    } finally {
      await handle.close();
    }
  }

  /** The log's file open for reading, or `undefined` when there is no log: a missing log scans as empty. */
  private async openForScan(key: string): Promise<FileHandle | undefined> {
    try {
      return await open(this.file(key), "r");
    } catch (e) {
      if ((e as NodeJS.ErrnoException).code === "ENOENT") return undefined;
      throw e;
    }
  }

  /** Parse one line from {@link lines}; `undefined` for a line that is not JSON. */
  parseLine<T>(key: string, line: string, parser: JsonlParser<T>): T | undefined {
    return parseJsonlLine(line, parser, this.readOptions(this.file(key)));
  }

  /** The identity, size and times of `key`'s file: an append grows it, a replacement is another file. */
  async revision(key: string): Promise<string | undefined> {
    try {
      const { dev, ino, size, mtimeNs, ctimeNs } = await stat(this.file(key), { bigint: true });
      return [dev, ino, size, mtimeNs, ctimeNs].join(":");
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code === "ENOENT") return undefined;
      throw error;
    }
  }

  /** Every key with a log file, sorted. Lock and scratch files are not logs. A missing directory has none. */
  async keys(): Promise<string[]> {
    let names: string[];
    try {
      names = await readdir(this.dir);
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code === "ENOENT") return [];
      throw error;
    }
    return names
      .filter((f) => f.endsWith(".jsonl"))
      .map((f) => f.slice(0, -".jsonl".length))
      .sort();
  }
}

/** Whether `file` exists; any error but its absence is thrown. */
async function fileExists(file: string): Promise<boolean> {
  try {
    await stat(file);
    return true;
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === "ENOENT") return false;
    throw error;
  }
}
