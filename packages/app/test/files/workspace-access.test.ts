/**
 * When the app signs in again so that workspace files work (#2540), and what a page is told that
 * asked for one: `AppFiles` over a small real daemon. How it signs in is `workspace-files-sign-in-2540`'s.
 */
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import type { FileRef } from "@orrery/protocol";
import type { ConnectionProfile } from "@orrery/protocol/remote-access";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { DaemonClient } from "../../src/client/daemon-client.js";
import type { DaemonTargetSnapshot } from "../../src/daemon-connection.js";
import { AppFiles } from "../../src/main/files/app-files.js";
import type { FilesRenewal, FilesRenewalContext } from "../../src/main/remote-profiles.js";
import { FakeDaemon } from "./fake-daemon.js";

const DETAIL = "This sign-in may not read workspace files: it lacks the files.read permission.";
const lab = { id: "lab", name: "Lab", destination: "lab.invalid", remotePort: 7717 } as ConnectionProfile;
const source: FileRef = { kind: "workspace", runId: "run", path: "plot.png" };
const picture = Buffer.from("a picture");

let dir: string;
let daemon: FakeDaemon;
let app: AppFiles;
let client: DaemonClient;
let target: DaemonTargetSnapshot;
let state: { up: boolean; steady: boolean; version: string | undefined };
let renew: ReturnType<typeof vi.fn<(profile: string, context: FilesRenewalContext) => Promise<FilesRenewal>>>;
const handOver = vi.fn(async () => true);
const log = vi.fn();

const make = (removesOnly = false): AppFiles =>
  new AppFiles({
    dir,
    write: (work) => work(),
    onError: (message) => expect.unreachable(message),
    target: () => target,
    authority: () => 1,
    client: () => client,
    methods: () => daemon.methods,
    profile: () => lab,
    saved: () => ({ profiles: [lab], urls: [daemon.url] }),
    removesOnly,
    signIn: {
      up: () => state.up,
      steady: () => state.steady,
      daemonVersion: () => state.version,
      renew,
      handOver,
      log,
    },
  });

beforeEach(async () => {
  dir = mkdtempSync(join(tmpdir(), "orrery-workspace-access-"));
  daemon = await FakeDaemon.start();
  daemon.permissions = ["orrery.read"];
  daemon.files.set("run/plot.png", { name: "plot.png", mediaType: "image/png", bytes: picture });
  daemon.add("artifact", "image/png", picture);
  client = new DaemonClient(daemon.url);
  target = {
    epoch: 1,
    url: daemon.url,
    source: "saved",
    environmentOverride: false,
    profile: { id: "lab", name: "Lab", destination: "lab.invalid" },
    identity: daemon.identity,
  };
  state = { up: true, steady: true, version: "1.0.0" };
  renew = vi.fn(async () => {
    daemon.permissions = ["orrery.read", "files.read"];
    return "renewed";
  });
  app = make();
});
afterEach(async () => {
  await app.close();
  await daemon.stop();
  rmSync(dir, { recursive: true, force: true });
  vi.clearAllMocks();
});
const settle = () => new Promise((resolve) => setTimeout(resolve, 20));

