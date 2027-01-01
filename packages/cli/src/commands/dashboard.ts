/**
 * `orrery dashboard status` (#2010): whether a daemon in this workspace serves the dashboard, each
 * listener that carries it and its address (with the local network listener's certificate
 * fingerprint, #2015), and the daemon's role. It reads the status file
 * `serve --dashboard` keeps beside the credentials and asks the daemon itself with
 * `dashboard.status` (#2017, protocol 2.98) over loopback, under the local client credential; a
 * daemon without that method is asked its role with `dashboard.session`. It prints no credential.
 *
 * `orrery dashboard sessions` lists the open browser sessions (`dashboard.sessions.list`) and
 * `orrery dashboard sessions revoke <id>` ends one (`dashboard.sessions.revoke`) without touching
 * the credential it was made from (#2017). A session is named by its public id, never its cookie.
 *
 * Approve-in-app sign-in (#2018, protocol 2.99): `orrery dashboard pending` lists the browsers
 * waiting for approval (`dashboard.signin.pending`), `orrery dashboard approve <code>` approves one
 * (`dashboard.signin.approve`: a fresh read-only credential bound to that browser, whose token
 * nobody sees) and `orrery dashboard deny <code>` refuses one (`dashboard.signin.deny`).
 */
import { resolve } from "node:path";
import { OrreryError } from "@orrery/core";
import {
  DASHBOARD_SIGNIN_APPROVE_METHOD,
  DASHBOARD_SIGNIN_DENY_METHOD,
  DASHBOARD_SIGNIN_PENDING_METHOD,
  DASHBOARD_SIGNIN_PRESETS,
  DashboardSignInApproveResultSchema,
  DashboardSignInCodeSchema,
  DashboardSignInDenyResultSchema,
  DashboardSignInPendingResultSchema,
  formatSignInCode,
  normalizeSignInCode,
  type DashboardSignInApproveResult,
  type DashboardSignInPreset,
  type DashboardSignInRequest,
  DASHBOARD_SESSION_METHOD,
  DASHBOARD_SESSIONS_LIST_METHOD,
  DASHBOARD_SESSIONS_REVOKE_METHOD,
  DASHBOARD_STATUS_METHOD,
  DashboardSessionIdSchema,
  DashboardSessionsListResultSchema,
  DashboardSessionsRevokeResultSchema,
  DashboardStatusResultSchema,
  type DashboardSessionRow,
  type DashboardStatusMember,
} from "@orrery/protocol";
import { loadConfig } from "../bootstrap.js";
import { daemonCall } from "../daemon-client.js";
import { processAlive, readDashboardStatus, type DashboardAddress } from "../dashboard.js";
import type { CommandContext } from "./index.js";

export interface DashboardStatus {
  on: boolean;
  /** Why it is off, when it is. */
  reason?: string | undefined;
  listeners: DashboardAddress[];
  /** `standalone` or `hub`, as the daemon says; `undefined` when it did not answer. */
  role?: string | undefined;
  pid?: number | undefined;
  startedAt?: string | undefined;
  /** Open browser sessions and the most the daemon holds, from `dashboard.status` (#2017). */
  sessions?: { open: number; max: number } | undefined;
  /** A hub's members and how each stands, from `dashboard.status` (#2017). */
  members?: DashboardStatusMember[] | undefined;
  /**
   * Set when the workspace's `dashboard.members` no longer matches the members the running daemon
   * reads (#2331): the daemon reads the list once, when it starts, so a restart applies it.
   */
  restartNeeded?: { configured: string[]; running: string[] } | undefined;
}

/** The configured members against the running ones, when they differ (same ids, same order). */
function pendingMembers(configured: readonly string[], running: readonly string[]) {
  return configured.length === running.length && configured.every((id, i) => id === running[i])
    ? undefined
    : { configured: [...configured], running: [...running] };
}

/** The daemon's role from a `dashboard.session` packet, or `undefined`. */
function roleOf(result: unknown): string | undefined {
  const data = (result as { data?: { role?: unknown } } | undefined)?.data;
  return typeof data?.role === "string" ? data.role : undefined;
}

