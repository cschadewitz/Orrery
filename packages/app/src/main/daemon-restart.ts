/**
 * "Restart daemon now" (#1368). A change to `agents`, and the other settings that
 * `docs/configuration-generations.md` lists, is applied as `restart-required`: it takes effect
 * when the daemon starts again. For the app's own workspace, whose daemon the app started, this
 * restarts it from inside the app; for any other daemon it says what to run where it runs.
 *
 * The restart reuses the update guards rather than a lifecycle of its own: drafts prepared, the
 * bundled daemon's admission closed, the exact daemon stopped and its exit observed, then the
 * guards' resume, which for a stopped app-owned daemon starts the workspace again from its saved
 * setup and verifies the replacement (the same path as an update whose installer never launched).
 *
 * Before any of that it reads the work the restart would interrupt: running runs and open asks. If
 * there is any, nothing is started until the person confirms that exact work; work that appeared
 * since is asked about again. Electron-free: tests drive it with fakes.
 */
import { randomUUID } from "node:crypto";
import type { InputsListResult, RunsListResult } from "@orca/protocol";
import type { DaemonRestartState, DaemonRestartWork } from "../daemon-restart-contract.js";
import { UpdatePreflightRefusal, type UpdateGuards } from "./updates.js";

/** Which daemon is connected, as far as restarting it goes. */
export type DaemonRestartTarget =
  /** The app's own workspace, whose daemon this app started from its saved setup. */
  | { kind: "owned" }
  /** A daemon the app did not start; `command` is what to run where it runs. */
  | { kind: "external"; command: string }
  /** Nothing to restart: no daemon, or a read-only store. */
  | undefined;

export interface DaemonRestartOptions {
  guards: UpdateGuards;
  target: () => DaemonRestartTarget;
  /** Every running run and open ask on the connected daemon, read just before the restart. */
  activity: () => Promise<DaemonRestartWork[]>;
  changed: (state: DaemonRestartState) => void;
}

const LABEL_LIMIT = 120;
const shorten = (text: string): string => {
  const line = text.replace(/\s+/g, " ").trim();
  return line.length > LABEL_LIMIT ? `${line.slice(0, LABEL_LIMIT - 1)}…` : line;
};

/** The work a restart interrupts: running runs, then open asks (live ones are cancelled by it). */
export function restartWork(runs: RunsListResult, inputs: InputsListResult): DaemonRestartWork[] {
  return [
    ...runs.runs.map((run): DaemonRestartWork => ({ id: run.id, kind: "run", label: shorten(run.name) })),
    ...inputs.inputs.map((input): DaemonRestartWork => ({
      id: input.id,
      kind: "ask",
      label: shorten(`${input.runName}: ${input.question}`),
      ...(input.live !== undefined || input.kind === "permission" ? { live: true } : {}),
    })),
  ];
}

export class DaemonRestart {
  state: DaemonRestartState = { phase: "unavailable" };
  private busy = false;
  /** After a stop whose daemon did not come back: admission stays closed until ORCA is reopened. */
  private stranded = false;
  /** How the last restart ended, shown while the same kind of daemon is connected. */
  private outcome: Pick<DaemonRestartState, "phase" | "message"> | undefined;
  constructor(private options: DaemonRestartOptions) {}

  /** Recompute what is offered from the connected daemon; never while a restart runs. */
  refresh(): void {
    if (this.busy || this.stranded) return;
    const target = this.options.target();
    if (!target) {
      this.outcome = undefined;
      return this.set({ phase: "unavailable" });
    }
    if (target.kind === "external") {
      this.outcome = undefined;
      return this.set({ phase: "external", command: target.command });
    }
    // A pending confirmation stays until it is answered or the daemon changes under it.
    if (this.state.phase === "confirm") return;
    this.set(this.outcome ? { ...this.outcome } : { phase: "ready" });
  }

