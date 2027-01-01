/**
 * The workspace proof (#2011, protocol 2.95): `POST /link/proof`, which a daemon answers without
 * a credential so that the holder of one of its credentials can tell, before sending it, that
 * this is the workspace that issued it.
 *
 * These tests hold the member's side against a real `startDaemon`: where the route is mounted
 * (only with the experimental flag on, in token mode, on the TCP listener), that it is answered
 * only to a loopback peer and within its bound, without reading the store otherwise, that it
 * passes the listener's gate and its own guard, and that its answer says nothing to a caller who does not
 * hold the credential. The hub's side, against a scripted member that changes workspace, lacks
 * the record or cannot answer, is enrollment-purposes-2011.test.ts.
 */
import { request, type IncomingMessage } from "node:http";
import { chmod, mkdtemp, rm } from "node:fs/promises";
import { Server, type Socket } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  LINK_PROOF_CREDENTIAL_HEADER,
  LINK_PROOF_NONCE_HEADER,
  LINK_PROOF_PATH,
  LinkProofResultSchema,
} from "@orrery/protocol";
import { startDaemon, type DaemonHandle } from "@orrery/daemon";
import {
  askLinkProof,
  Authorizer,
  CredentialStore,
  LINK_PROOF_ANSWERS_PER_MINUTE,
  linkProof,
  linkProofKey,
  linkProofNonce,
  MemoryAuditSink,
  OwnershipStore,
  TransportGate,
  type DaemonAuthOptions,
  type LinkProofAsk,
  type ResourceResolver,
} from "../src/auth/index.js";

const linux = process.platform === "linux";
const WORKSPACE = "11111111-1111-4111-8111-111111111111";
const OTHER_WORKSPACE = "33333333-3333-4333-8333-333333333333";
const resolver: ResourceResolver = {
  run: async () => undefined,
  inputRun: async () => undefined,
  artifactRun: async () => undefined,
  claimRun: async () => undefined,
  workflowExists: () => false,
};

interface Reply {
  status: number;
  headers: import("node:http").IncomingHttpHeaders;
  text: string;
  body: unknown;
}
type Target = { url: string } | { socketPath: string };
function send(
  target: Target,
  path: string,
  options: { method?: string; headers?: Record<string, string>; body?: string } = {},
): Promise<Reply> {
  return new Promise((resolve, reject) => {
    const done = (res: import("node:http").IncomingMessage) => {
      const chunks: Buffer[] = [];
      res.on("data", (chunk: Buffer) => chunks.push(chunk));
      res.on("end", () => {
        const text = Buffer.concat(chunks).toString("utf8");
        /* Date is the clock, not the reply: two replies compared whole can straddle a second. */
        const { date: _date, ...headers } = res.headers;
        resolve({ status: res.statusCode ?? 0, headers, text, body: JSON.parse(text) as unknown });
      });
    };
    const method = options.method ?? "POST";
    // Over the ingress socket a request says what `tailscale serve` says.
    const headers = { ...("url" in target ? {} : { "x-forwarded-proto": "https" }), ...options.headers };
    const req =
      "url" in target
        ? request(new URL(path, target.url), { method, headers }, done)
        : request({ socketPath: target.socketPath, path, method, headers }, done);
    req.on("error", reject);
    req.end(options.body);
  });
}

const NOT_FOUND = {
  status: 404,
  body: { kind: "response", id: 0, ok: false, error: { code: "PROTOCOL_METHOD", message: "not found" } },
};

let dir: string;
let daemon: DaemonHandle | undefined;
let credentials: CredentialStore;
let audit: MemoryAuditSink;
beforeEach(async () => {
  dir = await mkdtemp(join(tmpdir(), "orrery-link-proof-"));
  await chmod(dir, 0o700);
  credentials = new CredentialStore();
  audit = new MemoryAuditSink();
});
afterEach(async () => {
  vi.unstubAllEnvs();
  await daemon?.close();
  daemon = undefined;
  await rm(dir, { recursive: true, force: true });
});