export async function dashboardStatus(
  ctx: Pick<CommandContext, "cwd" | "configPath">,
  call: typeof daemonCall = daemonCall,
  alive: (pid: number) => boolean = processAlive,
): Promise<DashboardStatus> {
  const { config, configDir } = await loadConfig(ctx.cwd, ctx.configPath);
  const record = readDashboardStatus(resolve(configDir, "auth"));
  if (!record)
    return {
      on: false,
      reason: "no daemon in this workspace was started with 'orrery serve --dashboard'",
      listeners: [],
    };
  if (!alive(record.pid))
    return { on: false, reason: `the daemon that served it (pid ${record.pid}) is no longer running`, listeners: [] };
  const base = { on: true, listeners: record.listeners, pid: record.pid, startedAt: record.startedAt };
  // The daemon's own account (#2017), where it has the method and the credential holds config.read.
  let status: ReturnType<typeof DashboardStatusResultSchema.safeParse> | undefined;
  try {
    status = DashboardStatusResultSchema.safeParse(await call(ctx, record.daemonUrl, DASHBOARD_STATUS_METHOD, {}));
  } catch {
    status = undefined;
  }
  if (status?.success)
    return {
      ...base,
      // What the daemon says it serves now; the file's list where it served none it could name.
      ...(status.data.listeners.length
        ? {
            // Each listener as the daemon serves it now, URL and certificate together: a pin from
            // the file could be one an earlier start served.
            listeners: status.data.listeners.map(({ name, url, fingerprint }) => ({
              listener: name,
              url,
              ...(fingerprint ? { fingerprint } : {}),
            })),
          }
        : {}),
      role: status.data.role,
      sessions: status.data.sessions,
      members: status.data.members,
      restartNeeded: pendingMembers(
        [...new Set(config.dashboard?.members ?? [])],
        status.data.members.map((member) => member.id),
      ),
    };
  let role: string | undefined;
  try {
    role = roleOf(await call(ctx, record.daemonUrl, DASHBOARD_SESSION_METHOD, {}));
  } catch {
    role = undefined;
  }
  return { ...base, role };
}

/** The running dashboard daemon's URL, or why there is none to ask. */
async function runningDaemon(
  ctx: Pick<CommandContext, "cwd" | "configPath">,
  alive: (pid: number) => boolean,
): Promise<string> {
  const { configDir } = await loadConfig(ctx.cwd, ctx.configPath);
  const record = readDashboardStatus(resolve(configDir, "auth"));
  if (!record)
    throw new OrreryError("CONFIG_INVALID", "no daemon in this workspace was started with 'orrery serve --dashboard'");
  if (!alive(record.pid))
    throw new OrreryError(
      "CONFIG_INVALID",
      `the daemon that served the dashboard (pid ${record.pid}) is no longer running`,
    );
  return record.daemonUrl;
}

/** Ask the dashboard daemon `method`; a daemon that did not answer is an error, not an empty list. */
async function ownerCall(
  ctx: Pick<CommandContext, "cwd" | "configPath">,
  method: string,
  params: unknown,
  call: typeof daemonCall,
  alive: (pid: number) => boolean,
  needs = "protocol 2.98 and the daemon-dashboard flag",
): Promise<unknown> {
  const result = await call(ctx, await runningDaemon(ctx, alive), method, params);
  if (result === undefined)
    throw new OrreryError("NOT_SUPPORTED", `the daemon did not answer ${method} (it needs ${needs})`);
  return result;
}

/** What approve-in-app sign-in needs of the daemon. */
const SIGNIN_NEEDS = "protocol 2.99, the daemon-dashboard flag and a daemon that is not --read-only";

/** `dashboard.signin.pending`, read and checked: the browsers waiting for approval (#2018). */
export async function pendingSignIns(
  ctx: Pick<CommandContext, "cwd" | "configPath">,
  call: typeof daemonCall = daemonCall,
  alive: (pid: number) => boolean = processAlive,
): Promise<DashboardSignInRequest[]> {
  const parsed = DashboardSignInPendingResultSchema.safeParse(
    await ownerCall(ctx, DASHBOARD_SIGNIN_PENDING_METHOD, {}, call, alive, SIGNIN_NEEDS),
  );
  if (!parsed.success)
    throw new OrreryError("NOT_SUPPORTED", "the daemon's waiting sign-ins are not a list this CLI reads");
  return parsed.data.requests;
}

function checkedCode(code: string): string {
  if (!DashboardSignInCodeSchema.safeParse(code).success)
    throw new OrreryError("CONFIG_INVALID", "a sign-in code is 8 characters, as the browser shows it (ABCD-EFGH)");
  return code;
}

