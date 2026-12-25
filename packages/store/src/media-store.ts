/**
 * MediaStore - the bytes of the pictures and recordings agents returned (#2536), by their SHA-256,
 * in `<store>/media/`. The same bytes are kept once, whichever runs returned them. What they are
 * and whose they are is in the event logs that name them (`AgentMedia` on `agent.update`), and only
 * there: this store answers a hash, so a caller must first find the hash in a log it may read.
 *
 * `put` resolves once the bytes are durable, so an event appended after it never names bytes that
 * a crash lost. A crash between the two leaves bytes no log names: `collectUnnamedMedia` removes
 * them. The lock per hash is between those two: a `put` of bytes the collector is about to remove
 * either finds them gone and writes them again, or marks them as just stored and they stay.
 */
import { randomUUID } from "node:crypto";
import { mkdir, open, readdir, readFile, stat, unlink } from "node:fs/promises";
import { dirname, join } from "node:path";
import { OrreryError, sha256 } from "@orrery/core";
import { bodyIdentity } from "./body-identity.js";
import { replaceFile, syncDirectory } from "./durable-file.js";
import type { EventStore } from "./event-store.js";
import { withFileLock } from "./file-lock.js";

export interface MediaStore {
  /** Keep `bytes` durably and return their hash. Bytes already kept are not written again. */
  put(bytes: Uint8Array): Promise<string>;
  /** The bytes with this hash, checked against it; undefined when they are missing or damaged. */
  read(contentHash: string): Promise<Uint8Array | undefined>;
  /** What tells the file that holds these bytes now from any other, without reading it (`bodyIdentity`). */
  identity(contentHash: string): Promise<string | undefined>;
  /** The hashes of all bytes kept. */
  list(): Promise<string[]>;
  /** Remove the bytes unless they were put at or after `since` (epoch ms); whether they were removed. */
  remove(contentHash: string, since: number): Promise<boolean>;
}

/** The folder in a store that holds the bytes. */
const MEDIA_DIR = "media";
/** Never use anything else from a log as a path. */
const HASH = /^[a-f0-9]{64}$/;
/** A step waits for its picture to be stored, so not for the default minute. */
const LOCK_TIMEOUT_MS = 10_000;

const absent = (error: unknown): undefined => {
  if ((error as NodeJS.ErrnoException).code === "ENOENT") return undefined;
  throw error;
};

export class FileMediaStore implements MediaStore {
  private readonly dir: string;
  constructor(storeDir: string) {
    this.dir = join(storeDir, MEDIA_DIR);
  }

  async put(bytes: Uint8Array): Promise<string> {
    const contentHash = sha256(bytes);
    await mkdir(this.dir, { recursive: true, mode: 0o700 });
    await this.locked(contentHash, async (stillHeld) => {
      if (!(await this.renew(contentHash))) await this.publish(contentHash, bytes, stillHeld);
      // Also for bytes that were there: whoever wrote them may have crashed before this.
      await syncDirectory(this.dir);
      await syncDirectory(dirname(this.dir));
    });
    return contentHash;
  }

  async read(contentHash: string): Promise<Uint8Array | undefined> {
    if (!HASH.test(contentHash)) return undefined;
    const bytes = await readFile(join(this.dir, contentHash)).catch(absent);
    return bytes && sha256(bytes) === contentHash ? bytes : undefined;
  }

  async identity(contentHash: string): Promise<string | undefined> {
    return HASH.test(contentHash) ? bodyIdentity(join(this.dir, contentHash)) : undefined;
  }

  async list(): Promise<string[]> {
    return ((await readdir(this.dir).catch(absent)) ?? []).filter((name) => HASH.test(name)).sort();
  }

  async remove(contentHash: string, since: number): Promise<boolean> {
    if (!HASH.test(contentHash)) return false;
    const file = join(this.dir, contentHash);
    if (!(await stat(file).catch(absent))) return false;
    return this.locked(contentHash, async (stillHeld) => {
      const found = await stat(file).catch(absent);
      if (!found || found.mtimeMs >= since) return false;
      await stillHeld();
      await unlink(file);
      return true;
    });
  }

