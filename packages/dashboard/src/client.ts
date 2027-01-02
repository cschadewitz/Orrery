/**
 * How the page talks to the daemon that served it (#2009), in the route shape of #2006:
 *
 * - `POST /dashboard/api/session` with `{ "credential": "…" }` signs in, once. The daemon answers
 *   with who the session is and sets an HttpOnly cookie; the page never sees or keeps a token.
 * - `GET /dashboard/api/session` says who the session is; `401` means there is none.
 * - `DELETE /dashboard/api/session` signs out.
 * - `POST /dashboard/api/rpc` carries one request envelope for a `dashboard.*` read.
 * - `GET /dashboard/api/events` is the event stream (#2007), followed by `events.ts`.
 * - `POST /dashboard/api/signin` asks the owner to approve this browser (#2018) and answers the
 *   code to show; `POST /dashboard/api/signin/wait` says whether the owner has. Neither carries a
 *   credential either way: the daemon holds the request under an HttpOnly cookie the page cannot
 *   read, and the approved answer is who the session is, as a sign-in's.
 *
 * Every request is same-origin, carries `X-Orrery-Dashboard: 1` and, with a body, a JSON content
 * type, as the daemon's cross-site checks require. Nothing is ever put in a URL. The bytes of a
 * run's file are asked for by address instead, in `file-bytes.ts` (#2547).
 *
 * The answer is a small union the controller acts on, never an exception and never error text
 * from the daemon: a refusal carries its code only.
 */
import type { DashboardMethod } from "@orrery/protocol";
import {
  LIMITS,
  SIGNIN_CODE_ALPHABET,
  SIGNIN_CODE_LENGTH,
  SIGNIN_PATH,
  SIGNIN_POLL_MS,
  SIGNIN_WAIT_PATH,
} from "./contract.js";
import { followDashboardEvents, type EventsFollowerOptions } from "./events.js";

/** Who the session is, as the daemon's sign-in and `GET` answer it. The page reads nothing else. */
export interface WhoAmI {
  readonly principal: string;
}

/** A request for the owner's approval (#2018): the code to show, when it ends, how often to ask. */
export interface Asked {
  readonly code: string;
  readonly expiresAt: string;
  readonly pollMs: number;
}

/** What the daemon says of a request: still waiting, or approved and signed in as `who`. */
export type Awaited =
  { readonly state: "waiting"; readonly expiresAt: string } | { readonly state: "approved"; readonly who: WhoAmI };

export type Answer<T> =
  | { readonly ok: true; readonly value: T }
  /** No session, or it ended (sign-out, revocation, expiry, a daemon restart). */
  | { readonly ok: false; readonly kind: "signed-out" }
  /** The daemon refused this request; `code` is the protocol's fixed word. */
  | { readonly ok: false; readonly kind: "refused"; readonly code: string }
  | { readonly ok: false; readonly kind: "rate-limited"; readonly retryAfterMs?: number | undefined }
  /** The daemon did not answer, or answered with something that is not the dashboard's. */
  | { readonly ok: false; readonly kind: "offline" };

export interface DashboardClient {
  whoAmI(): Promise<Answer<WhoAmI>>;
  signIn(credential: string): Promise<Answer<WhoAmI>>;
  /**
   * End this session on the daemon. `ok` only on the sign-out route's 204; anything else leaves
   * the session possibly live there.
   */
  signOut(): Promise<Answer<void>>;
  /**
   * Ask the owner to approve this browser (#2018). Absent where there is no owner to ask
   * (fixture playback), and the page then offers only the credential.
   */
  askOwner?(): Promise<Answer<Asked>>;
  /** Whether the owner approved: a `signed-out` answer means the request ended (denied, expired). */
  awaitOwner?(): Promise<Answer<Awaited>>;
  call(method: DashboardMethod, params: Record<string, unknown>): Promise<Answer<unknown>>;
  /**
   * Follow the event stream (#2007, `events.ts`) until `stop()`. Absent where there is none
   * (fixture playback): the page then reads on its timer alone.
   */
  events?(options: Omit<EventsFollowerOptions, "fetcher" | "clock">): { stop(): void };
}

const API = "/dashboard/api/";
/** A reply larger than the contract's packet bound, plus room for its envelope, is not read. */
const MAX_REPLY_BYTES = LIMITS.packetBytes + 1024;

type Fetch = (input: string, init: RequestInit) => Promise<Response>;

const offline = { ok: false, kind: "offline" } as const;
const signedOut = { ok: false, kind: "signed-out" } as const;

async function body(response: Response): Promise<unknown> {
  const text = await response.text();
  if (text.length > MAX_REPLY_BYTES) return undefined;
  try {
    return JSON.parse(text) as unknown;
  } catch {
    return undefined;
  }
}

function who(value: unknown): Answer<WhoAmI> {
  const principal = (value as { principal?: unknown } | null)?.principal;
  return typeof principal === "string" && principal ? { ok: true, value: { principal } } : offline;
}

