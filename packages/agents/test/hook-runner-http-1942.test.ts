/**
 * #1942: the `http` hook runner against local sinks. The signature verifies; a redirect, a URL the
 * allow-list does not take, an oversized answer and a TLS failure are failures (TLS never falls back
 * to plain http); a header secret is put to the use check, sent, and kept out of the result; a gate's
 * answer is read only from a 200 decision body or a 204.
 */
import { execFileSync } from "node:child_process";
import { createHmac } from "node:crypto";
import { mkdtempSync, readFileSync, rmSync } from "node:fs";
import { createServer, type IncomingMessage, type Server, type ServerResponse } from "node:http";
import { createServer as createTlsServer } from "node:https";
import type { AddressInfo } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import { canonicalHookJson, type HookEventName, type SecretsConfig } from "@orrery/core";
import { runHookHttp, type HookHttpRequest, type HookSecrets, type HookSecretUse } from "../src/hook-runner/index.js";

// Synthetic: no real credential. Its tail has i/l/o/u, which no ULID or hex id holds.
const CANARY = "SYNTHETIC-CANARY-HOOK1942-q7uL2iO9lX4uK8oW";
const SIGNING = "signing-key-for-tests-only";
const DELIVERY = "hd_01JF8ZC003D3E4F5G6H7J8K9MN";
const FIXTURES = join(import.meta.dirname, "../../core/test/fixtures/hooks");

interface Received {
  readonly method: string | undefined;
  readonly url: string | undefined;
  readonly headers: IncomingMessage["headers"];
  readonly body: Buffer;
}

type Answer = (req: IncomingMessage, res: ServerResponse, body: Buffer) => void;

const servers: Server[] = [];

/** A sink on 127.0.0.1 that records each request and answers with `answer`. */
async function sink(answer: Answer, tls?: { key: string; cert: string }) {
  const received: Received[] = [];
  const handler = (req: IncomingMessage, res: ServerResponse) => {
    const chunks: Buffer[] = [];
    req.on("data", (chunk: Buffer) => chunks.push(chunk));
    req.on("end", () => {
      const body = Buffer.concat(chunks);
      received.push({ method: req.method, url: req.url, headers: req.headers, body });
      answer(req, res, body);
    });
  };
  const server = tls ? createTlsServer(tls, handler) : createServer(handler);
  servers.push(server);
  const connections = { count: 0 };
  server.on("connection", () => void connections.count++);
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  const { port } = server.address() as AddressInfo;
  return { received, connections, url: `${tls ? "https" : "http"}://127.0.0.1:${port}/hook`, port };
}

const json =
  (status: number, value?: unknown): Answer =>
  (_req, res) => {
    const text = value === undefined ? "" : typeof value === "string" ? value : JSON.stringify(value);
    res.writeHead(status, { "content-type": "application/json" }).end(text);
  };

/** The contract's golden envelope for `event`, as this hook's delivery. */
function envelope(event: HookEventName, deliveryId = DELIVERY): Uint8Array {
  const fixture = JSON.parse(readFileSync(join(FIXTURES, `${event}.json`), "utf8")) as Record<string, unknown>;
  return new TextEncoder().encode(canonicalHookJson({ ...fixture, hookId: "notify", deliveryId }));
}

const catalog: SecretsConfig = {
  tok: { host: "local", provider: "env", name: "HOOK_TOKEN" },
  sign: { host: "local", provider: "env", name: "HOOK_SIGNING" },
};

function secrets() {
  const asked: HookSecretUse[] = [];
  const value: HookSecrets = {
    catalog,
    hostId: "local",
    authorize: async (uses) => void asked.push(...uses),
    read: async (id) => (id === "tok" ? CANARY : SIGNING),
  };
  return { value, asked };
}

function request<E extends HookEventName>(
  event: E,
  url: string,
  extra: Partial<HookHttpRequest<E>> = {},
): HookHttpRequest<E> {
  return {
    hookId: "notify",
    event,
    deliveryId: DELIVERY,
    url,
    allowedUrls: ["http://127.0.0.1:*/*", "https://127.0.0.1:*/*"],
    envelope: envelope(event),
    timeoutSeconds: 5,
    ...extra,
  };
}

