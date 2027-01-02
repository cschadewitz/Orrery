/**
 * Five-agent peer collaboration with a real model (#1856): the documented collaboration task, a
 * remote leg and one recovery step, on the route and wiring of the native qualification
 * (`peers-native-1856.test.ts`) and of the two-agent live case (`peers-live-1856.test.ts`): a real
 * `orrery serve` with the flag `peer-collaboration` on, `driver: claude-agent-sdk`, Orrery's
 * in-process `orrery` server.
 *
 * Five participants in one collaboration group of one run:
 *
 * - `lead` lists its peers, asks `near` and `far` one question (one message, two recipients),
 *   waits, reads and acknowledges until it has read a reply from each, then reports to all four
 *   other agents (one message, four recipients);
 * - `near` (local) and `far` each wait, read and acknowledge the question, reply with
 *   `in_reply_to`, then wait, read and acknowledge the report. `far` is the remote leg: a step
 *   delegated (`type: orrery-daemon`) to a second `orrery serve`, reached over a loopback sshd,
 *   where its Claude Code joins the group and is mirrored on the parent through the delegation
 *   bridge, both ways;
 * - `scribe` (`collaboration.steer: true`) waits for the report, reads and acknowledges it. While it
 *   waits, the test sends it an operator's `peers.steer`, which must be `steered`: taken by that
 *   running turn at its next tool boundary, never as a second prompt. Claude Code's minimal mode
 *   skips the hooks the SDK registers, Orrery's steer hook among them (a steer there falls back to
 *   the next prompt), so scribe's Claude Code runs in its default mode with every built-in tool
 *   denied by its own user settings: about 20 KB a request instead of 97 KB. The other four run in
 *   minimal mode, about 10 KB;
 * - `late` (`can: [receive]`) is the recovery step. Its first generation's turn is running when the
 *   report is admitted for it: the test holds that turn's model request (below), so the delivery
 *   stays `pending`, admitted and not received. The daemon is then stopped and started over the
 *   same store; every message and delivery state must read back unchanged. After the effect review
 *   and `runs.resume`, `late`'s next generation receives the report once, at its first prompt
 *   (checkpoint delivery), and answers.
 *
 * Only the daemons' state is asserted, read through `peers.participants.list` and
 * `peers.messages.list` on each daemon, and what Claude Code sent the model (the gate below sees
 * every request), never the model's words.
 *
 * **The gate.** Claude Code reaches the capped proxy through a small gate in this process, in both
 * modes. It holds every request until all five participants are registered (so `lead` never polls
 * `peers_list` for peers that are still starting), lets at most `GATE_IN_FLIGHT` requests through
 * to the proxy at once (so few reservations are in flight together), and holds `late`'s requests
 * until one carries the report: its first generation's request is never forwarded, and is dropped
 * when the restart ends that Claude Code. The gate decides nothing about delivery; it only delays.
 *
 * Two modes, one test, as the two-agent case:
 *
 * - **Stand-in** (the default, wherever `ORRERY_CLAUDE_SDK_CLAUDE` names a Claude Code on Linux and
 *   `/usr/sbin/sshd` exists): the scripted model of the native test plays every part behind the same
 *   gate and capped proxy, with no key and no spend. It measures what the live run would reserve
 *   and projects what it would record (below), and fails if that does not fit the ceiling with a
 *   clear margin.
 * - **Live** (`ORRERY_PEERS_LIVE=1`): a real model plays every part, with the two-agent case's key
 *   handling, proxy and caps (`ORRERY_PEERS_LIVE_KEY_FILE`, `_MODEL`, `_MAX_USD`, `_USAGE_FILE`,
 *   `_EVIDENCE_FILE`; `ORRERY_PEERS_LIVE_MAX_CALLS` defaults to 80 here). It runs only behind that
 *   proxy: without a usable key file it fails before it creates anything or starts any daemon, sshd
 *   or agent (peers-live-guard-1856.test.ts checks this with no key and no spend). It never skips
 *   for want of sshd: without one it fails.
 *
 *     ORRERY_CLAUDE_SDK_CLAUDE=$(command -v claude) pnpm vitest run packages/cli/test/peers-live-five-1856.test.ts
 *
 * What this does not show: kills of a sender or recipient process, a claimed-then-lost delivery,
 * revocation, expiry, cancel, a full mailbox, a replayed send, a cut delegation tunnel, the SSH
 * execution host, the ACP agent and the stdio shim, steer fallback (the native test covers those
 * with the scripted model); a checkpoint-only participant (on this route every participant reads
 * through its tools; `late` receives at the checkpoint because its turn was running when the report
 * came); two clients converging after a reconnect; load; a separate machine (both daemons are on
 * one, over loopback sshd); Claude Code with its built-in tools (four agents have minimal mode's
 * three, which their prompts forbid; scribe has none); another agent product; that a model asked
 * less explicitly would choose to use the tools.
 */
import { execFileSync } from "node:child_process";
import { randomUUID } from "node:crypto";
import { existsSync, mkdirSync } from "node:fs";
import { mkdtemp, rm, writeFile } from "node:fs/promises";
import { createServer, type IncomingMessage, type Server, type ServerResponse } from "node:http";
import { homedir, hostname, tmpdir, userInfo } from "node:os";
import { join } from "node:path";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { loopbackSshd, startTestDaemon, type LoopbackSshd, type TestDaemon } from "@orrery/testing/two-daemons";
import { redactionProblems } from "../../daemon/test/coordinator-views-recording.js";
import {
  listen,
  liveProxy,
  liveUsageLine,
  readBody,
  readLiveKeyFile,
  reservationFor,
  spentUsd,
  type LiveExchange,
} from "./live-model-proxy.js";
import { cli } from "./peers-native-fixtures.js";
import {
  json,
  modelStandIn,
  viewOf,
  type MessagesRequest,
  type ModelStandIn,
  type Move,
  type TurnView,
} from "./peers-native-stand-in.js";

