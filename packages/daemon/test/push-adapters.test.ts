/**
 * The push delivery adapters (#475): `apns-direct` against a local HTTP/2 server standing in for
 * APNs (a self-signed certificate made in the test), `relay` against a local HTTP server standing
 * in for the relay Worker, and the `mobile.push` config that picks one.
 *
 * Held here: the provider token's shape and signature, its reuse for fifty minutes and its
 * renewal; the host chosen by the registered environment; every APNs header; the payload being
 * exactly the fixed template; the mapping of each answer; and that the relay request carries
 * only the template's numbers. For an FCM address (#1848): the relay request names `fcm` and no
 * environment, the typed `provider-not-configured` answer is read, and `apns-direct` never sends
 * one to APNs.
 */
import { createPublicKey, generateKeyPairSync, verify, type KeyObject } from "node:crypto";
import { mkdtemp, rm, writeFile } from "node:fs/promises";
import { createServer, type IncomingMessage, type Server, type ServerResponse } from "node:http";
import { createSecureServer, type Http2SecureServer, type IncomingHttpHeaders } from "node:http2";
import type { AddressInfo } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterAll, afterEach, beforeAll, describe, expect, it } from "vitest";
import { OrreryConfigSchema } from "@orrery/core";
import { MOBILE_PUSH_COLLAPSE_KEY } from "@orrery/protocol";
import {
  APNS_TOKEN_TTL_MS,
  ApnsDirectProvider,
  RelayPushProvider,
  configuredPushProvider,
  renderPushPayload,
  type PushSend,
} from "@orrery/daemon";
import { selfSignedLocalhost } from "./tls-fixture.js";

const DEVICE = "ab".repeat(32);
const HINT = "AAAAAAAAAAAAAAAAAAAAAA";
const T0 = Date.UTC(2026, 11, 10, 12, 0, 0);
const KEY_ID = "ABC123DEFG";
const TEAM_ID = "TEAM123456";
const TOPIC = "com.schadewitz.orrery.companion";
const RELAY_TOKEN = "r".repeat(43);

const FCM_DEVICE = `fcmTok00001:APA91b${"Qw_3-".repeat(28)}`;
const FCM_TOPIC = "com.example.orrery_android";

function fcmRequest(): PushSend {
  return { ...request(), address: { provider: "fcm", token: FCM_DEVICE, topic: FCM_TOPIC } };
}

function request(environment: "sandbox" | "production" = "production"): PushSend {
  return {
    address: { token: DEVICE, environment, topic: TOPIC },
    template: { kind: "attention-waiting", waiting: 3, hint: HINT },
    badge: 3,
    collapseKey: MOBILE_PUSH_COLLAPSE_KEY,
    expiresAt: new Date(T0 + 3_600_000).toISOString(),
  };
}

interface Seen {
  headers: IncomingHttpHeaders;
  body: string;
}

/** A local HTTP/2 server that answers like APNs from a script and records what it was sent. */
async function fakeApns(tls: { key: string; cert: string }) {
  const seen: Seen[] = [];
  const answers: { status: number; reason?: string; headers?: Record<string, string> }[] = [];
  const server: Http2SecureServer = createSecureServer({ key: tls.key, cert: tls.cert }, (req, res) => {
    const chunks: Buffer[] = [];
    req.on("data", (chunk: Buffer) => chunks.push(chunk));
    req.on("end", () => {
      seen.push({ headers: req.headers, body: Buffer.concat(chunks).toString("utf8") });
      const answer = answers.shift() ?? { status: 200 };
      res.writeHead(answer.status, { "apns-id": "00000000-0000-0000-0000-000000000000", ...(answer.headers ?? {}) });
      if (answer.reason) res.end(JSON.stringify({ reason: answer.reason }));
      else res.end();
    });
  });
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  const origin = `https://localhost:${(server.address() as AddressInfo).port}`;
  return { server, seen, answers, origin };
}

