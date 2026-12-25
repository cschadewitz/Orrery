/**
 * Which connection a cached file belongs to (#2537). The cache's index has to say so across
 * restarts, and it is a plain file, so a connection is written down as a digest: it can be
 * compared and names no host.
 *
 * A profile that is pointed at another server or port is another connection. Every daemon on
 * this computer the app runs or finds by itself counts as one.
 */
import { createHash } from "node:crypto";
import type { ConnectionProfile } from "@orrery/protocol/remote-access";
import { daemonEndpoint, type DaemonTargetSnapshot } from "../../daemon-connection.js";
import { serverKey } from "../remote-credentials.js";

function digest(...parts: readonly (string | number)[]): string {
  return createHash("sha256").update(JSON.stringify(parts)).digest("hex");
}

export const LOCAL_HOLDER = digest("local");

export function urlHolder(url: string): string {
  let endpoint = url;
  try {
    endpoint = daemonEndpoint(url);
  } catch {
    // Not a daemon's address: no connection is opened to it, so its digest matches none.
  }
  return digest("url", endpoint);
}

export function profileHolder(profile: ConnectionProfile): string {
  return digest("profile", profile.id, serverKey(profile), profile.remotePort);
}

/** The connection a target is. `undefined`: its profile is not there, so nothing can be kept for it. */
export function targetHolder(
  target: Pick<DaemonTargetSnapshot, "source" | "url" | "profile">,
  profile: (id: string) => ConnectionProfile | undefined,
): string | undefined {
  if (target.profile) {
    const saved = profile(target.profile.id);
    return saved && profileHolder(saved);
  }
  return target.source === "env" || target.source === "saved" ? urlHolder(target.url) : LOCAL_HOLDER;
}
