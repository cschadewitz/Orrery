/**
 * #1863: the proxy socket, the tailnet ingress listener (#1644) generalized for a TLS sidecar
 * in front of a containerized daemon (a Tailscale or Caddy container sharing the socket's
 * directory). The same socket rules (a private 0700 directory, a 0600 socket) and request rules
 * (token only, `X-Forwarded-Proto: https`, Funnel refused, a credential), with no app
 * capability gate, and never opened together with the tailnet ingress.
 */
import { request } from "node:http";
import { chmod, lstat, mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { PROTOCOL_VERSION } from "@orrery/protocol";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { prepareIngressSocket, startDaemon, type DaemonHandle } from "@orrery/daemon";
import {
  CredentialStore,
  DaemonSecurityError,
  MemoryAuditSink,
  OwnershipStore,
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
let daemon: DaemonHandle | undefined;
beforeEach(async () => {
  dir = await mkdtemp(join(tmpdir(), "orrery-proxy-"));
  await chmod(dir, 0o700);
});
afterEach(async () => {
  await daemon?.close();
  daemon = undefined;
  await rm(dir, { recursive: true, force: true });
});

describe("the proxy socket", () => {
  it("is refused without token authentication, and together with the tailnet ingress", async () => {
    await expect(
      startDaemon({
        orreryVersion: "0",
        capabilities: [],
        auth: { mode: "loopback-unauthenticated" },
        proxySocket: { socketPath: join(dir, "proxy.sock") },
      }),
    ).rejects.toThrow(/proxy socket listener needs token authentication/);
    await expect(
      startDaemon({
        orreryVersion: "0",
        capabilities: [],
        auth: tokenAuth(),
        proxySocket: { socketPath: join(dir, "proxy.sock") },
        tailnetIngress: { socketPath: join(dir, "ingress.sock") },
      }),
    ).rejects.toThrow(DaemonSecurityError);
  });

  it.runIf(process.platform !== "win32")("names itself in a refusal of its directory", async () => {
    const uid = process.getuid?.() ?? 0;
    await chmod(dir, 0o750);
    await expect(
      prepareIngressSocket(join(dir, "proxy.sock"), { platform: "linux", uid, label: "proxy socket" }),
    ).rejects.toThrow(/proxy socket directory .* must be private/);
  });

  it.runIf(linux)("refuses to start on a directory others can read, naming the proxy socket", async () => {
    await chmod(dir, 0o750);
    await expect(
      startDaemon({
        orreryVersion: "0",
        capabilities: [],
        auth: tokenAuth(),
        proxySocket: { socketPath: join(dir, "proxy.sock") },
      }),
    ).rejects.toThrow(/proxy socket directory .* must be private \(mode 0700\)/);
    await expect(lstat(join(dir, "proxy.sock"))).rejects.toMatchObject({ code: "ENOENT" });
  });

  it.runIf(linux)("serves a sidecar's https requests with a credential, and nothing else", async () => {
    const credentials = new CredentialStore();
    const audit = new MemoryAuditSink();
    const { token } = await credentials.issue({ principal: "laptop", preset: "client" });
    daemon = await startDaemon({
      orreryVersion: "0",
      capabilities: [],
      auth: tokenAuth({ credentials, audit }),
      proxySocket: { socketPath: join(dir, "proxy.sock") },
    });
    const socket = daemon.ingressSocket!;
    expect(socket).toBe(join(dir, "proxy.sock"));
    expect((await lstat(socket)).mode & 0o777).toBe(0o600);
    const bearer = { authorization: `Bearer ${token}` };
    // Caddy forwards the client's Host and sets X-Forwarded-Proto and X-Forwarded-For.
    const caddy = { "x-forwarded-proto": "https", "x-forwarded-for": "192.0.2.10", host: "orrery.example.test" };
    expect(await overSocket(socket, { ...bearer, ...caddy })).toBe(200);
    expect(await overSocket(socket, { ...bearer, ...caddy, "x-forwarded-proto": "http" })).toBe(403);
    expect(audit.records.at(-1)).toMatchObject({ reason: "ingress-not-https" });
    expect(await overSocket(socket, caddy)).toBe(401);
    expect(audit.records.at(-1)).toMatchObject({ reason: "missing", remote: "192.0.2.10" });
    expect(await overSocket(socket, { ...bearer, ...caddy, "tailscale-funnel-request": "?1" })).toBe(403);
    expect(audit.records.at(-1)).toMatchObject({ reason: "ingress-funnel" });
    // No app capability gate: a header a non-Tailscale proxy passes through is not trusted or needed.
    expect(await overSocket(socket, { ...bearer, ...caddy, "tailscale-app-capabilities": "{}" })).toBe(200);
    await daemon.close();
    daemon = undefined;
    await expect(lstat(socket)).rejects.toMatchObject({ code: "ENOENT" });
  });
});
