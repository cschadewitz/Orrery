/**
 * Cloudflare Worker: the push-only relay for Orrery's mobile companion alerts (#475), to APNs for
 * an iPhone and, from #1848, to Firebase Cloud Messaging for an Android phone.
 *
 * A daemon cannot hold the provider keys everywhere it runs, so the keys live here, as Worker
 * secrets, and a daemon holds only a relay credential. The relay accepts one request,
 * `POST /v1/push`, naming a fixed template by id and its numbers:
 *
 *   { token, environment, template, count, badge, collapseKey, expiresAt, hint }
 *
 * where `template` is `attention-waiting` (count and badge equal, one or more) or
 * `attention-failed` (count and badge both 0), and renders the payload the daemon would
 * (MobilePushPayloadSchema in packages/protocol/src/mobile-push.ts). Any other member, template,
 * collapse key or shape is refused with 400, so no text a daemon or anyone holding its credential
 * chooses can reach a phone through here.
 *
 * The body is read as a byte-bounded stream: a declared Content-Length over MAX_BODY_BYTES, or a
 * stream that grows past it with no Content-Length at all, is cancelled and answered 413 before
 * anything is parsed and before the rate limiter, the provider token or APNs is touched.
 *
 * Every request needs `Authorization: Bearer <token>`. The `RELAY_TOKENS` secret maps each
 * daemon token's SHA-256 (hex) to an entry, `{"<sha256>": {"name": "home-server"}}`; plain
 * tokens are never stored. Each device token may be sent at most RATE_LIMIT times per minute,
 * through the `DEVICE_LIMIT` rate limiting binding when it is bound (keyed by the device token's
 * hash) and by a per-isolate count otherwise.
 *
 * APNs: the provider token is ES256, signed with WebCrypto from `APNS_KEY_P8` (PKCS#8 PEM) with
 * `APNS_KEY_ID` and `APNS_TEAM_ID`, and reused for fifty minutes. The topic is `APNS_TOPIC`. The
 * answer maps to the relay's status: 200 accepted; 410 the device token is dead (APNs 410, or 400
 * BadDeviceToken / Unregistered); 429 rate limited (APNs', or this relay's); 503
 * `provider-rejected` for 400 DeviceTokenNotForTopic, which is as likely a wrong `APNS_TOPIC` as a
 * dead token and so never deletes anything; 502 anything else from APNs; 503 the relay is not set
 * up. The daemon reads the status, and a 503's typed body.
 *
 * FCM (#1848): a request with `provider: "fcm"` (and no `environment`) goes to Firebase Cloud
 * Messaging HTTP v1, `POST https://fcm.googleapis.com/v1/projects/{project}/messages:send`, as a
 * data-only message (no `notification` block) with `android.priority` HIGH, a TTL that ends when
 * the alert expires, the shared collapse key, and the same fixed fields as the APNs payload,
 * flattened to strings (`mobilePushFcmData` in mobile-push.ts). The bearer is an OAuth2 access
 * token minted from the `FCM_SERVICE_ACCOUNT_JSON` secret: an RS256 JWT signed with WebCrypto,
 * exchanged at Google's token endpoint, and cached until shortly before it expires. The project
 * is `FCM_PROJECT_ID`, or the service account's own `project_id`. `FCM_PACKAGE_NAME`, when set,
 * becomes `restricted_package_name`, so the message reaches only that app. FCM answers map like
 * APNs'. 200 accepted. 410, and so the daemon deletes the address, only when FCM positively names
 * this token as gone: a 404 whose `google.firebase.fcm.v1.FcmError` detail is `UNREGISTERED`, or a
 * 400 `INVALID_ARGUMENT` whose `google.rpc.BadRequest` field violation is `message.token`. 503
 * `provider-rejected` when FCM refused this relay's own setup, which an operator can fix and which
 * says nothing about the token: a 401 or 403 (`SENDER_ID_MISMATCH`, `THIRD_PARTY_AUTH_ERROR`,
 * `PERMISSION_DENIED`; also drops the cached access token) or any other 404 (an unknown project,
 * an untyped answer). 429 for 429; 502 for anything else.
 *
 * The clock is read once more right before the provider call, after the rate limiter and the
 * provider token (an FCM OAuth exchange may take seconds): an alert that has expired by then is
 * never sent, and is answered 422 `{"status":"expired"}`, which the daemon reads as expired (no
 * address is deleted, nothing is retried for it). FCM's TTL is the whole seconds left from that
 * read; none left is expired too.
 *
 * A service whose secrets are not set (APNs or FCM) is answered 503 with the typed body
 * `{"status":"provider-not-configured","provider":"apns"|"fcm"}`, before the rate limiter or any
 * upstream is touched, so a relay with only one key serves that platform and the daemon reports
 * the other in its delivery health. A service that refused the relay's setup is answered 503
 * `{"status":"provider-rejected","provider":"apns"|"fcm","reason"?}`: the daemon keeps the
 * address, retries on its backoff and reports `provider-rejected-config` in its health.
 *
 * Nothing is logged: keep Workers observability off.
 */

