/**
 * The capped live-model proxy the opt-in real-Claude cases share (#1402 consolidation, #1896
 * coordinator injection): the key is read once from a file and the file removed, then held only by
 * this process's proxy (Claude Code gets a placeholder). The proxy forwards `/v1/messages` with the
 * real key, caps each call's `max_tokens`, refuses every call past a call cap or once the spend,
 * priced at Claude Opus 5.5's rates whatever the model, reaches a dollar cap, and sums the usage
 * for the job's step summary. `memory-live-acceptance.yml` writes the key file and reads the usage.
 */
import { readFileSync, unlinkSync } from "node:fs";
import { createServer, type IncomingMessage, type Server } from "node:http";
import type { AddressInfo } from "node:net";

/**
 * The live key, read once from `file` and the file removed at once: never in an environment, an
 * argument or a file an agent could find later. `undefined` when no file is named.
 */
export function readLiveKeyFile(file: string | undefined): string | undefined {
  if (!file) return undefined;
  const key = readFileSync(file, "utf8").trim();
  unlinkSync(file);
  if (!key) throw new Error("the live key file is empty");
  return key;
}

export type LiveUsage = { input: number; output: number; cacheRead: number; cacheWrite: number };

/** What `u` costs at Claude Opus 5.5's rates, in dollars, whatever model ran. */
export const priced = (u: LiveUsage) =>
  (u.input * 4 + u.output * 20 + u.cacheWrite * 5 + u.cacheRead * 0.2) / 1_000_000;

export function readBody(req: IncomingMessage): Promise<string> {
  return new Promise((done, fail) => {
    const chunks: Buffer[] = [];
    req.on("data", (d: Buffer) => chunks.push(d));
    req.on("end", () => done(Buffer.concat(chunks).toString("utf8")));
    req.on("error", fail);
  });
}

export function listen(server: Server): Promise<string> {
  return new Promise((done) =>
    server.listen(0, "127.0.0.1", () => done(`http://127.0.0.1:${(server.address() as AddressInfo).port}`)),
  );
}

export interface LiveProxyCaps {
  /** Calls past this many are refused. */
  maxCalls: number;
  /** Calls are refused once the spend, priced by `priced`, reaches this. */
  maxUsd: number;
  /** Each call's `max_tokens` is cut to this. */
  maxTokens: number;
  /** Where the calls go, with the real key. */
  upstream: string;
}

/** The live proxy: the real key upstream, `max_tokens` capped, calls and spend capped, usage kept. */
export async function liveProxy<R extends { max_tokens?: number }>(
  key: string,
  caps: LiveProxyCaps,
  /** Which forwarded requests to keep in `requests`; none by default. */
  keep: (request: R) => boolean = () => false,
): Promise<{
  server: Server;
  url: string;
  requests: R[];
  usage: LiveUsage & { calls: number; refused: number };
}> {
  const requests: R[] = [];
  const usage = { input: 0, output: 0, cacheRead: 0, cacheWrite: 0, calls: 0, refused: 0 };
  const server = createServer((req, res) => {
    void (async () => {
      const body = await readBody(req);
      if (!req.url?.startsWith("/v1/messages") || req.url.includes("count_tokens")) {
        res.writeHead(200, { "content-type": "application/json" });
        res.end(JSON.stringify({ input_tokens: 1 }));
        return;
      }
      if (usage.calls >= caps.maxCalls || priced(usage) >= caps.maxUsd) {
        usage.refused++;
        res.writeHead(429, { "content-type": "application/json" });
        res.end(JSON.stringify({ type: "error", error: { type: "rate_limit_error", message: "test cap reached" } }));
        return;
      }
      usage.calls++;
      const request = JSON.parse(body) as R & Record<string, unknown>;
      request.max_tokens = Math.min(request.max_tokens ?? caps.maxTokens, caps.maxTokens);
      // Extended thinking needs a budget under max_tokens; the cap would break it.
      delete request["thinking"];
      if (keep(request)) requests.push(request);
      const headers: Record<string, string> = {
        "content-type": "application/json",
        "x-api-key": key,
        "anthropic-version": String(req.headers["anthropic-version"] ?? "2023-06-01"),
        "accept-encoding": "identity",
      };
      if (req.headers["anthropic-beta"]) headers["anthropic-beta"] = String(req.headers["anthropic-beta"]);
      const upstream = await fetch(`${caps.upstream}${req.url}`, {
        method: "POST",
        headers,
        body: JSON.stringify(request),
      });
      const text = await upstream.text();
      for (const line of text.split("\n")) {
        if (!line.startsWith("data: ")) continue;
        try {
          const data = JSON.parse(line.slice(6)) as {
            message?: { usage?: Record<string, number> };
            usage?: Record<string, number>;
          };
          const u = data.message?.usage ?? data.usage;
          if (u) {
            usage.input += u["input_tokens"] ?? 0;
            usage.output += data.usage ? (u["output_tokens"] ?? 0) : 0;
            usage.cacheRead += u["cache_read_input_tokens"] ?? 0;
            usage.cacheWrite += u["cache_creation_input_tokens"] ?? 0;
          }
        } catch {
          // not an event line
        }
      }
      res.writeHead(upstream.status, { "content-type": upstream.headers.get("content-type") ?? "application/json" });
      res.end(text);
    })().catch((error: unknown) => {
      res.writeHead(502, { "content-type": "application/json" });
      res.end(JSON.stringify({ type: "error", error: { type: "api_error", message: String(error) } }));
    });
  });
  return { server, url: await listen(server), requests, usage };
}

/** The step summary's line for a live case's spend. */
export const liveUsageLine = (model: string, usage: LiveUsage & { calls: number; refused: number }) =>
  `model ${model}: ${usage.calls} calls (${usage.refused} refused), ` +
  `${usage.input} input, ${usage.output} output, ${usage.cacheRead} cache read, ` +
  `${usage.cacheWrite} cache write tokens; at most $${priced(usage).toFixed(4)} at Opus rates\n`;