/** `dashboard.signin.approve` (#2018): the credential issued for the browser, never its token. */
export async function approveSignIn(
  ctx: Pick<CommandContext, "cwd" | "configPath">,
  code: string,
  options: { preset?: DashboardSignInPreset | undefined; expiresAt?: string | undefined } = {},
  call: typeof daemonCall = daemonCall,
  alive: (pid: number) => boolean = processAlive,
): Promise<DashboardSignInApproveResult> {
  const params = {
    code: checkedCode(code),
    ...(options.preset ? { preset: options.preset } : {}),
    ...(options.expiresAt ? { expiresAt: options.expiresAt } : {}),
  };
  const parsed = DashboardSignInApproveResultSchema.safeParse(
    await ownerCall(ctx, DASHBOARD_SIGNIN_APPROVE_METHOD, params, call, alive, SIGNIN_NEEDS),
  );
  if (!parsed.success)
    throw new OrreryError("NOT_SUPPORTED", "the daemon's answer to the approval is not one this CLI reads");
  return parsed.data;
}

/** `dashboard.signin.deny` (#2018): whether a waiting request had that code. */
export async function denySignIn(
  ctx: Pick<CommandContext, "cwd" | "configPath">,
  code: string,
  call: typeof daemonCall = daemonCall,
  alive: (pid: number) => boolean = processAlive,
): Promise<boolean> {
  const parsed = DashboardSignInDenyResultSchema.safeParse(
    await ownerCall(ctx, DASHBOARD_SIGNIN_DENY_METHOD, { code: checkedCode(code) }, call, alive, SIGNIN_NEEDS),
  );
  if (!parsed.success)
    throw new OrreryError("NOT_SUPPORTED", "the daemon's answer to the denial is not one this CLI reads");
  return parsed.data.denied;
}

/** `--expires-at` as an ISO time, if given. */
function expiresFlag(ctx: CommandContext): string | undefined {
  const raw = ctx.flags["expires-at"];
  if (raw === undefined) return undefined;
  const at = typeof raw === "string" ? Date.parse(raw) : NaN;
  if (Number.isNaN(at)) throw new OrreryError("CONFIG_INVALID", "--expires-at must be a date and time");
  return new Date(at).toISOString();
}

async function signInCommand(
  ctx: CommandContext,
  sub: "pending" | "approve" | "deny",
  args: string[],
): Promise<number> {
  if (sub === "pending") {
    if (args.length) throw new OrreryError("CONFIG_INVALID", "dashboard pending expects nothing");
    const requests = await pendingSignIns(ctx);
    if (ctx.flags.json) ctx.out(JSON.stringify(requests, null, 2));
    else if (!requests.length) ctx.out("no browser is waiting to sign in");
    else
      for (const row of requests)
        ctx.out(
          [
            row.code,
            `listener=${row.listener}`,
            `from=${row.remote ?? "-"}`,
            `since=${row.createdAt}`,
            `ends=${row.expiresAt}`,
          ].join(" "),
        );
    return 0;
  }
  const [code, ...extra] = args;
  if (code === undefined || extra.length) throw new OrreryError("CONFIG_INVALID", `dashboard ${sub} expects one code`);
  const normalized = normalizeSignInCode(code);
  const shown = normalized ? formatSignInCode(normalized) : code;
  if (sub === "deny") {
    const denied = await denySignIn(ctx, code);
    if (ctx.flags.json) ctx.out(JSON.stringify({ denied }, null, 2));
    else if (denied) ctx.out(`denied ${shown}`);
    else ctx.err(`no browser is waiting with ${shown}`);
    return denied ? 0 : 1;
  }
  const preset = ctx.flags.preset as string | undefined;
  if (preset !== undefined && !(DASHBOARD_SIGNIN_PRESETS as readonly string[]).includes(preset))
    throw new OrreryError(
      "CONFIG_INVALID",
      `--preset must be one of ${DASHBOARD_SIGNIN_PRESETS.join(", ")} (read only)`,
    );
  const result = await approveSignIn(ctx, code, {
    preset: preset as DashboardSignInPreset | undefined,
    expiresAt: expiresFlag(ctx),
  });
  if (ctx.flags.json) ctx.out(JSON.stringify(result, null, 2));
  else if (result.approved)
    ctx.out(
      `approved ${shown}: credential ${result.credentialId} (${result.principal}, ${result.preset}) until ${result.expiresAt}; revoke it with 'orrery auth revoke ${result.credentialId}'`,
    );
  else ctx.err(`no browser is waiting with ${shown} (three wrong codes void a waiting request)`);
  return result.approved ? 0 : 1;
}

/** `dashboard.sessions.list`, read and checked. */
export async function dashboardSessions(
  ctx: Pick<CommandContext, "cwd" | "configPath">,
  call: typeof daemonCall = daemonCall,
  alive: (pid: number) => boolean = processAlive,
): Promise<DashboardSessionRow[]> {
  const parsed = DashboardSessionsListResultSchema.safeParse(
    await ownerCall(ctx, DASHBOARD_SESSIONS_LIST_METHOD, {}, call, alive),
  );
  if (!parsed.success) throw new OrreryError("NOT_SUPPORTED", "the daemon's session list is not one this CLI reads");
  return parsed.data.sessions;
}