export const PUSH_PATH = "/v1/push";
export const TEMPLATE_ATTENTION = "attention-waiting";
export const TEMPLATE_FAILED = "attention-failed";
// The fixed templates, as packages/protocol/src/mobile-push.ts defines them.
export const LOC_KEY = "ATTENTION_WAITING";
export const LOC_KEY_FAILED = "ATTENTION_FAILED";
export const CATEGORY = "ORRERY_ATTENTION";
export const THREAD_ID = "attention";
export const COLLAPSE_KEY = "orrery-attention";
export const DEFAULT_TOPIC = "com.schadewitz.orrery.companion";
/** Sends per device token per minute. */
export const RATE_LIMIT = 20;
export const RATE_PERIOD_MS = 60_000;
/** A provider token is reused this long, inside APNs' one hour. */
export const JWT_TTL_MS = 50 * 60_000;
/** The most body bytes read. A request with more is cancelled and refused with 413. */
export const MAX_BODY_BYTES = 2048;
/** An alert may not ask to live longer than this. */
const MAX_EXPIRY_MS = 24 * 60 * 60_000;

/** FCM: the OAuth2 scope, Google's token endpoint, and the HTTP v1 origin. */
export const FCM_SCOPE = "https://www.googleapis.com/auth/firebase.messaging";
export const OAUTH_TOKEN_URL = "https://oauth2.googleapis.com/token";
export const FCM_ORIGIN = "https://fcm.googleapis.com";
/** An access token is used until this long before Google says it expires. */
export const ACCESS_TOKEN_MARGIN_MS = 5 * 60_000;
/** The lifetime asked for in the JWT grant: Google's most, one hour. */
const GRANT_LIFETIME_S = 3600;
/** How long an upstream call (token endpoint or FCM) may take. */
export const UPSTREAM_TIMEOUT_MS = 10_000;
export const PROVIDER_NOT_CONFIGURED = "provider-not-configured";
/** The typed 503 status when a push service refused this relay's own setup, not the token. */
export const PROVIDER_REJECTED = "provider-rejected";
/** The typed 422 status for an alert that expired before it could be handed to the provider. */
export const EXPIRED = "expired";

