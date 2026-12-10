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
 * - **Bounded.** Each request has a timeout and a response size bound.
 */
import { withoutTrailingSlashes } from "@orrery/protocol";

export const GITHUB_API_URL = "https://api.github.com";
/** The REST API version every request asks for. */
export const GITHUB_API_VERSION = "2022-11-28";
export const GITHUB_REQUEST_TIMEOUT_MS = 30_000;
export const GITHUB_MAX_RESPONSE_BYTES = 8 * 1024 * 1024;
/** GitHub's advice when a secondary rate limit names no time: wait at least a minute. */
const SECONDARY_LIMIT_WAIT_MS = 60_000;
const MAX_REDIRECTS = 3;
/** How much of a provider's error message is kept. Enough to read, not a payload. */
const MESSAGE_EXCERPT = 200;

/** Reads the token at the moment of use. Called once per request; never cached here. */
export type GitHubToken = () => Promise<string>;

export interface GitHubTransportOptions {
  token: GitHubToken;
  /** The API endpoint. `https://api.github.com`, or a GitHub Enterprise `https://host/api/v3`. */
  baseUrl?: string;
  fetch?: typeof fetch;
  timeoutMs?: number;
  maxResponseBytes?: number;
  /** Milliseconds since the epoch; for `retryAt`. */
  now?: () => number;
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
  private rate: GitHubRateLimit | undefined;

  constructor(options: GitHubTransportOptions) {
    this.endpoint = endpointOf(options.baseUrl ?? GITHUB_API_URL);
    this.baseUrl = this.endpoint.href.replace(/\/$/, "");
    this.fetchImpl = options.fetch ?? fetch;
    this.token = options.token;
    this.timeoutMs = options.timeoutMs ?? GITHUB_REQUEST_TIMEOUT_MS;
    this.maxResponseBytes = options.maxResponseBytes ?? GITHUB_MAX_RESPONSE_BYTES;
    this.now = options.now ?? Date.now;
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
    const signals = [AbortSignal.timeout(this.timeoutMs), ...(req.signal ? [req.signal] : [])];
    const signal = AbortSignal.any(signals);
    const token = await this.token();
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
    let text: string;
    try {
      const bytes = await response.arrayBuffer();
      if (bytes.byteLength > this.maxResponseBytes)
        throw new GitHubRequestError("invalid-response", "the answer is over the size bound", label, { status });
      text = new TextDecoder("utf-8", { fatal: true }).decode(bytes);
    } catch (error) {
      if (error instanceof GitHubRequestError) throw error;
      throw new GitHubRequestError("network", "the answer was cut off", label, { status });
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

  private failure(
    status: number,
    headers: Headers,
    data: unknown,
    rate: GitHubRateLimit | undefined,
    label: { method: string; path: string },
  ): GitHubRequestError {
    const raw = (data as { message?: unknown } | undefined)?.message;
    const message = typeof raw === "string" ? raw.slice(0, MESSAGE_EXCERPT) : `HTTP ${status}`;
    const details = { status, ...(rate ? { rate } : {}) };
    const retryAfter = int(headers.get("retry-after"));
    // GitHub's documented rate-limit signals, in its order: retry-after, then an exhausted
    // primary budget (wait for its reset), then a secondary limit named only in the message.
    const limited =
      status === 429 ||
      (status === 403 && (retryAfter !== undefined || rate?.remaining === 0 || /rate limit/i.test(message)));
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