function decodeJwt(jwt: string, publicKey: KeyObject) {
  const [header, claims, signature] = jwt.split(".") as [string, string, string];
  const valid = verify(
    "sha256",
    Buffer.from(`${header}.${claims}`),
    { key: publicKey, dsaEncoding: "ieee-p1363" },
    Buffer.from(signature, "base64url"),
  );
  return {
    header: JSON.parse(Buffer.from(header, "base64url").toString()) as Record<string, unknown>,
    claims: JSON.parse(Buffer.from(claims, "base64url").toString()) as Record<string, unknown>,
    signatureBytes: Buffer.from(signature, "base64url").length,
    valid,
  };
}

describe("apns-direct", () => {
  const tls = selfSignedLocalhost();
  const { privateKey, publicKey } = generateKeyPairSync("ec", { namedCurve: "P-256" });
  const p8 = privateKey.export({ type: "pkcs8", format: "pem" }).toString();
  let production: Awaited<ReturnType<typeof fakeApns>>;
  let sandbox: Awaited<ReturnType<typeof fakeApns>>;
  let clock: number;
  let provider: ApnsDirectProvider;

  beforeAll(async () => {
    production = await fakeApns(tls);
    sandbox = await fakeApns(tls);
  });
  afterAll(async () => {
    await Promise.all([production, sandbox].map((s) => new Promise((r) => s.server.close(r))));
  });

  function make(): ApnsDirectProvider {
    clock = T0;
    production.seen.length = 0;
    sandbox.seen.length = 0;
    provider = new ApnsDirectProvider({
      key: p8,
      keyId: KEY_ID,
      teamId: TEAM_ID,
      topic: TOPIC,
      origins: { production: production.origin, sandbox: sandbox.origin },
      tls: { ca: tls.cert },
      now: () => new Date(clock),
    });
    return provider;
  }
  afterEach(() => provider?.close());

  it("posts the fixed payload with every APNs header and a signed ES256 provider token", async () => {
    const result = await make().send(request());
    expect(result).toEqual({ outcome: "accepted" });
    expect(production.seen).toHaveLength(1);
    const [{ headers, body }] = production.seen as [Seen];
    expect(headers[":method"]).toBe("POST");
    expect(headers[":path"]).toBe(`/3/device/${DEVICE}`);
    expect(headers["apns-topic"]).toBe(TOPIC);
    expect(headers["apns-push-type"]).toBe("alert");
    expect(headers["apns-priority"]).toBe("10");
    expect(headers["apns-expiration"]).toBe(String((T0 + 3_600_000) / 1000));
    expect(headers["apns-collapse-id"]).toBe(MOBILE_PUSH_COLLAPSE_KEY);
    expect(JSON.parse(body)).toEqual(renderPushPayload(request()));
    const auth = String(headers.authorization);
    expect(auth).toMatch(/^bearer [\w-]+\.[\w-]+\.[\w-]+$/);
    const jwt = decodeJwt(auth.slice("bearer ".length), publicKey);
    expect(jwt.header).toEqual({ alg: "ES256", kid: KEY_ID });
    expect(jwt.claims).toEqual({ iss: TEAM_ID, iat: T0 / 1000 });
    expect(jwt.signatureBytes).toBe(64);
    expect(jwt.valid).toBe(true);
  });

  it("sends to the host of the address's registered environment", async () => {
    make();
    await provider.send(request("sandbox"));
    await provider.send(request("production"));
    expect(sandbox.seen).toHaveLength(1);
    expect(production.seen).toHaveLength(1);
  });

  it("reuses the provider token for fifty minutes, then signs a new one", async () => {
    make();
    await provider.send(request());
    clock += APNS_TOKEN_TTL_MS - 1;
    await provider.send(request());
    clock += 1;
    await provider.send(request());
    const tokens = production.seen.map((s) => String(s.headers.authorization));
    expect(tokens[1]).toBe(tokens[0]);
    expect(tokens[2]).not.toBe(tokens[0]);
    expect(APNS_TOKEN_TTL_MS).toBeLessThan(60 * 60_000);
  });

  it("signs a new token at once after APNs refuses the current one", async () => {
    make();
    production.answers.push({ status: 403, reason: "ExpiredProviderToken" });
    expect(await provider.send(request())).toEqual({ outcome: "retry", errorClass: "server" });
    clock += 1000;
    await provider.send(request());
    const tokens = production.seen.map((s) => String(s.headers.authorization));
    expect(tokens[1]).not.toBe(tokens[0]);
  });

  it.each([
    [{ status: 410, reason: "Unregistered" }, { outcome: "unregistered" }],
    [{ status: 400, reason: "BadDeviceToken" }, { outcome: "unregistered" }],
    // A wrong configured topic gives this for every token: kept, and reported (#1848).
    [
      { status: 400, reason: "DeviceTokenNotForTopic" },
      { outcome: "retry", errorClass: "server", reason: "provider-rejected-config" },
    ],
    [
      { status: 400, reason: "BadTopic" },
      { outcome: "retry", errorClass: "server" },
    ],
    [
      { status: 429, reason: "TooManyRequests", headers: { "retry-after": "30" } },
      { outcome: "retry", errorClass: "rate-limited", retryAfterMs: 30_000 },
    ],
    [
      { status: 503, reason: "ServiceUnavailable" },
      { outcome: "retry", errorClass: "server" },
    ],
    [
      { status: 500, reason: "InternalServerError" },
      { outcome: "retry", errorClass: "server" },
    ],
  ])("maps %j", async (answer, expected) => {
    make();
    production.answers.push(answer);
    const result = await provider.send(request());
    expect({ retryAfterMs: undefined, ...result }).toEqual({ retryAfterMs: undefined, ...expected });
  });

  it("hands APNs nothing once the alert has expired, and answers expired", async () => {
    make();
    clock = T0 + 3_600_000;
    expect(await provider.send(request())).toEqual({ outcome: "expired" });
    expect(production.seen).toHaveLength(0);
    clock -= 1;
    expect(await provider.send(request())).toEqual({ outcome: "accepted" });
  });

  it("answers retry with the class network when APNs cannot be reached", async () => {
    const closed = await fakeApns(tls);
    await new Promise((r) => closed.server.close(r));
    const unreachable = new ApnsDirectProvider({
      key: p8,
      keyId: KEY_ID,
      teamId: TEAM_ID,
      topic: TOPIC,
      now: () => new Date(T0),
      origins: { production: closed.origin },
      tls: { ca: tls.cert },
    });
    expect(await unreachable.send(request())).toEqual({ outcome: "retry", errorClass: "network" });
    unreachable.close();
  });

  it("refuses an untrusted certificate as a network failure", async () => {
    const untrusting = new ApnsDirectProvider({
      key: p8,
      keyId: KEY_ID,
      teamId: TEAM_ID,
      topic: TOPIC,
      now: () => new Date(T0),
      origins: { production: production.origin },
    });
    production.seen.length = 0;
    expect(await untrusting.send(request())).toEqual({ outcome: "retry", errorClass: "network" });
    expect(production.seen).toHaveLength(0);
    untrusting.close();
  });

  it("never sends an FCM address to APNs, and answers provider-not-configured (#1848)", async () => {
    make();
    expect(await provider.send(fcmRequest())).toEqual({
      outcome: "retry",
      errorClass: "server",
      reason: "provider-not-configured",
    });
    expect(production.seen).toHaveLength(0);
    expect(sandbox.seen).toHaveLength(0);
  });

  it("refuses a key that is not P-256", () => {
    const rsa = generateKeyPairSync("rsa", { modulusLength: 2048 }).privateKey;
    expect(() => new ApnsDirectProvider({ key: rsa, keyId: KEY_ID, teamId: TEAM_ID, topic: TOPIC })).toThrow(/P-256/);
    expect(createPublicKey(privateKey).asymmetricKeyType).toBe("ec");
  });
});

