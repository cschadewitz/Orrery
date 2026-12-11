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
 * 429 rate limited, anything else a server error to retry.
 */
import {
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

/** What the daemon sends the relay for one alert. Exactly these members. */
export interface RelayPushRequest {
  token: string;
  environment: PushSend["address"]["environment"];
  template: typeof RELAY_TEMPLATE_ATTENTION | typeof RELAY_TEMPLATE_FAILED;
  /** The waiting count; 0 for `attention-failed`. */
  count: number;
  badge: number;
  collapseKey: string;
  expiresAt: string;
  hint: string;
}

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
  return {
    token: request.address.token,
    environment: request.address.environment,
    template: "loc-args" in payload.aps.alert ? RELAY_TEMPLATE_ATTENTION : RELAY_TEMPLATE_FAILED,
    count: "loc-args" in payload.aps.alert ? Number(payload.aps.alert["loc-args"][0]) : 0,
    badge: payload.aps.badge,
    collapseKey: request.collapseKey,
    expiresAt: request.expiresAt,
    hint: payload.h,
  };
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
    try {
      response = await (this.opts.fetch ?? fetch)(this.endpoint, {
        method: "POST",
        headers: { authorization: `Bearer ${this.opts.credential}`, "content-type": "application/json" },
        body,
        redirect: "error",
        signal: AbortSignal.timeout(this.opts.timeoutMs ?? REQUEST_TIMEOUT_MS),
      });
      // The body is not read for meaning; drain it so the connection is reused.
      await response.arrayBuffer().catch(() => undefined);
    } catch {
      return { outcome: "retry", errorClass: "network" };
    }
    const seconds = Number(response.headers.get("retry-after"));
    const retryAfterMs = Number.isFinite(seconds) && seconds > 0 ? Math.min(seconds, 3600) * 1000 : undefined;
    return pushResultForStatus(response.status, retryAfterMs);
  }
}
