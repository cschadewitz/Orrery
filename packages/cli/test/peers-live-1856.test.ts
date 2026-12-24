/**
 * Peer collaboration with a real model (#1856): the smallest run that shows the core claim. Two
 * Claude Code agents in one collaboration group of one run, on the route and wiring of the native
 * qualification (`peers-native-1856.test.ts`: a real `orrery serve` with the flag
 * `peer-collaboration` on, `driver: claude-agent-sdk`, Orrery's in-process `orrery` server):
 *
 * - `ask` finds `answer` with `peers_list`, sends it a question with `peer_send`, waits for the
 *   answer with `inbox_wait`, reads it with `inbox_read` and acknowledges it with `inbox_ack`;
 * - `answer` waits, reads and acknowledges the question, and replies with `peer_send` and
 *   `in_reply_to`.
 *
 * Only the daemon's state is asserted, read through `peers.participants.list` and
 * `peers.messages.list`, never the model's words: one question from `ask`'s participant to
 * `answer`'s, one reply from `answer`'s to `ask`'s whose `inReplyTo` is the question's id, each
 * delivery `received` or `acknowledged` through the tools, both steps completed and the run
 * succeeded.
 *
 * Two modes, one test:
 *
 * - **Stand-in** (the default, wherever `ORRERY_CLAUDE_SDK_CLAUDE` names a Claude Code on Linux):
 *   the scripted model of the native test (`peers-native-stand-in.ts`) plays both parts, behind
 *   the same capped proxy the live run uses, so the wiring, the prompts' tool names and the
 *   proxy's admission of every request Claude Code sends are checked with no key and no spend. It
 *   also measures what the live run would reserve: every request's forwarded bytes and the
 *   proxy's worst-case reservation for it (`reservationFor`), and fails if any one call would
 *   reserve more than an eighth of the ceiling.
 * - **Live** (`ORRERY_PEERS_LIVE=1`): a real model plays both parts. Unattended
 *   (`memory-live-acceptance.yml`, `live_case: peers`), `ORRERY_PEERS_LIVE_KEY_FILE` names a file
 *   holding an Anthropic key, read and removed when this file loads; only the shared capped proxy
 *   (`live-model-proxy.ts`) holds it. Claude Code gets a placeholder key, its own empty config
 *   directory, `ANTHROPIC_MODEL` (`ORRERY_PEERS_LIVE_MODEL`, `claude-haiku-5-5` by default) and
 *   `CLAUDE_CODE_SIMPLE=1`, Claude Code's minimal mode (Bash, Edit and Read beside Orrery's tools,
 *   and a short system prompt), which keeps each request near 10 KB instead of 97 KB. The
 *   proxy caps each call's output at 512 tokens, refuses calls past `ORRERY_PEERS_LIVE_MAX_CALLS`
 *   (30) and keeps its conservative estimate under `ORRERY_PEERS_LIVE_MAX_USD` ($1). What it spent
 *   goes to `ORRERY_PEERS_LIVE_USAGE_FILE`. A refused call or a breach fails the case. The live case
 *   runs only behind that proxy: without a usable key file (unset, missing, unreadable or empty) it
 *   fails before it creates anything or starts any daemon or agent, and never falls back to a
 *   signed-in Claude Code (peers-live-guard-1856.test.ts checks this with no key and no spend).
 *
 *     ORRERY_CLAUDE_SDK_CLAUDE=$(command -v claude) pnpm vitest run packages/cli/test/peers-live-1856.test.ts
 *     ORRERY_PEERS_LIVE=1 ORRERY_CLAUDE_SDK_CLAUDE=... pnpm vitest run packages/cli/test/peers-live-1856.test.ts
 *
 * Each agent's Claude Code may take at most 12 model turns per prompt (`claudeCode.maxTurns`).
 *
 * The evidence: with `ORRERY_PEERS_LIVE_EVIDENCE_FILE` set, the run's redacted record (each part's
 * tool-call sequence, the two messages' ids, sender and recipient labels, reply correlation and
 * delivery states, request counts and sizes, the proxy's usage and the outcome; no key, prompt,
 * message body, model prose, path or host) is written there, passed or not, and the workflow keeps
 * it as the `peers-live-1856` artifact.
 *
 * What this does not show: Claude Code with its full built-in tool set and system prompt (the
 * stand-in mode measures both, but the live model only sees the minimal one); anything of the native test's recovery cases (restart, kill, revocation,
 * SSH host, delegation, the shim, steer, checkpoint delivery); more than two participants; another
 * agent product; that a model asked less explicitly would choose to use the tools. The five-agent
 * case (`peers-live-five-1856.test.ts`) adds five participants, a remote daemon, a steer and a
 * daemon restart.
 */
