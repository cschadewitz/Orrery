/**
 * The route a call took when the daemon made it on someone's behalf, carried beside the verified
 * actor (who is still the principal answerable for it) on the events, views and audit records the
 * call produced. Identifiers only.
 *
 * - `{ coordinator, action, mandate? }` (#1885, protocol 2.85): an approved coordinator action; the
 *   actor is the person who approved it.
 * - `{ hook, delivery }` (#1943, protocol 2.135; experimental flag `hooks`): an `orrery` hook's call;
 *   the actor is the principal that trusted the hook. `hook` is the hook's reference and `delivery`
 *   the delivery's id, the same on every attempt.
 */
import { z } from "zod";
import { CoordinatorViaSchema, type CoordinatorVia } from "./coordinator.js";

/** A hook's call (#1943): the hook's reference and the delivery it was made for. */
export const HookViaSchema = z.strictObject({
  hook: z
    .string()
    .max(512)
    .regex(/^(?:daemon|workflow|node)(?:\/[A-Za-z0-9_-]+){1,3}$/, "a hook reference"),
  delivery: z.string().regex(/^hd_[0-9A-HJKMNP-TV-Z]{26}$/, "a hook delivery id"),
});
export type HookVia = z.infer<typeof HookViaSchema>;

/** Either route. A reader tells them apart by `isHookVia`. */
export const ActorViaSchema = z.union([HookViaSchema, CoordinatorViaSchema]);
export type ActorVia = CoordinatorVia | HookVia;

/** Whether `via` is a hook's. */
export function isHookVia(via: ActorVia | undefined): via is HookVia {
  return via !== undefined && "hook" in via;
}

/** Whether `via` is a coordinator action's. */
export function isCoordinatorVia(via: ActorVia | undefined): via is CoordinatorVia {
  return via !== undefined && "coordinator" in via;
}