interface Started {
  flag?: "on" | "off";
  auth?: DaemonAuthOptions;
  /** `null`: a daemon started without a workspace identity. */
  workspaceId?: string | null;
  ingress?: boolean;
  host?: string;
}
async function start({ flag = "on", auth, workspaceId = WORKSPACE, ingress = false, host }: Started = {}) {
  vi.stubEnv("ORRERY_EXPERIMENTAL", flag === "on" ? "daemon-dashboard" : "");
  daemon = await startDaemon({
    orreryVersion: "0",
    capabilities: [],
    auth: auth ?? { mode: "token", credentials, ownership: new OwnershipStore(), resolver, audit },
    ...(workspaceId ? { workspaceId } : {}),
    ...(host ? { host } : {}),
    ...(ingress ? { tailnetIngress: { socketPath: join(dir, "ingress.sock") } } : {}),
  });
  return daemon;
}

/** A dashboard credential on the daemon, as a hub's enrollment has the member issue it. */
async function issued() {
  const { token, credential } = await credentials.issue({ principal: "dashboard-hub", preset: "dashboard" });
  const [, id, secret] = token.split(".") as [string, string, string];
  return { token, id, secret, credential };
}
const asking = (id: string, nonce = linkProofNonce()) => ({
  nonce,
  headers: { [LINK_PROOF_CREDENTIAL_HEADER]: id, [LINK_PROOF_NONCE_HEADER]: nonce },
});
/** The hub's side of the exchange, against the running daemon. */
const askOf =
  (target: Target, seen: Record<string, string>[] = []): LinkProofAsk =>
  async (path, headers) => {
    seen.push(headers);
    const reply = await send(target, path, { headers });
    return { status: reply.status, body: reply.body };
  };

