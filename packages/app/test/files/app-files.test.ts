/** When a connection's files leave this computer (#2537), with a real cache folder and a small real daemon. */
import { mkdtempSync, readdirSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import type { ConnectionProfile } from "@orrery/protocol/remote-access";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { DaemonClient } from "../../src/client/daemon-client.js";
import type { DaemonTargetSnapshot } from "../../src/daemon-connection.js";
import { AppFiles } from "../../src/main/files/app-files.js";
import { FakeDaemon, sha256 } from "./fake-daemon.js";

const build = { id: "build", name: "Build", destination: "build.invalid", remotePort: 7717 } as ConnectionProfile;
const profileTarget = {
  source: "saved" as const,
  profile: { id: "build", name: "Build", destination: "build.invalid" },
};

let dir: string;
let daemon: FakeDaemon;
let app: AppFiles;
let target: DaemonTargetSnapshot;
let authority: number | undefined;
let profiles: ConnectionProfile[];
let urls: string[];
const errors = vi.fn();

beforeEach(async () => {
  dir = mkdtempSync(join(tmpdir(), "orrery-files-"));
  daemon = await FakeDaemon.start();
  target = { epoch: 1, url: daemon.url, source: "env", environmentOverride: false };
  authority = 1;
  profiles = [build];
  urls = [daemon.url];
  const client = new DaemonClient(daemon.url);
  app = new AppFiles({
    dir,
    write: (work) => work(),
    onError: errors,
    target: () => target,
    authority: () => authority,
    client: () => client,
    methods: () => daemon.methods,
    fileFields: () => daemon.fileFields,
    profile: (id) => profiles.find((profile) => profile.id === id),
    saved: () => ({ profiles, urls }),
  });
  app.start();
});
afterEach(async () => {
  await app.close();
  await daemon.stop();
  rmSync(dir, { recursive: true, force: true });
  expect(errors).not.toHaveBeenCalled();
});

/** Show a file over the current connection, so that it is kept for it. */
async function show(text: string): Promise<string> {
  const handle = await app.files.open(1, { ref: daemon.add(text, "image/png", Buffer.from(text)) });
  if (handle.state !== "ready") throw new Error(handle.state);
  const response = await app.files.handle({ url: handle.url, method: "GET", headers: new Headers() }, 1);
  expect(await response.text()).toBe(text);
  app.files.release(1, handle.url);
  return sha256(Buffer.from(text));
}
function connectTo(next: Partial<DaemonTargetSnapshot>): void {
  target = { epoch: target.epoch + 1, url: daemon.url, source: "saved", environmentOverride: false, ...next };
  app.connectionChanged();
}
const kept = () => readdirSync(dir).filter((name) => /^[0-9a-f]{64}$/.test(name));
const eventually = (hashes: string[]) => vi.waitFor(() => expect(kept().sort()).toEqual([...hashes].sort()));

it("says whether the credential may read the workspaces of runs (#2541)", async () => {
  await expect(app.workspaces()).rejects.toThrow();
  daemon.principal = "tester";
  await expect(app.workspaces()).resolves.toBe(false);
  daemon.permissions = ["runs.read", "files.read"];
  await expect(app.workspaces()).resolves.toBe(true);
});

it("are asked about again with what this daemon takes, and no more (#2545)", async () => {
  const handle = await app.files.open(1, { ref: daemon.add("a", "image/png", Buffer.from("a")) });
  const url = handle.state === "ready" ? handle.url : "";
  await expect(app.files.newer(1, url)).resolves.toEqual({ state: "same" });
  daemon.fileFields = ["knownHash"];
  await expect(app.files.newer(1, url)).resolves.toEqual({ state: "same" });
  expect(daemon.known).toEqual([undefined, undefined, sha256(Buffer.from("a"))]);
});

describe("a connection's files", () => {
  it("stay while it is saved, also while another one is on screen", async () => {
    const direct = await show("direct");
    connectTo(profileTarget);
    const profile = await show("profile");
    connectTo({ source: "bundled" });
    const local = await show("local");
    await eventually([direct, profile, local]);
  });

  it("go when it is removed, or its profile points at another server", async () => {
    const direct = await show("direct");
    connectTo(profileTarget);
    await show("profile");
    connectTo({ source: "bundled" });
    profiles = [{ ...build, destination: "other.invalid" }];
    app.savedChanged();
    await eventually([direct]);
    urls = [];
    app.savedChanged();
    await eventually([]);
  });

  it("go when its credential is removed or refused, and another connection's stay", async () => {
    const direct = await show("direct");
    connectTo(profileTarget);
    const profile = await show("profile");
    app.forgetUrl(`${daemon.url}/`);
    await eventually([profile]);
    app.forgetProfile("build");
    app.forgetProfile("unknown");
    await eventually([]);
    expect(direct).not.toBe(profile);
  });

  it("go when the daemon on screen refuses the credential, and nothing is served until it accepts one", async () => {
    connectTo(profileTarget);
    await show("shared");
    connectTo({ source: "bundled" });
    const local = await show("local");
    const handle = await app.files.open(1, { ref: { kind: "artifact", artifactId: "local" } });
    authority = undefined;
    app.connectionChanged();
    await vi.waitFor(() => expect(kept()).not.toContain(local));
    expect(kept()).toHaveLength(1);
    const url = handle.state === "ready" ? handle.url : "";
    expect((await app.files.handle({ url, method: "GET", headers: new Headers() }, 1)).status).toBe(404);
    await expect(app.files.open(1, { ref: { kind: "artifact", artifactId: "local" } })).rejects.toThrow();
    authority = 2;
    app.connectionChanged();
    await show("local");
  });
});
