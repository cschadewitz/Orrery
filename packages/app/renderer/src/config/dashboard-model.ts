/**
 * Settings › Dashboard's arithmetic (#2018): which of the daemon dashboard's owner methods this
 * daemon offers, the words for a listener, what an approval sends, and what a refusal says. Plain
 * functions, so the section only draws.
 */
import {
  DASHBOARD_SESSIONS_LIST_METHOD,
  DASHBOARD_SESSIONS_REVOKE_METHOD,
  DASHBOARD_SIGNIN_APPROVE_METHOD,
  DASHBOARD_SIGNIN_DENY_METHOD,
  DASHBOARD_SIGNIN_PENDING_METHOD,
  DASHBOARD_STATUS_METHOD,
  type DashboardListenerName,
  type DashboardSignInApproveParams,
  type DashboardSignInPreset,
} from "@orrery/protocol";

/** What this daemon lists in `hello.methods`. The row is shown only when it lists `status`. */
export interface DashboardSupport {
  status: boolean;
  sessions: boolean;
  revoke: boolean;
  pending: boolean;
  approve: boolean;
  deny: boolean;
}

export function dashboardSupport(methods: readonly string[] | undefined): DashboardSupport {
  const has = (method: string) => methods?.includes(method) ?? false;
  return {
    status: has(DASHBOARD_STATUS_METHOD),
    sessions: has(DASHBOARD_SESSIONS_LIST_METHOD),
    revoke: has(DASHBOARD_SESSIONS_REVOKE_METHOD),
    pending: has(DASHBOARD_SIGNIN_PENDING_METHOD),
    approve: has(DASHBOARD_SIGNIN_APPROVE_METHOD),
    deny: has(DASHBOARD_SIGNIN_DENY_METHOD),
  };
}

/** Where a request or session arrived, in words. */
export function listenerWords(name: DashboardListenerName): string {
  switch (name) {
    case "main":
      return "this computer";
    case "tailnet-ingress":
      return "your tailnet";
    case "lan":
      return "the local network";
  }
}

/** How long an approved browser's credential lasts. `default` sends nothing: the daemon's 7 days. */
export const EXPIRY_CHOICES = [
  { id: "1d", label: "1 day", ms: 24 * 3_600_000 },
  { id: "default", label: "7 days", ms: undefined },
  { id: "30d", label: "30 days", ms: 30 * 24 * 3_600_000 },
] as const;
export type ExpiryChoice = (typeof EXPIRY_CHOICES)[number]["id"];

/** The read-only presets, as the form offers them. */
export const PRESET_CHOICES: readonly { id: DashboardSignInPreset; label: string; detail: string }[] = [
  { id: "dashboard", label: "Dashboard", detail: "reads runs, agents and this computer's load" },
  { id: "viewer", label: "Viewer", detail: "reads runs and agents" },
];

/**
 * The params an approval sends. The longest end is a minute short of 30 days, so a request that
 * takes a moment to arrive is still inside the daemon's limit.
 */
export function approveParams(
  code: string,
  preset: DashboardSignInPreset,
  expiry: ExpiryChoice,
  now: number,
): DashboardSignInApproveParams {
  const choice = EXPIRY_CHOICES.find((entry) => entry.id === expiry)!;
  const params: DashboardSignInApproveParams = { code, ...(preset === "dashboard" ? {} : { preset }) };
  if (choice.ms === undefined) return params;
  const ms = choice.id === "30d" ? choice.ms - 60_000 : choice.ms;
  return { ...params, expiresAt: new Date(now + ms).toISOString() };
}

/** A refusal in plain words. `AUTH_FORBIDDEN` says which grant the app's credential lacks. */
export function refusal(error: { code: string; message: string }, act: "approve" | "deny" | "revoke" | "read"): string {
  if (error.code === "AUTH_FORBIDDEN") {
    switch (act) {
      case "approve":
        return "This app's credential may not approve a sign-in: that needs permissions.grant and config.write, which an owner credential holds. Approve it with orrery dashboard approve instead.";
      case "deny":
      case "revoke":
        return "This app's credential may not change the dashboard: that needs config.write.";
      case "read":
        return "This app's credential may not read the dashboard's state: that needs config.read.";
    }
  }
  // The main process refused it before it reached any daemon: the row was drawn for another.
  if (error.code === "CONNECTION_STALE") return error.message;
  if (error.code === "RATE_LIMITED") return "The daemon is answering too many dashboard calls. Try again shortly.";
  return `${error.code}: ${error.message}`;
}

/** Whether a request has ended by this computer's clock; the daemon's push follows shortly. */
export function ended(expiresAt: string, now: number): boolean {
  return Date.parse(expiresAt) <= now;
}