let tlsDir: string | undefined;
let cert: { key: string; cert: string } | undefined;
beforeAll(() => {
  try {
    tlsDir = mkdtempSync(join(tmpdir(), "orrery-hook-http-tls-"));
    execFileSync(
      "openssl",
      [
        "req",
        "-x509",
        "-newkey",
        "rsa:2048",
        "-nodes",
        "-days",
        "2",
        "-subj",
        "/CN=127.0.0.1",
        "-addext",
        "subjectAltName=IP:127.0.0.1",
        "-keyout",
        join(tlsDir, "key.pem"),
        "-out",
        join(tlsDir, "cert.pem"),
      ],
      { stdio: "ignore" },
    );
    cert = { key: readFileSync(join(tlsDir, "key.pem"), "utf8"), cert: readFileSync(join(tlsDir, "cert.pem"), "utf8") };
  } catch {
    cert = undefined;
  }
});
afterAll(() => {
  if (tlsDir) rmSync(tlsDir, { recursive: true, force: true });
});
beforeEach(() => {
  vi.stubEnv("ORRERY_EXPERIMENTAL", "hooks");
});
afterEach(async () => {
  vi.unstubAllEnvs();
  for (const server of servers.splice(0)) {
    server.closeAllConnections?.();
    await new Promise<void>((resolve) => server.close(() => resolve()));
  }
});