const ORIGINS = { production: "https://api.push.apple.com", sandbox: "https://api.sandbox.push.apple.com" };
const BEARER = /^Bearer ([A-Za-z0-9_-]{32,256})$/;
const DEVICE_TOKEN = /^[0-9a-fA-F]{64,200}$/;
const HINT = /^[A-Za-z0-9_-]{22}$/;
const COUNT = (n) => Number.isInteger(n) && n >= 1 && n <= 999_999;
const KEYS = ["badge", "collapseKey", "count", "environment", "expiresAt", "hint", "template", "token"];
/** An FCM request: `provider` in place of `environment`. */
const FCM_KEYS = ["badge", "collapseKey", "count", "expiresAt", "hint", "provider", "template", "token"];
/** An FCM registration token, as packages/protocol/src/mobile-push.ts takes it. */
const FCM_TOKEN = /^[A-Za-z0-9_:-]{100,1024}$/;
/** A Google Cloud project id. */
const PROJECT_ID = /^[a-z][a-z0-9-]{4,28}[a-z0-9]$/;
/** An Android application id. */
const PACKAGE_NAME = /^[A-Za-z][A-Za-z0-9_]*(\.[A-Za-z][A-Za-z0-9_]*)+$/;
const DEAD_TOKEN = new Set(["BadDeviceToken", "Unregistered"]);
const STALE_JWT = new Set(["ExpiredProviderToken", "InvalidProviderToken"]);

function respond(status, extra = {}, body = null) {
  return new Response(body === null ? null : JSON.stringify(body), {
    status,
    headers: {
      "Cache-Control": "no-store",
      ...(body === null ? {} : { "Content-Type": "application/json" }),
      ...extra,
    },
  });
}

async function sha256Hex(text) {
  const digest = new Uint8Array(await crypto.subtle.digest("SHA-256", new TextEncoder().encode(text)));
  return Array.from(digest, (b) => b.toString(16).padStart(2, "0")).join("");
}

/** The caller's entry in the token index, or undefined for anything short of a known token. */
export async function authenticate(request, tokens) {
  const match = BEARER.exec(request.headers.get("Authorization") ?? "");
  if (!match) return undefined;
  const hash = await sha256Hex(match[1]);
  const entry = Object.hasOwn(tokens, hash) ? tokens[hash] : undefined;
  if (!entry || typeof entry !== "object" || Array.isArray(entry)) return undefined;
  return { hash };
}

/**
 * The request, if it is exactly a fixed-template request; otherwise undefined. `now` bounds
 * `expiresAt`: not past, and at most a day ahead.
 */
export function parsePushRequest(value, now) {
  if (!value || typeof value !== "object" || Array.isArray(value)) return undefined;
  // No `provider` is APNs, as every request before FCM was; `"fcm"` is FCM; nothing else.
  const provider = Object.hasOwn(value, "provider") ? value.provider : "apns";
  if (provider !== "apns" && provider !== "fcm") return undefined;
  const expected = provider === "fcm" ? FCM_KEYS : KEYS;
  const keys = Object.keys(value).sort();
  if (keys.length !== expected.length || keys.some((key, i) => key !== expected[i])) return undefined;
  const { token, environment, template, count, badge, collapseKey, expiresAt, hint } = value;
  if (provider === "fcm") {
    if (typeof token !== "string" || !FCM_TOKEN.test(token)) return undefined;
  } else {
    if (typeof token !== "string" || !DEVICE_TOKEN.test(token)) return undefined;
    if (environment !== "sandbox" && environment !== "production") return undefined;
  }
  if (template === TEMPLATE_ATTENTION) {
    // Something waits: a count of one or more, and the badge is that count.
    if (!COUNT(count) || badge !== count) return undefined;
  } else if (template === TEMPLATE_FAILED) {
    // Only a failure: no count is announced, and the badge is cleared.
    if (count !== 0 || badge !== 0) return undefined;
  } else return undefined;
  if (collapseKey !== COLLAPSE_KEY) return undefined;
  if (typeof hint !== "string" || !HINT.test(hint)) return undefined;
  if (typeof expiresAt !== "string") return undefined;
  const expires = Date.parse(expiresAt);
  if (!Number.isFinite(expires) || expires <= now || expires > now + MAX_EXPIRY_MS) return undefined;
  return { provider, token, environment, template, count, badge, hint, expires };
}

