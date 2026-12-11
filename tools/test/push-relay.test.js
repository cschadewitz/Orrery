/** The push relay Worker (#475): auth, fixed templates only, rate limits, the APNs call and its JWT, against a fake APNs; and its deploy workflow. */
import { createHash, generateKeyPairSync, verify } from "node:crypto";
import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";
import { MOBILE_PUSH_COLLAPSE_KEY, MobilePushPayloadSchema, mobilePushPayload } from "@orrery/protocol";
import { RelayPushProvider } from "@orrery/daemon";
import {
  COLLAPSE_KEY,
  JWT_TTL_MS,
  RATE_LIMIT,
  createRelayState,
  handle,
  renderPayload,
} from "../deploy/push-relay/worker.js";

const sha = (text) => createHash("sha256").update(text).digest("hex");
const DAEMON = "d".repeat(43);
const DEVICE = "ab".repeat(32);
const HINT = "AAAAAAAAAAAAAAAAAAAAAA";
const T0 = Date.UTC(2026, 11, 10, 12, 0, 0);
const { privateKey, publicKey } = generateKeyPairSync("ec", { namedCurve: "P-256" });

function env(extra = {}) {
  return {
    RELAY_TOKENS: JSON.stringify({ [sha(DAEMON)]: { name: "test daemon" } }),
    APNS_KEY_ID: "ABC123DEFG",
    APNS_TEAM_ID: "TEAM123456",
    APNS_KEY_P8: privateKey.export({ type: "pkcs8", format: "pem" }).toString(),
    APNS_TOPIC: "com.schadewitz.orrery.companion",
    ...extra,
  };
}

function body(overrides = {}) {
  return {
    token: DEVICE,
    environment: "production",
    template: "attention-waiting",
    count: 2,
    badge: 2,
    collapseKey: MOBILE_PUSH_COLLAPSE_KEY,
    expiresAt: new Date(T0 + 3_600_000).toISOString(),
    hint: HINT,
    ...overrides,
  };
}

function post(payload, { token = DAEMON, path = "/v1/push", method = "POST", contentType = "application/json" } = {}) {
  const headers = new Headers({ "Content-Type": contentType });
  if (token) headers.set("Authorization", `Bearer ${token}`);
  return new Request(`https://relay.example.test${path}`, {
    method,
    headers,
    ...(method === "GET" ? {} : { body: typeof payload === "string" ? payload : JSON.stringify(payload) }),
  });
}

/** A fake APNs: records each call and answers from a script. */
function apns(...answers) {
  const calls = [];
  const fetch = async (url, init) => {
    calls.push({ url, init });
    const answer = answers.shift() ?? { status: 200 };
    return new Response(answer.reason ? JSON.stringify({ reason: answer.reason }) : null, {
      status: answer.status,
      headers: answer.headers ?? {},
    });
  };
  return { calls, fetch };
}

function deps(fake, clock = { now: T0 }, state = createRelayState()) {
  return { fetch: fake.fetch, now: () => clock.now, state };
}

function decodeJwt(jwt) {
  const [header, claims, signature] = jwt.split(".");
  return {
    header: JSON.parse(Buffer.from(header, "base64url").toString()),
    claims: JSON.parse(Buffer.from(claims, "base64url").toString()),
    valid: verify(
      "sha256",
      Buffer.from(`${header}.${claims}`),
      { key: publicKey, dsaEncoding: "ieee-p1363" },
      Buffer.from(signature, "base64url"),
    ),
  };
}

