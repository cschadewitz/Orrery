/**
 * "Restart daemon now" (#1368). A change to `agents`, and the other settings that
 * `docs/configuration-generations.md` lists, is applied as `restart-required`: it takes effect
 * when the daemon starts again. For the app's own workspace, whose daemon the app started, this
 * restarts it from inside the app. The daemon of a Linux server Orrery set up is restarted there by
 * its own setup, over the connection's ssh (#2448). For any other daemon it says what to run where
 * it runs.
 *
 * The restart reuses the update guards rather than a lifecycle of its own: drafts prepared, the
 * bundled daemon's admission closed, the exact daemon stopped and its exit observed, then the
 * guards' resume, which for a stopped app-owned daemon starts the workspace again from its saved
 * setup and verifies the replacement (the same path as an update whose installer never launched).
 *
 * Before any of that it reads the work the restart would interrupt: running runs and open asks,
 * every page of them, or it refuses. If there is any, main keeps a pending confirmation bound to
 * the exact owned daemon (its connection epoch and instance) and to the work it listed, and hands
 * the renderer only an opaque token for it. A restart with that token proceeds only while the same
 * daemon is connected and no work outside the confirmed list is running; the work is read again
 * after drafts are prepared and the daemon is checked again right before the stop. A change of
 * daemon retires the confirmation. Electron-free: tests drive it with fakes.
 */
import { randomUUID } from "node:crypto";
import type { InputsListParams, InputsListResult, RunsListParams, RunsListResult } from "@orrery/protocol";
import type { RemoteCommand } from "@orrery/protocol/remote-access";
import { readRestart, type RestartOutcome, type SetupInvocation } from "@orrery/protocol/server-setup";
import type { DaemonRestartState, DaemonRestartWork } from "../daemon-restart-contract.js";
import { UpdatePreflightRefusal, type UpdateGuards } from "./updates.js";

/** Which daemon is connected, as far as restarting it goes. */
export type DaemonRestartTarget =
  /**
   * The app's own workspace, whose daemon this app started from its saved setup. `key` names that
   * exact daemon (connection epoch and instance): a confirmation is bound to it.
   */
  | { kind: "owned"; key: string }
  /** The daemon of a managed server, reached over ssh; `key` as above. */
  | { kind: "server"; key: string }
  /** A daemon the app did not start; `command` is what to run where it runs. */
  | { kind: "external"; command: string }
  /** Nothing to restart: no daemon, or a read-only store. */
  | undefined;

export interface DaemonRestartOptions {
  guards: UpdateGuards;
  target: () => DaemonRestartTarget;
  /**
   * The exact connected daemon, as `target`'s `key` names it, whether or not a restart is offered
   * right now: while admission is held for the restart, `target` offers nothing, and this is what
   * is checked before the stop.
   */
  connected: () => string | undefined;
  /**
   * Every running run and open ask on the connected daemon, read just before the restart. Rejects
   * when the inventory cannot be read completely (`readRestartWork`).
   */
  activity: () => Promise<DaemonRestartWork[]>;
  /**
   * The managed server the app is connected to, while its identity is verified: `place` is the
   * profile, how it is reached and the workspace, `instance` the daemon process that answers.
   */
  server?: () => { place: string; instance: string } | undefined;
  /** Restart the connected managed server's daemon there, for a `server` target. */
  restartServer?: () => Promise<RestartOutcome>;
  /** How long the app waits to be connected to the restarted server's new daemon. */
  reconnect?: { attempts: number; delayMs: number };
  changed: (state: DaemonRestartState) => void;
}

/** How many `runs.list` pages of running runs are read before the inventory is refused. */
export const RESTART_RUN_PAGES = 10;
const RUN_PAGE = 500;

/** The daemon reads `readRestartWork` needs, as `DaemonClient` has them. */
export interface RestartWorkReader {
  runsList(params: Partial<RunsListParams>): Promise<RunsListResult>;
  inputsList(params: Partial<InputsListParams>): Promise<InputsListResult>;
}

/** The inventory could not be shown complete, so nothing may be restarted on it. */
export class IncompleteRestartWork extends Error {
  override readonly name = "IncompleteRestartWork";
}

