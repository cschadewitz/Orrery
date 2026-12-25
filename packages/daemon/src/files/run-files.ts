/**
 * The files a run's own log names (#2548): the artifacts its steps recorded, and the pictures and
 * recordings its agents returned. Names, types and sizes only: no body is opened here, and whether a
 * file can be sent is asked of `FilesModel`.
 *
 * Each file is bound to the step that made it by the ids in its event, so a list for one step or one
 * gate holds exactly the files with those ids. Nothing is inferred from names, times or neighbours.
 */
import type { OrreryEvent } from "@orrery/core";
import type { FileRef } from "@orrery/protocol";
import {
  protectedNeedles,
  redactExecutionValue,
  type ArtifactStore,
  type EventStore,
  type ExecutionStore,
} from "@orrery/store";
import { mediaName } from "../run-media.js";
import { safeFileName } from "./name.js";

export interface RunFile {
  ref: FileRef;
  stepRunId: string;
  /** A file name without folders, the run's protected values replaced. Untrusted text. */
  name: string;
  /** What the producer said. `FilesModel.stat` answers the one checked against the bytes. */
  mediaType: string;
  size: number;
}

/** Which of a run's files: all, the ones one step made, or the artifacts with these ids. */
export type RunFileFilter = { stepRunId?: string | undefined; artifactIds?: readonly string[] | undefined };

export interface RunFileIndex {
  /** The run a ref belongs to. Undefined for an artifact that does not exist or that no step made. */
  owner(ref: FileRef): Promise<string | undefined>;
  /** The latest `limit` files, oldest first. The caller has checked who may see the run. */
  list(runId: string, filter: RunFileFilter, limit: number): Promise<{ files: RunFile[]; truncated: boolean }>;
}

export interface RunFileSource {
  /** Read on each call, like every other read of the read model. */
  stores(): {
    events: Pick<EventStore, "readRange">;
    artifacts: Pick<ArtifactStore, "get">;
    execution: Pick<ExecutionStore, "getInputs">;
  };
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

export function runFileIndex(source: RunFileSource): RunFileIndex {
  return {
    async owner(ref) {
      if (ref.kind === "media") return ref.runId;
      // A file in a workspace is not one a run recorded: these callers have none.
      if (ref.kind !== "artifact") return undefined;
      const made = (await source.stores().artifacts.get(ref.artifactId))?.producedBy;
      return made?.stepRunId === undefined ? undefined : made.runId;
    },

    async list(runId, { stepRunId, artifactIds }, limit) {
      const { events, execution } = source.stores();
      const wanted = artifactIds && new Set(artifactIds);
      const match = (event: OrreryEvent): boolean =>
        filesOfEvent(event, wanted).some(({ file }) => stepRunId === undefined || file.stepRunId === stepRunId);
      // One more than asked for says whether there were more.
      const latest = { before: Number.MAX_SAFE_INTEGER, limit: limit + 1, match };
      const found = await events.readRange(runId, { ...latest, types: ["artifact.recorded"] });
      if (!wanted)
        // Agent output is the bulk of a log: only the records with this key are parsed.
        found.push(...(await events.readRange(runId, { ...latest, types: ["agent.update"], recordHolds: '"media"' })));
      const all = found.flatMap((event) => filesOfEvent(event, wanted)).sort((a, b) => a.seq - b.seq);

      const needles = protectedNeedles((await execution.getInputs(runId))?.secrets ?? []).filter((n) => n !== "");
      const redact = (text: string): string => redactExecutionValue(text, needles);
      const files = all.slice(-limit).map(({ file, name, path }) => ({
        ...file,
        name: safeFileName({ name, path, mediaType: file.mediaType }, redact),
      }));
      return { files, truncated: all.length > limit };
    },
  };
}