describe("relay", () => {
  let server: Server;
  let url: string;
  const seen: { headers: IncomingMessage["headers"]; body: string; path: string | undefined }[] = [];
  const answers: { status: number; headers?: Record<string, string>; body?: string }[] = [];

  beforeAll(async () => {
    server = createServer((req: IncomingMessage, res: ServerResponse) => {
      const chunks: Buffer[] = [];
      req.on("data", (chunk: Buffer) => chunks.push(chunk));
      req.on("end", () => {
        seen.push({ headers: req.headers, body: Buffer.concat(chunks).toString(), path: req.url });
        const answer = answers.shift() ?? { status: 202 };
        res.writeHead(answer.status, answer.headers ?? {});
        res.end(answer.body ?? "{}");
      });
    });
    await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
    url = `http://127.0.0.1:${(server.address() as AddressInfo).port}`;
  });
  afterAll(() => new Promise((r) => server.close(r)));
  afterEach(() => {
    seen.length = 0;
    answers.length = 0;
  });

  it("sends the template id and its numbers with the daemon's bearer, and nothing else", async () => {
    const relay = new RelayPushProvider({ url, credential: RELAY_TOKEN });
    expect(await relay.send(request("sandbox"))).toEqual({ outcome: "accepted" });
    expect(seen).toHaveLength(1);
    const [{ headers, body, path }] = seen as [(typeof seen)[number]];
    expect(path).toBe("/v1/push");
    expect(headers.authorization).toBe(`Bearer ${RELAY_TOKEN}`);
    expect(JSON.parse(body)).toEqual({
      token: DEVICE,
      environment: "sandbox",
      template: "attention-waiting",
      count: 3,
      badge: 3,
      collapseKey: MOBILE_PUSH_COLLAPSE_KEY,
      expiresAt: new Date(T0 + 3_600_000).toISOString(),
      hint: HINT,
    });
  });

  it.each([
    [{ status: 200 }, { outcome: "accepted" }],
    [{ status: 410 }, { outcome: "unregistered" }],
    [
      { status: 429, headers: { "retry-after": "12" } },
      { outcome: "retry", errorClass: "rate-limited", retryAfterMs: 12_000 },
    ],
    [{ status: 502 }, { outcome: "retry", errorClass: "server" }],
    [{ status: 401 }, { outcome: "retry", errorClass: "server" }],
  ])("maps %j", async (answer, expected) => {
    answers.push(answer);
    const result = await new RelayPushProvider({ url, credential: RELAY_TOKEN }).send(request());
    expect({ retryAfterMs: undefined, ...result }).toEqual({ retryAfterMs: undefined, ...expected });
  });

  it("sends an FCM address with its provider and no environment or topic (#1848)", async () => {
    const relay = new RelayPushProvider({ url, credential: RELAY_TOKEN });
    expect(await relay.send(fcmRequest())).toEqual({ outcome: "accepted" });
    expect(JSON.parse(seen[0]!.body)).toEqual({
      provider: "fcm",
      token: FCM_DEVICE,
      template: "attention-waiting",
      count: 3,
      badge: 3,
      collapseKey: MOBILE_PUSH_COLLAPSE_KEY,
      expiresAt: new Date(T0 + 3_600_000).toISOString(),
      hint: HINT,
    });
    expect(seen[0]!.body).not.toContain(FCM_TOPIC);
  });

  it("reads the relay's typed provider-not-configured answer, and only that, from a 503", async () => {
    answers.push(
      { status: 503, body: JSON.stringify({ status: "provider-not-configured", provider: "fcm" }) },
      { status: 503, body: "{}" },
      { status: 502, body: JSON.stringify({ status: "provider-not-configured" }) },
      { status: 503, body: `{"status":"provider-not-configured","pad":"${"x".repeat(2048)}"}` },
    );
    const relay = new RelayPushProvider({ url, credential: RELAY_TOKEN });
    expect(await relay.send(fcmRequest())).toEqual({
      outcome: "retry",
      errorClass: "server",
      reason: "provider-not-configured",
      retryAfterMs: undefined,
    });
    for (let i = 0; i < 3; i++)
      expect(await relay.send(fcmRequest())).toEqual({
        outcome: "retry",
        errorClass: "server",
        retryAfterMs: undefined,
      });
  });

  it("reads the relay's typed provider-rejected answer as a kept, reported retry (#1848)", async () => {
    answers.push(
      {
        status: 503,
        body: JSON.stringify({ status: "provider-rejected", provider: "fcm", reason: "SENDER_ID_MISMATCH" }),
      },
      { status: 502, body: JSON.stringify({ status: "provider-rejected", provider: "fcm" }) },
    );
    const relay = new RelayPushProvider({ url, credential: RELAY_TOKEN });
    expect(await relay.send(fcmRequest())).toEqual({
      outcome: "retry",
      errorClass: "server",
      reason: "provider-rejected-config",
      retryAfterMs: undefined,
    });
    expect(await relay.send(fcmRequest())).toEqual({ outcome: "retry", errorClass: "server", retryAfterMs: undefined });
  });

  it("reads at most 1 KiB of an answer, cancels the stream there, and retries it as a server error", async () => {
    let pulled = 0;
    let cancelled = false;
    const chunk = new Uint8Array(256).fill(0x20);
    // An endless body with no length: it can only end by being cancelled.
    const endless = () =>
      new ReadableStream<Uint8Array>({
        pull(controller) {
          pulled += 1;
          controller.enqueue(chunk);
        },
        cancel() {
          cancelled = true;
        },
      });
    const fetch = (async () => new Response(endless(), { status: 410 })) as unknown as typeof globalThis.fetch;
    const relay = new RelayPushProvider({ url, credential: RELAY_TOKEN, fetch });
    // A 410 whose body is not the relay's never deletes the address.
    expect(await relay.send(request())).toEqual({ outcome: "retry", errorClass: "server", retryAfterMs: undefined });
    expect(cancelled).toBe(true);
    // 1024 / 256 = 4 chunks fit; the fifth passes the cap. The stream may pull ahead by its
    // high-water mark, never by the body.
    expect(pulled).toBeLessThanOrEqual(7);

    // A declared length over the cap is cancelled before any byte is read.
    let declaredPulled = 0;
    let declaredCancelled = false;
    const declared = new ReadableStream<Uint8Array>({
      pull(controller) {
        declaredPulled += 1;
        controller.enqueue(chunk);
      },
      cancel() {
        declaredCancelled = true;
      },
    });
    const big = (async () =>
      new Response(declared, {
        status: 503,
        headers: { "content-length": "4096" },
      })) as unknown as typeof globalThis.fetch;
    expect(await new RelayPushProvider({ url, credential: RELAY_TOKEN, fetch: big }).send(request())).toEqual({
      outcome: "retry",
      errorClass: "server",
      retryAfterMs: undefined,
    });
    expect(declaredCancelled).toBe(true);
    expect(declaredPulled).toBeLessThanOrEqual(1);

    // Exactly 1 KiB is still read.
    const exact = (async () =>
      new Response(new Uint8Array(1024).fill(0x20), { status: 200 })) as unknown as typeof globalThis.fetch;
    expect(await new RelayPushProvider({ url, credential: RELAY_TOKEN, fetch: exact }).send(request())).toEqual({
      outcome: "accepted",
    });
  });

  it("answers retry with the class network when the relay cannot be reached", async () => {
    const relay = new RelayPushProvider({ url: "http://127.0.0.1:1", credential: RELAY_TOKEN });
    expect(await relay.send(request())).toEqual({ outcome: "retry", errorClass: "network" });
  });

  it("refuses plain http to anything but loopback, a URL with a password, and a malformed credential", () => {
    expect(() => new RelayPushProvider({ url: "http://relay.example.test", credential: RELAY_TOKEN })).toThrow(/https/);
    expect(() => new RelayPushProvider({ url: "https://u:p@relay.example.test", credential: RELAY_TOKEN })).toThrow(
      /password/,
    );
    expect(() => new RelayPushProvider({ url: "https://relay.example.test", credential: "short" })).toThrow(/token/);
  });

  it("refuses a payload outside the template before anything is sent", async () => {
    const relay = new RelayPushProvider({ url, credential: RELAY_TOKEN });
    const bad = request();
    bad.template.hint = "not a hint";
    await expect(relay.send(bad)).rejects.toThrow();
    expect(seen).toHaveLength(0);
  });
});

