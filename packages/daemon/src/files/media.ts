/**
 * A picture or recording an agent returned, as a file (#2536): found by the run whose log names it.
 *
 * It is not text, so a value the run protects cannot be taken out of it. It was searched when it was
 * kept, and is searched again here, for a value the run learned later. What is protected is read on
 * every call, as for an artifact (`artifact.ts`), and the log is read again only when a body is
 * prepared: an event never changes, so what it named stays named. The held body is used only while
 * the store has the same file it was read from.
 */
import { AGENT_MEDIA_ID, sha256 } from "@orrery/core";
import { protectedNeedles, redactExecutionValue, type ExecutionStore } from "@orrery/store";
import { mediaNotFound } from "../auth/errors.js";
import { readRunMedia } from "../run-media.js";
import type { FileResolver } from "./model.js";
import { safeFileName } from "./name.js";
import type { PreparedBodies } from "./prepared-bodies.js";
import { holdsProtected } from "./protected-bytes.js";

export interface MediaFileSource {
  /** Read on each call, like every other read of the read model. */
  stores(): Parameters<typeof readRunMedia>[0] & { execution: Pick<ExecutionStore, "getInputs"> };
  /** The check before any read of a run's files; it throws when the run's history may not be read. */
  requireReadable(runId: string): Promise<void>;
  prepared: PreparedBodies;
}

export function mediaFiles(source: MediaFileSource): FileResolver<"media"> {
  return async (ref, { beforePrepare }) => {
    const { runId, mediaId } = ref;
    // Both come from a client, and the first becomes a file name in the store.
    if (!/^[A-Za-z0-9_-]{1,128}$/.test(runId) || !AGENT_MEDIA_ID.test(mediaId)) throw mediaNotFound(ref);
    const stores = source.stores();
    await source.requireReadable(runId);

    const whatIsProtected = async () => {
      const inputs = await stores.execution.getInputs(runId);
      const needles = protectedNeedles(inputs?.secrets ?? []).filter((needle) => needle !== "");
      return { needles, revision: sha256(JSON.stringify([...needles].sort())) };
    };
    const key = `media:${runId}:${mediaId}`;
    let current = await whatIsProtected();
    for (;;) {
      const { needles, revision } = current;
      const body = await source.prepared.get(key, revision, async () => {
        beforePrepare?.();
        const media = await readRunMedia(stores, runId, mediaId);
        if (!media) throw mediaNotFound(ref);
        const stored = media.stored;
        if (!media.bytes)
          return { omitted: { reason: "gone", detail: "the store no longer has this picture or recording whole" } };
        const bytes = Buffer.from(media.bytes.buffer, media.bytes.byteOffset, media.bytes.byteLength);
        if (await holdsProtected(bytes, needles))
          return {
            omitted: { reason: "protected", detail: "this picture or recording holds a value its run protects" },
          };
        return { bytes, contentHash: media.contentHash, mediaType: media.mediaType, name: media.name, stored };
      });
      // A value may have been added while the body was prepared.
      current = await whatIsProtected();
      if (current.revision !== revision) continue;
      if ("omitted" in body) return { omitted: body.omitted };
      const { bytes, contentHash, mediaType, stored } = body;
      if ((await stores.media?.identity(contentHash)) !== stored) {
        source.prepared.forget(key);
        continue;
      }
      return {
        file: {
          name: safeFileName({ name: body.name ?? "", mediaType }, (text) => redactExecutionValue(text, needles)),
          mediaType,
          size: bytes.length,
          contentHash,
          read: (offset, length) => bytes.subarray(offset, offset + length),
        },
      };
    }
  };
}