/** The payload: the same as `mobilePushPayload` renders for the template. */
export function renderPayload({ template, count, badge, hint }) {
  const alert =
    template === TEMPLATE_FAILED ? { "loc-key": LOC_KEY_FAILED } : { "loc-key": LOC_KEY, "loc-args": [String(count)] };
  return { aps: { alert, badge, "thread-id": THREAD_ID, category: CATEGORY }, h: hint };
}

/**
 * The FCM data for a request: the same fields as `renderPayload`, as the string map FCM data
 * messages carry (`mobilePushFcmData`). `count` only for the waiting template.
 */
export function renderFcmData({ template, count, badge, hint }) {
  const common = { badge: String(badge), threadId: THREAD_ID, category: CATEGORY, h: hint };
  return template === TEMPLATE_FAILED
    ? { locKey: LOC_KEY_FAILED, ...common }
    : { locKey: LOC_KEY, count: String(count), ...common };
}

/** The FCM HTTP v1 message for a request: data only, high priority, expiring with the alert. */
export function renderFcmMessage(push, now, packageName) {
  const ttl = Math.max(0, Math.floor((push.expires - now) / 1000));
  return {
    message: {
      token: push.token,
      data: renderFcmData(push),
      android: {
        // The canonical enum name of AndroidMessagePriority.
        priority: "HIGH",
        ttl: `${ttl}s`,
        collapse_key: COLLAPSE_KEY,
        ...(packageName ? { restricted_package_name: packageName } : {}),
      },
    },
  };
}

/**
 * The service account from `FCM_SERVICE_ACCOUNT_JSON`, or undefined when it is absent or not one:
 * `{ clientEmail, privateKey, keyId?, projectId }`. `FCM_PROJECT_ID` overrides the project.
 */
export function parseServiceAccount(text, projectOverride) {
  if (typeof text !== "string" || text.length === 0) return undefined;
  let account;
  try {
    account = JSON.parse(text);
  } catch {
    return undefined;
  }
  if (!account || typeof account !== "object" || Array.isArray(account)) return undefined;
  if (account.type !== "service_account") return undefined;
  const { client_email: clientEmail, private_key: privateKey, private_key_id: keyId, project_id: ownProject } = account;
  if (typeof clientEmail !== "string" || !/^[^\s@]{1,128}@[A-Za-z0-9.-]{1,253}$/.test(clientEmail)) return undefined;
  if (typeof privateKey !== "string" || !privateKey.includes("-----BEGIN PRIVATE KEY-----")) return undefined;
  const projectId = projectOverride || ownProject;
  if (typeof projectId !== "string" || !PROJECT_ID.test(projectId)) return undefined;
  return {
    clientEmail,
    privateKey,
    keyId: typeof keyId === "string" && /^[A-Za-z0-9]{1,128}$/.test(keyId) ? keyId : undefined,
    projectId,
  };
}

/**
 * The RS256 JWT a service account exchanges for an access token: header `{ alg, typ, kid? }`,
 * claims `{ iss, scope, aud, iat, exp }`, an RSASSA-PKCS1-v1_5 SHA-256 signature by WebCrypto.
 */
export async function signServiceAccountJwt({ privateKey, clientEmail, keyId, at }) {
  const key = await crypto.subtle.importKey(
    "pkcs8",
    pemToDer(privateKey),
    { name: "RSASSA-PKCS1-v1_5", hash: "SHA-256" },
    false,
    ["sign"],
  );
  const iat = Math.floor(at / 1000);
  const encode = (object) => base64url(new TextEncoder().encode(JSON.stringify(object)));
  const header = { alg: "RS256", typ: "JWT", ...(keyId ? { kid: keyId } : {}) };
  const claims = { iss: clientEmail, scope: FCM_SCOPE, aud: OAUTH_TOKEN_URL, iat, exp: iat + GRANT_LIFETIME_S };
  const input = `${encode(header)}.${encode(claims)}`;
  const signature = new Uint8Array(
    await crypto.subtle.sign({ name: "RSASSA-PKCS1-v1_5" }, key, new TextEncoder().encode(input)),
  );
  return `${input}.${base64url(signature)}`;
}

