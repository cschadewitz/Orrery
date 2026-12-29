/**
 * The GitHub REST transport (#1852, reusable by the tracker import #349 and the publisher's write
 * client): one authenticated request at a time to one API endpoint, through an injected `fetch`.
 *
 * - **One endpoint.** Every request goes to `baseUrl` (default `https://api.github.com`). A paging
 *   link or a redirect that leaves it (another origin, or outside the base path of a GitHub
 *   Enterprise `/api/v3`) is refused, so the token is never sent anywhere else. Plain `http` is
 *   accepted only on a loopback host (tests).
 * - **The token is read at each request** through `token()`, so a rotated or withdrawn secret is
 *   picked up at once. It goes into the `authorization` header and nowhere else: not into errors,
 *   not into the request log.
 * - **No retries.** A failure is classified (`GitHubRequestError.kind`) with the provider's retry
 *   guidance (`retryAt`, from `retry-after` or the rate-limit reset), and the caller decides when
 *   to try again. Nothing here sleeps.
 * - **Conditional requests.** A caller passes the `etag` it holds; `304 Not Modified` comes back as
 *   `notModified: true` with no data. Whether that is enough to skip work is the caller's call.
 * - **Bounded.** Each request has a timeout and a response size bound. The bound is counted on
 *   the bytes as they arrive (a chunked or compressed answer has no useful `Content-Length`), and
 *   the stream is cancelled at the bound.
 * - **No provider words in errors.** A `GitHubRequestError` carries the method, the path, the
 *   status and the retry guidance; never the provider's message, which may echo request data.
 */
import { canonicalApiDestination } from "@orrery/core";
import { withoutTrailingSlashes } from "@orrery/protocol";

export const GITHUB_API_URL = "https://api.github.com";
/** The REST API version every request asks for. */
export const GITHUB_API_VERSION = "2022-11-28";
export const GITHUB_REQUEST_TIMEOUT_MS = 30_000;
export const GITHUB_MAX_RESPONSE_BYTES = 8 * 1024 * 1024;
/** GitHub's advice when a secondary rate limit names no time: wait at least a minute. */
const SECONDARY_LIMIT_WAIT_MS = 60_000;
const MAX_REDIRECTS = 3;

/**
 * What a token is being read for: the one request about to be sent. The transport calls the token
 * reader only after it has checked that `url` is on `endpoint` (and in `scope`, when set), and it
 * sends the value only to `url`. A reader that holds a destination pin (`feedbackSecretToken` in
 * `@orrery/daemon`) checks `endpoint` and `url` against the pin, so the pin is decided per request,
 * paging links and redirects included.
 */
export interface GitHubTokenUse {
  /** The transport's endpoint, canonical: `https://host[/base]`, no trailing slash. */
  endpoint: string;
  /** The URL the value goes to, on `endpoint`. */
  url: string;
  method: string;
}

/** Reads the token at the moment of use. Called once per request; never cached here. */
export type GitHubToken = (use: GitHubTokenUse) => Promise<string>;

/**
 * Where a transport may send its token beyond the endpoint check: with a repository id, only to
 * `/repositories/<id>` and below, and to `/user` (the token's own account). A path outside it is
 * refused before the token is read.
 */
export interface GitHubRequestScope {
  repositoryId: number;
}

export interface GitHubTransportOptions {
  token: GitHubToken;
  /** The API endpoint. `https://api.github.com`, or a GitHub Enterprise `https://host/api/v3`. */
  baseUrl?: string;
  fetch?: typeof fetch;
  timeoutMs?: number;
  maxResponseBytes?: number;
  /** Milliseconds since the epoch; for `retryAt`. */
  now?: () => number;
  /** Narrow where the token may go, under the endpoint. */
  scope?: GitHubRequestScope;
}