describe("push relay Worker", () => {
  it("refuses a request without a known daemon token", async () => {
    const fake = apns();
    for (const token of [null, "x".repeat(43), "short"]) {
      const response = await handle(post(body(), { token }), env(), deps(fake));
      expect(response.status).toBe(401);
    }
    expect((await handle(post(body()), env({ RELAY_TOKENS: "not json" }), deps(fake))).status).toBe(503);
    expect(fake.calls).toEqual([]);
  });

  it("serves only POST /v1/push", async () => {
    const fake = apns();
    expect((await handle(post(body(), { path: "/" }), env(), deps(fake))).status).toBe(404);
    expect((await handle(post(body(), { method: "GET" }), env(), deps(fake))).status).toBe(405);
    expect((await handle(post(body(), { contentType: "text/plain" }), env(), deps(fake))).status).toBe(415);
    expect(fake.calls).toEqual([]);
  });

  it.each([
    ["free text", body({ alert: "Deploy prod?" })],
    ["a member missing", (({ hint: _hint, ...rest }) => rest)(body())],
    ["another template", body({ template: "custom" })],
    ["text as the count", body({ count: "Deploy prod?" })],
    ["a fractional badge", body({ badge: 1.5 })],
    ["a negative count", body({ count: -1 })],
    ["another collapse key", body({ collapseKey: "anything" })],
    ["text as the hint", body({ hint: "Deploy prod to every host" })],
    ["a malformed device token", body({ token: "zz" })],
    ["another environment", body({ environment: "staging" })],
    ["an expired alert", body({ expiresAt: new Date(T0 - 1).toISOString() })],
    ["an alert more than a day ahead", body({ expiresAt: new Date(T0 + 25 * 3_600_000).toISOString() })],
    ["an array", [body()]],
    ["not JSON", "{"],
  ])("refuses %s", async (_name, payload) => {
    const fake = apns();
    const response = await handle(post(payload), env(), deps(fake));
    expect(response.status).toBe(400);
    expect(fake.calls).toEqual([]);
  });

  it("refuses an oversized body", async () => {
    const fake = apns();
    const response = await handle(post(JSON.stringify({ ...body(), pad: "x".repeat(4096) })), env(), deps(fake));
    expect(response.status).toBe(413);
  });

  it("answers 503 and calls nothing while the APNs secrets are absent", async () => {
    const fake = apns();
    for (const missing of ["APNS_KEY_ID", "APNS_TEAM_ID", "APNS_KEY_P8"]) {
      const response = await handle(post(body()), env({ [missing]: undefined }), deps(fake));
      expect(response.status).toBe(503);
    }
    expect(fake.calls).toEqual([]);
  });

  it("sends exactly the fixed payload to the environment's host with a signed ES256 token", async () => {
    const fake = apns();
    expect((await handle(post(body()), env(), deps(fake))).status).toBe(200);
    expect((await handle(post(body({ environment: "sandbox" })), env(), deps(fake))).status).toBe(200);
    expect(fake.calls.map((c) => c.url)).toEqual([
      `https://api.push.apple.com/3/device/${DEVICE}`,
      `https://api.sandbox.push.apple.com/3/device/${DEVICE}`,
    ]);
    const { headers, body: sent } = fake.calls[0].init;
    expect(JSON.parse(sent)).toEqual(mobilePushPayload(2, HINT));
    expect(MobilePushPayloadSchema.parse(JSON.parse(sent))).toEqual(renderPayload({ count: 2, badge: 2, hint: HINT }));
    expect(headers["apns-topic"]).toBe("com.schadewitz.orrery.companion");
    expect(headers["apns-push-type"]).toBe("alert");
    expect(headers["apns-expiration"]).toBe(String((T0 + 3_600_000) / 1000));
    expect(headers["apns-collapse-id"]).toBe(COLLAPSE_KEY);
    expect(COLLAPSE_KEY).toBe(MOBILE_PUSH_COLLAPSE_KEY);
    const jwt = decodeJwt(headers.authorization.replace(/^bearer /, ""));
    expect(jwt.header).toEqual({ alg: "ES256", kid: "ABC123DEFG" });
    expect(jwt.claims).toEqual({ iss: "TEAM123456", iat: T0 / 1000 });
    expect(jwt.valid).toBe(true);
  });

  it("reuses the provider token for fifty minutes and renews it after APNs refuses it", async () => {
    const fake = apns(
      { status: 200 },
      { status: 200 },
      { status: 200 },
      { status: 403, reason: "ExpiredProviderToken" },
    );
    const clock = { now: T0 };
    const d = deps(fake, clock);
    await handle(post(body()), env(), d);
    clock.now += JWT_TTL_MS - 1;
    await handle(post(body()), env(), d);
    clock.now += 1;
    await handle(post(body({ expiresAt: new Date(clock.now + 60_000).toISOString() })), env(), d);
    const refused = await handle(post(body({ expiresAt: new Date(clock.now + 60_000).toISOString() })), env(), d);
    expect(refused.status).toBe(502);
    await handle(post(body({ expiresAt: new Date(clock.now + 60_000).toISOString() })), env(), d);
    const auth = fake.calls.map((c) => c.init.headers.authorization);
    expect(auth[1]).toBe(auth[0]);
    expect(auth[2]).not.toBe(auth[0]);
    expect(auth[3]).toBe(auth[2]);
    expect(auth[4]).not.toBe(auth[3]);
  });

  it.each([
    [{ status: 410, reason: "Unregistered" }, 410],
    [{ status: 400, reason: "BadDeviceToken" }, 410],
    [{ status: 400, reason: "DeviceTokenNotForTopic" }, 410],
    [{ status: 400, reason: "BadTopic" }, 502],
    [{ status: 429, reason: "TooManyRequests" }, 429],
    [{ status: 503, reason: "ServiceUnavailable", headers: { "retry-after": "20" } }, 502],
  ])("maps APNs %j to %i", async (answer, status) => {
    const response = await handle(post(body()), env(), deps(apns(answer)));
    expect(response.status).toBe(status);
    if (answer.headers) expect(response.headers.get("Retry-After")).toBe("20");
  });

  it("limits sends per device token per minute", async () => {
    const fake = apns();
    const clock = { now: T0 };
    const d = deps(fake, clock);
    for (let i = 0; i < RATE_LIMIT; i++) expect((await handle(post(body()), env(), d)).status).toBe(200);
    const limited = await handle(post(body()), env(), d);
    expect(limited.status).toBe(429);
    expect(limited.headers.get("Retry-After")).toBe("60");
    // Another device is not held back by this one.
    expect((await handle(post(body({ token: "cd".repeat(32) })), env(), d)).status).toBe(200);
    expect(fake.calls).toHaveLength(RATE_LIMIT + 1);
    clock.now += 60_000;
    expect((await handle(post(body({ expiresAt: new Date(clock.now + 60_000).toISOString() })), env(), d)).status).toBe(
      200,
    );
  });

  it("uses the rate limiting binding, keyed by the device token's hash, when it is bound", async () => {
    const keys = [];
    const DEVICE_LIMIT = { limit: async ({ key }) => (keys.push(key), { success: false }) };
    const fake = apns();
    expect((await handle(post(body()), env({ DEVICE_LIMIT }), deps(fake))).status).toBe(429);
    expect(keys).toEqual([sha(DEVICE)]);
    expect(fake.calls).toEqual([]);
  });

  it("is what the daemon's relay provider expects, end to end", async () => {
    const fake = apns({ status: 200 }, { status: 410, reason: "Unregistered" });
    const d = deps(fake);
    const relay = new RelayPushProvider({
      url: "https://relay.example.test",
      credential: DAEMON,
      fetch: async (url, init) => handle(new Request(url, init), env(), d),
    });
    const send = {
      address: { token: DEVICE, environment: "sandbox", topic: "com.schadewitz.orrery.companion" },
      template: { kind: "attention-waiting", waiting: 4, hint: HINT },
      badge: 4,
      collapseKey: MOBILE_PUSH_COLLAPSE_KEY,
      expiresAt: new Date(T0 + 3_600_000).toISOString(),
    };
    expect(await relay.send(send)).toEqual({ outcome: "accepted" });
    expect(JSON.parse(fake.calls[0].init.body)).toEqual(mobilePushPayload(4, HINT));
    expect(await relay.send(send)).toEqual({ outcome: "unregistered" });
  });
});

