/**
 * The stable half of a retained intent's scope: which daemon this is, independent of this connection.
 *
 * One rule for every protected journal (run intents, guided launches, checkpoint recoveries), so a launch
 * retained by one path is seen by the others: workflow rename and delete reads both kinds in one scope.
 */
import { createHash } from "node:crypto";
import { daemonEndpoint, type DaemonTargetSnapshot } from "../daemon-connection.js";

/** A profile connection's verified server (`Workspace.profileEndpoint`). */
export interface VerifiedEndpoint {
  id: string;
  /** The SSH server and jump chain the profile's pins vouch for (`serverKey`). */
  server: string;
  remotePort: number;
  /**
   * The pins the lease's tunnel sealed (`ProfileLease.pinnedKeys`): fixed while the lease
   * lives, changed only by a real pin replacement. Never the last-observed host key, which
   * any stream's ssh output can update.
   */
  pins: string;
}

const SSH = "ssh:";

/**
 * An SSH profile's tunnel listens on a new loopback port each time, so a profile is named by
 * its verified server instead: the profile, the SSH server and jump chain its pins vouch for,
 * the daemon's remote port and the sealed pins its tunnel verifies every stream against.
 * Pointing the profile elsewhere, or replacing its pins, is a different target, whose intents stay hidden and
 * block the same work until the original is reached again. Workspace and principal come from
 * verified discovery beside it, and the connection epoch stays a separate in-flight guard
 * (`assertCurrent`).
 */
export function intentTarget(
  target: Pick<DaemonTargetSnapshot, "source" | "url" | "profile">,
  bundledPath: string,
  endpoint: VerifiedEndpoint | undefined,
): string {
  if (target.profile) {
    if (!endpoint || endpoint.id !== target.profile.id)
      throw new Error("The SSH connection has not verified its server yet. Refresh before continuing.");
    return `${SSH}${JSON.stringify([endpoint.id, endpoint.server, endpoint.remotePort, endpoint.pins])}`;
  }
  return target.source === "bundled" ? `bundled:${bundledPath}` : daemonEndpoint(target.url);
}

/**
 * Whether `retained` may be how a release before #2396 named an SSH connection, seen from the one `current`
 * names: by a tunnel's own loopback address, which later connections do not have again. The address proves no
 * server, so this only ever explains a refusal: matching workspace and principal are not evidence either.
 */
export function formerTunnelTarget(retained: string, current: string): boolean {
  return current.startsWith(SSH) && /^http:\/\/127\.0\.0\.1:\d+$/.test(retained);
}

/** A target as the renderer may see it: an SSH one keeps its identity as a digest, never its pinned keys. */
export function shownTarget(target: string, profile: DaemonTargetSnapshot["profile"]): string {
  if (!profile) return target;
  return `${SSH}${profile.destination}#${createHash("sha256").update(target).digest("hex").slice(0, 16)}`;
}
