/**
 * Files of runs this computer already fetched (#2537), in a folder of the app's own data, each
 * named by the SHA-256 of its bytes.
 *
 * - **Only checked bytes.** A file is put together in a staging file (`wx`, 0600, a name of its
 *   own) in the same folder. It becomes a cached file only once its whole SHA-256 is the one the
 *   daemon named: hashed from disk, flushed, renamed. Opening a cached file checks its size and
 *   hash again and then reads through that same open file.
 * - **Never on its own authority.** The cache answers for a hash and a connection; the caller asks
 *   the daemon first (`files.stat`) and opens only what it described. Finding bytes here says
 *   nothing about who may see them.
 * - **By connection.** The index says which connections each file was read through. When one is
 *   removed, signed out or refused, what only it held is deleted; the same bytes stay if another
 *   holds them.
 * - **Bounded.** Past the cap, the files used longest ago go first and one that is open never
 *   does. Files being put together count, and so does an open one, so what is being shown right
 *   now can go over the cap until it is closed. The person sets the cap (#2546): a lower one evicts
 *   at once, and none at all keeps nothing past the moment a file is closed.
 * - **What a connection was last given** (`remembered.ts`, #2546) is kept only for a file that is
 *   here and goes with it. It is what lets a file open while its machine cannot be asked.
 * - **Never fatal.** An index that cannot be read empties the cache; a damaged file is dropped
 *   and fetched again.
 *
 * On Windows the modes mean little: the folder is private because the app's data folder is inside
 * the user's own profile, as for the app's other files. A rename there fails onto a file that is
 * open, so a file already in the cache is never renamed over.
 */
import { createHash, randomBytes } from "node:crypto";
import { constants, existsSync } from "node:fs";
import { chmod, lstat, mkdir, open, readdir, rename, rm, type FileHandle } from "node:fs/promises";
import { join } from "node:path";
import type { FileRef, FileView } from "@orrery/protocol";
import { FILE_SPACE_DEFAULT_BYTES } from "../../preferences/schema.js";
import { emptyIndex, indexStagingRun, readIndex, syncDirectory, writeIndex, type CacheIndex } from "./cache-index.js";
import { MAX_REMEMBERED, rememberedKey, rememberedOf, workspaceDigest, type Remembered } from "./remembered.js";

/** How long a change that costs nothing to lose may wait to be written: "last used", "last given". */
const LATER_MS = 5_000;
const HASH_CHUNK = 1024 * 1024;

/** Bytes that can be read until it is closed. */
export interface OpenFile {
  /** Exactly these bytes, or it throws. */
  read(offset: number, length: number): Promise<Buffer>;
  close(): Promise<void>;
}

/** A file being put together. Closing one that was not kept removes it. */
export interface StagedFile extends OpenFile {
  write(offset: number, bytes: Uint8Array): Promise<void>;
  /**
   * Checks the whole file against its hash and, if it matches, keeps it in the cache. `false`: it
   * does not match, and nothing was kept. `true` says the bytes are right; if they could not be
   * kept (a full disk, a connection forgotten meanwhile) they are still readable until `close`.
   */
  finish(): Promise<boolean>;
}

export interface FileCacheOptions {
  dir: string;
  maxBytes?: number;
  /** Every change on disk runs inside this: the app's writer barrier. */
  write?: <T>(work: () => Promise<T>) => Promise<T>;
  onError?: (message: string, cause: unknown) => void;
}

const HASH = /^[0-9a-f]{64}$/;

async function readExactly(handle: FileHandle, offset: number, length: number): Promise<Buffer> {
  const bytes = Buffer.allocUnsafeSlow(length);
  for (let at = 0; at < length;) {
    const { bytesRead } = await handle.read(bytes, at, length - at, offset + at);
    if (bytesRead === 0) throw new Error("A stored file is shorter than it was");
    at += bytesRead;
  }
  return bytes;
}

/** In chunks with a turn of the event loop between them, so a large file holds nothing up. */
async function hashOf(handle: FileHandle, size: number, stopped: () => boolean): Promise<string> {
  const hash = createHash("sha256");
  for (let at = 0; at < size; at += HASH_CHUNK) {
    if (stopped()) throw new Error("The file was closed");
    hash.update(await readExactly(handle, at, Math.min(HASH_CHUNK, size - at)));
  }
  return hash.digest("hex");
}

