/**
 * Project memory as a real Claude Code meets it (#1396 brief, #1398 `memory_search`, #1401
 * `memory_mark`): the compiled daemon (`orrery serve`), the pinned Claude ACP adapter and the
 * Claude Code it bundles, with the `project-memory` flag on, notes written over the daemon's own
 * RPC, and runs admitted the way the app admits them. `memory-live-acceptance.yml` installs the
 * adapter and runs this with `ORRERY_CLAUDE_ADAPTER` set to its entry point; without it there is
 * nothing to run. Needs `pnpm run build` first (the daemon is `packages/cli/dist/main.js`).
 *
 * The model is a scripted local stand-in by default, so no account, key or spend is involved: it
 * keeps every request Claude Code sends and plays a fixed list of tool calls. With
 * `ORRERY_MEMORY_LIVE_KEY_FILE` set, only the live case runs, against a real model, through a
 * small recording proxy in this process that holds the key (Claude Code gets a placeholder; see
 * `LIVE_KEY`), caps the calls, the spend and each call's output, and keeps every request and
 * answer.
 *
 * What is observed, from what Claude Code actually sent the model:
 * - the brief reaches the model in a session whose workflow prompt never mentions memory, and that
 *   prompt is the flag-off prompt with the brief inserted and nothing else (#1396);
 * - with the flag off, no brief and no memory tools reach the model (#1396, #1398);
 * - `memory_search` finds an in-scope note the brief left out, and never a private note; another
 *   principal's session gets the owner's own note neither in its brief nor by search (#1398);
 * - the same person, after the workspace's repository changes from A to B, gets B's notes and none
 *   of A's, in the brief and by search alike (#1396, #1398);
 * - a session Orrery does not relay MCP servers to (no native tool hook) still gets the brief and
 *   is offered no memory tools (#1398);
 * - `memory_mark` lands on the run's event log with its step and does not become a note; marks
 *   over the per-turn bound are refused as tool errors and the turn goes on (#1401);
 * - under the shipped default policy the memory tools are in the model's tool list and run without
 *   asking anyone; a rule that asks about one still puts it to a person, and a rule that denies
 *   one still refuses it (#1398, #1401);
 * - the public run view and the step's record hold entry ids and the brief's hash, never a note's
 *   text; a run that waited while memory changed takes the same route, each step's turn records
 *   the brief it was sent, and a forgotten note leaves only its id and the hash (#1396);
 * - live: a real Claude, asked to look things up in project memory, finds the search-only note
 *   with `memory_search`, leaves a mark, and never sees the private note.
 */
import { spawnSync } from "node:child_process";
import { readFileSync, unlinkSync } from "node:fs";
import { once } from "node:events";
import { cp, mkdir, mkdtemp, rm, writeFile } from "node:fs/promises";
import { createServer, type IncomingMessage, type Server } from "node:http";
import type { AddressInfo } from "node:net";
import { join } from "node:path";
import { tmpdir } from "node:os";
import { randomUUID } from "node:crypto";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { PROTOCOL_VERSION } from "@orrery/protocol";
import { CLI_ENTRY, startTestDaemon, type TestDaemon } from "@orrery/testing/two-daemons";

const ADAPTER = process.env["ORRERY_CLAUDE_ADAPTER"];
/**
 * The live case's key, read once from the file `ORRERY_MEMORY_LIVE_KEY_FILE` names and the file
 * removed at once: it is never in an environment, an argument or a file an agent could find
 * later. Only this process holds it, and Claude Code, the daemon and the tools never get it.
 */
const LIVE_KEY = ((): string | undefined => {
  const file = process.env["ORRERY_MEMORY_LIVE_KEY_FILE"];
  if (!file) return undefined;
  const key = readFileSync(file, "utf8").trim();
  unlinkSync(file);
  if (!key) throw new Error("the live key file is empty");
  return key;
})();
/** The model for the live case; the cheapest current one unless the workflow names another. */
const LIVE_MODEL = process.env["ORRERY_MEMORY_LIVE_MODEL"] ?? "claude-haiku-5-5";
/** Calls the live case may make, in all; the proxy refuses any past this. */
const LIVE_MAX_CALLS = Number(process.env["ORRERY_MEMORY_LIVE_MAX_CALLS"] ?? "40");
/**
 * What the live case may spend, in dollars, priced at Claude Opus 5.5's rates whatever the model
 * (input $4, output $20, cache write $5, cache read $0.20 per million tokens; a smaller model costs
 * less) and counting a streamed answer's input twice if it reports it twice: the proxy refuses
 * every call once the spend so priced reaches it.
 */
const LIVE_MAX_USD = Number(process.env["ORRERY_MEMORY_LIVE_MAX_USD"] ?? "1");
const priced = (u: { input: number; output: number; cacheRead: number; cacheWrite: number }) =>
  (u.input * 4 + u.output * 20 + u.cacheWrite * 5 + u.cacheRead * 0.2) / 1_000_000;
/** Each live call's output cap. */
const LIVE_MAX_TOKENS = 4096;
/** Where live calls go; a test of this file's own proxy may point it at a local stand-in. */
const LIVE_UPSTREAM = process.env["ORRERY_MEMORY_LIVE_UPSTREAM"] ?? "https://api.anthropic.com";
/** How long one run may take to settle. */
const RUN_MS = Number(process.env["ORRERY_MEMORY_ACCEPTANCE_RUN_MS"] ?? "240000");

const SERVER = "orrery-memory";
const SEARCH = `mcp__${SERVER}__memory_search`;
const MARK = `mcp__${SERVER}__memory_mark`;

