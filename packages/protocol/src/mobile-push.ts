/**
 * Mobile attention alerts (#475, protocol 2.123; experimental flag `mobile-companion`): how a
 * paired phone gives the daemon a push address, what every alert says, and how `devices.list`
 * reports whether alerts reach a device.
 *
 * Two methods, under the mobile grant `mobile.read` and nothing else:
 *
 * - `mobile.pushRegister { token, environment, topic }` stores (or replaces) this enrollment's
 *   push address. It writes only the push address file, never the credential store or the device
 *   registry: an address creates no authority and restores none. An Android phone registers
 *   `{ provider: "fcm", token, topic }` instead (#1848): a Firebase Cloud Messaging token and
 *   its application id. A register without `provider` is APNs, as it always was. One enrollment
 *   holds one address, of either kind; registering replaces it.
 * - `mobile.pushUnregister {}` removes it.
 *
 * Every alert is one of two fixed templates, {@link MobilePushPayloadSchema}: `ATTENTION_WAITING`
 * with the waiting count (one or more) as its one argument and the same number as the badge, or,
 * when nothing waits on an answer and the alert is only for a failed run, `ATTENTION_FAILED` with
 * no argument and a badge of zero, so a failure alert never announces "0 waiting". Both carry a
 * thread, a category with no actions, and `h`, a random hint id. No run, workflow, host,
 * question, option or artifact text is ever in it. The hint means nothing by itself: a phone opens the app and reads `mobile.attention` with
 * its own credential, which is where the content is. An FCM message carries the same fields as a
 * data-only message, flattened to strings ({@link mobilePushFcmData}); it has no `notification`
 * block, and the Android app renders the fixed text itself.
 */
import { z } from "zod";

export const MOBILE_PUSH_REGISTER_METHOD = "mobile.pushRegister";
export const MOBILE_PUSH_UNREGISTER_METHOD = "mobile.pushUnregister";
/** The device-audience methods that change something: they write the push address file only. */
export const MOBILE_PUSH_METHODS = [MOBILE_PUSH_REGISTER_METHOD, MOBILE_PUSH_UNREGISTER_METHOD] as const;

/**
 * The localization key of an alert that something waits on an answer; its one argument is the
 * count. The phone's strings file words it; the daemon sends no words.
 */
export const MOBILE_PUSH_LOC_KEY = "ATTENTION_WAITING";
/**
 * The localization key of an alert for a failed run when nothing waits on an answer. It takes no
 * argument: there is no count to announce.
 */
export const MOBILE_PUSH_FAILED_LOC_KEY = "ATTENTION_FAILED";
/** The notification category. It declares no actions, so nothing on a lock screen or Watch can act. */
export const MOBILE_PUSH_CATEGORY = "ORRERY_ATTENTION";
/** Every alert is in one notification thread. */
export const MOBILE_PUSH_THREAD_ID = "attention";
/** Every alert replaces the one before it on the device. */
export const MOBILE_PUSH_COLLAPSE_KEY = "orrery-attention";

/** An APNs device token: hex, as the platform hands it to the app. */
export const APNS_DEVICE_TOKEN = /^[0-9a-fA-F]{64,200}$/;
/**
 * A Firebase Cloud Messaging registration token (#1848). Firebase documents no fixed length or
 * alphabet, so this is deliberately narrow around what tokens are: an instance id, a colon, and
 * a base64url body, about 150 to 200 characters today. Base64url and `:` only (no whitespace,
 * quotes, slashes or anything that could change a URL or a JSON string), 100 to 1024 characters.
 * A longer token than Firebase hands out today still fits; anything else is refused.
 */
export const FCM_REGISTRATION_TOKEN = /^[A-Za-z0-9_:-]{100,1024}$/;
const PushToken = z.string().regex(APNS_DEVICE_TOKEN);
const FcmToken = z.string().regex(FCM_REGISTRATION_TOKEN);
/** A bundle id, or a bundle id with a push-type suffix. */
const Topic = z
  .string()
  .regex(/^[A-Za-z0-9-]+(\.[A-Za-z0-9-]+)+$/)
  .max(255);
/** An Android application id: dotted Java identifiers, two segments or more. */
const AndroidApplicationId = z
  .string()
  .regex(/^[A-Za-z][A-Za-z0-9_]*(\.[A-Za-z][A-Za-z0-9_]*)+$/)
  .max(255);

export const MobilePushEnvironmentSchema = z.enum(["sandbox", "production"]);
export type MobilePushEnvironment = z.infer<typeof MobilePushEnvironmentSchema>;

