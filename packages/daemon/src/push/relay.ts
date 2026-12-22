/**
 * The `relay` push provider (#475): HTTPS to the push-only relay Worker
 * (`tools/deploy/push-relay`), which holds the APNs key and signs for the daemon. The daemon
 * holds only its relay credential, a bearer token the operator puts in a file.
 *
 * The request names a fixed template by id (`attention-waiting` or `attention-failed`) and carries
 * its numbers, never text: `{ token, environment, template, count, badge, collapseKey, expiresAt,
 * hint }`. The Worker
 * renders the same fixed payload the daemon would and refuses anything else. Its answer is an
 * HTTP status the provider maps as `pushResultForStatus` does: 2xx accepted, 410 unregistered,
 * 429 rate limited, anything else a server error to retry. A 503 whose body says
 * `provider-not-configured` (no key for that service) or `provider-rejected` (the service refused
 * the relay's own project or credentials, never the token) is that retry with the reason, for
 * health: the address is kept either way. A 422 whose body says `expired` (the alert expired
 * while the relay was rate limiting or minting its provider token, and was not sent) is
 * `expired`. The answer's body is read as a stream of at most
 * 1 KiB; a longer one is cancelled unread and retried as a server error, whatever its status.
 *
 * An FCM address (#1848) goes to the same relay, the same path and the same credential, with
 * `provider: "fcm"` and no `environment`; the Worker sends it to Firebase Cloud Messaging with
 * its own service account. An APNs request carries no `provider`, exactly as before, so a relay
 * that predates FCM serves an iPhone unchanged and refuses an FCM request with 400.
 */
import {
  PUSH_PROVIDER_NOT_CONFIGURED,
  PUSH_PROVIDER_REJECTED_CONFIG,
  renderPushPayload,
  pushResultForStatus,
  type PushProvider,
  type PushSend,
  type PushSendResult,
} from "./provider.js";

/** The relay's one path. */
export const RELAY_PUSH_PATH = "/v1/push";
/** The template id the relay renders as `ATTENTION_WAITING` with the count. */
export const RELAY_TEMPLATE_ATTENTION = "attention-waiting";
/** The template id the relay renders as `ATTENTION_FAILED`, with no count and a badge of 0. */
export const RELAY_TEMPLATE_FAILED = "attention-failed";
/** A relay credential: what the Worker's token index accepts. */
export const RELAY_CREDENTIAL = /^[A-Za-z0-9_-]{32,256}$/;
const REQUEST_TIMEOUT_MS = 15_000;

/** The relay's typed answer, with 503, when it has no key for the request's push service. */
export const RELAY_PROVIDER_NOT_CONFIGURED = "provider-not-configured";
/** The relay's typed answer, with 503, when the push service refused the relay's own setup. */
export const RELAY_PROVIDER_REJECTED = "provider-rejected";
/** The relay's typed answer, with 422, when the alert expired before the provider call. */
export const RELAY_EXPIRED = "expired";
/** The most of a relay answer's body that is read; a longer one is cancelled. */
export const RELAY_MAX_ANSWER_BYTES = 1024;

interface RelayTemplateFields {
  template: typeof RELAY_TEMPLATE_ATTENTION | typeof RELAY_TEMPLATE_FAILED;
  /** The waiting count; 0 for `attention-failed`. */
  count: number;
  badge: number;
  collapseKey: string;
  expiresAt: string;
  hint: string;
}

/** What the daemon sends the relay for one alert. Exactly these members. */
export type RelayPushRequest =
  | ({ token: string; environment: "sandbox" | "production" } & RelayTemplateFields)
  | ({ provider: "fcm"; token: string } & RelayTemplateFields);

export interface RelayPushOptions {
  /** The relay's base URL; `https:` (plain `http:` only to a loopback address, for tests). */
  url: string;
  /** This daemon's relay credential. */
  credential: string;
  /** Test seam. Default the global `fetch`. */
  fetch?: typeof fetch | undefined;
  timeoutMs?: number | undefined;
}

function loopback(host: string): boolean {
  return host === "localhost" || host === "[::1]" || /^127\.\d+\.\d+\.\d+$/.test(host);
}

/** The body for `request`, from the payload the daemon has already checked. */
export function relayPushRequest(request: PushSend): RelayPushRequest {
  const payload = renderPushPayload(request);
  const fields: RelayTemplateFields = {
    template: "loc-args" in payload.aps.alert ? RELAY_TEMPLATE_ATTENTION : RELAY_TEMPLATE_FAILED,
    count: "loc-args" in payload.aps.alert ? Number(payload.aps.alert["loc-args"][0]) : 0,
    badge: payload.aps.badge,
    collapseKey: request.collapseKey,
    expiresAt: request.expiresAt,
    hint: payload.h,
  };
  const address = request.address;
  // The topic is never sent: the relay uses its own, so a daemon cannot aim at another app.
  return address.provider === "fcm"
    ? { provider: "fcm", token: address.token, ...fields }
    : { token: address.token, environment: address.environment, ...fields };
}