/**
 * Every running run (all pages, by cursor, up to `RESTART_RUN_PAGES`) and every open ask. Throws
 * `IncompleteRestartWork` when the pages do not end within the bound, a page repeats its cursor,
 * or the reads disagree with their own counts.
 */
export async function readRestartWork(reader: RestartWorkReader): Promise<DaemonRestartWork[]> {
  const runs: RunsListResult["runs"] = [];
  const seen = new Set<string>();
  let cursor: string | undefined;
  let total = 0;
  for (let page = 0; ; page++) {
    if (page >= RESTART_RUN_PAGES) throw new IncompleteRestartWork("Too many running runs to list");
    const result = await reader.runsList({
      status: ["running"],
      dryRuns: "include",
      // A restart stops an eval trial like any other run (#2465).
      evalTrials: "include",
      limit: RUN_PAGE,
      ...(cursor ? { cursor } : {}),
    });
    total = Math.max(total, result.total);
    for (const run of result.runs) {
      if (seen.has(run.id)) continue;
      seen.add(run.id);
      runs.push(run);
    }
    if (!result.nextCursor) break;
    if (result.nextCursor === cursor) throw new IncompleteRestartWork("The run list did not advance");
    cursor = result.nextCursor;
  }
  // A run that finished between pages only shrinks the set; one the pages missed does not.
  if (runs.length < total) throw new IncompleteRestartWork("The run list ended short of its total");
  const inputs = await reader.inputsList({ evalTrials: "include" });
  if (inputs.inputs.length !== inputs.waiting) throw new IncompleteRestartWork("The ask list is incomplete");
  return restartWork(runs, inputs.inputs);
}

/** Enough of the setup's own output to read how a restart ended. */
const RESTART_LINES = 100;

/** Send a managed server its restart over the connection's ssh, and read how it ended. */
export async function restartServer(
  invocation: SetupInvocation,
  root: string,
  run: (
    command: readonly string[],
    onLine: (stream: "stdout" | "stderr", line: string) => void,
    input: string,
  ) => { command: RemoteCommand } | undefined,
): Promise<RestartOutcome> {
  const lines: string[] = [];
  const started = run(
    invocation.command,
    (stream, line) => {
      if (stream === "stdout" && lines.length < RESTART_LINES) lines.push(line);
    },
    invocation.input,
  );
  if (!started) return { kind: "refused", detail: "There is no ssh connection to the server." };
  const timer = setTimeout(() => started.command.kill(), invocation.timeoutMs);
  try {
    const exit = await started.command.exit;
    return exit.kind === "exited"
      ? readRestart({ code: exit.code, stdout: lines.join("\n") }, root)
      : { kind: "unknown" };
  } finally {
    clearTimeout(timer);
  }
}

const LABEL_LIMIT = 120;
const shorten = (text: string): string => {
  const line = text.replace(/\s+/g, " ").trim();
  return line.length > LABEL_LIMIT ? `${line.slice(0, LABEL_LIMIT - 1)}…` : line;
};

/** The work a restart interrupts: running runs, then open asks (live ones are cancelled by it). */
export function restartWork(
  runs: readonly Pick<RunsListResult["runs"][number], "id" | "name">[],
  inputs: readonly Pick<InputsListResult["inputs"][number], "id" | "kind" | "runName" | "question" | "live">[],
): DaemonRestartWork[] {
  return [
    ...runs.map((run): DaemonRestartWork => ({ id: run.id, kind: "run", label: shorten(run.name) })),
    ...inputs.map((input): DaemonRestartWork => ({
      id: input.id,
      kind: "ask",
      label: shorten(`${input.runName}: ${input.question}`),
      ...(input.live !== undefined || input.kind === "permission" ? { live: true } : {}),
    })),
  ];
}

/** A confirmation main asked for: the daemon it was asked about and the work it listed. */
interface PendingConfirmation {
  token: string;
  key: string;
  work: ReadonlySet<string>;
}

/** Work outside the confirmation appeared while drafts were prepared; it is asked about again. */
class UnconfirmedWork extends Error {
  constructor(readonly work: DaemonRestartWork[]) {
    super("Running work changed since it was confirmed");
  }
}

/** The server refused the restart before touching its daemon; the message is the server's. */
class ServerRefused extends Error {}

/** The connected daemon changed between the confirmation and the stop. */
class TargetChanged extends Error {}

