/**
 * The push relay Worker (#475): auth, fixed templates only, the byte-bounded body read, rate
 * limits, the APNs call and its JWT, against a fake APNs; and its deploy workflow and its gate.
 * The FCM half (#1848) against a fake FCM and a fake Google token endpoint: the RS256 grant JWT
 * verified with a generated RSA key, the cached access token, the data-only message, the error
 * mapping, and `provider-not-configured` when the service account is not set.
 */
import { createHash, generateKeyPairSync, verify } from "node:crypto";
import { describe, expect, it } from "vitest";
import {
  MOBILE_PUSH_COLLAPSE_KEY,
  MobilePushFcmDataSchema,
  MobilePushPayloadSchema,
  mobilePushFcmData,
  mobilePushPayload,
} from "@orrery/protocol";
import { RelayPushProvider } from "@orrery/daemon";
import {
  ACCESS_TOKEN_MARGIN_MS,
  COLLAPSE_KEY,
  FCM_SCOPE,
  JWT_TTL_MS,
  MAX_BODY_BYTES,
  RATE_LIMIT,
  createRelayState,
  handle,
  renderFcmData,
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
    ["a count of zero announced as waiting", body({ count: 0, badge: 0 })],
    ["a badge that is not the count", body({ badge: 3 })],
    ["a count on the failure template", body({ template: "attention-failed", count: 1, badge: 1 })],
    ["a badge on the failure template", body({ template: "attention-failed", count: 0, badge: 1 })],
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
    expect(fake.calls).toEqual([]);
  });

  /**
   * A request whose body is an endless stream with no Content-Length, and what the Worker did
   * with it: how many bytes it pulled and whether it cancelled the stream.
   */
  function streamed({ chunk = 512, declared } = {}) {
    const seen = { pulled: 0, cancelled: false };
    const piece = new TextEncoder().encode(`{"pad":"${"x".repeat(chunk - 9)}`.slice(0, chunk));
    const stream = new ReadableStream(
      {
        pull(controller) {
          seen.pulled += piece.byteLength;
          controller.enqueue(piece);
        },
        cancel() {
          seen.cancelled = true;
        },
      },
      { highWaterMark: 0 },
    );
    const headers = new Headers({ "Content-Type": "application/json", Authorization: `Bearer ${DAEMON}` });
    if (declared !== undefined) headers.set("Content-Length", String(declared));
    const request = new Request("https://relay.example.test/v1/push", {
      method: "POST",
      headers,
      body: stream,
      duplex: "half",
    });
    return { request, seen };
  }

  it("cancels a streamed oversize body with no Content-Length, answers 413 and calls nothing", async () => {
    const fake = apns();
    const limiter = [];
    const DEVICE_LIMIT = { limit: async (key) => (limiter.push(key), { success: true }) };
    const { request, seen } = streamed();
    expect(request.headers.get("Content-Length")).toBeNull();
    const response = await handle(request, env({ DEVICE_LIMIT }), deps(fake));
    expect(response.status).toBe(413);
    expect(seen.cancelled).toBe(true);
    // Read no further than the limit and the chunk that crossed it.
    expect(seen.pulled).toBeGreaterThan(MAX_BODY_BYTES);
    expect(seen.pulled).toBeLessThanOrEqual(MAX_BODY_BYTES + 2 * 512);
    expect(limiter).toEqual([]);
    expect(fake.calls).toEqual([]);
  });

  it("refuses a declared Content-Length over the limit without reading the body", async () => {
    const fake = apns();
    const { request, seen } = streamed({ declared: MAX_BODY_BYTES + 1 });
    const response = await handle(request, env(), deps(fake));
    expect(response.status).toBe(413);
    expect(seen.pulled).toBe(0);
    expect(fake.calls).toEqual([]);
  });

  it("counts bytes, not characters", async () => {
    const fake = apns();
    // Under the limit in UTF-16 code units, over it in UTF-8 bytes.
    const padded = JSON.stringify({ ...body(), pad: "\u00e9".repeat(MAX_BODY_BYTES / 2) });
    expect(padded.length).toBeLessThan(MAX_BODY_BYTES * 2);
    expect(new TextEncoder().encode(padded).byteLength).toBeGreaterThan(MAX_BODY_BYTES);
    expect((await handle(post(padded), env(), deps(fake))).status).toBe(413);
    expect(fake.calls).toEqual([]);
  });

  it("answers a typed 503 and calls nothing while the APNs secrets are absent", async () => {
    const fake = apns();
    for (const missing of ["APNS_KEY_ID", "APNS_TEAM_ID", "APNS_KEY_P8"]) {
      const response = await handle(post(body()), env({ [missing]: undefined }), deps(fake));
      expect(response.status).toBe(503);
      expect(await response.json()).toEqual({ status: "provider-not-configured", provider: "apns" });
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
    expect(JSON.parse(sent)).toEqual(mobilePushPayload({ kind: "attention-waiting", waiting: 2, hint: HINT }));
    expect(MobilePushPayloadSchema.parse(JSON.parse(sent))).toEqual(
      renderPayload({ template: "attention-waiting", count: 2, badge: 2, hint: HINT }),
    );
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

  it("sends the count-free failure template with a cleared badge", async () => {
    const fake = apns();
    const response = await handle(post(body({ template: "attention-failed", count: 0, badge: 0 })), env(), deps(fake));
    expect(response.status).toBe(200);
    const sent = JSON.parse(fake.calls[0].init.body);
    expect(sent).toEqual(mobilePushPayload({ kind: "attention-failed", hint: HINT }));
    expect(sent.aps).toEqual({
      alert: { "loc-key": "ATTENTION_FAILED" },
      badge: 0,
      "thread-id": "attention",
      category: "ORRERY_ATTENTION",
    });
    expect(MobilePushPayloadSchema.parse(sent)).toEqual(sent);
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
    // As likely a wrong APNS_TOPIC as a stale token: kept, typed (#1848).
    [{ status: 400, reason: "DeviceTokenNotForTopic" }, 503],
    [{ status: 400, reason: "BadTopic" }, 502],
    [{ status: 429, reason: "TooManyRequests" }, 429],
    [{ status: 503, reason: "ServiceUnavailable", headers: { "retry-after": "20" } }, 502],
  ])("maps APNs %j to %i", async (answer, status) => {
    const response = await handle(post(body()), env(), deps(apns(answer)));
    expect(response.status).toBe(status);
    if (status === 503)
      expect(await response.json()).toEqual({
        status: "provider-rejected",
        provider: "apns",
        reason: "DeviceTokenNotForTopic",
      });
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
    const fake = apns({ status: 200 }, { status: 200 }, { status: 410, reason: "Unregistered" });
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
    expect(JSON.parse(fake.calls[0].init.body)).toEqual(mobilePushPayload(send.template));
    const failed = { ...send, template: { kind: "attention-failed", hint: HINT }, badge: 0 };
    expect(await relay.send(failed)).toEqual({ outcome: "accepted" });
    expect(JSON.parse(fake.calls[1].init.body)).toEqual(mobilePushPayload(failed.template));
    expect(await relay.send(send)).toEqual({ outcome: "unregistered" });
  });
});

const FCM_DEVICE = `fcmTok00001:APA91b${"Qw_3-".repeat(28)}`;
const PROJECT = "orrery-companion-test";
const rsa = generateKeyPairSync("rsa", { modulusLength: 2048 });
const SERVICE_ACCOUNT = {
  type: "service_account",
  project_id: PROJECT,
  private_key_id: "0123456789abcdef0123456789abcdef01234567",
  private_key: rsa.privateKey.export({ type: "pkcs8", format: "pem" }).toString(),
  client_email: `relay@${PROJECT}.iam.gserviceaccount.com`,
  client_id: "100000000000000000000",
  token_uri: "https://attacker.invalid/token",
};

function fcmEnv(extra = {}) {
  return env({ FCM_SERVICE_ACCOUNT_JSON: JSON.stringify(SERVICE_ACCOUNT), ...extra });
}

function fcmBody(overrides = {}) {
  const { environment: _environment, ...rest } = body({ token: FCM_DEVICE });
  return { provider: "fcm", ...rest, ...overrides };
}

/**
 * A fake Google: the token endpoint checks the grant JWT against the generated RSA key and issues
 * numbered access tokens; FCM answers from a script and records each message.
 */
function google(...answers) {
  const grants = [];
  const sends = [];
  let issued = 0;
  const tokenAnswers = [];
  const fetch = async (url, init) => {
    if (url === "https://oauth2.googleapis.com/token") {
      const form = new URLSearchParams(init.body);
      const assertion = form.get("assertion");
      const [header, claims, signature] = assertion.split(".");
      const grant = {
        contentType: init.headers["content-type"],
        grantType: form.get("grant_type"),
        header: JSON.parse(Buffer.from(header, "base64url").toString()),
        claims: JSON.parse(Buffer.from(claims, "base64url").toString()),
        valid: verify("sha256", Buffer.from(`${header}.${claims}`), rsa.publicKey, Buffer.from(signature, "base64url")),
      };
      grants.push(grant);
      const scripted = tokenAnswers.shift();
      if (scripted) return scripted();
      if (!grant.valid) return new Response(JSON.stringify({ error: "invalid_grant" }), { status: 400 });
      issued += 1;
      return new Response(
        JSON.stringify({ access_token: `ya29.fake-${issued}`, expires_in: 3599, token_type: "Bearer" }),
        { status: 200, headers: { "content-type": "application/json" } },
      );
    }
    sends.push({ url, init, message: JSON.parse(init.body) });
    const answer = answers.shift() ?? { status: 200, body: { name: `projects/${PROJECT}/messages/1` } };
    if (answer instanceof Error) throw answer;
    return new Response(answer.body ? JSON.stringify(answer.body) : null, {
      status: answer.status,
      headers: answer.headers ?? {},
    });
  };
  return { grants, sends, fetch, tokenAnswers, calls: sends };
}

/** An FCM error body; `untyped` leaves the `@type` off each detail, so none counts. */
const fcmError = (status, code, { tokenField = false, errorCode = code, untyped = false } = {}) => ({
  status,
  body: {
    error: {
      code: status,
      message: "synthetic",
      status: code,
      details: [
        { ...(untyped ? {} : { "@type": "type.googleapis.com/google.firebase.fcm.v1.FcmError" }), errorCode },
        ...(tokenField
          ? [
              {
                ...(untyped ? {} : { "@type": "type.googleapis.com/google.rpc.BadRequest" }),
                fieldViolations: [{ field: "message.token", description: "not a valid FCM registration token" }],
              },
            ]
          : []),
      ],
    },
  },
});

describe("push relay Worker, FCM (#1848)", () => {
  it("mints an access token with an RS256 grant signed by the service account's key", async () => {
    const fake = google();
    const response = await handle(post(fcmBody()), fcmEnv(), deps(fake));
    expect(response.status).toBe(200);
    expect(fake.grants).toHaveLength(1);
    const [grant] = fake.grants;
    expect(grant.valid).toBe(true);
    expect(grant.contentType).toBe("application/x-www-form-urlencoded");
    expect(grant.grantType).toBe("urn:ietf:params:oauth:grant-type:jwt-bearer");
    expect(grant.header).toEqual({ alg: "RS256", typ: "JWT", kid: SERVICE_ACCOUNT.private_key_id });
    expect(grant.claims).toEqual({
      iss: SERVICE_ACCOUNT.client_email,
      scope: FCM_SCOPE,
      // Google's endpoint, never the `token_uri` the JSON names.
      aud: "https://oauth2.googleapis.com/token",
      iat: T0 / 1000,
      exp: T0 / 1000 + 3600,
    });
    expect(fake.sends[0].init.headers.authorization).toBe("Bearer ya29.fake-1");
  });

  it("sends a data-only, high-priority message with the fixed fields and a TTL to the alert's expiry", async () => {
    const fake = google();
    expect((await handle(post(fcmBody()), fcmEnv({ FCM_PACKAGE_NAME: "com.example.orrery" }), deps(fake))).status).toBe(
      200,
    );
    const [{ url, init, message }] = fake.sends;
    expect(url).toBe(`https://fcm.googleapis.com/v1/projects/${PROJECT}/messages:send`);
    expect(init.headers["content-type"]).toBe("application/json");
    expect(message).toEqual({
      message: {
        token: FCM_DEVICE,
        data: {
          locKey: "ATTENTION_WAITING",
          count: "2",
          badge: "2",
          threadId: "attention",
          category: "ORRERY_ATTENTION",
          h: HINT,
        },
        android: {
          priority: "HIGH",
          ttl: "3600s",
          collapse_key: MOBILE_PUSH_COLLAPSE_KEY,
          restricted_package_name: "com.example.orrery",
        },
      },
    });
    expect(message.message.notification).toBeUndefined();
    // Exactly what the protocol renders for the same alert.
    expect(message.message.data).toEqual(
      mobilePushFcmData(mobilePushPayload({ kind: "attention-waiting", waiting: 2, hint: HINT })),
    );
    expect(MobilePushFcmDataSchema.parse(message.message.data)).toEqual(message.message.data);
  });

  it("sends the count-free failure template, and uses FCM_PROJECT_ID over the account's project", async () => {
    const fake = google();
    const response = await handle(
      post(fcmBody({ template: "attention-failed", count: 0, badge: 0 })),
      fcmEnv({ FCM_PROJECT_ID: "other-project-01" }),
      deps(fake),
    );
    expect(response.status).toBe(200);
    expect(fake.sends[0].url).toBe("https://fcm.googleapis.com/v1/projects/other-project-01/messages:send");
    expect(fake.sends[0].message.message.data).toEqual(
      renderFcmData({ template: "attention-failed", count: 0, badge: 0, hint: HINT }),
    );
    expect(fake.sends[0].message.message.data).toEqual(
      mobilePushFcmData(mobilePushPayload({ kind: "attention-failed", hint: HINT })),
    );
  });

  it("caches the access token until shortly before it expires, and renews it after FCM refuses it", async () => {
    const fake = google({ status: 200 }, { status: 200 }, { status: 200 }, fcmError(401, "UNAUTHENTICATED"));
    const clock = { now: T0 };
    const d = deps(fake, clock);
    const at = () => post(fcmBody({ expiresAt: new Date(clock.now + 60_000).toISOString() }));
    await handle(at(), fcmEnv(), d);
    clock.now += 3599_000 - ACCESS_TOKEN_MARGIN_MS - 1;
    await handle(at(), fcmEnv(), d);
    clock.now += 1;
    await handle(at(), fcmEnv(), d);
    const refused = await handle(at(), fcmEnv(), d);
    expect(refused.status).toBe(503);
    expect(await refused.json()).toEqual({ status: "provider-rejected", provider: "fcm", reason: "UNAUTHENTICATED" });
    await handle(at(), fcmEnv(), d);
    expect(fake.sends.map((s) => s.init.headers.authorization)).toEqual([
      "Bearer ya29.fake-1",
      "Bearer ya29.fake-1",
      "Bearer ya29.fake-2",
      "Bearer ya29.fake-2",
      "Bearer ya29.fake-3",
    ]);
    expect(fake.grants.every((g) => g.valid)).toBe(true);
  });

  it.each([
    // Only FCM positively naming this token as gone answers 410, which deletes the address.
    [fcmError(404, "NOT_FOUND", { errorCode: "UNREGISTERED" }), 410],
    [fcmError(400, "INVALID_ARGUMENT", { tokenField: true }), 410],
    // The relay's own project or credentials were refused: the token is kept (503 provider-rejected).
    [fcmError(404, "NOT_FOUND", { untyped: true }), 503],
    [{ status: 404, body: undefined }, 503],
    [fcmError(404, "NOT_FOUND", { errorCode: "UNREGISTERED", untyped: true }), 503],
    [fcmError(404, "NOT_FOUND"), 503],
    [fcmError(403, "PERMISSION_DENIED", { errorCode: "SENDER_ID_MISMATCH" }), 503],
    [fcmError(403, "PERMISSION_DENIED"), 503],
    [fcmError(401, "UNAUTHENTICATED", { errorCode: "THIRD_PARTY_AUTH_ERROR" }), 503],
    // UNREGISTERED on anything but a 404, or a token field violation outside a typed BadRequest.
    [fcmError(400, "INVALID_ARGUMENT", { errorCode: "UNREGISTERED" }), 502],
    [fcmError(400, "INVALID_ARGUMENT", { tokenField: true, untyped: true }), 502],
    [fcmError(400, "INVALID_ARGUMENT"), 502],
    [fcmError(429, "RESOURCE_EXHAUSTED", { errorCode: "QUOTA_EXCEEDED" }), 429],
    [{ ...fcmError(503, "UNAVAILABLE"), headers: { "retry-after": "20" } }, 502],
    [fcmError(500, "INTERNAL"), 502],
    [{ status: 502, body: undefined }, 502],
  ])("maps FCM %j to %i", async (answer, status) => {
    const response = await handle(post(fcmBody()), fcmEnv(), deps(google(answer)));
    expect(response.status).toBe(status);
    if (status === 503) expect((await response.json()).status).toBe("provider-rejected");
    if (answer.headers) expect(response.headers.get("Retry-After")).toBe("20");
  });

  it("keeps the address through a project mismatch, and sends to it again once the operator fixes the relay", async () => {
    const fake = google(
      fcmError(403, "PERMISSION_DENIED", { errorCode: "SENDER_ID_MISMATCH" }),
      fcmError(404, "NOT_FOUND", { untyped: true }),
      { status: 200 },
      fcmError(404, "NOT_FOUND", { errorCode: "UNREGISTERED" }),
    );
    const d = deps(fake);
    const relay = new RelayPushProvider({
      url: "https://relay.example.test",
      credential: DAEMON,
      fetch: async (url, init) => handle(new Request(url, init), fcmEnv(), d),
    });
    const send = {
      address: { provider: "fcm", token: FCM_DEVICE, topic: "com.example.orrery" },
      template: { kind: "attention-waiting", waiting: 1, hint: HINT },
      badge: 1,
      collapseKey: MOBILE_PUSH_COLLAPSE_KEY,
      expiresAt: new Date(T0 + 3_600_000).toISOString(),
    };
    const rejected = {
      outcome: "retry",
      errorClass: "server",
      reason: "provider-rejected-config",
      retryAfterMs: undefined,
    };
    // A sender id mismatch, then an untyped 404 (an unknown project): kept, typed, retried.
    expect(await relay.send(send)).toEqual(rejected);
    expect(await relay.send(send)).toEqual(rejected);
    // Fixed: the same token is accepted.
    expect(await relay.send(send)).toEqual({ outcome: "accepted" });
    // Only a true UNREGISTERED deletes it.
    expect(await relay.send(send)).toEqual({ outcome: "unregistered" });
    expect(fake.sends.map((s) => s.message.message.token)).toEqual([FCM_DEVICE, FCM_DEVICE, FCM_DEVICE, FCM_DEVICE]);
  });

  it("answers a timeout or unreachable FCM, or token endpoint, with a retryable 502", async () => {
    const down = google(new DOMException("The operation was aborted due to timeout", "TimeoutError"));
    expect((await handle(post(fcmBody()), fcmEnv(), deps(down))).status).toBe(502);
    const tokenDown = google();
    tokenDown.tokenAnswers.push(() => {
      throw new TypeError("fetch failed");
    });
    tokenDown.tokenAnswers.push(() => new Response("{}", { status: 500 }));
    const d = deps(tokenDown);
    for (let i = 0; i < 2; i++) {
      const response = await handle(post(fcmBody()), fcmEnv(), d);
      expect(response.status).toBe(502);
      expect(response.headers.get("Retry-After")).toBe("30");
    }
    expect(tokenDown.sends).toEqual([]);
  });

  it.each([
    ["absent", { FCM_SERVICE_ACCOUNT_JSON: undefined }],
    ["empty", { FCM_SERVICE_ACCOUNT_JSON: "" }],
    ["not JSON", { FCM_SERVICE_ACCOUNT_JSON: "{" }],
    ["not a service account", { FCM_SERVICE_ACCOUNT_JSON: JSON.stringify({ ...SERVICE_ACCOUNT, type: "user" }) }],
    ["without a key", { FCM_SERVICE_ACCOUNT_JSON: JSON.stringify({ ...SERVICE_ACCOUNT, private_key: undefined }) }],
    [
      "with a key that cannot sign",
      {
        FCM_SERVICE_ACCOUNT_JSON: JSON.stringify({
          ...SERVICE_ACCOUNT,
          private_key: "-----BEGIN PRIVATE KEY-----\nAAAA\n-----END PRIVATE KEY-----\n",
        }),
      },
    ],
    ["with no project", { FCM_SERVICE_ACCOUNT_JSON: JSON.stringify({ ...SERVICE_ACCOUNT, project_id: undefined }) }],
    ["with a bad project override", { FCM_PROJECT_ID: "../../other" }],
    ["with a bad package name", { FCM_PACKAGE_NAME: "not a package" }],
  ])("answers provider-not-configured, and calls nothing, with the service account %s", async (_name, extra) => {
    const fake = google();
    const limiter = [];
    const DEVICE_LIMIT = { limit: async (key) => (limiter.push(key), { success: true }) };
    const response = await handle(post(fcmBody()), fcmEnv({ DEVICE_LIMIT, ...extra }), deps(fake));
    expect(response.status).toBe(503);
    expect(await response.json()).toEqual({ status: "provider-not-configured", provider: "fcm" });
    expect(fake.sends).toEqual([]);
    if (_name !== "with a key that cannot sign") expect(fake.grants).toEqual([]);
    expect(limiter).toEqual(_name === "with a key that cannot sign" ? [{ key: sha(`fcm:${FCM_DEVICE}`) }] : []);
  });

  it("keeps serving APNs with no FCM key, and FCM with no APNs key", async () => {
    const fake = google();
    expect((await handle(post(body()), env(), deps(apns()))).status).toBe(200);
    expect((await handle(post(fcmBody()), fcmEnv({ APNS_KEY_P8: undefined }), deps(fake))).status).toBe(200);
  });

  it.each([
    ["an environment", fcmBody({ environment: "production" })],
    ["an APNs token", fcmBody({ token: DEVICE })],
    ["a token with a slash", fcmBody({ token: `${FCM_DEVICE}/x` })],
    ["a token too long", fcmBody({ token: "a".repeat(1025) })],
    ["free text", fcmBody({ alert: "Deploy prod?" })],
    ["another provider", fcmBody({ provider: "unifiedpush" })],
    ["a topic", fcmBody({ topic: "com.example.other" })],
    ["a count that is not the badge", fcmBody({ badge: 3 })],
    ["text as the hint", fcmBody({ hint: "Deploy prod to every host" })],
    ["an expired alert", fcmBody({ expiresAt: new Date(T0 - 1).toISOString() })],
    ["an FCM token on the APNs path", body({ token: FCM_DEVICE })],
  ])("refuses an FCM request with %s", async (_name, payload) => {
    const fake = google();
    const response = await handle(post(payload), fcmEnv(), deps(fake));
    expect(response.status).toBe(400);
    expect(fake.sends).toEqual([]);
    expect(fake.grants).toEqual([]);
  });

  it("limits sends per FCM token per minute, keyed apart from APNs", async () => {
    const fake = google();
    const d = deps(fake);
    for (let i = 0; i < RATE_LIMIT; i++) expect((await handle(post(fcmBody()), fcmEnv(), d)).status).toBe(200);
    expect((await handle(post(fcmBody()), fcmEnv(), d)).status).toBe(429);
    expect(fake.sends).toHaveLength(RATE_LIMIT);
  });

  it("fits the longest token the protocol takes within the body limit", async () => {
    const fake = google();
    const token = "A".repeat(1024);
    const text = JSON.stringify(fcmBody({ token }));
    expect(new TextEncoder().encode(text).byteLength).toBeLessThan(MAX_BODY_BYTES);
    expect((await handle(post(text), fcmEnv(), deps(fake))).status).toBe(200);
  });

  it("is what the daemon's relay provider expects, end to end, with no secret on the wire", async () => {
    const fake = google(
      { status: 200 },
      fcmError(404, "NOT_FOUND", { errorCode: "UNREGISTERED" }),
      fcmError(429, "RESOURCE_EXHAUSTED"),
    );
    const d = deps(fake);
    const relayBodies = [];
    const make = (relayEnv) =>
      new RelayPushProvider({
        url: "https://relay.example.test",
        credential: DAEMON,
        fetch: async (url, init) => {
          relayBodies.push(init.body);
          return handle(new Request(url, init), relayEnv, d);
        },
      });
    const relay = make(fcmEnv());
    const send = {
      address: { provider: "fcm", token: FCM_DEVICE, topic: "com.example.CANARY_TOPIC_app" },
      template: { kind: "attention-waiting", waiting: 4, hint: HINT },
      badge: 4,
      collapseKey: MOBILE_PUSH_COLLAPSE_KEY,
      expiresAt: new Date(T0 + 3_600_000).toISOString(),
    };
    expect(await relay.send(send)).toEqual({ outcome: "accepted" });
    expect(fake.sends[0].message.message.data).toEqual(mobilePushFcmData(mobilePushPayload(send.template)));
    expect(await relay.send(send)).toEqual({ outcome: "unregistered" });
    expect(await relay.send(send)).toMatchObject({ outcome: "retry", errorClass: "rate-limited" });
    // No FCM key on the relay: the daemon hears it, typed, and retries on its backoff.
    expect(await make(env()).send(send)).toEqual({
      outcome: "retry",
      errorClass: "server",
      reason: "provider-not-configured",
      retryAfterMs: undefined,
    });
    // The daemon's request names the service and the numbers; never the topic or anything else.
    for (const sent of relayBodies) {
      expect(Object.keys(JSON.parse(sent)).sort()).toEqual([
        "badge",
        "collapseKey",
        "count",
        "expiresAt",
        "hint",
        "provider",
        "template",
        "token",
      ]);
      expect(sent).not.toContain("CANARY");
    }
    for (const s of fake.sends) {
      expect(s.init.body).not.toContain("CANARY");
      expect(s.init.body).not.toContain(SERVICE_ACCOUNT.private_key_id);
      expect(s.init.body).not.toContain("PRIVATE KEY");
    }
  });
});

describe("push relay Worker, the clock read again before the provider call", () => {
  /** A token endpoint answer that takes `ms` on the fake clock, as a cold exchange may. */
  const slowGrant = (clock, ms) => () => {
    clock.now += ms;
    return new Response(JSON.stringify({ access_token: "ya29.slow", expires_in: 3599, token_type: "Bearer" }), {
      status: 200,
      headers: { "content-type": "application/json" },
    });
  };

  it("sends nothing to FCM when the alert expires during the token exchange", async () => {
    const clock = { now: T0 };
    const fake = google();
    fake.tokenAnswers.push(slowGrant(clock, 61_000));
    const response = await handle(
      post(fcmBody({ expiresAt: new Date(T0 + 60_000).toISOString() })),
      fcmEnv(),
      deps(fake, clock),
    );
    expect(response.status).toBe(422);
    expect(await response.json()).toEqual({ status: "expired" });
    expect(fake.grants).toHaveLength(1);
    expect(fake.sends).toEqual([]);
  });

  it("sends nothing when under a second is left, and otherwise a TTL from the time of the send", async () => {
    const clock = { now: T0 };
    const fake = google();
    fake.tokenAnswers.push(slowGrant(clock, 59_500));
    const at = () => post(fcmBody({ expiresAt: new Date(T0 + 60_000).toISOString() }));
    const d = deps(fake, clock);
    expect((await handle(at(), fcmEnv(), d)).status).toBe(422);
    expect(fake.sends).toEqual([]);

    // A cold exchange that takes ten minutes of an hour: the TTL is the fifty left, not the hour.
    const later = { now: T0 };
    const slow = google();
    slow.tokenAnswers.push(slowGrant(later, 600_000));
    const response = await handle(post(fcmBody()), fcmEnv(), deps(slow, later));
    expect(response.status).toBe(200);
    expect(slow.sends[0].message.message.android.ttl).toBe("3000s");
  });

  it("sends nothing to APNs when the alert expires while the rate limiter answers", async () => {
    const clock = { now: T0 };
    const DEVICE_LIMIT = { limit: async () => ((clock.now += 61_000), { success: true }) };
    const fake = apns();
    const response = await handle(
      post(body({ expiresAt: new Date(T0 + 60_000).toISOString() })),
      env({ DEVICE_LIMIT }),
      deps(fake, clock),
    );
    expect(response.status).toBe(422);
    expect(await response.json()).toEqual({ status: "expired" });
    expect(fake.calls).toEqual([]);
  });

  it("is `expired` to the daemon's relay provider: nothing deleted, nothing retried", async () => {
    const clock = { now: T0 };
    const fake = google();
    fake.tokenAnswers.push(slowGrant(clock, 61_000));
    const d = deps(fake, clock);
    const relay = new RelayPushProvider({
      url: "https://relay.example.test",
      credential: DAEMON,
      fetch: async (url, init) => handle(new Request(url, init), fcmEnv(), d),
    });
    const result = await relay.send({
      address: { provider: "fcm", token: FCM_DEVICE, topic: "com.example.orrery" },
      template: { kind: "attention-waiting", waiting: 1, hint: HINT },
      badge: 1,
      collapseKey: MOBILE_PUSH_COLLAPSE_KEY,
      expiresAt: new Date(T0 + 60_000).toISOString(),
    });
    expect(result).toEqual({ outcome: "expired" });
    expect(fake.sends).toEqual([]);
  });
});
