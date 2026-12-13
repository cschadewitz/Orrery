/**
 * Hooks (#1942, incubating flag `hooks`; docs/hooks.md "The `http` handler's contract"): post one
 * delivery's envelope to one `http` hook, once, and say what it answered.
 *
 * In order, every step inside the hook's timeout:
 *
 * 1. Refuse what cannot be sent as given: the flag off (throws), a timeout outside the event's
 *    bounds, an envelope that fails the delivery-ready check or is for another hook, event or
 *    delivery.
 * 2. The URL, now: `hookHttpUrlRefusal` against `allowedUrls` as the caller holds them at this
 *    send (https unless loopback, no credentials, on the allow-list).
 * 3. Secrets: every `{ secret: <id> }` in `headers` and the `signingKey`, put to the caller's use
 *    check in one call before anything is read (`resolveHookSecretEnv`), which decides and audits
 *    each as `secret.use`. Without a use check none is read and the hook fails `secret`.
 * 4. The request: `Content-Type: application/json`, `Orrery-Delivery: <deliveryId>`, with a
 *    signing key `Orrery-Signature: sha256=<hex HMAC-SHA256 of the exact body>`, and the hook's own
 *    headers. A value Node refuses (a line break) is `refused`, and its error is not kept.
 * 5. `beforeSend`, awaited: where a durable delivery records its intent. If it throws nothing is
 *    sent (`intent-unrecorded`).
 * 6. `confirmTrust`, called synchronously as the last thing before the connection is opened, with
 *    no await between it and the request: the caller's check that the hook's trust is still the
 *    one its trust check saw. Anything but `true` (a throw included) sends nothing and is
 *    `untrusted` with `sent: "no"`, after `beforeSend` too. A request that already left is not
 *    affected by a later revocation.
 * 7. One request over a fresh connection (no agent, no proxy, no keep-alive). TLS verifies the
 *    peer against the system's roots (and `tls.ca` when the caller adds one); a handshake that
 *    fails is `tls`, never a retry over plain http. A plain-http connection whose peer is not a
 *    loopback address is cut before a byte is written (`url-not-allowed`). Redirects are never
 *    followed: a 3xx is `redirect`.
 * 8. The answer: at most 64 KiB of body is read (`Content-Length` over it, or more bytes arriving,
 *    is `response-over-bound`). At a gate, `200` with an empty body or one decision object the
 *    event's schema takes (the command hook's parse), or `204`, is the hook's answer; on an observe
 *    event any `2xx` is. Anything else is a failure.
 *
 * `sent` says what the receiver may have seen: `no` (nothing left this process), `unknown` (a
 * connection was made and no whole answer came back) or `answered`. A durable caller records
 * `unknown` as an uncertain outcome and redelivers under the same `Orrery-Delivery` id.
 *
 * The result holds fixed codes, a status and sizes. Never the URL, a header, a secret value or the
 * body the receiver sent, except the decision's own `reason`, `context` and `note`, redacted of
 * every secret value read here, which a gate keeps only as the contract allows.
 */
import { createHmac } from "node:crypto";
import { request as httpRequest, type ClientRequest, type IncomingMessage, type OutgoingHttpHeaders } from "node:http";
import { request as httpsRequest } from "node:https";
import type { Socket } from "node:net";
import { performance } from "node:perf_hooks";
import {
  checkDeliverableHookEnvelope,
  featureEnabled,
  HOOK_LIMITS,
  hookFailureDecision,
  hookHttpUrlMessage,
  hookHttpUrlRefusal,
  hookTimeoutSeconds,
  isHookGateEvent,
  isHookLoopbackAddress,
  OrreryError,
  redactSecretValues,
  type EnvValue,
  type HookDecisionObject,
  type HookEventDecision,
  type HookEventName,
  type HookHttpFailure,
  type HookOnFailure,
  type SecretRef,
} from "@orrery/core";
import { HOOKS_FLAG } from "./command.js";
import { parseHookStdout } from "./outcome.js";
import { HookSecretUnavailable, resolveHookSecretEnv, type HookSecrets } from "./secret-env.js";

