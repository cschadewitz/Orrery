/**
 * The owner's dashboard methods (#2017, protocol 2.155): `dashboard.status`,
 * `dashboard.sessions.list` and `dashboard.sessions.revoke`.
 *
 * They are ordinary guarded methods of the daemon's table: `OPERATIONS` puts the first two under
 * `config.read` and the revoke under `config.write`, audited as a mutation, so a `viewer` or
 * `dashboard` credential cannot call any of them. They are not in the browser allowlist
 * (`methods.ts`), so a browser session cannot call them whatever its credential holds. The revoke
 * is installed only on a daemon that writes (not `--read-only`), like every other write.
 *
 * What they show of a session is its public id (`DashboardSession.id`), never the cookie or its
 * hash: the table keys sessions by the hash, and the public id is drawn apart from both.
 */
import {
  DashboardSessionsListParamsSchema,
  DashboardSessionsRevokeParamsSchema,
  DashboardStatusParamsSchema,
  DASHBOARD_SESSIONS_LIST_METHOD,
  DASHBOARD_SESSIONS_REVOKE_METHOD,
  DASHBOARD_STATUS_METHOD,
  type DashboardFleetMember,
  type DashboardSessionRow,
  type DashboardSessionsListResult,
  type DashboardSessionsRevokeResult,
  type DashboardStatusListener,
  type DashboardStatusResult,
} from "@orrery/protocol";
import type { CredentialStore } from "../auth/credentials.js";
import type { Authorizer, RequestMeta } from "../auth/guard.js";
import type { MethodTable } from "../methods.js";
import type { DashboardEventStreams } from "./events.js";
import { DASHBOARD_LISTENERS, type DashboardMount } from "./options.js";
import type { DashboardSession, DashboardSessions } from "./sessions.js";

/** What the owner methods read of the daemon they run in. */
export interface DashboardOwnerSource {
  /** The mounted dashboard; `undefined` when no listener carries it. */
  readonly mount: DashboardMount | undefined;
  /** The live session table and event streams, where a listener carries the dashboard. */
  readonly sessions: () => { sessions: DashboardSessions; streams?: DashboardEventStreams | undefined } | undefined;
  /** The main listener's URL (`http://127.0.0.1:6722`) once it listens. */
  readonly mainUrl: () => string | undefined;
  /** The local network listener's URL and certificate fingerprint once it listens (#2015). */
  readonly lan?: (() => { url: string; fingerprint: string } | undefined) | undefined;
  /** A hub's members as it last read them; absent on a standalone daemon. */
  readonly members?: (() => readonly DashboardFleetMember[]) | undefined;
  readonly credentials: CredentialStore;
  readonly authorizer: Authorizer;
  /** The most sessions the daemon holds. */
  readonly maxSessions: number;
}

const iso = (ms: number): string => new Date(ms).toISOString();

/** The meta a session's own audit record carries: its listener's transport and its client. */
const sessionMeta = (session: DashboardSession): RequestMeta => ({ transport: "dashboard", remote: session.remote });

/** Each listener that carries the dashboard, in a fixed order, with where to open it. */
function listenersOf(source: DashboardOwnerSource): DashboardStatusListener[] {
  const mount = source.mount;
  if (!mount) return [];
  const out: DashboardStatusListener[] = [];
  for (const name of DASHBOARD_LISTENERS) {
    if (!mount.listeners.has(name)) continue;
    if (name === "lan") {
      const lan = source.lan?.();
      if (lan) out.push({ name, url: lan.url, fingerprint: lan.fingerprint });
      continue;
    }
    const origin = name === "main" ? source.mainUrl() : mount.ingressOrigin;
    if (origin) out.push({ name, url: `${origin.replace(/\/$/, "")}/dashboard/` });
  }
  return out;
}

/**
 * The live sessions, each with its credential read again now. A session whose credential was
 * revoked, expired or is gone ends here, with its `session.closed` record, as on its next
 * request, so the owner never sees a session that could not make one.
 */
