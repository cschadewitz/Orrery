/**
 * Fixture playback (#2009): a `DashboardClient` that answers from the canned packets in
 * `packages/protocol/fixtures/dashboard-v1/`, for `pnpm --filter @orrery/dashboard dev:fixtures`
 * and the tests. It exists only in the dev server's `fixtures` mode: a build resolves the fixture
 * module to `null` (vite.config.ts), so none of this data reaches the embedded page.
 *
 * Any non-empty credential signs in; nothing is checked or kept. `?case=<id>` (repeatable) plays a
 * named case from `cases.json` over its base packet, so every section state can be looked at:
 * `/dashboard/?case=runs-forbidden&case=session-scoped`.
 */
import type { Answer, DashboardClient, WhoAmI } from "./client.js";
import { OVERVIEW_METHOD, SESSION_METHOD } from "./contract.js";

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
    },
    call: async (method) => {
      if (!signedIn) return { ok: false, kind: "signed-out" };
      if (method === SESSION_METHOD) return { ok: true, value: packet("session") };
      if (method === OVERVIEW_METHOD) return { ok: true, value: packet("overview") };
      return { ok: false, kind: "refused", code: "METHOD_NOT_FOUND" };
    },
  };
}
