/**
 * Who is making a `ui.*` call, as the daemon verified it (ADR 0016, "Authority").
 *
 * Everything here is read from the binding the guard made for the invocation: the principal the
 * transport authenticated, the credential it came through, the grants that credential holds now,
 * and the route the call arrived by. That binding lives where no request can reach it
 * (`bindPrincipal`), so nothing a caller sends decides any of this: no params name an author, a
 * surface, a route or a thread.
 *
 * Two authorities:
 * - `owner`: the credential holds `ui.manage` and the call came from the person's own client
 *   (HTTP or a socket). What such a call saves is the person's, and it may keep, switch, pin,
 *   rename and delete.
 * - `proposer`: every other caller: a credential without `ui.manage`, or any call through the
 *   coordinator's gateway, whatever its narrowed principal holds. What it saves is recorded as an
 *   agent's, and the view service refuses it everything but a save.
 */
import type { MutationActor } from "@orrery/core";
import { authRequired } from "../auth/errors.js";
import { principalOf } from "../auth/guard.js";
import { holds } from "../auth/principal.js";
import type { MethodContext } from "../methods.js";

export type UiAuthority = "owner" | "proposer";

/** One verified caller of a `ui.*` method, for the length of that call. */
export interface UiCaller {
  /** The principal a view must belong to, and the credential the call was authenticated with. */
  readonly actor: MutationActor;
  readonly authority: UiAuthority;
}

/** The caller behind an invocation. Throws `AUTH_REQUIRED` when the guard bound no principal. */
export function uiCaller(invocation: MethodContext): UiCaller {
  const bound = principalOf(invocation);
  if (!bound) throw authRequired();
  const { principal, meta } = bound;
  // The coordinator's gateway is never the person, whatever its narrowed principal holds.
  const owner = meta.transport !== "coordinator" && holds(principal, "ui.manage");
  return {
    actor: {
      principalId: principal.id,
      ...(principal.credentialId ? { credentialId: principal.credentialId } : {}),
    },
    authority: owner ? "owner" : "proposer",
  };
}