import { randomUUID } from "node:crypto";
import { mkdtemp, rm, writeFile } from "node:fs/promises";
import { homedir, hostname, tmpdir } from "node:os";
import { join } from "node:path";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { startTestDaemon, type TestDaemon } from "@orrery/testing/two-daemons";
import { redactionProblems } from "../../daemon/test/coordinator-views-recording.js";
import {
  liveProxy,
  liveUsageLine,
  readLiveKeyFile,
  reservationFor,
  spentUsd,
  type LiveExchange,
} from "./live-model-proxy.js";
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
/**
 * The live run's key, read once and the file removed at once. The live case runs only behind its
 * capped proxy, so a missing or unusable key is a refusal, kept to fail the case before it starts
 * anything; there is no uncapped path.
 */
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
/** Refused before any agent starts: the live case needs its capped proxy (#1856, Cal on PR 2366). */
const LIVE_REFUSED = "the live case runs only behind its capped proxy";
const LIVE_KEY = LIVE_KEY_OR_REFUSAL && "key" in LIVE_KEY_OR_REFUSAL ? LIVE_KEY_OR_REFUSAL.key : undefined;
const LIVE_MODEL = process.env["ORRERY_PEERS_LIVE_MODEL"] ?? "claude-haiku-5-5";
const LIVE_MAX_CALLS = Number(process.env["ORRERY_PEERS_LIVE_MAX_CALLS"] ?? "30");
const LIVE_MAX_USD = Number(process.env["ORRERY_PEERS_LIVE_MAX_USD"] ?? "1");
/** Each call's output cap: a peer tool call or a one-word answer needs far less. */
const LIVE_MAX_TOKENS = 512;
const LIVE_UPSTREAM = process.env["ORRERY_PEERS_LIVE_UPSTREAM"] ?? "https://api.anthropic.com";
const EVIDENCE_OUT = process.env["ORRERY_PEERS_LIVE_EVIDENCE_FILE"];
const FLAG = { ORRERY_EXPERIMENTAL: "peer-collaboration" };
/** The most model turns one prompt may take in either agent's Claude Code. */
const MAX_TURNS = 12;

/** A tool as Claude Code names it on Orrery's in-process server. */
const tool = (name: string) => `mcp__orrery__${name}`;
const QUESTION = "QUESTION-1856: what is six times seven?";
const ANSWER = "ANSWER-1856: forty-two";

/**
 * Each step's prompt. `ROLE:` names the stand-in's part; the rest is what a real model is told, with
 * every tool named and every argument spelled out, since a model that answers in text instead of
 * calling the tool fails the case.
 */
const PROMPTS = {
  ask: [
    "ROLE:asker. You are the agent labelled ask, working with one peer agent labelled answer.",
    "Use only the orrery peer tools named below, one call at a time, in this order. Do not use any other tool, and do not answer in text until the last step.",
    `1. Call ${tool("peers_list")} with no arguments. Find the peer whose label is answer and note its id.`,
    `2. Call ${tool("peer_send")} with to set to a list holding only that id, and body set to exactly: ${QUESTION}`,
    `3. Call ${tool("inbox_wait")} with timeout_ms 120000. If it times out, call it again the same way.`,
    `4. Call ${tool("inbox_read")} with no arguments.`,
    `5. Call ${tool("inbox_ack")} with message_ids set to the message_id of every message inbox_read gave you, and receipt set to the receipt inbox_read returned.`,
    "6. Then answer with the single word: done",
  ].join("\n"),
  answer: [
    "ROLE:answerer. You are the agent labelled answer, working with one peer agent labelled ask.",
    "Use only the orrery peer tools named below, one call at a time, in this order. Do not use any other tool, and do not answer in text until the last step.",
    `1. Call ${tool("inbox_wait")} with timeout_ms 120000. If it times out, call it again the same way.`,
    `2. Call ${tool("inbox_read")} with no arguments. It gives you a question from ask.`,
    `3. Call ${tool("inbox_ack")} with message_ids set to that message's message_id, and receipt set to the receipt inbox_read returned.`,
    `4. Call ${tool("peer_send")} with to set to a list holding only the question's from.id, in_reply_to set to the question's message_id, and body set to exactly: ${ANSWER}`,
    "5. Then answer with the single word: done",
  ].join("\n"),
} as const;

