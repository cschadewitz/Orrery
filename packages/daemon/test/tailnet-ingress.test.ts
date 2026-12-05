/**
 * #1644: the tailnet ingress listener. A second listener on a Unix socket that only
 * `tailscale serve` reaches: token mode only, https required, Funnel refused, an optional app
 * capability gate, the loopback Host rule not applied, and the credential still the identity.
 * Its socket directory must be private and a leftover socket is replaced only when it is a dead
 * socket of the daemon's own user.
 */
import { spawn } from "node:child_process";
import { request } from "node:http";
import { chmod, lstat, mkdir, mkdtemp, rm, symlink, writeFile } from "node:fs/promises";
import { createConnection, createServer, type Server } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { PROTOCOL_VERSION } from "@orrery/protocol";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

// A seam for the startup-failure test: chmod of the ingress socket can be made to fail once.
const failIngressChmod = vi.hoisted(() => ({ on: false }));
vi.mock("node:fs/promises", async (importOriginal) => {
  const actual = await importOriginal<typeof import("node:fs/promises")>();
  return {
    ...actual,
    chmod: async (path: Parameters<typeof actual.chmod>[0], mode: Parameters<typeof actual.chmod>[1]) => {
      if (failIngressChmod.on && String(path).endsWith("ingress.sock"))
        throw Object.assign(new Error("EPERM: operation not permitted"), { code: "EPERM" });
      return actual.chmod(path, mode);
    },
  };
});
import { prepareIngressSocket, startDaemon, type DaemonHandle } from "@orrery/daemon";
import {
  CredentialStore,
  DaemonSecurityError,
  MemoryAuditSink,
  OwnershipStore,
  validateIngress,
  type ResourceResolver,
  type TokenAuthOptions,
} from "../src/auth/index.js";

const linux = process.platform === "linux";
const resolver: ResourceResolver = {
  run: async () => undefined,
  inputRun: async () => undefined,
  artifactRun: async () => undefined,
  claimRun: async () => undefined,
  workflowExists: () => false,
};
const tokenAuth = (extra: Partial<TokenAuthOptions> = {}): TokenAuthOptions => ({
  mode: "token",
  credentials: new CredentialStore(),
  ownership: new OwnershipStore(),
  resolver,
  ...extra,
});
const HELLO = JSON.stringify({
  kind: "request",
  id: 1,
  method: "hello",
  params: { client: "t", protocol: PROTOCOL_VERSION },
});

function overSocket(socketPath: string, headers: Record<string, string>): Promise<number> {
  return new Promise((resolve, reject) => {
    const req = request({ socketPath, path: "/rpc", method: "POST", headers }, (res) => {
      res.resume();
      res.on("end", () => resolve(res.statusCode ?? 0));
    });
    req.on("error", reject);
    req.end(HELLO);
  });
}

let dir: string;
beforeEach(async () => {
  dir = await mkdtemp(join(tmpdir(), "orrery-ingress-"));
  await chmod(dir, 0o700);
});
afterEach(async () => {
  await rm(dir, { recursive: true, force: true });
});

describe("validateIngress", () => {
  it("needs token authentication and a well-formed capability name", () => {
    expect(() => validateIngress({ mode: "loopback-unauthenticated" }, {})).toThrow(DaemonSecurityError);
    expect(() => validateIngress(tokenAuth(), {})).not.toThrow();
    expect(() => validateIngress(tokenAuth(), { appCapability: "example.com/cap/daemon" })).not.toThrow();
    for (const bad of ["daemon", "example.com", "/cap/daemon", "Example .com/cap"])
      expect(() => validateIngress(tokenAuth(), { appCapability: bad })).toThrow(/capability/);
  });

  it("refuses to start an unauthenticated daemon with an ingress", async () => {
    await expect(
      startDaemon({
        orreryVersion: "0",
        capabilities: [],
        auth: { mode: "loopback-unauthenticated" },
        tailnetIngress: { socketPath: join(dir, "ingress.sock") },
      }),
    ).rejects.toThrow(/token authentication/);
  });
});

