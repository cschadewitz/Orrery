/**
 * Cloudflare Worker: the push-only relay for Orrery's mobile companion alerts (#475).
 *
 * A daemon cannot hold the APNs key everywhere it runs, so the key lives here, as Worker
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
 * BadDeviceToken / DeviceTokenNotForTopic); 429 rate limited (APNs', or this relay's); 502
 * anything else from APNs; 503 the relay is not set up. The daemon reads only the status.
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

const ORIGINS = { production: "https://api.push.apple.com", sandbox: "https://api.sandbox.push.apple.com" };
const BEARER = /^Bearer ([A-Za-z0-9_-]{32,256})$/;
const DEVICE_TOKEN = /^[0-9a-fA-F]{64,200}$/;
const HINT = /^[A-Za-z0-9_-]{22}$/;
const COUNT = (n) => Number.isInteger(n) && n >= 1 && n <= 999_999;
const KEYS = ["badge", "collapseKey", "count", "environment", "expiresAt", "hint", "template", "token"];
const DEAD_TOKEN = new Set(["BadDeviceToken", "DeviceTokenNotForTopic", "Unregistered"]);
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
  const keys = Object.keys(value).sort();
  if (keys.length !== KEYS.length || keys.some((key, i) => key !== KEYS[i])) return undefined;
  const { token, environment, template, count, badge, collapseKey, expiresAt, hint } = value;
  if (typeof token !== "string" || !DEVICE_TOKEN.test(token)) return undefined;
  if (environment !== "sandbox" && environment !== "production") return undefined;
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
  return { token, environment, template, count, badge, hint, expires };
}

/** The payload: the same as `mobilePushPayload` renders for the template. */
export function renderPayload({ template, count, badge, hint }) {
  const alert =
    template === TEMPLATE_FAILED ? { "loc-key": LOC_KEY_FAILED } : { "loc-key": LOC_KEY, "loc-args": [String(count)] };
  return { aps: { alert, badge, "thread-id": THREAD_ID, category: CATEGORY }, h: hint };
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

/** Per-isolate state: the cached provider token and the fallback rate counts. */
export function createRelayState() {
  return { jwt: undefined, counts: new Map() };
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
 * Handle one request. `deps` is a test seam: `fetch` for APNs, `now` for the clock, `state` for
 * the per-isolate cache.
 */
export async function handle(request, env, deps = {}) {
  const now = deps.now ? deps.now() : Date.now();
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

  if (!env.APNS_KEY_ID || !env.APNS_TEAM_ID || !env.APNS_KEY_P8) return respond(503);
  const tokenHash = await sha256Hex(push.token.toLowerCase());
  if (!(await allowed(env, state, tokenHash, now))) return respond(429, { "Retry-After": "60" });

  let jwt;
  try {
    jwt = await providerToken(env, state, now);
  } catch {
    return respond(503);
  }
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
  if (answer.status === 429) return respond(429, { "Retry-After": retryAfter(answer) });
  return respond(502, answer.status >= 500 ? { "Retry-After": retryAfter(answer) } : {}, {
    status: "upstream",
    ...(reason ? { reason } : {}),
  });
}

export default { fetch: (request, env) => handle(request, env) };