/** A request as the proxy forwards it: the stand-in's view of it, with its output cap. */
type Forwarded = MessagesRequest & { max_tokens?: number };

type Read = { messages: { message_id: string; from: { id: string; label: string } }[]; receipt?: string };
type Step = TurnView["steps"][number];

const sleep = (ms: number) => new Promise<void>((resolve) => setTimeout(resolve, ms));

/** The stand-in's receiving: wait until something waits, read it, acknowledge it; then what was read. */
function receiving(steps: readonly Step[]): { move: Move } | { read: Read; after: number } {
  let read: Read | undefined;
  for (const [i, step] of steps.entries()) {
    if (step.name === tool("inbox_read")) {
      const got = json<Read>(step.result);
      if (got?.messages?.length) read = got;
    }
    if (step.name === tool("inbox_ack") && read) return { read, after: i + 1 };
  }
  if (read)
    return {
      move: {
        call: tool("inbox_ack"),
        input: {
          message_ids: read.messages.map((m) => m.message_id),
          ...(read.receipt ? { receipt: read.receipt } : {}),
        },
      },
    };
  const last = steps[steps.length - 1];
  if (last?.name === tool("inbox_wait") && json<{ outcome: string }>(last.result)?.outcome === "ready")
    return { move: { call: tool("inbox_read"), input: {} } };
  return { move: { call: tool("inbox_wait"), input: { timeout_ms: 120_000 } } };
}

interface ParticipantView {
  participantId: string;
  label: string;
  runId: string;
  deliveryMode: string;
  state: string;
  closeReason?: string;
}
interface MessageView {
  messageId: string;
  sender: { participantId: string; generation: number };
  intent: string;
  inReplyTo?: string;
  deliveries: { recipient: string; state: string; attempts: number; receivedVia?: string }[];
}

/** One model request as the proxy forwarded it: whose, how big, and what the proxy reserved for it. */
interface Measured {
  role: string;
  tools: boolean;
  bytes: number;
  reservedUsd: number;
  status: number;
}

