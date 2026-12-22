/**
 * The `apns-direct` push provider (#475): the daemon signs its own provider token and calls
 * APNs over HTTP/2, for a host that holds its own APNs key. Node built-ins only (`node:http2`,
 * `node:crypto`). The relay adapter (push/relay.ts) is the default path; this one keeps the
 * key on the daemon's host instead of in the relay Worker. It sends to APNs only: an FCM address
 * (#1848) is answered `provider-not-configured`, since FCM goes through the relay.
 *
 * What goes on the wire is the one fixed payload from `renderPushPayload`. The provider token is
 * an ES256 JWT (`kid` the key id, `iss` the team id, `iat` now), reused for fifty minutes:
 * Apple refuses one older than an hour and throttles one refreshed more often than every twenty.
 */
import { createPrivateKey, sign, type KeyObject } from "node:crypto";
import { connect, constants, type ClientHttp2Session, type SecureClientSessionOptions } from "node:http2";
import type { MobilePushEnvironment } from "@orrery/protocol";
import {
  PUSH_PROVIDER_NOT_CONFIGURED,
  PUSH_PROVIDER_REJECTED_CONFIG,
  renderPushPayload,
  type PushProvider,
  type PushSend,
  type PushSendResult,
} from "./provider.js";

export const APNS_ORIGINS: Readonly<Record<MobilePushEnvironment, string>> = {
  production: "https://api.push.apple.com",
  sandbox: "https://api.sandbox.push.apple.com",
};

/** A provider token is reused this long, well inside APNs' one hour. */
export const APNS_TOKEN_TTL_MS = 50 * 60_000;
const REQUEST_TIMEOUT_MS = 15_000;

/**
 * APNs reasons that say this device token will never work again. `DeviceTokenNotForTopic` is not
 * one: a wrong configured topic gives it for every token, so it keeps the address (#1848).
 */
const DEAD_TOKEN_REASONS = new Set(["BadDeviceToken", "Unregistered"]);
/** APNs reasons that say the provider token itself was refused: sign a new one. */
const STALE_JWT_REASONS = new Set(["ExpiredProviderToken", "InvalidProviderToken"]);

export interface ApnsDirectOptions {
  /** The `.p8` auth key's PEM (PKCS#8, P-256). */
  key: string | KeyObject;
  keyId: string;
  teamId: string;
  /** The app's bundle id, sent as `apns-topic`. */
  topic: string;
  /** Test seam: the origin per environment. Default {@link APNS_ORIGINS}. */
  origins?: Partial<Record<MobilePushEnvironment, string>> | undefined;
  /** Test seam: TLS options for the HTTP/2 connection, such as a test CA. */
  tls?: Pick<SecureClientSessionOptions, "ca"> | undefined;
  now?: (() => Date) | undefined;
  timeoutMs?: number | undefined;
}

function base64url(data: Buffer | string): string {
  return Buffer.from(data).toString("base64url");
}

/** An ES256 provider token for APNs: header `{ alg, kid }`, claims `{ iss, iat }`. */
export function apnsProviderToken(key: KeyObject, keyId: string, teamId: string, at: Date): string {
  const header = base64url(JSON.stringify({ alg: "ES256", kid: keyId }));
  const claims = base64url(JSON.stringify({ iss: teamId, iat: Math.floor(at.getTime() / 1000) }));
  const input = `${header}.${claims}`;
  // JWS wants the raw r||s signature, not DER.
  const signature = sign("sha256", Buffer.from(input), { key, dsaEncoding: "ieee-p1363" });
  return `${input}.${base64url(signature)}`;
}

/** The provider answer for an APNs status and `reason`. */
export function apnsResult(status: number, reason: string | undefined, retryAfterMs?: number): PushSendResult {
  if (status === 200) return { outcome: "accepted" };
  if (status === 410 || (status === 400 && reason !== undefined && DEAD_TOKEN_REASONS.has(reason)))
    return { outcome: "unregistered" };
  if (status === 400 && reason === "DeviceTokenNotForTopic") return { ...PUSH_PROVIDER_REJECTED_CONFIG, retryAfterMs };
  if (status === 429) return { outcome: "retry", errorClass: "rate-limited", retryAfterMs };
  // A 5xx, a refused provider token, or anything else: held back and tried again until the
  // alert expires, and reported in health as a server error.
  return { outcome: "retry", errorClass: "server", retryAfterMs };
}

function retryAfter(header: unknown): number | undefined {
  const seconds = Number(Array.isArray(header) ? header[0] : header);
  return Number.isFinite(seconds) && seconds > 0 ? Math.min(seconds, 3600) * 1000 : undefined;
}

export class ApnsDirectProvider implements PushProvider {
  readonly name = "apns-direct";
  private readonly key: KeyObject;
  private readonly sessions = new Map<string, ClientHttp2Session>();
  private token: { value: string; at: number } | undefined;

