/**
 * A profile that was signed in before its server had workspace files opens one after the server's
 * update (#2540), with nothing said and nothing asked: the real `orrery serve` and the real `orrery
 * auth` run through a shell as sshd runs them, the app's own tunnel, credential store, connection and
 * file addresses. What is stood in for is the `ssh` program (`files/stand-in-ssh.ts`) and the keychain.
 *
 * Needs `pnpm run build` (the server is `packages/cli/dist/main.js`); CI builds before it tests.
 */
import { mkdtempSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import type { ConnectionProfileInput, SecretCipher } from "@orrery/protocol/remote-access";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { z } from "zod";
import { DaemonClient } from "../src/client/daemon-client.js";
import type { DaemonSubscription } from "../src/client/subscription.js";
import { ConnectionMachine } from "../src/main/connection-state.js";
import { ConnectionTarget } from "../src/main/connection-target.js";
import { AppFiles } from "../src/main/files/app-files.js";
import { RemoteProfiles } from "../src/main/remote-profiles.js";
import { Workspace } from "../src/main/workspace.js";
import { OwnServer } from "./files/own-server.js";
import { standInSsh } from "./files/stand-in-ssh.js";

const cipher: SecretCipher = {
  isEncryptionAvailable: () => true,
  encryptString: (value) => Buffer.from(value.split("").reverse().join("")),
  decryptString: (value) => value.toString().split("").reverse().join(""),
};

let dir: string;
let server: OwnServer;
let ssh: { bin: string; log: string };
const cleanup: (() => Promise<void> | void)[] = [];
beforeEach(() => {
  dir = mkdtempSync(join(tmpdir(), "orrery-workspace-files-"));
  cleanup.push(() => rmSync(dir, { recursive: true, force: true }));
  server = new OwnServer(join(dir, "server"));
  cleanup.push(() => server.stop());
  ssh = standInSsh(dir);
});
afterEach(async () => {
  for (const step of cleanup.splice(0).reverse()) await step();
});

/** What ran on the server, without the path of its command line. */
const ran = () =>
  readFileSync(ssh.log, "utf8")
    .split("\n")
    .filter((line) => line.startsWith("$ "))
    .map((line) => line.replace(`$ ${server.command}`, "orrery"));

/** The app, as `main/index.ts` puts these parts together. */
function launch() {
  const profiles = new RemoteProfiles({
    dir: join(dir, "app", "remote-daemons"),
    cipher,
    hostname: "live-desktop",
    sshBinary: join(ssh.bin, "ssh"),
  });
  const states: string[] = [];
  const grants: (number | undefined)[] = [];
  const log = vi.fn();
  const heard = vi.fn();
  // One started this way is asked later: nothing here is made before all of it is there.
  const parts = {} as { files: AppFiles };
  const connection = new ConnectionMachine({
    hello: () => workspace.client.hello("orrery-app/test"),
    onChange: (snapshot) => {
      states.push(snapshot.state);
      parts.files?.reachabilityChanged();
    },
    onAuthority: (authority) => {
      grants.push(authority);
      parts.files?.connectionChanged();
    },
  });
  const workspace: Workspace = new Workspace({
    openProfile: (id) => profiles.open(id),
    defaultPath: () => undefined,
    defaultUrl: "http://127.0.0.1:1",
    findEntry: () => undefined,
    start: () => Promise.reject(new Error("no bundled daemon in this test")),
    client: (url, options) => {
      const client: DaemonClient = new DaemonClient(url, options.transport?.fetch ?? fetch, {
        ...(options.auth ? { auth: options.auth, requireAuthentication: true } : {}),
        ...(options.transport ? { socket: options.transport.socket } : {}),
        onAuthFailure: () => {
          if (workspace.client === client) connection.authenticationFailed();
        },
        onHello: (hello) => {
          if (workspace.client !== client) return;
          workspace.observeHello(client, hello);
          connection.acceptHello(hello);
        },
      });
      return client;
    },
    subscribe: (client): DaemonSubscription =>
      client.subscribe({
        params: {},
        onNotification: heard,
        onState: (state, retries) => connection.linkChanged(state, retries),
      }),
    onSwitch: (fileMode) => connection.reset(fileMode),
    onSnapshot: () => undefined,
    onDaemonGone: () => connection.daemonExited(),
    onTarget: () => parts.files?.connectionChanged(),
  });
  const target = new ConnectionTarget({
    prepare: (request, source) => workspace.prepareConnection(request, source),
    save: () => undefined,
    guard: async () => true,
    release: () => undefined,
  });
  parts.files = new AppFiles({
    dir: join(dir, "app", "remote-files"),
    write: (work) => work(),
    onError: (message, cause) => {
      throw new Error(message, { cause });
    },
    target: () => workspace.connectionTarget,
    authority: () => connection.authority,
    client: () => workspace.client,
    methods: () => (connection.current.versions ? (connection.current.methods ?? []) : undefined),
    profile: (id) => profiles.get(id),
    saved: () => ({ profiles: profiles.list().flatMap(({ id }) => profiles.get(id) ?? []), urls: [] }),
    offline: () => connection.current.state !== "live",
    signIn: {
      up: () => connection.current.state === "live" && workspace.subscription?.state === "live",
      steady: () => workspace.steady,
      daemonVersion: () => connection.current.orreryVersion,
      renew: (profile, context) => profiles.renewForFiles(profile, context),
      handOver: (client) => workspace.reopenStream(client),
      log,
    },
  });
  parts.files.start();
  let gone = false;
  const quit = async () => {
    if (gone) return;
    gone = true;
    await parts.files.close();
    await workspace.close();
    connection.close();
    await profiles.close();
  };
  cleanup.push(quit);
  const connect = async () => {
    await target.connect({ profile: "lab" });
    await vi.waitFor(() => expect(connection.current).toMatchObject({ state: "live", versions: {} }), {
      timeout: 20_000,
    });
  };
  const { files } = parts;
  const read = async (url: string) => {
    const response = await files.files.handle({ url, method: "GET", headers: new Headers() }, 1);
    return Buffer.from(await response.arrayBuffer());
  };
  const start = async () =>
    (await workspace.client.call("runs.start", { workflowId: "gated" }, z.object({ runId: z.string() }))).runId;
  return { profiles, workspace, connection, files, states, grants, log, heard, connect, start, read, quit };
}

/** Signed in, and with a run of its own, while the server had no workspace files. */
async function beforeTheUpdate(profile: Partial<ConnectionProfileInput> = {}): Promise<string> {
  await server.start(false);
  const app = launch();
  app.profiles.save({
    name: "Lab",
    destination: "casey@lab",
    remotePort: server.port,
    serverCommand: server.command,
    serverConfig: server.config,
    ...profile,
  });
  await app.connect();
  expect(app.connection.current.methods).not.toContain("files.read");
  const runId = profile.readOnly ? "" : await app.start();
  await app.quit();
  // Whom the server never told of the feature, it is never asked about it.
  expect(ran()).toHaveLength(1);
  expect(server.credentials()).toMatchObject([
    { label: expect.stringMatching(/^orrery-app-lab-[0-9a-f]{16}$/) as string },
  ]);
  expect(server.credentials()[0]).not.toHaveProperty("filePermissions");
  return runId;
}
const live = () => server.credentials().filter(({ revokedAt }) => !revokedAt);

describe.skipIf(process.platform === "win32")("workspace files after an update", () => {
  it("open with the sign-in there was, which the app replaces on its own", async () => {
    const runId = await beforeTheUpdate();
    const [old] = server.credentials();
    await server.start(true);

    const app = launch();
    await app.connect();
    const ref = { kind: "workspace" as const, runId, path: "plot.png" };
    // Asked at once, as by a page that is already on screen: it waits, and is not refused.
    const handle = await app.files.files.open(1, { ref });
    if (handle.state !== "ready") throw new Error(JSON.stringify(handle));
    expect(await app.read(handle.url)).toEqual(server.picture);
    await vi.waitFor(() => expect(live()).toHaveLength(1), { timeout: 20_000 });

    // The same person's sign-in, with the permission, and the one before it is revoked.
    const [replaced, now] = server.credentials();
    expect(replaced).toMatchObject({ id: old!.id, revokedAt: expect.any(String) });
    expect(now).toMatchObject({ principal: old!.principal, filePermissions: ["files.read"] });
    expect(ran().slice(1)).toEqual([
      expect.stringMatching(
        new RegExp(
          `^orrery auth issue ${old!.principal} --preset client --expires-at [0-9T:.-]+Z` +
            ` --label orrery-app-lab-[0-9a-f]{16} --config ${server.config} --json$`,
        ),
      ),
      `orrery auth revoke --config ${server.config} --json -- ${old!.id}`,
    ]);
    // Said to nobody but the log, which names no secret.
    expect(app.log.mock.calls).toEqual([["Signed in again to SSH profile lab, so that it may read workspace files"]]);

    // The stream moved in time: no refusal, so no address ended and nothing on screen was dropped.
    // The one grant is the connection's own.
    await vi.waitFor(() => expect(app.workspace.subscription?.state).toBe("live"));
    // The daemon checks a stream's credential before every frame it sends there. This one arrives.
    const heard = app.heard.mock.calls.length;
    await app.start();
    await vi.waitFor(() => expect(app.heard.mock.calls.length).toBeGreaterThan(heard));
    expect(app.states).not.toContain("disconnected");
    expect(app.grants).toHaveLength(1);
    expect(await app.read(handle.url)).toEqual(server.picture);
    await expect(app.workspace.client.hello("after")).resolves.toMatchObject({ methods: expect.any(Array) });

    // Not again on this connection, nor on the next.
    await app.quit();
    const next = launch();
    await next.connect();
    expect(await next.files.files.open(1, { ref })).toMatchObject({ state: "ready" });
    expect(ran()).toHaveLength(3);
  }, 90_000);

  it("stay closed to a read-only profile, which is told what it lacks", async () => {
    await beforeTheUpdate({ readOnly: true });
    await server.start(true);
    const app = launch();
    await app.connect();
    const ref = { kind: "workspace" as const, runId: "any", path: "plot.png" };
    await expect(app.files.files.open(1, { ref })).resolves.toEqual({
      state: "not-permitted",
      detail: "This sign-in may not read workspace files: it lacks the files.read permission.",
    });
    expect(ran()).toHaveLength(1);
    expect(server.credentials()).toHaveLength(1);
    expect(app.log).not.toHaveBeenCalled();
  }, 90_000);

  it("stay closed when the command line there cannot issue it, which is asked once", async () => {
    const runId = await beforeTheUpdate();
    await server.start(true);
    server.commandHasFlag(false);
    const ref = { kind: "workspace" as const, runId, path: "plot.png" };
    for (let launches = 0; launches < 2; launches += 1) {
      const app = launch();
      await app.connect();
      await expect(app.files.files.open(1, { ref })).resolves.toMatchObject({ state: "not-permitted" });
      expect(ran().map((line) => line.split(" ")[2])).toEqual(["issue", "issue", "revoke"]);
      expect(live()).toMatchObject([{ label: expect.stringMatching(/^orrery-app-lab-[0-9a-f]{16}$/) as string }]);
      expect(app.grants).toHaveLength(1);
      await app.quit();
    }
  }, 90_000);
});