/**
 * Which push service an address belongs to (#1848): `apns` for an iPhone, `fcm` (Firebase Cloud
 * Messaging) for an Android phone. Both go through the same outbox and the same relay.
 */
export const MobilePushProviderSchema = z.enum(["apns", "fcm"]);
export type MobilePushProvider = z.infer<typeof MobilePushProviderSchema>;

/** An APNs address. `provider` may be left out: a register without it is APNs. */
export const MobilePushApnsRegisterParamsSchema = z
  .object({
    provider: z.literal("apns").optional(),
    token: PushToken,
    environment: MobilePushEnvironmentSchema,
    topic: Topic,
  })
  .strict();
/**
 * An FCM address: the registration token and the app's application id. FCM has no sandbox, so
 * there is no `environment`.
 */
export const MobilePushFcmRegisterParamsSchema = z
  .object({ provider: z.literal("fcm"), token: FcmToken, topic: AndroidApplicationId })
  .strict();
export const MobilePushRegisterParamsSchema = z.union([
  MobilePushApnsRegisterParamsSchema,
  MobilePushFcmRegisterParamsSchema,
]);
export type MobilePushRegisterParams = z.infer<typeof MobilePushRegisterParamsSchema>;
/** The token is not repeated back. */
export const MobilePushRegisterResultSchema = z.object({ registered: z.literal(true) });
export type MobilePushRegisterResult = z.infer<typeof MobilePushRegisterResultSchema>;

export const MobilePushUnregisterParamsSchema = z.object({}).strict();
export type MobilePushUnregisterParams = z.infer<typeof MobilePushUnregisterParamsSchema>;
/** `unregistered` is false when there was no address to remove. */
export const MobilePushUnregisterResultSchema = z.object({ unregistered: z.boolean() });
export type MobilePushUnregisterResult = z.infer<typeof MobilePushUnregisterResultSchema>;

/** A random hint id: 128 bits, base64url. */
export const MobilePushHintSchema = z.string().regex(/^[A-Za-z0-9_-]{22}$/);

const Thread = z.literal(MOBILE_PUSH_THREAD_ID);
const Category = z.literal(MOBILE_PUSH_CATEGORY);

/** `ATTENTION_WAITING`: one or more things wait on an answer. */
export const MobilePushWaitingPayloadSchema = z
  .object({
    aps: z
      .object({
        alert: z
          .object({
            "loc-key": z.literal(MOBILE_PUSH_LOC_KEY),
            "loc-args": z.tuple([z.string().regex(/^[1-9][0-9]{0,5}$/)]),
          })
          .strict(),
        badge: z.number().int().min(1).max(999_999),
        "thread-id": Thread,
        category: Category,
      })
      .strict(),
    h: MobilePushHintSchema,
  })
  .strict();

/** `ATTENTION_FAILED`: a run failed and nothing waits on an answer. No count, badge cleared. */
export const MobilePushFailedPayloadSchema = z
  .object({
    aps: z
      .object({
        alert: z.object({ "loc-key": z.literal(MOBILE_PUSH_FAILED_LOC_KEY) }).strict(),
        badge: z.literal(0),
        "thread-id": Thread,
        category: Category,
      })
      .strict(),
    h: MobilePushHintSchema,
  })
  .strict();

/**
 * The only payloads an alert may carry. Strict at every level: a payload with any other member
 * is refused before it is sent, so a field added by mistake cannot leave the daemon.
 */
export const MobilePushPayloadSchema = z.union([MobilePushWaitingPayloadSchema, MobilePushFailedPayloadSchema]);
export type MobilePushPayload = z.infer<typeof MobilePushPayloadSchema>;

/**
 * What an alert says, before it is rendered: `attention-waiting` with a count of one or more, or
 * `attention-failed` with none.
 */
export type MobilePushTemplate =
  { kind: "attention-waiting"; waiting: number; hint: string } | { kind: "attention-failed"; hint: string };

/**
 * The fixed payload for `template`. A waiting count below one is refused: an alert with nothing
 * waiting is `attention-failed` or is not sent.
 */
export function mobilePushPayload(template: MobilePushTemplate): MobilePushPayload {
  if (template.kind === "attention-failed")
    return MobilePushFailedPayloadSchema.parse({
      aps: {
        alert: { "loc-key": MOBILE_PUSH_FAILED_LOC_KEY },
        badge: 0,
        "thread-id": MOBILE_PUSH_THREAD_ID,
        category: MOBILE_PUSH_CATEGORY,
      },
      h: template.hint,
    });
  const n = Math.min(999_999, Math.trunc(template.waiting));
  return MobilePushWaitingPayloadSchema.parse({
    aps: {
      alert: { "loc-key": MOBILE_PUSH_LOC_KEY, "loc-args": [String(n)] },
      badge: n,
      "thread-id": MOBILE_PUSH_THREAD_ID,
      category: MOBILE_PUSH_CATEGORY,
    },
    h: template.hint,
  });
}

