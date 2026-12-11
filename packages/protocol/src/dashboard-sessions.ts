/**
 * The daemon dashboard's owner methods (#2017, protocol 2.155, tracking #2002): what the owner of
 * a daemon reads about its dashboard, and how the owner ends one browser session without revoking
 * the credential behind it.
 *
 * - `dashboard.status` (`config.read`): whether the dashboard is served, each listener that
 *   carries it with its URL, the local network listener's certificate fingerprint when there is
 *   one, the role, how many browser sessions are open, and each member's state on a hub.
 * - `dashboard.sessions.list` (`config.read`): the open browser sessions. Each is named by a
 *   public id the daemon draws at sign-in, independently of the cookie, so the id says nothing
 *   about the cookie and cannot be turned into one. No cookie value, no token and no hash of
 *   either is ever in an answer.
 * - `dashboard.sessions.revoke` (`config.write`, audited as a mutation; absent on a daemon started
 *   `--read-only`): end one session by its public id. Its next request is refused and its event
 *   streams close. The credential it was made from is untouched and still signs in.
 *
 * None of them answers a packet, so none is in `DASHBOARD_METHODS`, and none is a method a
 * browser session can call: the daemon's own allowlist for the dashboard's rpc route does not
 * name them. A daemon answers them, and lists them in `hello.methods`, only with the incubating
 * `daemon-dashboard` flag on and token authentication.
 */
import { z } from "zod";
import { DashboardMemberLinkSchema, DashboardMemberReasonSchema, DashboardMemberStateSchema } from "./dashboard.js";

export const DASHBOARD_STATUS_METHOD = "dashboard.status";
export const DASHBOARD_SESSIONS_LIST_METHOD = "dashboard.sessions.list";
export const DASHBOARD_SESSIONS_REVOKE_METHOD = "dashboard.sessions.revoke";

/** The owner's dashboard methods (2.155). Not packet reads, and never a browser session's. */
export const DASHBOARD_OWNER_METHODS = [
  DASHBOARD_STATUS_METHOD,
  DASHBOARD_SESSIONS_LIST_METHOD,
  DASHBOARD_SESSIONS_REVOKE_METHOD,
] as const;
export type DashboardOwnerMethod = (typeof DASHBOARD_OWNER_METHODS)[number];

/**
 * The listeners that can carry the dashboard: the loopback `main` listener, the tailnet ingress
 * (#2006), and the local network listener (`lan`, #2015). A daemon names only the ones it opens.
 */
export const DASHBOARD_LISTENER_NAMES = ["main", "tailnet-ingress", "lan"] as const;
export const DashboardListenerNameSchema = z.enum(DASHBOARD_LISTENER_NAMES);
export type DashboardListenerName = z.infer<typeof DashboardListenerNameSchema>;

/**
 * A session's public id: `ds_` and 16 base64url characters (96 random bits), drawn at sign-in
 * apart from the cookie. It is not derived from the cookie or its hash.
 */
export const DashboardSessionIdSchema = z.string().regex(/^ds_[A-Za-z0-9_-]{16}$/);
export type DashboardSessionId = z.infer<typeof DashboardSessionIdSchema>;

/** The most sessions one daemon holds, whatever its limits say; so the most one list carries. */
export const DASHBOARD_MAX_SESSIONS = 1024;

/** A SHA-256 certificate fingerprint, as `openssl x509 -fingerprint -sha256` prints it. */
export const DashboardFingerprintSchema = z.string().regex(/^(?:[0-9A-F]{2}:){31}[0-9A-F]{2}$/);

export const DashboardStatusParamsSchema = z.strictObject({});
export type DashboardStatusParams = z.infer<typeof DashboardStatusParamsSchema>;

/** One listener that carries the dashboard. */
export const DashboardStatusListenerSchema = z.strictObject({
  name: DashboardListenerNameSchema,
  /** Where a browser opens the dashboard on it: an absolute URL ending in `/dashboard/`. */
  url: z
    .url({ protocol: /^https?$/ })
    .max(2048)
    .refine((url) => new URL(url).pathname === "/dashboard/", { message: "a dashboard URL ends in /dashboard/" }),
  /** The certificate the local network listener serves. Only on `lan`. */
  fingerprint: DashboardFingerprintSchema.optional(),
});
export type DashboardStatusListener = z.infer<typeof DashboardStatusListenerSchema>;

/** One member of a hub, as `dashboard.status` names it: its state and nothing it read. */
export const DashboardStatusMemberSchema = z.strictObject({
  id: z.string().min(1).max(128),
  name: z.string().min(1).max(200).optional(),
  link: DashboardMemberLinkSchema,
  state: DashboardMemberStateSchema,
  reason: DashboardMemberReasonSchema.optional(),
  lastHeardAt: z.iso.datetime().optional(),
});
export type DashboardStatusMember = z.infer<typeof DashboardStatusMemberSchema>;

