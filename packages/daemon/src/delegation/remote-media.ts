/**
 * The pictures and recordings of a delegated run, for the run that delegated it (#2543, incubating
 * flag `remote-files`). The remote's log names bytes in the remote's own store, under its ids. So an
 * update that names any is handed on with items that fetch them, and the step keeps what comes as it
 * keeps its own agents' (`runMediaKeeper` in `@orrery/engine`): under its limits, after its search for
 * protected values, with ids of its own. What did not come is listed as left out, with why.
 *
 * The step waits for no copy longer than `ITEM_MS`, and once the remote run has ended for all that are
 * left together no longer than `AFTER_END_MS`.
 */
import {
  AGENT_MEDIA_ID,
  AGENT_MEDIA_ITEM_MAX_BYTES,
  AGENT_MEDIA_PER_UPDATE,
  AgentMediaOmittedSchema,
  AgentMediaSchema,
  type AgentMedia,
  type AgentMediaOmitted,
  type AgentUpdateSummary,
} from "@orrery/core";
import { mediaFileName, type RemoteMediaItem, type SessionUpdateEvent } from "@orrery/agents";
import { FileContentHashSchema } from "@orrery/protocol";
import { cannotSendFiles, filesRefused } from "./bring-binary.js";
import type { ConnectionCall } from "./remote-client.js";
import { describeRemoteFile, RemoteFileInvalid, remoteFilePieces, type RemoteFileLimits } from "./remote-file.js";

/** The longest one copy may take. */
export const ITEM_MS = 60_000;
/** The longest all copies left may take together once the remote run has ended. */
export const AFTER_END_MS = 60_000;

const NamedMediaSchema = AgentMediaSchema.refine(
  (m) => AGENT_MEDIA_ID.test(m.id) && FileContentHashSchema.safeParse(m.contentHash).success,
);

/** The media of one update, as its event carries it. */
export type RelayedMedia = Pick<SessionUpdateEvent, "media" | "mediaOmitted">;

export interface RemoteMediaOptions {
  /** Runs `use` with calls that reach only the enrolled daemon (`RemoteDaemonClient.onProvenConnections`). */
  proven: <T>(use: (call: ConnectionCall) => Promise<T>) => Promise<T>;
  sendsFiles: boolean;
  runId: string;
  remoteName: string;
  profile: string;
  /** Ends every copy: the step was cancelled, or the session closed. */
  signal: AbortSignal;
  limits: Pick<RemoteFileLimits, "callMs" | "retryMs" | "lost">;
  /** Test seams for the two bounds. */
  itemMs?: number | undefined;
  afterEndMs?: number | undefined;
}

export class RemoteMedia {
  private readonly late = new AbortController();
  private readonly signal: AbortSignal;
  private timer: NodeJS.Timeout | undefined;

  constructor(private readonly o: RemoteMediaOptions) {
    this.signal = AbortSignal.any([o.signal, this.late.signal]);
  }

  /** What `update` names, as items to fetch, and what the remote had left out itself. Nothing is asked yet. */
  of(update: AgentUpdateSummary): RelayedMedia {
    const media = listed(update.media).flatMap((entry) => {
      const named = NamedMediaSchema.safeParse(entry);
      return named.success ? [this.item(named.data)] : [];
    });
    const mediaOmitted = listed(update.mediaOmitted).flatMap((entry) => {
      const omitted = AgentMediaOmittedSchema.safeParse(entry);
      return omitted.success ? [{ reason: line(omitted.data.reason, 64), detail: line(omitted.data.detail, 300) }] : [];
    });
    return { ...(media.length ? { media } : {}), ...(mediaOmitted.length ? { mediaOmitted } : {}) };
  }

  /** The remote run ended: from now on the step waits only for copies. */
  ended(): void {
    this.timer ??= setTimeout(() => this.late.abort(), this.o.afterEndMs ?? AFTER_END_MS).unref();
  }

  private item({ id, mediaType, name, contentHash }: AgentMedia): RemoteMediaItem {
    const cleanName = mediaFileName(name);
    return {
      mediaType,
      ...(cleanName === undefined ? {} : { name: cleanName }),
      fetch: () => this.fetch(id, mediaType, contentHash),
    };
  }

  private async fetch(
    mediaId: string,
    mediaType: string,
    contentHash: string,
  ): Promise<Uint8Array | AgentMediaOmitted> {
    const { proven, sendsFiles, runId, remoteName, profile } = this.o;
    const leftOut = (why: string, more = ""): AgentMediaOmitted => ({
      reason: "notCopied",
      detail: `${mediaType.startsWith("audio/") ? "A recording" : "A picture"} was left out: ${why}.${more && ` ${more}`}`,
    });
    if (!sendsFiles) return leftOut(`${remoteName} did not send it`, cannotSendFiles(remoteName));
    const itemMs = this.o.itemMs ?? ITEM_MS;
    const limits = { ...this.o.limits, signal: this.signal, stallMs: itemMs, deadline: Date.now() + itemMs };
    try {
      return await proven(async (call) => {
        const { file } = await describeRemoteFile(call, { kind: "media", runId, mediaId }, limits);
        if (!file) return leftOut(`${remoteName} does not send it`);
        if (file.contentHash !== contentHash) throw new RemoteFileInvalid("digest");
        if (file.size > AGENT_MEDIA_ITEM_MAX_BYTES)
          return leftOut(`it is larger than ${AGENT_MEDIA_ITEM_MAX_BYTES / (1024 * 1024)} MiB`);
        const pieces: Buffer[] = [];
        for await (const piece of remoteFilePieces(call, file, limits)) pieces.push(piece);
        return Buffer.concat(pieces);
      });
    } catch (error) {
      if (this.o.signal.aborted) return leftOut("the step ended before it was copied");
      const refused = filesRefused(error, remoteName, profile);
      return refused
        ? leftOut(`${remoteName} did not send it`, refused)
        : leftOut(`it could not be copied from ${remoteName} in time or in one piece`);
    }
  }
}

/** A list another daemon sent, no longer than an update may have. */
function listed(value: unknown): unknown[] {
  return Array.isArray(value) ? value.slice(0, AGENT_MEDIA_PER_UPDATE + 1) : [];
}

const line = (text: string, max: number): string =>
  text
    .replace(/[\s\p{C}]+/gu, " ")
    .trim()
    .slice(0, max);