/** What the provider said about the token's rate budget, from the `x-ratelimit-*` headers. */
export interface GitHubRateLimit {
  limit: number;
  remaining: number;
  /** When the window resets, in milliseconds since the epoch. */
  resetAt: number;
  resource?: string;
}

export interface GitHubResponse {
  status: number;
  /** The parsed JSON body; `undefined` for `304` and for an empty body. */
  data: unknown;
  notModified: boolean;
  /** Where a redirect that was not followed points (`redirect: "report"`), on this endpoint or not. */
  location?: string;
  etag?: string;
  rate?: GitHubRateLimit;
  /** `Link` header targets by relation, already checked to be on this endpoint. */
  links: Partial<Record<"next" | "prev" | "first" | "last", string>>;
}

export interface GitHubRequest {
  method?: "GET" | "POST" | "PATCH" | "PUT" | "DELETE";
  /** A path under the endpoint (`/repositories/1/pulls`), or a full URL on it (a paging link). */
  path: string;
  query?: Record<string, string | number>;
  /** Sent as JSON. */
  body?: unknown;
  /** Sent as `If-None-Match`. */
  etag?: string;
  /**
   * `report` answers a redirect with its `status` and `location` instead of following it, when what
   * matters is that the thing moved. Defaults to `follow`, for a read, on this endpoint.
   */
  redirect?: "follow" | "report";
  signal?: AbortSignal;
}

/**
 * - `unauthorized`: 401, the token is missing, wrong or revoked.
 * - `forbidden`: 403 that is not a rate limit: the token lacks access.
 * - `not-found`: 404; GitHub also answers this for a repository the token cannot see.
 * - `rate-limited`: 429, or 403 with rate-limit guidance. `retryAt` says when.
 * - `unavailable`: 5xx.
 * - `network`, `timeout`: no answer. The request may or may not have taken effect.
 * - `refused`: any other status, or a redirect or link that would leave the endpoint.
 * - `invalid-response`: an answer that is not what the API documents (not JSON, too large, wrong shape).
 */
export type GitHubErrorKind =
  | "unauthorized"
  | "forbidden"
  | "not-found"
  | "rate-limited"
  | "unavailable"
  | "network"
  | "timeout"
  | "refused"
  | "invalid-response";

const RETRYABLE: ReadonlySet<GitHubErrorKind> = new Set(["rate-limited", "unavailable", "network", "timeout"]);

export class GitHubRequestError extends Error {
  readonly retryable: boolean;
  constructor(
    readonly kind: GitHubErrorKind,
    message: string,
    readonly request: { method: string; path: string },
    readonly details: {
      status?: number;
      /** The provider's guidance: do not try before this (milliseconds since the epoch). */
      retryAt?: number;
      rate?: GitHubRateLimit;
    } = {},
  ) {
    super(`GitHub ${request.method} ${request.path}: ${message}`);
    this.name = "GitHubRequestError";
    this.retryable = RETRYABLE.has(kind);
  }
  get status(): number | undefined {
    return this.details.status;
  }
  get retryAt(): number | undefined {
    return this.details.retryAt;
  }
}

const LOOPBACK = new Set(["127.0.0.1", "localhost", "[::1]"]);

/** The endpoint as a normalized URL; throws for anything but https (or http on loopback). */
function endpointOf(baseUrl: string): URL {
  let url: URL;
  try {
    url = new URL(withoutTrailingSlashes(baseUrl));
  } catch {
    throw new TypeError("the GitHub API URL is not a URL");
  }
  if (url.username || url.password || url.search || url.hash)
    throw new TypeError("the GitHub API URL carries no credentials, query or fragment");
  if (url.protocol !== "https:" && !(url.protocol === "http:" && LOOPBACK.has(url.hostname)))
    throw new TypeError("the GitHub API URL must be https (http only on a loopback host)");
  return url;
}

function int(value: string | null): number | undefined {
  if (value === null || !/^\d+$/.test(value.trim())) return undefined;
  const n = Number(value.trim());
  return Number.isSafeInteger(n) ? n : undefined;
}

