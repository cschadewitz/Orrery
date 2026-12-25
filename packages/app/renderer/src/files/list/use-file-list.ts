/**
 * The files of a run or a step as a component reads them (#2544): `FileLister` over the bridge,
 * told what the run does and whether the list is on screen.
 *
 * What the daemon answers depends on who asks, so a list read under one grant goes with it.
 */
import { useEffect, useMemo, useSyncExternalStore } from "react";
import type { EventAppendedParams } from "@orrery/protocol";
import type { FilesBridge } from "../../../../src/files-bridge.js";
import { useAuthority } from "../../chrome/use-connection.js";
import { useNotifications } from "../../notifications-context.js";
import { FileLister, type FileListState } from "./file-lister.js";

type LogEvent = EventAppendedParams["event"];

/** Events of the run after which it may have other files. */
const MOVES_ON: ReadonlySet<LogEvent["type"]> = new Set<LogEvent["type"]>([
  "artifact.recorded",
  "agent.session.opened",
  "agent.turn.completed",
  "step.completed",
  "step.failed",
  "step.cancelled",
  "step.files.restored",
  "run.completed",
  "run.failed",
  "run.cancelled",
]);

export interface FileList extends FileListState {
  readMore: () => void;
  retry: () => void;
}

export function useFileList(
  files: FilesBridge,
  { runId, stepRunId }: { runId: string; stepRunId?: string | undefined },
  active: boolean,
): FileList {
  const grant = useAuthority();
  const stream = useNotifications();
  const lister = useMemo(
    () => new FileLister((params) => files.list(params), { runId, ...(stepRunId === undefined ? {} : { stepRunId }) }),
    [files, runId, stepRunId, grant],
  );
  const state = useSyncExternalStore(lister.subscribe, lister.read);

  useEffect(() => {
    lister.setActive(active);
    return () => lister.setActive(false);
  }, [lister, active]);

  /* A tool that finished may have written a file, and so may a command. The rest is what the run's
     own log says: a file was delivered, an agent started in a folder, a step or the run ended. */
  useEffect(() => {
    const offUpdates = stream.on(
      "agent.update",
      ({ updates }) => {
        if (updates.some(({ status, media }) => status === "completed" || media !== undefined)) lister.changed();
      },
      { runId },
    );
    const offEvents = stream.on(
      "event.appended",
      ({ event }) => {
        if (MOVES_ON.has(event.type)) lister.changed();
      },
      { runId },
    );
    return () => {
      offUpdates();
      offEvents();
    };
  }, [stream, lister, runId]);

  return { ...state, readMore: lister.readMore, retry: lister.retry };
}