describe("prepareIngressSocket", () => {
  const uid = process.getuid?.() ?? 0;

  it("is Linux only and needs an absolute, short path", async () => {
    await expect(prepareIngressSocket(join(dir, "s.sock"), { platform: "win32" })).rejects.toThrow(/Linux/);
    await expect(prepareIngressSocket("relative.sock", { platform: "linux", uid })).rejects.toThrow(/absolute/);
    await expect(
      prepareIngressSocket(join(dir, "x".repeat(120) + ".sock"), { platform: "linux", uid }),
    ).rejects.toThrow(/longer/);
  });

  it("refuses a directory that is missing, shared, a symlink or another user's", async () => {
    const opts = { platform: "linux" as const, uid };
    await expect(prepareIngressSocket(join(dir, "missing", "s.sock"), opts)).rejects.toThrow(/existing directory/);
    const shared = join(dir, "shared");
    await mkdir(shared, { mode: 0o755 });
    await chmod(shared, 0o755);
    await expect(prepareIngressSocket(join(shared, "s.sock"), opts)).rejects.toThrow(/private/);
    const real = join(dir, "real");
    await mkdir(real, { mode: 0o700 });
    const link = join(dir, "link");
    await symlink(real, link);
    await expect(prepareIngressSocket(join(link, "s.sock"), opts)).rejects.toThrow(/existing directory/);
    await expect(prepareIngressSocket(join(real, "s.sock"), { platform: "linux", uid: uid + 1 })).rejects.toThrow(
      /owned/,
    );
    await expect(prepareIngressSocket(join(real, "s.sock"), opts)).resolves.toBe(join(real, "s.sock"));
  });

  it("refuses a private directory under a directory others can write", async () => {
    const open = join(dir, "open");
    await mkdir(open);
    await chmod(open, 0o777);
    const inner = join(open, "inner");
    await mkdir(inner, { mode: 0o700 });
    await expect(prepareIngressSocket(join(inner, "s.sock"), { platform: "linux", uid })).rejects.toThrow(
      /writable by other users/,
    );
  });

  it("never replaces a file, a symlink or a live socket", async () => {
    const opts = { platform: "linux" as const, uid };
    const file = join(dir, "file.sock");
    await writeFile(file, "");
    await expect(prepareIngressSocket(file, opts)).rejects.toThrow(/not a socket/);
    const link = join(dir, "link.sock");
    await symlink(file, link);
    await expect(prepareIngressSocket(link, opts)).rejects.toThrow(/not a socket/);
    expect((await lstat(file)).isFile()).toBe(true);

    if (!linux) return;
    const livePath = join(dir, "live.sock");
    const live: Server = createServer();
    await new Promise<void>((resolve) => live.listen(livePath, resolve));
    try {
      await expect(prepareIngressSocket(livePath, opts)).rejects.toThrow(/in use/);
    } finally {
      await new Promise<void>((resolve) => live.close(() => resolve()));
    }
  });

  it.runIf(linux)("replaces a dead socket of the daemon's own user", async () => {
    const path = join(dir, "stale.sock");
    // A daemon killed outright leaves its socket file behind.
    const child = spawn(process.execPath, [
      "-e",
      `require("node:net").createServer().listen(${JSON.stringify(path)}, () => process.stdout.write("up"))`,
    ]);
    await new Promise<void>((resolve) => child.stdout.once("data", () => resolve()));
    const exited = new Promise<void>((resolve) => child.once("exit", () => resolve()));
    child.kill("SIGKILL");
    await exited;
    expect((await lstat(path)).isSocket()).toBe(true);
    await expect(prepareIngressSocket(path, { platform: "linux", uid })).resolves.toBe(path);
    await expect(lstat(path)).rejects.toMatchObject({ code: "ENOENT" });
  });
});