describe.runIf(CLAUDE !== undefined && process.platform === "linux")(
  `peer collaboration with ${LIVE ? "a real model" : "the scripted stand-in"} (#1856, two agents)`,
  () => {
    let model: ModelStandIn | undefined;
    let proxy: Awaited<ReturnType<typeof liveProxy<Forwarded>>> | undefined;
    let daemon: TestDaemon;
    let root: string;
    const measured: Measured[] = [];
    /** Each part's latest request, from which its tool-call sequence is read. */
    const latest = new Map<string, MessagesRequest>();

    beforeAll(async () => {
      // First, before anything is created or started: no capped proxy, no live case.
      if (LIVE_KEY_OR_REFUSAL && "refusal" in LIVE_KEY_OR_REFUSAL)
        throw new Error(`${LIVE_REFUSED}: ${LIVE_KEY_OR_REFUSAL.refusal}`);
      root = await mkdtemp(join(tmpdir(), "orrery-peers-live-"));
      if (!LIVE)
        model = await modelStandIn({
          asker: (view) => {
            if (!view.steps.some((s) => s.name === tool("peer_send"))) {
              const lists = view.steps.filter((s) => s.name === tool("peers_list"));
              const listed = lists.length
                ? json<{ peers: { id: string; label: string }[] }>(lists.at(-1)!.result)
                : undefined;
              const answer = listed?.peers.find((p) => p.label === "answer");
              if (answer) return { call: tool("peer_send"), input: { to: [answer.id], body: QUESTION } };
              // Not opened yet: look again shortly.
              const again: Move = { call: tool("peers_list"), input: {} };
              return lists.length ? { hold: sleep(300), then: again } : again;
            }
            const sent = view.steps.findIndex((s) => s.name === tool("peer_send"));
            const got = receiving(view.steps.slice(sent + 1));
            return "move" in got ? got.move : { text: "done" };
          },
          answerer: (view) => {
            const got = receiving(view.steps);
            if ("move" in got) return got.move;
            if (view.steps.slice(got.after).some((s) => s.name === tool("peer_send"))) return { text: "done" };
            const question = got.read.messages[0]!;
            return {
              call: tool("peer_send"),
              input: { to: [question.from.id], body: ANSWER, in_reply_to: question.message_id },
            };
          },
        });
      // The stand-in is reached through the same capped proxy as the real model, so every request
      // Claude Code sends is admitted (or refused) and reserved exactly as in the live run.
      const observe = (exchange: LiveExchange<Forwarded>) => {
        const forwarded = JSON.stringify(exchange.request);
        const reservation = reservationFor(
          exchange.request as unknown as Record<string, unknown>,
          Buffer.byteLength(forwarded, "utf8"),
        );
        const role = viewOf(exchange.request).role;
        const tools = (exchange.request.tools?.length ?? 0) > 0;
        measured.push({
          role,
          tools,
          bytes: Buffer.byteLength(forwarded, "utf8"),
          reservedUsd: "usd" in reservation ? reservation.usd : Number.NaN,
          status: exchange.status,
        });
        if (tools) latest.set(role, exchange.request);
      };
      const key = LIVE ? LIVE_KEY : "sk-orrery-1856-stand-in";
      if (key === undefined) throw new Error(LIVE_REFUSED);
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
      // Claude Code talks only to the proxy, with a placeholder key and its own empty config.
      const claudeEnv = {
        ANTHROPIC_BASE_URL: proxy.url,
        ANTHROPIC_API_KEY: "sk-orrery-1856-live",
        CLAUDE_CONFIG_DIR: join(root, "claude-config"),
        CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC: "1",
        ANTHROPIC_MODEL: LIVE_MODEL,
        ANTHROPIC_SMALL_FAST_MODEL: LIVE_MODEL,
        // As in the native test: the peer tools are offered by name, not behind tool search.
        ENABLE_TOOL_SEARCH: "false",
        // Claude Code's minimal mode: three built-in tools beside Orrery's, and a short system
        // prompt. Its full set makes each request about 97 KB, which the proxy reserves at about
        // $0.53 a call, so two agents' calls in flight at once pass the $1 ceiling; minimal, about
        // 10 KB and $0.08. Orrery's side of the session is the same (the same events on the run).
        CLAUDE_CODE_SIMPLE: "1",
      };
      const branch = (node: string) => `
      ${node}:
        graph:
          start: s
          nodes:
            s: { type: start }
            ${node}:
              type: agent
              agent: { id: claude }
              prompt: ${JSON.stringify(PROMPTS[node as keyof typeof PROMPTS])}
              collaboration: { group: team, can: [discover, send, receive] }
            e: { type: end }
          edges: [{ from: s, to: ${node} }, { from: ${node}, to: e }]`;
      await writeFile(
        join(root, "team.yaml"),
        `
id: team
name: peer collaboration, live
start: s
nodes:
  s: { type: start }
  team:
    type: parallel
    concurrency: 2
    branches:${branch("ask")}${branch("answer")}
  done: { type: end }
edges:
  - { from: s, to: team }
  - { from: team, to: done }
`,
      );
      daemon = await startTestDaemon({
        name: "peers-live",
        env: FLAG,
        config: JSON.stringify({
          version: 1,
          workflows: [join(root, "*.yaml")],
          templates: [],
          experimental: { "claude-agent-sdk": true },
          collaboration: { groups: { team: { maxParticipants: 2 } } },
          agents: [
            {
              id: "claude",
              driver: "claude-agent-sdk",
              command: CLAUDE,
              env: claudeEnv,
              permissions: { default: "allow" },
              claudeCode: { maxTurns: MAX_TURNS },
            },
          ],
        }),
      });
    }, 120_000);

    afterAll(async () => {
      await daemon?.close();
      if (proxy) {
        proxy.server.closeAllConnections();
        proxy.server.close();
        const file = process.env["ORRERY_PEERS_LIVE_USAGE_FILE"];
        if (file && LIVE) await writeFile(file, liveUsageLine(LIVE_MODEL, proxy.usage));
      }
      await model?.close();
      if (root) await rm(root, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 });
    });

    const call = async (method: string, params: unknown): Promise<Record<string, unknown>> => {
      const answer = await daemon.call(method, params);
      if (!answer.ok) throw new Error(`${method}: ${answer.error.code}: ${answer.error.message}`);
      return answer.result as Record<string, unknown>;
    };
    async function until<T>(what: string, read: () => Promise<T | undefined>, ms = 10 * 60_000): Promise<T> {
      const end = Date.now() + ms;
      for (;;) {
        const value = await read();
        if (value !== undefined) return value;
        if (Date.now() > end) throw new Error(`timed out waiting for ${what}`);
        await sleep(500);
      }
    }

    it(
      "ask sends a question, answer reads it and replies, and ask receives the reply",
      { timeout: 15 * 60_000 },
      async () => {
        const admitted = await call("runs.admit", {
          workflowId: "team",
          vars: {},
          idempotencyKey: `peers-live-${randomUUID()}`,
        });
        const runId = admitted.runId as string;
        const runOf = async (id: string) => ((await call("runs.get", { runId: id })).run as { status: string }).status;
        const ended = (status: string) => ["succeeded", "failed", "cancelled"].includes(status);
        const participants = async () =>
          (await call("peers.participants.list", { runId })).participants as ParticipantView[];
        const messages = async () => (await call("peers.messages.list", { runId })).messages as MessageView[];

        // What the evidence gathers as the run goes, written whether or not the run passes.
        let team = new Map<string, ParticipantView>();
        let found: MessageView[] = [];
        let runStatus = "unknown";
        let passed = false;
        const record = async () => {
          const label = (participantId: string) =>
            [...team.values()].find((p) => p.participantId === participantId)?.label ?? "unknown";
          const sequence = (role: string) => {
            const request = latest.get(role);
            return request
              ? viewOf(request).steps.map((s) => ({ tool: s.name.replace(/^mcp__orrery__/, ""), error: s.isError }))
              : [];
          };
          const byRole = (role: string) => measured.filter((m) => m.role === role && m.tools);
          const evidence = {
            issue: 1856,
            format: 1,
            recordedAt: new Date().toISOString(),
            mode: LIVE ? "live" : "stand-in",
            model: LIVE ? LIVE_MODEL : "scripted stand-in",
            participants: [...team.values()].map((p) => ({
              label: p.label,
              deliveryMode: p.deliveryMode,
              state: p.state,
              ...(p.closeReason !== undefined ? { closeReason: p.closeReason } : {}),
            })),
            toolCalls: { ask: sequence("asker"), answer: sequence("answerer") },
            messages: found.map((m) => ({
              messageId: m.messageId,
              from: label(m.sender.participantId),
              intent: m.intent,
              ...(m.inReplyTo !== undefined
                ? { inReplyTo: m.inReplyTo, repliesToQuestion: found.some((q) => q.messageId === m.inReplyTo) }
                : {}),
              deliveries: m.deliveries.map((d) => ({
                to: label(d.recipient),
                state: d.state,
                attempts: d.attempts,
                ...(d.receivedVia !== undefined ? { via: d.receivedVia } : {}),
              })),
            })),
            requests: {
              total: measured.length,
              withTools: measured.filter((m) => m.tools).length,
              ask: byRole("asker").length,
              answer: byRole("answerer").length,
              bytes: measured.map((m) => m.bytes),
              maxBytes: Math.max(0, ...measured.map((m) => m.bytes)),
              totalBytes: measured.reduce((sum, m) => sum + m.bytes, 0),
              reservedUsd: Number(measured.reduce((sum, m) => sum + m.reservedUsd, 0).toFixed(4)),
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
                  },
                }
              : {}),
            outcome: { runStatus, messages: found.length, passed },
          };
          const text = `${JSON.stringify(evidence, null, 2)}\n`;
          const leaks = redactionProblems(text, {
            key: LIVE_KEY,
            proxy: proxy?.url,
            model: model?.url,
            daemon: daemon.url,
            token: daemon.token,
            root,
            store: daemon.dir,
            tmpdir: tmpdir(),
            home: homedir(),
            host: hostname(),
            question: QUESTION,
            answer: ANSWER,
          });
          if (leaks.length > 0) throw new Error(`the evidence would carry ${leaks.join(", ")}; not written`);
          if (EVIDENCE_OUT) await writeFile(EVIDENCE_OUT, text);
          console.warn(text);
        };

        let failure: Error | undefined;
        try {
          team = await until("ask and answer to register", async () => {
            const all = new Map((await participants()).map((p) => [p.label, p]));
            if (all.has("ask") && all.has("answer")) return all;
            if (ended(await runOf(runId))) throw new Error("the run ended before both participants registered");
            return undefined;
          });
          const id = (label: string) => team.get(label)!.participantId;
          expect(
            [...team.values()].map((p) => [p.label, p.deliveryMode]).sort(),
            "both read through their tools",
          ).toEqual([
            ["answer", "tools"],
            ["ask", "tools"],
          ]);
          expect(team.get("ask")!.runId).not.toBe(team.get("answer")!.runId);

          // The conversation ends: both steps' turns finish and the run with them.
          runStatus = await until("the run to end", async () => {
            const status = await runOf(runId);
            return ended(status) ? status : undefined;
          });
          team = new Map((await participants()).map((p) => [p.label, p]));
          found = await messages();

          // One question from ask to answer, received through the tools.
          const questions = found.filter((m) => m.sender.participantId === id("ask"));
          expect(questions.length, "ask sent exactly one message").toBe(1);
          const question = questions[0]!;
          expect(question.inReplyTo).toBeUndefined();
          expect(question.deliveries.map((d) => d.recipient)).toEqual([id("answer")]);
          expect(["received", "acknowledged"]).toContain(question.deliveries[0]!.state);
          expect(question.deliveries[0]!.receivedVia).toBe("tools");

          // One reply from answer to ask, correlated with the question, received through the tools.
          const replies = found.filter((m) => m.sender.participantId === id("answer"));
          expect(replies.length, "answer sent exactly one message").toBe(1);
          const reply = replies[0]!;
          expect(reply.inReplyTo, "the reply names the question").toBe(question.messageId);
          expect(reply.deliveries.map((d) => d.recipient)).toEqual([id("ask")]);
          expect(["received", "acknowledged"]).toContain(reply.deliveries[0]!.state);
          expect(reply.deliveries[0]!.receivedVia).toBe("tools");
          expect(found.length, "no other message in the scope").toBe(2);

          // Both steps completed and the run succeeded.
          expect([...team.values()].map((p) => [p.label, p.state, p.closeReason]).sort()).toEqual([
            ["answer", "closed", "step-completed"],
            ["ask", "closed", "step-completed"],
          ]);
          expect(runStatus).toBe("succeeded");

          if (proxy) {
            // Every call reached the model: none refused, no estimate breached.
            expect(proxy.usage.calls).toBeGreaterThan(0);
            expect(proxy.usage.breaches, liveUsageLine(LIVE_MODEL, proxy.usage)).toEqual([]);
            expect(proxy.usage.refused, liveUsageLine(LIVE_MODEL, proxy.usage)).toBe(0);
          }
          if (!LIVE) {
            // What the live run would reserve: each call's worst case at Opus 5.5's rates is at most an
            // eighth of the ceiling, so even with every call recorded at its whole reservation eight
            // calls fit, and two agents' calls in flight at once are far from it.
            const largest = Math.max(...measured.map((m) => m.reservedUsd));
            expect(largest, JSON.stringify(measured)).toBeLessThanOrEqual(LIVE_MAX_USD / 8);
          }
          passed = true;
        } catch (error) {
          failure = error instanceof Error ? error : new Error(String(error));
        }
        try {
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
