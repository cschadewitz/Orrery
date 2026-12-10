/**
 * The read-only clamp (#2006): the only methods `POST /dashboard/api/rpc` dispatches.
 *
 * A browser session reaches the daemon's guarded method table through this list and nothing
 * else, so it cannot call a mutation whatever its credential holds. The list is fixed in code;
 * no option widens it. Every other entry of `OPERATIONS` is refused with `AUTH_FORBIDDEN` before
 * its params are read, and the refusal is audited.
 *
 * PLACEHOLDER until #2004 lands the `dashboard.*` contract (protocol 2.150): these are the two
 * read methods that contract names. Until their `OPERATIONS` rows exist the guard refuses them
 * too (an operation missing from the inventory is refused), so today the route answers no
 * method at all. #2004 replaces this list with its own, which must stay reads only.
 */
export const DASHBOARD_METHODS: readonly string[] = Object.freeze(["dashboard.session", "dashboard.overview"]);

/** Whether `method` is one a dashboard session may call. */
export function isDashboardMethod(method: string): boolean {
  return DASHBOARD_METHODS.includes(method);
}
