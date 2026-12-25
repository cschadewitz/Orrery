/**
 * A call that names the connection its screen was opened on (#2446, review of #2591): refused
 * before a client is selected unless that is exactly the connection of the moment.
 *
 * `callInConnection` already refuses a call from an earlier target epoch. That is not enough for a
 * sheet that writes twice, the configuration's folder and then a draft: the window can be told of
 * another daemon between the two, and the app's grant can change without the epoch moving. So the
 * sheet sends the binding its offer was read under (`../ui-connection-binding.ts`: the target
 * epoch, the grant and the daemon's identity) with every call, and `handle` in `index.ts` checks
 * it here in the same turn as the call is made, so nothing can switch between.
 *
 * `expected` travels beside the params, never in them: a daemon's params are strict. A call that
 * names no connection is not checked here; one that names anything else than the current one,
 * malformed or read without a grant, is refused.
 */
import { DaemonClientError } from "../client/daemon-client.js";
import { uiConnectionBinding } from "../ui-connection-binding.js";
import { UI_BINDING_STALE, type UiConnectionFacts } from "./ui-binding.js";

export function assertExpectedConnection(connection: () => UiConnectionFacts, expected: unknown): void {
  if (expected === undefined) return;
  const { epoch, authority, identity } = connection();
  const now = uiConnectionBinding(epoch, authority, identity);
  if (now !== undefined && expected === now) return;
  throw new DaemonClientError({
    code: UI_BINDING_STALE,
    message: "The daemon or your access to it changed since this was opened, so this was not sent.",
  });
}
