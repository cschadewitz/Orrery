/**
 * Approve-in-app sign-in for the daemon dashboard (#2018, protocol 2.99, tracking #2002): a
 * browser asks to sign in without a credential, shows a short code, and the daemon's owner
 * approves (or denies) that code from a terminal or the app.
 *
 * The browser's side is two routes under `/dashboard/api/`, not protocol methods:
 *
 * - `POST /dashboard/api/signin` makes a waiting sign-in request and answers its code
 *   (`DashboardSignInStart`). It sets a pre-session cookie, `HttpOnly` and `SameSite=Strict`, that
 *   names the request; the code alone names nothing a browser can use.
 * - `POST /dashboard/api/signin/wait` is how the page waits: while the request waits it answers
 *   `waiting` and nothing else; once approved, the browser holding that pre-session cookie, and
 *   only that browser, gets a session cookie and who it is (`DashboardSignInWait`). A request that
 *   was denied, expired, voided or never was is a `401` like any refused sign-in.
 *
 * The owner's side is three guarded methods, none of them a browser session's:
 *
 * - `dashboard.signin.pending` (`config.read`): the waiting requests, each with its code, the
 *   listener it arrived on, the client address the listener saw, and when it ends.
 * - `dashboard.signin.approve` (`permissions.grant` and `config.write`, audited): issues a fresh
 *   credential from a read-only preset (`dashboard` by default, or `viewer`) for a principal that
 *   names the browser, and binds it to the waiting browser. No answer carries the token; the daemon
 *   discards it as it issues it, and the audit record names the credential id only. The credential
 *   is listed by `orrery auth list`, expires, and revoking it ends the session.
 * - `dashboard.signin.deny` (`config.write`, audited): ends a waiting request.
 *
 * Limits: a request waits `ttlMs` (5 minutes) and is used once; at most `maxWaiting` (5) wait on
 * one daemon; a code that matches no waiting request counts as a wrong answer against every one
 * waiting, and a request with `maxWrongAnswers` (3) is voided. A code is 8 characters from a
 * 31-character alphabet with no `0`, `O`, `1`, `I` or `L`: about 2^39.6 codes, of which at most
 * 3 × 5 guesses are ever tried. Each method is answered, and listed in `hello.methods`, only with
 * the experimental `daemon-dashboard` flag on, token authentication, and a daemon that writes: on
 * `--read-only` neither the methods nor the browser's routes exist.
 *
 * Protocol 2.106 adds `dashboard.signin.changed`, a pushed notification that the waiting requests
 * changed (one was made, approved, denied, voided or replaced, or it ended), so an owner's client
 * re-reads `dashboard.signin.pending` instead of asking it on a timer. It is an invalidation, not a
 * patch: it carries no code, listener, address or count, only when the daemon saw the change.
 */
import { z } from "zod";
import { DashboardListenerNameSchema } from "./dashboard-sessions.js";

export const DASHBOARD_SIGNIN_PENDING_METHOD = "dashboard.signin.pending";
export const DASHBOARD_SIGNIN_APPROVE_METHOD = "dashboard.signin.approve";
export const DASHBOARD_SIGNIN_DENY_METHOD = "dashboard.signin.deny";

/** The owner's sign-in methods (2.99). Not packet reads, and never a browser session's. */
export const DASHBOARD_SIGNIN_METHODS = [
  DASHBOARD_SIGNIN_PENDING_METHOD,
  DASHBOARD_SIGNIN_APPROVE_METHOD,
  DASHBOARD_SIGNIN_DENY_METHOD,
] as const;
export type DashboardSignInMethod = (typeof DASHBOARD_SIGNIN_METHODS)[number];

/**
 * `dashboard.signin.changed` (2.106): the waiting sign-in requests changed; re-read
 * `dashboard.signin.pending`. Sent on a store-wide `subscribe` only, only to a subscriber holding
 * `config.read` (what `pending` needs), and only by a daemon that answers `pending` (the
 * `daemon-dashboard` flag on, token authentication, not `--read-only`). Never on a browser
 * session's event stream.
 */
export const DASHBOARD_SIGNIN_CHANGED = "dashboard.signin.changed";

/**
 * The frame names nothing about any request. A code is the one secret a waiting browser shares with
 * the owner, so it stays behind the read (`config.read`, rate-limited like every `dashboard.*`
 * method) rather than going out on every subscriber's stream; a client that wants the codes asks.
 */