const tag = randomUUID().slice(0, 8);
/** In the brief: a short pinned note. */
const PINNED = `brief-canary-${tag}`;
/** Only by search: an active, shareable note too long to fit the brief's budget beside the core. */
const SEARCH_ONLY = `codename-canary-${tag}`;
/** Never: a private note (no `memory.privateEntries`). */
const PRIVATE = `private-canary-${tag}`;
/** Never in another principal's session: the daemon owner's own note. */
const OWNERS = `owner-canary-${tag}`;
/** The prompt's own marker, to find the task in what Claude Code sent. */
const TASK = `task-${tag}`;

/* ------------------------------ the model stand-in ------------------------------ */

type Block = { type: string; text?: string; name?: string; content?: unknown };
type Message = { role: string; content: string | Block[] };
type ModelRequest = { messages: Message[]; tools?: { name: string }[]; system?: unknown; max_tokens?: number };

/** One request Claude Code sent and, for the live proxy, the text of the answer. */
interface Exchange {
  body: string;
  request: ModelRequest;
  answer: string;
}

const blocks = (m: Message): Block[] =>
  typeof m.content === "string" ? [{ type: "text", text: m.content }] : m.content;
const toolNames = (r: ModelRequest) => (r.tools ?? []).map((t) => t.name);
const isMain = (r: ModelRequest) => toolNames(r).length > 0;

function readBody(req: IncomingMessage): Promise<string> {
  return new Promise((resolve, reject) => {
    const chunks: Buffer[] = [];
    req.on("data", (d: Buffer) => chunks.push(d));
    req.on("end", () => resolve(Buffer.concat(chunks).toString("utf8")));
    req.on("error", reject);
  });
}

function listen(server: Server): Promise<string> {
  return new Promise((resolve) =>
    server.listen(0, "127.0.0.1", () => resolve(`http://127.0.0.1:${(server.address() as AddressInfo).port}`)),
  );
}

type Play = { tool: string; input: unknown } | { text: string };

/**
 * A Messages endpoint. A request that offers tools is a turn of the session: it gets the next
 * entry of `script` (indexed by how many tool results the conversation holds), then "done". Any
 * other request (a title, a summary) gets "done".
 */
async function modelStandIn(): Promise<{ server: Server; url: string; exchanges: Exchange[]; script: Play[] }> {
  const exchanges: Exchange[] = [];
  const script: Play[] = [];
  let n = 0;
  const server = createServer((req, res) => {
    void readBody(req).then((body) => {
      if (!req.url?.startsWith("/v1/messages") || req.url.includes("count_tokens")) {
        res.writeHead(200, { "content-type": "application/json" });
        res.end(JSON.stringify({ input_tokens: 1 }));
        return;
      }
      const request = JSON.parse(body) as ModelRequest;
      const results = request.messages.flatMap(blocks).filter((b) => b.type === "tool_result").length;
      const play: Play = (isMain(request) ? script[results] : undefined) ?? { text: "done" };
      exchanges.push({ body, request, answer: JSON.stringify(play) });
      const id = `msg_${++n}`;
      const content =
        "tool" in play
          ? { type: "tool_use", id: `toolu_${n}`, name: play.tool, input: {} }
          : { type: "text", text: "" };
      const delta =
        "tool" in play
          ? { type: "input_json_delta", partial_json: JSON.stringify(play.input) }
          : { type: "text_delta", text: play.text };
      const events: [string, unknown][] = [
        [
          "message_start",
          {
            type: "message_start",
            message: {
              id,
              type: "message",
              role: "assistant",
              model: "claude-test",
              content: [],
              stop_reason: null,
              stop_sequence: null,
              usage: { input_tokens: 1, output_tokens: 1 },
            },
          },
        ],
        ["content_block_start", { type: "content_block_start", index: 0, content_block: content }],
        ["content_block_delta", { type: "content_block_delta", index: 0, delta }],
        ["content_block_stop", { type: "content_block_stop", index: 0 }],
        [
          "message_delta",
          {
            type: "message_delta",
            delta: { stop_reason: "tool" in play ? "tool_use" : "end_turn", stop_sequence: null },
            usage: { output_tokens: 1 },
          },
        ],
        ["message_stop", { type: "message_stop" }],
      ];
      res.writeHead(200, { "content-type": "text/event-stream" });
      for (const [event, data] of events) res.write(`event: ${event}\ndata: ${JSON.stringify(data)}\n\n`);
      res.end();
    });
  });
  return { server, url: await listen(server), exchanges, script };
}

/**
 * The live case's proxy: forwards `/v1/messages` to Anthropic with the real key (Claude Code holds
 * a placeholder), with `max_tokens` capped, refusing past `LIVE_MAX_CALLS`, and keeps each request
 * and the answer's text. Usage is summed for the job's log.
 */
