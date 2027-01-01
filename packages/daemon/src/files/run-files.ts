/**
 * The files a run's own log names (#2544): the artifacts its steps recorded, and the pictures and
 * recordings its agents returned. Names, types and sizes only: no body is opened here, and whether a
 * file can be sent is asked of `FilesModel`.
 *
 * Each file is bound to the step that made it by the ids in its event. Nothing is inferred from
 * names, times or neighbours.
 */
import type { OrreryEvent } from "@orrery/core";
import type { FileRef } from "@orrery/protocol";
import { mediaName } from "../run-media.js";

export interface RunFile {
  ref: FileRef;
  stepRunId: string;
  /** A file name without folders, the run's protected values replaced. Untrusted text. */
  name: string;
  /** What the producer said. `FilesModel.stat` answers the one checked against the bytes. */
  mediaType: string;
  size: number;
}

/** A file as its event names it: `name` and `path` are the producer's words, nothing taken out. */
export interface FoundFile {
  seq: number;
  at: string;
  file: Omit<RunFile, "name">;
  name: string;
  path?: string | undefined;
}

/** The files an event records: artifacts, only the `wanted` ones where that is given, and media. */
export function filesOfEvent(event: OrreryEvent, wanted: ReadonlySet<string> | undefined): FoundFile[] {
  const { seq, at } = event;
  if (event.type === "artifact.recorded") {
    const { stepRunId, artifact } = event.payload;
    if (wanted && !wanted.has(artifact.id)) return [];
    const { id: artifactId, name, path, mediaType, size } = artifact;
    return [{ seq, at, name, path, file: { ref: { kind: "artifact", artifactId }, stepRunId, mediaType, size } }];
  }
  // A list of artifacts by id holds no media.
  if (event.type !== "agent.update" || wanted) return [];
  const { stepRunId, update } = event.payload;
  return (update.media ?? []).map((media) => ({
    seq,
    at,
    name: mediaName(media),
    file: {
      ref: { kind: "media", runId: event.runId, mediaId: media.id },
      stepRunId,
      mediaType: media.mediaType,
      size: media.size,
    },
  }));
}