export class FileCache {
  private readonly dir: string;
  private maxBytes: number;
  /** Names this run's staging files (`CacheIndex.runs`). */
  private readonly run = randomBytes(16).toString("hex");
  private index: CacheIndex = emptyIndex();
  private loading: Promise<void> | undefined;
  /** One change of the index at a time. */
  private tail: Promise<unknown> = Promise.resolve();
  /** How many readers each cached file has. */
  private readonly pins = new Map<string, number>();
  /** Files that were open when the cache was cleared: each goes when it is closed. */
  private readonly leaving = new Set<string>();
  /** How often the cache was cleared, so nothing being fetched at the time is kept. */
  private clears = 0;
  /** The files being put together: whose, and how large they will be. */
  private readonly staged = new Set<{ holder: string; size: number }>();
  /** Bumped when a connection is forgotten, so nothing it was still fetching is kept for it. */
  private readonly forgotten = new Map<string, number>();
  private laterTimer: NodeJS.Timeout | undefined;
  private closing = false;

  constructor(private readonly options: FileCacheOptions) {
    this.dir = options.dir;
    this.maxBytes = options.maxBytes ?? FILE_SPACE_DEFAULT_BYTES;
  }

  /**
   * The cached file with this hash, checked now and open, or `undefined`. `holder` is the
   * connection the daemon described it on. A file that only other connections brought is not given:
   * that it is not asked for would tell this daemon that the computer has it.
   */
  async open(hash: string, size: number, holder: string): Promise<OpenFile | undefined> {
    await this.ready();
    const entry = this.index.files.get(hash);
    if (!entry || entry.size !== size || !entry.holders.has(holder)) return undefined;
    const since = this.forgetting(holder);
    this.pin(hash);
    let handle: FileHandle | undefined;
    try {
      // Never through a link: the name is the check, so it must be the file itself.
      handle = await open(join(this.dir, hash), constants.O_RDONLY | (constants.O_NOFOLLOW ?? 0));
      const stat = await handle.stat();
      if (!stat.isFile() || stat.size !== size) throw new Error("A cached file has another size");
      if ((await hashOf(handle, size, () => this.closing)) !== hash) throw new Error("A cached file was changed");
    } catch (error) {
      await handle?.close().catch(() => undefined);
      this.unpin(hash);
      if (!this.closing) {
        this.report("A cached file was dropped", error);
        await this.change(async () => {
          if (this.index.files.get(hash) === entry) await this.drop(hash);
        });
      }
      return undefined;
    }
    const opened = this.reader(handle, () => this.unpin(hash));
    // Deleted, or its connection forgotten, while it was being checked.
    if (this.index.files.get(hash) !== entry || this.forgetting(holder) !== since) {
      await opened.close();
      return undefined;
    }
    this.touch(entry);
    return opened;
  }

  /** A new file to put together. Makes room for it first. */
  async stage(hash: string, size: number, holder: string): Promise<StagedFile> {
    if (!HASH.test(hash)) throw new Error("Not a content hash");
    await this.ready();
    const since = this.forgetting(holder);
    const record = { holder, size };
    this.staged.add(record);
    const path = join(this.dir, `${hash}.${this.run}.${randomBytes(16).toString("hex")}.part`);
    let handle: FileHandle;
    try {
      await this.change(() => this.makeRoom());
      handle = await this.guarded(() => open(path, "wx+", 0o600));
    } catch (error) {
      this.staged.delete(record);
      throw error;
    }
    let kept = false;
    let closed = false;
    let finishing: Promise<boolean> | undefined;

    const keep = async () => {
      // Forgotten while it was being fetched: shown to the end, kept for nobody.
      if (this.forgetting(holder) !== since || closed) return;
      const existing = this.index.files.get(hash);
      if (existing) {
        // Another fetch of the same bytes was first. That one was checked; this one goes.
        existing.holders.add(holder);
        this.touch(existing);
        return;
      }
      await handle.sync();
      await rename(path, join(this.dir, hash));
      kept = true;
      this.staged.delete(record);
      this.pin(hash);
      this.index.files.set(hash, { size, used: ++this.index.clock, holders: new Set([holder]) });
      await syncDirectory(this.dir);
      await this.save();
    };

    return {
      read: (offset, length) => readExactly(handle, offset, length),
      write: (offset, bytes) =>
        this.guarded(async () => {
          for (let at = 0; at < bytes.length;)
            at += (await handle.write(bytes, at, bytes.length - at, offset + at)).bytesWritten;
        }),
      finish: () =>
        (finishing ??= (async () => {
          if ((await handle.stat()).size !== size || (await hashOf(handle, size, () => closed)) !== hash) return false;
          await this.change(keep).catch((error: unknown) => this.report("A fetched file was not kept", error));
          return true;
        })()),
      close: async () => {
        if (closed) return;
        closed = true;
        await finishing?.catch(() => undefined);
        await handle.close().catch(() => undefined);
        if (kept) this.unpin(hash);
        else {
          this.staged.delete(record);
          // Only this file, by the name it was made under.
          await this.guarded(() => rm(path, { force: true })).catch((error: unknown) =>
            this.report("An unfinished file was not removed", error),
          );
        }
      },
    };
  }

