/**
 * Whether anything may still write a file of a run's workspace (#2545), and when a tool call names it.
 *
 * The run is read once, and again when the push stream was lost for a while; its notifications say
 * the rest. A file that is named through a step goes by the run all the same: that says which step it
 * came from, and the folder may be the one that every step of the run writes in. The step's end is
 * only one more moment to ask. A run that waits for a person counts as going on; one whose daemon
 * stopped renewing its lease (`stale`) does not, because nobody is known to work on it.
 *
 * A tool call names the file when the file's own name is in its title, its locations, or what was
 * kept of its arguments and result. That is a hint about when to ask and nothing more: a call that
 * writes the file without naming it is found by the next question that was due anyway.
 */
import { useEffect, useRef, useState } from "react";
import type { AgentUpdateParams, DisplayStatus, WorkspaceFileRef } from "@orrery/protocol";
import { useSubscriptionGeneration } from "../chrome/use-connection.js";
import { useNotifications } from "../notifications-context.js";
import { isTerminal } from "../runs/run-rows.js";

const working = (status: DisplayStatus | undefined): boolean =>
  status !== undefined && status !== "stale" && !isTerminal(status);

const baseName = (path: string): string => path.split(/[\\/]/).at(-1) ?? path;

/** Whether an update is of a tool call that named the file, now or earlier. `calls` remembers which did. */
export function namesFile(update: AgentUpdateParams["updates"][number], path: string, calls: Set<string>): boolean {
  const { toolCallId, title, args, result, locations = [] } = update;
  if (toolCallId === undefined) return false;
  const name = baseName(path);
  if ([title, args?.text, result?.text, ...locations].some((text) => text?.includes(name))) calls.add(toolCallId);
  return calls.has(toolCallId);
}

export function useRunLive(file: WorkspaceFileRef, onNamed: () => void): boolean {
  const stream = useNotifications();
  const generation = useSubscriptionGeneration();
  const { runId, stepRunId, path } = file;
  const [read, setRead] = useState<{ runId: string; live: boolean }>();
  const named = useRef(onNamed);
  named.current = onNamed;

  useEffect(() => {
    let here = true;
    let run: DisplayStatus | undefined;
    const calls = new Set<string>();
    const tell = () => {
      if (here) setRead({ runId, live: working(run) });
    };
    const offs = [
      stream.on(
        "run.changed",
        ({ status }) => {
          run = status;
          tell();
        },
        { runId },
      ),
      stream.on(
        "step.changed",
        (change) => {
          if (change.stepRunId === stepRunId && isTerminal(change.status)) named.current();
        },
        { runId },
      ),
      stream.on(
        "agent.update",
        ({ updates }) => {
          if (updates.filter((update) => namesFile(update, path, calls)).length > 0) named.current();
        },
        { runId },
      ),
    ];
    void window.orrery.runs.get({ runId }).then((answer) => {
      if (!answer.ok) return;
      // What was pushed since is newer than what was read.
      run ??= answer.result.run.status;
      tell();
    });
    return () => {
      here = false;
      for (const off of offs) off();
    };
  }, [stream, generation, runId, stepRunId, path]);

  return read?.runId === runId && read.live;
}