describe("POST /link/proof on a daemon with the flag on, in token mode", () => {
  it("answers the proof for a credential it holds, to a request that carries no credential", async () => {
    const { url } = await start();
    const { id, secret } = await issued();
    const { nonce, headers } = asking(id);
    const reply = await send({ url }, LINK_PROOF_PATH, { headers });
    expect(reply.status).toBe(200);
    expect(LinkProofResultSchema.parse(reply.body).proof).toBe(
      linkProof(linkProofKey(secret), { credentialId: id, nonce, workspaceId: WORKSPACE }),
    );
    // The holder's check: this workspace, and no other.
    const sent: Record<string, string>[] = [];
    const ask = askOf({ url }, sent);
    const token = `orca1.${id}.${secret}`;
    await expect(askLinkProof(ask, { token, workspaceId: WORKSPACE })).resolves.toEqual({ proven: true });
    await expect(askLinkProof(ask, { token, workspaceId: OTHER_WORKSPACE })).resolves.toEqual({
      proven: false,
      why: "mismatch",
    });
    // What left the holder: the public id and a nonce. Never the secret half.
    for (const headers of sent) {
      expect(Object.keys(headers).sort()).toEqual([LINK_PROOF_CREDENTIAL_HEADER, LINK_PROOF_NONCE_HEADER]);
      expect(JSON.stringify(headers)).not.toContain(secret);
    }
    expect(new Set(sent.map((h) => h[LINK_PROOF_NONCE_HEADER])).size).toBe(sent.length);
  });

  it("says nothing an uncredentialed caller can read: no workspace, and not whether a credential exists", async () => {
    const { url } = await start();
    const { id, secret } = await issued();
    const held = await send({ url }, LINK_PROOF_PATH, { headers: asking(id).headers });
    const { nonce, headers } = asking("AAAAAAAAAAAA");
    const unheld = await send({ url }, LINK_PROOF_PATH, { headers });
    for (const reply of [held, unheld]) {
      expect(reply.status).toBe(200);
      expect(Object.keys(reply.body as object)).toEqual(["proof"]);
      expect(LinkProofResultSchema.safeParse(reply.body).success).toBe(true);
      expect(reply.text).not.toContain(WORKSPACE);
      expect(reply.text).not.toContain(secret);
    }
    // An id it does not hold is answered under a key of the daemon's own: no key a caller could
    // have checks it, and it is stable for one request as a held one's is.
    const again = await send({ url }, LINK_PROOF_PATH, { headers });
    expect(again.body).toEqual(unheld.body);
    for (const guess of ["", secret])
      expect((unheld.body as { proof: string }).proof).not.toBe(
        linkProof(linkProofKey(guess), { credentialId: "AAAAAAAAAAAA", nonce, workspaceId: WORKSPACE }),
      );
    // Nothing was authorized, so nothing is in the audit log: the answer granted nothing.
    expect(audit.records).toEqual([]);
  });

  it("still proves for a revoked credential, which `/rpc` then refuses like any other", async () => {
    const { url } = await start();
    const { token, id } = await issued();
    await credentials.revoke(id);
    await expect(askLinkProof(askOf({ url }), { token, workspaceId: WORKSPACE })).resolves.toEqual({ proven: true });
    const rpc = await send({ url }, "/rpc", {
      headers: { authorization: `Bearer ${token}`, "content-type": "application/json" },
      body: JSON.stringify({ kind: "request", id: 1, method: "hello", params: {} }),
    });
    expect(rpc).toMatchObject({ status: 401, body: { ok: false, error: { code: "AUTH_INVALID" } } });
  });

  it("is not a way in: the proof is no credential, and `/rpc` still needs one", async () => {
    const { url } = await start();
    const { id } = await issued();
    const { headers } = asking(id);
    const proof = ((await send({ url }, LINK_PROOF_PATH, { headers })).body as { proof: string }).proof;
    const call = (authorization?: string) =>
      send({ url }, "/rpc", {
        headers: { "content-type": "application/json", ...headers, ...(authorization ? { authorization } : {}) },
        body: JSON.stringify({ kind: "request", id: 1, method: "hello", params: {} }),
      });
    expect(await call()).toMatchObject({ status: 401, body: { error: { code: "AUTH_REQUIRED" } } });
    expect(await call(`Bearer ${proof}`)).toMatchObject({ status: 401, body: { error: { code: "AUTH_INVALID" } } });
    expect(await call(`Bearer orca1.${id}.${proof}`)).toMatchObject({
      status: 401,
      body: { error: { code: "AUTH_INVALID" } },
    });
  });

  it("reads headers only: a body is never parsed, and a request without a well-formed id and nonce is refused", async () => {
    const { url } = await start();
    const { id, secret } = await issued();
    const { nonce, headers } = asking(id);
    const withBody = await send({ url }, LINK_PROOF_PATH, {
      headers,
      body: JSON.stringify({ credentialId: "BBBBBBBBBBBB", nonce: "x", workspaceId: OTHER_WORKSPACE }),
    });
    expect((withBody.body as { proof: string }).proof).toBe(
      linkProof(linkProofKey(secret), { credentialId: id, nonce, workspaceId: WORKSPACE }),
    );
    const malformed: Record<string, string>[] = [
      {},
      { [LINK_PROOF_CREDENTIAL_HEADER]: id },
      { [LINK_PROOF_NONCE_HEADER]: nonce },
      { ...headers, [LINK_PROOF_CREDENTIAL_HEADER]: "short" },
      { ...headers, [LINK_PROOF_CREDENTIAL_HEADER]: `${id}x` },
      { ...headers, [LINK_PROOF_NONCE_HEADER]: "too-short" },
      { ...headers, [LINK_PROOF_NONCE_HEADER]: `${nonce}=` },
    ];
    for (const bad of malformed)
      expect(await send({ url }, LINK_PROOF_PATH, { headers: bad }), JSON.stringify(bad)).toMatchObject({
        status: 400,
        body: { kind: "response", id: 0, ok: false, error: { code: "PROTOCOL_MESSAGE" } },
      });
    // Only POST is the proof; any other method on the path is an unknown path.
    for (const method of ["GET", "PUT", "DELETE"])
      expect(await send({ url }, LINK_PROOF_PATH, { method, headers }), method).toMatchObject(NOT_FOUND);
  });

  it("passes the listener's gate first, and then refuses a browser by its own guard", async () => {
    const { url } = await start();
    const { id } = await issued();
    const { headers } = asking(id);
    const forbidden = { status: 403, body: { kind: "response", id: 0, ok: false, error: { code: "AUTH_FORBIDDEN" } } };
    // The gate: a name that is not loopback (DNS rebinding), a relay the policy does not name,
    // and a credential in the URL.
    expect(await send({ url }, LINK_PROOF_PATH, { headers: { ...headers, host: "member.example" } })).toMatchObject(
      forbidden,
    );
    expect(
      await send({ url }, LINK_PROOF_PATH, { headers: { ...headers, "x-forwarded-for": "203.0.113.9" } }),
    ).toMatchObject(forbidden);
    expect(await send({ url }, `${LINK_PROOF_PATH}?token=x`, { headers })).toMatchObject({
      status: 401,
      body: { error: { code: "AUTH_INVALID" } },
    });
    // The route's own: no page asks this, whatever its origin, the daemon's own included.
    for (const origin of ["https://evil.example", url, "null"])
      expect(await send({ url }, LINK_PROOF_PATH, { headers: { ...headers, origin } }), origin).toMatchObject(
        forbidden,
      );
    expect(audit.records.map((r) => [r.event, r.reason])).toEqual([
      ["authn.denied", "host-not-loopback"],
      ["authn.denied", "forwarded-by-undeclared-proxy"],
      ["authn.denied", "credential-in-url"],
      ["authn.denied", "link-proof-origin"],
      ["authn.denied", "link-proof-origin"],
      ["authn.denied", "link-proof-origin"],
    ]);
  });

  it("leaves `/health` and every other path as they were", async () => {
    const { url } = await start();
    expect(await send({ url }, "/health", { method: "GET" })).toMatchObject({ status: 200, body: { ok: true } });
    for (const path of ["/link", "/link/", "/link/proof/", "/link/proof/x", "/link/prove"])
      expect(await send({ url }, path), path).toMatchObject(NOT_FOUND);
  });
});