export type { HookHttpFailure } from "@orrery/core";

/** The request headers Orrery sets. */
export const HOOK_HTTP_DELIVERY_HEADER = "Orrery-Delivery";
export const HOOK_HTTP_SIGNATURE_HEADER = "Orrery-Signature";

/** One delivery of one `http` hook, resolved by its caller. */
export interface HookHttpRequest<E extends HookEventName = HookEventName> {
  readonly hookId: string;
  readonly event: E;
  readonly deliveryId: string;
  /** The definition's `onFailure`; only gates other than `tool.pre` and `permission.request` read it. */
  readonly onFailure?: HookOnFailure | undefined;
  /** The definition's `url`, as trusted. */
  readonly url: string;
  /** The definition's `headers`: literals and secret references. */
  readonly headers?: Readonly<Record<string, EnvValue>> | undefined;
  /** The definition's `signingKey`. */
  readonly signingKey?: SecretRef | undefined;
  /** `hooks.http.allowedUrls` as the daemon's configuration holds them now. */
  readonly allowedUrls: readonly string[] | undefined;
  /** The envelope as the builder serialized it: the body, sent as is. */
  readonly envelope: Uint8Array;
  /** Whole seconds, within the event's bound. */
  readonly timeoutSeconds: number;
}

export interface HookHttpOptions {
  /** How secret references are checked and read. Without it none is delivered. */
  readonly secrets?: HookSecrets | undefined;
  /** Values to redact from the decision's text, beside the secrets read here. */
  readonly redact?: readonly string[] | undefined;
  /** Stops the request (the daemon stopping); counts as a failure. */
  readonly signal?: AbortSignal | undefined;
  /**
   * Awaited once everything before the request has passed, immediately before it is made: a
   * durable caller records its intent here. A throw sends nothing.
   */
  readonly beforeSend?: (() => Promise<void>) | undefined;
  /**
   * Called synchronously as the last thing before the connection is opened: after the secrets are
   * read and `beforeSend` has returned, with no await between it and the request. Anything but
   * `true` (a throw included) sends nothing: the result is `untrusted`, `sent: "no"`. A caller that
   * posts a trusted hook binds the send to the trust its check saw here (#1942).
   */
  readonly confirmTrust?: (() => HookHttpTrustConfirmation) | undefined;
  /**
   * Trust anchors added to the system's for https (a private CA). Daemon configuration, never a
   * hook's; there is no way to turn verification off.
   */
  readonly tls?: { readonly ca?: string | Buffer | readonly (string | Buffer)[] | undefined } | undefined;
}

export type HookHttpSent = "no" | "unknown" | "answered";

/** `confirmTrust`'s answer: `true`, or why the hook is not trusted now, by fixed code. */
export type HookHttpTrustConfirmation = true | { readonly untrusted: string };

export interface HookHttpResult<E extends HookEventName = HookEventName> {
  /** As a command hook's: `ok` and `blocked` are its own answer; `failed` and `timeout` count as the failure decision. */
  readonly outcome: "ok" | "blocked" | "failed" | "timeout";
  readonly decision: HookEventDecision<E>;
  readonly reason?: string;
  readonly context?: string;
  readonly note?: string;
  readonly failure?: HookHttpFailure;
  /** Why it failed, in Orrery's fixed words; never the URL, a header or the body. */
  readonly message?: string;
  /** What the receiver may have seen. */
  readonly sent: HookHttpSent;
  /** The answer's status, when a whole answer came. */
  readonly httpStatus?: number;
  /** The answer body's bytes as read; one past the bound when it was over. */
  readonly responseBytes?: number;
  readonly durationMs: number;
}

