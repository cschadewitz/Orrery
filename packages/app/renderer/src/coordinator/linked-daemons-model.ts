/**
 * The linked daemons in a coordinator thread's header, as plain arithmetic (#1901; incubating flag
 * `coordinator`, protocol 2.89's `coordinator.daemons.list`, #1898; link owners #1899).
 *
 * Each row is what the focused daemon found when it checked the link for this caller, said as it
 * was found, never improved on:
 *
 * - **Reachable** only when the daemon says it answered every check just now; otherwise
 *   **unreachable**, with when it was last heard (or that it never was), never a guess from an
 *   earlier answer.
 * - **Refused** when the daemon would send it nothing: the link is not this person's (another
 *   person enrolled it, or its record names nobody), its enrollment, route, credential or workspace
 *   changed, or it is not configured. A refused row shows its name and the daemon's own sentence,
 *   and none of the store, version or timing facts: those would describe a store this person has no
 *   verified claim on. Where enrolling it again is the way back, the row says so.
 * - **The link kind** says how it is reached: this daemon, dialled over SSH, or relayed through
 *   this app, which reaches it only while the app is open.
 *
 * Nothing here reads the bridge or React: `use-linked-daemons.ts` reads, the panel draws.
 */
import {
  COORDINATOR_DAEMONS_LIST_METHOD,
  type CoordinatorDaemonView,
  type LinkedDaemonProblem,
} from "@orrery/protocol";
import type { ConnectionState } from "@orrery/design";
import { counted, unit } from "../ui/index.js";

/** Whether the focused daemon lists its linked daemons for this caller, from `hello.methods`. */
export function linkedDaemonsSupported(methods: readonly string[]): boolean {
  return methods.includes(COORDINATOR_DAEMONS_LIST_METHOD);
}

/** How a row stands, in the order a person needs to act on it. */
export type LinkedDaemonState = "reachable" | "unreachable" | "refused";

/** One linked daemon as the header draws it. */
export interface LinkedDaemonRow {
  id: string;
  /** This daemon's name for it (`remotes[].name`), never what the remote says of itself. */
  name: string;
  state: LinkedDaemonState;
  /** How it is reached, in words. */
  link: string;
  /** Reached through this app's relay: only while the app is open. */
  whileAppOpen: boolean;
  /** When it last answered every check; absent when refused, or never heard. */
  lastHeardAt?: string;
  /** When the daemon last tried it; absent when refused. */
  checkedAt?: string;
  /** Why it is not reachable, in the daemon's words. */
  problem?: string;
  /** Enrolling it again for the coordinator is the way back. */
  enrollAgain: boolean;
}

/** The problems that mean the daemon refused the link itself, before sending anything. */
const REFUSED: ReadonlySet<LinkedDaemonProblem> = new Set([
  "not-configured",
  "profile-invalid",
  "not-enrolled",
  "enrollment-unreadable",
  "route-changed",
  "workspace-changed",
  "credential-missing",
  "credential-expired",
  "authority-changed",
  "refused",
]);

/**
 * The problems enrolling the remote again (`orrery remote enroll <id> --coordinator`, or Settings)
 * puts right: a link enrolled by another person or by nobody on record (#1899) included, since a
 * new enrollment records this person as its owner.
 */
const ENROLL_AGAIN: ReadonlySet<LinkedDaemonProblem> = new Set([
  "not-enrolled",
  "enrollment-unreadable",
  "route-changed",
  "workspace-changed",
  "credential-missing",
  "credential-expired",
  "authority-changed",
  "refused",
]);

/** The link kind in words. */
export function linkWords(link: CoordinatorDaemonView["link"]): string {
  switch (link) {
    case "here":
      return "this daemon";
    case "dial":
      return "over SSH";
    case "relay":
      return "through this app";
  }
}

/** One row, from the daemon's view of it. */
export function linkedDaemonRow(view: CoordinatorDaemonView): LinkedDaemonRow {
  const reason = view.problem?.reason;
  const refused = !view.reachable && reason !== undefined && REFUSED.has(reason);
  const base = {
    id: view.id,
    name: view.name,
    link: linkWords(view.link),
    whileAppOpen: view.link === "relay",
    enrollAgain: reason !== undefined && !view.reachable && ENROLL_AGAIN.has(reason),
  };
  if (refused) return { ...base, state: "refused", problem: view.problem!.message };
  return {
    ...base,
    state: view.reachable ? "reachable" : "unreachable",
    ...(view.lastHeardAt !== undefined ? { lastHeardAt: view.lastHeardAt } : {}),
    ...(view.checkedAt !== undefined ? { checkedAt: view.checkedAt } : {}),
    ...(!view.reachable && view.problem !== undefined ? { problem: view.problem.message } : {}),
  };
}

/**
 * The rows the header lists: every linked daemon, without `here` (the header already names the
 * daemon the thread lives on), in the daemon's order.
 */
export function linkedDaemonRows(daemons: readonly CoordinatorDaemonView[]): LinkedDaemonRow[] {
  return daemons.filter((daemon) => daemon.link !== "here").map(linkedDaemonRow);
}

/** The header's one-line summary: "2 linked daemons · 1 unreachable · 1 refused". */
export function linkedSummary(rows: readonly LinkedDaemonRow[]): string {
  if (rows.length === 0) return "No linked daemons";
  const count = (state: LinkedDaemonState) => rows.filter((row) => row.state === state).length;
  const parts = [counted(rows.length, "linked daemon")];
  const unreachable = count("unreachable");
  const refused = count("refused");
  if (unreachable > 0) parts.push(unit(unreachable, "unreachable"));
  if (refused > 0) parts.push(unit(refused, "refused"));
  return parts.join(" · ");
}

/**
 * The connection glyph and colour a row borrows (its word is the row's own): reachable is a live
 * link, unreachable a lost one, refused one that will not be used as it stands. Existing glyphs
 * only, so the bundled symbol face needs nothing new.
 */
export function stateConnection(state: LinkedDaemonState): ConnectionState {
  return state === "reachable" ? "live" : state === "unreachable" ? "disconnected" : "mismatch";
}