describe("push-relay-deploy.yml", () => {
  const workflow = readFileSync(new URL("../../.github/workflows/push-relay-deploy.yml", import.meta.url), "utf8");
  const steps = workflow.split("    steps:\n")[1].split(/\n(?= {6}- )/);

  it("does nothing but note the skip until every secret is set", () => {
    const [gate, ...rest] = steps;
    expect(gate).toContain("id: ready");
    for (const name of [
      "CLOUDFLARE_API_TOKEN",
      "CLOUDFLARE_ACCOUNT_ID",
      "APNS_KEY_ID",
      "APNS_TEAM_ID",
      "APNS_KEY_P8",
      "PUSH_RELAY_TOKENS",
    ])
      expect(gate).toContain(`secrets.${name} != ''`);
    for (const step of rest) expect(step).toContain("if: steps.ready.outputs.ready == 'true'");
  });

  it("deploys only from main, in its own environment, with a pinned wrangler", () => {
    expect(workflow).toContain("if: github.ref == 'refs/heads/main'");
    expect(workflow).toContain("environment: push-relay");
    expect(workflow).toMatch(/WRANGLER_VERSION: \d+\.\d+\.\d+\n/);
    expect(workflow).not.toMatch(/uses: [^@\n]+@(?![0-9a-f]{40} )/);
  });

  it("names no host or account of its own", () => {
    const hosts = workflow.match(/[a-z0-9-]+(\.[a-z0-9-]+)+\.(com|net|org|dev|io|app)\b/gi) ?? [];
    expect(hosts).toEqual([]);
  });
});