/** A token-mode policy on this test's store, trusting `trustedProxies`. */
const tokenAuth = (trustedProxies: string[] = []): DaemonAuthOptions => ({
  mode: "token",
  credentials,
  ownership: new OwnershipStore(),
  resolver,
  audit,
  trustedProxies,
});
/** A peer address that is not loopback: TEST-NET-1, reserved for documentation (RFC 5737). */
const OUTWARD = "192.0.2.10";

describe("who may ask for a proof: a loopback peer, within the bound", () => {
  const forbidden = { status: 403, body: { kind: "response", id: 0, ok: false, error: { code: "AUTH_FORBIDDEN" } } };

  it("refuses a peer that is not loopback, on a listener bound beyond it, before the store is read", async () => {
    // A daemon bound to every interface (token mode needs a trusted proxy named for that). The
    // request travels over loopback, but every accepted socket reports a peer on another machine: the
    // gate reads the socket's own address, so this is what a remote caller looks like to it,
    // without depending on how the runner's network treats a real outward connection.
    const { port } = await start({ host: "0.0.0.0", auth: tokenAuth(["203.0.113.7"]) });
    const { id } = await issued();
    const store = vi.spyOn(credentials, "linkProof");
    // Each connection the daemon accepts reports a peer on another machine.
    const emit = Reflect.get(Server.prototype, "emit") as (
      this: Server,
      event: string | symbol,
      ...args: unknown[]
    ) => boolean;
    const peer = vi.spyOn(Server.prototype, "emit").mockImplementation(function (
      this: Server,
      event: string | symbol,
      ...args: unknown[]
    ) {
      if (event === "connection") Object.defineProperty(args[0] as Socket, "remoteAddress", { get: () => OUTWARD });
      return emit.call(this, event, ...args);
    });
    let reply: Reply;
    try {
      reply = await send({ url: `http://127.0.0.1:${port}` }, LINK_PROOF_PATH, { headers: asking(id).headers });
    } finally {
      peer.mockRestore();
    }
    expect(reply).toMatchObject(forbidden);
    expect(reply.headers.connection).toBe("close");
    expect(store).not.toHaveBeenCalled();
    expect(audit.records.map((r) => [r.event, r.reason, r.remote])).toEqual([
      ["authn.denied", "link-proof-peer-not-loopback", OUTWARD],
    ]);
  });

  it("refuses a loopback peer that is a trusted proxy: it relays requests from elsewhere", async () => {
    const { port } = await start({ host: "0.0.0.0", auth: tokenAuth(["127.0.0.1"]) });
    const { id } = await issued();
    const store = vi.spyOn(credentials, "linkProof");
    const headers = { ...asking(id).headers, "x-forwarded-proto": "https", "x-forwarded-for": "198.51.100.4" };
    expect(await send({ url: `http://127.0.0.1:${port}` }, LINK_PROOF_PATH, { headers })).toMatchObject(forbidden);
    expect(store).not.toHaveBeenCalled();
    expect(audit.records.map((r) => r.reason)).toEqual(["link-proof-peer-is-proxy"]);
  });

  it("refuses past the bound with 429, and reads no store for a refused request", async () => {
    // The limiter's clock stands still for this test, so the bucket does not refill however
    // slowly the requests go.
    const now = performance.now();
    const clock = vi.spyOn(performance, "now").mockReturnValue(now);
    try {
      const { url } = await start();
      const { id } = await issued();
      const store = vi.spyOn(credentials, "linkProof");
      let answered = 0;
      let refused: Reply | undefined;
      for (let i = 0; i <= LINK_PROOF_ANSWERS_PER_MINUTE && !refused; i++) {
        const reply = await send({ url }, LINK_PROOF_PATH, { headers: asking(id).headers });
        if (reply.status === 200) answered++;
        else refused = reply;
      }
      expect(answered).toBe(LINK_PROOF_ANSWERS_PER_MINUTE);
      expect(refused).toMatchObject({
        status: 429,
        body: {
          kind: "response",
          id: 0,
          ok: false,
          error: { code: "RATE_LIMITED", details: { retryable: true } },
        },
      });
      expect(Number(refused!.headers["retry-after"])).toBeGreaterThanOrEqual(1);
      expect(refused!.headers.connection).toBe("close");
      // Every answered request read the store once; the refused one did not.
      expect(store).toHaveBeenCalledTimes(answered);
      // Malformed requests count against the bound too, and are refused before their headers are parsed.
      const malformed = await send({ url }, LINK_PROOF_PATH);
      expect(malformed.status).toBe(429);
      expect(store).toHaveBeenCalledTimes(answered);
      expect(audit.records.map((r) => r.reason)).toEqual(["link-proof-rate-limited", "link-proof-rate-limited"]);
      // A hub that is refused this way does not send the credential: it reads it as unanswered.
      await expect(
        askLinkProof(askOf({ url }), { token: `orca1.${id}.${"s".repeat(43)}`, workspaceId: WORKSPACE }),
      ).resolves.toEqual({ proven: false, why: "unanswered", status: 429 });
    } finally {
      clock.mockRestore();
    }
  });

  it("decides the peer from the socket's own address, IPv4-mapped and IPv6 loopback included", () => {
    const gate = new TransportGate(
      tokenAuth(["127.0.0.9"]),
      "127.0.0.1",
      new Authorizer({
        ownership: new OwnershipStore(),
        resolver,
        audit,
      }),
    );
    const from = (remoteAddress: string | undefined, headers: Record<string, string> = {}) =>
      ({ socket: { remoteAddress }, headers }) as unknown as IncomingMessage;
    for (const peer of ["127.0.0.1", "127.8.9.10", "::1", "::ffff:127.0.0.1"])
      expect(gate.admitLoopbackPeer(from(peer), "http").ok, peer).toBe(true);
    // Headers say nothing about the peer: a forwarded loopback address does not make one.
    for (const peer of ["192.0.2.9", "::ffff:10.0.0.1", "2001:db8::1", "0.0.0.0", "::", undefined])
      expect(
        gate.admitLoopbackPeer(from(peer, { "x-forwarded-for": "127.0.0.1", host: "127.0.0.1" }), "http").ok,
        String(peer),
      ).toBe(false);
    expect(gate.admitLoopbackPeer(from("127.0.0.9"), "http").ok).toBe(false);
    expect(audit.records.map((r) => r.reason)).toEqual([
      ...Array<string>(6).fill("link-proof-peer-not-loopback"),
      "link-proof-peer-is-proxy",
    ]);
  });
});