  /** Whether this connection's file is here, by the index: nothing is read or checked. */
  async holds(hash: string, size: number, holder: string): Promise<boolean> {
    if (this.unused) return false;
    await this.ready();
    return this.kept(hash, size, holder);
  }

  /** The daemon gave this connection the file just now. Remembered only if the file is here. */
  async remember(holder: string, workspaceId: string, view: FileView, checkedAt: number): Promise<void> {
    if (this.unused) return;
    await this.ready();
    const remembered = rememberedOf(holder, workspaceId, view, checkedAt);
    if (!remembered || !this.kept(view.contentHash, view.size, holder)) return;
    const all = this.index.remembered;
    all.set(rememberedKey(holder, view.ref), remembered);
    if (all.size > MAX_REMEMBERED) {
      const [oldest] = [...all].sort(([, a], [, b]) => a.checkedAt - b.checkedAt);
      all.delete(oldest![0]);
    }
    this.later();
  }

  /** What this connection was last given for the record, if that file is here. `workspaceId`: and by that daemon. */
  async recall(
    holder: string,
    ref: FileRef,
    workspaceId: string | undefined,
  ): Promise<{ view: FileView; checkedAt: number; workspace: string } | undefined> {
    if (this.unused) return undefined;
    await this.ready();
    const found = this.index.remembered.get(rememberedKey(holder, ref));
    const entry = found && this.index.files.get(found.hash);
    if (!found || !entry || (workspaceId !== undefined && found.workspace !== workspaceDigest(workspaceId)))
      return undefined;
    const { hash: contentHash, name, mediaType, redacted, checkedAt, workspace } = found;
    return {
      view: { ref, name, mediaType, size: entry.size, contentHash, ...(redacted ? { redacted } : {}) },
      checkedAt,
      workspace,
    };
  }

  /** The daemon no longer gives this connection the record: its file goes, unless another record is the same file. */
  async disown(holder: string, ref: FileRef): Promise<void> {
    if (this.unused) return;
    await this.ready();
    await this.change(async () => {
      const key = rememberedKey(holder, ref);
      const found = this.index.remembered.get(key);
      if (!found) return;
      this.index.remembered.delete(key);
      const entry = this.index.files.get(found.hash);
      const again = [...this.index.remembered.values()].some(
        (other) => other.holder === holder && other.hash === found.hash,
      );
      if (entry && !again && entry.holders.delete(holder) && entry.holders.size === 0)
        await this.drop(found.hash, false);
      await this.save();
    });
  }

  /** This connection's record has a newer version than this one, which goes unless it is remembered for another. */
  async outdated(holder: string, hash: string): Promise<void> {
    if (this.unused) return;
    await this.ready();
    await this.change(async () => {
      const entry = this.index.files.get(hash);
      const again = [...this.index.remembered.values()].some((other) => other.holder === holder && other.hash === hash);
      if (!entry || again || !entry.holders.delete(holder)) return;
      if (entry.holders.size === 0) await this.drop(hash, false);
      await this.save();
    });
  }

  /** The connection reached this daemon: what another one behind it once gave is no longer remembered. */
  async rememberOnly(holder: string, workspaceId: string): Promise<void> {
    if (this.unused) return;
    await this.ready();
    const workspace = workspaceDigest(workspaceId);
    if (this.unremember((remembered) => remembered.holder === holder && remembered.workspace !== workspace))
      await this.change(() => this.save());
  }