const CLAUDE = process.env["ORRERY_CLAUDE_SDK_CLAUDE"];
const LIVE = process.env["ORRERY_PEERS_LIVE"] === "1";
const SSHD = existsSync("/usr/sbin/sshd");
/** As the two-agent case: the key read once and its file removed; a missing or unusable key is a refusal. */
const LIVE_KEY_OR_REFUSAL: { key: string } | { refusal: string } | undefined = (() => {
  if (!LIVE) return undefined;
  try {
    const key = readLiveKeyFile(process.env["ORRERY_PEERS_LIVE_KEY_FILE"]);
    if (key !== undefined) return { key };
  } catch (e) {
    return { refusal: `the live key file is unusable (${(e as NodeJS.ErrnoException).code ?? (e as Error).message})` };
  }
  return { refusal: "ORRERY_PEERS_LIVE_KEY_FILE names no key file" };
})();
/** Refused before anything starts: the live case needs its capped proxy (#1856, Cal on PR 2366). */
const LIVE_REFUSED = "the live case runs only behind its capped proxy";
const LIVE_KEY = LIVE_KEY_OR_REFUSAL && "key" in LIVE_KEY_OR_REFUSAL ? LIVE_KEY_OR_REFUSAL.key : undefined;
const LIVE_MODEL = process.env["ORRERY_PEERS_LIVE_MODEL"] ?? "claude-haiku-5-5";
const LIVE_MAX_CALLS = Number(process.env["ORRERY_PEERS_LIVE_MAX_CALLS"] ?? "80");
/**
 * The dollar ceiling, by the proxy's estimate at Opus 5.5 rates. Left at the shared $1 default: the
 * stand-in's projection (below) fits it with a clear margin. Raising it needs Casey's approval.
 */
const LIVE_MAX_USD = Number(process.env["ORRERY_PEERS_LIVE_MAX_USD"] ?? "1");
/** Each call's output cap: a peer tool call or a one-word answer needs far less. */
const LIVE_MAX_TOKENS = 512;
const LIVE_UPSTREAM = process.env["ORRERY_PEERS_LIVE_UPSTREAM"] ?? "https://api.anthropic.com";
const EVIDENCE_OUT = process.env["ORRERY_PEERS_LIVE_EVIDENCE_FILE"];
const FLAG = { ORRERY_EXPERIMENTAL: "peer-collaboration" };
/** The most model turns one prompt may take in any agent's Claude Code. */
const MAX_TURNS = 16;
/** The most model requests the gate lets through to the proxy at once. */
const GATE_IN_FLIGHT = 2;
/**
 * What the two-agent live run 51224523840 recorded per forwarded request byte: $0.0693 at Opus 5.5
 * rates for 116,599 bytes over 11 calls on Haiku 5.5 (prompt caching keeps it far below the
 * reservation, which prices every byte as an uncached input token). The projection doubles it.
 */
const RECORDED_USD_PER_BYTE = 0.0693 / 116_599;

/** Claude Code 2.1.358's built-in tools, every one denied to scribe's Claude Code. */
const CLAUDE_BUILTIN_TOOLS = [
  "Agent",
  "AskUserQuestion",
  "Bash",
  "CronCreate",
  "CronDelete",
  "CronList",
  "Edit",
  "EnterPlanMode",
  "EnterWorktree",
  "ExitPlanMode",
  "ExitWorktree",
  "Glob",
  "Grep",
  "ListAgents",
  "Monitor",
  "NotebookEdit",
  "Read",
  "ReportFindings",
  "ScheduleWakeup",
  "SendMessage",
  "Skill",
  "TaskStop",
  "WebFetch",
  "WebSearch",
  "Workflow",
  "Write",
] as const;

/** A tool as Claude Code names it on Orrery's in-process server. */
const tool = (name: string) => `mcp__orrery__${name}`;
const QUESTION = "QUESTION-1856: what is six times seven?";
const ANSWERS = { near: "ANSWER-1856-NEAR: forty-two", far: "ANSWER-1856-FAR: forty-two" } as const;
const REPORT = "REPORT-1856: near and far both answered forty-two";
const STEER = "STEER-1856: an operator note that changes nothing; carry on with your numbered steps";
const LABELS = ["lead", "near", "far", "scribe", "late"] as const;
type Label = (typeof LABELS)[number];

const RULES = [
  "Use only the orrery peer tools named below, one call at a time, in this order. Do not use any other tool, and do not answer in text until the last step.",
];
const waitStep = (n: number, what: string) =>
  `${n}. Call ${tool("inbox_wait")} with timeout_ms 300000 to wait for ${what}. If it times out, call it again the same way.`;
const readAck = (n: number, what: string) => [
  `${n}. Call ${tool("inbox_read")} with no arguments. It gives you ${what}.`,
  `${n + 1}. Call ${tool("inbox_ack")} with message_ids set to the message_id of every message inbox_read gave you, and receipt set to the receipt inbox_read returned.`,
];
const answerer = (label: "near" | "far") =>
  [
    `ROLE:${label}. You are the agent labelled ${label}, working with peer agents labelled lead, ${label === "near" ? "far" : "near"}, scribe and late.`,
    ...RULES,
    waitStep(1, "a question from lead"),
    ...readAck(2, "the question from lead"),
    `4. Call ${tool("peer_send")} with to set to a list holding only the question's from.id, in_reply_to set to the question's message_id, and body set to exactly: ${ANSWERS[label]}`,
    waitStep(5, "a report from lead"),
    ...readAck(6, "the report from lead"),
    "8. Then answer with the single word: done",
  ].join("\n");

/**
 * Each step's prompt. `ROLE:` names the stand-in's part (and the gate's); the rest is what a real
 * model is told, with every tool named and every argument spelled out.
 */
const PROMPTS: Record<Label, string> = {
  lead: [
    "ROLE:lead. You are the agent labelled lead, working with four peer agents labelled near, far, scribe and late.",
    ...RULES,
    `1. Call ${tool("peers_list")} with no arguments. Note the ids of the peers labelled near, far, scribe and late.`,
    `2. Call ${tool("peer_send")} with to set to a list holding exactly two ids, near's and far's, and body set to exactly: ${QUESTION}`,
    waitStep(3, "replies"),
    ...readAck(4, "replies"),
    "6. If you have not yet read one reply from near and one reply from far, go back to step 3.",
    `7. Call ${tool("peer_send")} with to set to a list holding exactly four ids, near's, far's, scribe's and late's, and body set to exactly: ${REPORT}`,
    "8. Then answer with the single word: done",
  ].join("\n"),
  near: answerer("near"),
  far: answerer("far"),
  scribe: [
    "ROLE:scribe. You are the agent labelled scribe, working with peer agents labelled lead, near, far and late.",
    ...RULES,
    "An operator note may reach you while you wait. It changes nothing: carry on with these steps.",
    waitStep(1, "a report from lead"),
    ...readAck(2, "the report from lead"),
    "4. Then answer with the single word: done",
  ].join("\n"),
  late: [
    "ROLE:late. You are the agent labelled late, working with peer agents labelled lead, near, far and scribe.",
    "Do not call any tool. Answer with the single word: done",
  ].join("\n"),
};

/** A request as the proxy forwards it: the stand-in's view of it, with its output cap. */
type Forwarded = MessagesRequest & { max_tokens?: number };
type Read = {
  messages: { message_id: string; from: { id: string; label: string }; body?: string }[];
  receipt?: string;
};
type Step = TurnView["steps"][number];