/**
 * The body as text, reading at most `limit` bytes. `{ tooLarge: true }` when the declared
 * Content-Length or the bytes actually streamed exceed `limit`; the stream is cancelled then, so
 * the rest is never buffered. `{ invalid: true }` for a body that is not UTF-8.
 */
export async function readBoundedText(request, limit) {
  const declared = request.headers.get("Content-Length");
  // A declared length over the limit is refused unread; any other is not trusted, only bounded.
  if (declared !== null && /^[0-9]+$/.test(declared) && Number(declared) > limit) {
    await request.body?.cancel().catch(() => undefined);
    return { tooLarge: true };
  }
  if (!request.body) return { text: "" };
  const reader = request.body.getReader();
  const chunks = [];
  let size = 0;
  for (;;) {
    const { done, value } = await reader.read();
    if (done) break;
    size += value.byteLength;
    if (size > limit) {
      await reader.cancel().catch(() => undefined);
      return { tooLarge: true };
    }
    chunks.push(value);
  }
  const bytes = new Uint8Array(size);
  let at = 0;
  for (const chunk of chunks) {
    bytes.set(chunk, at);
    at += chunk.byteLength;
  }
  try {
    return { text: new TextDecoder("utf-8", { fatal: true }).decode(bytes) };
  } catch {
    return { invalid: true };
  }
}

function pemToDer(pem) {
  const body = pem.replace(/-----(BEGIN|END) PRIVATE KEY-----/g, "").replace(/\s+/g, "");
  const raw = atob(body);
  const out = new Uint8Array(raw.length);
  for (let i = 0; i < raw.length; i++) out[i] = raw.charCodeAt(i);
  return out;
}

function base64url(bytes) {
  let text = "";
  for (const b of bytes) text += String.fromCharCode(b);
  return btoa(text).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
}

/** An ES256 provider token: header `{ alg, kid }`, claims `{ iss, iat }`, raw r||s signature. */
export async function signProviderToken({ keyP8, keyId, teamId, at }) {
  const key = await crypto.subtle.importKey("pkcs8", pemToDer(keyP8), { name: "ECDSA", namedCurve: "P-256" }, false, [
    "sign",
  ]);
  const encode = (object) => base64url(new TextEncoder().encode(JSON.stringify(object)));
  const input = `${encode({ alg: "ES256", kid: keyId })}.${encode({ iss: teamId, iat: Math.floor(at / 1000) })}`;
  const signature = new Uint8Array(
    await crypto.subtle.sign({ name: "ECDSA", hash: "SHA-256" }, key, new TextEncoder().encode(input)),
  );
  return `${input}.${base64url(signature)}`;
}

/** Per-isolate state: the cached APNs provider token, FCM access token and fallback rate counts. */
export function createRelayState() {
  return { jwt: undefined, fcm: undefined, counts: new Map() };
}
const defaultState = createRelayState();

async function providerToken(env, state, now) {
  const id = `${env.APNS_KEY_ID}:${env.APNS_TEAM_ID}`;
  if (!state.jwt || state.jwt.id !== id || now - state.jwt.at >= JWT_TTL_MS || now < state.jwt.at) {
    const value = await signProviderToken({
      keyP8: env.APNS_KEY_P8,
      keyId: env.APNS_KEY_ID,
      teamId: env.APNS_TEAM_ID,
      at: now,
    });
    state.jwt = { id, at: now, value };
  }
  return state.jwt.value;
}

/** A failure to mint an FCM access token: `configured` false when the key itself is unusable. */
class AccessTokenError extends Error {
  constructor(configured) {
    super("no FCM access token");
    this.configured = configured;
  }
}