describe.runIf(linux)("the ingress listener", () => {
  let daemon: DaemonHandle | undefined;
  afterEach(async () => {
    await daemon?.close();
    daemon = undefined;
  });

  async function start(extra: { appCapability?: string } = {}) {
    const credentials = new CredentialStore();
    const audit = new MemoryAuditSink();
    const { token } = await credentials.issue({ principal: "phone", preset: "client" });
    daemon = await startDaemon({
      orreryVersion: "0",
      capabilities: [],
      auth: tokenAuth({ credentials, audit }),
      tailnetIngress: { socketPath: join(dir, "ingress.sock"), ...extra },
    });
    return { token, audit, socket: daemon.ingressSocket! };
  }

  it("listens on a 0600 socket beside the unchanged loopback listener, and removes it on close", async () => {
    const { token, socket } = await start();
    expect(socket).toBe(join(dir, "ingress.sock"));
    expect((await lstat(socket)).mode & 0o777).toBe(0o600);
    const loopback = await fetch(`${daemon!.url}/rpc`, {
      method: "POST",
      headers: { authorization: `Bearer ${token}` },
      body: HELLO,
    });
    expect(loopback.status).toBe(200);
    await daemon!.close();
    daemon = undefined;
    await expect(lstat(socket)).rejects.toMatchObject({ code: "ENOENT" });
  });

  it("needs https and a credential, ignores Host, and records the tailnet client", async () => {
    const { token, audit, socket } = await start();
    const bearer = { authorization: `Bearer ${token}` };
    expect(await overSocket(socket, bearer)).toBe(403);
    expect(audit.records.at(-1)).toMatchObject({ reason: "ingress-not-https" });
    expect(await overSocket(socket, { ...bearer, "x-forwarded-proto": "http" })).toBe(403);
    expect(await overSocket(socket, { ...bearer, "x-forwarded-proto": "https" })).toBe(200);
    expect(await overSocket(socket, { ...bearer, "x-forwarded-proto": "https", host: "box.tail1234.ts.net" })).toBe(
      200,
    );
    expect(await overSocket(socket, { "x-forwarded-proto": "https", "x-forwarded-for": "100.64.0.7" })).toBe(401);
    expect(audit.records.at(-1)).toMatchObject({ reason: "missing", remote: "100.64.0.7" });
    expect(await overSocket(socket, { authorization: "Bearer orca1.nope.nope", "x-forwarded-proto": "https" })).toBe(
      401,
    );
  });

  it("refuses Funnel requests and disallowed origins", async () => {
    const { token, audit, socket } = await start();
    const ok = { authorization: `Bearer ${token}`, "x-forwarded-proto": "https" };
    expect(await overSocket(socket, { ...ok, "tailscale-funnel-request": "?1" })).toBe(403);
    expect(audit.records.at(-1)).toMatchObject({ reason: "ingress-funnel" });
    expect(await overSocket(socket, { ...ok, origin: "https://evil.example" })).toBe(403);
  });

  it("requires the configured app capability when one is set", async () => {
    const cap = "example.com/cap/daemon";
    const { token, audit, socket } = await start({ appCapability: cap });
    const ok = { authorization: `Bearer ${token}`, "x-forwarded-proto": "https" };
    expect(await overSocket(socket, ok)).toBe(403);
    expect(audit.records.at(-1)).toMatchObject({ reason: "ingress-app-capability" });
    expect(await overSocket(socket, { ...ok, "tailscale-app-capabilities": "{}" })).toBe(403);
    expect(
      await overSocket(socket, {
        ...ok,
        "tailscale-app-capabilities": JSON.stringify({ "example.com/cap/other": [{}] }),
      }),
    ).toBe(403);
    expect(await overSocket(socket, { ...ok, "tailscale-app-capabilities": "not json" })).toBe(403);
    expect(await overSocket(socket, { ...ok, "tailscale-app-capabilities": JSON.stringify({ [cap]: [{}] }) })).toBe(
      200,
    );
    // The capability never stands in for the credential.
    expect(
      await overSocket(socket, {
        "x-forwarded-proto": "https",
        "tailscale-app-capabilities": JSON.stringify({ [cap]: [{}] }),
      }),
    ).toBe(401);
  });

  it("leaves no listener behind when a step after binding the socket fails", async () => {
    const free: Server = createServer();
    await new Promise<void>((resolve) => free.listen(0, "127.0.0.1", resolve));
    const port = (free.address() as { port: number }).port;
    await new Promise<void>((resolve) => free.close(() => resolve()));
    const socketPath = join(dir, "ingress.sock");
    failIngressChmod.on = true;
    try {
      await expect(
        startDaemon({ orreryVersion: "0", capabilities: [], auth: tokenAuth(), port, tailnetIngress: { socketPath } }),
      ).rejects.toThrow(/EPERM/);
    } finally {
      failIngressChmod.on = false;
    }
    const reaches = (options: { path: string } | { port: number; host: string }) =>
      new Promise<boolean>((resolve) => {
        const probe = createConnection(options as never);
        probe.once("connect", () => {
          probe.destroy();
          resolve(true);
        });
        probe.once("error", () => resolve(false));
      });
    expect(await reaches({ path: socketPath })).toBe(false);
    expect(await reaches({ port, host: "127.0.0.1" })).toBe(false);
  });

  it("does not start when the socket path is taken by something else, and frees its port", async () => {
    await writeFile(join(dir, "ingress.sock"), "");
    await expect(
      startDaemon({
        orreryVersion: "0",
        capabilities: [],
        auth: tokenAuth(),
        tailnetIngress: { socketPath: join(dir, "ingress.sock") },
      }),
    ).rejects.toThrow(/not a socket/);
  });
});