describe("mobile.push config", () => {
  let dir: string;
  beforeAll(async () => {
    dir = await mkdtemp(join(tmpdir(), "orrery-push-config-"));
  });
  afterAll(() => rm(dir, { recursive: true, force: true }));

  it("builds no provider for none or an absent section", () => {
    expect(configuredPushProvider(undefined, dir)).toBeUndefined();
    expect(configuredPushProvider({ provider: "none" }, dir)).toBeUndefined();
  });

  it("reads the relay credential from its file, relative to the config directory", async () => {
    await writeFile(join(dir, "relay.token"), `${RELAY_TOKEN}\n`);
    const provider = configuredPushProvider(
      { provider: "relay", url: "https://relay.example.test", credentialFile: "relay.token" },
      dir,
    );
    expect(provider?.name).toBe("relay");
  });

  it("refuses a credential file that holds anything but one relay token", async () => {
    await writeFile(join(dir, "other"), "-----BEGIN OPENSSH PRIVATE KEY-----\nabc\n");
    expect(() =>
      configuredPushProvider({ provider: "relay", url: "https://relay.example.test", credentialFile: "other" }, dir),
    ).toThrow(/credentialFile/);
    expect(() =>
      configuredPushProvider({ provider: "relay", url: "https://relay.example.test", credentialFile: "missing" }, dir),
    ).toThrow(/cannot read/);
  });

  it("reads the APNs key from its file and refuses one that is not a P-256 key", async () => {
    const p8 = generateKeyPairSync("ec", { namedCurve: "P-256" }).privateKey.export({ type: "pkcs8", format: "pem" });
    await writeFile(join(dir, "AuthKey.p8"), p8);
    await writeFile(join(dir, "not-a-key.p8"), "nope");
    const config = { provider: "apns" as const, keyId: KEY_ID, teamId: TEAM_ID, topic: TOPIC };
    expect(configuredPushProvider({ ...config, keyFile: join(dir, "AuthKey.p8") }, "/")?.name).toBe("apns-direct");
    expect(() => configuredPushProvider({ ...config, keyFile: "not-a-key.p8" }, dir)).toThrow(/keyFile/);
  });
});

