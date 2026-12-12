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
 * Approve-in-app sign-in (#2018, protocol 2.156) adds `dashboard.signin.pending` (`config.read`),
 * `dashboard.signin.deny` (`config.write`, audited) and `dashboard.signin.approve`
 * (`permissions.grant` and `config.write`, audited), over the table of waiting browsers
 * (`signin.ts`). All three exist only where the daemon writes, because an approval issues a
 * credential; none is in the browser allowlist.
 *
 * An approval hands authority to a browser, so it is not an ordinary configuration write:
 * `signInIssuer` decides who may make one, from the approver's credential as the file holds it
 * now, before the code is looked at and again inside the transaction that mints the credential,
 * under the credentials lock after the file is reloaded.
 *
 * What they show of a session is its public id (`DashboardSession.id`), never the cookie or its
 * hash: the table keys sessions by the hash, and the public id is drawn apart from both.
 */
import { randomBytes } from "node:crypto";
import {
  DASHBOARD_SIGNIN_APPROVE_METHOD,
  DASHBOARD_SIGNIN_CREDENTIAL_MAX_TTL_MS,
  DASHBOARD_SIGNIN_CREDENTIAL_TTL_MS,
  DASHBOARD_SIGNIN_DENY_METHOD,
  DASHBOARD_SIGNIN_PENDING_METHOD,
  DashboardSignInApproveParamsSchema,
  DashboardSignInDenyParamsSchema,
  DashboardSignInPendingParamsSchema,
  formatSignInCode,
  ProtocolFault,
  type DashboardSignInApproveParams,
  type DashboardSignInApproveResult,
  type DashboardSignInDenyResult,
  type DashboardSignInPendingResult,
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
import type { CredentialStore, HeldCredentials } from "../auth/credentials.js";
import { authForbidden, authInvalid, authRequired } from "../auth/errors.js";
import { principalOf, type Authorizer, type RequestMeta } from "../auth/guard.js";
import { holds, isUnrestricted, PRESETS, type Permission } from "../auth/principal.js";
import type { MethodContext, MethodTable } from "../methods.js";
import type { DashboardEventStreams } from "./events.js";
import { DASHBOARD_LISTENERS, type DashboardMount } from "./options.js";
import type { DashboardSession, DashboardSessions } from "./sessions.js";
import type { DashboardSignIns } from "./signin.js";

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
  /**
   * The browsers waiting for approval (#2018), where a listener carries the dashboard and the
   * daemon writes. Absent or `undefined`: nothing waits, and nothing can be approved.
   */
  readonly signIns?: (() => DashboardSignIns | undefined) | undefined;
  /** The clock an approval's credential expiry is measured on. */
  readonly now?: (() => number) | undefined;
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

/** The waiting sign-in requests (#2018): code, listener, client address, times. */
export function dashboardSignInPending(source: DashboardOwnerSource): DashboardSignInPendingResult {
  const table = source.signIns?.();
  return {
    requests: (table?.waiting() ?? []).map((request) => ({
      code: formatSignInCode(request.code),
      listener: request.listener,
      ...(request.remote ? { remote: request.remote } : {}),
      createdAt: iso(request.createdAt),
      expiresAt: iso(request.expiresAt),
    })),
  };
}

/** A principal that names one browser: its listener and 48 random bits. Never the code. */
function browserPrincipal(listener: string): string {
  return `browser-${listener}-${randomBytes(6)
    .toString("base64url")
    .replace(/[^A-Za-z0-9]/g, "x")}`;
}

/** Who is approving: the principal and the credential the call was authenticated with. */
export interface SignInApprover {
  readonly principalId: string;
  readonly credentialId: string;
}

/**
 * The grant an approval needs beyond `config.write`: `permissions.grant`, the grant that already
 * confers standing authority (an `always` answer, a saved judged rule) and that only the owner
 * preset holds. A credential issued with `--permission config.read --permission config.write`
 * (the zero-touch setup's) or from any bounded preset lacks it.
 */
export const DASHBOARD_SIGNIN_ISSUER_PERMISSION: Permission = "permissions.grant";

/**
 * Whether `approver` may issue a `preset` credential now, read from its credential as `credentials`
 * holds it at this moment (so one revoked, expired or narrowed since the call began is refused),
 * and the end the issued credential may not outlive. `credentials` is the store, or the records
 * an issuing transaction reloaded under the lock (`CredentialStore.issue`'s guard). The rule:
 *
 * - it holds `permissions.grant` and `config.write`;
 * - its scope is unrestricted (no workflow, run or plan restriction), since every preset an
 *   approval issues is workspace-wide;
 * - it holds every permission the issued preset grants: an approval never hands out a grant the
 *   approver lacks;
 * - the issued credential ends no later than the approver's own (`approverEnd`).
 *
 * Throws `AUTH_INVALID` when the credential no longer authenticates and `AUTH_FORBIDDEN` when it
 * does not meet the rule.
 */
export function signInIssuer(
  source: { readonly credentials: HeldCredentials },
  approver: SignInApprover,
  preset: keyof typeof PRESETS,
): { approverEnd?: number } {
  const current = source.credentials.current(approver.credentialId);
  if (!current.ok) throw authInvalid();
  const principal = current.principal;
  if (principal.id !== approver.principalId || principal.credentialId !== approver.credentialId) throw authForbidden();
  const needed: readonly Permission[] = [
    DASHBOARD_SIGNIN_ISSUER_PERMISSION,
    "config.write",
    ...PRESETS[preset].permissions,
  ];
  if (!isUnrestricted(principal.scope) || needed.some((permission) => !holds(principal, permission)))
    throw authForbidden();
  return principal.expiresAt !== undefined ? { approverEnd: Date.parse(principal.expiresAt) } : {};
}

/** The approver of a call, as the guard bound it. Only a credential may approve. */
function approverOf(ctx: MethodContext): SignInApprover {
  const principal = principalOf(ctx)?.principal;
  if (!principal?.credentialId) throw authRequired();
  return { principalId: principal.id, credentialId: principal.credentialId };
}

/**
 * Approve the waiting request `code` names (#2018): issue a fresh read-only credential for a
 * principal that names the browser, discard its token at once, and bind the credential to the
 * request, which the browser holding its pre-session cookie claims as a session. The answer and
 * the audit record carry the credential id only.
 *
 * `approver` must meet `signInIssuer` before the code is looked at (so a refused approver touches
 * no request and learns nothing of the codes) and again inside the issuing transaction, after it
 * has the credentials lock and has reloaded the file and before anything is written, where the
 * issued expiry is also clamped to the approver's: an approver revoked, narrowed or shortened
 * while the issue waited for the lock is judged as it is then. Refused there, nothing is written
 * and the request waits again.
 */
export async function dashboardSignInApprove(
  source: DashboardOwnerSource,
  params: DashboardSignInApproveParams,
  approver: SignInApprover,
): Promise<DashboardSignInApproveResult> {
  const now = (source.now ?? Date.now)();
  // The end is checked before the code, so a mistyped date is not a wrong answer.
  let expiresAt = now + DASHBOARD_SIGNIN_CREDENTIAL_TTL_MS;
  if (params.expiresAt !== undefined) {
    expiresAt = Date.parse(params.expiresAt);
    if (!(expiresAt > now + 60_000) || expiresAt > now + DASHBOARD_SIGNIN_CREDENTIAL_MAX_TTL_MS)
      throw new ProtocolFault("PROTOCOL_MESSAGE", "expiresAt must be at least a minute and at most 30 days away");
  }
  const preset = params.preset ?? "dashboard";
  signInIssuer(source, approver, preset);
  const table = source.signIns?.();
  const request = table?.answer(params.code, true);
  if (!table || !request) return { approved: false };
  let credentialId: string;
  let principal: string;
  try {
    principal = browserPrincipal(request.listener);
    // The token is dropped here: nothing holds it after this statement.
    const { credential } = await source.credentials.issue(
      {
        principal,
        label:
          `dashboard sign-in approved for a browser on ${request.listener}${request.remote ? ` from ${request.remote}` : ""}`.slice(
            0,
            200,
          ),
        preset,
        expiresAt: new Date(expiresAt),
      },
      // Rechecked in the issuing transaction, after the code matched: the approver's credential
      // as the reloaded file holds it, and the issued end no later than its own.
      (held, opts) => {
        const { approverEnd } = signInIssuer({ credentials: held }, approver, preset);
        return approverEnd !== undefined && approverEnd < expiresAt
          ? { ...opts, expiresAt: new Date(approverEnd) }
          : opts;
      },
    );
    credentialId = credential.id;
    expiresAt = Date.parse(credential.expiresAt!);
  } catch (e) {
    table.failed(request);
    throw e;
  }
  if (!table.approved(request, credentialId)) {
    // The request ended while the credential was issued: nothing may hold it.
    await source.credentials.revoke(credentialId);
    return { approved: false };
  }
  return { approved: true, credentialId, principal, preset, expiresAt: iso(expiresAt) };
}

/** Deny the waiting request `code` names (#2018): its browser's next wait is refused. */
export function dashboardSignInDeny(source: DashboardOwnerSource, code: string): DashboardSignInDenyResult {
  const table = source.signIns?.();
  return { denied: Boolean(table?.answer(code, false)) };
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
          // Approve-in-app sign-in (#2018): an approval issues a credential, so all three exist
          // only where the daemon writes.
          [DASHBOARD_SIGNIN_PENDING_METHOD]: {
            params: DashboardSignInPendingParamsSchema,
            handle: () => dashboardSignInPending(source),
          },
          [DASHBOARD_SIGNIN_APPROVE_METHOD]: {
            params: DashboardSignInApproveParamsSchema,
            handle: (params: DashboardSignInApproveParams, ctx: MethodContext) =>
              dashboardSignInApprove(source, params, approverOf(ctx)),
          },
          [DASHBOARD_SIGNIN_DENY_METHOD]: {
            params: DashboardSignInDenyParamsSchema,
            handle: (params: { code: string }) => dashboardSignInDeny(source, params.code),
          },
        }
      : {}),
  };
}