export class DaemonRestart {
  state: DaemonRestartState = { phase: "unavailable" };
  private busy = false;
  /** After a stop whose daemon did not come back: admission stays closed until Orrery is reopened. */
  private stranded = false;
  /** How the last restart ended, shown while the same kind of daemon is connected. */
  private outcome: Pick<DaemonRestartState, "phase" | "message"> | undefined;
  private pending: PendingConfirmation | undefined;
  constructor(private options: DaemonRestartOptions) {}

  /** Recompute what is offered from the connected daemon; never while a restart runs. */
  refresh(): void {
    if (this.busy || this.stranded) return;
    const target = this.options.target();
    // A confirmation belongs to the daemon it was asked about: any change retires it.
    if (this.pending && (!restartable(target) || target.key !== this.pending.key)) this.pending = undefined;
    if (!target) {
      this.outcome = undefined;
      return this.set({ phase: "unavailable" });
    }
    if (target.kind === "external") {
      this.outcome = undefined;
      return this.set({ phase: "external", command: target.command });
    }
    if (this.state.phase === "confirm" && this.pending) return;
    this.set(
      this.outcome ? { ...this.outcome } : { phase: "ready", ...(target.kind === "server" ? { admitting: true } : {}) },
    );
  }

  /** Withdraw a pending confirmation, or put away how the last restart ended, without restarting. */
  dismiss(): DaemonRestartState {
    if (this.busy || this.stranded) return this.state;
    if (this.state.phase === "confirm" || this.state.phase === "restarted" || this.state.phase === "error") {
      this.pending = undefined;
      this.outcome = undefined;
      this.refresh();
    }
    return this.state;
  }

  private set(state: DaemonRestartState): void {
    if (JSON.stringify(state) === JSON.stringify(this.state)) return;
    this.state = state;
    this.options.changed(state);
  }

  /** Ask for a confirmation of `work`, bound to the daemon `key` names. */
  private ask(key: string, work: DaemonRestartWork[]): DaemonRestartState {
    this.pending = { token: randomUUID(), key, work: new Set(work.map((item) => item.id)) };
    this.set({
      phase: "confirm",
      work,
      confirmation: this.pending.token,
      ...(this.options.target()?.kind === "server" ? { admitting: true } : {}),
    });
    return this.state;
  }