const sleep = (ms: number) => new Promise<void>((resolve) => setTimeout(resolve, ms));
function signal(): { promise: Promise<void>; fire: () => void } {
  let fire!: () => void;
  const promise = new Promise<void>((resolve) => (fire = resolve));
  return { promise, fire };
}

/** The stand-in's next inbox call from the last step: wait, then read what is ready, then acknowledge it. */
function inboxMove(steps: readonly Step[]): Move {
  const last = steps[steps.length - 1];
  if (last?.name === tool("inbox_wait") && json<{ outcome: string }>(last.result)?.outcome === "ready")
    return { call: tool("inbox_read"), input: {} };
  if (last?.name === tool("inbox_read")) {
    const read = json<Read>(last.result);
    if (read?.messages?.length)
      return {
        call: tool("inbox_ack"),
        input: {
          message_ids: read.messages.map((m) => m.message_id),
          ...(read.receipt ? { receipt: read.receipt } : {}),
        },
      };
  }
  return { call: tool("inbox_wait"), input: { timeout_ms: 300_000 } };
}

/** The messages read and then acknowledged in `steps`, in order. */
function acknowledged(steps: readonly Step[]): Read["messages"] {
  const out: Read["messages"] = [];
  let read: Read | undefined;
  for (const step of steps) {
    if (step.name === tool("inbox_read")) read = json<Read>(step.result);
    if (step.name === tool("inbox_ack") && read?.messages?.length && !step.isError) {
      out.push(...read.messages);
      read = undefined;
    }
  }
  return out;
}

interface ParticipantView {
  participantId: string;
  label: string;
  runId: string;
  stepRunId: string;
  generation: number;
  deliveryMode: string;
  presence: string;
  state: string;
  closeReason?: string;
  bridgedFrom?: { workspaceId: string };
}
interface DeliveryView {
  recipient: string;
  state: string;
  attempts: number;
  receivedVia?: string;
  redelivery?: boolean;
}
interface MessageView {
  messageId: string;
  sender: { participantId: string; generation: number };
  intent: string;
  inReplyTo?: string;
  deliveries: DeliveryView[];
}

/** One model request as the proxy forwarded it: whose, how big, and what the proxy reserved for it. */
interface Measured {
  role: string;
  tools: boolean;
  bytes: number;
  reservedUsd: number;
  status: number;
}

/**
 * The gate between Claude Code and the proxy (see the file's comment). Requests are held, never
 * changed; a held request whose client goes away is dropped and never forwarded.
 */
async function modelGate(upstream: string, options: { open: Promise<void>; inFlight: number }) {
  const seen: { role: string; request: MessagesRequest }[] = [];
  /** late's requests the gate held for good: its first generation's, never forwarded. */
  const heldForLate: MessagesRequest[] = [];
  const lateHeld = signal();
  let lateHolds = 0;
  let running = 0;
  const queue: (() => void)[] = [];
  const slot = () =>
    running < options.inFlight
      ? (running++, Promise.resolve())
      : new Promise<void>((resolve) => queue.push(() => (running++, resolve())));
  const free = () => {
    running--;
    queue.shift()?.();
  };
  const server: Server = createServer((req: IncomingMessage, res: ServerResponse) => {
    void (async () => {
      const body = await readBody(req);
      const gone = new Promise<void>((resolve) => res.once("close", () => resolve()));
      const left = () => res.destroyed || res.writableEnded;
      const path = (req.url ?? "").split("?")[0];
      if (req.method === "POST" && path === "/v1/messages") {
        const request = JSON.parse(body) as MessagesRequest;
        const role = (request.tools?.length ?? 0) > 0 ? viewOf(request).role : "side";
        seen.push({ role, request });
        await Promise.race([options.open, gone]);
        if (left()) return;
        // late's first generation: held for good. Only a request that carries the report goes on.
        if (role === "late" && !body.includes(REPORT)) {
          lateHolds++;
          heldForLate.push(request);
          lateHeld.fire();
          await gone;
          return;
        }
        const taking = slot();
        await Promise.race([taking, gone]);
        if (left()) {
          // Gone while queued: the slot, once it comes, goes to the next.
          void taking.then(free);
          return;
        }
        try {
          await forward(req, res, body);
        } finally {
          free();
        }
        return;
      }
      // Nothing else goes on: token counts and the rest are answered here, as the proxy would.
      res.writeHead(200, { "content-type": "application/json" });
      res.end(JSON.stringify({ input_tokens: 1 }));
    })().catch((error: unknown) => {
      console.error("gate: request failed", error);
      if (!res.headersSent) res.writeHead(502, { "content-type": "application/json" });
      res.end(JSON.stringify({ type: "error", error: { type: "api_error", message: "gate failed" } }));
    });
  });
  /** Forwards a Messages call to the proxy, at a fixed path: only `?beta=true` is kept from the client's URL. */
  async function forward(req: IncomingMessage, res: ServerResponse, body: string) {
    const headers: Record<string, string> = { "content-type": "application/json" };
    for (const name of ["anthropic-version", "anthropic-beta", "x-api-key"])
      if (req.headers[name]) headers[name] = String(req.headers[name]);
    const beta = new URL(req.url ?? "/", "http://gate.invalid").searchParams.get("beta") === "true";
    const answer = await fetch(new URL(beta ? "/v1/messages?beta=true" : "/v1/messages", upstream), {
      method: "POST",
      headers,
      body,
    });
    const text = await answer.text();
    if (res.destroyed) return;
    res.writeHead(answer.status, { "content-type": answer.headers.get("content-type") ?? "application/json" });
    res.end(text);
  }
  return {
    server,
    url: await listen(server),
    seen,
    heldForLate,
    lateHeld: lateHeld.promise,
    lateHolds: () => lateHolds,
  };
}

/** A JSON-RPC call with a longer bound than the fixture's 10 s, for `runs.resume` and `peers.steer`. */
async function longCall(daemon: TestDaemon, method: string, params: unknown, ms = 180_000) {
  const res = await fetch(new URL("/rpc", daemon.url), {
    method: "POST",
    headers: { "content-type": "application/json", authorization: `Bearer ${daemon.token}` },
    body: JSON.stringify({ kind: "request", id: 1, method, params }),
    signal: AbortSignal.timeout(ms),
  });
  const answer = (await res.json()) as { ok: boolean; result?: unknown; error?: unknown };
  if (!answer.ok) throw new Error(`${method}: ${JSON.stringify(answer.error)}`);
  return answer.result as Record<string, unknown>;
}

