/**
 * Keeps the pictures and audio a run's agents returned (#2536, incubating flag `remote-files`):
 * checks each against the limits and the run's protected values, stores its bytes, and answers what
 * the `agent.update` that held them says of them. The bytes are durable before this answers, so an
 * event that names them never outlives them. An item that cannot be kept is listed as left out with
 * the reason, and the step goes on: nothing here rejects.
 */
import {
  AGENT_MEDIA_ITEM_MAX_BYTES,
  AGENT_MEDIA_PER_UPDATE,
  AGENT_MEDIA_RUN_MAX_BYTES,
  checkedMediaType,
  describeError,
  newId,
  sha256,
  type AgentMedia,
  type AgentMediaOmitted,
  type AgentMediaOmittedReason,
  type AgentUpdateSummary,
  type Clock,
} from "@orrery/core";
import type { AgentMediaItem, RemoteMediaItem } from "@orrery/agents";
import type { MediaStore } from "@orrery/store";
import type { RunContext } from "./run-context.js";

/** What an update says of the media it held. */
export type KeptMedia = Pick<AgentUpdateSummary, "media" | "mediaOmitted">;

const MIB = 1024 * 1024;
/** The longest base64 text whose bytes can be within the limit. */
const ITEM_MAX_CHARS = Math.ceil(AGENT_MEDIA_ITEM_MAX_BYTES / 3) * 4;

const WHY: Record<Exclude<AgentMediaOmittedReason, "tooMany" | "notCopied">, string> = {
  tooLarge: `it is larger than ${AGENT_MEDIA_ITEM_MAX_BYTES / MIB} MiB`,
  runLimit: `a run keeps at most ${AGENT_MEDIA_RUN_MAX_BYTES / MIB} MiB of pictures and audio`,
  malformed: "it was not valid base64",
  protected: "it holds a value this run protects",
  notStored: "it could not be stored",
};

/** Why one was not kept: a reason of `WHY`, or what the item itself said. */
type Left = keyof typeof WHY | AgentMediaOmitted;

/** The bytes `data` encodes, or undefined when it is empty or not plain, padded base64. */
function decoded(data: string): Buffer | undefined {
  const bytes = Buffer.from(data, "base64");
  return bytes.length && bytes.toString("base64") === data ? bytes : undefined;
}

/** The function that keeps media for `run`. Every step of the run counts against the same limit. */
export function runMediaKeeper(
  run: RunContext,
  store: MediaStore,
  clock: Clock,
): (items: readonly (AgentMediaItem | RemoteMediaItem)[]) => Promise<KeptMedia> {
  const keep = async (item: AgentMediaItem | RemoteMediaItem): Promise<AgentMedia | Left> => {
    let bytes: Buffer | undefined;
    if ("fetch" in item) {
      const fetched = await item.fetch();
      if (!(fetched instanceof Uint8Array)) return fetched;
      bytes = Buffer.from(fetched.buffer, fetched.byteOffset, fetched.byteLength);
    } else {
      if (item.data.length > ITEM_MAX_CHARS) return "tooLarge";
      bytes = decoded(item.data);
    }
    if (!bytes?.length) return "malformed";
    if (bytes.length > AGENT_MEDIA_ITEM_MAX_BYTES) return "tooLarge";
    if (run.holdsProtectedBytes(bytes)) return "protected";
    const contentHash = sha256(bytes);
    // Steps that return the same bytes at the same time share one write. So the space it took in the
    // limit is given back only when no write of those bytes can still succeed.
    let write = run.mediaWrites.get(contentHash);
    if (!write) {
      // Counted before the write, so that steps running side by side cannot pass the limit together.
      const counted = run.media.has(contentHash);
      if (!counted) {
        let total = bytes.length;
        for (const size of run.media.values()) total += size;
        if (total > AGENT_MEDIA_RUN_MAX_BYTES) return "runLimit";
        run.media.set(contentHash, bytes.length);
      }
      write = store
        .put(bytes)
        .then(
          () => true,
          (error: unknown) => {
            if (!counted) run.media.delete(contentHash);
            run.logger.warn("media an agent returned was not stored", { runId: run.id, error: describeError(error) });
            return false;
          },
        )
        .finally(() => run.mediaWrites.delete(contentHash));
      run.mediaWrites.set(contentHash, write);
    }
    if (!(await write)) return "notStored";
    return {
      id: newId("med", clock.now()),
      mediaType: checkedMediaType(item.mediaType, bytes),
      size: bytes.length,
      contentHash,
      ...(item.name === undefined ? {} : { name: item.name }),
    };
  };

  return async (items) => {
    const media: AgentMedia[] = [];
    const mediaOmitted: AgentMediaOmitted[] = [];
    for (const item of items.slice(0, AGENT_MEDIA_PER_UPDATE)) {
      const kept = await keep(item);
      if (typeof kept !== "string") {
        if ("id" in kept) media.push(kept);
        else mediaOmitted.push(kept);
      } else {
        const what = item.mediaType.toLowerCase().startsWith("audio/") ? "A recording" : "A picture";
        mediaOmitted.push({ reason: kept, detail: `${what} was left out: ${WHY[kept]}.` });
      }
    }
    const more = items.length - AGENT_MEDIA_PER_UPDATE;
    if (more > 0)
      mediaOmitted.push({
        reason: "tooMany",
        detail: `${more} more left out: at most ${AGENT_MEDIA_PER_UPDATE} pictures and recordings of one update are kept.`,
      });
    return { ...(media.length ? { media } : {}), ...(mediaOmitted.length ? { mediaOmitted } : {}) };
  };
}