describe("signing in again", () => {
  it("is tried once for each connection, when it is up", async () => {
    app.reachabilityChanged();
    // Not before the app has started.
    expect(renew).not.toHaveBeenCalled();
    state.up = false;
    app.start();
    app.reachabilityChanged();
    expect(renew).not.toHaveBeenCalled();
    state.up = true;
    app.reachabilityChanged();
    expect(renew).toHaveBeenCalledExactlyOnceWith("lab", expect.objectContaining({ daemonVersion: "1.0.0" }));
    app.reachabilityChanged();
    await settle();
    app.reachabilityChanged();
    app.updateEnded();
    expect(renew).toHaveBeenCalledOnce();
    expect(log.mock.calls).toEqual([["Signed in again to SSH profile lab, so that it may read workspace files"]]);
    // The daemon started again: another one, for all the app knows.
    target = { ...target, epoch: 2 };
    app.reachabilityChanged();
    expect(renew).toHaveBeenCalledTimes(2);
    await settle();
  });

  it("waits until nothing is changing or updating the connection, and stops when that begins", async () => {
    state.steady = false;
    app.start();
    app.reachabilityChanged();
    expect(renew).not.toHaveBeenCalled();
    state.steady = true;
    app.updateEnded();
    expect(renew).toHaveBeenCalledOnce();
    const { mayGoOn, handOver: move } = renew.mock.calls[0]![1];
    expect(mayGoOn()).toBe(true);
    state.steady = false;
    expect(mayGoOn()).toBe(false);
    state.steady = true;
    target = { ...target, epoch: 2 };
    expect(mayGoOn()).toBe(false);
    // The stream of the client it was tried on moves, not of whichever is there now.
    const before = client;
    client = new DaemonClient(daemon.url);
    await move();
    expect(handOver).toHaveBeenCalledExactlyOnceWith(before);
    await settle();
  });

  it.each<[string, () => void]>([
    [
      "a daemon without workspace files",
      () => (daemon.methods = daemon.methods.filter((name) => name !== "files.read")),
    ],
    [
      "the app's own daemon",
      () => (target = { epoch: 1, url: daemon.url, source: "bundled", environmentOverride: false }),
    ],
    ["a daemon at a URL", () => (target = { epoch: 1, url: daemon.url, source: "saved", environmentOverride: false })],
    ["a daemon that has not said which it is", () => delete (target as { identity?: unknown }).identity],
    ["a daemon that has not said its version", () => (state.version = undefined)],
  ])("is never tried with %s", async (_which, change) => {
    change();
    app.start();
    app.reachabilityChanged();
    app.updateEnded();
    await app.files.open(1, { ref: source }).catch(() => undefined);
    expect(renew).not.toHaveBeenCalled();
  });

  it("is never tried while the flag is off and files are only deleted", async () => {
    await app.close();
    app = make(true);
    app.start();
    app.reachabilityChanged();
    app.updateEnded();
    await settle();
    expect(renew).not.toHaveBeenCalled();
  });

  it("says nothing when it came to nothing", async () => {
    renew.mockResolvedValue("not-offered");
    app.start();
    await settle();
    expect(renew).toHaveBeenCalledOnce();
    renew.mockRejectedValue(new Error("the app is closing"));
    target = { ...target, epoch: 2 };
    app.reachabilityChanged();
    await settle();
    expect(renew).toHaveBeenCalledTimes(2);
    expect(log).not.toHaveBeenCalled();
  });
});

describe("a page that asks for a workspace file", () => {
  it("waits for the sign-in that is under way, and gets the file", async () => {
    let done: () => void = () => undefined;
    const under = new Promise<void>((resolve) => (done = resolve));
    renew.mockImplementation(async () => {
      await under;
      daemon.permissions = ["files.read"];
      return "renewed";
    });
    app.start();
    let answered = false;
    const opening = app.files.open(1, { ref: source }).finally(() => (answered = true));
    await settle();
    expect(answered).toBe(false);
    done();
    await expect(opening).resolves.toMatchObject({ state: "ready", name: "plot.png" });
  });

  it("is told which permission is missing when the sign-in stays as it is", async () => {
    renew.mockResolvedValue("not-in-preset");
    app.start();
    await expect(app.files.open(1, { ref: source })).resolves.toEqual({ state: "not-permitted", detail: DETAIL });
    // Only workspace files need it.
    await expect(app.files.open(1, { ref: { kind: "artifact", artifactId: "artifact" } })).resolves.toMatchObject({
      state: "ready",
    });
  });

  it("is told so over a URL as well, where the app never signs in again", async () => {
    target = { epoch: 1, url: daemon.url, source: "saved", environmentOverride: false };
    app.start();
    await expect(app.files.open(1, { ref: source })).resolves.toEqual({ state: "not-permitted", detail: DETAIL });
    expect(renew).not.toHaveBeenCalled();
  });

  it("keeps the daemon's refusal when the permission is not what is missing, or it cannot be found out", async () => {
    renew.mockResolvedValue("held");
    app.start();
    await settle();
    const asked = vi.spyOn(client, "call");
    // The credential holds it, and this file is refused all the same.
    daemon.permissions = ["files.read"];
    const refused = Object.assign(new Error("no"), { error: { code: "AUTH_FORBIDDEN", message: "no" } });
    asked.mockRejectedValueOnce(refused);
    await expect(app.files.open(1, { ref: source })).rejects.toBe(refused);
    asked.mockRejectedValueOnce(refused).mockRejectedValueOnce(new Error("nobody answers"));
    await expect(app.files.open(1, { ref: source })).rejects.toBe(refused);
  });
});
