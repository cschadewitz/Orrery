/**
 * `GET /dashboard/api/files/<file>` (#2547): the bytes of one file of a run, for a signed-in browser
 * session. `<file>` is what `dashboard.files` gives a row (`files.ts`); it is no secret, and grants
 * nothing. The route exists only with the `daemon-dashboard` and `remote-files` flags both on.
 *
 * Who may read is not decided here. Each piece is the session's own `files.read` through the guarded
 * method table, with the session and its credential read again before it is asked for and before it
 * is written. So a revoked session, a revoked credential, a credential that lost a permission or
 * whose scope changed, or a new protected value ends a download at its next piece: the connection is cut, and the browser sees a failed download
 * rather than a short file. At most one piece is held for each answer; the next one is read when
 * the browser has taken the one before.
 *
 * A dry run is left out of the lists (`dashboard.files` answers as for no run), and only there: the
 * address of a file one recorded gives a caller who may read that run what `files.read` gives the
 * same credential.
 *
 * What a file may do in the browser is decided here, because its content is an agent's:
 *
 * - Only the picture, audio and video types of `isDisplayed` are sent as what they are. Anything else,
 *   HTML and SVG included, is `application/octet-stream` and a download.
 * - Every answer carries {@link FILE_CSP}. A document made of it has an origin of its own, runs no
 *   script and loads nothing. `nosniff` holds the browser to the type.
 * - No other site gets the bytes. `Cross-Origin-Resource-Policy: same-origin` and the checks of
 *   {@link crossSiteFile} say so, beside the cookie's `SameSite=Strict`. An `<img>` or a `<video>`
 *   cannot send the dashboard's own header, so this route does not ask it of a browser that says
 *   where a request came from.
 */
import type { IncomingMessage, ServerResponse } from "node:http";
import { isOrreryError } from "@orrery/core";
import {
  DASHBOARD_FILES_PATH,
  DASHBOARD_RATE_LIMITED,
  FILE_PIECE_MAX_BYTES,
  OPAQUE_MEDIA_TYPE,
  type FilesReadParams,
  type FilesReadResult,
  type FilesStatParams,
  type FilesStatResult,
  type FileView,
  type ProtocolErrorCode,
} from "@orrery/protocol";
import type { RequestMeta } from "../auth/guard.js";
import type { Principal } from "../auth/principal.js";
import { fileOfToken, isDisplayed, type DashboardFileRef } from "./files.js";
import { DASHBOARD_HEADER, listenerHost, listenerOrigin, sendDashboardJson, type GateRefusal } from "./gate.js";
import { DASHBOARD_HEADERS } from "./headers.js";
import type { DashboardListener } from "./options.js";
import type { DashboardRequest, DashboardRoute } from "./routes.js";
import type { DashboardSession } from "./sessions.js";

/** The two file reads, each made as `principal` through the guarded method table. */
export interface DashboardFileReads {
  stat(params: FilesStatParams, principal: Principal, meta: RequestMeta): Promise<FilesStatResult>;
  read(params: FilesReadParams, principal: Principal, meta: RequestMeta): Promise<FilesReadResult>;
}

/** What `routes.ts` lends this route: its own checks of the caller. */
export interface SessionChecks {
  /** The session's principal now, or `undefined` once the request has been refused. */
  signedIn(request: DashboardRequest): { principal: Principal; session: DashboardSession; value: string } | undefined;
  /** The same without counting as a use of the session, and without answering the request. */
  stillSignedIn(request: DashboardRequest, signed: { session: DashboardSession; value: string }): Principal | undefined;
  /** Whether the caller is still signed in with no less authority; refuses the request otherwise. */
  stillCurrent(request: DashboardRequest, signed: { principal: Principal; session: DashboardSession }): boolean;
  grantsAsMuch(was: Principal, now: Principal): boolean;
  refuse(request: DashboardRequest, refusal: GateRefusal): false;
}

/** The policy of a file's own response. The page's policy is `DASHBOARD_CSP`. */
export const FILE_CSP = "default-src 'none'; sandbox";

/** Answers one session may have open at once, each holding at most one piece. */
export const OPEN_FILES_PER_SESSION = 32;

const header = (req: IncomingMessage, name: string): string | undefined => {
  const value = req.headers[name];
  return Array.isArray(value) ? value.join(",") : value;
};

/**
 * Cross-site protection for an address that `<img>`, `<video>` and a download link ask for: an
 * `Origin`, when there is one, is the listener's own, and the browser says the request came from
 * the same origin, or from no page at all (a person opened the address). A client that does not
 * say sends the dashboard's own header, as on every other data route; that is the page's `fetch`.
 */