function rateOf(headers: Headers): GitHubRateLimit | undefined {
  const limit = int(headers.get("x-ratelimit-limit"));
  const remaining = int(headers.get("x-ratelimit-remaining"));
  const reset = int(headers.get("x-ratelimit-reset"));
  if (limit === undefined || remaining === undefined || reset === undefined) return undefined;
  const resource = headers.get("x-ratelimit-resource");
  return { limit, remaining, resetAt: reset * 1000, ...(resource ? { resource } : {}) };
}

/** `<url>; rel="next", <url>; rel="last"`: the relations this transport follows. */
function parseLinks(header: string | null): Map<string, string> {
  const links = new Map<string, string>();
  for (const part of header?.split(",") ?? []) {
    const m = /^\s*<([^>]*)>\s*;\s*rel="([a-z]+)"\s*$/.exec(part);
    if (m) links.set(m[2]!, m[1]!);
  }
  return links;
}

export class GitHubTransport {
  readonly baseUrl: string;
  private readonly endpoint: URL;
  private readonly fetchImpl: typeof fetch;
  private readonly token: GitHubToken;
  private readonly timeoutMs: number;
  private readonly maxResponseBytes: number;
  private readonly now: () => number;
  private readonly scope: GitHubRequestScope | undefined;
  private rate: GitHubRateLimit | undefined;

  constructor(options: GitHubTransportOptions) {
    this.endpoint = endpointOf(options.baseUrl ?? GITHUB_API_URL);
    // The same canonical form a feedback-trigger pin is written in, so the two compare by identity.
    const canonical = canonicalApiDestination(this.endpoint.href);
    if (canonical === undefined) throw new TypeError("the GitHub API URL is not a canonical endpoint");
    this.baseUrl = canonical;
    this.fetchImpl = options.fetch ?? fetch;
    this.token = options.token;
    this.timeoutMs = options.timeoutMs ?? GITHUB_REQUEST_TIMEOUT_MS;
    this.maxResponseBytes = options.maxResponseBytes ?? GITHUB_MAX_RESPONSE_BYTES;
    this.now = options.now ?? Date.now;
    if (
      options.scope !== undefined &&
      !(Number.isSafeInteger(options.scope.repositoryId) && options.scope.repositoryId > 0)
    )
      throw new TypeError("a GitHub request scope names a positive repository id");
    this.scope = options.scope === undefined ? undefined : Object.freeze({ ...options.scope });
  }

  /** The rate budget the last answer reported, if any did. */
  get lastRate(): GitHubRateLimit | undefined {
    return this.rate;
  }

  /** Whether `url` is on this endpoint: same origin, under the base path. */
  onEndpoint(url: URL): boolean {
    const base = this.endpoint.pathname.replace(/\/$/, "");
    return (
      url.origin === this.endpoint.origin &&
      !url.username &&
      !url.password &&
      (base === "" || url.pathname === base || url.pathname.startsWith(`${base}/`))
    );
  }

  /** Whether `url` (already on the endpoint) is inside the scope, when there is one. */
  inScope(url: URL): boolean {
    if (this.scope === undefined) return true;
    const base = this.endpoint.pathname.replace(/\/$/, "");
    const path = url.pathname.slice(base.length);
    const repository = `/repositories/${this.scope.repositoryId}`;
    return path === "/user" || path === repository || path.startsWith(`${repository}/`);
  }

