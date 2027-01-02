/**
 * What the file cache remembers beside the files themselves (#2537): how large each one is, when
 * it was last used, which connections it was read through, and which record of a run a connection
 * was last given it for (`remembered.ts`, #2546). One JSON file, read whole and written whole,
 * staged beside itself and renamed into place, so a file and what is remembered about it always
 * go together.
 *
 * The index is what lets a removed connection take its files with it, so a file it does not name
 * is nobody's and is deleted, and an index that cannot be read names nothing: the cache starts
 * empty rather than keeping files it can no longer account for. So it does after version 1, which
 * named a connection as a holder when it had only named the file's hash.
 */
import { open, readFile, rename, rm } from "node:fs/promises";
import { randomBytes } from "node:crypto";
import { join } from "node:path";
import { FileContentHashSchema } from "@orrery/protocol";
import { z } from "zod";
import { MAX_REMEMBERED, RememberedSchema, type Remembered } from "./remembered.js";

export const INDEX_FILE = "index.json";

export interface IndexEntry {
  size: number;
  /** The index's clock when the file was last opened: larger is more recent. No wall clock. */
  used: number;
  /** The connections that brought this file (`holders.ts`). Never empty. */
  holders: Set<string>;
}

export interface CacheIndex {
  clock: number;
  /**
   * The app runs that may have left staging files behind. Each run's staging files carry its
   * random id, and it writes the id here before it makes any, so the next run can remove exactly
   * those and no other file.
   */
  runs: string[];
  files: Map<string, IndexEntry>;
  /** By connection and record (`rememberedKey`). Each one's file is in `files`, held by its connection. */
  remembered: Map<string, Remembered>;
}

const IndexSchema = z.strictObject({
  version: z.union([z.literal(1), z.literal(2)]),
  clock: z.number().int().nonnegative(),
  runs: z.array(z.string().regex(/^[0-9a-f]{32}$/)).max(1_000),
  files: z.array(
    z.strictObject({
      hash: FileContentHashSchema,
      size: z.number().int().nonnegative(),
      used: z.number().int().nonnegative(),
      holders: z.array(z.string().min(1)).min(1),
    }),
  ),
  /** Absent in an index from before #2546, which remembered none. */
  remembered: z
    .array(z.tuple([z.string(), RememberedSchema]))
    .max(MAX_REMEMBERED)
    .default([]),
});

export function emptyIndex(): CacheIndex {
  return { clock: 0, runs: [], files: new Map(), remembered: new Map() };
}

/** The index as it was last written; `damaged` when there is one that cannot be read. */
export async function readIndex(dir: string): Promise<{ index: CacheIndex; damaged: boolean }> {
  let text: string;
  try {
    text = await readFile(join(dir, INDEX_FILE), "utf8");
  } catch (error) {
    return { index: emptyIndex(), damaged: (error as NodeJS.ErrnoException).code !== "ENOENT" };
  }
  try {
    const { version, clock, runs, files, remembered } = IndexSchema.parse(JSON.parse(text));
    if (version === 1) return { index: { ...emptyIndex(), runs }, damaged: false };
    return {
      index: {
        clock,
        runs,
        files: new Map(files.map(({ hash, size, used, holders }) => [hash, { size, used, holders: new Set(holders) }])),
        remembered: new Map(remembered),
      },
      damaged: false,
    };
  } catch {
    return { index: emptyIndex(), damaged: true };
  }
}

/** Whether `name` is an index staging file, and of which run. */
export function indexStagingRun(name: string): string | undefined {
  return /^index\.json\.([0-9a-f]{32})\.[0-9a-f]{32}\.tmp$/.exec(name)?.[1];
}

export async function writeIndex(dir: string, run: string, index: CacheIndex): Promise<void> {
  const staging = join(dir, `${INDEX_FILE}.${run}.${randomBytes(16).toString("hex")}.tmp`);
  const handle = await open(staging, "wx", 0o600);
  try {
    try {
      await handle.writeFile(
        JSON.stringify({
          version: 2,
          clock: index.clock,
          runs: index.runs,
          files: [...index.files].map(([hash, { size, used, holders }]) => ({
            hash,
            size,
            used,
            holders: [...holders],
          })),
          remembered: [...index.remembered],
        }),
      );
      await handle.sync();
    } finally {
      await handle.close();
    }
    await rename(staging, join(dir, INDEX_FILE));
  } catch (error) {
    await rm(staging, { force: true }).catch(() => undefined);
    throw error;
  }
  await syncDirectory(dir);
}

/** Makes a rename durable. Windows cannot open a directory with node:fs; the file is flushed there too. */
export async function syncDirectory(dir: string): Promise<void> {
  if (process.platform === "win32") return;
  const handle = await open(dir, "r");
  try {
    await handle.sync();
  } finally {
    await handle.close();
  }
}