const CODE = new RegExp(
  `^[${SIGNIN_CODE_ALPHABET}]{${SIGNIN_CODE_LENGTH / 2}}-[${SIGNIN_CODE_ALPHABET}]{${SIGNIN_CODE_LENGTH / 2}}$`,
);
const isTime = (value: unknown): value is string => typeof value === "string" && !Number.isNaN(Date.parse(value));

/** The daemon's answer to asking the owner, read field by field; anything else is no answer. */
export function readAsked(value: unknown): Answer<Asked> {
  const { code, expiresAt, pollMs } = (value ?? {}) as { code?: unknown; expiresAt?: unknown; pollMs?: unknown };
  if (typeof code !== "string" || !CODE.test(code) || !isTime(expiresAt)) return offline;
  const poll = typeof pollMs === "number" && pollMs >= 500 && pollMs <= 60_000 ? pollMs : SIGNIN_POLL_MS;
  return { ok: true, value: { code, expiresAt, pollMs: poll } };
}

/** The daemon's answer to waiting, read field by field. */
export function readAwaited(value: unknown): Answer<Awaited> {
  const { state, expiresAt, session } = (value ?? {}) as { state?: unknown; expiresAt?: unknown; session?: unknown };
  if (state === "waiting") return isTime(expiresAt) ? { ok: true, value: { state, expiresAt } } : offline;
  if (state !== "approved") return offline;
  const signed = who(session);
  return signed.ok ? { ok: true, value: { state, who: signed.value } } : offline;
}

function retryAfter(response: Response): number | undefined {
  const seconds = Number(response.headers.get("retry-after"));
  return Number.isFinite(seconds) && seconds > 0 ? seconds * 1000 : undefined;
}

/** The client for the daemon that served this page. `fetcher` is for tests. */
export function daemonClient(fetcher: Fetch = (input, init) => fetch(input, init)): DashboardClient {
  let id = 0;
  const send = async (path: string, method: string, payload?: unknown): Promise<Response | undefined> => {
    try {
      return await fetcher(`${API}${path}`, {
        method,
        credentials: "same-origin",
        cache: "no-store",
        redirect: "error",
        referrerPolicy: "no-referrer",
        headers: {
          "x-orrery-dashboard": "1",
          ...(payload === undefined ? {} : { "content-type": "application/json" }),
        },
        ...(payload === undefined ? {} : { body: JSON.stringify(payload) }),
      });
    } catch {
      return undefined;
    }
  };
  const refusal = (response: Response): Answer<never> => {
    if (response.status === 401) return signedOut;
    if (response.status === 429) return { ok: false, kind: "rate-limited", retryAfterMs: retryAfter(response) };
    if (response.status === 403) return { ok: false, kind: "refused", code: "AUTH_FORBIDDEN" };
    return offline;
  };

  return {
    async whoAmI() {
      const response = await send("session", "GET");
      if (!response) return offline;
      return response.ok ? who(await body(response)) : refusal(response);
    },
    async signIn(credential) {
      const response = await send("session", "POST", { credential });
      if (!response) return offline;
      if (response.ok) return who(await body(response));
      // A refused credential is a refusal, not a session that ended.
      return response.status === 401 ? { ok: false, kind: "refused", code: "AUTH_INVALID" } : refusal(response);
    },
    async signOut() {
      // A write, so the daemon's cross-site gate wants a JSON body type (gate.ts `crossSite`);
      // without it the daemon refuses the request and the session stays live.
      const response = await send("session", "DELETE", {});
      if (!response) return offline;
      // Only the route's own answer, 204 after it closed the session and cleared the cookie (also
      // when there was none), confirms it. Any other status, a 401 from something in front of
      // the daemon included, is not an acknowledgment.
      if (response.status === 204) return { ok: true, value: undefined };
      return response.status === 403 || response.status === 429 ? refusal(response) : offline;
    },
    async askOwner() {
      const response = await send(SIGNIN_PATH.slice(API.length), "POST", {});
      if (!response) return offline;
      return response.ok ? readAsked(await body(response)) : refusal(response);
    },
    async awaitOwner() {
      const response = await send(SIGNIN_WAIT_PATH.slice(API.length), "POST", {});
      if (!response) return offline;
      return response.ok ? readAwaited(await body(response)) : refusal(response);
    },
    events: (options) => followDashboardEvents({ ...options, fetcher }),
    async call(method, params) {
      const response = await send("rpc", "POST", { kind: "request", id: ++id, method, params });
      if (!response) return offline;
      if (!response.ok) return refusal(response);
      const envelope = (await body(response)) as {
        kind?: unknown;
        ok?: unknown;
        result?: unknown;
        error?: { code?: unknown };
      } | null;
      if (envelope?.kind !== "response") return offline;
      if (envelope.ok === true) return { ok: true, value: envelope.result };
      const code = typeof envelope.error?.code === "string" ? envelope.error.code : "UNKNOWN";
      if (code === "RATE_LIMITED") return { ok: false, kind: "rate-limited" };
      if (code === "AUTH_REQUIRED" || code === "AUTH_INVALID") return signedOut;
      return { ok: false, kind: "refused", code };
    },
  };
}
