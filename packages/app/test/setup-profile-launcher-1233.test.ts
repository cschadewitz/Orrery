/**
 * The renderer's `setUpProfile` (#1233) expects the server command setup writes, without
 * importing `@orrery/protocol/server-setup` (node code, not for the renderer). This holds the
 * renderer's copy to the protocol's own `launcherCommand`.
 */
import { describe, expect, it } from "vitest";
import { launcherCommand } from "@orrery/protocol/server-setup";
import { setUpProfile } from "../renderer/src/daemon-connection/profile-binding.js";

const ROOT = "/home/casey/.local/share/orrery-server";
const profile = {
  id: "lab",
  name: "Lab",
  destination: "casey@lab",
  sshPort: 2222,
  remotePort: 6722,
  serverCommand: "orrery",
  serverConfig: "/etc/orrery.yaml",
  hasCredential: true,
  hostKeyPinned: true,
};

describe("setUpProfile", () => {
  it.each([
    [ROOT, undefined],
    [`${ROOT}//`, undefined],
    ["C:\\Users\\casey\\AppData\\Local\\orrery-server", "windows" as const],
    ["C:\\Users\\casey\\AppData\\Local\\orrery-server\\", "windows" as const],
  ])("expects the launcher in %s that the protocol derives", (root, os) => {
    const after = setUpProfile(profile, { root, ...(os ? { os } : {}) });
    expect(after.serverCommand).toBe(launcherCommand(root, os ?? "linux"));
    expect(after.serverConfig).toBeUndefined();
    expect(after).toMatchObject({ destination: "casey@lab", sshPort: 2222, remotePort: 6722 });
  });
});
