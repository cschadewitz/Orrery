/**
 * Bodies made ready to send, held for the next piece (#2534).
 *
 * A 256 MiB file is 256 calls, and reading, hashing and redacting it for each would take minutes. So
 * a prepared body is kept in memory for a short while. What it was prepared from is its `revision`,
 * and a caller always brings the revision as it is now: a body prepared from anything else is not
 * found, and is dropped as soon as the current one is ready. This holds bytes and decides nothing:
 * who may have them is settled on every call, before it is asked.
 *
 * At most `maxBytes` are held, the least recently used going first, and all of them go after
 * `idleMs` without a call. One body is prepared at a time, so a burst of calls for large files adds
 * one of them to that and not all. Two files that do not fit together are prepared again each time
 * a caller turns from one to the other.
 */
import { FILE_MAX_BYTES, type FileOmitted } from "@orrery/protocol";

/** How many are held at most, whatever their size: an omitted one is held too, and has no bytes. */
const MAX_ENTRIES = 256;

/** What a file is sent as, or why it is not. */
export type Prepared =
  /** `name` and `stored` (which file held the bytes) are set where the read that found the bytes found them. */
  | {
      bytes: Buffer;
      contentHash: string;
      mediaType: string;
      name?: string;
      stored?: string | undefined;
      redacted?: true;
    }
  | { omitted: FileOmitted };

export class PreparedBodies {
  /** In the order they were last used, oldest first. */
  private readonly held = new Map<string, { revision: string; prepared: Prepared }>();
  private bytes = 0;
  private turn: Promise<unknown> = Promise.resolve();
  private idle: NodeJS.Timeout | undefined;

  constructor(
    private readonly maxBytes = FILE_MAX_BYTES,
    private readonly idleMs = 60_000,
  ) {}

  get heldBytes(): number {
    return this.bytes;
  }

  /** The body of `key` at `revision`: the one held, else the one `prepare` makes. */
  async get(key: string, revision: string, prepare: () => Promise<Prepared>): Promise<Prepared> {
    const held = this.use(key, revision);
    if (held) return held;
    const made = this.turn.then(async () => {
      // Another call may have prepared it while this one waited its turn.
      const ready = this.use(key, revision);
      if (ready) return ready;
      const prepared = await prepare();
      this.hold(key, revision, prepared);
      return prepared;
    });
    // Its end and not its result, which would keep a body here after it was let go.
    this.turn = made.then(
      () => undefined,
      () => undefined,
    );
    return made;
  }

  private use(key: string, revision: string): Prepared | undefined {
    const entry = this.held.get(key);
    if (entry?.revision !== revision) return undefined;
    this.held.delete(key);
    this.held.set(key, entry);
    this.wait();
    return entry.prepared;
  }

  private hold(key: string, revision: string, prepared: Prepared): void {
    this.drop(key);
    // Bytes that are gone may come back (a restored store), so that is asked again each time.
    if ("omitted" in prepared && prepared.omitted.reason === "gone") return;
    const size = "bytes" in prepared ? prepared.bytes.length : 0;
    if (size > this.maxBytes) return;
    this.held.set(key, { revision, prepared });
    this.bytes += size;
    for (const oldest of this.held.keys()) {
      if (this.bytes <= this.maxBytes && this.held.size <= MAX_ENTRIES) break;
      this.drop(oldest);
    }
    this.wait();
  }

  /** Let go of the body of `key`: what it was prepared from is no longer there. */
  forget(key: string): void {
    this.drop(key);
  }

  private drop(key: string): void {
    const entry = this.held.get(key);
    if (!entry) return;
    this.held.delete(key);
    if ("bytes" in entry.prepared) this.bytes -= entry.prepared.bytes.length;
  }

  private wait(): void {
    clearTimeout(this.idle);
    this.idle = setTimeout(() => {
      this.held.clear();
      this.bytes = 0;
    }, this.idleMs);
    this.idle.unref();
  }
}