/** A cached FCM access token, or a new one from Google's token endpoint. */
async function fcmAccessToken(account, state, now, upstream) {
  const id = `${account.clientEmail}:${account.keyId ?? ""}:${account.projectId}`;
  const cached = state.fcm;
  if (cached && cached.id === id && now >= cached.at && now < cached.until) return cached.value;
  let assertion;
  try {
    assertion = await signServiceAccountJwt({ ...account, at: now });
  } catch {
    throw new AccessTokenError(false);
  }
  let answer;
  try {
    answer = await upstream(OAUTH_TOKEN_URL, {
      method: "POST",
      headers: { "content-type": "application/x-www-form-urlencoded" },
      body: new URLSearchParams({ grant_type: "urn:ietf:params:oauth:grant-type:jwt-bearer", assertion }).toString(),
      signal: AbortSignal.timeout(UPSTREAM_TIMEOUT_MS),
    });
  } catch {
    throw new AccessTokenError(true);
  }
  let parsed;
  try {
    parsed = await answer.json();
  } catch {
    parsed = undefined;
  }
  const value = parsed?.access_token;
  const lifetime = Number(parsed?.expires_in);
  if (!answer.ok || typeof value !== "string" || !/^[\x21-\x7e]{1,4096}$/.test(value) || !(lifetime > 0))
    throw new AccessTokenError(true);
  const until = now + Math.min(lifetime, GRANT_LIFETIME_S) * 1000 - ACCESS_TOKEN_MARGIN_MS;
  state.fcm = { id, at: now, until, value };
  return value;
}

const FCM_ERROR_TYPE = "type.googleapis.com/google.firebase.fcm.v1.FcmError";
const BAD_REQUEST_TYPE = "type.googleapis.com/google.rpc.BadRequest";
const ERROR_CODE = /^[A-Z_]{1,64}$/;

/**
 * What FCM's error body says that the answer depends on: the `errorCode` of its
 * `google.firebase.fcm.v1.FcmError` detail, its status, and whether a `google.rpc.BadRequest`
 * field violation names `message.token`. A detail of any other type counts for nothing.
 */
async function readFcmError(response) {
  let error;
  try {
    ({ error } = await response.json());
  } catch {
    return {};
  }
  if (!error || typeof error !== "object") return {};
  const details = Array.isArray(error.details) ? error.details : [];
  let errorCode;
  let tokenField = false;
  for (const detail of details) {
    if (!detail || typeof detail !== "object") continue;
    if (detail["@type"] === FCM_ERROR_TYPE && typeof detail.errorCode === "string" && ERROR_CODE.test(detail.errorCode))
      errorCode = detail.errorCode;
    if (detail["@type"] === BAD_REQUEST_TYPE && Array.isArray(detail.fieldViolations))
      tokenField ||= detail.fieldViolations.some((v) => v && typeof v === "object" && v.field === "message.token");
  }
  const status = typeof error.status === "string" && ERROR_CODE.test(error.status) ? error.status : undefined;
  return { errorCode, status, tokenField };
}

/** The typed 503 for a service that refused this relay's setup: the token is kept. */
function providerRejected(provider, reason) {
  return respond(503, {}, { status: PROVIDER_REJECTED, provider, ...(reason ? { reason } : {}) });
}

/** FCM's answer, as the relay's. */
async function fcmAnswer(answer, state) {
  if (answer.status === 200) return respond(200, {}, { status: "accepted" });
  const { errorCode, status, tokenField } = await readFcmError(answer);
  const code = errorCode ?? status;
  // Only FCM positively naming this token as gone deletes it: unregistered, or refused as a token.
  if (
    (answer.status === 404 && errorCode === "UNREGISTERED") ||
    (answer.status === 400 && code === "INVALID_ARGUMENT" && tokenField)
  )
    return respond(410, {}, { status: "unregistered" });
  if (answer.status === 429) return respond(429, { "Retry-After": retryAfter(answer) });
  // FCM refused this relay's project or credentials (a sender id mismatch, an unknown project, a
  // refused access token or permission): the operator can fix that, and the token may be fine.
  if (answer.status === 401 || answer.status === 403 || answer.status === 404) {
    // The access token may be what was refused: mint a new one next time.
    if (answer.status !== 404) state.fcm = undefined;
    return providerRejected("fcm", code);
  }
  return respond(502, answer.status >= 500 ? { "Retry-After": retryAfter(answer) } : {}, {
    status: "upstream",
    ...(code ? { reason: code } : {}),
  });
}