describe("mobile.push in the config schema", () => {
  const parse = (push: unknown) => OrreryConfigSchema.safeParse({ mobile: { push } });

  it("takes each provider with its file references", () => {
    expect(parse({ provider: "none" }).success).toBe(true);
    expect(parse({ provider: "relay", url: "https://relay.example.test", credentialFile: "relay.token" }).success).toBe(
      true,
    );
    expect(
      parse({ provider: "apns", keyFile: "AuthKey.p8", keyId: KEY_ID, teamId: TEAM_ID, topic: TOPIC }).success,
    ).toBe(true);
  });

  it("refuses a secret in the config text, plain http and an unknown provider", () => {
    expect(
      parse({ provider: "relay", url: "https://relay.example.test", credentialFile: "f", credential: RELAY_TOKEN })
        .success,
    ).toBe(false);
    expect(parse({ provider: "relay", url: "http://relay.example.test", credentialFile: "f" }).success).toBe(false);
    expect(
      parse({
        provider: "apns",
        keyFile: "k",
        key: "-----BEGIN PRIVATE KEY-----",
        keyId: KEY_ID,
        teamId: TEAM_ID,
        topic: TOPIC,
      }).success,
    ).toBe(false);
    expect(parse({ provider: "fcm" }).success).toBe(false);
  });
});