describe("runHookHttp (#1942)", () => {
  it("refuses with the flag off", async () => {
    vi.stubEnv("ORRERY_EXPERIMENTAL", "");
    await expect(runHookHttp(request("daemon.started", "http://127.0.0.1:1/hook"))).rejects.toMatchObject({
      code: "NOT_SUPPORTED",
    });
  });

  it("posts the envelope with Orrery-Delivery and an Orrery-Signature that verifies", async () => {
    const s = await sink(json(204));
    const sec = secrets();
    const body = envelope("daemon.started");
    const result = await runHookHttp(
      request("daemon.started", s.url, { signingKey: { secret: "sign" }, envelope: body }),
      { secrets: sec.value },
    );
    expect(result).toMatchObject({ outcome: "ok", decision: "continue", sent: "answered", httpStatus: 204 });
    expect(s.received).toHaveLength(1);
    const got = s.received[0]!;
    expect(got.method).toBe("POST");
    expect(got.headers["orrery-delivery"]).toBe(DELIVERY);
    expect(got.headers["content-type"]).toBe("application/json");
    expect(Buffer.compare(got.body, Buffer.from(body))).toBe(0);
    // A receiver verifies the exact bytes it got with the shared key.
    const expected = `sha256=${createHmac("sha256", SIGNING).update(got.body).digest("hex")}`;
    expect(got.headers["orrery-signature"]).toBe(expected);
    expect(sec.asked.map((u) => u.secret)).toEqual(["sign"]);
  });

  it("sends no signature without a signing key", async () => {
    const s = await sink(json(200));
    await runHookHttp(request("daemon.started", s.url));
    expect(s.received[0]!.headers["orrery-signature"]).toBeUndefined();
  });

  it("puts a header secret to the use check once, sends it, and keeps it out of the result", async () => {
    // The receiver echoes the secret back in its reason: it is redacted from what the runner returns.
    const s = await sink(json(200, { decision: "deny", reason: `saw ${CANARY}` }));
    const sec = secrets();
    const result = await runHookHttp(
      request("tool.pre", s.url, {
        headers: { "X-Token": { secret: "tok" }, "X-Plain": "literal" },
        signingKey: { secret: "sign" },
      }),
      { secrets: sec.value },
    );
    expect(sec.asked).toEqual([
      { secret: "tok", provider: "env", hostId: "local", hookId: "notify", deliveryId: DELIVERY },
      { secret: "sign", provider: "env", hostId: "local", hookId: "notify", deliveryId: DELIVERY },
    ]);
    expect(s.received[0]!.headers["x-token"]).toBe(CANARY);
    expect(s.received[0]!.headers["x-plain"]).toBe("literal");
    expect(result.decision).toBe("deny");
    expect(JSON.stringify(result)).not.toContain(CANARY);
    expect(JSON.stringify(result)).not.toContain(SIGNING);
  });

  it("sends nothing when a header names a secret and there is no use check", async () => {
    const s = await sink(json(200));
    const result = await runHookHttp(request("daemon.started", s.url, { headers: { "X-Token": { secret: "tok" } } }));
    expect(result).toMatchObject({ outcome: "failed", failure: "secret", sent: "no" });
    expect(s.received).toEqual([]);
  });

  it("refuses a redirect and follows nothing", async () => {
    const other = await sink(json(200));
    const s = await sink((_req, res) => res.writeHead(302, { location: other.url }).end());
    const result = await runHookHttp(request("daemon.started", s.url));
    expect(result).toMatchObject({ outcome: "failed", failure: "redirect", sent: "answered", httpStatus: 302 });
    expect(other.received).toEqual([]);
  });

  it("refuses at send a URL the allow-list does not take, before the intent and before any byte", async () => {
    const s = await sink(json(200));
    const beforeSend = vi.fn(async () => undefined);
    for (const allowedUrls of [undefined, [], ["https://hooks.example.com/*"], [`http://127.0.0.1:${s.port}/other`]]) {
      const result = await runHookHttp(request("daemon.started", s.url, { allowedUrls }), { beforeSend });
      expect(result).toMatchObject({ outcome: "failed", failure: "url-not-allowed", sent: "no" });
      expect(result.message).not.toContain("127.0.0.1");
    }
    // Plain http to anything but loopback, and a URL with credentials, whatever the list says.
    for (const url of ["http://hooks.example.com/x", `http://u:p@127.0.0.1:${s.port}/hook`])
      expect(await runHookHttp(request("daemon.started", url, { allowedUrls: ["http://*/*"] }))).toMatchObject({
        failure: "url-not-allowed",
      });
    expect(beforeSend).not.toHaveBeenCalled();
    expect(s.received).toEqual([]);
  });

  it("records the intent before the request, and sends nothing if it cannot", async () => {
    const s = await sink(json(200));
    const order: string[] = [];
    const ok = await runHookHttp(request("daemon.started", s.url), {
      beforeSend: async () => void order.push(`intent:${s.received.length}`),
    });
    expect(ok.outcome).toBe("ok");
    expect(order).toEqual(["intent:0"]);
    const refused = await runHookHttp(request("daemon.started", s.url), {
      beforeSend: () => Promise.reject(new Error(`disk full ${CANARY}`)),
    });
    expect(refused).toMatchObject({ failure: "intent-unrecorded", sent: "no" });
    expect(JSON.stringify(refused)).not.toContain(CANARY);
    expect(s.received).toHaveLength(1);
  });

  it("binds the send to trust at the outbound boundary: refused after the intent, nothing is sent", async () => {
    const s = await sink(json(200, { decision: "block" }));
    const { value } = secrets();
    let current = true;
    const order: string[] = [];
    const options = {
      secrets: value,
      // The revocation lands after the intent is recorded, before the send.
      beforeSend: async () => {
        order.push("intent");
        current = false;
      },
      confirmTrust: () => {
        order.push("confirm");
        return current ? (true as const) : { untrusted: "untrusted" };
      },
    };
    for (const event of ["daemon.started", "tool.pre", "run.admit"] as const) {
      const result = await runHookHttp(
        request(event, s.url, { headers: { "X-Token": { secret: "tok" } }, signingKey: { secret: "sign" } }),
        options,
      );
      expect(result).toMatchObject({ outcome: "failed", failure: "untrusted", sent: "no" });
      expect(result.httpStatus).toBeUndefined();
      expect(JSON.stringify(result)).not.toContain(CANARY);
    }
    expect(order).toEqual(["intent", "confirm", "intent", "confirm", "intent", "confirm"]);
    // A throw is a refusal too.
    const thrown = await runHookHttp(request("tool.pre", s.url), {
      confirmTrust: () => {
        throw new Error(CANARY);
      },
    });
    expect(thrown).toMatchObject({ failure: "untrusted", sent: "no", decision: "deny" });
    expect(JSON.stringify(thrown)).not.toContain(CANARY);
    expect(s.received).toEqual([]);
    expect(s.connections.count).toBe(0);
  });

  it("a request already sent is not affected by a revocation after it left", async () => {
    let current = true;
    const s = await sink((req, res, body) => {
      current = false;
      json(200, { decision: "deny" })(req, res, body);
    });
    const confirm = vi.fn(() => (current ? (true as const) : { untrusted: "untrusted" }));
    const result = await runHookHttp(request("tool.pre", s.url), { confirmTrust: confirm });
    expect(result).toMatchObject({ outcome: "blocked", decision: "deny", sent: "answered", httpStatus: 200 });
    // Plain http asks twice: before the connection, and before the first request byte.
    expect(confirm).toHaveBeenCalledTimes(2);
    expect(s.received).toHaveLength(1);
  });

  it("plain http: a grant revoked after the connection opened sends no request byte, recorded as not sent", async () => {
    // A raw listener counts every byte the runner hands to the socket.
    const { createServer: createNetServer } = await import("node:net");
    let bytes = 0;
    let connections = 0;
    const raw = createNetServer((socket) => {
      connections++;
      socket.on("data", (chunk: Buffer) => void (bytes += chunk.length));
    });
    await new Promise<void>((ready) => raw.listen(0, "127.0.0.1", ready));
    const port = (raw.address() as { port: number }).port;
    const url = `http://127.0.0.1:${port}/hook`;
    try {
      for (const event of ["daemon.started", "tool.pre", "run.admit"] as const) {
        let calls = 0;
        // Current at the pre-connect check, revoked before the delayed body hand-off.
        const confirm = vi.fn(() => (++calls === 1 ? (true as const) : { untrusted: "untrusted" }));
        const result = await runHookHttp(request(event, url), { confirmTrust: confirm });
        expect(result).toMatchObject({ outcome: "failed", failure: "untrusted", sent: "no" });
        expect(result.httpStatus).toBeUndefined();
        expect(confirm).toHaveBeenCalledTimes(2);
      }
      await new Promise((settled) => setTimeout(settled, 50));
      expect(connections).toBe(3);
      expect(bytes).toBe(0);
    } finally {
      await new Promise<void>((closed) => raw.close(() => closed()));
    }
  });

  it("fails an answer over 64 KiB, declared or streamed", async () => {
    const big = "x".repeat(64 * 1024 + 1);
    const declared = await sink(json(200, big));
    expect(await runHookHttp(request("daemon.started", declared.url))).toMatchObject({
      outcome: "failed",
      failure: "response-over-bound",
      sent: "answered",
    });
    const streamed = await sink((_req, res) => {
      res.writeHead(200);
      res.write("x".repeat(40 * 1024));
      res.end("x".repeat(40 * 1024));
    });
    expect(await runHookHttp(request("tool.pre", streamed.url))).toMatchObject({
      outcome: "failed",
      failure: "response-over-bound",
      decision: "deny",
    });
  });

  it("is a failure, never a downgrade, when TLS does not verify", async ({ skip }) => {
    if (!cert) skip("openssl is not available to make a self-signed certificate");
    const plain = await sink(json(200));
    const s = await sink(json(200), cert);
    const result = await runHookHttp(request("tool.pre", s.url));
    expect(result).toMatchObject({ outcome: "failed", failure: "tls", sent: "no", decision: "deny" });
    expect(s.received).toEqual([]);
    expect(plain.received).toEqual([]);
    // The same server with its certificate trusted: https itself works.
    const trusted = await runHookHttp(request("tool.pre", s.url), { tls: { ca: cert!.cert } });
    expect(trusted).toMatchObject({ outcome: "ok", sent: "answered" });
    expect(s.received).toHaveLength(1);
  });

  it("fails a connection that cannot be made, as not sent", async () => {
    const s = await sink(json(200));
    const port = s.port;
    servers.pop()!.close();
    const result = await runHookHttp(request("daemon.started", `http://127.0.0.1:${port}/hook`));
    expect(result).toMatchObject({ failure: "connect", sent: "no" });
  });

  it("times out an answer that never comes, as possibly seen", async () => {
    const s = await sink(() => undefined);
    const result = await runHookHttp(request("daemon.started", s.url, { timeoutSeconds: 1 }));
    expect(result).toMatchObject({ outcome: "timeout", failure: "timeout", sent: "unknown" });
    expect(s.received).toHaveLength(1);
  });

  describe("a gate's answer: only tighter, only from 200 or 204", () => {
    it.each([
      ["a deny", json(200, { decision: "deny" }), { outcome: "blocked", decision: "deny" }],
      ["an ask", json(200, { decision: "ask" }), { outcome: "blocked", decision: "ask" }],
      ["an empty 200", json(200), { outcome: "ok", decision: "continue" }],
      ["a 204", json(204), { outcome: "ok", decision: "continue" }],
      ["an allow", json(200, { decision: "allow" }), { failure: "decision-invalid", decision: "deny" }],
      ["an unknown field", json(200, { decision: "deny", allow: true }), { failure: "decision-invalid" }],
      ["text", json(200, "ok"), { failure: "response-invalid", decision: "deny" }],
      ["a 202", json(202), { failure: "http-status", decision: "deny" }],
      ["a 500", json(500, { decision: "continue" }), { failure: "http-status", decision: "deny" }],
    ] as const)("%s", async (_name, answer, expected) => {
      const s = await sink(answer);
      expect(await runHookHttp(request("tool.pre", s.url))).toMatchObject(expected);
    });

    it("an observe event takes any 2xx and no decision", async () => {
      const s = await sink(json(202, "accepted"));
      expect(await runHookHttp(request("daemon.started", s.url))).toMatchObject({
        outcome: "ok",
        decision: "continue",
      });
      const failed = await sink(json(500));
      expect(await runHookHttp(request("daemon.started", failed.url))).toMatchObject({
        outcome: "failed",
        failure: "http-status",
        httpStatus: 500,
      });
    });
  });

  it("refuses an envelope for another delivery", async () => {
    const s = await sink(json(200));
    const result = await runHookHttp(
      request("daemon.started", s.url, { envelope: envelope("daemon.started", "hd_01JF8ZC003D3E4F5G6H7J8K9MP") }),
    );
    expect(result).toMatchObject({ failure: "refused", sent: "no" });
    expect(s.received).toEqual([]);
  });
});