export const DashboardStatusResultSchema = z
  .strictObject({
    /** Whether any listener carries the dashboard's routes. `false`: `listeners` is empty. */
    served: z.boolean(),
    listeners: z.array(DashboardStatusListenerSchema).max(DASHBOARD_LISTENER_NAMES.length),
    role: z.enum(["standalone", "hub"]),
    /** Browser sessions open now, and the most this daemon holds. */
    sessions: z.strictObject({
      open: z.number().int().nonnegative().max(DASHBOARD_MAX_SESSIONS),
      max: z.number().int().positive().max(DASHBOARD_MAX_SESSIONS),
    }),
    /** A hub's members, in its configuration's order. Empty on a standalone daemon. */
    members: z.array(DashboardStatusMemberSchema).max(16),
  })
  .superRefine((status, ctx) => {
    if (!status.served && status.listeners.length)
      ctx.addIssue({ code: "custom", path: ["listeners"], message: "a dashboard that is not served has no listener" });
    const names = status.listeners.map((listener) => listener.name);
    if (new Set(names).size !== names.length)
      ctx.addIssue({ code: "custom", path: ["listeners"], message: "a listener is named once" });
    for (const [index, listener] of status.listeners.entries())
      if (listener.fingerprint !== undefined && listener.name !== "lan")
        ctx.addIssue({
          code: "custom",
          path: ["listeners", index, "fingerprint"],
          message: "only the local network listener serves a certificate of its own",
        });
    if (status.role === "standalone" && status.members.length)
      ctx.addIssue({ code: "custom", path: ["members"], message: "a standalone daemon reads no members" });
  });
export type DashboardStatusResult = z.infer<typeof DashboardStatusResultSchema>;

export const DashboardSessionsListParamsSchema = z.strictObject({});
export type DashboardSessionsListParams = z.infer<typeof DashboardSessionsListParamsSchema>;

/**
 * One open browser session. Never its cookie, a token, or a hash of either.
 *
 * `remote` is the client address the listener saw when it signed in (the peer, or the address a
 * trusted proxy or `tailscale serve` forwarded); absent when the listener had none. `lastSeenAt`
 * is its last request: looking at an event stream does not count. `idleExpiresAt` is when it ends
 * if it is not used again, never after `expiresAt`, which is when it ends however it is used (7
 * days after sign-in by default, never past its credential's own expiry).
 */
export const DashboardSessionRowSchema = z
  .strictObject({
    id: DashboardSessionIdSchema,
    credentialId: z.string().min(1).max(128),
    principal: z.string().min(1).max(200),
    listener: DashboardListenerNameSchema,
    remote: z.string().min(1).max(200).optional(),
    createdAt: z.iso.datetime(),
    lastSeenAt: z.iso.datetime(),
    idleExpiresAt: z.iso.datetime(),
    expiresAt: z.iso.datetime(),
    /** Event streams the session holds open now. */
    streams: z.number().int().nonnegative().max(64),
  })
  .superRefine((row, ctx) => {
    const at = (value: string) => Date.parse(value);
    if (at(row.lastSeenAt) < at(row.createdAt))
      ctx.addIssue({ code: "custom", path: ["lastSeenAt"], message: "a session is seen after it is made" });
    if (at(row.idleExpiresAt) > at(row.expiresAt))
      ctx.addIssue({ code: "custom", path: ["idleExpiresAt"], message: "a session never idles past its end" });
  });
export type DashboardSessionRow = z.infer<typeof DashboardSessionRowSchema>;

export const DashboardSessionsListResultSchema = z
  .strictObject({
    /** Open sessions, the most recently used first. */
    sessions: z.array(DashboardSessionRowSchema).max(DASHBOARD_MAX_SESSIONS),
  })
  .superRefine((list, ctx) => {
    const ids = list.sessions.map((row) => row.id);
    if (new Set(ids).size !== ids.length)
      ctx.addIssue({ code: "custom", path: ["sessions"], message: "a session is listed once" });
  });
export type DashboardSessionsListResult = z.infer<typeof DashboardSessionsListResultSchema>;

export const DashboardSessionsRevokeParamsSchema = z.strictObject({ id: DashboardSessionIdSchema });
export type DashboardSessionsRevokeParams = z.infer<typeof DashboardSessionsRevokeParamsSchema>;

/**
 * `revoked: false` when no open session has that id: it ended already (signed out, idle, expired,
 * its credential revoked) or never was. Asking twice is safe.
 */
export const DashboardSessionsRevokeResultSchema = z.strictObject({
  id: DashboardSessionIdSchema,
  revoked: z.boolean(),
});
export type DashboardSessionsRevokeResult = z.infer<typeof DashboardSessionsRevokeResultSchema>;
