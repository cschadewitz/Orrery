/**
 * Mobile attention alerts (#475, protocol 2.123; incubating flag `mobile-companion`): how a
 * paired phone gives the daemon a push address, what every alert says, and how `devices.list`
 * reports whether alerts reach a device.
 *
 * Two methods, under the mobile grant `mobile.read` and nothing else:
 *
 * - `mobile.pushRegister { token, environment, topic }` stores (or replaces) this enrollment's
 *   push address. It writes only the push address file, never the credential store or the device
 *   registry: an address creates no authority and restores none.
 * - `mobile.pushUnregister {}` removes it.
 *
 * Every alert is the one fixed template, {@link MobilePushPayloadSchema}: a localization key,
 * the waiting count as its one argument, a badge, a thread and a category with no actions, and
 * `h`, a random hint id. No run, workflow, host, question, option or artifact text is ever in
 * it. The hint means nothing by itself: a phone opens the app and reads `mobile.attention` with
 * its own credential, which is where the content is.
 */
import { z } from "zod";

export const MOBILE_PUSH_REGISTER_METHOD = "mobile.pushRegister";
export const MOBILE_PUSH_UNREGISTER_METHOD = "mobile.pushUnregister";
/** The device-audience methods that change something: they write the push address file only. */
export const MOBILE_PUSH_METHODS = [MOBILE_PUSH_REGISTER_METHOD, MOBILE_PUSH_UNREGISTER_METHOD] as const;

/** The alert's localization key. The phone's strings file words it; the daemon sends no words. */
export const MOBILE_PUSH_LOC_KEY = "ATTENTION_WAITING";
/** The notification category. It declares no actions, so nothing on a lock screen or Watch can act. */
export const MOBILE_PUSH_CATEGORY = "ORRERY_ATTENTION";
/** Every alert is in one notification thread. */
export const MOBILE_PUSH_THREAD_ID = "attention";
/** Every alert replaces the one before it on the device. */
export const MOBILE_PUSH_COLLAPSE_KEY = "orrery-attention";

/** An APNs device token: hex, as the platform hands it to the app. */
const PushToken = z.string().regex(/^[0-9a-fA-F]{64,200}$/);
/** A bundle id, or a bundle id with a push-type suffix. */
const Topic = z
  .string()
  .regex(/^[A-Za-z0-9-]+(\.[A-Za-z0-9-]+)+$/)
  .max(255);

export const MobilePushEnvironmentSchema = z.enum(["sandbox", "production"]);
export type MobilePushEnvironment = z.infer<typeof MobilePushEnvironmentSchema>;

export const MobilePushRegisterParamsSchema = z
  .object({ token: PushToken, environment: MobilePushEnvironmentSchema, topic: Topic })
  .strict();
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

/**
 * The one payload an alert may carry. Strict at every level: a payload with any other member
 * is refused before it is sent, so a field added by mistake cannot leave the daemon.
 */
export const MobilePushPayloadSchema = z
  .object({
    aps: z
      .object({
        alert: z
          .object({
            "loc-key": z.literal(MOBILE_PUSH_LOC_KEY),
            "loc-args": z.tuple([z.string().regex(/^(0|[1-9][0-9]{0,5})$/)]),
          })
          .strict(),
        badge: z.number().int().min(0).max(999_999),
        "thread-id": z.literal(MOBILE_PUSH_THREAD_ID),
        category: z.literal(MOBILE_PUSH_CATEGORY),
      })
      .strict(),
    h: MobilePushHintSchema,
  })
  .strict();
export type MobilePushPayload = z.infer<typeof MobilePushPayloadSchema>;

/** The fixed payload for `waiting` things waiting and hint `hint`. */
export function mobilePushPayload(waiting: number, hint: string): MobilePushPayload {
  const n = Math.max(0, Math.min(999_999, Math.trunc(waiting)));
  return MobilePushPayloadSchema.parse({
    aps: {
      alert: { "loc-key": MOBILE_PUSH_LOC_KEY, "loc-args": [String(n)] },
      badge: n,
      "thread-id": MOBILE_PUSH_THREAD_ID,
      category: MOBILE_PUSH_CATEGORY,
    },
    h: hint,
  });
}

/**
 * Why the last send to a device did not succeed: the provider asked to slow down
 * (`rate-limited`), failed on its side (`server`), could not be reached (`network`), or said
 * the address is no longer valid (`unregistered`, after which the address is deleted).
 */
export const MobilePushErrorClassSchema = z.enum(["rate-limited", "server", "network", "unregistered"]);
export type MobilePushErrorClass = z.infer<typeof MobilePushErrorClassSchema>;

/**
 * Push health in `devices.list`. `lastAcceptedAt` is when the push provider last accepted an
 * alert for this device: accepted by the provider, which is not delivered to the phone.
 */
export const DevicePushHealthSchema = z.object({
  registered: z.boolean(),
  environment: MobilePushEnvironmentSchema.optional(),
  lastAcceptedAt: z.string().optional(),
  lastErrorClass: MobilePushErrorClassSchema.optional(),
  lastErrorAt: z.string().optional(),
});
export type DevicePushHealth = z.infer<typeof DevicePushHealthSchema>;
