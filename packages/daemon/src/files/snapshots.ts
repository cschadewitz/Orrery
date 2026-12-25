/**
 * Whole copies of workspace files, kept for the pieces that are read of them (#2539).
 *
 * A file in a workspace may change between two pieces, so a piece is never read from it. The file is
 * copied once, whole, into a private folder of this daemon, and named by the SHA-256 of its bytes.
 * A copy is written under a staging name that is created exclusively (`wx`, mode 0600), flushed to
 * the disk and then renamed to its hash. What is read back is hashed again, so a copy that was
 * changed or cut is not used.
 *
 * This holds bytes by their hash and decides nothing: which ref may be sent which copy is kept
 * beside the ref (`workspace.ts`), and a hash alone gets a caller nothing.
 *
 * At most `maxBytes` are kept, those being written included, the least recently used going first,
 * and each goes `idleMs` after its last use, or `oldIdleMs` once there is a newer version of its file
 * (`old`, #2545). The folder outlives a daemon that was killed, so the next one empties it before it
 * uses it. Only files this module names (a hash, or a staging name) are ever removed. Two daemons
 * over one store share the folder: a copy one of them removes is copied again by the other, or its
 * piece is refused as changed.
 */
import { createHash, randomUUID } from "node:crypto";
import { homedir } from "node:os";
import { chmod, lstat, mkdir, open, readdir, readFile, rename, unlink, type FileHandle } from "node:fs/promises";
import { isAbsolute, join } from "node:path";
import { OrreryError, sha256 } from "@orrery/core";

/** The most the folder holds. Four files of the largest size a daemon sends. */
const MAX_BYTES = 1_073_741_824;
/** How long a copy is kept after it was last used. */
const IDLE_MS = 30 * 60_000;
/**
 * How long one that is not the newest version any more is kept after it was last used: a piece on a
 * slow line and the waits before it is asked for again fit in it.
 */
const OLD_IDLE_MS = 2 * 60_000;
/** How many are kept, whatever their size. */
const MAX_COPIES = 4096;

const COPY = /^[0-9a-f]{64}$/;
const STAGED = /^staged-[0-9a-f-]{36}$/;

/**
 * Where a daemon over `storeDir` keeps its copies: a cache folder of this account, so that neither a
 * backup of the store nor one of the configuration takes them along.
 */
export function workspaceCopiesDir(
  storeDir: string,
  env: Readonly<Record<string, string | undefined>> = process.env,
): string {
  const cache = env["XDG_CACHE_HOME"];
  const base = cache !== undefined && isAbsolute(cache) ? cache : join(homedir(), ".cache");
  return join(base, "orrery", "workspace-files", sha256(storeDir).slice(0, 32));
}

export interface SnapshotOptions {
  maxBytes?: number;
  idleMs?: number;
  oldIdleMs?: number;
}

interface Held {
  size: number;
  usedAt: number;
  /** There is a newer version of the file it is of. */
  old?: boolean;
}

/** A copy being written. Ends with `keep` or `discard`. */
export interface StagedSnapshot {
  write(piece: Uint8Array): Promise<void>;
  /** Drops what was written, to start the copy again. */
  restart(): Promise<void>;
  /** Publishes it under the hash of its bytes, which is returned. */
  keep(): Promise<string>;
  discard(): Promise<void>;
}

export class Snapshots {
  /** By hash, in the order they were last used, oldest first. */
  private readonly held = new Map<string, Held>();
  private bytes = 0;
  private emptied: Promise<void> | undefined;
  private timer: NodeJS.Timeout | undefined;
  private readonly maxBytes: number;
  private readonly idleMs: number;
  private readonly oldIdleMs: number;

  constructor(
    readonly dir: string,
    options: SnapshotOptions = {},
  ) {
    this.maxBytes = options.maxBytes ?? MAX_BYTES;
    this.idleMs = options.idleMs ?? IDLE_MS;
    this.oldIdleMs = Math.min(this.idleMs, options.oldIdleMs ?? OLD_IDLE_MS);
  }

  get heldBytes(): number {
    return this.bytes;
  }

  has(hash: string): boolean {
    return this.held.has(hash);
  }

  /** It is being read, from memory or from here. */
  use(hash: string): void {
    const entry = this.held.get(hash);
    if (!entry) return;
    this.held.delete(hash);
    this.held.set(hash, { ...entry, usedAt: Date.now() });
    this.wait();
  }

  /** There is a newer version of the file it is of, so it goes sooner. Kept anew, it is not old. */
  old(hash: string): void {
    const entry = this.held.get(hash);
    if (!entry) return;
    entry.old = true;
    this.wait();
  }

