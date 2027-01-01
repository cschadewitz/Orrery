/**
 * The trackers a workspace reads (#349, incubating flag `planning-trackers`; ADR 0018): one file per
 * source, `<store>/trackers/<id>.json`, holding its links, its reading position and whether it is on.
 *
 * - **One write.** Links and position are replaced together: a temporary file is synced and renamed
 *   over the old one, so a crash leaves the state before or after a save and never between.
 * - **Revisioned.** A save names the revision it was read at and is refused with `REVISION_STALE`
 *   when another process saved since. So turning a source off stops a sync that is under way. It
 *   names the record's `creation` too, so a sync begun before a source was removed and added again
 *   cannot write over the new one.
 * - **One slug, one item.** A save that would give a new item a slug another source uses is refused
 *   the same way. Read again and the slug is taken.
 * - **Fail closed.** A file that does not parse is refused (`CONFIG_INVALID`) and left as it is,
 *   because making its links again could give items new slugs. Other sources are other files.
 * - **Private.** The files hold issue text and are the owner's only (0600). They hold no token.
 *
 * Files on every backend, in a directory an older Orrery never opens. With the flag off every call
 * is refused before any I/O, and a read never creates the directory.
 */
import { randomUUID } from "node:crypto";
import { mkdir, open, readdir, readFile, rm } from "node:fs/promises";
import { join } from "node:path";
import {
  featureEnabled,
  OrreryError,
  TRACKERS_FLAG,
  TrackerSourceRecordSchema,
  type FeatureContext,
  type TrackerSourceRecord,
} from "@orrery/core";
import { replaceFile, syncDirectory } from "./durable-file.js";
import { withFileLock } from "./file-lock.js";

/** The directory under a store root that holds tracker sources. */
export const TRACKER_SOURCES_DIR = "trackers";

const FILE = /^(trk-[0-9a-f]{16})\.json$/;

/** Exactly one state of one added source. */
type TrackerSourceVersion = Pick<TrackerSourceRecord, "id" | "name" | "creation" | "revision">;

export class FileTrackerSourceStore {
  private readonly dir: string;
  private readonly features: FeatureContext;

  constructor(dir: string, options: { /** Where the flag is read from. */ features?: FeatureContext } = {}) {
    this.dir = join(dir, TRACKER_SOURCES_DIR);
    this.features = options.features ?? {};
  }

  /** Every source, by id. One damaged file fails the call. */
  async list(): Promise<TrackerSourceRecord[]> {
    this.check();
    let names: string[];
    try {
      names = await readdir(this.dir);
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code === "ENOENT") return [];
      throw error;
    }
    const ids = names.flatMap((name) => FILE.exec(name)?.[1] ?? []).sort();
    const records = await Promise.all(ids.map((id) => this.read(id)));
    return records.filter((record) => record !== undefined);
  }

  async get(id: string): Promise<TrackerSourceRecord | undefined> {
    this.check();
    return FILE.test(`${id}.json`) ? this.read(id) : undefined;
  }

  /** Add a source, as a new creation at revision 1. Refused when it is already here. */
  async create(record: Omit<TrackerSourceRecord, "creation" | "revision">): Promise<TrackerSourceRecord> {
    return this.locked(async (stillHeld) => {
      if (await this.read(record.id))
        throw new OrreryError("CONFIG_INVALID", `${record.name} is already added, as ${record.id}`);
      return this.write({ ...record, creation: randomUUID(), revision: 1 }, stillHeld);
    });
  }

  /** Replace the record that was read at `record.creation` and `record.revision`. Answers with it at the next revision. */
  async save(record: TrackerSourceRecord): Promise<TrackerSourceRecord> {
    return this.locked(async (stillHeld) => {
      const current = await this.current(record);
      const held = new Set(current.mappings.map((mapping) => mapping.slug));
      const added = new Set(record.mappings.map((mapping) => mapping.slug).filter((slug) => !held.has(slug)));
      if (added.size > 0)
        for (const other of await this.list())
          if (other.id !== record.id && other.mappings.some((mapping) => added.has(mapping.slug)))
            throw this.stale(record, "another source took a slug it was about to use");
      return this.write({ ...record, revision: current.revision + 1 }, stillHeld);
    });
  }

  /** Forget the source and its links. */
  async remove(record: TrackerSourceVersion): Promise<void> {
    await this.locked(async (stillHeld) => {
      await this.current(record);
      await stillHeld();
      await rm(this.file(record.id));
      await syncDirectory(this.dir);
    });
  }

  /**
   * Run `fn` while no other process changes a source or is in here. For work that follows from what a
   * source holds; it must not save, create or remove one itself.
   */
  async exclusively<T>(fn: () => Promise<T>): Promise<T> {
    return this.locked(fn);
  }

  private file(id: string): string {
    return join(this.dir, `${id}.json`);
  }

  private check(): void {
    if (!featureEnabled(TRACKERS_FLAG, this.features))
      throw new OrreryError("NOT_SUPPORTED", "trackers are off (incubating flag `planning-trackers`)");
  }

  private async locked<T>(fn: (stillHeld: () => Promise<void>) => Promise<T>): Promise<T> {
    this.check();
    await mkdir(this.dir, { recursive: true, mode: 0o700 });
    return withFileLock(join(this.dir, ".lock"), fn);
  }

  private stale(record: Pick<TrackerSourceRecord, "id" | "name">, why: string): OrreryError {
    return new OrreryError("REVISION_STALE", `${record.name} (${record.id}) was not saved: ${why}. Try again.`);
  }

  private async current(record: TrackerSourceVersion): Promise<TrackerSourceRecord> {
    const current = await this.read(record.id);
    if (!current) throw this.stale(record, "it was removed meanwhile");
    if (current.creation !== record.creation) throw this.stale(record, "it was removed and added again meanwhile");
    if (current.revision !== record.revision) throw this.stale(record, "it was changed meanwhile");
    return current;
  }

  private async read(id: string): Promise<TrackerSourceRecord | undefined> {
    let text: string;
    try {
      text = await readFile(this.file(id), "utf8");
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code === "ENOENT") return undefined;
      throw error;
    }
    let value: unknown;
    try {
      value = JSON.parse(text);
    } catch {
      value = undefined;
    }
    const parsed = TrackerSourceRecordSchema.safeParse(value);
    if (!parsed.success || parsed.data.id !== id)
      throw new OrreryError(
        "CONFIG_INVALID",
        `${this.file(id)} is not a tracker source this version can read. It was left as it is: restore it from a backup.`,
      );
    return parsed.data;
  }

  private async write(record: TrackerSourceRecord, stillHeld: () => Promise<void>): Promise<TrackerSourceRecord> {
    const checked = TrackerSourceRecordSchema.parse(record);
    const target = this.file(checked.id);
    const temporary = `${target}.${process.pid}.${randomUUID()}.tmp`;
    try {
      const handle = await open(temporary, "wx", 0o600);
      try {
        await handle.writeFile(`${JSON.stringify(checked)}\n`);
        await handle.sync();
      } finally {
        await handle.close();
      }
      await stillHeld();
      await replaceFile(temporary, target);
    } catch (error) {
      await rm(temporary, { force: true });
      if (error instanceof OrreryError) throw error;
      throw new OrreryError("STORE_WRITE", `${checked.name} could not be saved`, undefined, { cause: error });
    }
    await syncDirectory(this.dir);
    return checked;
  }
}
