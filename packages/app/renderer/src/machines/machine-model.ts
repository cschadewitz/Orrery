/**
 * The words the Machines surface says about each machine (#882), as plain functions with a
 * plain test, like `agents/agent-groups.ts`.
 */
import type {
  FleetCoordinator,
  FleetMachine,
  FleetSnapshot,
  TailnetPresenceView,
} from "../../../src/daemon-connection.js";
import { counted, unit } from "../ui/index.js";

/** "3 of 4 agent sessions · 2 queued", or nothing when the daemon does not report slots (#873). */
export function slotsLabel(slots: FleetMachine["slots"]): string | undefined {
  if (!slots) return undefined;
  const use =
    slots.maxAgentSessions === undefined
      ? counted(slots.inUse, "agent session")
      : unit(unit(slots.inUse, "of"), counted(slots.maxAgentSessions, "agent session"));
  return slots.queued > 0 ? `${use} · ${unit(slots.queued, "queued")}` : use;
}

/**
 * The surface's one line about all of them. A machine that has never answered adds nothing
 * to the counts and is named as unread instead, so a missing machine never reads as idle.
 */
export function fleetSummary(snapshot: FleetSnapshot): string {
  const machines = snapshot.machines;
  const read = machines.filter((m) => m.work);
  const waiting = read.reduce((sum, m) => sum + (m.work?.waiting ?? 0), 0);
  const active = read.reduce((sum, m) => sum + (m.work?.activeTotal ?? 0), 0);
  const parts = [counted(machines.length, "machine"), counted(active, "active run"), unit(waiting, "waiting")];
  const unread = machines.length - read.length;
  if (unread > 0) parts.push(unit(unread, "not read yet"));
  return parts.join(" · ");
}

/** "Last heard …" applies only to a machine that is not live and has something to show. */
export function isStale(machine: FleetMachine): boolean {
  return machine.staleSince !== undefined && machine.state !== "live" && machine.state !== "file";
}

/** One machine's presence on the tailnet (#1230). */
export type MachinePresence = TailnetPresenceView[string];

/** The profile a machine's key names, when it is a saved profile. */
export function machineProfileId(machine: FleetMachine): string | undefined {
  return machine.key.startsWith("profile:") ? machine.key.slice("profile:".length) : undefined;
}

/** What the tailnet says about a machine: a hint beside its connection state, never that state. */
export function presenceText(presence: MachinePresence): string {
  switch (presence.kind) {
    case "online":
      return "Online on your tailnet";
    case "offline":
      return "Offline on your tailnet";
    case "gone":
      return "No longer on your tailnet";
    case "different-machine":
      return "Its tailnet name is now another machine's";
  }
}

/**
 * What a watched machine's coordinator waits on (#1901), or undefined when there is nothing to say:
 * not known (no method, or a denied or failed read: absent), or known empty (every open thread read,
 * none waiting). "2 actions waiting in 1 thread"; "At least …" when the read stopped with threads
 * left unread; and when it stopped with none waiting so far, that the check was incomplete — never
 * silence, which would read as a confirmed empty queue.
 */
export function coordinatorWaitingText(coordinator: FleetCoordinator | undefined): string | undefined {
  if (coordinator === undefined) return undefined;
  if (coordinator.actions === 0) return coordinator.partial ? COORDINATOR_INCOMPLETE : undefined;
  const words = `${counted(coordinator.actions, "action")} waiting in ${counted(coordinator.threads, "thread")}`;
  return coordinator.partial ? `At least ${words}` : words.charAt(0).toUpperCase() + words.slice(1);
}

/** The Machines line for a partial read that found nothing waiting so far (#1901). */
export const COORDINATOR_INCOMPLETE = "Could not check every coordinator thread";

/** A partial read with nothing waiting so far: not known to wait, not known to be clear (#1901). */
export function coordinatorIncomplete(coordinator: FleetCoordinator | undefined): boolean {
  return coordinator !== undefined && coordinator.partial && coordinator.actions === 0;
}