/** The typed answer for an alert that expired before the provider call: nothing was sent. */
function expired() {
  return respond(422, {}, { status: EXPIRED });
}

/**
 * The clock read right before the provider call, or undefined when `push` has expired by then:
 * the rate limiter and the provider token are awaited before it, and may have taken long.
 */
function sendTime(push, clock) {
  const at = clock();
  return push.expires > at ? at : undefined;
}

/** The typed answer for a service whose secrets are not set. */
function notConfigured(provider) {
  return respond(503, {}, { status: PROVIDER_NOT_CONFIGURED, provider });
}

/** Send one parsed FCM request. */
async function sendFcm(push, env, state, clock, upstream) {
  const now = clock();
  const account = parseServiceAccount(env.FCM_SERVICE_ACCOUNT_JSON, env.FCM_PROJECT_ID);
  if (!account) return notConfigured("fcm");
  const packageName =
    typeof env.FCM_PACKAGE_NAME === "string" && PACKAGE_NAME.test(env.FCM_PACKAGE_NAME)
      ? env.FCM_PACKAGE_NAME
      : undefined;
  if (env.FCM_PACKAGE_NAME && !packageName) return notConfigured("fcm");
  // FCM tokens are case-sensitive; the prefix keeps them apart from any APNs token's count.
  const tokenHash = await sha256Hex(`fcm:${push.token}`);
  if (!(await allowed(env, state, tokenHash, now))) return respond(429, { "Retry-After": "60" });

  let bearer;
  try {
    bearer = await fcmAccessToken(account, state, now, upstream);
  } catch (error) {
    if (error instanceof AccessTokenError && !error.configured) return notConfigured("fcm");
    return respond(502, { "Retry-After": "30" });
  }
  // The clock again, after the rate limiter and the token exchange: never send an expired alert,
  // and the TTL is what is left now, not what was left when the request arrived.
  const sendAt = sendTime(push, clock);
  if (sendAt === undefined) return expired();
  const message = renderFcmMessage(push, sendAt, packageName);
  if (message.message.android.ttl === "0s") return expired();
  let answer;
  try {
    answer = await upstream(`${FCM_ORIGIN}/v1/projects/${account.projectId}/messages:send`, {
      method: "POST",
      headers: { authorization: `Bearer ${bearer}`, "content-type": "application/json" },
      body: JSON.stringify(message),
      signal: AbortSignal.timeout(UPSTREAM_TIMEOUT_MS),
    });
  } catch {
    return respond(502, { "Retry-After": "30" });
  }
  return fcmAnswer(answer, state);
}

/** Whether this device token may be sent to now. */
async function allowed(env, state, tokenHash, now) {
  if (env.DEVICE_LIMIT && typeof env.DEVICE_LIMIT.limit === "function") {
    const { success } = await env.DEVICE_LIMIT.limit({ key: tokenHash });
    return success;
  }
  const window = Math.floor(now / RATE_PERIOD_MS);
  if (state.counts.size > 10_000) state.counts.clear();
  const seen = state.counts.get(tokenHash);
  const count = seen && seen.window === window ? seen.count + 1 : 1;
  state.counts.set(tokenHash, { window, count });
  return count <= RATE_LIMIT;
}

function retryAfter(response) {
  const seconds = Number(response.headers.get("retry-after"));
  return Number.isFinite(seconds) && seconds > 0 ? String(Math.min(Math.trunc(seconds), 3600)) : "60";
}