export const DashboardSignInChangedParamsSchema = z.object({
  subscriptionId: z.string(),
  /** When the daemon saw the change, by its own clock. Not a cursor. */
  at: z.iso.datetime(),
});
export type DashboardSignInChangedParams = z.infer<typeof DashboardSignInChangedParamsSchema>;

/** The browser asks to sign in here (`POST`). */
export const DASHBOARD_SIGNIN_PATH = "/dashboard/api/signin";
/** The browser waits for the owner's answer here (`POST`). */
export const DASHBOARD_SIGNIN_WAIT_PATH = "/dashboard/api/signin/wait";

/** The characters a code is drawn from: digits and capitals without `0`, `O`, `1`, `I` or `L`. */
export const DASHBOARD_SIGNIN_CODE_ALPHABET = "23456789ABCDEFGHJKMNPQRSTUVWXYZ";
export const DASHBOARD_SIGNIN_CODE_LENGTH = 8;

export const DASHBOARD_SIGNIN_LIMITS = Object.freeze({
  /** How long a request waits for the owner, and how long an approved one waits to be claimed. */
  ttlMs: 5 * 60_000,
  /** Requests waiting on one daemon at once. */
  maxWaiting: 5,
  /** Wrong codes a waiting request survives: the third voids it. */
  maxWrongAnswers: 3,
  /** New requests one client address may make in a minute. */
  startsPerAddress: 3,
  /** New requests the whole daemon takes in a minute. */
  startsPerDaemon: 12,
  /** How often the page asks whether it was approved. */
  pollMs: 2_000,
});

/** The read-only presets an approval may issue from; `dashboard` when none is named. */
export const DASHBOARD_SIGNIN_PRESETS = ["dashboard", "viewer"] as const;
export const DashboardSignInPresetSchema = z.enum(DASHBOARD_SIGNIN_PRESETS);
export type DashboardSignInPreset = z.infer<typeof DashboardSignInPresetSchema>;

/** An approved credential lasts this long unless the owner names an end. */
export const DASHBOARD_SIGNIN_CREDENTIAL_TTL_MS = 7 * 24 * 3_600_000;
/** The latest end an owner may name for one. */
export const DASHBOARD_SIGNIN_CREDENTIAL_MAX_TTL_MS = 30 * 24 * 3_600_000;

const CODE_CHAR = `[${DASHBOARD_SIGNIN_CODE_ALPHABET}]`;
/** A code as a person types it: either case, with or without the hyphen or a space in the middle. */
const TYPED_CODE = new RegExp(`^${CODE_CHAR}{4}[- ]?${CODE_CHAR}{4}$`, "i");
/** A code as the daemon shows it: `ABCD-EFGH`. */
const SHOWN_CODE = new RegExp(`^${CODE_CHAR}{4}-${CODE_CHAR}{4}$`);

/** A code as an owner may type it. */
export const DashboardSignInCodeSchema = z.string().max(16).regex(TYPED_CODE);
/** A code as the daemon shows it. */
export const DashboardSignInShownCodeSchema = z.string().regex(SHOWN_CODE);

/** The code's 8 characters, upper case and without the hyphen; `undefined` when it is no code. */
export function normalizeSignInCode(typed: string): string | undefined {
  if (typed.length > 16 || !TYPED_CODE.test(typed)) return undefined;
  return typed.replace(/[- ]/, "").toUpperCase();
}

/** The code as it is shown: `ABCD-EFGH`. */
export function formatSignInCode(code: string): string {
  return `${code.slice(0, 4)}-${code.slice(4)}`;
}

const CredentialIdSchema = z.string().regex(/^[A-Za-z0-9_-]{12}$/);

export const DashboardSignInPendingParamsSchema = z.strictObject({});
export type DashboardSignInPendingParams = z.infer<typeof DashboardSignInPendingParamsSchema>;

/** One waiting request: what the owner compares with the browser in front of them. */
export const DashboardSignInRequestSchema = z
  .strictObject({
    code: DashboardSignInShownCodeSchema,
    listener: DashboardListenerNameSchema,
    /** The client address the listener saw (the peer, or the address a trusted proxy forwarded). */
    remote: z.string().min(1).max(200).optional(),
    createdAt: z.iso.datetime(),
    expiresAt: z.iso.datetime(),
  })
  .superRefine((row, ctx) => {
    if (Date.parse(row.expiresAt) <= Date.parse(row.createdAt))
      ctx.addIssue({ code: "custom", path: ["expiresAt"], message: "a request ends after it is made" });
  });
