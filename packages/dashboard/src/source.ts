/**
 * Where the dashboard's data comes from (#2008): the daemon that served the page, or, in the dev
 * server's `fixtures` mode, the canned packets in `packages/protocol/fixtures/dashboard-v1/`.
 * The screens (#2009) read through this; the shell only says which it is.
 */
export type DashboardSource =
  { readonly kind: "daemon" } | { readonly kind: "fixtures"; readonly packets: Readonly<Record<string, unknown>> };

/** The source for a page given the fixture module's value (`null` outside fixture playback). */
export function dashboardSource(fixtures: Readonly<Record<string, unknown>> | null): DashboardSource {
  return fixtures ? { kind: "fixtures", packets: fixtures } : { kind: "daemon" };
}