  /** How many bytes it takes up on disk now, open and unfinished files included. */
  async usedBytes(): Promise<number> {
    if (this.unused) return 0;
    await this.ready();
    // After every change under way, so an eviction asked for just before is counted.
    return this.change(() => Promise.resolve(this.total()));
  }

  /** Another cap, from now on. A lower one evicts now; what is open goes when it is closed. */
  async setMaxBytes(maxBytes: number): Promise<void> {
    this.maxBytes = maxBytes;
    if (this.unused) return;
    await this.ready();
    await this.change(() => this.makeRoom());
  }

  /** Deletes every file nobody is reading, and each of the others once it is closed. */
  async clear(): Promise<void> {
    this.clears += 1;
    if (this.unused) return;
    await this.ready();
    await this.change(async () => {
      this.index.remembered.clear();
      for (const hash of this.index.files.keys()) this.leaving.add(hash);
      await this.makeRoom();
      await this.save();
    });
  }

  /** A connection is gone, signed out or refused: what only it held is deleted. */
  async forget(holder: string): Promise<void> {
    this.forgotten.set(holder, (this.forgotten.get(holder) ?? 0) + 1);
    if (this.unused) return;
    await this.ready();
    await this.change(async () => {
      let changed = this.unremember((remembered) => remembered.holder === holder);
      for (const [hash, entry] of [...this.index.files]) {
        if (!entry.holders.delete(holder)) continue;
        changed = true;
        if (entry.holders.size === 0) await this.drop(hash, false);
      }
      if (changed) await this.save();
    });
  }

  /** Forgets every connection that is not one of these. */
  async keepOnly(holders: ReadonlySet<string>): Promise<void> {
    if (this.unused) return;
    await this.ready();
    const seen = new Set([...this.staged].map((file) => file.holder));
    for (const entry of this.index.files.values()) for (const holder of entry.holders) seen.add(holder);
    for (const holder of seen) if (!holders.has(holder)) await this.forget(holder);
  }

  /**
   * Quitting: `release` closes every open file, then what is not yet written is. Run it in one
   * `write` slot of its own, since the barrier may refuse new ones before this is done.
   */
  async close(release: () => Promise<unknown> = () => Promise.resolve()): Promise<void> {
    this.closing = true;
    await release();
    if (!this.loading) return;
    await this.loading.catch(() => undefined);
    const dirty = this.laterTimer !== undefined;
    clearTimeout(this.laterTimer);
    this.laterTimer = undefined;
    await this.change(async () => {
      if (this.over) await this.makeRoom();
      else if (dirty) await this.save();
    });
  }

  // ---------------------------------------------------------------------------------- the folder

  /** Nothing was ever kept, so there is nothing to forget and no folder to make for it. */
  private get unused(): boolean {
    return !this.loading && !existsSync(this.dir);
  }

  private ready(): Promise<void> {
    return (this.loading ??= this.guarded(() => this.load()).catch((error: unknown) => {
      this.loading = undefined;
      throw error;
    }));
  }

  /** Reads the index and makes the folder agree with it. */
  private async load(): Promise<void> {
    await mkdir(this.dir, { recursive: true, mode: 0o700 });
    if (process.platform !== "win32") await chmod(this.dir, 0o700);
    const { index, damaged } = await readIndex(this.dir);
    if (damaged) this.report("The file cache's index could not be read, so the cache was emptied", undefined);
    const present = new Set<string>();
    for (const name of await readdir(this.dir)) {
      const path = join(this.dir, name);
      if (HASH.test(name)) {
        const entry = index.files.get(name);
        const stat = await lstat(path);
        if (entry && stat.isFile() && stat.size === entry.size) present.add(name);
        else await rm(path, { force: true }).catch(() => undefined);
        continue;
      }
      // Staging files an earlier run of this app left when it stopped. Any other file stays.
      const run = /^[0-9a-f]{64}\.([0-9a-f]{32})\.[0-9a-f]{32}\.part$/.exec(name)?.[1] ?? indexStagingRun(name);
      if (run && index.runs.includes(run)) await rm(path, { force: true }).catch(() => undefined);
    }
    for (const hash of [...index.files.keys()]) if (!present.has(hash)) index.files.delete(hash);
    index.runs = [this.run];
    this.index = index;
    for (const [key, { hash, holder }] of index.remembered)
      if (!index.files.get(hash)?.holders.has(holder)) index.remembered.delete(key);
    // Before any staging file is made, so a crash leaves none the next run cannot place.
    await writeIndex(this.dir, this.run, index);
    // A lower cap was chosen, or the app stopped with a file open that was not to be kept.
    if (this.over) await this.makeRoom();
  }

