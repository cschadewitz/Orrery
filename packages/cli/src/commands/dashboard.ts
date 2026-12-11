/**
 * `orrery dashboard status` (#2010): whether a daemon in this workspace serves the dashboard, each
 * listener that carries it and its address (with the local network listener's certificate
 * fingerprint, #2015), and the daemon's role. It reads the status file
 * `serve --dashboard` keeps beside the credentials and asks the daemon itself with
 * `dashboard.status` (#2017, protocol 2.155) over loopback, under the local client credential; a
 * daemon without that method is asked its role with `dashboard.session`. It prints no credential.
 *
 * `orrery dashboard sessions` lists the open browser sessions (`dashboard.sessions.list`) and
 * `orrery dashboard sessions revoke <id>` ends one (`dashboard.sessions.revoke`) without touching
 * the credential it was made from (#2017). A session is named by its public id, never its cookie.
 */
import { resolve } from "node:path";
import { OrreryError } from "@orrery/core";
import {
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
  const { configDir } = await loadConfig(ctx.cwd, ctx.configPath);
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
): Promise<unknown> {
  const result = await call(ctx, await runningDaemon(ctx, alive), method, params);
  if (result === undefined)
    throw new OrreryError(
      "NOT_SUPPORTED",
      `the daemon did not answer ${method} (it needs protocol 2.155 and the daemon-dashboard flag)`,
    );
  return result;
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
  if (sub !== "status" || extra.length) throw new OrreryError("CONFIG_INVALID", "dashboard expects status or sessions");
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
  return 0;
}
