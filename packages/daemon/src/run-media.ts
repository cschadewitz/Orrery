/**
 * Looks up a picture or recording an agent returned (#2536) by the run and the media id its
 * `agent.update` gave it, for `files.stat` and `files.read` of a `media` ref. Whether the caller may
 * see the run is the caller's to check first; this checks that the run is the one that names it.
 * `listRunMedia` answers which ones a run names (#2547), under the same condition.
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

function nameForType(mediaType: string): string {
  const extension = EXTENSIONS[mediaType];
  return extension ? `${mediaType.split("/")[0]}.${extension}` : "file";
}

/** What the agent called it, else a name after its type. Untrusted text. */
export function mediaName({ mediaType, name }: Pick<AgentMedia, "mediaType" | "name">): string {
  return name ?? nameForType(mediaType);
}

/** Both of these come from a client, and this one becomes a file name in the store. */
const RUN_ID = /^[A-Za-z0-9_-]{1,128}$/;

/**
 * The media `mediaId` if an event of `runId` names it. Undefined otherwise, the same whether the
 * run does not exist, or another run names it, or nothing does.
 */
export async function readRunMedia(
  stores: { events: Pick<EventStore, "readRange">; media?: MediaStore },
  runId: string,
  mediaId: string,
): Promise<RunMedia | undefined> {
  if (!RUN_ID.test(runId) || !AGENT_MEDIA_ID.test(mediaId)) return undefined;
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
  const name = mediaName(media);
  const stored = await stores.media?.identity(contentHash);
  return { name, mediaType, size, contentHash, stored, bytes: await stores.media?.read(contentHash) };
}

/** One media a run's log names, without the agent's own name for it, which nothing has redacted. */
export interface ListedRunMedia {
  readonly mediaId: string;
  /** After its type (`image.png`). `files.stat` answers what the agent called it. */
  readonly name: string;
  readonly mediaType: string;
  readonly size: number;
  readonly stepRunId: string;
  readonly at: string;
}

/** The newest `limit` media `runId` names, newest first. `more`: it names others too. */
export async function listRunMedia(
  stores: { events: Pick<EventStore, "readRange"> },
  runId: string,
  limit: number,
): Promise<{ media: ListedRunMedia[]; more: boolean }> {
  if (!RUN_ID.test(runId)) return { media: [], more: false };
  const events = await stores.events.readRange(runId, {
    types: ["agent.update"],
    // As `JSON.stringify` writes a `media` that is not empty; `match` decides.
    recordHolds: '"media":[{',
    match: (e) => e.type === "agent.update" && (e.payload.update.media?.length ?? 0) > 0,
    before: Number.MAX_SAFE_INTEGER,
    limit: limit + 1,
  });
  const found = new Map<string, ListedRunMedia>();
  for (const event of events.toReversed()) {
    if (event.type !== "agent.update") continue;
    for (const { id, mediaType, size } of event.payload.update.media?.toReversed() ?? [])
      if (!found.has(id))
        found.set(id, {
          mediaId: id,
          name: nameForType(mediaType),
          mediaType,
          size,
          stepRunId: event.payload.stepRunId,
          at: event.at,
        });
  }
  const media = [...found.values()];
  return { media: media.slice(0, limit), more: media.length > limit };
}