describe("where the proof is not answered", () => {
  /** The path is what any unknown path is there: nothing says the route exists elsewhere. */
  async function expectNotFound(target: Target, id: string) {
    const unknown = await send(target, "/no-such-path");
    expect(unknown).toMatchObject(NOT_FOUND);
    const { headers } = asking(id);
    expect(await send(target, LINK_PROOF_PATH, { headers })).toEqual(unknown);
    expect(await send(target, LINK_PROOF_PATH, { headers: { ...headers, origin: "https://evil.example" } })).toEqual(
      unknown,
    );
    expect(await send(target, LINK_PROOF_PATH)).toEqual(unknown);
    // And a holder that asks reads it as a daemon it cannot confirm.
    await expect(
      askLinkProof(askOf(target), { token: `orca1.${id}.${"s".repeat(43)}`, workspaceId: WORKSPACE }),
    ).resolves.toEqual({ proven: false, why: "unanswered", status: 404 });
  }

  it("with the flag off: the path is not found, as on a release from before the proof", async () => {
    const { url } = await start({ flag: "off" });
    await expectNotFound({ url }, (await issued()).id);
    expect(audit.records).toEqual([]);
  });

  it("on a daemon that does not authenticate by credential", async () => {
    const { url } = await start({ auth: { mode: "loopback-unauthenticated" } });
    await expectNotFound({ url }, "AAAAAAAAAAAA");
  });

  it("on a daemon that does not know its workspace", async () => {
    const { url } = await start({ workspaceId: null });
    await expectNotFound({ url }, (await issued()).id);
  });

  it.runIf(linux)("on the tailnet ingress listener, while the TCP listener beside it answers", async () => {
    const { url, ingressSocket } = await start({ ingress: true });
    const { token, id } = await issued();
    await expectNotFound({ socketPath: ingressSocket! }, id);
    await expect(askLinkProof(askOf({ url }), { token, workspaceId: WORKSPACE })).resolves.toEqual({ proven: true });
  });
});