  private reader(handle: FileHandle, closed: () => void): OpenFile {
    let done = false;
    return {
      read: (offset, length) => readExactly(handle, offset, length),
      close: async () => {
        if (done) return;
        done = true;
        await handle.close().catch(() => undefined);
        closed();
      },
    };
  }

  private kept(hash: string, size: number, holder: string): boolean {
    const entry = this.index.files.get(hash);
    return entry?.size === size && entry.holders.has(holder) && !this.leaving.has(hash);
  }

  private forgetting(holder: string): number {
    return this.clears + (this.forgotten.get(holder) ?? 0);
  }

  private pin(hash: string): void {
    this.pins.set(hash, (this.pins.get(hash) ?? 0) + 1);
  }

  private unpin(hash: string): void {
    const left = (this.pins.get(hash) ?? 1) - 1;
    if (left > 0) {
      this.pins.set(hash, left);
      return;
    }
    this.pins.delete(hash);
    if (!this.closing && this.over)
      void this.change(() => this.makeRoom()).catch((error: unknown) =>
        this.report("The file cache could not be trimmed", error),
      );
  }

  private total(): number {
    let bytes = 0;
    for (const file of this.staged) bytes += file.size;
    for (const entry of this.index.files.values()) bytes += entry.size;
    return bytes;
  }

  /** With a cap of nothing even an empty file is one too many. */
  private get full(): boolean {
    return this.maxBytes === 0 ? this.index.files.size > 0 : this.total() > this.maxBytes;
  }

  private get over(): boolean {
    return this.full || this.leaving.size > 0;
  }

  private async makeRoom(): Promise<void> {
    const before = this.index.files.size;
    for (const hash of [...this.leaving]) if (!this.pins.has(hash)) await this.drop(hash, false);
    const oldest = [...this.index.files].sort(([, a], [, b]) => a.used - b.used);
    for (const [hash] of oldest) {
      if (!this.full) break;
      if (!this.pins.has(hash)) await this.drop(hash, false);
    }
    if (this.index.files.size !== before) await this.save();
  }

  /** Forgets what connections were given. Whether there was any; saving is the caller's. */
  private unremember(which: (remembered: Remembered) => boolean): boolean {
    const gone = [...this.index.remembered].filter(([, remembered]) => which(remembered));
    for (const [key] of gone) this.index.remembered.delete(key);
    return gone.length > 0;
  }

  /** The file first, then the index: after a crash between them, the index names a file that is not there. */
  private async drop(hash: string, save = true): Promise<void> {
    // One that cannot be deleted now is no longer in the index, so the next run's load deletes it.
    await rm(join(this.dir, hash), { force: true }).catch((error: unknown) =>
      this.report("A cached file was not deleted", error),
    );
    this.index.files.delete(hash);
    this.leaving.delete(hash);
    this.unremember((remembered) => remembered.hash === hash);
    if (save) await this.save();
  }

  private touch(entry: { used: number }): void {
    entry.used = ++this.index.clock;
    this.later();
  }

  private later(): void {
    this.laterTimer ??= setTimeout(() => {
      this.laterTimer = undefined;
      void this.change(() => this.save()).catch((error: unknown) =>
        this.report("The file cache's index was not written", error),
      );
    }, LATER_MS).unref();
  }

  private save(): Promise<void> {
    return writeIndex(this.dir, this.run, this.index);
  }

  /** `work` after every earlier change, whether or not those failed. */
  private change<T>(work: () => Promise<T>): Promise<T> {
    const result = this.tail.then(() => this.guarded(work));
    this.tail = result.catch(() => undefined);
    return result;
  }

  private guarded<T>(work: () => Promise<T>): Promise<T> {
    return this.closing || !this.options.write ? work() : this.options.write(work);
  }

  private report(message: string, cause: unknown): void {
    this.options.onError?.(message, cause);
  }
}
