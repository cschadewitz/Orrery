/**
 * Which machine a saved profile reaches, as Add a machine's next steps bind to it (#1233).
 * Plain TypeScript, no JSX, so app tests can hold it to the protocol's own derivation.
 */
import type { RemoteProfileView, ServerInspectionView } from "../../../src/daemon-connection.js";

/**
 * The profile as a setup confirmed for it leaves it: its server command is the launcher in the
 * confirmed directory, and it names no server config (the managed launcher passes it). Mirrors
 * `launcherCommand` in `@orrery/protocol/server-setup`, which is not renderer code; a test holds
 * the two to the same answer.
 */
export function setUpProfile(
  profile: RemoteProfileView,
  inspection: Pick<ServerInspectionView, "root" | "os">,
): RemoteProfileView {
  const windows = inspection.os === "windows";
  const sep = windows ? "\\" : "/";
  let end = inspection.root.length;
  while (end > 0 && inspection.root[end - 1] === sep) end -= 1;
  const launcher = `${inspection.root.slice(0, end)}${sep}${windows ? "orrery.cmd" : "orrery"}`;
  const { serverConfig: _config, ...rest } = profile;
  return { ...rest, serverCommand: windows ? launcher.replace(/\\/g, "/") : launcher };
}

/**
 * Everything that decides which machine a profile reaches and how: two views with the same
 * binding reach the same machine the same way (#1233 review).
 */
export function profileBinding(profile: RemoteProfileView): string {
  const hop = (h: { destination: string; sshPort?: number; identityFile?: string }) => [
    h.destination,
    h.sshPort ?? null,
    h.identityFile ?? null,
  ];
  return JSON.stringify([
    hop(profile),
    profile.jump ? hop(profile.jump) : null,
    profile.remotePort,
    profile.serverCommand ?? null,
    profile.serverConfig ?? null,
    profile.tailnet?.node ?? null,
  ]);
}
