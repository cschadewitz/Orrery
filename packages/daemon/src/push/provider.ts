/**
 * The push provider seam (#475): what the attention outbox hands a provider, and the three
 * answers a provider may give. The outbox never builds a provider's wire format and a provider
 * never chooses what an alert says: it receives the one fixed payload, already rendered and
 * validated against `MobilePushPayloadSchema`, and an address.
 *
 * Adapters: `fake` (tests, push/fake.ts), `relay` (push/relay.ts) and `apns-direct` (push/apns.ts),
 * picked by the config's `mobile.push` (push/configured.ts). They all implement
 * this same interface. The interface is also the seam another platform would arrive through.
 */
import {
  MobilePushPayloadSchema,
  mobilePushPayload,
  type MobilePushEnvironment,
  type MobilePushErrorClass,
  type MobilePushPayload,
} from "@orrery/protocol";

/** Where an alert goes: an enrollment's registered address, as `device-push.json` holds it. */
export interface PushAddress {
  token: string;
  environment: MobilePushEnvironment;
  topic: string;
}

/** The one alert template: how many things wait, and the random hint id of this alert. */
export interface AttentionTemplate {
  kind: "attention-waiting";
  waiting: number;
  hint: string;
}

export interface PushSend {
  address: PushAddress;
  template: AttentionTemplate;
  badge: number;
  /** The same for every alert, so a later alert replaces an earlier one on the device. */
  collapseKey: string;
  /** After this the provider should drop the alert rather than deliver it late (ISO). */
  expiresAt: string;
}

/**
 * A provider's answer. `retry` carries the error class and, for a provider that said when, how
 * long to wait. `unregistered` means the address will never work again: the outbox deletes it.
 */
export type PushSendResult =
  | { outcome: "accepted" }
  | { outcome: "retry"; errorClass: Exclude<MobilePushErrorClass, "unregistered">; retryAfterMs?: number | undefined }
  | { outcome: "unregistered" };

export interface PushProvider {
  /** A short name for logs and health: `fake`, `relay`, `apns-direct`. */
  readonly name: string;
  /** Send one alert. A throw is read as `retry` with the class `network`. */
  send(request: PushSend): Promise<PushSendResult>;
}

/**
 * The payload an adapter puts on the wire for `request`: the fixed template, checked once more
 * against the strict schema here, so no adapter can send anything else.
 */
export function renderPushPayload(request: Pick<PushSend, "template" | "badge">): MobilePushPayload {
  const payload = mobilePushPayload(request.template.waiting, request.template.hint);
  return MobilePushPayloadSchema.parse({ ...payload, aps: { ...payload.aps, badge: Math.max(0, request.badge) } });
}

/** The answer a provider should give for an HTTP status from its upstream. */
export function pushResultForStatus(status: number, retryAfterMs?: number): PushSendResult {
  if (status >= 200 && status < 300) return { outcome: "accepted" };
  if (status === 410) return { outcome: "unregistered" };
  if (status === 429) return { outcome: "retry", errorClass: "rate-limited", retryAfterMs };
  return { outcome: "retry", errorClass: "server", retryAfterMs };
}