  /** Nobody can ask for it any more. */
  async drop(hash: string): Promise<void> {
    this.forget(hash);
    await unlink(join(this.dir, hash)).catch(() => undefined);
  }

  /** Removes what an earlier daemon left. Once; every other call here waits for it. */
  empty(): Promise<void> {
    this.emptied ??= (async () => {
      const names = await this.own().then(
        (own) => (own ? readdir(this.dir) : []),
        () => [],
      );
      for (const name of names)
        if (COPY.test(name) || STAGED.test(name)) await unlink(join(this.dir, name)).catch(() => undefined);
    })();
    return this.emptied;
  }

  async stage(): Promise<StagedSnapshot> {
    await this.empty();
    await mkdir(this.dir, { recursive: true, mode: 0o700 });
    if (!(await this.own()))
      throw new OrreryError("INTERNAL", "the folder for copies of workspace files is not private");
    const path = join(this.dir, `staged-${randomUUID()}`);
    const file: FileHandle = await open(path, "wx", 0o600);
    let hash = createHash("sha256");
    let size = 0;
    const end = async () => {
      await file.close();
      this.bytes -= size;
      size = 0;
    };
    return {
      write: async (piece) => {
        await this.makeRoom(piece.length);
        const from = size;
        this.bytes += piece.length;
        size += piece.length;
        hash.update(piece);
        for (let written = 0; written < piece.length;)
          written += (await file.write(piece, written, piece.length - written, from + written)).bytesWritten;
      },
      restart: async () => {
        await file.truncate(0);
        this.bytes -= size;
        size = 0;
        hash = createHash("sha256");
      },
      keep: async () => {
        const name = hash.digest("hex");
        const kept = size;
        try {
          await file.sync();
          await rename(path, join(this.dir, name));
        } catch (error) {
          await unlink(path).catch(() => undefined);
          throw error;
        } finally {
          await end();
        }
        // The same bytes may have been kept before, and are then replaced by themselves.
        this.forget(name);
        this.held.set(name, { size: kept, usedAt: Date.now() });
        this.bytes += kept;
        this.wait();
        return name;
      },
      discard: async () => {
        await end();
        await unlink(path).catch(() => undefined);
      },
    };
  }

  /** The copy of `hash`, or undefined when it is not kept any more or is not those bytes. */
  async read(hash: string): Promise<Buffer | undefined> {
    if (!this.held.has(hash)) return undefined;
    this.use(hash);
    const bytes = await readFile(join(this.dir, hash)).catch(() => undefined);
    if (bytes && sha256(bytes) === hash) return bytes;
    this.forget(hash);
    return undefined;
  }

  /** Whether the folder is there and is a folder of this account that no other may enter. */
  private async own(): Promise<boolean> {
    const stats = await lstat(this.dir).catch((error: NodeJS.ErrnoException) => {
      if (error.code === "ENOENT") return undefined;
      throw error;
    });
    if (!stats?.isDirectory()) return false;
    // Windows has neither: the folder is in the account's own profile there.
    if (process.getuid === undefined) return true;
    if (stats.uid !== process.getuid()) return false;
    if ((stats.mode & 0o077) !== 0) await chmod(this.dir, 0o700);
    return true;
  }

  private forget(hash: string): void {
    const entry = this.held.get(hash);
    if (!entry) return;
    this.held.delete(hash);
    this.bytes -= entry.size;
  }

  /** Lets the least recently used go until `size` more bytes fit. */
  private async makeRoom(size: number): Promise<void> {
    for (const oldest of this.held.keys()) {
      if (this.bytes + size <= this.maxBytes && this.held.size < MAX_COPIES) return;
      await this.drop(oldest);
    }
    if (this.bytes + size > this.maxBytes)
      throw new OrreryError("RUN_STATE", "too many workspace files are being copied at once; try again");
  }

  /** Wakes when the first copy has been left alone for long enough. */
  private wait(): void {
    clearTimeout(this.timer);
    if (this.held.size === 0) return;
    const until = ({ usedAt, old }: Held) => usedAt + (old ? this.oldIdleMs : this.idleMs);
    let first = Infinity;
    for (const entry of this.held.values()) first = Math.min(first, until(entry));
    this.timer = setTimeout(
      () => {
        const now = Date.now();
        const idle = [...this.held].filter(([, entry]) => until(entry) <= now).map(([hash]) => hash);
        void Promise.all(idle.map((hash) => this.drop(hash))).then(() => this.wait());
      },
      Math.max(1, first - Date.now()),
    );
    this.timer.unref();
  }
}
