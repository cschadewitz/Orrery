/**
 * `orrery dashboard status` (#2010): whether a daemon in this workspace serves the dashboard, each
 * listener that carries it and its address (with the local network listener's certificate
 * fingerprint, #2015), and the daemon's role. It reads the status file
 * `serve --dashboard` keeps beside the credentials and asks the daemon itself for its role with
 * `dashboard.session` over loopback, under the local client credential. It prints no credential.
 */
import { resolve } from "node:path";
import { OrreryError } from "@orrery/core";
import { DASHBOARD_SESSION_METHOD } from "@orrery/protocol";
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
  let role: string | undefined;
  try {
    role = roleOf(await call(ctx, record.daemonUrl, DASHBOARD_SESSION_METHOD, {}));
  } catch {
    role = undefined;
  }
  return { on: true, listeners: record.listeners, role, pid: record.pid, startedAt: record.startedAt };
}

export async function dashboardCommand(ctx: CommandContext): Promise<number> {
  const [sub = "status", ...extra] = ctx.positionals;
  if (sub !== "status" || extra.length) throw new OrreryError("CONFIG_INVALID", "dashboard expects status");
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
  return 0;
}