  private locked<T>(contentHash: string, fn: (stillHeld: () => Promise<void>) => Promise<T>): Promise<T> {
    return withFileLock(join(this.dir, `${contentHash}.lock`), fn, { timeoutMs: LOCK_TIMEOUT_MS });
  }

  /** Mark bytes that are already here, whole, as just stored; false when they are not. */
  private async renew(contentHash: string): Promise<boolean> {
    const handle = await open(join(this.dir, contentHash), "r+").catch(absent);
    if (!handle) return false;
    try {
      if (sha256(await handle.readFile()) !== contentHash) return false;
      const now = new Date();
      await handle.utimes(now, now);
      await handle.sync();
      return true;
    } finally {
      await handle.close();
    }
  }

  /** Only whole, synced bytes get the hash's name. This replaces a damaged file of that name. */
  private async publish(contentHash: string, bytes: Uint8Array, stillHeld: () => Promise<void>): Promise<void> {
    const staged = join(this.dir, `.${contentHash}.${randomUUID()}.tmp`);
    const handle = await open(staged, "wx", 0o600);
    try {
      try {
        await handle.writeFile(bytes);
        await handle.sync();
      } finally {
        await handle.close();
      }
      await stillHeld();
      await replaceFile(staged, join(this.dir, contentHash));
    } catch (error) {
      // Only the staging file made here; another's may still be in use.
      await unlink(staged).catch(() => undefined);
      throw error;
    }
  }
}

export class InMemoryMediaStore implements MediaStore {
  private readonly kept = new Map<string, { bytes: Uint8Array; at: number }>();

  async put(bytes: Uint8Array): Promise<string> {
    const contentHash = sha256(bytes);
    this.kept.set(contentHash, { bytes: this.kept.get(contentHash)?.bytes ?? Uint8Array.from(bytes), at: Date.now() });
    return contentHash;
  }
  async read(contentHash: string): Promise<Uint8Array | undefined> {
    const found = this.kept.get(contentHash);
    return found && Uint8Array.from(found.bytes);
  }
  async identity(contentHash: string): Promise<string | undefined> {
    return this.kept.has(contentHash) ? contentHash : undefined;
  }
  async list(): Promise<string[]> {
    return [...this.kept.keys()].sort();
  }
  async remove(contentHash: string, since: number): Promise<boolean> {
    const found = this.kept.get(contentHash);
    return found !== undefined && found.at < since && this.kept.delete(contentHash);
  }
}

/** How long bytes no log names are left alone: the event that names them may still be on its way. */
export const MEDIA_GRACE_MS = 24 * 60 * 60 * 1000;

/**
 * Remove the bytes that no run's log names, after runs were removed or a crash left some behind,
 * and return their hashes. Bytes that several runs name stay until the last of those logs is gone.
 * Bytes stored in the last day stay whatever the logs say. If a log has a gap, nothing is removed and
 * this throws: what the missing part names is not known.
 *
 * **Not ready to be called.** Nothing calls it yet. A JSONL log whose last records are damaged reads
 * as a shorter log without a gap, so what those records name would be removed. It needs a strict
 * read of the log first, with a test of that case.
 */
export async function collectUnnamedMedia(
  stores: { events: Pick<EventStore, "listRuns" | "read">; media: MediaStore },
  now: number = Date.now(),
): Promise<string[]> {
  const kept = await stores.media.list();
  if (!kept.length) return [];
  const named = new Set<string>();
  for (const runId of await stores.events.listRuns()) {
    const events = await stores.events.read(runId);
    if (events.some((event, i) => event.seq !== i))
      throw new OrreryError("RUN_STATE", `The log of run ${runId} has a gap, so no stored media was removed`, {
        runId,
      });
    for (const event of events)
      if (event.type === "agent.update") for (const m of event.payload.update.media ?? []) named.add(m.contentHash);
  }
  const removed: string[] = [];
  for (const contentHash of kept)
    if (!named.has(contentHash) && (await stores.media.remove(contentHash, now - MEDIA_GRACE_MS)))
      removed.push(contentHash);
  return removed;
}
