/**
 * The TypeSafe HTTP API as a `JevProvider`: one POST to `/v1/systemone` with a bearer key. No
 * SDK, just `fetch`, so the dependency surface is the platform's and a test can hand in a
 * fake. The key lives in this object and goes into the Authorization header and nowhere
 * else - not into errors, not into logs, not into anything the executor records. So a key that no
 * header can carry is refused here, because `fetch` quotes such a header in its error, and an
 * answer that repeats the key, be it an error or a good one, is handed on without it.
 */
import { withoutTrailingSlashes } from "@orrery/protocol";
import { JevProviderError, type JevProvider, type JevRequest } from "./types.js";

export const DEFAULT_JEV_BASE_URL = "https://api.typesafe.ai";

export interface JevHttpProviderOptions {
  apiKey: string;
  /** Origin of the API; the path is always `/v1/systemone`. */
  baseUrl?: string;
  fetch?: typeof fetch;
}

/** How much of an error body to quote back; enough to read, not enough to be a payload. */
const BODY_EXCERPT = 400;

/** The names that an answer has by its format, the numbers of a score's levels (at most ten) included. */
const WIRE_NAMES =
  "answers model usage input_tokens output_tokens type noul choice score probabilities confidence legend 0 1 2 3 4 5 6 7 8 9".split(
    " ",
  );

/** Adds every text and every name in `value` to `texts`. */
function textsIn(value: unknown, texts: Set<string>): void {
  if (typeof value === "string") texts.add(value);
  else if (typeof value === "object" && value !== null)
    for (const [name, item] of Object.entries(value)) {
      texts.add(name);
      textsIn(item, texts);
    }
}

export class JevHttpProvider implements JevProvider {
  readonly endpoint: string;
  private readonly apiKey: string;
  private readonly fetchImpl: typeof fetch;

  constructor(options: JevHttpProviderOptions) {
    this.apiKey = options.apiKey;
    this.endpoint = `${withoutTrailingSlashes(options.baseUrl ?? DEFAULT_JEV_BASE_URL)}/v1/systemone`;
    this.fetchImpl = options.fetch ?? fetch;
  }

  /** The timeout is the caller's: the executor's `signal` folds the node's `timeoutMs` in with the run's cancellation. */
  async evaluate(request: JevRequest, options: { signal: AbortSignal }): Promise<unknown> {
    const asked = new Set(WIRE_NAMES);
    textsIn([request.model, request.questions], asked);
    return this.answerWithoutKey(await this.answer(request, options), asked);
  }

  /** The answer as it came. A good one may repeat the key: this is for a caller that refuses it then. */
  async answer(request: JevRequest, options: { signal: AbortSignal }): Promise<unknown> {
    const authorization = this.authorization();
    let res: Response;
    try {
      res = await this.fetchImpl(this.endpoint, {
        method: "POST",
        headers: { authorization, "content-type": "application/json" },
        body: JSON.stringify(request),
        signal: options.signal,
      });
    } catch (e) {
      if (options.signal.aborted) throw e;
      throw new JevProviderError(
        `request failed: ${this.withoutKey(e instanceof Error ? e.message : String(e))}`,
        true,
      );
    }
    if (!res.ok) {
      const text = this.withoutKey(await res.text().catch(() => "")).slice(0, BODY_EXCERPT);
      const retryable = res.status === 429 || res.status === 529 || res.status >= 500;
      throw new JevProviderError(`HTTP ${res.status}${text ? `: ${text}` : ""}`, retryable, res.status);
    }
    try {
      return await res.json();
    } catch {
      throw new JevProviderError("response body is not JSON", false, res.status);
    }
  }

  private authorization(): string {
    const value = `Bearer ${this.apiKey}`;
    try {
      new Headers({ authorization: value });
    } catch {
      throw new JevProviderError("the API key holds a character that an HTTP header cannot carry", false);
    }
    return value;
  }

  /**
   * The answer with the key taken out of every text and every name in it. What the question says itself,
   * and the names of the wire format, stay: the answer is checked against those, and a server that wants
   * no key may have been given one that is a word in them, such as `none`.
   */
  private answerWithoutKey(value: unknown, asked: ReadonlySet<string>): unknown {
    const clean = (text: string) => (asked.has(text) ? text : this.withoutKey(text));
    if (typeof value === "string") return clean(value);
    if (Array.isArray(value)) return value.map((item) => this.answerWithoutKey(item, asked));
    if (typeof value !== "object" || value === null) return value;
    return Object.fromEntries(
      Object.entries(value).map(([name, item]) => [clean(name), this.answerWithoutKey(item, asked)]),
    );
  }

  private withoutKey(text: string): string {
    const sent = this.apiKey.trim();
    return sent ? text.replaceAll(sent, "[REDACTED]") : text;
  }
}