describe.runIf(CLAUDE !== undefined && process.platform === "linux" && (LIVE || SSHD))(
  `five-agent peer collaboration with ${LIVE ? "a real model" : "the scripted stand-in"} (#1856, a remote leg and a restart)`,
  () => {
    let model: ModelStandIn | undefined;
    let proxy: Awaited<ReturnType<typeof liveProxy<Forwarded>>> | undefined;
    let gate: Awaited<ReturnType<typeof modelGate>> | undefined;
    let daemon: TestDaemon | undefined;
    let remote: TestDaemon | undefined;
    let tunnelSshd: LoopbackSshd | undefined;
    let root: string | undefined;
    let claudeVersion = "unknown";
    const measured: Measured[] = [];
    /** Every request the proxy forwarded with tools, in the order it answered them, with its part. */
    const proxied: { role: string; request: Forwarded }[] = [];
    const teamOpen = signal();

    beforeAll(async () => {
      // First, before anything is created or started: no capped proxy, no live case.
      if (LIVE_KEY_OR_REFUSAL && "refusal" in LIVE_KEY_OR_REFUSAL)
        throw new Error(`${LIVE_REFUSED}: ${LIVE_KEY_OR_REFUSAL.refusal}`);
      const key = LIVE ? LIVE_KEY : "sk-orrery-1856-stand-in";
      if (key === undefined) throw new Error(LIVE_REFUSED);
      root = await mkdtemp(join(tmpdir(), "orrery-peers-five-"));
      claudeVersion = execFileSync(CLAUDE!, ["--version"], { encoding: "utf8" })
        .trim()
        .replace(/\s*\(Claude Code\)$/, "");
      if (!LIVE)
        model = await modelStandIn({
          lead: (view) => {
            const lists = view.steps.filter((s) => s.name === tool("peers_list"));
            const listed = lists.length
              ? json<{ peers: { id: string; label: string }[] }>(lists.at(-1)!.result)
              : undefined;
            const ids = new Map((listed?.peers ?? []).map((p) => [p.label, p.id]));
            if (!["near", "far", "scribe", "late"].every((l) => ids.has(l))) {
              const again: Move = { call: tool("peers_list"), input: {} };
              return lists.length ? { hold: sleep(300), then: again } : again;
            }
            const sends = view.steps.flatMap((s, i) => (s.name === tool("peer_send") ? [i] : []));
            if (sends.length === 0)
              return { call: tool("peer_send"), input: { to: [ids.get("near"), ids.get("far")], body: QUESTION } };
            if (sends.length === 1) {
              const after = view.steps.slice(sends[0]! + 1);
              const from = new Set(acknowledged(after).map((m) => m.from.label));
              if (!(from.has("near") && from.has("far"))) return inboxMove(after);
              return {
                call: tool("peer_send"),
                input: { to: ["near", "far", "scribe", "late"].map((l) => ids.get(l)), body: REPORT },
              };
            }
            return { text: "done" };
          },
          ...Object.fromEntries(
            (["near", "far"] as const).map((label) => [
              label,
              (view: TurnView): Move => {
                const sent = view.steps.findIndex((s) => s.name === tool("peer_send"));
                if (sent < 0) {
                  const question = acknowledged(view.steps)[0];
                  if (!question) return inboxMove(view.steps);
                  return {
                    call: tool("peer_send"),
                    input: { to: [question.from.id], in_reply_to: question.message_id, body: ANSWERS[label] },
                  };
                }
                const after = view.steps.slice(sent + 1);
                return acknowledged(after).length ? { text: "done" } : inboxMove(after);
              },
            ]),
          ),
          scribe: (view) => (acknowledged(view.steps).length ? { text: "done" } : inboxMove(view.steps)),
          late: () => ({ text: "done" }),
        });
      // The stand-in is reached through the same capped proxy as the real model, so every request
      // Claude Code sends is admitted (or refused) and reserved exactly as in the live run.
      const observe = (exchange: LiveExchange<Forwarded>) => {
        const forwarded = JSON.stringify(exchange.request);
        const bytes = Buffer.byteLength(forwarded, "utf8");
        const reservation = reservationFor(exchange.request as unknown as Record<string, unknown>, bytes);
        const tools = (exchange.request.tools?.length ?? 0) > 0;
        if (tools) proxied.push({ role: viewOf(exchange.request).role, request: exchange.request });
        measured.push({
          role: tools ? viewOf(exchange.request).role : "side",
          tools,
          bytes,
          reservedUsd: "usd" in reservation ? reservation.usd : Number.NaN,
          status: exchange.status,
        });
      };
      proxy = await liveProxy<Forwarded>(
        key,
        {
          maxCalls: LIVE_MAX_CALLS,
          maxUsd: LIVE_MAX_USD,
          maxTokens: LIVE_MAX_TOKENS,
          upstream: model?.url ?? LIVE_UPSTREAM,
        },
        () => false,
        observe,
      );
      gate = await modelGate(proxy.url, { open: teamOpen.promise, inFlight: GATE_IN_FLIGHT });
      // Claude Code talks only to the gate (and through it to the proxy), with a placeholder key and
      // its own empty config, in its minimal mode, as in the two-agent case.
      const commonEnv = {
        ANTHROPIC_BASE_URL: gate.url,
        ANTHROPIC_API_KEY: "sk-orrery-1856-live",
        CLAUDE_CONFIG_DIR: join(root, "claude-config"),
        CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC: "1",
        ANTHROPIC_MODEL: LIVE_MODEL,
        ANTHROPIC_SMALL_FAST_MODEL: LIVE_MODEL,
        ENABLE_TOOL_SEARCH: "false",
      };
      // Every agent but scribe: Claude Code's minimal mode, about 10 KB a request.
      const claudeEnv = { ...commonEnv, CLAUDE_CODE_SIMPLE: "1" };
      const claude = (id: string) => ({
        id,
        driver: "claude-agent-sdk",
        command: CLAUDE,
        env: claudeEnv,
        permissions: { default: "allow" },
        claudeCode: { maxTurns: MAX_TURNS },
      });
      // scribe: minimal mode skips the hooks the SDK registers, and with them Orrery's steer hook (a
      // steer there falls back to the next prompt), so scribe's Claude Code runs in its default mode
      // instead, with its own config directory whose user settings deny every built-in tool: about
      // 20 KB a request rather than 97 KB. The test checks it was offered Orrery's tools only.
      mkdirSync(join(root, "claude-steer-config"));
      await writeFile(
        join(root, "claude-steer-config", "settings.json"),
        JSON.stringify({ permissions: { deny: [...CLAUDE_BUILTIN_TOOLS] } }),
      );
      const steerAgent = {
        ...claude("claude-steer"),
        env: { ...commonEnv, CLAUDE_CONFIG_DIR: join(root, "claude-steer-config") },
        claudeCode: { maxTurns: MAX_TURNS, settingSources: ["user"] },
      };
      const all = "discover, send, receive";
      const branch = (label: Label, agent: string, can: string, extra = "") => `
      ${label}:
        graph:
          start: s
          nodes:
            s: { type: start }
            ${label}:
              type: agent
              agent: { id: ${agent} }
              prompt: ${JSON.stringify(PROMPTS[label])}
              collaboration: { group: team, can: [${can}]${extra} }
            e: { type: end }
          edges: [{ from: s, to: ${label} }, { from: ${label}, to: e }]`;
      await writeFile(
        join(root, "team.yaml"),
        `
id: team
name: peer collaboration, five agents, live
start: s
nodes:
  s: { type: start }
  team:
    type: parallel
    concurrency: 5
    branches:${branch("lead", "claude", all)}${branch("near", "claude", all)}${branch("far", "remote", all)}${branch("scribe", "claude-steer", all, ", steer: true")}${branch("late", "claude", "receive")}
  done: { type: end }
edges:
  - { from: s, to: team }
  - { from: team, to: done }
`,
      );

      // The remote daemon `far` is delegated to, over a loopback sshd.
      mkdirSync(join(root, "remote-workflows"));
      await writeFile(
        join(root, "remote-workflows", "far.yaml"),
        `
id: far-task
name: far task
start: s
nodes:
  s: { type: start }
  far:
    type: agent
    agent: { id: claude }
    prompt: "{{ vars.prompt }}"
    collaboration: { group: team, can: [${all}] }
  done: { type: end }
edges: [{ from: s, to: far }, { from: far, to: done }]
`,
      );
      // Each side holds exactly the five: the remote its own far and four mirrors, the parent its
      // four and far's mirror. A sixth (a phantom, or a mirror registered twice) is refused.
      const groups = { team: { maxParticipants: LABELS.length } };
      remote = await startTestDaemon({
        name: "peers-five-remote",
        env: FLAG,
        config: JSON.stringify({
          version: 1,
          workflows: [join(root, "remote-workflows", "*.yaml")],
          templates: [],
          experimental: { "claude-agent-sdk": true },
          collaboration: { groups },
          agents: [claude("claude")],
        }),
      });
      tunnelSshd = await loopbackSshd();
      if (!tunnelSshd) throw new Error("the remote leg needs /usr/sbin/sshd");
      daemon = await startTestDaemon({
        name: "peers-five",
        env: FLAG,
        config: JSON.stringify({
          version: 1,
          workflows: [join(root, "*.yaml")],
          templates: [],
          experimental: { "claude-agent-sdk": true },
          collaboration: { groups },
          remotes: [
            {
              id: "far-box",
              destination: `${userInfo().username}@127.0.0.1`,
              sshPort: tunnelSshd.port,
              identityFile: tunnelSshd.identity,
              remotePort: remote.port,
            },
          ],
          agents: [
            claude("claude"),
            steerAgent,
            { id: "remote", type: "orrery-daemon", profile: "far-box", workflow: "far-task" },
          ],
        }),
      });
      // The remote issues the parent a credential that may collaborate, and the parent enrolls it.
      const issued = await cli(
        remote,
        ["auth", "issue", "parent-1856", "--preset", "client", "--peers", "--json"],
        FLAG,
      );
      if (issued.status !== 0) throw new Error(`auth issue on the remote: ${issued.stderr}`);
      mkdirSync(join(daemon.dir, "auth", "remotes"), { recursive: true });
      await writeFile(
        join(daemon.dir, "auth", "remotes", "far-box.token"),
        `${(JSON.parse(issued.stdout) as { token: string }).token}\n`,
        { mode: 0o600 },
      );
      const enrolled = await cli(
        daemon,
        ["remote", "enroll", "far-box", "--json", "--host-key", tunnelSshd.hostKeyFingerprint],
        FLAG,
      );
      if (enrolled.status !== 0) throw new Error(`remote enroll: ${enrolled.stderr}`);
    }, 120_000);

    afterAll(async () => {
      teamOpen.fire();
      await daemon?.close();
      await remote?.close();
      await tunnelSshd?.close();
      for (const server of [gate?.server, proxy?.server]) {
        server?.closeAllConnections();
        server?.close();
      }
      const file = process.env["ORRERY_PEERS_LIVE_USAGE_FILE"];
      if (proxy && file && LIVE) await writeFile(file, liveUsageLine(LIVE_MODEL, proxy.usage));
      await model?.close();
      if (root) await rm(root, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 });
    });

    async function until<T>(what: string, read: () => Promise<T | undefined>, ms = 10 * 60_000): Promise<T> {
      const end = Date.now() + ms;
      for (;;) {
        // A read the loaded daemon answers too slowly (the rpc gives up after 10 s) is asked again.
        const value = await read().catch((error: unknown) => {
          if ((error as Error).name === "AbortError" || (error as Error).name === "TimeoutError") return undefined;
          throw error;
        });
        if (value !== undefined) return value;
        if (Date.now() > end) throw new Error(`timed out waiting for ${what}`);
        await sleep(500);
      }
    }

    it(
      "lead asks near and far, both answer, lead reports to all; far is on a remote daemon, scribe is steered, and late's report survives a daemon restart",
      { timeout: 20 * 60_000 },
      async () => {
        const parent = daemon!;
        const far = remote!;
        const call = async (method: string, params: unknown, on: TestDaemon = parent) => {
          const answer = await on.call(method, params);
          if (!answer.ok) throw new Error(`${method}: ${answer.error.code}: ${answer.error.message}`);
          return answer.result as Record<string, unknown>;
        };
        const admitted = await call("runs.admit", {
          workflowId: "team",
          vars: {},
          idempotencyKey: `peers-five-${randomUUID()}`,
        });
        const runId = admitted.runId as string;
        const runOf = async (id: string, on: TestDaemon = parent) =>
          ((await call("runs.get", { runId: id }, on)).run as { status: string }).status;
        const ended = (status: string) => ["succeeded", "failed", "cancelled"].includes(status);
        const participants = async (id: string, on: TestDaemon = parent) =>
          (await call("peers.participants.list", { runId: id }, on)).participants as ParticipantView[];
        const messages = async (id: string, on: TestDaemon = parent) =>
          (await call("peers.messages.list", { runId: id }, on)).messages as MessageView[];
        const byLabel = async () => new Map((await participants(runId)).map((p) => [p.label, p]));

        // What the evidence gathers as the run goes, written whether or not the run passes.
        let team = new Map<string, ParticipantView>();
        let remoteTeam = new Map<string, ParticipantView>();
        let found: MessageView[] = [];
        let foundRemote: MessageView[] = [];
        let remoteRunId: string | undefined;
        let runStatus = "unknown";
        let steerOutcome = "none";
        const restart: Record<string, unknown> = {};
        let passed = false;
        const record = async () => {
          const label = (participantId: string, from: Map<string, ParticipantView>) =>
            [...from.values()].find((p) => p.participantId === participantId)?.label ?? "unknown";
          const sequence = (role: string) => {
            const last = gate?.seen.filter((s) => s.role === role && (s.request.tools?.length ?? 0) > 0).at(-1);
            return last
              ? viewOf(last.request).steps.map((s) => ({
                  tool: s.name.replace(/^mcp__orrery__/, ""),
                  error: s.isError,
                }))
              : [];
          };
          const shown = (list: MessageView[], from: Map<string, ParticipantView>) =>
            list.map((m) => ({
              messageId: m.messageId,
              from: label(m.sender.participantId, from),
              intent: m.intent,
              ...(m.inReplyTo !== undefined ? { inReplyTo: m.inReplyTo } : {}),
              deliveries: m.deliveries.map((d) => ({
                to: label(d.recipient, from),
                state: d.state,
                attempts: d.attempts,
                ...(d.receivedVia !== undefined ? { via: d.receivedVia } : {}),
                ...(d.redelivery !== undefined ? { redelivery: d.redelivery } : {}),
              })),
            }));
          const forwarded = measured.filter((m) => m.tools);
          const totalBytes = forwarded.reduce((sum, m) => sum + m.bytes, 0);
          const evidence = {
            issue: 1856,
            case: "peers-five",
            format: 1,
            recordedAt: new Date().toISOString(),
            mode: LIVE ? "live" : "stand-in",
            model: LIVE ? LIVE_MODEL : "scripted stand-in",
            agent: `Claude Code ${claudeVersion}: minimal mode (CLAUDE_CODE_SIMPLE=1) for four agents; default mode with every built-in tool denied for scribe`,
            topology:
              "four agents on the parent daemon; far on a second daemon through the delegation bridge over loopback sshd",
            participants: [...team.values()].map((p) => ({
              label: p.label,
              generation: p.generation,
              deliveryMode: p.deliveryMode,
              bridged: p.bridgedFrom !== undefined,
              state: p.state,
              ...(p.closeReason !== undefined ? { closeReason: p.closeReason } : {}),
            })),
            remoteParticipants: [...remoteTeam.values()].map((p) => ({
              label: p.label,
              bridged: p.bridgedFrom !== undefined,
              state: p.state,
            })),
            toolCalls: Object.fromEntries(LABELS.map((l) => [l, sequence(l)])),
            messages: shown(found, team),
            remoteMessages: shown(foundRemote, remoteTeam),
            steer: { to: "scribe", outcome: steerOutcome },
            restart,
            requests: {
              total: measured.length,
              withTools: forwarded.length,
              byRole: Object.fromEntries(LABELS.map((l) => [l, forwarded.filter((m) => m.role === l).length])),
              bytes: forwarded.map((m) => m.bytes),
              maxBytes: Math.max(0, ...forwarded.map((m) => m.bytes)),
              totalBytes,
              reservedUsd: Number(measured.reduce((sum, m) => sum + m.reservedUsd, 0).toFixed(4)),
              maxReservedUsd: Number(Math.max(0, ...measured.map((m) => m.reservedUsd)).toFixed(4)),
              heldAtGate: gate?.lateHolds() ?? 0,
              gateInFlight: GATE_IN_FLIGHT,
              projectedRecordedUsd: Number(
                (2 * measured.reduce((sum, m) => sum + m.bytes, 0) * RECORDED_USD_PER_BYTE).toFixed(4),
              ),
            },
            ...(proxy
              ? {
                  usage: {
                    calls: proxy.usage.calls,
                    refused: proxy.usage.refused,
                    breaches: proxy.usage.breaches.length,
                    usdAtOpusRates: Number(spentUsd(proxy.usage).toFixed(4)),
                    peakReservedUsd: Number(proxy.usage.peakReservedUsd.toFixed(4)),
                    ceilingUsd: LIVE_MAX_USD,
                    maxCalls: LIVE_MAX_CALLS,
                  },
                }
              : {}),
            outcome: { runStatus, messages: found.length, remoteMessages: foundRemote.length, passed },
          };
          const text = `${JSON.stringify(evidence, null, 2)}\n`;
          const leaks = redactionProblems(text, {
            key: LIVE_KEY,
            proxy: proxy?.url,
            gate: gate?.url,
            model: model?.url,
            daemon: parent.url,
            remote: far.url,
            token: parent.token,
            remoteToken: far.token,
            root,
            store: parent.dir,
            remoteStore: far.dir,
            tmpdir: tmpdir(),
            home: homedir(),
            host: hostname(),
            user: userInfo().username,
            question: QUESTION,
            near: ANSWERS.near,
            far: ANSWERS.far,
            report: REPORT,
            steer: STEER,
          });
          if (leaks.length > 0) throw new Error(`the evidence would carry ${leaks.join(", ")}; not written`);
          if (EVIDENCE_OUT) await writeFile(EVIDENCE_OUT, text);
          console.warn(text);
        };

        let failure: Error | undefined;
        try {
          // ---- the team: four local participants and far's mirror. Until then the gate holds
          // every model request, so lead finds everyone at its first peers_list.
          team = await until("all five to register", async () => {
            const all = await byLabel();
            if (LABELS.every((l) => all.has(l))) return all;
            if (ended(await runOf(runId))) throw new Error("the run ended before every participant registered");
            return undefined;
          });
          teamOpen.fire();
          const id = (label: Label) => team.get(label)!.participantId;
          const local = LABELS.filter((l) => l !== "far");
          expect(
            [...team.values()].map((p) => [p.label, p.deliveryMode, p.bridgedFrom !== undefined]).sort(),
            "every participant reads through its tools; only far's is a mirror",
          ).toEqual(LABELS.map((l) => [l, "tools", l === "far"]).sort());
          expect(new Set(local.map((l) => team.get(l)!.runId)).size, "each local step has its own child run").toBe(4);

          // ---- steer: scribe waits for the report inside its running turn; an operator steers it.
          await until("scribe to be listening", async () =>
            (await byLabel()).get("scribe")?.presence === "listening" ? true : undefined,
          );
          const steering = longCall(
            parent,
            "peers.steer",
            { runId: team.get("scribe")!.runId, stepRunId: team.get("scribe")!.stepRunId, text: STEER },
            10 * 60_000,
          ).then((r) => (steerOutcome = String(r.outcome)));
          steering.catch(() => undefined);

          // ---- the conversation, up to the report: lead, near and scribe complete, far's delegated
          // run completes and its mirror closes, and the report waits for late, whose first turn is
          // still running (held at the gate).
          await until("lead, near, scribe and far to finish", async () => {
            const all = await byLabel();
            if (ended(await runOf(runId))) throw new Error("the run ended before late received the report");
            return ["lead", "near", "scribe"].every((l) => all.get(l)?.closeReason === "step-completed") &&
              all.get("far")?.state === "closed" &&
              // The mirror closes before the delegating step is recorded as completed. A daemon stopped
              // in between leaves that step for a person to review too.
              (await runOf(all.get("far")!.runId)) === "succeeded"
              ? true
              : undefined;
          });
          await gate!.lateHeld;
          const report = await until("lead's report", async () =>
            (await messages(runId)).find((m) => m.sender.participantId === id("lead") && m.deliveries.length === 4),
          );
          const toLate = (m: MessageView) => m.deliveries.find((d) => d.recipient === id("late"))!;
          expect(toLate(report), "the report is admitted for late and not received").toMatchObject({
            state: "pending",
            attempts: 0,
          });
          expect((await byLabel()).get("late")?.presence, "late's turn is running").toBe("busy");
          expect(await steering, "the operator's steer was taken by scribe's running turn").toBe("steered");

          // ---- the recovery step: the daemon stops with the report admitted and not received, and
          // starts again over the same store.
          const states = (list: MessageView[]) =>
            JSON.stringify(
              list.map((m) => [
                m.messageId,
                m.deliveries.map((d) => [d.recipient, d.state, d.attempts, d.receivedVia]),
              ]),
            );
          const before = await messages(runId);
          await parent.stop();
          await parent.start();
          const after = await messages(runId);
          expect(states(after), "every message and delivery state reads back unchanged").toBe(states(before));
          const open = [...(await byLabel()).values()].filter((p) => p.state !== "closed");
          expect(
            open.map((p) => [p.label, p.presence]),
            "only late is open, and disconnected until resumed",
          ).toEqual([["late", "disconnected"]]);
          restart.before = { lateDelivery: "pending", attempts: 0, messages: before.length };
          restart.readBackUnchanged = true;

          const recovery = (await call("runs.recovery", { runId })) as {
            assessment: {
              options: {
                kind: string;
                runsAgain: { runId: string; stepRunId: string; nodeId: string; effect: string }[];
              }[];
            };
          };
          const runsAgain = recovery.assessment.options.find((o) => o.kind === "resume")?.runsAgain ?? [];
          const uncertain = runsAgain.filter((s) => s.effect === "uncertain");
          expect(
            uncertain.map((s) => s.nodeId),
            `the interrupted step recovery asks a person to review: ${JSON.stringify(runsAgain)}`,
          ).toEqual(["late"]);
          for (const step of uncertain)
            await call("runs.reviewEffect", {
              runId: step.runId,
              stepRunId: step.stepRunId,
              decision: "run-again",
              note: "five-agent live case: late's first turn never reached the model",
            });
          const resumed = (await longCall(parent, "runs.resume", { runId }, 10 * 60_000)).run as { status: string };
          runStatus = ended(resumed.status)
            ? resumed.status
            : await until("the run to end", async () => {
                const status = await runOf(runId);
                return ended(status) ? status : undefined;
              });

          // ---- what ended where, on the parent.
          team = await byLabel();
          found = await messages(runId);
          const from = (label: Label) => found.filter((m) => m.sender.participantId === id(label));
          const delivery = (m: MessageView, to: Label) => m.deliveries.find((d) => d.recipient === id(to));
          const tools = { state: "acknowledged", attempts: 1, receivedVia: "tools" };

          const questions = from("lead").filter((m) => m.deliveries.length === 2);
          expect(questions.length, "lead asked once").toBe(1);
          const question = questions[0]!;
          expect(question.inReplyTo).toBeUndefined();
          expect(question.deliveries.map((d) => d.recipient).sort()).toEqual([id("near"), id("far")].sort());
          expect(delivery(question, "near")).toMatchObject(tools);

          for (const label of ["near", "far"] as const) {
            const replies = from(label);
            expect(replies.length, `${label} sent exactly one message`).toBe(1);
            expect(replies[0]!.inReplyTo, `${label}'s reply names the question`).toBe(question.messageId);
            expect(replies[0]!.deliveries.map((d) => d.recipient)).toEqual([id("lead")]);
            expect(replies[0]!.deliveries[0]).toMatchObject(tools);
          }

          const reports = from("lead").filter((m) => m.messageId !== question.messageId);
          expect(
            reports.map((m) => m.messageId),
            "lead reported once, to four",
          ).toEqual([report.messageId]);
          const final = reports[0]!;
          expect(final.inReplyTo).toBeUndefined();
          expect(final.deliveries.map((d) => d.recipient).sort()).toEqual(
            (["near", "far", "scribe", "late"] as const).map(id).sort(),
          );
          expect(delivery(final, "near")).toMatchObject(tools);
          expect(delivery(final, "scribe")).toMatchObject(tools);
          // late: once, at its next generation's first prompt; not marked a possible repeat.
          expect(delivery(final, "late"), "the report reached late once, at the checkpoint").toMatchObject({
            state: "received",
            attempts: 1,
            receivedVia: "checkpoint",
          });
          expect(delivery(final, "late")!.redelivery).not.toBe(true);
          // far's mirror: the bridge claimed each message once and confirmed it once it was admitted
          // on the remote (where far acknowledged its copy, below).
          for (const m of [question, final])
            expect(delivery(m, "far"), JSON.stringify(m.deliveries)).toMatchObject({ state: "received", attempts: 1 });
          expect(found.length, "no other message in the scope").toBe(4);

          // Every step completed, late in its second generation; the run succeeded.
          expect([...team.values()].map((p) => [p.label, p.state]).sort()).toEqual(
            LABELS.map((l) => [l, "closed"]).sort(),
          );
          for (const l of local) expect(team.get(l)!.closeReason, l).toBe("step-completed");
          expect(team.get("far")!.closeReason, "far's mirror closed with its delegated run").toBe("run-ended");
          expect(team.get("late")!.generation, "late's next generation took the report").toBe(2);
          expect(runStatus).toBe("succeeded");
          restart.after = { lateDelivery: "received", via: "checkpoint", attempts: 1, generation: 2 };

          // ---- the remote leg, on the remote daemon: far and four mirrors, three messages.
          remoteRunId = await until("the delegated run on the remote", async () => {
            const runs = (await call("runs.list", {}, far)).runs as { id: string; workflowId: string }[];
            return runs.find((r) => r.workflowId === "far-task")?.id;
          });
          expect(await runOf(remoteRunId, far)).toBe("succeeded");
          remoteTeam = new Map((await participants(remoteRunId, far)).map((p) => [p.label, p]));
          expect(
            [...remoteTeam.values()].map((p) => [p.label, p.bridgedFrom !== undefined]).sort(),
            "the remote holds far and a mirror of each of the other four, nothing else",
          ).toEqual(LABELS.map((l) => [l, l !== "far"]).sort());
          foundRemote = await messages(remoteRunId, far);
          const there = (label: Label) => remoteTeam.get(label)!.participantId;
          expect(foundRemote.length, "the question, far's reply and the report, once each").toBe(3);
          const farOwn = foundRemote.filter((m) => m.sender.participantId === there("far"));
          expect(farOwn.length).toBe(1);
          const fromLead = foundRemote.filter((m) => m.sender.participantId === there("lead"));
          expect(fromLead.length, "the question and the report crossed once each").toBe(2);
          for (const m of fromLead) {
            expect(m.deliveries.map((d) => d.recipient)).toEqual([there("far")]);
            expect(m.deliveries[0]).toMatchObject(tools);
          }
          // Which of the two is the question's copy is taken from what the remote daemon handed far,
          // not from the reply: the first inbox_read that gave far anything, as the proxy forwarded it
          // to the model, must hold exactly the question, from lead; its message_id is the copy's.
          const farFinal = proxied.filter((p) => p.role === "far").at(-1);
          expect(farFinal, "far's Claude Code reached the model").toBeDefined();
          const farReads = viewOf(farFinal!.request)
            .steps.filter((s) => s.name === tool("inbox_read") && !s.isError)
            .map((s) => json<Read>(s.result)?.messages ?? [])
            .filter((batch) => batch.length > 0);
          expect(
            farReads[0]?.map((m) => [m.from.label, m.body]),
            "far's first inbox receipt is the question from lead, alone",
          ).toEqual([["lead", QUESTION]]);
          const questionThere = farReads[0]![0]!.message_id;
          const questionCopy = fromLead.find((m) => m.messageId === questionThere);
          expect(questionCopy, "the id far was handed is one of lead's two messages on the remote").toBeDefined();
          const reportCopy = fromLead.filter((m) => m.messageId !== questionThere);
          expect(reportCopy.length, "the other is the report's copy").toBe(1);
          expect(
            farReads
              .slice(1)
              .flat()
              .map((m) => [m.message_id, m.body]),
            "far was handed the report's copy later, and only it",
          ).toEqual([[reportCopy[0]!.messageId, REPORT]]);
          expect(farOwn[0]!.inReplyTo, "far's reply names the question's copy on the remote").toBe(questionThere);
          expect(farOwn[0]!.deliveries.map((d) => d.recipient)).toEqual([there("lead")]);
          // lead's mirror on the remote: the bridge took the reply home once.
          expect(farOwn[0]!.deliveries[0]).toMatchObject({ state: "received", attempts: 1 });
          // Every mirror closed with far's run, late's too, which was still open on the parent (#2368).
          expect([...remoteTeam.values()].map((p) => [p.label, p.state]).sort()).toEqual(
            LABELS.map((l) => [l, "closed"]).sort(),
          );

          // ---- what Claude Code sent the model (seen at the gate), never what the model said.
          const sent = (role: Label) => gate!.seen.filter((s) => s.role === role).map((s) => viewOf(s.request));
          // The steer reached scribe's model inside the running turn, and scribe had one prompt only.
          const scribeViews = sent("scribe");
          expect(
            [...new Set(scribeViews.flatMap((v) => v.tools))].filter((t) => !t.startsWith("mcp__orrery__")),
            "scribe's Claude Code was offered Orrery's tools only",
          ).toEqual([]);
          expect(
            scribeViews.some((v) => v.raw.includes(STEER)),
            "the steer reached scribe's model in its running turn",
          ).toBe(true);
          expect(
            scribeViews.every((v) => v.prompts.length === 1 && !v.prompt.includes(STEER)),
            "never as a prompt, and never a second prompt",
          ).toBe(true);
          // late, as the proxy forwarded it: its first generation's request reached the gate and was
          // held, and nothing of that generation was forwarded; the first request forwarded for late
          // carries the report exactly once, in its prompt. Later requests of the same generation
          // repeat its history, so they are not counted as deliveries.
          const held = gate!.heldForLate;
          expect(held.length, "late's first generation reached the gate and was held").toBeGreaterThanOrEqual(1);
          expect(gate!.lateHolds()).toBe(held.length);
          expect(
            held.map((r) => JSON.stringify(r.messages).includes(REPORT)),
            "the interrupted generation's requests never carried the report",
          ).toEqual(held.map(() => false));
          const lateProxied = proxied.filter((p) => p.role === "late").map((p) => p.request);
          expect(lateProxied.length, "late's next generation reached the model").toBeGreaterThanOrEqual(1);
          const heldPrompts = new Set(held.map((r) => JSON.stringify(viewOf(r).prompts[0])));
          expect(
            lateProxied.filter((r) => heldPrompts.has(JSON.stringify(viewOf(r).prompts[0]))).length,
            "no request of the interrupted generation was forwarded",
          ).toBe(0);
          const firstLate = lateProxied[0]!;
          expect(
            JSON.stringify(firstLate.messages).split(REPORT).length - 1,
            "the first request forwarded for late carries the report once",
          ).toBe(1);
          expect(
            viewOf(firstLate).prompts.join("\n").split(REPORT).length - 1,
            "and carries it in its prompt (checkpoint delivery)",
          ).toBe(1);

          // ---- cost: every call reached the model, none refused, no estimate breached.
          expect(proxy!.usage.calls).toBeGreaterThan(0);
          expect(proxy!.usage.breaches, liveUsageLine(LIVE_MODEL, proxy!.usage)).toEqual([]);
          expect(proxy!.usage.refused, liveUsageLine(LIVE_MODEL, proxy!.usage)).toBe(0);
          if (!LIVE) {
            // What the live run would reserve and record. Each call's worst case is at most a sixth
            // of the ceiling, and the most ever in flight at once a quarter. Twice what the two-agent
            // live run recorded per byte, plus that peak, leaves a quarter of the ceiling unused.
            const largest = Math.max(...measured.map((m) => m.reservedUsd));
            expect(largest, JSON.stringify(measured)).toBeLessThanOrEqual(LIVE_MAX_USD / 6);
            expect(proxy!.usage.peakReservedUsd).toBeLessThanOrEqual(LIVE_MAX_USD / 4);
            const projected = 2 * measured.reduce((sum, m) => sum + m.bytes, 0) * RECORDED_USD_PER_BYTE;
            expect(projected + proxy!.usage.peakReservedUsd).toBeLessThanOrEqual((LIVE_MAX_USD * 3) / 4);
            expect(proxy!.usage.calls, "room under the call cap").toBeLessThanOrEqual(LIVE_MAX_CALLS / 2);
          }
          passed = true;
        } catch (error) {
          failure = error instanceof Error ? error : new Error(String(error));
        }
        try {
          if (daemon?.pid !== undefined) {
            team = await byLabel().catch(() => team);
            found = await messages(runId).catch(() => found);
          }
          await record();
        } catch (error) {
          if (failure === undefined) throw error;
          console.warn(`no evidence: ${String(error)}`);
        }
        if (failure !== undefined) throw failure;
      },
    );
  },
);