describe("CredentialStore.linkProof", () => {
  it("is keyed per credential and per store, and never returns the key", async () => {
    const { id, secret } = await issued();
    const other = await issued();
    const nonce = linkProofNonce();
    const proof = credentials.linkProof(id, nonce, WORKSPACE);
    expect(proof).toBe(linkProof(linkProofKey(secret), { credentialId: id, nonce, workspaceId: WORKSPACE }));
    expect(proof).not.toBe(linkProofKey(secret).toString("base64url"));
    // Every input changes it.
    expect(credentials.linkProof(id, linkProofNonce(), WORKSPACE)).not.toBe(proof);
    expect(credentials.linkProof(id, nonce, OTHER_WORKSPACE)).not.toBe(proof);
    expect(credentials.linkProof(other.id, nonce, WORKSPACE)).not.toBe(proof);
    // Another store, holding a credential under the same id's shape, cannot answer for this one.
    const elsewhere = new CredentialStore();
    expect(elsewhere.linkProof(id, nonce, WORKSPACE)).not.toBe(proof);
    expect(elsewhere.linkProof(id, nonce, WORKSPACE)).toBe(elsewhere.linkProof(id, nonce, WORKSPACE));
    expect(new CredentialStore().linkProof(id, nonce, WORKSPACE)).not.toBe(elsewhere.linkProof(id, nonce, WORKSPACE));
  });
});
