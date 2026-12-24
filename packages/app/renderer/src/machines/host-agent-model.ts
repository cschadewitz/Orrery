/**
 * The words the Machines surface says about the agents on a managed server (#1236), as plain
 * functions with a plain test, like `machine-model.ts`.
 *
 * Three rules hold here and in `machine-agents.tsx`:
 *
 * - **Only a server Orrery set up.** A profile whose host key is pinned and whose server command is
 *   the launcher a setup makes, `<home>/.local/share/orrery-server/orrery`, or on Windows (#2414)
 *   `<profile>/AppData/Local/orrery-server/orrery.cmd`, as a server command writes it. A profile that
 *   only connected once (its key trusted on first use) or names its own command is not one.
 * - **An agent reads as it does on Agents.** The card fields of the Agents surface (#1369): the
 *   name, then the kind and the id, then the command, verbatim. The kind is the product this
 *   Orrery installs there, from its own list, never read from the server.
 * - **A report belongs to what it was read under.** The connection epoch and the profile's
 *   binding (where it points, its keys, its server command) at the read. A report for another
 *   epoch or binding is never shown, and a status that could not be read is `unknown`.
 */
import type { HostAgentState } from "@orrery/design";
import type { HostAgentView, ProfileResult, RemoteProfileView } from "../../../src/daemon-connection.js";

/** The managed launcher a setup makes, in plain path characters (`launcherCommand`). */
const MANAGED_LAUNCHER =
  /^(?:(?:\/[A-Za-z0-9._-]+)+\/\.local\/share\/orrery-server\/orrery|[A-Za-z]:(?:\/[A-Za-z0-9._-]+)+\/AppData\/Local\/orrery-server\/orrery\.cmd)$/;

/** Whether the profile names a server Orrery set up: its key pinned and its launcher the managed one. */
export function managedServer(profile: RemoteProfileView): boolean {
  const command = profile.serverCommand;
  return (
    profile.hostKeyPinned &&
    profile.hostKeyMissing !== true &&
    command !== undefined &&
    MANAGED_LAUNCHER.test(command) &&
    !command.split("/").some((part) => part === "." || part === "..")
  );
}

/**
 * Everything about a profile a report depends on: where it points, through what, with which
 * keys, and which server it runs. Any change to one of these drops the report.
 */
export function profileBinding(profile: RemoteProfileView): string {
  return JSON.stringify([
    profile.id,
    profile.destination,
    profile.sshPort ?? null,
    profile.identityFile ?? null,
    profile.jump?.destination ?? null,
    profile.jump?.sshPort ?? null,
    profile.jump?.identityFile ?? null,
    profile.remotePort,
    profile.serverCommand ?? null,
    profile.serverConfig ?? null,
    profile.tailnet?.node ?? null,
    profile.hostKeyPinned,
    profile.hostKeyMissing === true,
  ]);
}

/** One read of a server's agents, with what it was read under. */
export interface AgentReport {
  profileId: string;
  epoch: number;
  binding: string;
  /** When the read answered, as this computer's clock had it. */
  at: string;
  result: ProfileResult<HostAgentView[]>;
}

/**
 * Whether a report still belongs: the same epoch, and the profile as it is now has the binding
 * it was read under. A profile that is gone, or no longer a managed server, has none.
 */
export function reportBelongs(report: AgentReport | undefined, epoch: number, profile: RemoteProfileView | undefined) {
  return (
    report !== undefined &&
    profile !== undefined &&
    managedServer(profile) &&
    report.profileId === profile.id &&
    report.epoch === epoch &&
    report.binding === profileBinding(profile)
  );
}

/** One agent's state there. Nothing is inferred: a sign-in the server could not tell is unknown. */
export function hostAgentState(agent: HostAgentView): Exclude<HostAgentState, "unknown"> {
  if (agent.problem !== undefined) return "not-usable";
  if (!agent.installed) return "not-installed";
  if (agent.signedIn === "yes") return "signed-in";
  if (agent.signedIn === "no") return "signed-out";
  return "sign-in-unknown";
}

/** An agent on a server, in the Agents card's fields. */
export interface HostAgentCard {
  /** The id its `agents:` entry has there. */
  id: string;
  /** Its display name, when it is not the id. */
  name?: string;
  /** The kind, then the id when a name stood in for it, then the installed version. */
  about: string;
  /** The executable its entry runs, once installed. */
  command?: string;
  state: Exclude<HostAgentState, "unknown">;
  /** Why the install there cannot be used. */
  problem?: string;
}

export function hostAgentCard(agent: HostAgentView): HostAgentCard {
  const id = agent.entry?.id ?? agent.agent;
  const name = agent.entry?.name ?? agent.name;
  const named = name !== id;
  const state = hostAgentState(agent);
  const about = [
    agent.name,
    named ? id : undefined,
    agent.installed && agent.problem === undefined ? `version ${agent.version}` : undefined,
  ].filter((part): part is string => part !== undefined);
  return {
    id,
    ...(named ? { name } : {}),
    about: about.join(" · "),
    ...(agent.entry && agent.installed ? { command: agent.entry.command } : {}),
    state,
    ...(agent.problem !== undefined ? { problem: agent.problem } : {}),
  };
}