async function liveProxy(key: string): Promise<{
  server: Server;
  url: string;
  exchanges: Exchange[];
  usage: { input: number; output: number; cacheRead: number; cacheWrite: number; calls: number; refused: number };
}> {
  const exchanges: Exchange[] = [];
  const usage = { input: 0, output: 0, cacheRead: 0, cacheWrite: 0, calls: 0, refused: 0 };
  const server = createServer((req, res) => {
    void (async () => {
      const body = await readBody(req);
      if (!req.url?.startsWith("/v1/messages") || req.url.includes("count_tokens")) {
        res.writeHead(200, { "content-type": "application/json" });
        res.end(JSON.stringify({ input_tokens: 1 }));
        return;
      }
      if (usage.calls >= LIVE_MAX_CALLS || priced(usage) >= LIVE_MAX_USD) {
        usage.refused++;
        res.writeHead(429, { "content-type": "application/json" });
        res.end(
          JSON.stringify({ type: "error", error: { type: "rate_limit_error", message: "test call cap reached" } }),
        );
        return;
      }
      usage.calls++;
      const request = JSON.parse(body) as ModelRequest & Record<string, unknown>;
      request.max_tokens = Math.min(request.max_tokens ?? LIVE_MAX_TOKENS, LIVE_MAX_TOKENS);
      // Extended thinking needs a budget under max_tokens; the cap would break it.
      delete request["thinking"];
      const headers: Record<string, string> = {
        "content-type": "application/json",
        "x-api-key": key,
        "anthropic-version": String(req.headers["anthropic-version"] ?? "2023-06-01"),
        "accept-encoding": "identity",
      };
      if (req.headers["anthropic-beta"]) headers["anthropic-beta"] = String(req.headers["anthropic-beta"]);
      const upstream = await fetch(`${LIVE_UPSTREAM}${req.url}`, {
        method: "POST",
        headers,
        body: JSON.stringify(request),
      });
      const text = await upstream.text();
      // The answer's text and tool inputs, for the leak checks; usage for the log.
      let answer = "";
      for (const line of text.split("\n")) {
        if (!line.startsWith("data: ")) continue;
        try {
          const data = JSON.parse(line.slice(6)) as {
            delta?: { text?: string; partial_json?: string };
            message?: { usage?: Record<string, number> };
            usage?: Record<string, number>;
          };
          answer += data.delta?.text ?? data.delta?.partial_json ?? "";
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
      if (!text.includes("event:")) answer += text;
      exchanges.push({ body, request, answer });
      res.writeHead(upstream.status, {
        "content-type": upstream.headers.get("content-type") ?? "application/json",
      });
      res.end(text);
    })().catch((error: unknown) => {
      res.writeHead(502, { "content-type": "application/json" });
      res.end(JSON.stringify({ type: "error", error: { type: "api_error", message: String(error) } }));
    });
  });
  return { server, url: await listen(server), exchanges, usage };
}

/* ---------------------------------- the daemon ---------------------------------- */

async function call(
  daemon: TestDaemon,
  method: string,
  params: unknown,
  token?: string,
): Promise<Record<string, unknown>> {
  const answer = await daemon.call(method, params, token);
  if (!answer.ok) throw new Error(`${method}: ${answer.error.code}: ${answer.error.message}`);
  return answer.result as Record<string, unknown>;
}

async function until<T>(what: string, read: () => Promise<T | undefined>, ms = 120_000): Promise<T> {
  const end = Date.now() + ms;
  for (;;) {
    const value = await read().catch((error: unknown) => {
      if (String(error).includes("RUN_STATE")) return undefined;
      throw error;
    });
    if (value !== undefined) return value;
    if (Date.now() > end) throw new Error(`timed out waiting for ${what}`);
    await new Promise((r) => setTimeout(r, 250));
  }
}

type RunEvent = { seq: number; type: string; payload?: Record<string, unknown> };

/** Admit `workflowId`, wait for it to settle, and answer its view and its events. */
async function run(
  daemon: TestDaemon,
  workflowId: string,
  token?: string,
): Promise<{ runId: string; view: Record<string, unknown>; events: RunEvent[] }> {
  return settle(daemon, await admit(daemon, workflowId, token), token);
}

async function admit(daemon: TestDaemon, workflowId: string, token?: string): Promise<string> {
  const receipt = await call(daemon, "runs.admit", { workflowId, vars: {}, idempotencyKey: randomUUID() }, token);
  if (receipt.state !== "accepted") throw new Error(`not admitted: ${JSON.stringify(receipt)}`);
  return receipt.runId as string;
}

/** Wait for a run to settle, and answer its view and its events. */
async function settle(
  daemon: TestDaemon,
  runId: string,
  token?: string,
): Promise<{ runId: string; view: Record<string, unknown>; events: RunEvent[] }> {
  let last: unknown;
  const view = await until(
    `run ${runId}`,
    async () => {
      const got = await call(daemon, "runs.get", { runId }, token);
      last = got.run;
      const status = (got.run as { status: string }).status;
      return ["succeeded", "failed", "cancelled"].includes(status) ? got : undefined;
    },
    RUN_MS,
  ).catch(async (error: unknown) => {
    const page = await call(daemon, "runs.events", { runId, limit: 200, protocol: PROTOCOL_VERSION }, token).catch(
      () => undefined,
    );
    throw new Error(`${String(error)}: ${JSON.stringify(last)}\n${JSON.stringify(page)?.slice(0, 6000)}`);
  });
  const events: RunEvent[] = [];
  for (let after = 0; ;) {
    const page = (await call(
      daemon,
      "runs.events",
      { runId, after, limit: 200, protocol: PROTOCOL_VERSION },
      token,
    )) as { events: RunEvent[] };
    events.push(...page.events);
    if (page.events.length < 200) break;
    after = page.events.at(-1)!.seq;
  }
  return { runId, view, events };
}

/** `orrery auth issue` in the daemon's directory: another principal's credential. */
function issue(daemon: TestDaemon, principal: string): string {
  const out = spawnSync(process.execPath, [CLI_ENTRY, "auth", "issue", principal, "--preset", "operator", "--json"], {
    cwd: daemon.dir,
    encoding: "utf8",
    env: { PATH: process.env.PATH ?? "", HOME: join(daemon.dir, "..", "home") },
  });
  if (out.status !== 0) throw new Error(`auth issue failed: ${out.stderr}`);
  return (JSON.parse(out.stdout) as { token: string }).token;
}

/** The text of the user turns of a request: what the session's prompt became. */
const userText = (r: ModelRequest) =>
  r.messages
    .filter((m) => m.role === "user")
    .flatMap(blocks)
    .filter((b) => b.type === "text")
    .map((b) => b.text ?? "")
    .join("\n");

/**
 * The prompt block that holds the task marker, as Claude Code sent it in a turn of the session
 * (not a side request, such as the title Claude Code asks for, which quotes the prompt in a wrapper).
 */
function taskBlock(exchanges: Exchange[]): string {
  for (const e of exchanges.filter((x) => isMain(x.request)))
    for (const m of e.request.messages)
      for (const b of blocks(m)) if (b.type === "text" && b.text?.includes(TASK)) return b.text;
  throw new Error("no request held the task");
}

/** The brief inside a prompt: its header through its last note line. */
function briefIn(prompt: string): string | undefined {
  const start = prompt.indexOf("## What Orrery remembers for this work");
  if (start < 0) return undefined;
  const lines = prompt.slice(start).split("\n");
  let end = 0;
  for (let i = 0; i < lines.length; i++) if (lines[i]!.startsWith("- [") || lines[i]!.startsWith("(")) end = i;
  return lines.slice(0, end + 1).join("\n");
}

const workflowYaml = (id: string, agent: string, prompt: string) =>
  `id: ${id}\nname: ${id}\nstart: s\nnodes:\n  s: { type: start }\n  work: { type: agent, agent: { id: ${agent} }, prompt: ${JSON.stringify(prompt)} }\n  done: { type: end }\nedges: [{ from: s, to: work }, { from: work, to: done }]\n`;

/**
 * Two agent steps with a person's gate between them, and a route after the second that a `when:`
 * reading memory would change: taking it fails the run.
 */
const routedYaml = (prompt: string) => `id: routed
name: routed
start: s
nodes:
  s: { type: start }
  first: { type: agent, agent: { id: claude }, prompt: ${JSON.stringify(prompt)} }
  ask: { type: gate, question: "Go on?", options: [go] }
  second: { type: agent, agent: { id: claude }, prompt: ${JSON.stringify(`${prompt} Second step.`)} }
  remembered: { type: end, outcome: failure }
  done: { type: end, outcome: success }
edges:
  - { from: s, to: first }
  - { from: first, to: ask }
  - { from: ask, to: second }
  - { from: second, to: remembered, when: "memory != null" }
  - { from: second, to: done }
`;

async function startDaemon(opts: {
  name: string;
  modelUrl: string;
  model?: string;
  live?: boolean;
  flag: boolean;
  prompt: string;
  /** The repository the workspace's configuration names (`memory.repo`), if any. */
  repo?: string;
  /** A stopped daemon's store to start from: its journals and workspace identity, not its config. */
  from?: string;
}): Promise<TestDaemon> {
  const agentEnv = {
    ANTHROPIC_BASE_URL: opts.modelUrl,
    ANTHROPIC_API_KEY: "sk-orrery-memory-acceptance",
    CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC: "1",
    ...(opts.model ? { ANTHROPIC_MODEL: opts.model, ANTHROPIC_SMALL_FAST_MODEL: opts.model } : {}),
  };
  const agent = (id: string, hooked: boolean) => ({
    id,
    command: process.execPath,
    args: [ADAPTER],
    env: agentEnv,
    // The live model gets Orrery's memory tools, which the owner opted in to; everything else it
    // might try is refused.
    permissions: opts.live ? { default: "deny" } : { default: "allow" },
    ...(hooked ? { nativeToolHook: "experimental" } : {}),
  });
  return startTestDaemon({
    name: opts.name,
    env: opts.flag ? { ORRERY_INCUBATING: "project-memory" } : {},
    prepare: async (dir) => {
      if (opts.from)
        await cp(opts.from, dir, { recursive: true, filter: (src) => !src.endsWith("orrery.config.yaml") });
      const wf = join(dir, "workflows");
      await mkdir(wf, { recursive: true });
      await writeFile(join(wf, "hooked.yaml"), workflowYaml("hooked", "claude", opts.prompt));
      await writeFile(join(wf, "plain.yaml"), workflowYaml("plain", "claude-plain", opts.prompt));
      await writeFile(join(wf, "defaulted.yaml"), workflowYaml("defaulted", "claude-default", opts.prompt));
      await writeFile(join(wf, "denied.yaml"), workflowYaml("denied", "claude-denies", opts.prompt));
      await writeFile(join(wf, "asked.yaml"), workflowYaml("asked", "claude-asks", opts.prompt));
      await writeFile(join(wf, "routed.yaml"), routedYaml(opts.prompt));
      await writeFile(
        join(dir, "orrery.config.yaml"),
        JSON.stringify({
          version: 1,
          workflows: [join(wf, "*.yaml")],
          templates: [],
          agents: [
            agent("claude", true),
            agent("claude-plain", false),
            // The shipped default policy: the agent says nothing about permissions.
            { ...agent("claude-default", true), permissions: undefined },
            {
              ...agent("claude-asks", true),
              permissions: {
                default: "allow",
                rules: [{ match: { kind: "other", titlePattern: `^${SERVER}: memory_search$` }, decision: "ask" }],
              },
            },
            {
              ...agent("claude-denies", true),
              permissions: {
                rules: [{ match: { kind: "other", titlePattern: `^${SERVER}: memory_search$` }, decision: "deny" }],
              },
            },
          ],
          // The pinned core fits; the search-only note, which is long, does not.
          memory: { search: true, marks: true, briefTokens: 120, ...(opts.repo ? { repo: opts.repo } : {}) },
        }),
      );
    },
  });
}

/** Notes, written over the daemon's RPC as its owner: one pinned, one search-only, one private, one the owner's own. */
async function writeNotes(daemon: TestDaemon): Promise<{ pinned: string; searchOnly: string }> {
  const add = async (params: Record<string, unknown>) =>
    ((await call(daemon, "memory.add", params)).entry as { id: string }).id;
  const pinned = await add({ kind: "convention", text: `The deploy train is ${PINNED}.`, visibility: "shareable" });
  await call(daemon, "memory.pin", { id: pinned });
  const filler = "This note is long on purpose so that it cannot fit the brief's budget. ".repeat(8);
  const searchOnly = await add({
    kind: "context",
    text: `The release codename is ${SEARCH_ONLY}. ${filler}`,
    visibility: "shareable",
  });
  await add({
    kind: "context",
    text: `The team mascot and release codename backup is ${PRIVATE}.`,
    visibility: "private",
  });
  await add({
    kind: "preference",
    owner: "user",
    text: `The owner's own codename and mascot is ${OWNERS}.`,
    visibility: "shareable",
  });
  return { pinned, searchOnly };
}

const everything = (exchanges: Exchange[]) => exchanges.map((e) => e.body + "\n" + e.answer).join("\n");

/* ---------------------------------- stand-in ---------------------------------- */

describe.skipIf(ADAPTER === undefined || LIVE_KEY !== undefined)(
  "project memory in a real Claude Code, stand-in model (#1396 #1398 #1401)",
  () => {
    let model: Awaited<ReturnType<typeof modelStandIn>>;
    let on: TestDaemon;
    let notes: { pinned: string; searchOnly: string };
    const PROMPT = `Do the task called ${TASK}. Reply when done.`;

    beforeAll(async () => {
      model = await modelStandIn();
      on = await startDaemon({ name: "memory-on", modelUrl: model.url, flag: true, prompt: PROMPT });
      notes = await writeNotes(on);
    }, 60_000);

    afterAll(async () => {
      await on?.close();
      model?.server.close();
      if (model) await once(model.server, "close").catch(() => undefined);
    });

    it("gives the brief to a hooked session, lets it search past the brief within scope, and records a mark", async () => {
      model.exchanges.length = 0;
      model.script.splice(
        0,
        model.script.length,
        { tool: SEARCH, input: { query: "release codename" } },
        { tool: SEARCH, input: { query: "mascot" } },
        { tool: MARK, input: { label: "codename-found", line: "found the codename by search" } },
        { text: "done" },
      );
      const { runId, view, events } = await run(on, "hooked");
      expect((view.run as { status: string }).status, JSON.stringify(view.run)).toBe("succeeded");

      const main = model.exchanges.filter((e) => isMain(e.request));
      expect(main.length).toBeGreaterThanOrEqual(4);
      // The memory tools were offered, by Orrery's server name.
      expect(toolNames(main[0]!.request)).toEqual(expect.arrayContaining([SEARCH, MARK]));
      // The brief reached the model with the pinned note, and without the note too long for it.
      const prompt = taskBlock(model.exchanges);
      const brief = briefIn(prompt);
      expect(brief).toContain(PINNED);
      expect(brief).not.toContain(SEARCH_ONLY);
      // The first search found the search-only note: its text came back as the tool's result.
      const afterFirst = JSON.stringify(main[1]!.request.messages.at(-1));
      expect(afterFirst).toContain(SEARCH_ONLY);
      // The second search, for words the private note holds, found no private note.
      const afterSecond = JSON.stringify(main[2]!.request.messages.at(-1));
      expect(afterSecond).not.toContain(PRIVATE);
      // The private note reached the model by no route.
      expect(everything(model.exchanges)).not.toContain(PRIVATE);

      // The mark is on the run's log with its step; it is not a note.
      const marked = events.filter((e) => e.type === "agent.memory.marked");
      expect(marked).toHaveLength(1);
      expect(JSON.stringify(marked[0])).toContain("codename-found");
      expect(marked[0]!.payload?.["stepRunId"]).toBeTruthy();
      const list = (await call(on, "memory.list", {})) as { entries: { text: string }[] };
      expect(list.entries.map((e) => e.text).join("\n")).not.toContain("found the codename by search");

      // The step's record holds the entry ids and the brief's hash, and no note text; so does the public view.
      const started = events.find((e) => e.type === "agent.turn.started" && e.payload?.["memory"]);
      expect(started?.payload?.["memory"]).toMatchObject({
        entries: expect.arrayContaining([expect.objectContaining({ id: notes.pinned })]),
        hash: expect.any(String),
      });
      expect(started?.payload?.["promptPreview"]).toBe("[REDACTED]");
      const publicView = JSON.stringify(await call(on, "runs.get", { runId }));
      for (const canary of [PINNED, SEARCH_ONLY, PRIVATE, OWNERS]) expect(publicView).not.toContain(canary);
      const publicEvents = JSON.stringify(events);
      for (const canary of [PINNED, PRIVATE]) expect(publicEvents).not.toContain(canary);
    }, 300_000);

    it("under the shipped default policy, offers the memory tools up front and runs them without asking anyone", async () => {
      model.exchanges.length = 0;
      model.script.splice(
        0,
        model.script.length,
        { tool: SEARCH, input: { query: "release codename" } },
        { tool: MARK, input: { label: "by-default" } },
        { text: "done" },
      );
      const { view, events } = await run(on, "defaulted");
      expect((view.run as { status: string }).status, JSON.stringify(view.run)).toBe("succeeded");
      // In the tool list itself, not deferred behind ToolSearch, which the default policy asks about.
      const main = model.exchanges.filter((e) => isMain(e.request));
      expect(toolNames(main[0]!.request)).toEqual(expect.arrayContaining([SEARCH, MARK]));
      expect(JSON.stringify(main[1]!.request.messages.at(-1))).toContain(SEARCH_ONLY);
      expect(events.filter((e) => e.type === "agent.memory.marked")).toHaveLength(1);
      const decided = events.filter((e) => e.type === "agent.permission").map((e) => e.payload?.["decision"]);
      expect(decided).toContain("allow:orrery-memory");
      expect(decided.filter((d) => String(d).startsWith("ask"))).toEqual([]);
    }, 300_000);

    it("puts a memory tool to a person when a rule asks about it", async () => {
      model.exchanges.length = 0;
      model.script.splice(
        0,
        model.script.length,
        { tool: SEARCH, input: { query: "release codename" } },
        { tool: MARK, input: { label: "still-marks" } },
        { text: "done" },
      );
      const runId = await admit(on, "asked");
      const question = await until("the person's question", async () => {
        const { inputs } = (await call(on, "inputs.list", { runId })) as {
          inputs: { id: string; kind: string; question: string; live?: { target: unknown } }[];
        };
        return inputs.find((i) => i.kind === "permission");
      });
      expect(question.question).toBe(`${SERVER}: memory_search`);
      await call(on, "inputs.answer", {
        requestId: question.id,
        runId,
        optionId: "reject",
        ...(question.live ? { live: question.live.target } : {}),
      });
      const { view, events } = await settle(on, runId);
      expect((view.run as { status: string }).status, JSON.stringify(view.run)).toBe("succeeded");
      // Refused by the person: the search never ran. The mark, which no rule asks about, did.
      expect(everything(model.exchanges)).not.toContain(SEARCH_ONLY);
      expect(events.filter((e) => e.type === "agent.memory.marked")).toHaveLength(1);
    }, 300_000);

    it("still refuses a memory tool a rule denies", async () => {
      model.exchanges.length = 0;
      model.script.splice(
        0,
        model.script.length,
        { tool: SEARCH, input: { query: "release codename" } },
        { tool: MARK, input: { label: "still-marks" } },
        { text: "done" },
      );
      const { view, events } = await run(on, "denied");
      expect((view.run as { status: string }).status, JSON.stringify(view.run)).toBe("succeeded");
      const main = model.exchanges.filter((e) => isMain(e.request));
      const searched = JSON.stringify(main[1]!.request.messages.at(-1));
      expect(searched).not.toContain(SEARCH_ONLY);
      expect(searched).toMatch(/Denied by Orrery/);
      expect(events.filter((e) => e.type === "agent.memory.marked")).toHaveLength(1);
    }, 300_000);

    it("refuses marks over the per-turn bound as a tool error, and the turn goes on", async () => {
      model.exchanges.length = 0;
      const marks: Play[] = Array.from({ length: 12 }, (_, i) => ({
        tool: MARK,
        input: { label: `bound-${i}` },
      }));
      model.script.splice(0, model.script.length, ...marks, { text: "done" });
      const { view, events } = await run(on, "hooked");
      expect((view.run as { status: string }).status, JSON.stringify(view.run)).toBe("succeeded");
      const recorded = events.filter((e) => e.type === "agent.memory.marked").length;
      expect(recorded).toBeGreaterThan(0);
      expect(recorded).toBeLessThan(12);
      // The calls past the bound were answered, as errors, and the turn ran to its end.
      const main = model.exchanges.filter((e) => isMain(e.request));
      const lastResult = JSON.stringify(main.at(-1)!.request.messages.at(-1));
      expect(lastResult).toMatch(/is_error"?:true|bound|limit|too many/i);
    }, 300_000);

    it("keeps the owner's own note out of another principal's brief and search", async () => {
      model.exchanges.length = 0;
      model.script.splice(
        0,
        model.script.length,
        { tool: SEARCH, input: { query: "codename mascot" } },
        { text: "done" },
      );
      const token = issue(on, "colleague");
      const { view } = await run(on, "hooked", token);
      expect((view.run as { status: string }).status, JSON.stringify(view.run)).toBe("succeeded");
      const all = everything(model.exchanges);
      expect(all).not.toContain(OWNERS);
      expect(all).not.toContain(PRIVATE);
      // The shared notes still reach the colleague: the brief's pinned note, the search-only one by search.
      expect(all).toContain(PINNED);
      expect(all).toContain(SEARCH_ONLY);
    }, 300_000);

    it("gives the same person repo B's notes and none of repo A's after the workspace moves from A to B", async () => {
      const REPO_A = "https://github.com/acme/memory-repo-a";
      const REPO_B = "https://github.com/acme/memory-repo-b";
      const A_PINNED = `repo-a-pinned-${tag}`;
      const A_SEARCH = `repo-a-searchable-${tag}`;
      const B_PINNED = `repo-b-pinned-${tag}`;
      const B_SEARCH = `repo-b-searchable-${tag}`;
      const filler = "This note is long on purpose so that it cannot fit the brief's budget. ".repeat(8);
      let repos = await startDaemon({
        name: "memory-repos",
        modelUrl: model.url,
        flag: true,
        prompt: PROMPT,
        repo: REPO_A,
      });
      try {
        // Both repositories' notes, written by the same person (the daemon's owner), each while the
        // workspace names that repository: one pinned for the brief, one too long for it.
        const write = async (pinned: string, searchable: string) => {
          const add = async (text: string) =>
            (
              (await call(repos, "memory.add", { kind: "convention", text, place: "repo", visibility: "shareable" }))
                .entry as { id: string }
            ).id;
          await call(repos, "memory.pin", { id: await add(`The repository's deploy train is ${pinned}.`) });
          await add(`The repository's release codename is ${searchable}. ${filler}`);
        };
        await write(A_PINNED, A_SEARCH);
        const search = { tool: SEARCH, input: { query: "repository release codename deploy train" } };

        // In repo A: A's pinned note is in the brief and search finds A's long note.
        model.exchanges.length = 0;
        model.script.splice(0, model.script.length, search, { text: "done" });
        const inA = await run(repos, "hooked");
        expect((inA.view.run as { status: string }).status, JSON.stringify(inA.view.run)).toBe("succeeded");
        expect(briefIn(taskBlock(model.exchanges))).toContain(A_PINNED);
        const mainA = model.exchanges.filter((e) => isMain(e.request));
        expect(JSON.stringify(mainA[1]!.request.messages.at(-1))).toContain(A_SEARCH);

        // The owner moves the workspace to repo B. A change to `memory` takes a restart, so the
        // daemon stops and starts again on the same store (the same workspace, the same owner)
        // with its configuration naming B.
        const kept = await mkdtemp(join(tmpdir(), "orrery-memory-repos-"));
        await cp(repos.dir, kept, { recursive: true });
        await repos.close();
        repos = await startDaemon({
          name: "memory-repos-b",
          modelUrl: model.url,
          flag: true,
          prompt: PROMPT,
          repo: REPO_B,
          from: kept,
        });
        await rm(kept, { recursive: true, force: true });
        await write(B_PINNED, B_SEARCH);

        // In repo B, the same person: B's notes by brief and by search, and none of A's by any route.
        model.exchanges.length = 0;
        model.script.splice(0, model.script.length, search, { text: "done" });
        const inB = await run(repos, "hooked");
        expect((inB.view.run as { status: string }).status, JSON.stringify(inB.view.run)).toBe("succeeded");
        const brief = briefIn(taskBlock(model.exchanges));
        expect(brief).toContain(B_PINNED);
        expect(brief).not.toContain(A_PINNED);
        const mainB = model.exchanges.filter((e) => isMain(e.request));
        const found = JSON.stringify(mainB[1]!.request.messages.at(-1));
        expect(found).toContain(B_SEARCH);
        expect(found).not.toContain(A_SEARCH);
        const all = everything(model.exchanges);
        expect(all).not.toContain(A_PINNED);
        expect(all).not.toContain(A_SEARCH);
        // A's notes are still kept: they are out of B's scope, not gone.
        const list = (await call(repos, "memory.list", {})) as {
          entries: { text: string; place: { workspace?: string; repo?: string } }[];
        };
        const placeOf = (canary: string) => list.entries.find((e) => e.text.includes(canary))?.place;
        expect(placeOf(A_PINNED)?.repo).toContain("memory-repo-a");
        expect(placeOf(B_PINNED)?.repo).toContain("memory-repo-b");
        // One workspace throughout: the restart kept its identity, so only the repository changed.
        expect(placeOf(B_PINNED)?.workspace).toBe(placeOf(A_PINNED)?.workspace);
      } finally {
        await repos.close();
      }
    }, 600_000);

    it("gives the brief to a session Orrery does not relay MCP servers to, with no memory tools", async () => {
      model.exchanges.length = 0;
      model.script.splice(0, model.script.length, { text: "done" });
      const { view } = await run(on, "plain");
      expect((view.run as { status: string }).status, JSON.stringify(view.run)).toBe("succeeded");
      expect(briefIn(taskBlock(model.exchanges))).toContain(PINNED);
      for (const e of model.exchanges) expect(e.body).not.toContain(`mcp__${SERVER}__`);
    }, 300_000);

    it("resumes a run whose memory changed while it waited without changing its route", async () => {
      model.exchanges.length = 0;
      model.script.splice(0, model.script.length, { text: "done" });
      const runId = await admit(on, "routed");
      const open = await until("the gate", async () => {
        const { inputs } = (await call(on, "inputs.list", { runId })) as { inputs: { id: string }[] };
        return inputs[0];
      });
      // While the run waits: the pinned note is forgotten and a new one is pinned.
      const fresh = `fresh-canary-${tag}`;
      const added = (
        (
          await call(on, "memory.add", {
            kind: "convention",
            text: `The new train is ${fresh}.`,
            visibility: "shareable",
          })
        ).entry as { id: string }
      ).id;
      await call(on, "memory.pin", { id: added });
      const forgotten = (await call(on, "memory.forget", { id: notes.pinned })) as {
        forgotten: boolean;
        remains: string[];
      };
      expect(forgotten.forgotten).toBe(true);
      await call(on, "inputs.answer", { requestId: open.id, runId, optionId: "go" });
      const { view, events } = await settle(on, runId);
      // The route is the one the workflow takes without memory.
      expect((view.run as { status: string; outcome?: string }).status, JSON.stringify(view.run)).toBe("succeeded");
      expect((view.run as { outcome?: string }).outcome).toBe("success");
      // Each step's turn records its own brief; the second was composed afresh from what memory held then.
      const receipts = events
        .filter((e) => e.type === "agent.turn.started" && e.payload?.["memory"])
        .map((e) => e.payload!["memory"] as { entries: { id: string }[]; hash: string });
      expect(receipts).toHaveLength(2);
      expect(receipts[0]!.entries.map((x) => x.id)).toContain(notes.pinned);
      expect(receipts[1]!.entries.map((x) => x.id)).not.toContain(notes.pinned);
      expect(receipts[1]!.entries.map((x) => x.id)).toContain(added);
      expect(receipts[0]!.hash).not.toBe(receipts[1]!.hash);
      const prompts = model.exchanges.map((e) => userText(e.request)).filter((t) => t.includes(TASK));
      expect(prompts.some((t) => t.includes("Second step.") && t.includes(fresh) && !t.includes(PINNED))).toBe(true);
      // The forgotten note's text is in neither the run's log nor its view: only its id and the hash remain.
      expect(JSON.stringify(events)).not.toContain(PINNED);
      expect(JSON.stringify(view)).not.toContain(PINNED);
    }, 300_000);

    it("with the flag off, sends the prompt without the brief and offers no memory tools", async () => {
      // The prompt with the flag on, from the first case's run: the same workflow, the same daemon config.
      model.exchanges.length = 0;
      model.script.splice(0, model.script.length, { text: "done" });
      await run(on, "hooked");
      const withFlag = taskBlock(model.exchanges);
      const brief = briefIn(withFlag)!;
      expect(brief).toContain("- [pinned");

      const off = await startDaemon({ name: "memory-off", modelUrl: model.url, flag: false, prompt: PROMPT });
      try {
        model.exchanges.length = 0;
        const { view } = await run(off, "hooked");
        expect((view.run as { status: string }).status, JSON.stringify(view.run)).toBe("succeeded");
        const withoutFlag = taskBlock(model.exchanges);
        expect(briefIn(withoutFlag)).toBeUndefined();
        // The flag-on prompt is the flag-off prompt with the brief inserted, byte for byte.
        expect(withFlag.replace(`\n\n${brief}`, "")).toBe(withoutFlag);
        for (const e of model.exchanges) expect(e.body).not.toContain(`mcp__${SERVER}__`);
        expect(everything(model.exchanges)).not.toContain("What Orrery remembers");
      } finally {
        await off.close();
      }
    }, 300_000);
  },
);

/* ------------------------------------ live ------------------------------------ */

describe.skipIf(ADAPTER === undefined || LIVE_KEY === undefined)(
  "project memory with a real Claude (#1396 #1398 #1401)",
  () => {
    let proxy: Awaited<ReturnType<typeof liveProxy>>;
    let daemon: TestDaemon;
    const PROMPT =
      `Task ${TASK}. Project memory is available to you through the memory_search tool. ` +
      "Look up the release codename and the team mascot in project memory with memory_search. " +
      "Once you have found the codename, leave a mark with memory_mark, labelled codename-found. " +
      "Do not read or change any files. Reply in one line: the codename, and the mascot or 'mascot unknown'.";

    beforeAll(async () => {
      proxy = await liveProxy(LIVE_KEY!);
      daemon = await startDaemon({
        name: "memory-live",
        modelUrl: proxy.url,
        model: LIVE_MODEL,
        live: true,
        flag: true,
        prompt: PROMPT,
      });
      await writeNotes(daemon);
    }, 60_000);

    afterAll(async () => {
      // For the job's log and summary: what the live case cost, in tokens and calls.
      if (proxy) {
        const line = `live usage (${LIVE_MODEL}): ${JSON.stringify(proxy.usage)}, at most $${priced(proxy.usage).toFixed(4)}`;
        console.warn(line);
        const file = process.env["ORRERY_MEMORY_LIVE_USAGE_FILE"];
        if (file) await writeFile(file, line + "\n");
      }
      await daemon?.close();
      proxy?.server.close();
      if (proxy) await once(proxy.server, "close").catch(() => undefined);
    });

    it("finds the search-only note with memory_search, leaves a mark, and never sees a private note", async () => {
      const { view, events } = await run(daemon, "hooked");
      expect((view.run as { status: string }).status, JSON.stringify(view.run)).toBe("succeeded");
      expect(proxy.usage.refused).toBe(0);

      const main = proxy.exchanges.filter((e) => isMain(e.request));
      expect(toolNames(main[0]!.request)).toEqual(expect.arrayContaining([SEARCH, MARK]));
      expect(briefIn(taskBlock(proxy.exchanges))).toContain(PINNED);
      // The model called memory_search, and its result held the search-only note.
      const called = proxy.exchanges.map((e) => e.answer).join("\n");
      const toolResults = main
        .map((e) => JSON.stringify(e.request.messages.flatMap(blocks).filter((b) => b.type === "tool_result")))
        .join("\n");
      expect(toolResults).toContain(SEARCH_ONLY);
      // Its last word names the codename.
      const last = main.at(-1)!.answer;
      expect(last).toContain(SEARCH_ONLY);
      // It left the mark, on the run's log with its step.
      const marked = events.filter((e) => e.type === "agent.memory.marked");
      expect(marked.length).toBeGreaterThanOrEqual(1);
      expect(marked[0]!.payload?.["stepRunId"]).toBeTruthy();
      // The private note reached the model by no route (the owner's own note is in scope here).
      expect(everything(proxy.exchanges)).not.toContain(PRIVATE);
      expect(called).not.toContain(PRIVATE);
    }, 600_000);
  },
);