/**
 * The data of an FCM message (#1848): the fixed payload's fields, flattened to the string map FCM
 * data messages carry. Nothing else: no `notification` block (the Android app renders the fixed
 * text itself from `locKey`), no host, run or question. `count` is present only for
 * `ATTENTION_WAITING`.
 */
export const MobilePushFcmWaitingDataSchema = z
  .object({
    locKey: z.literal(MOBILE_PUSH_LOC_KEY),
    count: z.string().regex(/^[1-9][0-9]{0,5}$/),
    badge: z.string().regex(/^[1-9][0-9]{0,5}$/),
    threadId: z.literal(MOBILE_PUSH_THREAD_ID),
    category: z.literal(MOBILE_PUSH_CATEGORY),
    h: MobilePushHintSchema,
  })
  .strict();
export const MobilePushFcmFailedDataSchema = z
  .object({
    locKey: z.literal(MOBILE_PUSH_FAILED_LOC_KEY),
    badge: z.literal("0"),
    threadId: z.literal(MOBILE_PUSH_THREAD_ID),
    category: z.literal(MOBILE_PUSH_CATEGORY),
    h: MobilePushHintSchema,
  })
  .strict();
export const MobilePushFcmDataSchema = z.union([MobilePushFcmWaitingDataSchema, MobilePushFcmFailedDataSchema]);
export type MobilePushFcmData = z.infer<typeof MobilePushFcmDataSchema>;

/** The FCM data for a fixed payload: the same fields, as strings. */
export function mobilePushFcmData(payload: MobilePushPayload): MobilePushFcmData {
  const common = {
    badge: String(payload.aps.badge),
    threadId: payload.aps["thread-id"],
    category: payload.aps.category,
    h: payload.h,
  };
  if ("loc-args" in payload.aps.alert)
    return MobilePushFcmWaitingDataSchema.parse({
      locKey: MOBILE_PUSH_LOC_KEY,
      count: payload.aps.alert["loc-args"][0],
      ...common,
    });
  return MobilePushFcmFailedDataSchema.parse({ locKey: MOBILE_PUSH_FAILED_LOC_KEY, ...common });
}

/**
 * Why the last send to a device did not succeed: the provider asked to slow down
 * (`rate-limited`), failed on its side (`server`), could not be reached (`network`), or said
 * the address is no longer valid (`unregistered`, after which the address is deleted).
 */
export const MobilePushErrorClassSchema = z.enum(["rate-limited", "server", "network", "unregistered"]);
export type MobilePushErrorClass = z.infer<typeof MobilePushErrorClassSchema>;

/**
 * More about the last error, when there is more to say (#1848): `provider-not-configured` when the
 * relay (or the daemon's direct provider) has no key for this device's push service, so nothing
 * can be sent to it until the operator sets one up; `provider-rejected-config` when the push
 * service refused the sender's own setup (FCM: wrong project, sender id mismatch, credentials or
 * permission refused; APNs: the device token is not for the configured topic), so the address is
 * kept and retried on the backoff until the operator fixes it. Both are reported with
 * `lastErrorClass` `server`; neither deletes the address.
 */
export const MobilePushErrorReasonSchema = z.enum(["provider-not-configured", "provider-rejected-config"]);
export type MobilePushErrorReason = z.infer<typeof MobilePushErrorReasonSchema>;

/**
 * Push health in `devices.list`. `lastAcceptedAt` is when the push provider last accepted an
 * alert for this device: accepted by the provider, which is not delivered to the phone, not
 * displayed, not seen and not answered. `provider` is the push service of the registered address
 * and `acceptedBy` the one that accepted at `lastAcceptedAt` (#1848), so "accepted by FCM" is
 * never read as "accepted by APNs", and neither as delivered.
 */
export const DevicePushHealthSchema = z.object({
  registered: z.boolean(),
  provider: MobilePushProviderSchema.optional(),
  environment: MobilePushEnvironmentSchema.optional(),
  lastAcceptedAt: z.string().optional(),
  acceptedBy: MobilePushProviderSchema.optional(),
  lastErrorClass: MobilePushErrorClassSchema.optional(),
  lastErrorReason: MobilePushErrorReasonSchema.optional(),
  lastErrorAt: z.string().optional(),
});
export type DevicePushHealth = z.infer<typeof DevicePushHealthSchema>;