  constructor(private readonly opts: ApnsDirectOptions) {
    this.key = typeof opts.key === "string" ? createPrivateKey(opts.key) : opts.key;
    if (this.key.asymmetricKeyType !== "ec" || this.key.asymmetricKeyDetails?.namedCurve !== "prime256v1")
      throw new Error("an APNs key is a P-256 EC private key");
  }

  private now(): Date {
    return this.opts.now?.() ?? new Date();
  }

  /** The cached provider token, signed again once it is fifty minutes old. */
  providerToken(): string {
    const now = this.now();
    if (!this.token || now.getTime() - this.token.at >= APNS_TOKEN_TTL_MS || now.getTime() < this.token.at)
      this.token = { value: apnsProviderToken(this.key, this.opts.keyId, this.opts.teamId, now), at: now.getTime() };
    return this.token.value;
  }

  private session(origin: string): ClientHttp2Session {
    const open = this.sessions.get(origin);
    if (open && !open.closed && !open.destroyed) return open;
    const session = connect(origin, { ...(this.opts.tls ?? {}) });
    const forget = () => {
      if (this.sessions.get(origin) === session) this.sessions.delete(origin);
    };
    session.on("close", forget);
    session.on("goaway", forget);
    session.on("error", forget);
    // An idle connection does not keep the daemon alive.
    session.unref();
    this.sessions.set(origin, session);
    return session;
  }

  async send(request: PushSend): Promise<PushSendResult> {
    const address = request.address;
    // An FCM address (#1848) never goes to APNs: this provider holds no Firebase key, so the
    // outbox hears that the device's service is not set up here and reports it in health.
    if (address.provider === "fcm") return { ...PUSH_PROVIDER_NOT_CONFIGURED };
    const payload = JSON.stringify(renderPushPayload(request));
    const origin = this.opts.origins?.[address.environment] ?? APNS_ORIGINS[address.environment];
    const expires = Date.parse(request.expiresAt);
    // Never hand APNs an alert that has already expired.
    if (!(expires > this.now().getTime())) return { outcome: "expired" };
    const expiration = Math.max(0, Math.floor(expires / 1000));
    let answer: { status: number; reason: string | undefined; retryAfterMs: number | undefined };
    try {
      answer = await this.post(origin, address.token, payload, {
        authorization: `bearer ${this.providerToken()}`,
        "apns-topic": this.opts.topic,
        "apns-push-type": "alert",
        "apns-priority": "10",
        "apns-expiration": String(Number.isFinite(expiration) ? expiration : 0),
        "apns-collapse-id": request.collapseKey.slice(0, 64),
      });
    } catch {
      return { outcome: "retry", errorClass: "network" };
    }
    if (answer.reason !== undefined && STALE_JWT_REASONS.has(answer.reason)) this.token = undefined;
    return apnsResult(answer.status, answer.reason, answer.retryAfterMs);
  }

  private post(
    origin: string,
    deviceToken: string,
    body: string,
    headers: Record<string, string>,
  ): Promise<{ status: number; reason: string | undefined; retryAfterMs: number | undefined }> {
    if (!/^[0-9a-fA-F]{64,200}$/.test(deviceToken)) return Promise.reject(new Error("not a device token"));
    return new Promise((resolve, reject) => {
      const stream = this.session(origin).request({
        [constants.HTTP2_HEADER_METHOD]: "POST",
        [constants.HTTP2_HEADER_PATH]: `/3/device/${deviceToken}`,
        "content-type": "application/json",
        ...headers,
      });
      stream.setTimeout(this.opts.timeoutMs ?? REQUEST_TIMEOUT_MS, () => {
        stream.close(constants.NGHTTP2_CANCEL);
        reject(new Error("APNs did not answer in time"));
      });
      let status = 0;
      let after: number | undefined;
      const chunks: Buffer[] = [];
      let size = 0;
      stream.on("response", (head) => {
        status = Number(head[constants.HTTP2_HEADER_STATUS]);
        after = retryAfter(head["retry-after"]);
      });
      stream.on("data", (chunk: Buffer) => {
        size += chunk.length;
        if (size <= 4096) chunks.push(chunk);
      });
      stream.on("end", () => {
        let reason: string | undefined;
        try {
          const parsed = JSON.parse(Buffer.concat(chunks).toString("utf8")) as { reason?: unknown };
          if (typeof parsed.reason === "string" && /^[A-Za-z]{1,64}$/.test(parsed.reason)) reason = parsed.reason;
        } catch {
          // A 200 has no body; anything unreadable carries no reason.
        }
        resolve({ status, reason, retryAfterMs: after });
      });
      stream.on("error", reject);
      stream.end(body);
    });
  }

  /** Close every open connection. */
  close(): void {
    for (const session of this.sessions.values()) session.close();
    this.sessions.clear();
  }
}