export function crossSiteFile(
  req: IncomingMessage,
  listener: DashboardListener,
  ingressOrigin: string | undefined,
): GateRefusal | undefined {
  const forbid = (reason: string): GateRefusal => ({ status: 403, code: "AUTH_FORBIDDEN", reason });
  const origin = header(req, "origin");
  if (origin !== undefined && origin !== listenerOrigin(req, listener, ingressOrigin))
    return forbid("dashboard-origin");
  const site = header(req, "sec-fetch-site");
  if (site === undefined) return header(req, DASHBOARD_HEADER) === "1" ? undefined : forbid("dashboard-header");
  return site === "same-origin" || site === "none" ? undefined : forbid("dashboard-fetch-site");
}

/**
 * `Content-Disposition` for `name` (RFC 6266): a plain ASCII name for old clients, and the whole one
 * percent-encoded (RFC 8187). Whatever the name holds, it cannot end the parameter or the header.
 */
export function contentDisposition(type: "inline" | "attachment", name: string): string {
  const whole = name.replace(/[\p{Cc}\p{Cs}]/gu, "_");
  const plain = whole.replace(/[^\x20-\x7e]|["\\%]/gu, "_");
  const encoded = encodeURIComponent(whole).replace(
    /['()*!]/g,
    (character) => `%${character.charCodeAt(0).toString(16).toUpperCase()}`,
  );
  return `${type}; filename="${plain}"; filename*=UTF-8''${encoded}`;
}

/**
 * The part of `size` bytes a `Range` header asks for, its end not included. `undefined`: the whole
 * file, which is also the answer to a header this does not read and to more than one range.
 */
export function byteRange(
  range: string | undefined,
  size: number,
): { start: number; end: number } | "unsatisfiable" | undefined {
  const [, first, last] = /^bytes=(\d*)-(\d*)$/i.exec(range?.trim() ?? "") ?? [];
  if (first === undefined || last === undefined || (first === "" && last === "")) return undefined;
  if (first === "") {
    const length = Math.min(Number(last), size);
    return length === 0 ? "unsatisfiable" : { start: size - length, end: size };
  }
  const start = Number(first);
  const end = last === "" ? size : Math.min(Number(last) + 1, size);
  if (last !== "" && Number(last) < start) return undefined;
  return start < size ? { start, end } : "unsatisfiable";
}

function refuseFile(
  res: ServerResponse,
  status: number,
  code: ProtocolErrorCode,
  message: string,
  headers: Record<string, string> = {},
): void {
  sendDashboardJson(res, status, { kind: "response", id: 0, ok: false, error: { code, message } }, headers);
}

/** One answer for a made-up address, a file that is gone from the store and one the caller may not see. */
const notFound = (res: ServerResponse): void => refuseFile(res, 404, "ARTIFACT_MISSING", "no such file");

/** Answer a read that failed before any byte was sent. Never the error's own text. */
function refuseRead(res: ServerResponse, error: unknown): void {
  const code = isOrreryError(error) ? error.code : (error as { code?: unknown } | null)?.code;
  if (code === "ARTIFACT_MISSING" || code === "RUN_NOT_FOUND") return notFound(res);
  if (code === "AUTH_FORBIDDEN") return refuseFile(res, 403, "AUTH_FORBIDDEN", "not permitted");
  if (code === "FILE_CHANGED")
    return refuseFile(res, 409, "FILE_CHANGED", "the file changed while it was opened; open it again");
  return refuseFile(res, 500, "INTERNAL", "this file could not be read");
}

/** Until `res` has room again: `false` when its connection ended instead. */
function drained(res: ServerResponse): Promise<boolean> {
  if (res.destroyed) return Promise.resolve(false);
  return new Promise((resolve) => {
    const settle = (open: boolean) => () => {
      res.off("drain", onDrain);
      res.off("close", onClose);
      resolve(open);
    };
    const onDrain = settle(true);
    const onClose = settle(false);
    res.on("drain", onDrain);
    res.on("close", onClose);
  });
}

function headersOf(file: FileView, length: number): Record<string, string> {
  const displayed = isDisplayed(file.mediaType);
  return {
    ...DASHBOARD_HEADERS,
    "content-security-policy": FILE_CSP,
    "cache-control": "private, no-store",
    "content-type": displayed ? file.mediaType : OPAQUE_MEDIA_TYPE,
    "content-disposition": contentDisposition(displayed ? "inline" : "attachment", file.name),
    "content-length": String(length),
    "accept-ranges": "bytes",
    // The hash of exactly these bytes, so a browser never joins pieces of two versions.
    etag: `"${file.contentHash}"`,
  };
}

/** The route, over `routes.ts`'s checks of the caller. */
export function fileRoute(checks: SessionChecks): DashboardRoute {
  const open = new WeakMap<DashboardSession, number>();

  const send = async (
    request: DashboardRequest,
    signed: { principal: Principal; session: DashboardSession; value: string },
    ref: DashboardFileRef,
  ): Promise<void> => {
    const { runtime, req, res, ingress } = request;
    const files = runtime.files!;
    /**
     * The caller now, if it may do no less than when it asked. Otherwise the answer ends here,
     * whatever was sent of it: what was read under the wider grant is not written.
     */
    const caller = (): Principal | undefined => {
      const principal = checks.stillSignedIn(request, signed);
      if (principal && checks.grantsAsMuch(signed.principal, principal)) return principal;
      if (res.headersSent) res.destroy();
      // Refuses with the reason, and clears the cookie.
      else checks.stillCurrent(request, signed);
      return undefined;
    };

    let file: FileView;
    let range: ReturnType<typeof byteRange>;
    let start: number;
    let end: number;
    /** The piece at `offset`; `undefined` when the caller is not signed in any more. */
    const piece = async (offset: number): Promise<Buffer | undefined> => {
      const principal = caller();
      if (!principal) return undefined;
      const length = Math.min(FILE_PIECE_MAX_BYTES, end - offset);
      const { data } = await files.read(
        { ref, contentHash: file.contentHash, offset, length },
        principal,
        ingress.meta,
      );
      // The read can outlive the session: what it answered is then withheld.
      return caller() && Buffer.from(data, "base64");
    };

    let next: Buffer | undefined;
    try {
      const described = await files.stat({ ref }, signed.principal, ingress.meta);
      if (!caller()) return;
      // The sentence is made for the caller, and never quotes what it withholds.
      if (!described.file) return refuseFile(res, 409, "NOT_SUPPORTED", described.omitted!.detail);
      file = described.file;
      const same = header(req, "if-range");
      range =
        req.method === "GET" && (same === undefined || same === `"${file.contentHash}"`)
          ? byteRange(header(req, "range"), file.size)
          : undefined;
      if (range === "unsatisfiable")
        return refuseFile(res, 416, "PROTOCOL_MESSAGE", "the file is shorter than that", {
          "content-range": `bytes */${file.size}`,
        });
      ({ start, end } = range ?? { start: 0, end: file.size });
      if (req.method === "GET" && start < end && !(next = await piece(start))) return;
    } catch (error) {
      // Why a read failed is also an answer to the caller who asked.
      if (!caller()) return;
      return refuseRead(res, error);
    }

    if (res.destroyed) return;
    res.writeHead(range ? 206 : 200, {
      ...headersOf(file, end - start),
      ...(range ? { "content-range": `bytes ${start}-${end - 1}/${file.size}` } : {}),
    });
    try {
      for (let sent = start; next;) {
        if (next.length === 0) throw new Error("a file ended before its size");
        sent += next.length;
        const room = res.write(next);
        if (sent >= end) break;
        if (!room && !(await drained(res))) return;
        if (!(next = await piece(sent))) return;
      }
      res.end();
    } catch {
      // Part of it is sent, so there is no status left to say this with.
      res.destroy();
    }
  };

  return {
    matches: ({ req, path, runtime }) =>
      runtime.files !== undefined &&
      (req.method === "GET" || req.method === "HEAD") &&
      path.startsWith(DASHBOARD_FILES_PATH),
    guard: (request) => {
      const { req, listener, mount } = request;
      const refusal =
        listenerHost(req, listener, mount.ingressOrigin) ?? crossSiteFile(req, listener, mount.ingressOrigin);
      return refusal ? checks.refuse(request, refusal) : checks.signedIn(request) !== undefined;
    },
    handle: async (request) => {
      const { req, res, path } = request;
      req.resume();
      const signed = checks.signedIn(request);
      if (!signed) return;
      const ref = fileOfToken(path.slice(DASHBOARD_FILES_PATH.length));
      if (!ref) return notFound(res);
      const { session } = signed;
      const before = open.get(session) ?? 0;
      if (before >= OPEN_FILES_PER_SESSION)
        return refuseFile(res, 429, DASHBOARD_RATE_LIMITED, "too many files open at once", { "retry-after": "1" });
      open.set(session, before + 1);
      try {
        await send(request, signed, ref);
      } finally {
        open.set(session, open.get(session)! - 1);
      }
    },
  };
}