/**
 * A relay answer's body, read as a stream and never past `limit` bytes: `tooLarge` once a declared
 * length or the bytes read pass it, and the stream is cancelled there. `bytes` is undefined when
 * the body could not be read.
 */
async function readBoundedBody(
  response: Response,
  limit: number,
): Promise<{ tooLarge: true } | { tooLarge: false; bytes: Uint8Array | undefined }> {
  const body = response.body;
  if (!body) return { tooLarge: false, bytes: new Uint8Array(0) };
  const declared = Number(response.headers.get("content-length"));
  if (Number.isFinite(declared) && declared > limit) {
    await body.cancel().catch(() => undefined);
    return { tooLarge: true };
  }
  const reader = body.getReader();
  const chunks: Uint8Array[] = [];
  let total = 0;
  try {
    for (;;) {
      const { done, value } = await reader.read();
      if (done) break;
      total += value.byteLength;
      if (total > limit) {
        await reader.cancel().catch(() => undefined);
        return { tooLarge: true };
      }
      chunks.push(value);
    }
  } catch {
    await reader.cancel().catch(() => undefined);
    return { tooLarge: false, bytes: undefined };
  }
  const bytes = new Uint8Array(total);
  let at = 0;
  for (const chunk of chunks) {
    bytes.set(chunk, at);
    at += chunk.byteLength;
  }
  return { tooLarge: false, bytes };
}

/** The typed status in a relay answer's body, if it has one. */
function typedStatus(body: Uint8Array | undefined): string | undefined {
  if (!body || body.byteLength === 0) return undefined;
  try {
    const parsed = JSON.parse(new TextDecoder().decode(body)) as { status?: unknown };
    return typeof parsed.status === "string" ? parsed.status : undefined;
  } catch {
    return undefined;
  }
}

export class RelayPushProvider implements PushProvider {
  readonly name = "relay";
  private readonly endpoint: URL;

  constructor(private readonly opts: RelayPushOptions) {
    const base = new URL(opts.url);
    if (base.protocol !== "https:" && !(base.protocol === "http:" && loopback(base.hostname)))
      throw new Error("the push relay URL must be https");
    if (base.username || base.password) throw new Error("the push relay URL must not hold a user or password");
    if (!RELAY_CREDENTIAL.test(opts.credential)) throw new Error("the push relay credential is not a relay token");
    this.endpoint = new URL(RELAY_PUSH_PATH, base);
  }

  async send(request: PushSend): Promise<PushSendResult> {
    const body = JSON.stringify(relayPushRequest(request));
    let response: Response;
    let answer: Awaited<ReturnType<typeof readBoundedBody>>;
    try {
      response = await (this.opts.fetch ?? fetch)(this.endpoint, {
        method: "POST",
        headers: { authorization: `Bearer ${this.opts.credential}`, "content-type": "application/json" },
        body,
        redirect: "error",
        signal: AbortSignal.timeout(this.opts.timeoutMs ?? REQUEST_TIMEOUT_MS),
      });
      // Drained so the connection is reused, but never past the cap; read for meaning only on a
      // 503, and only for the relay's typed answers. Nothing in it is logged or kept.
      answer = await readBoundedBody(response, RELAY_MAX_ANSWER_BYTES);
    } catch {
      return { outcome: "retry", errorClass: "network" };
    }
    const seconds = Number(response.headers.get("retry-after"));
    const retryAfterMs = Number.isFinite(seconds) && seconds > 0 ? Math.min(seconds, 3600) * 1000 : undefined;
    // Not the relay's answer, whatever its status: never read as one, and never as unregistered.
    if (answer.tooLarge) return { outcome: "retry", errorClass: "server", retryAfterMs };
    if (response.status === 503) {
      const status = typedStatus(answer.bytes);
      if (status === RELAY_PROVIDER_NOT_CONFIGURED) return { ...PUSH_PROVIDER_NOT_CONFIGURED, retryAfterMs };
      if (status === RELAY_PROVIDER_REJECTED) return { ...PUSH_PROVIDER_REJECTED_CONFIG, retryAfterMs };
    }
    if (response.status === 422 && typedStatus(answer.bytes) === RELAY_EXPIRED) return { outcome: "expired" };
    return pushResultForStatus(response.status, retryAfterMs);
  }
}