/** `sha256=<hex>`: the HMAC-SHA256 of `body` under `key`. */
export function hookHttpSignature(key: string, body: Uint8Array): string {
  return `sha256=${createHmac("sha256", key).update(body).digest("hex")}`;
}

/** The key the signing secret is resolved under: not a header name, so it cannot collide with one. */
const SIGNING = " signing-key";

/** TLS verification and handshake errors, by Node's and OpenSSL's codes. */
function isTlsError(error: unknown): boolean {
  const code = (error as { code?: unknown } | null)?.code;
  return (
    typeof code === "string" &&
    (code.startsWith("ERR_TLS_") ||
      code.startsWith("ERR_SSL_") ||
      code.includes("CERT") ||
      code === "EPROTO" ||
      code === "DEPTH_ZERO_SELF_SIGNED_CERT" ||
      code === "SELF_SIGNED_CERT_IN_CHAIN" ||
      code === "UNABLE_TO_VERIFY_LEAF_SIGNATURE" ||
      code === "UNABLE_TO_GET_ISSUER_CERT_LOCALLY" ||
      code === "HOSTNAME_MISMATCH")
  );
}

/** Post `request` once. Throws only when the `hooks` flag is off; every other problem is a result. */
export async function runHookHttp<E extends HookEventName>(
  request: HookHttpRequest<E>,
  options: HookHttpOptions = {},
): Promise<HookHttpResult<E>> {
  if (!featureEnabled(HOOKS_FLAG))
    throw new OrreryError(
      "NOT_SUPPORTED",
      "hooks are off: they are incubating; set ORRERY_INCUBATING=hooks to try them",
    );
  const started = performance.now();
  const needles = [...(options.redact ?? [])];
  let sent: HookHttpSent = "no";
  let httpStatus: number | undefined;
  let responseBytes: number | undefined;
  const common = () => ({
    sent,
    ...(httpStatus !== undefined ? { httpStatus } : {}),
    ...(responseBytes !== undefined ? { responseBytes } : {}),
    durationMs: Math.round(performance.now() - started),
  });
  const failed = (failure: HookHttpFailure, message: string): HookHttpResult<E> => ({
    ...common(),
    outcome: failure === "timeout" ? "timeout" : "failed",
    decision: hookFailureDecision(request.event, request.onFailure),
    failure,
    message,
  });
  const answered = (object: HookDecisionObject): HookHttpResult<E> => {
    const answer = redactSecretValues(object, needles);
    const decision = (answer.decision ?? "continue") as HookEventDecision<E>;
    return {
      ...common(),
      outcome: decision === "continue" ? "ok" : "blocked",
      decision,
      ...(answer.reason !== undefined ? { reason: answer.reason } : {}),
      ...(answer.context !== undefined ? { context: answer.context } : {}),
      ...(answer.note !== undefined ? { note: answer.note } : {}),
    };
  };

  // 1. What cannot be sent as given.
  const { max } = hookTimeoutSeconds(request.event);
  if (!Number.isInteger(request.timeoutSeconds) || request.timeoutSeconds < 1 || request.timeoutSeconds > max)
    return failed("refused", `the timeout is whole seconds from 1 to ${max} for ${request.event}`);
  const deliverable = checkDeliverableHookEnvelope(request.envelope);
  if (!deliverable.ok) return failed("refused", "the envelope is not deliverable");
  const { envelope } = deliverable;
  if (
    envelope.hookId !== request.hookId ||
    envelope.event !== request.event ||
    envelope.deliveryId !== request.deliveryId
  )
    return failed("refused", "the envelope is for another hook, event or delivery");

  // 2. The URL, now.
  const refusal = hookHttpUrlRefusal(request.url, request.allowedUrls);
  if (refusal) return failed("url-not-allowed", hookHttpUrlMessage(refusal));
  const url = new URL(request.url);

  const deadline = new AbortController();
  const timer = setTimeout(() => deadline.abort(), request.timeoutSeconds * 1000);
  const stopped = options.signal ? AbortSignal.any([deadline.signal, options.signal]) : deadline.signal;
  const stopFailure = (where: string) =>
    options.signal?.aborted
      ? failed("cancelled", `cancelled ${where}`)
      : failed("timeout", `no whole answer within ${request.timeoutSeconds} s (${where})`);
  try {
    // 3. Secrets: one use check, then the reads.
    let resolved: Record<string, string>;
    try {
      const refs: Record<string, EnvValue> = { ...(request.headers ?? {}) };
      if (request.signingKey) refs[SIGNING] = request.signingKey;
      const read = await resolveHookSecretEnv(refs, {
        hookId: request.hookId,
        deliveryId: request.deliveryId,
        secrets: options.secrets,
      });
      resolved = read.env;
      needles.push(...read.values);
    } catch (error) {
      if (error instanceof HookSecretUnavailable)
        return failed("secret", `secret '${error.secret}' is unavailable to the hook: ${error.reason}`);
      throw error;
    }
    if (stopped.aborted) return stopFailure("before sending");

    // 4. The request.
    const body = request.envelope;
    const headers: OutgoingHttpHeaders = {};
    for (const [name, value] of Object.entries(resolved)) if (name !== SIGNING) headers[name] = value;
    headers["content-type"] = "application/json";
    headers["content-length"] = String(body.byteLength);
    headers["user-agent"] = "Orrery-Hooks/1";
    headers[HOOK_HTTP_DELIVERY_HEADER] = request.deliveryId;
    const key = resolved[SIGNING];
    if (key !== undefined) headers[HOOK_HTTP_SIGNATURE_HEADER] = hookHttpSignature(key, body);

    // 5. The intent.
    if (options.beforeSend) {
      try {
        await options.beforeSend();
      } catch {
        return failed("intent-unrecorded", "the delivery's intent could not be recorded; nothing was sent");
      }
    }
    if (stopped.aborted) return stopFailure("before sending");

    // 6, 7 and 8.
    return await exchange(url, headers, body);
  } finally {
    clearTimeout(timer);
  }

  function exchange(target: URL, headers: OutgoingHttpHeaders, body: Uint8Array): Promise<HookHttpResult<E>> {
    return new Promise((resolve) => {
      let done = false;
      let connected = false;
      let req: ClientRequest | undefined;
      const settle = (result: HookHttpResult<E>) => {
        if (done) return;
        done = true;
        stopped.removeEventListener("abort", onAbort);
        req?.destroy();
        resolve(result);
      };
      const onAbort = () => settle(stopFailure(connected ? "after connecting" : "before connecting"));
      const https = target.protocol === "https:";
      // 6. Trust, now: synchronously, the last thing before the connection is opened, and again
      // (plain http) the last thing before the first request byte is handed to the socket.
      const trustedNow = (): boolean => {
        if (!options.confirmTrust) return true;
        try {
          return options.confirmTrust() === true;
        } catch {
          return false;
        }
      };
      if (!trustedNow()) {
        resolve(failed("untrusted", "the hook is not trusted at the send; nothing was sent"));
        return;
      }
      try {
        req = (https ? httpsRequest : httpRequest)(target, {
          method: "POST",
          headers,
          agent: false,
          ...(https
            ? {
                rejectUnauthorized: true,
                minVersion: "TLSv1.2" as const,
                ...(options.tls?.ca !== undefined
                  ? { ca: options.tls.ca as string | Buffer | (string | Buffer)[] }
                  : {}),
              }
            : {}),
        });
      } catch {
        // A header value Node refuses: its error names the header, and is not kept either way.
        resolve(failed("refused", "the request could not be made as given (a header Node refuses)"));
        return;
      }
      stopped.addEventListener("abort", onAbort, { once: true });
      if (stopped.aborted) {
        onAbort();
        return;
      }
      req.on("socket", (socket: Socket) => {
        const ready = () => {
          if (!https && !isHookLoopbackAddress(socket.remoteAddress)) {
            settle(failed("url-not-allowed", "a plain-http hook's peer was not a loopback address; nothing was sent"));
            return;
          }
          connected = true;
          // https: the request was handed over before the handshake and leaves after it. Plain
          // http: nothing leaves until `write` below has re-checked trust.
          if (https && sent === "no") sent = "unknown";
        };
        socket.once(https ? "secureConnect" : "connect", ready);
      });
      req.on("error", (error) => {
        if (done) return;
        if (!connected) {
          sent = "no";
          settle(
            https && isTlsError(error)
              ? failed("tls", "the TLS handshake failed; nothing was sent")
              : failed("connect", "no connection was made; nothing was sent"),
          );
        } else if (sent === "no")
          settle(failed("connect", "the connection failed before the request was sent; nothing was sent"));
        else settle(failed("connection-lost", "the connection failed before a whole answer"));
      });
      req.on("response", (response: IncomingMessage) => read(response));
      if (!https) {
        // Hold the body until the peer is known to be loopback; https writes after the handshake.
        req.on("socket", (socket: Socket) => {
          const write = () => {
            if (done) return;
            // A connection is open but no request byte has been handed off: a grant revoked or
            // changed meanwhile sends nothing, and the attempt is recorded as not sent.
            if (!trustedNow()) {
              sent = "no";
              settle(
                failed(
                  "untrusted",
                  "the hook is not trusted at the send; a connection was opened but nothing was sent",
                ),
              );
              return;
            }
            sent = "unknown";
            req.end(body);
          };
          if (socket.readyState === "open" && socket.remoteAddress !== undefined) write();
          else socket.once("connect", () => setImmediate(write));
        });
      } else req.end(body);

      function read(response: IncomingMessage): void {
        const status = response.statusCode ?? 0;
        const chunks: Buffer[] = [];
        let size = 0;
        const declared = Number(response.headers["content-length"]);
        const over = () => {
          sent = "answered";
          httpStatus = status >= 100 && status <= 599 ? status : undefined;
          responseBytes = HOOK_LIMITS.responseBytes + 1;
          settle(failed("response-over-bound", "the answer's body is over 64 KiB"));
          response.destroy();
        };
        if (Number.isFinite(declared) && declared > HOOK_LIMITS.responseBytes) {
          over();
          return;
        }
        response.on("data", (chunk: Buffer) => {
          if (done) return;
          size += chunk.length;
          if (size > HOOK_LIMITS.responseBytes) {
            over();
            return;
          }
          chunks.push(chunk);
        });
        response.on("error", () => settle(failed("connection-lost", "the answer was cut off")));
        response.on("aborted", () => settle(failed("connection-lost", "the answer was cut off")));
        response.on("end", () => {
          if (done) return;
          sent = "answered";
          httpStatus = status >= 100 && status <= 599 ? status : undefined;
          responseBytes = size;
          settle(judge(status, Buffer.concat(chunks)));
        });
      }
    });
  }

  function judge(status: number, body: Uint8Array): HookHttpResult<E> {
    if (status >= 300 && status < 400) return failed("redirect", `a ${status} redirect; redirects are never followed`);
    if (!isHookGateEvent(request.event)) {
      if (status >= 200 && status < 300) return answered({});
      return failed("http-status", `status ${status}`);
    }
    if (status === 204) return answered({});
    if (status !== 200) return failed("http-status", `status ${status}; a gate takes 200 or 204`);
    const parsed = parseHookStdout(request.event, body);
    if (parsed.ok) return answered(parsed.decision);
    return parsed.failure === "decision-invalid"
      ? failed("decision-invalid", `not a ${request.event} decision`)
      : parsed.failure === "stdout-over-bound"
        ? failed("response-over-bound", "the answer's body is over 64 KiB")
        : failed("response-invalid", "the answer's body is not empty or one JSON object");
  }
}
