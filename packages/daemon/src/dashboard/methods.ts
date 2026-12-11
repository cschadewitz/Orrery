/**
 * The read-only clamp (#2006): the only methods `POST /dashboard/api/rpc` dispatches.
 *
 * A browser session reaches the daemon's guarded method table through this list and nothing
 * else, so it cannot call a mutation whatever its credential holds. The list is fixed in code;
 * no option widens it. Every other entry of `OPERATIONS` is refused with `AUTH_FORBIDDEN` before
 * its params are read, and the refusal is audited.
 *
 * It is `@orrery/protocol`'s own `DASHBOARD_METHODS` (#2004, protocol 2.150): today
 * `dashboard.session` and `dashboard.overview`, the read facade's methods (`facade.ts`). Both
 * are reads; any method added to that contract must stay one. With the `daemon-dashboard` flag
 * off the facade is not mounted, and the guard refuses them like any operation the table lacks.
 */
import { DASHBOARD_METHODS as CONTRACT_METHODS } from "@orrery/protocol";

/** The methods a dashboard session may call: the dashboard contract's, and no other. */
export const DASHBOARD_METHODS: readonly string[] = Object.freeze([...CONTRACT_METHODS]);

/** Whether `method` is one a dashboard session may call. */
export function isDashboardMethod(method: string): boolean {
  return DASHBOARD_METHODS.includes(method);
}