  /**
   * Restart the connected daemon, the app's own or a managed server's. Without `confirmation` this
   * is a new request: any running work turns it into a `confirm`. With one, it must be the token of
   * the pending confirmation for the connected daemon, or nothing is touched; it counts only for the
   * work that confirmation listed.
   */
  async restart(confirmation?: string): Promise<DaemonRestartState> {
    if (this.busy || this.stranded) return this.state;
    const target = this.options.target();
    if (!restartable(target)) {
      this.refresh();
      return this.state;
    }
    const key = target.key;
    // Spent by answering: a token is good for one attempt on the daemon it was issued for.
    const pending = this.pending;
    this.pending = undefined;
    // A supplied token answers one confirmation on one daemon. A stale, forged or other daemon's
    // token is never a fresh request: it touches nothing (a late answer from A never restarts B).
    if (confirmation !== undefined && (pending?.token !== confirmation || pending.key !== key)) {
      this.refresh();
      return this.fail(
        "That confirmation no longer matches the connected daemon or its work, so nothing was restarted. Review it again.",
      );
    }
    const accepted: ReadonlySet<string> = confirmation !== undefined && pending ? pending.work : new Set();
    this.busy = true;
    this.outcome = undefined;
    const token = randomUUID();
    const guards = this.options.guards;
    let daemonAttempted = false;
    let daemonPrepared = false;
    let stopping = false;
    /** Read the work; anything outside what was confirmed needs a new confirmation. */
    const read = async () => {
      const work = await this.options.activity();
      return { work, fresh: work.some((item) => !accepted.has(item.id)) };
    };
    try {
      this.set({ phase: "restarting", message: "Checking for running work" });
      let first: { work: DaemonRestartWork[]; fresh: boolean };
      try {
        first = await read();
      } catch {
        return this.fail("Running work could not be listed completely, so the daemon was not restarted. Try again.");
      }
      if (first.fresh) return this.ask(key, first.work);
      this.set({ phase: "restarting", message: "Checking drafts and daemon activity" });
      await guards.prepareDrafts();
      // Preparing drafts can wait on a person: read the work again before closing admission.
      const late = await read();
      if (late.fresh) throw new UnconfirmedWork(late.work);
      const still = this.options.target();
      if (still?.kind !== target.kind || still.key !== key) throw new TargetChanged();
      if (target.kind === "server") return await this.restartServer();
      daemonAttempted = true;
      await guards.prepareDaemon(token);
      daemonPrepared = true;
      // Admission is closed now. The same exact daemon must still be the connected one.
      this.checkTarget(key);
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
        // stays closed. Reopening Orrery starts the workspace again from its saved setup. Drafts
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
            "The daemon stopped but did not come back. Quit and reopen Orrery to start it again; your saved configuration is kept.",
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
          message: "The daemon could not be resumed with certainty. Quit and reopen Orrery to continue.",
        });
        return this.state;
      }
      if (error instanceof UnconfirmedWork) return this.ask(key, error.work);
      if (error instanceof ServerRefused) return this.fail(error.message);
      if (error instanceof TargetChanged || error instanceof IncompleteRestartWork)
        return this.fail(
          error instanceof TargetChanged
            ? "The connected daemon changed, so it was not restarted. Nothing was changed."
            : "Running work could not be listed completely, so the daemon was not restarted. Try again.",
        );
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

  /**
   * The server's part: its setup restarts the service and checks its health there, then the app's
   * connection reaches the new daemon by itself. Admission is not closed first, which the
   * confirmation says: a run admitted before the stop continues from its log, like the ones that
   * were confirmed. A refusal touched nothing; anything else leaves the state said as it is.
   *
   * Connecting again proves nothing by itself: the tunnel may have come back to the same process,
   * or the person may have moved to another daemon. Only another instance at the same place is the
   * restarted daemon.
   */
  private async restartServer(): Promise<DaemonRestartState> {
    const before = this.options.server?.();
    if (!before) throw new TargetChanged();
    this.set({ phase: "restarting", message: "Restarting the server's daemon" });
    let outcome: RestartOutcome;
    try {
      outcome = (await this.options.restartServer?.()) ?? {
        kind: "refused",
        detail: "This server cannot be restarted from here.",
      };
    } catch {
      outcome = { kind: "unknown" };
    }
    if (outcome.kind === "refused") throw new ServerRefused(outcome.detail);
    this.options.guards.releaseDrafts();
    if (outcome.kind === "failed")
      return this.fail(`The server restarted its daemon, but it did not come back healthy: ${outcome.detail}`);
    const { attempts, delayMs } = this.options.reconnect ?? { attempts: 60, delayMs: 500 };
    const look = (): "waiting" | "back" | "elsewhere" => {
      const now = this.options.server?.();
      if (now?.place === before.place) return now.instance === before.instance ? "waiting" : "back";
      return now || this.options.connected() !== undefined ? "elsewhere" : "waiting";
    };
    let seen = look();
    for (let attempt = 0; attempt < attempts && seen === "waiting"; attempt++) {
      await new Promise((resolve) => setTimeout(resolve, delayMs));
      seen = look();
    }
    if (outcome.kind === "unknown" && seen !== "back")
      return this.fail(
        "The connection ended before the server said whether its daemon restarted. Connect to it and read its current configuration to check.",
      );
    this.outcome = {
      phase: "restarted",
      message:
        seen === "back"
          ? "Daemon restarted and reconnected. Changes that needed a restart are now loaded."
          : seen === "elsewhere"
            ? "The server restarted its daemon. Orrery is now connected to another daemon."
            : "The server restarted its daemon. Orrery is still reconnecting to it.",
    };
    this.set({ ...this.outcome });
    return this.state;
  }

  private checkTarget(key: string): void {
    if (this.options.connected() !== key) throw new TargetChanged();
  }

  private fail(message: string): DaemonRestartState {
    this.outcome = { phase: "error", message };
    this.set({ ...this.outcome });
    return this.state;
  }
}

function restartable(target: DaemonRestartTarget): target is { kind: "owned" | "server"; key: string } {
  return target?.kind === "owned" || target?.kind === "server";
}

function errorText(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}
