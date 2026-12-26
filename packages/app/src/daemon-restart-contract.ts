/**
 * "Restart daemon now" (#1368): a change to `agents` (and the other settings
 * `docs/configuration-generations.md` lists) takes effect only when the daemon starts again. Main
 * decides whether the app can restart the connected daemon and runs it; the renderer only shows the
 * state and asks for it. The restart goes through the update guards (drafts prepared, admission
 * closed, the exact daemon stopped and seen to exit), then the app's own workspace is started again
 * from its saved setup, as after an update that did not install. The daemon of a Linux server that
 * Orrery set up is restarted over the profile's own ssh instead (#2448).
 */

/** Work the restart would interrupt, named so a person can confirm it. */
export interface DaemonRestartWork {
  /** A run id, or an open ask's id. Echoed back by the confirmation. */
  id: string;
  kind: "run" | "ask";
  /** The run's list name, or the ask's question, shortened. */
  label: string;
  /** For an ask: a live ask holds an agent's turn and is cancelled by the restart; a gate stays open. */
  live?: boolean;
}

export interface DaemonRestartState {
  /**
   * `unavailable`: nothing to offer (no daemon, or a read-only store). `external`: the app did not
   * start this daemon; `command` says what to run instead. `ready`: the button may be shown.
   * `confirm`: work is in progress; `work` names it and the restart waits for this confirmation. `restarting`: in progress. `restarted`: the daemon came back and the app
   * reconnected. `error`: it did not restart, or did not come back; `message` says what to do.
   */
  phase: "unavailable" | "external" | "ready" | "confirm" | "restarting" | "restarted" | "error";
  /** For `confirm`: all the work the restart would interrupt; a view may list the first few. */
  work?: DaemonRestartWork[];
  /**
   * For `confirm`: an opaque token for this confirmation, owned by main and bound to the exact
   * daemon and the work listed. A restart passes it back; it is spent by that attempt.
   */
  confirmation?: string;
  /**
   * For `ready` and `confirm`: the daemon keeps taking new work until it stops (a managed
   * server's), so the restart may also interrupt work that is in no list yet.
   */
  admitting?: boolean;
  /** For `error`: the daemon is held stopped; only quitting and reopening Orrery continues. */
  held?: boolean;
  /** For `external`: what to run where the daemon runs. */
  command?: string;
  message?: string;
}
