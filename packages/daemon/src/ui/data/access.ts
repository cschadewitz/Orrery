/**
 * Calling the daemon as the viewer, from inside the viewer's own call (#1968).
 *
 * A view's data is read through the same guarded method table every client call goes through,
 * with the caller's own principal: the operation check, the run and plan scopes and the list
 * filters are then exactly a direct call's, and nothing a spec says can widen them. This is the
 * small internal path beside the transports that makes that possible.
 *
 * Each read starts where a transport starts: the daemon's base context, bound to the principal.
 * Nothing the guard installed for the outer call (its list scope, its read scope) is carried
 * into the inner one; the guard installs its own again. The principal is not the one the outer
 * call was admitted with but that credential read again, so a credential revoked, expired or
 * narrowed while a view is being answered stops reading at the next binding.
 */
import { OrreryError, type MutationActor } from "@orrery/core";
import type { Authorizer, Principal } from "../../auth/index.js";
import { authForbidden, authRequired, principalOf, bindPrincipal } from "../../auth/index.js";
import type { MethodContext, MethodTable } from "../../methods.js";
import type { UiDataInvoke } from "./types.js";

/** One caller of `ui.data.query`, for the length of that call. */
export interface UiDataViewer {
  /** Who is looking: the owner a view must have, and the key of the rate limit. */
  readonly principalId: string;
  /** The same, as the view service takes its caller: from the credential, never from params. */
  readonly actor: MutationActor;
  /** Call a daemon method through the guarded table as this principal, as it stands now. */
  readonly invoke: UiDataInvoke;
  /** Whether this principal may call `method` at all, as the guard decides it. Reads nothing. */
  permitted(method: string): boolean;
  /**
   * The caller's authority, read again: throws when the credential stopped being valid, names
   * another principal, or may no longer call `method`.
   */
  recheck(method: string): void;
}

export interface UiDataAccess {
  /** The viewer behind an invocation. Throws `AUTH_REQUIRED` when it carries no principal. */
  viewer(invocation: MethodContext): UiDataViewer;
}

export interface UiDataAccessOptions {
  /** The context the transports bind a principal to: the daemon's own, with no caller in it. */
  readonly base: MethodContext;
  /** The guarded table, read at each call: it is built after the context that holds this. */
  readonly methods: () => MethodTable;
  readonly authorizer: Pick<Authorizer, "checkOperation" | "permittedMethods">;
  /**
   * The principal's credential as it stands now. It throws when the credential is no longer
   * valid. A daemon with no credentials (a loopback daemon without authentication) answers the
   * principal it was given.
   */
  readonly current: (principal: Principal) => Principal;
}

export function uiDataAccess(options: UiDataAccessOptions): UiDataAccess {
  return {
    viewer(invocation) {
      const bound = principalOf(invocation);
      if (!bound) throw authRequired();
      const { principal: admitted, meta } = bound;
      const latest = (): Principal => {
        const now = options.current(admitted);
        // A credential id that came to name somebody else is not this caller any more.
        if (now.id !== admitted.id || now.credentialId !== admitted.credentialId) throw authForbidden();
        return now;
      };
      return {
        principalId: admitted.id,
        actor: { principalId: admitted.id, ...(admitted.credentialId ? { credentialId: admitted.credentialId } : {}) },
        invoke: async (name, params) => {
          const principal = latest();
          const method = options.methods()[name];
          // Refused and audited exactly as the transport refuses it, before the params are read.
          options.authorizer.checkOperation(principal, name, method !== undefined, meta);
          // A method this daemon does not mount (no plan service, a read-only build): the
          // binding is unavailable, which is not the caller's doing.
          if (!method) throw new OrreryError("NOT_SUPPORTED", `This daemon does not answer ${name}`);
          return method.handle(method.params.parse(params), bindPrincipal(options.base, principal, meta));
        },
        permitted: (method) => options.authorizer.permittedMethods(latest(), [method]).length === 1,
        recheck: (method) => options.authorizer.checkOperation(latest(), method, true, meta),
      };
    },
  };
}