function liveSessions(source: DashboardOwnerSource): { session: DashboardSession; streams: number }[] {
  const held = source.sessions();
  if (!held) return [];
  const out: { session: DashboardSession; streams: number }[] = [];
  for (const session of held.sessions.list()) {
    const check = source.credentials.current(session.credentialId);
    if (!check.ok) {
      end(source, held, session, `credential-${check.reason}`);
      continue;
    }
    out.push({ session, streams: held.streams?.count(session) ?? 0 });
  }
  return out;
}

/** End `session`, already out of the table or about to be: audit it and close its streams. */
function end(
  source: DashboardOwnerSource,
  held: { sessions: DashboardSessions; streams?: DashboardEventStreams | undefined },
  session: DashboardSession,
  why: string,
): void {
  held.sessions.revoke(session.id);
  source.authorizer.dashboardSession(
    "session.closed",
    { id: session.principal, credentialId: session.credentialId },
    sessionMeta(session),
    session.listener,
    why,
    session.id,
  );
  held.streams?.endSession(session);
}

function row(source: DashboardOwnerSource, session: DashboardSession, streams: number): DashboardSessionRow {
  const held = source.sessions()!;
  return {
    id: session.id,
    credentialId: session.credentialId,
    principal: session.principal,
    listener: session.listener,
    ...(session.remote ? { remote: session.remote } : {}),
    createdAt: iso(session.createdAt),
    lastSeenAt: iso(session.lastUsedAt),
    idleExpiresAt: iso(held.sessions.idleEnd(session)),
    expiresAt: iso(session.expiresAt),
    streams,
  };
}

export function dashboardStatus(source: DashboardOwnerSource): DashboardStatusResult {
  const listeners = listenersOf(source);
  const members = source.members?.() ?? [];
  return {
    served: listeners.length > 0,
    listeners,
    role: source.members ? "hub" : "standalone",
    sessions: { open: liveSessions(source).length, max: source.maxSessions },
    members: members.map((member) => ({
      id: member.id,
      ...(member.name ? { name: member.name } : {}),
      link: member.link,
      state: member.state,
      ...(member.reason ? { reason: member.reason } : {}),
      ...(member.lastHeardAt ? { lastHeardAt: member.lastHeardAt } : {}),
    })),
  };
}

export function dashboardSessionsList(source: DashboardOwnerSource): DashboardSessionsListResult {
  return { sessions: liveSessions(source).map(({ session, streams }) => row(source, session, streams)) };
}

/**
 * End the session `id` names: its next request is refused (the table no longer holds its cookie)
 * and its event streams end now. The credential is not touched. A read the session had in flight
 * is withheld, because the rpc route reads the session again before it answers.
 */
export function dashboardSessionsRevoke(source: DashboardOwnerSource, id: string): DashboardSessionsRevokeResult {
  const held = source.sessions();
  const session = held?.sessions.list().find((candidate) => candidate.id === id);
  if (!held || !session) return { id, revoked: false };
  end(source, held, session, "revoked");
  return { id, revoked: true };
}

/** The three methods over `source`; the revoke only where the daemon writes. */
export function dashboardOwnerMethods(source: DashboardOwnerSource, writes: boolean): MethodTable {
  return {
    [DASHBOARD_STATUS_METHOD]: {
      params: DashboardStatusParamsSchema,
      handle: () => dashboardStatus(source),
    },
    [DASHBOARD_SESSIONS_LIST_METHOD]: {
      params: DashboardSessionsListParamsSchema,
      handle: () => dashboardSessionsList(source),
    },
    ...(writes
      ? {
          [DASHBOARD_SESSIONS_REVOKE_METHOD]: {
            params: DashboardSessionsRevokeParamsSchema,
            handle: (params: { id: string }) => dashboardSessionsRevoke(source, params.id),
          },
        }
      : {}),
  };
}
