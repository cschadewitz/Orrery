/**
 * The files of a step that another daemon ran (#2543, incubating flag `remote-files`).
 *
 * The step's work was done in that daemon's workspace, in the run this daemon recorded for the attempt
 * (`delegation/step-runs.ts`). A caller names a step of this daemon's run, as for any other step, and
 * a path; which daemon and which run there is this daemon's to know, and never the caller's to say.
 *
 * It is one more place a workspace is read from (`WorkspaceReads`), so all of `workspace.ts` holds for
 * it: the guard has let the caller see the run before anything is asked of the other daemon, the file
 * is copied here whole before a piece of it is sent, this run's protected values are searched for in
 * that copy, and the read is in this daemon's audit log. The other daemon authorizes this one's
 * credential for its run, takes out what that run protects, decides whether the path is in the
 * workspace, and writes its own audit log.
 *
 * Only the daemon the step was handed to is asked. When that one handed the work on, it says so.
 */
import { FILE_MAX_BYTES, type FileRef } from "@orrery/protocol";
import { firstAttemptOf } from "@orrery/engine";
import { OrreryError, type RunState } from "@orrery/core";
import type { WorkspaceCopy, WorkspaceReads } from "@orrery/agents";
import { RemoteFault } from "../delegation/remote-client.js";
import {
  describeRemoteFile,
  RemoteFileChanged,
  remoteFilePieces,
  type RemoteFileLimits,
} from "../delegation/remote-file.js";
import { reachRemote, remoteNameOf, type ReachOptions } from "../delegation/remote-reach.js";
import { StepRuns, type StepRun } from "../delegation/step-runs.js";
import type { Folder } from "./workspace.js";

/** The longest one copy waits for the other daemon to send anything new. */
const STALL_MS = 30_000;
/** The longest one copy may take. */
const WHOLE_MS = 10 * 60_000;

const WITHHELD = {
  protected: "this file holds a value that is protected in the run on the daemon that ran this step, so it is not sent",
  tooLarge: `more than the ${FILE_MAX_BYTES} bytes a daemon sends`,
} as const;

export interface DelegatedWorkspaces {
  /** Where the step's files are, when another daemon ran it. */
  folder(state: RunState, stepRunId: string): Folder | undefined;
  /** Whether another daemon ran the step, also when nothing says which run it became there. */
  has(state: RunState, stepRunId: string): boolean;
  /**
   * What a caller is told in place of "no such file" of a run that was itself delegated here and had
   * steps handed on: that the file may be with those. It depends on the run alone, not on the path.
   */
  onward(runId: string, stateOf: (runId: string) => Promise<RunState>): Promise<OrreryError | undefined>;
}

/** Said by a daemon that handed work on, in the error's `details.reason`. */
const ONWARD = "delegated-onward";

export function delegatedWorkspaces(
  options: ReachOptions & { receiptsDir: string; stallMs?: number; callMs?: number },
): DelegatedWorkspaces {
  const steps = new StepRuns(options.receiptsDir);
  const find = (state: RunState, stepRunId: string) =>
    steps.find(state.run.id, stepRunId, firstAttemptOf(state, state.steps[stepRunId]!));

  return {
    folder: (state, stepRunId) => {
      const step = find(state, stepRunId);
      if (step === undefined) return undefined;
      if (step === "unknown")
        throw new OrreryError(
          "NOT_SUPPORTED",
          "This step was handed to another daemon, and this one has no record of the run it became there, so its files cannot be shown.",
        );
      return {
        hostId: `remote:${step.profile}`,
        cwd: step.remoteRunId,
        chosen: false,
        elsewhere: {
          reads: readsOf(step, options),
          note: `read on remote ${remoteNameOf(options.remotes(), step.profile)}`,
        },
      };
    },
    has: (state, stepRunId) => find(state, stepRunId) !== undefined,
    onward: async (runId, stateOf) => {
      const handedOn = await stateOf(runId)
        .then((state) => state.run.origin && state.stepOrder.some((id) => find(state, id) !== undefined))
        // No such run, or a record that cannot be read: it is told like any file that is not there.
        .catch(() => false);
      if (!handedOn) return undefined;
      return new OrreryError(
        "NOT_SUPPORTED",
        "This run handed a step on to another daemon, and the file is not in the workspace here.",
        { reason: ONWARD },
      );
    },
  };
}

/** The workspace of the remote run `step` followed, read through its daemon. */
function readsOf(step: StepRun, options: ReachOptions & { stallMs?: number; callMs?: number }): WorkspaceReads {
  return {
    copy: async ({ path, known, maxBytes }, give): Promise<WorkspaceCopy> => {
      const ref: FileRef = { kind: "workspace", runId: step.remoteRunId, path };
      // What the caller does with a piece fails for its own reasons, which are not the remote's.
      let own: { error: unknown } | undefined;
      try {
        return await reachRemote(options, step, async ({ name, call, lost }) => {
          const limits: RemoteFileLimits = {
            stallMs: options.stallMs ?? STALL_MS,
            callMs: options.callMs ?? STALL_MS,
            deadline: Date.now() + WHOLE_MS,
            retryMs: 250,
            lost,
          };
          try {
            const { file, omitted } = await describeRemoteFile(call, ref, limits);
            if (omitted?.reason === "gone") return { outcome: "gone" };
            if (!file) {
              const { reason } = omitted! as { reason: "protected" | "tooLarge" };
              return { outcome: "withheld", reason, detail: WITHHELD[reason] };
            }
            if (file.contentHash === known) return { outcome: "unchanged", path };
            if (file.size > maxBytes) return { outcome: "tooLarge", size: file.size };
            for await (const piece of remoteFilePieces(call, { ...file, ref }, limits))
              await give(piece).catch((error: unknown) => {
                own = { error };
                throw error;
              });
            const { size, contentHash: version, redacted } = file;
            return { outcome: "copied", size, version, path, ...(redacted ? { redacted } : {}) };
          } catch (error) {
            if (error instanceof RemoteFileChanged) return { outcome: "changed" };
            if (error instanceof RemoteFault && error.code === "FILE_NOT_FOUND")
              return { outcome: "refused", reason: "remote" };
            if (error instanceof RemoteFault && error.code === "FILE_CHANGED") return { outcome: "changed" };
            if (error instanceof RemoteFault && error.details?.reason === ONWARD)
              throw new OrreryError(
                "NOT_SUPPORTED",
                `${name} handed work of this step on to another daemon, and only ${name} itself can be asked from here. Open the run on ${name} to see where the file is.`,
              );
            throw error;
          }
        });
      } catch (error) {
        throw own ? own.error : error;
      }
    },
  };
}
