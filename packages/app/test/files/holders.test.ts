/** Which connection a cached file belongs to (#2537). */
import type { ConnectionProfile } from "@orrery/protocol/remote-access";
import { describe, expect, it } from "vitest";
import { LOCAL_HOLDER, profileHolder, targetHolder, urlHolder } from "../../src/main/files/holders.js";

const profile = { id: "build", name: "Build", destination: "build.invalid", remotePort: 7717 } as ConnectionProfile;
const profiles = (id: string) => (id === "build" ? profile : undefined);
const shown = { id: "build", name: "Build", destination: "build.invalid" };

describe("the holder of a cached file", () => {
  it("is the profile and the server it points at, not its tunnel's address", () => {
    const a = targetHolder({ source: "saved", url: "http://127.0.0.1:50001", profile: shown }, profiles);
    const b = targetHolder({ source: "saved", url: "http://127.0.0.1:50002", profile: shown }, profiles);
    expect(a).toBe(profileHolder(profile));
    expect(b).toBe(a);
    expect(profileHolder({ ...profile, name: "Renamed" })).toBe(a);
    expect(profileHolder({ ...profile, destination: "other.invalid" })).not.toBe(a);
    expect(profileHolder({ ...profile, remotePort: 7718 })).not.toBe(a);
    expect(targetHolder({ source: "saved", url: "x", profile: { ...shown, id: "gone" } }, profiles)).toBeUndefined();
  });

  it("is the URL for a direct connection, however it was typed, and one for this computer", () => {
    const direct = targetHolder({ source: "env", url: "https://daemon.invalid" }, profiles);
    expect(direct).toBe(urlHolder("https://daemon.invalid/"));
    expect(direct).not.toBe(urlHolder("https://other.invalid"));
    for (const source of ["bundled", "development", "store"] as const)
      expect(targetHolder({ source, url: "http://127.0.0.1:7717" }, profiles)).toBe(LOCAL_HOLDER);
  });

  it("names no host in what is written down", () => {
    for (const holder of [profileHolder(profile), urlHolder("https://daemon.invalid"), LOCAL_HOLDER])
      expect(holder).toMatch(/^[0-9a-f]{64}$/);
  });
});