/** `dashboard.sessions.revoke`: whether an open session with that id was ended. */
export async function revokeDashboardSession(
  ctx: Pick<CommandContext, "cwd" | "configPath">,
  id: string,
  call: typeof daemonCall = daemonCall,
  alive: (pid: number) => boolean = processAlive,
): Promise<boolean> {
  if (!DashboardSessionIdSchema.safeParse(id).success)
    throw new OrreryError(
      "CONFIG_INVALID",
      "a dashboard session id is ds_ and 16 characters, as 'orrery dashboard sessions' lists it",
    );
  const parsed = DashboardSessionsRevokeResultSchema.safeParse(
    await ownerCall(ctx, DASHBOARD_SESSIONS_REVOKE_METHOD, { id }, call, alive),
  );
  if (!parsed.success || parsed.data.id !== id)
    throw new OrreryError("NOT_SUPPORTED", "the daemon's answer to the revoke is not one this CLI reads");
  return parsed.data.revoked;
}

/** One session as a line, in the shape `orrery auth list` gives a credential. */
function sessionLine(row: DashboardSessionRow): string {
  return [
    row.id,
    row.principal,
    `credential=${row.credentialId}`,
    `listener=${row.listener}`,
    `from=${row.remote ?? "-"}`,
    `since=${row.createdAt}`,
    `last=${row.lastSeenAt}`,
    `idle-ends=${row.idleExpiresAt}`,
    `ends=${row.expiresAt}`,
    ...(row.streams ? [`streams=${row.streams}`] : []),
  ].join(" ");
}

async function sessionsCommand(ctx: CommandContext, args: string[]): Promise<number> {
  const [sub, id, ...extra] = args;
  if (sub === undefined) {
    const sessions = await dashboardSessions(ctx);
    if (ctx.flags.json) ctx.out(JSON.stringify(sessions, null, 2));
    else if (!sessions.length) ctx.out("no browser sessions are open");
    else for (const row of sessions) ctx.out(sessionLine(row));
    return 0;
  }
  if (sub !== "revoke" || id === undefined || extra.length)
    throw new OrreryError("CONFIG_INVALID", "dashboard sessions expects nothing, or revoke <id>");
  const revoked = await revokeDashboardSession(ctx, id);
  if (ctx.flags.json) ctx.out(JSON.stringify({ id, revoked }, null, 2));
  else if (revoked) ctx.out(`revoked ${id}; its credential still signs in (revoke that with 'orrery auth revoke')`);
  else ctx.err(`no open browser session is ${id}`);
  return revoked ? 0 : 1;
}

export async function dashboardCommand(ctx: CommandContext): Promise<number> {
  const [sub = "status", ...extra] = ctx.positionals;
  if (sub === "sessions") return sessionsCommand(ctx, extra);
  if (sub === "pending" || sub === "approve" || sub === "deny") return signInCommand(ctx, sub, extra);
  if (sub !== "status" || extra.length)
    throw new OrreryError("CONFIG_INVALID", "dashboard expects status, sessions, pending, approve or deny");
  const status = await dashboardStatus(ctx);
  if (ctx.flags.json) {
    ctx.out(JSON.stringify(status, null, 2));
    return 0;
  }
  if (!status.on) {
    ctx.out(`dashboard: off (${status.reason})`);
    return 0;
  }
  ctx.out(`dashboard: on (pid ${status.pid}, since ${status.startedAt})`);
  for (const { listener, url, fingerprint } of status.listeners) {
    ctx.out(`  ${listener.padEnd(16)} ${url}`);
    if (fingerprint) ctx.out(`  ${"".padEnd(16)} certificate SHA-256 ${fingerprint}`);
  }
  ctx.out(`role: ${status.role ?? "unknown (the daemon did not answer dashboard.session)"}`);
  if (status.sessions) ctx.out(`browser sessions: ${status.sessions.open} of ${status.sessions.max}`);
  for (const member of status.members ?? [])
    ctx.out(`  member ${member.id.padEnd(16)} ${member.state}${member.reason ? ` (${member.reason})` : ""}`);
  if (status.restartNeeded) {
    const list = (ids: string[]) => (ids.length ? ids.join(", ") : "none");
    ctx.out(
      `restart needed: dashboard.members lists ${list(status.restartNeeded.configured)}, ` +
        `but this daemon reads ${list(status.restartNeeded.running)}; ` +
        `it reads the list when it starts, so restart 'orrery serve --dashboard' to apply it`,
    );
  }
  return 0;
}
