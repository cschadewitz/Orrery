/**
 * Two small durable records the feedback dispatcher's daemon keeps (#2152; #1852, experimental flag
 * `feedback-triggers`):
 *
 * - **The lane fence counter.** One document (`dispatch`) holding the last fence a holding of the
 *   `feedback-dispatch` lease took. Each new holding takes the next one by compare-and-swap, under
 *   that lease (the caller's `withOwnership`), so fences only grow and a daemon that lost the lease
 *   writes no lane its successor wrote (`FeedbackLaneStore` refuses a lower fence).
 * - **The effect tag key.** 32 random bytes that tag Orrery's own comments (`tagComment` in
 *   @orrery/engine), created once and kept: written and synced aside, then linked into place,
 *   which fails if another process published one first (its key is then read). A file of any other
 *   length is refused rather than replaced, since a changed key would stop Orrery recognising its
 *   own comments.
 */
import { randomBytes } from "node:crypto";
import { link, mkdir, open, readFile, unlink } from "node:fs/promises";
import { join } from "node:path";
import { z } from "zod";
import { OrreryError } from "@orrery/core";
import { syncDirectory } from "./durable-file.js";
import type { VersionedDocumentStore } from "./store-contracts.js";

/** The lane fence counter's document. */
export const StoredFeedbackFenceSchema = z.strictObject({
  id: z.literal("dispatch"),
  fence: z.number().int().positive(),
});
export type StoredFeedbackFence = z.infer<typeof StoredFeedbackFenceSchema>;

/**
 * Take the next lane fence: one more than the last taken. Call under the dispatch lease. A
 * counter another writer moved in between is `REVISION_STALE`, and nothing is taken.
 */
export async function nextFeedbackFence(store: VersionedDocumentStore<StoredFeedbackFence>): Promise<number> {
  const current = await store.getVersioned("dispatch");
  const fence = (current?.doc.fence ?? 0) + 1;
  const written = await store.putIfVersion({ id: "dispatch", fence }, current ? current.version : null);
  if (!written.ok)
    throw new OrreryError("REVISION_STALE", "the feedback lane fence moved while it was taken", { reason: "moved" });
  return fence;
}

export const FEEDBACK_EFFECT_KEY_FILE = "feedback-effect-key";
const KEY_BYTES = 32;

/** The effect tag key in `dir` (the daemon's auth directory), created on first use. */
export async function feedbackEffectKey(dir: string): Promise<Uint8Array> {
  const path = join(dir, FEEDBACK_EFFECT_KEY_FILE);
  const read = async () => {
    const key = await readFile(path);
    if (key.length !== KEY_BYTES)
      throw new OrreryError("CONFIG_INVALID", `${FEEDBACK_EFFECT_KEY_FILE} is not a ${KEY_BYTES}-byte key`);
    return new Uint8Array(key);
  };
  try {
    return await read();
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code !== "ENOENT") throw error;
  }
  await mkdir(dir, { recursive: true, mode: 0o700 });
  const aside = join(dir, `.${FEEDBACK_EFFECT_KEY_FILE}.${process.pid}.${randomBytes(6).toString("hex")}`);
  try {
    const handle = await open(aside, "wx", 0o600);
    try {
      await handle.writeFile(randomBytes(KEY_BYTES));
      await handle.sync();
    } finally {
      await handle.close();
    }
    await link(aside, path).catch((error: NodeJS.ErrnoException) => {
      if (error.code !== "EEXIST") throw error;
    });
    await syncDirectory(dir);
  } finally {
    await unlink(aside).catch(() => undefined);
  }
  return read();
}
