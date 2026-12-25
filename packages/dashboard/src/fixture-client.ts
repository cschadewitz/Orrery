/**
 * Fixture playback (#2009): a `DashboardClient` that answers from the canned packets in
 * `packages/protocol/fixtures/dashboard-v1/`, for `pnpm --filter @orrery/dashboard dev:fixtures`
 * and the tests. It exists only in the dev server's `fixtures` mode: a build resolves the fixture
 * module to `null` (vite.config.ts), so none of this data reaches the embedded page.
 *
 * Any non-empty credential signs in; nothing is checked or kept. `?case=<id>` (repeatable) plays a
 * named case from `cases.json` over its base packet, so every section state can be looked at:
 * `/dashboard/?case=runs-forbidden&case=session-scoped`, or on the row screens
 * `/dashboard/runs?case=runs-page-truncated`, `/dashboard/agents?case=agents-list-forbidden`.
 *
 * The Fleet screen shows with `?case=session-hub`, and its member states with the `fleet-*` cases;
 * a read that names a member answers the canonical packet with that member beside it.
 *
 * A run's files show with `?case=session-files`. Their bytes are a route and not a read, so there are
 * none here: a preview says that it could not be reached.
 *
 * `dashboard.runs` keeps the rows of the canonical page whose status the `status` filter names,
 * as the daemon applies it; every other parameter (a cursor, a run id) is not looked at, so a run
 * page always shows the canonical run. There is no event stream: the page reads on its timer.
 */
import type { Answer, DashboardClient, WhoAmI } from "./client.js";
import {
  AGENTS_METHOD,
  ATTENTION_METHOD,
  FILES_METHOD,
  FLEET_METHOD,
  OVERVIEW_METHOD,
  RUN_METHOD,
  RUNS_METHOD,
  SESSION_METHOD,
} from "./contract.js";

/** The packet each method answers with. */
const KINDS: Readonly<Record<string, string>> = {
  [SESSION_METHOD]: "session",
  [OVERVIEW_METHOD]: "overview",
  [RUNS_METHOD]: "runs",
  [RUN_METHOD]: "run",
  [ATTENTION_METHOD]: "attention",
  [AGENTS_METHOD]: "agents",
  [FLEET_METHOD]: "fleet",
  [FILES_METHOD]: "files",
};

export interface FixtureCase {
  readonly id: string;
  readonly base: string;
  readonly changes: readonly { readonly path: string; readonly value?: unknown; readonly remove?: boolean }[];
  readonly decode: "accept" | "reject";
  readonly reason?: string;
  readonly expectation: string;
}

/** A case's packet: a deep copy of its base with its changes applied (fixtures README, "Cases"). */
export function applyCase(packets: Readonly<Record<string, unknown>>, fixture: FixtureCase): unknown {
  const packet = structuredClone(packets[fixture.base]) as Record<string, unknown>;
  for (const change of fixture.changes) {
    const keys = change.path
      .split("/")
      .slice(1)
      .map((key) => key.replace(/~1/g, "/").replace(/~0/g, "~"));
    const last = keys.pop()!;
    let at: Record<string, unknown> = packet;
    for (const key of keys) at = at[key] as Record<string, unknown>;
    if (change.remove) delete at[last];
    else at[last] = structuredClone(change.value);
  }
  return packet;
}

export function fixtureClient(
  fixtures: Readonly<Record<string, unknown>>,
  caseIds: readonly string[] = [],
): DashboardClient {
  const packets = (fixtures["packets.json"] ?? {}) as Record<string, unknown>;
  const cases = ((fixtures["cases.json"] ?? []) as FixtureCase[]).filter((c) => caseIds.includes(c.id));
  const packet = (kind: string): unknown => {
    const chosen = cases.find((c) => c.base === kind);
    return chosen ? applyCase(packets, chosen) : structuredClone(packets[kind]);
  };
  const principal = (): string =>
    String((packets.session as { context?: { principalId?: string } } | undefined)?.context?.principalId ?? "fixture");
  let signedIn = false;
  const me = (): Answer<WhoAmI> => ({ ok: true, value: { principal: principal() } });

  return {
    whoAmI: async () => (signedIn ? me() : { ok: false, kind: "signed-out" }),
    signIn: async (credential) => {
      if (!credential) return { ok: false, kind: "refused", code: "AUTH_INVALID" };
      signedIn = true;
      return me();
    },
    signOut: async () => {
      signedIn = false;
      return { ok: true, value: undefined };
    },
    call: async (method, params) => {
      if (!signedIn) return { ok: false, kind: "signed-out" };
      const kind = KINDS[method];
      if (!kind) return { ok: false, kind: "refused", code: "METHOD_NOT_FOUND" };
      const value = packet(kind) as {
        data?: { runs?: { state?: string; value?: { items?: { status: string }[] } } };
        member?: unknown;
      };
      // A member's rows, as a hub relays them: the canonical packet, said to be that member's.
      if (typeof params.daemon === "string" && value.member === undefined)
        value.member = { id: params.daemon, state: "current", asOf: (value as { asOf?: string }).asOf };
      const status = params.status as readonly string[] | undefined;
      const page = kind === "runs" ? value.data?.runs : undefined;
      if (status && page?.state === "ok" && page.value?.items)
        page.value.items = page.value.items.filter((row) => status.includes(row.status));
      return { ok: true, value };
    },
  };
}
