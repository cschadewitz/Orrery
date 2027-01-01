/**
 * Looks up a picture or recording an agent returned (#2536) by the run and the media id its
 * `agent.update` gave it, for `files.stat` and `files.read` of a `media` ref. Whether the caller may
 * see the run is the caller's to check first; this checks that the run is the one that names it.
 */
import { AGENT_MEDIA_ID, type AgentMedia } from "@orrery/core";
import type { EventStore, MediaStore } from "@orrery/store";

export interface RunMedia {
  /** What the agent called it, else a name after its type. Untrusted text, without folders. */
  readonly name: string;
  /** Checked against the first bytes when it was kept; else `application/octet-stream`. */
  readonly mediaType: string;
  readonly size: number;
  readonly contentHash: string;
  /** Exactly the bytes with that hash; undefined when the store no longer has them whole. */
  readonly bytes: Uint8Array | undefined;
  /** The identity of the file the bytes are in, taken before they were read. */
  readonly stored: string | undefined;
}

const EXTENSIONS: Readonly<Record<string, string>> = {
  "image/png": "png",
  "image/jpeg": "jpg",
  "image/gif": "gif",
  "image/webp": "webp",
  "audio/mpeg": "mp3",
  "audio/wav": "wav",
  "audio/ogg": "ogg",
};

/** What the agent called it, else a name after its type. Untrusted text. */
export function mediaName({ mediaType, name }: Pick<AgentMedia, "mediaType" | "name">): string {
  const extension = EXTENSIONS[mediaType];
  return name ?? (extension ? `${mediaType.split("/")[0]}.${extension}` : "file");
}

/**
 * The media `mediaId` if an event of `runId` names it. Undefined otherwise, the same whether the
 * run does not exist, or another run names it, or nothing does.
 */
export async function readRunMedia(
  stores: { events: Pick<EventStore, "readRange">; media?: MediaStore },
  runId: string,
  mediaId: string,
): Promise<RunMedia | undefined> {
  // Both come from a client. The first becomes a file name in the store.
  if (!/^[A-Za-z0-9_-]{1,128}$/.test(runId) || !AGENT_MEDIA_ID.test(mediaId)) return undefined;
  const named = (update: { media?: AgentMedia[] | undefined }) => update.media?.find((m) => m.id === mediaId);
  const [event] = await stores.events.readRange(runId, {
    types: ["agent.update"],
    recordHolds: mediaId,
    match: (e) => e.type === "agent.update" && named(e.payload.update) !== undefined,
    limit: 1,
  });
  const media = event?.type === "agent.update" ? named(event.payload.update) : undefined;
  if (!media) return undefined;
  const { mediaType, size, contentHash } = media;
  const stored = await stores.media?.identity(contentHash);
  return { name: mediaName(media), mediaType, size, contentHash, stored, bytes: await stores.media?.read(contentHash) };
}
