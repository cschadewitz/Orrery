/**
 * The read-only clamp (#2006): the only methods `POST /dashboard/api/rpc` dispatches.
 *
 * A browser session reaches the daemon's guarded method table through this list and nothing
 * else, so it cannot call a mutation whatever its credential holds. The list is fixed in code;
 * no option widens it. Every other entry of `OPERATIONS` is refused with `AUTH_FORBIDDEN` before
 * its params are read, and the refusal is audited.
 *
 * It is an explicit subset of `@orrery/protocol`'s `DASHBOARD_METHODS`: `dashboard.session` and
 * `dashboard.overview` (#2004, protocol 2.92), and `dashboard.runs`, `dashboard.run`,
 * `dashboard.attention` and `dashboard.agents` (#2005, protocol 2.93, opened to a browser for the
 * screens of #2009), and `dashboard.fleet` (#2012, protocol 2.96, opened to a browser for the
 * Fleet screen of #2013), and `dashboard.files` (#2547, protocol 2.197, opened to a browser with the
 * route that serves the bytes, both only while the `remote-files` flag is on: `routes.ts` refuses
 * it like any other method otherwise), the read facade's methods (`facade.ts`). Each is a read made as the
 * session's principal under its own grants and the per-session read limit. The four row reads
 * also take `daemon` from a browser session (protocol 2.97): the hub relays that one read to
 * that member under the same clamps a bearer caller gets, and a session whose scope on the hub is
 * restricted gets every member `forbidden` without any member being asked (`relayed` in
 * `facade.ts`). It is written out here, not copied from the contract, so adding a method to the protocol does not
 * expose it to a browser session: that takes a separately reviewed change to this list. Each
 * entry must be a contract method, checked by the type and again when this module loads. With
 * the `daemon-dashboard` flag off the facade is not mounted, and the guard refuses them like any
 * operation the table lacks.
 */
import {
  DASHBOARD_METHODS as CONTRACT_METHODS,
  type DashboardCollection,
  type DashboardMethod,
} from "@orrery/protocol";

/**
 * Throws unless every entry of `methods` is in `contract`. Run once at module load, so a list
 * that names a method the protocol lacks stops the daemon from starting.
 */
export function assertContractSubset(methods: readonly string[], contract: readonly string[]): void {
  for (const method of methods) {
    if (!contract.includes(method)) {
      throw new Error(`dashboard browser method ${method} is not in the protocol's DASHBOARD_METHODS`);
    }
  }
}

/** The methods a dashboard session may call: these eight contract reads, and no other. */
export const DASHBOARD_METHODS: readonly DashboardMethod[] = Object.freeze([
  "dashboard.session",
  "dashboard.overview",
  "dashboard.runs",
  "dashboard.run",
  "dashboard.attention",
  "dashboard.agents",
  "dashboard.fleet",
  "dashboard.files",
] as const satisfies readonly DashboardMethod[]);

assertContractSubset(DASHBOARD_METHODS, CONTRACT_METHODS);

/** Whether `method` is one a dashboard session may call. */
export function isDashboardMethod(method: string): boolean {
  return (DASHBOARD_METHODS as readonly string[]).includes(method);
}

/**
 * The read each collection of a `dashboard.invalidated` is reread with: the contract's own table
 * (`DASHBOARD_COLLECTIONS`). `fleet` is reread with `dashboard.fleet`, which only a hub answers
 * (#2012); a standalone daemon never announces it (`invalidations.ts`).
 */
export const DASHBOARD_COLLECTION_READS = Object.freeze({
  session: "dashboard.session",
  overview: "dashboard.overview",
  runs: "dashboard.runs",
  attention: "dashboard.attention",
  agents: "dashboard.agents",
  fleet: "dashboard.fleet",
} as const satisfies Partial<Record<DashboardCollection, DashboardMethod>>);

/** The collections a caller that may call only `methods` can reread, in the table's order. */
export function collectionsReadBy(methods: readonly string[]): readonly DashboardCollection[] {
  const collections = Object.keys(DASHBOARD_COLLECTION_READS) as (keyof typeof DASHBOARD_COLLECTION_READS)[];
  return Object.freeze(collections.filter((collection) => methods.includes(DASHBOARD_COLLECTION_READS[collection])));
}

/**
 * The collections a dashboard session's event stream names (#2007): the ones the session can
 * reread through the list above: `session`, `overview`, `runs`, `attention`, `agents` and `fleet`.
 * It is derived from that list and from nothing else. An invalidation is a disclosure of its own,
 * even of a name or an id, so a collection whose read a browser cannot call is not announced to
 * one: a collection reaches the stream only through the same separately reviewed change to
 * `DASHBOARD_METHODS` that opens its read. `fleet` is sent only on a hub, and only to a session
 * whose scope there is unrestricted, when what it sees of a member moved (`invalidations.ts`).
 */
export const DASHBOARD_SESSION_COLLECTIONS: readonly DashboardCollection[] = collectionsReadBy(DASHBOARD_METHODS);