  /** Withdraw a pending confirmation, or put away how the last restart ended, without restarting. */
  dismiss(): DaemonRestartState {
    if (this.busy || this.stranded) return this.state;
    if (this.state.phase === "confirm" || this.state.phase === "restarted" || this.state.phase === "error") {
      this.outcome = undefined;
      this.set({ phase: "ready" });
    }
    return this.state;
  }

  private set(state: DaemonRestartState): void {
    if (JSON.stringify(state) === JSON.stringify(this.state)) return;
    this.state = state;
    this.options.changed(state);
  }

  /**
   * Restart the app-owned daemon. `confirmed` is the ids of the work the person was shown and
   * confirmed; any running work not among them turns this into a `confirm` instead.
   */
  async restart(confirmed: readonly string[] = []): Promise<DaemonRestartState> {
    if (this.busy || this.stranded) return this.state;
    if (this.options.target()?.kind !== "owned") {
      this.refresh();
      return this.state;
    }
    this.busy = true;
    this.outcome = undefined;
    const token = randomUUID();
    const guards = this.options.guards;
    let daemonAttempted = false;
    let daemonPrepared = false;
    let stopping = false;
    try {
      this.set({ phase: "restarting", message: "Checking for running work" });
      let work: DaemonRestartWork[];
      try {
        work = await this.options.activity();
      } catch {
        return this.fail("Running work could not be checked, so the daemon was not restarted. Try again.");
      }
      const accepted = new Set(confirmed);
      if (work.some((item) => !accepted.has(item.id))) {
        this.set({ phase: "confirm", work });
        return this.state;
      }
      this.set({ phase: "restarting", message: "Checking drafts and daemon activity" });
      await guards.prepareDrafts();
      daemonAttempted = true;
      await guards.prepareDaemon(token);
      daemonPrepared = true;
      this.set({ phase: "restarting", message: "Stopping the daemon" });
      stopping = true;
      await guards.stopDaemon(token);
      this.set({ phase: "restarting", message: "Starting the daemon again" });
      // After the exact stop, resume starts this workspace again from its saved setup and
      // verifies the replacement before the app connects to it.
      await guards.resume(token);
      guards.releaseDrafts();
      this.outcome = {
        phase: "restarted",
        message: "Daemon restarted and reconnected. Changes that needed a restart are now loaded.",
      };
      this.set({ ...this.outcome });
      return this.state;
    } catch (error) {
      if (stopping) {
        // The stop was attempted: the old daemon is not coming back on its own, and admission
        // stays closed. Reopening ORCA starts the workspace again from its saved setup. Drafts
        // are released so they can still be copied out before quitting.
        this.stranded = true;
        try {
          guards.releaseDrafts();
        } catch {
          // Nothing more to release; the message below is what matters.
        }
        this.set({
          phase: "error",
          held: true,
          message:
            "The daemon stopped but did not come back. Quit and reopen ORCA to start it again; your saved configuration is kept.",
        });
        return this.state;
      }
      // Before the stop: a claimed attempt reopens admission on the running daemon; a refused
      // preflight claimed nothing. Drafts are released either way.
      try {
        const unclaimed =
          daemonAttempted && !daemonPrepared && error instanceof UpdatePreflightRefusal && error.token === token;
        if (daemonAttempted && !unclaimed) await guards.resume(token);
        guards.releaseDrafts();
      } catch {
        this.stranded = true;
        this.set({
          phase: "error",
          held: true,
          message: "The daemon could not be resumed with certainty. Quit and reopen ORCA to continue.",
        });
        return this.state;
      }
      const busy = error instanceof UpdatePreflightRefusal || /busy/i.test(errorText(error));
      return this.fail(
        busy
          ? "The daemon was busy answering a request and was not restarted. Nothing was changed. Try again in a moment."
          : "The daemon was not restarted. Save or discard unsaved drafts, then try again. Nothing was changed.",
      );
    } finally {
      this.busy = false;
    }
  }

  private fail(message: string): DaemonRestartState {
    this.outcome = { phase: "error", message };
    this.set({ ...this.outcome });
    return this.state;
  }
}

function errorText(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}