export type DashboardSignInRequest = z.infer<typeof DashboardSignInRequestSchema>;

export const DashboardSignInPendingResultSchema = z
  .strictObject({
    /** The waiting requests, the newest first. An approved one waiting to be claimed is not listed. */
    requests: z.array(DashboardSignInRequestSchema).max(DASHBOARD_SIGNIN_LIMITS.maxWaiting),
  })
  .superRefine((list, ctx) => {
    const codes = list.requests.map((row) => row.code);
    if (new Set(codes).size !== codes.length)
      ctx.addIssue({ code: "custom", path: ["requests"], message: "a code is listed once" });
  });
export type DashboardSignInPendingResult = z.infer<typeof DashboardSignInPendingResultSchema>;

export const DashboardSignInApproveParamsSchema = z.strictObject({
  code: DashboardSignInCodeSchema,
  /** The read-only preset to issue from; `dashboard` when absent. */
  preset: DashboardSignInPresetSchema.optional(),
  /** When the credential ends: in the future, at most 30 days away. 7 days when absent. */
  expiresAt: z.iso.datetime().optional(),
});
export type DashboardSignInApproveParams = z.infer<typeof DashboardSignInApproveParamsSchema>;

/**
 * `approved: false` when no request waits with that code (it was never made, it was denied,
 * voided, expired, or already approved). That counts as a wrong answer against every waiting
 * request. Never a token.
 */
export const DashboardSignInApproveResultSchema = z.discriminatedUnion("approved", [
  z.strictObject({
    approved: z.literal(true),
    /** The credential issued for the browser: `orrery auth list` shows it, `orrery auth revoke` ends it. */
    credentialId: CredentialIdSchema,
    /** The principal it names, which names the browser. */
    principal: z.string().min(1).max(64),
    preset: DashboardSignInPresetSchema,
    expiresAt: z.iso.datetime(),
  }),
  z.strictObject({ approved: z.literal(false) }),
]);
export type DashboardSignInApproveResult = z.infer<typeof DashboardSignInApproveResultSchema>;

export const DashboardSignInDenyParamsSchema = z.strictObject({ code: DashboardSignInCodeSchema });
export type DashboardSignInDenyParams = z.infer<typeof DashboardSignInDenyParamsSchema>;

/** `denied: false` when no request waits with that code; that counts as a wrong answer too. */
export const DashboardSignInDenyResultSchema = z.strictObject({ denied: z.boolean() });
export type DashboardSignInDenyResult = z.infer<typeof DashboardSignInDenyResultSchema>;

/** The answer to `POST /dashboard/api/signin`: the code to show, and when the request ends. */
export const DashboardSignInStartSchema = z.strictObject({
  code: DashboardSignInShownCodeSchema,
  expiresAt: z.iso.datetime(),
  /** How often the page should ask `signin/wait`. */
  pollMs: z.number().int().min(500).max(60_000),
});
export type DashboardSignInStart = z.infer<typeof DashboardSignInStartSchema>;

/** Who the new session is, as `POST /dashboard/api/session` answers it. Never a token. */
export const DashboardSignedInSchema = z.strictObject({
  principal: z.string().min(1).max(200),
  credentialId: CredentialIdSchema,
  mode: z.literal("read-only"),
  listener: DashboardListenerNameSchema,
  permissions: z.array(z.string()).max(64),
  expiresAt: z.iso.datetime(),
  idleExpiresAt: z.iso.datetime(),
});
export type DashboardSignedIn = z.infer<typeof DashboardSignedInSchema>;

/**
 * The answer to `POST /dashboard/api/signin/wait` while the request lives: still `waiting`
 * (nothing else about it), or `approved` with who the session is. The session cookie comes with
 * the `approved` answer, once.
 */
export const DashboardSignInWaitSchema = z.discriminatedUnion("state", [
  z.strictObject({ state: z.literal("waiting"), expiresAt: z.iso.datetime() }),
  z.strictObject({ state: z.literal("approved"), session: DashboardSignedInSchema }),
]);
export type DashboardSignInWait = z.infer<typeof DashboardSignInWaitSchema>;