async function readReason(response) {
  try {
    const { reason } = await response.json();
    return typeof reason === "string" && /^[A-Za-z]{1,64}$/.test(reason) ? reason : undefined;
  } catch {
    return undefined;
  }
}

/**
 * Handle one request. `deps` is a test seam: `fetch` for APNs, `now` for the clock (read again
 * before each provider call), `state` for the per-isolate cache.
 */
export async function handle(request, env, deps = {}) {
  const clock = deps.now ?? Date.now;
  const now = clock();
  const state = deps.state ?? defaultState;
  const upstream = deps.fetch ?? fetch;

  let tokens;
  try {
    tokens = JSON.parse(env.RELAY_TOKENS ?? "{}");
  } catch {
    return respond(503);
  }
  if (!tokens || typeof tokens !== "object" || Array.isArray(tokens)) return respond(503);
  const caller = await authenticate(request, tokens);
  if (!caller) return respond(401, { "WWW-Authenticate": 'Bearer realm="orrery-push-relay"' });

  if (new URL(request.url).pathname !== PUSH_PATH) return respond(404);
  if (request.method !== "POST") return respond(405, { Allow: "POST" });
  if (!(request.headers.get("Content-Type") ?? "").toLowerCase().startsWith("application/json")) return respond(415);
  const read = await readBoundedText(request, MAX_BODY_BYTES);
  if (read.tooLarge) return respond(413);
  if (read.invalid) return respond(400, {}, { error: "not-a-template" });
  let body;
  try {
    body = JSON.parse(read.text);
  } catch {
    return respond(400, {}, { error: "not-a-template" });
  }
  const push = parsePushRequest(body, now);
  if (!push) return respond(400, {}, { error: "not-a-template" });

  if (push.provider === "fcm") return sendFcm(push, env, state, clock, upstream);

  if (!env.APNS_KEY_ID || !env.APNS_TEAM_ID || !env.APNS_KEY_P8) return notConfigured("apns");
  const tokenHash = await sha256Hex(push.token.toLowerCase());
  if (!(await allowed(env, state, tokenHash, now))) return respond(429, { "Retry-After": "60" });

  let jwt;
  try {
    jwt = await providerToken(env, state, now);
  } catch {
    // The key is there but cannot sign: as good as none.
    return notConfigured("apns");
  }
  // The clock again, after the rate limiter and the signing: an expired alert is never sent.
  if (sendTime(push, clock) === undefined) return expired();
  let answer;
  try {
    answer = await upstream(`${ORIGINS[push.environment]}/3/device/${push.token}`, {
      method: "POST",
      headers: {
        authorization: `bearer ${jwt}`,
        "apns-topic": env.APNS_TOPIC || DEFAULT_TOPIC,
        "apns-push-type": "alert",
        "apns-priority": "10",
        "apns-expiration": String(Math.floor(push.expires / 1000)),
        "apns-collapse-id": COLLAPSE_KEY,
        "content-type": "application/json",
      },
      body: JSON.stringify(renderPayload(push)),
    });
  } catch {
    return respond(502, { "Retry-After": "30" });
  }
  if (answer.status === 200) return respond(200, {}, { status: "accepted" });
  const reason = await readReason(answer);
  if (reason && STALE_JWT.has(reason)) state.jwt = undefined;
  if (answer.status === 410 || (answer.status === 400 && reason && DEAD_TOKEN.has(reason)))
    return respond(410, {}, { status: "unregistered" });
  // Not for this topic: as likely a wrong APNS_TOPIC here as a stale token, so nothing is deleted.
  if (answer.status === 400 && reason === "DeviceTokenNotForTopic") return providerRejected("apns", reason);
  if (answer.status === 429) return respond(429, { "Retry-After": retryAfter(answer) });
  return respond(502, answer.status >= 500 ? { "Retry-After": retryAfter(answer) } : {}, {
    status: "upstream",
    ...(reason ? { reason } : {}),
  });
}

export default { fetch: (request, env) => handle(request, env) };