  private resolve(path: string, query: GitHubRequest["query"], label: { method: string; path: string }): URL {
    let url: URL;
    if (/^https?:\/\//i.test(path)) url = new URL(path);
    else {
      if (!path.startsWith("/") || path.includes("//") || /(^|\/)\.\.?(\/|$)/.test(path))
        throw new GitHubRequestError("refused", "not a path under the endpoint", label);
      url = new URL(`${this.baseUrl}${path}`);
    }
    if (!this.onEndpoint(url)) throw new GitHubRequestError("refused", "the URL is not on the GitHub endpoint", label);
    for (const [key, value] of Object.entries(query ?? {})) url.searchParams.set(key, String(value));
    return url;
  }

  async request(req: GitHubRequest): Promise<GitHubResponse> {
    const method = req.method ?? "GET";
    let url = this.resolve(req.path, req.query, { method, path: req.path.split("?")[0]! });
    for (let redirects = 0; ; redirects++) {
      const label = { method, path: url.pathname };
      const response = await this.send(method, url, req, label);
      const status = response.status;
      if (status >= 300 && status < 400 && status !== 304) {
        await response.body?.cancel().catch(() => {});
        const location = response.headers.get("location");
        const target = location === null ? undefined : URL.parse(location, url);
        if (req.redirect === "report" && target)
          return { status, data: undefined, notModified: false, location: target.href, links: {} };
        // Only a read follows a redirect, only on this endpoint, and only a few times.
        if (method !== "GET" || !target || !this.onEndpoint(target) || redirects >= MAX_REDIRECTS)
          throw new GitHubRequestError("refused", `a ${status} redirect was not followed`, label, { status });
        url = target;
        continue;
      }
      return this.answer(response, label);
    }
  }

  private async send(method: string, url: URL, req: GitHubRequest, label: { method: string; path: string }) {
    // The hand-off: whatever led here (a path, a paging link, a redirect), the token is read for
    // this URL only once it is on the endpoint and in scope, and goes to this URL only.
    if (!this.onEndpoint(url)) throw new GitHubRequestError("refused", "the URL is not on the GitHub endpoint", label);
    if (!this.inScope(url)) throw new GitHubRequestError("refused", "the URL is outside the request scope", label);
    const signals = [AbortSignal.timeout(this.timeoutMs), ...(req.signal ? [req.signal] : [])];
    const signal = AbortSignal.any(signals);
    const token = await this.token({ endpoint: this.baseUrl, url: url.href, method });
    const headers: Record<string, string> = {
      accept: "application/vnd.github+json",
      authorization: `Bearer ${token}`,
      "user-agent": "orrery",
      "x-github-api-version": GITHUB_API_VERSION,
      ...(req.etag === undefined ? {} : { "if-none-match": req.etag }),
      ...(req.body === undefined ? {} : { "content-type": "application/json" }),
    };
    try {
      return await this.fetchImpl(url, {
        method,
        headers,
        redirect: "manual",
        signal,
        ...(req.body === undefined ? {} : { body: JSON.stringify(req.body) }),
      });
    } catch (error) {
      if (req.signal?.aborted) throw error;
      const timedOut = signal.aborted;
      throw new GitHubRequestError(
        timedOut ? "timeout" : "network",
        timedOut ? `no answer within ${this.timeoutMs} ms` : "the request failed before an answer",
        label,
      );
    }
  }

  private async answer(response: Response, label: { method: string; path: string }): Promise<GitHubResponse> {
    const { status, headers } = response;
    const rate = rateOf(headers);
    if (rate) this.rate = rate;
    const declared = int(headers.get("content-length"));
    if (declared !== undefined && declared > this.maxResponseBytes) {
      await response.body?.cancel().catch(() => {});
      throw new GitHubRequestError("invalid-response", "the answer is over the size bound", label, { status });
    }
    const bytes = await this.body(response, label);
    let text: string;
    try {
      text = new TextDecoder("utf-8", { fatal: true }).decode(bytes);
    } catch {
      throw new GitHubRequestError("invalid-response", "the answer is not UTF-8", label, { status });
    }
    let data: unknown;
    if (text !== "") {
      try {
        data = JSON.parse(text) as unknown;
      } catch {
        if (status < 400) throw new GitHubRequestError("invalid-response", "the answer is not JSON", label, { status });
      }
    }
    if (status >= 400) throw this.failure(status, headers, data, rate, label);
    const etag = headers.get("etag") ?? undefined;
    const links: GitHubResponse["links"] = {};
    for (const [rel, href] of parseLinks(headers.get("link"))) {
      if (rel !== "next" && rel !== "prev" && rel !== "first" && rel !== "last") continue;
      const target = URL.parse(href);
      if (!target || !this.onEndpoint(target))
        throw new GitHubRequestError("refused", `a ${rel} link is not on the GitHub endpoint`, label, { status });
      links[rel] = target.href;
    }
    return {
      status,
      data: status === 304 ? undefined : data,
      notModified: status === 304,
      ...(etag === undefined ? {} : { etag }),
      ...(rate ? { rate } : {}),
      links,
    };
  }

  /**
   * The body, counted as it arrives: `Content-Length` bounds neither a chunked nor a decompressed
   * answer, so the bound is enforced on the bytes read, and the stream is cancelled at the bound.
   */
  private async body(response: Response, label: { method: string; path: string }): Promise<Uint8Array> {
    const status = response.status;
    const reader = response.body?.getReader();
    if (!reader) return new Uint8Array(0);
    const chunks: Uint8Array[] = [];
    let total = 0;
    try {
      for (;;) {
        const { done, value } = await reader.read();
        if (done) break;
        total += value.byteLength;
        if (total > this.maxResponseBytes) {
          await reader.cancel().catch(() => {});
          throw new GitHubRequestError("invalid-response", "the answer is over the size bound", label, { status });
        }
        chunks.push(value);
      }
    } catch (error) {
      if (error instanceof GitHubRequestError) throw error;
      throw new GitHubRequestError("network", "the answer was cut off", label, { status });
    } finally {
      reader.releaseLock();
    }
    const bytes = new Uint8Array(total);
    let at = 0;
    for (const chunk of chunks) {
      bytes.set(chunk, at);
      at += chunk.byteLength;
    }
    return bytes;
  }

  private failure(
    status: number,
    headers: Headers,
    data: unknown,
    rate: GitHubRateLimit | undefined,
    label: { method: string; path: string },
  ): GitHubRequestError {
    // The provider's own words stay here: they are read only to recognise a secondary rate limit
    // (GitHub documents that signal only in the message) and never reach the error, which carries
    // the status and the retry guidance alone.
    const raw = (data as { message?: unknown } | undefined)?.message;
    const secondaryLimit = typeof raw === "string" && /secondary rate limit|rate limit exceeded/i.test(raw);
    const message = `HTTP ${status}`;
    const details = { status, ...(rate ? { rate } : {}) };
    const retryAfter = int(headers.get("retry-after"));
    // GitHub's documented rate-limit signals, in its order: retry-after, then an exhausted
    // primary budget (wait for its reset), then a secondary limit named only in the message.
    const limited =
      status === 429 || (status === 403 && (retryAfter !== undefined || rate?.remaining === 0 || secondaryLimit));
    if (limited) {
      const retryAt =
        retryAfter !== undefined
          ? this.now() + retryAfter * 1000
          : rate?.remaining === 0
            ? Math.max(rate.resetAt, this.now())
            : this.now() + SECONDARY_LIMIT_WAIT_MS;
      return new GitHubRequestError("rate-limited", message, label, { ...details, retryAt });
    }
    if (status === 401) return new GitHubRequestError("unauthorized", message, label, details);
    if (status === 403) return new GitHubRequestError("forbidden", message, label, details);
    if (status === 404) return new GitHubRequestError("not-found", message, label, details);
    if (status >= 500)
      return new GitHubRequestError("unavailable", message, label, {
        ...details,
        ...(retryAfter !== undefined ? { retryAt: this.now() + retryAfter * 1000 } : {}),
      });
    return new GitHubRequestError("refused", message, label, details);
  }
}
