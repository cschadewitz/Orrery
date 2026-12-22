/**
 * Native qualification of peer collaboration (#1856, #1854; incubating flag `peer-collaboration`):
 * the evidence level `native`. Unlike the five-agent driver (`synthetic`, `durable`), nothing here
 * calls the peer service. A real `orrery serve` runs with the flag on; a workflow puts five agent
 * steps in one collaboration group; each step is a real Claude Code process on the Claude Agent
 * SDK route, which makes its own peer tool calls through Orrery's in-process `orrery` server. A
 * scripted stand-in answers for the model (`peers-native-stand-in.ts`), so the run needs no
 * account or key and costs nothing. `peers-native.yml` installs the pinned Claude Code and runs
 * this with `ORRERY_CLAUDE_SDK_CLAUDE` set to it; without it there is nothing to run.
 *
 * The five, in one parallel node of one run (one scope):
 *
 * - `ask` lists its peers, asks `answer` a question (and sends the same send again with the same
 *   idempotency key: a replay), waits for the answer with `inbox_wait`, reads and acknowledges it,
 *   then reports to `scribe`;
 * - `answer` (`collaboration.steer: true`) waits, reads, acknowledges and replies, then waits
 *   again, and an operator's `peers.steer` lands in that running turn at its next tool boundary;
 * - `scribe` never reads its inbox: its turn is still running when the report arrives, so the
 *   report reaches it at the checkpoint, in an inbox turn Orrery composes;
 * - `send` sends `sleep` two messages; the operator cancels the second before `sleep` reads;
 * - `sleep` reads the first and is still in that turn, holding the claim, when the daemon is
 *   stopped. The restarted daemon reads the journal back with every state as it was; after the
 *   operator's effect review and `runs.resume`, `sleep`'s next generation receives the message
 *   again, marked a possible redelivery, and acknowledges it. The cancelled one never reaches it.
 *
 * What this does not show: a real model's behaviour (the stand-in follows a script; it does not
 * decide whether or when to use the tools), other routes (ACP, Codex app-server), the SSH host
 * route, the delegation bridge, or the stdio shim. Each required case it cannot drive is recorded
 * as skipped with why, so the run is `incomplete`, never `passed`, until they are.
 *
 * Set ORRERY_PEER_EVIDENCE to a path to keep the evidence (`tools/peer-evidence-report.js`).
 */
import { execFileSync } from "node:child_process";
import { mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { peerRunScopeId } from "@orrery/core";
import {
  FIVE_AGENT_FAULTS,
  writeFiveAgentEvidence,
  type FiveAgentFault,
  type FiveAgentFaultRecord,
  type FiveAgentInvariant,
  type FiveAgentsEvidence,
} from "@orrery/testing";
import { startTestDaemon, type TestDaemon } from "@orrery/testing/two-daemons";
import {
  json,
  modelStandIn,
  type ModelStandIn,
  type Move,
  type Script,
  type TurnView,
} from "./peers-native-stand-in.js";

const CLAUDE = process.env["ORRERY_CLAUDE_SDK_CLAUDE"];
const EVIDENCE = process.env["ORRERY_PEER_EVIDENCE"];

const tool = (name: string) => `mcp__orrery__${name}`;
const QUESTION = "QUESTION-1856: what is six times seven?";
const ANSWER = "ANSWER-1856: forty-two";
const REPORT = "REPORT-1856: the answer is forty-two";
const KEEP = "KEEP-1856: the build is green";
const DROP = "DROP-1856: ignore the build";
const FULL = "FULL-1856: one more than the mailbox takes";
const LATE = "LATE-1856: nobody reads this in time";
const STEER = "STEER-1856: also say which test you ran";
/** The text Orrery puts first in an inbox turn's prompt (`inboxTurnPrompt`). */
const INBOX_TURN = "While your last turn ran, other agents";

type Listed = { peers: { id: string; label: string }[] };
type Read = {
  messages: { message_id: string; from: { id: string; label: string }; body: string; redelivery?: boolean }[];
  receipt?: string;
};
type Step = TurnView["steps"][number];

const sleep = (ms: number) => new Promise<void>((resolve) => setTimeout(resolve, ms));

/** A promise and its resolver, for a part the test lets go of. */
function signal(): { promise: Promise<void>; fire: () => void } {
  let fire!: () => void;
  const promise = new Promise<void>((resolve) => (fire = resolve));
  return { promise, fire };
}

/**
 * Receiving through the tools, from `steps`: wait until something waits, read it, acknowledge it.
 * Answers the next call, or what was read once it is acknowledged.
 */
function receiving(steps: readonly Step[], timeoutMs = 120_000): { move: Move } | { read: Read; after: number } {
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
  return { move: { call: tool("inbox_wait"), input: { timeout_ms: timeoutMs } } };
}

/** The latest `peers_list` answer naming every label in `labels`, or a move that asks again. */
function directory(steps: readonly Step[], labels: readonly string[]): Map<string, string> | Move {
  const lists = steps.filter((s) => s.name === tool("peers_list"));
  const latest = lists.length ? json<Listed>(lists[lists.length - 1]!.result) : undefined;
  const ids = new Map((latest?.peers ?? []).map((p) => [p.label, p.id]));
  if (labels.every((label) => ids.has(label))) return ids;
  // Not everyone has opened yet: look again shortly.
  const again: Move = { call: tool("peers_list"), input: {} };
  return lists.length ? { hold: sleep(300), then: again } : again;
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
  steer: boolean;
}
interface DeliveryView {
  recipient: string;
  state: string;
  attempts: number;
  receivedVia?: string;
  redelivery?: boolean;
  cancelledBy?: string;
}
interface MessageView {
  messageId: string;
  sender: { participantId: string; generation: number };
  intent: string;
  inReplyTo?: string;
  deliveries: DeliveryView[];
}

describe.runIf(CLAUDE !== undefined && process.platform !== "win32")(
  "peer collaboration through a real daemon and real Claude Code agents (#1856, native)",
  () => {
    let model: ModelStandIn;
    let daemon: TestDaemon;
    let root: string;
    let claudeVersion = "unknown";
    const reportAdmitted = signal();
    const goRead = signal();
    const senderDone = signal();
    let sleeperSessions = 0;

    beforeAll(async () => {
      root = await mkdtemp(join(tmpdir(), "orrery-peers-native-"));
      claudeVersion = execFileSync(CLAUDE!, ["--version"], { encoding: "utf8" }).trim();
      const scripts: Record<string, Script> = {
        asker: (view) => {
          if (view.prompt.includes(INBOX_TURN)) return { text: "done: nothing more" };
          const ids = directory(view.steps, ["answer", "scribe"]);
          if (!(ids instanceof Map)) return ids;
          const sends = view.steps.flatMap((s, i) => (s.name === tool("peer_send") ? [i] : []));
          // The question, then the same send again under the same key: a replay admits nothing new.
          const question = { to: [ids.get("answer")], body: QUESTION, idempotency_key: "ask-question-1856" };
          if (sends.length < 2) return { call: tool("peer_send"), input: question };
          const got = receiving(view.steps.slice(sends[1]! + 1));
          if ("move" in got) return got.move;
          if (sends.length === 2)
            return {
              call: tool("peer_send"),
              input: { to: [ids.get("scribe")], body: REPORT, in_reply_to: got.read.messages[0]!.message_id },
            };
          if (json<{ accepted?: boolean }>(view.steps[sends[2]!]!.result)?.accepted) reportAdmitted.fire();
          return { text: "done: asked, answered and reported" };
        },
        answerer: (view) => {
          if (view.prompt.includes(INBOX_TURN)) return { text: "done: nothing more" };
          const got = receiving(view.steps);
          if ("move" in got) return got.move;
          const question = got.read.messages[0]!;
          const replied = view.steps.findIndex((s) => s.name === tool("peer_send"));
          if (replied < 0)
            return {
              call: tool("peer_send"),
              input: { to: [question.from.id], body: ANSWER, in_reply_to: question.message_id },
            };
          // Waiting again, inside the same turn: where an operator's steer lands, at the next tool boundary.
          if (view.raw.includes(STEER)) return { text: "done: answered, and steered" };
          const waits = view.steps.slice(replied + 1).filter((s) => s.name === tool("inbox_wait")).length;
          if (waits < 6) return { call: tool("inbox_wait"), input: { timeout_ms: 5_000 } };
          return { text: "done: answered, never steered" };
        },
        scribe: (view) => {
          if (view.prompt.includes(REPORT)) {
            // In the inbox turn: a note to sleep, under scribe's short time to live, that nobody takes in time.
            const ids = directory(view.steps, ["sleep"]);
            if (!(ids instanceof Map)) return ids;
            if (!view.steps.some((s) => s.name === tool("peer_send")))
              return { call: tool("peer_send"), input: { to: [ids.get("sleep")], body: LATE } };
            return { text: "done: the scribe has the report" };
          }
          // Never reads its inbox: its turn stays open until the report is in the mailbox.
          return { hold: Promise.race([reportAdmitted.promise, sleep(240_000)]), then: { text: "done: idle" } };
        },
        sender: (view) => {
          const ids = directory(view.steps, ["sleep"]);
          if (!(ids instanceof Map)) return ids;
          const sends = view.steps.filter((s) => s.name === tool("peer_send")).length;
          if (sends === 0) return { call: tool("peer_send"), input: { to: [ids.get("sleep")], body: KEEP } };
          if (sends === 1) return { call: tool("peer_send"), input: { to: [ids.get("sleep")], body: DROP } };
          // sleep's mailbox holds two, under send's lowered mailboxDepth: a third is refused.
          if (sends === 2) return { call: tool("peer_send"), input: { to: [ids.get("sleep")], body: FULL } };
          senderDone.fire();
          return { text: "done: sent" };
        },
        sleeper: (view) => {
          if (view.prompt.includes(INBOX_TURN)) return { text: "done: nothing more" };
          if (view.steps.length === 0) sleeperSessions++;
          if (sleeperSessions === 1) {
            // The first generation reads once the operator has cancelled, then never ends its turn:
            // the daemon stops under it while it holds the claim.
            if (view.steps.length === 0) return { hold: goRead.promise, then: { call: tool("inbox_read"), input: {} } };
            return { hold: new Promise(() => {}), then: { text: "never" } };
          }
          const got = receiving(view.steps);
          if ("move" in got) return got.move;
          return { text: "done: kept" };
        },
      };
      model = await modelStandIn(scripts);
      const branch = (key: string, node: string, role: string, extra = "") => `
      ${key}:
        graph:
          start: s
          nodes:
            s: { type: start }
            ${node}:
              type: agent
              agent: { id: claude }
              prompt: "ROLE:${role}. Work with your peers through the orrery peer tools."
              collaboration: { group: team, can: [discover, send, receive]${extra} }
            e: { type: end }
          edges: [{ from: s, to: ${node} }, { from: ${node}, to: e }]`;
      await writeFile(
        join(root, "five.yaml"),
        `
id: five
name: five agents
start: s
nodes:
  s: { type: start }
  team:
    type: parallel
    concurrency: 5
    branches:${branch("asker", "ask", "asker")}${branch("answerer", "answer", "answerer", ", steer: true")}${branch("scribe", "scribe", "scribe", ", limits: { ttlMs: 2000 }")}${branch("sender", "send", "sender", ", limits: { mailboxDepth: 2 }")}${branch("sleeper", "sleep", "sleeper")}
  done: { type: end }
edges:
  - { from: s, to: team }
  - { from: team, to: done }
`,
      );
      daemon = await startTestDaemon({
        name: "peers-native",
        env: { ORRERY_INCUBATING: "peer-collaboration" },
        config: JSON.stringify({
          version: 1,
          workflows: [join(root, "*.yaml")],
          templates: [],
          experimental: { "claude-agent-sdk": true },
          // A claim left by a session that died lapses after 5 s rather than the default 2 min.
          collaboration: { groups: { team: { maxParticipants: 8 } }, limits: { claimTtlMs: 5_000 } },
          agents: [
            {
              id: "claude",
              driver: "claude-agent-sdk",
              command: CLAUDE,
              env: {
                ANTHROPIC_BASE_URL: model.url,
                ANTHROPIC_API_KEY: "sk-orrery-1856-test",
                CLAUDE_CONFIG_DIR: join(root, "claude-config"),
                CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC: "1",
                // Claude Code defers MCP tools behind its tool search by default; the script calls them by name.
                ENABLE_TOOL_SEARCH: "false",
              },
              permissions: { default: "allow" },
            },
          ],
        }),
      });
    }, 90_000);

    afterAll(async () => {
      goRead.fire();
      reportAdmitted.fire();
      await daemon?.close();
      await model?.close();
      await rm(root, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 });
    });

    const call = async (method: string, params: unknown): Promise<Record<string, unknown>> => {
      const answer = await daemon.call(method, params);
      if (!answer.ok) throw new Error(`${method}: ${answer.error.code}: ${answer.error.message}`);
      return answer.result as Record<string, unknown>;
    };
    async function until<T>(what: string, read: () => Promise<T | undefined>, ms = 120_000): Promise<T> {
      const end = Date.now() + ms;
      for (;;) {
        const value = await read();
        if (value !== undefined) return value;
        if (Date.now() > end) throw new Error(`timed out waiting for ${what}`);
        await sleep(250);
      }
    }
    const participants = async (runId: string) =>
      (await call("peers.participants.list", { runId })).participants as ParticipantView[];
    const messages = async (runId: string) => (await call("peers.messages.list", { runId })).messages as MessageView[];
    const body = async (runId: string, messageId: string) =>
      ((await call("peers.messages.get", { runId, messageId })).message as { body: string }).body;

    it("runs the five through their tools, a checkpoint, a steer, a cancel and a daemon restart", async () => {
      const invariants: FiveAgentInvariant[] = [];
      const check = (name: string, held: boolean, detail?: string) => {
        invariants.push({ name, held, ...(detail === undefined ? {} : { detail }) });
        expect(held, `${name}${detail ? `: ${detail}` : ""}`).toBe(true);
      };
      const cases = new Map<FiveAgentFault, FiveAgentFaultRecord>();
      const record = (fault: FiveAgentFault, result: "passed" | "skipped", outcome: string) =>
        cases.set(fault, { fault, required: true, result, applied: result === "passed", outcome });

      const admitted = await call("runs.admit", { workflowId: "five", vars: {}, idempotencyKey: "peers-native-1856" });
      const runId = admitted.runId as string;
      const byLabel = async () => new Map((await participants(runId)).map((p) => [p.label, p]));
      const five = await until("all five to register", async () => {
        const all = await byLabel();
        return all.size === 5 ? all : undefined;
      });
      check(
        "five participants in one scope, each a step of its own child run, all reached through the tools",
        [...five.values()].every((p) => p.deliveryMode === "tools") &&
          new Set([...five.values()].map((p) => p.runId)).size === 5,
        JSON.stringify([...five.values()].map((p) => [p.label, p.deliveryMode])),
      );
      const id = (label: string) => five.get(label)!.participantId;
      const presence = async (label: string) => (await byLabel()).get(label)?.presence;

      // ---- presence (#2254), read from the daemon's own state: sleep's first turn holds until the
      // test lets it read, so its step is in a turn the daemon sent and has not seen end.
      check(
        "a step whose turn is running is busy",
        (await until("sleep to be busy", async () => ((await presence("sleep")) === "busy" ? true : undefined))) ===
          true,
      );

      // ---- a full mailbox, then cancel: send's third message is refused; the operator cancels the
      // second before sleep reads.
      await senderDone.promise;
      const toSleeper = await until("send's two messages to sleep", async () => {
        const found = (await messages(runId)).filter((m) => m.sender.participantId === id("send"));
        return found.length === 2 ? found : undefined;
      });
      const bodies = new Map(
        await Promise.all(toSleeper.map(async (m) => [await body(runId, m.messageId), m] as const)),
      );
      const keep = bodies.get(KEEP)!;
      const drop = bodies.get(DROP)!;
      check("send's messages were admitted from its real tool calls", keep !== undefined && drop !== undefined);
      const third = model.requests
        .filter((r) => r.role === "sender")
        .flatMap((r) => r.view.steps)
        .find((s) => s.name === tool("peer_send") && JSON.stringify(s.input).includes(FULL));
      check(
        "send's third message was refused as a tool error at sleep's mailbox depth, and admitted nothing",
        third?.isError === true &&
          (await messages(runId)).filter((m) => m.sender.participantId === id("send")).length === 2,
        third?.result,
      );
      record(
        "fill-mailbox",
        "passed",
        `send (limits.mailboxDepth: 2) sent a third message while two waited for sleep; Claude Code got the refusal as a tool error ("${(third?.result ?? "").slice(0, 160)}") and nothing was admitted.`,
      );
      const cancelled = (await call("peers.messages.cancel", { runId, messageId: drop.messageId }))
        .message as MessageView;
      check(
        "the operator's cancel stops the undelivered message",
        cancelled.deliveries.every((d) => d.state === "cancelled" && d.cancelledBy === "operator"),
        JSON.stringify(cancelled.deliveries),
      );

      // ---- steer: once `answer` has replied and waits again inside the same turn.
      const answer = await until("answer's reply", async () =>
        (await messages(runId)).find((m) => m.sender.participantId === id("answer") && m.inReplyTo !== undefined),
      );
      // The daemon says when answer's turn is inside that blocking wait (#2254): listening.
      check(
        "a step whose turn is inside inbox_wait is listening",
        (await until("answer to be listening", async () =>
          (await presence("answer")) === "listening" ? true : undefined,
        )) === true,
      );
      const steered = await longCall(daemon, "peers.steer", {
        runId: five.get("answer")!.runId,
        stepRunId: five.get("answer")!.stepRunId,
        text: STEER,
      });
      check(
        "peers.steer answers steered for a node that opted in on a route with native steer",
        steered.outcome === "steered",
        JSON.stringify(steered),
      );

      // ---- the conversation ends: ask, answer, scribe and send complete their steps.
      await until(
        "ask, answer, scribe and send to complete",
        async () => {
          const all = await byLabel();
          return ["ask", "answer", "scribe", "send"].every((label) => all.get(label)?.closeReason === "step-completed")
            ? true
            : undefined;
        },
        180_000,
      );

      // ---- expiry: scribe's note to sleep (scribe's limits.ttlMs is 2 s) expires before sleep reads.
      const late = await until("scribe's note to sleep to expire", async () =>
        (await messages(runId)).find(
          (m) => m.sender.participantId === id("scribe") && m.deliveries[0]?.state === "expired",
        ),
      );

      // ---- restart: `sleep` reads, holds the claim inside its turn, and the daemon stops under it.
      goRead.fire();
      await until("sleep to hold its claim", async () => {
        const m = (await messages(runId)).find((x) => x.messageId === keep.messageId);
        return m?.deliveries[0]?.state === "claimed" ? true : undefined;
      });
      const before = await messages(runId);
      const journal = join(daemon.dir, ".orrery");
      await daemon.stop();
      await daemon.start();
      const after = await messages(runId);
      // Nothing drives the run until it is resumed: no live process holds its lease.
      check(
        "after the restart, the interrupted step's participant is disconnected, not unknown",
        (await presence("sleep")) === "disconnected",
        await presence("sleep"),
      );
      const states = (list: MessageView[]) =>
        JSON.stringify(list.map((m) => [m.messageId, m.deliveries.map((d) => [d.recipient, d.state, d.attempts])]));
      check(
        "the restarted daemon reads every message and delivery state back from the journal",
        states(after) === states(before),
        `${states(before)} vs ${states(after)} (${journal})`,
      );
      check(
        "the claim held by the session the restart killed is still recorded as claimed",
        after.find((m) => m.messageId === keep.messageId)?.deliveries[0]?.state === "claimed",
      );

      // ---- the operator reviews the step that never finished and resumes the run.
      const recovery = (await call("runs.recovery", { runId })) as {
        assessment: {
          options: {
            kind: string;
            runsAgain: { runId: string; stepRunId: string; nodeId: string; effect: string }[];
          }[];
        };
      };
      const uncertain = recovery.assessment.options
        .find((o) => o.kind === "resume")!
        .runsAgain.find((s) => s.nodeId === "sleep" && s.effect === "uncertain");
      check("the interrupted agent step is the one recovery asks a person to review", uncertain !== undefined);
      await call("runs.reviewEffect", {
        runId: uncertain!.runId,
        stepRunId: uncertain!.stepRunId,
        decision: "run-again",
        note: "native peer qualification: the step only read its inbox",
      });
      const resumed = (await longCall(daemon, "runs.resume", { runId }, 240_000)).run as { status: string };
      check("the resumed run succeeds", resumed.status === "succeeded", JSON.stringify(resumed));

      // ---- what ended where.
      const final = await messages(runId);
      const finalParticipants = await byLabel();
      const of = (messageId: string) => final.find((m) => m.messageId === messageId)!;
      const question = final.filter(
        (m) => m.sender.participantId === id("ask") && m.deliveries[0]?.recipient === id("answer"),
      );
      check("the replayed send admitted one message", question.length === 1, `${question.length}`);
      const askerSends = model.requests
        .filter((r) => r.role === "asker")
        .flatMap((r) => r.view.steps)
        .filter((s) => s.name === tool("peer_send"))
        .map((s) => json<{ replayed?: boolean; message_id?: string }>(s.result));
      const replay = askerSends.find((s) => s?.replayed === true);
      check(
        "the second send under the same key answered replayed, with the same message id",
        replay?.message_id === question[0]?.messageId,
      );
      record(
        "replay-send",
        "passed",
        "Claude Code sent the same peer_send twice under one idempotency key; the second answered replayed and the scope holds one message.",
      );
      check(
        "answer received the question through its tools and acknowledged it",
        question[0]!.deliveries[0]!.state === "acknowledged" && question[0]!.deliveries[0]!.receivedVia === "tools",
        JSON.stringify(question[0]!.deliveries),
      );
      check(
        "ask received the reply through inbox_wait and inbox_read, and acknowledged it",
        of(answer.messageId).deliveries[0]!.state === "acknowledged" &&
          of(answer.messageId).inReplyTo === question[0]!.messageId,
        JSON.stringify(of(answer.messageId).deliveries),
      );
      const askerSaw = model.requests.some((r) => r.role === "asker" && r.view.raw.includes(ANSWER));
      check("the reply's body reached the asking agent's model", askerSaw);

      const report = final.find(
        (m) => m.sender.participantId === id("ask") && m.deliveries[0]?.recipient === id("scribe"),
      );
      check(
        "scribe received the report at the checkpoint, never through a tool",
        report?.deliveries[0]?.state === "received" && report.deliveries[0].receivedVia === "checkpoint",
        JSON.stringify(report?.deliveries),
      );
      const scribePrompts = model.requests.filter((r) => r.role === "scribe" && r.view.prompt.includes(INBOX_TURN));
      check(
        "the report reached scribe's model in an inbox turn Orrery composed, and scribe made no inbox call",
        scribePrompts.some((r) => r.view.prompt.includes(REPORT)) &&
          !model.requests.some(
            (r) => r.role === "scribe" && r.view.steps.some((s) => s.name.startsWith(tool("inbox_"))),
          ),
      );

      const steerSeen = model.requests.filter((r) => r.role === "answerer" && r.view.raw.includes(STEER));
      check(
        "the steer reached answer's model inside the running turn, beside a tool result, not as a prompt",
        steerSeen.length > 0 && steerSeen.every((r) => !r.view.prompt.includes(STEER)),
      );
      const steerPlace = steerSeen[0]?.view.steps.some((s) => s.result.includes(STEER))
        ? "in a tool result"
        : "beside the tool results";
      record(
        "steer",
        "passed",
        `peers.steer on answer (collaboration.steer: true) answered steered; Claude Code handed the text to the model ${steerPlace} of its next main-thread tool call, in the same turn.`,
      );

      check(
        "the cancelled message never reached sleep",
        of(drop.messageId).deliveries[0]!.state === "cancelled" &&
          !model.requests.some((r) => r.role === "sleeper" && r.view.raw.includes(DROP)),
      );
      record(
        "cancel-during-delivery",
        "passed",
        "The operator's peers.messages.cancel stopped a pending delivery; it stayed cancelled across the restart and no model saw its body.",
      );

      const sleeper = finalParticipants.get("sleep")!;
      const kept = of(keep.messageId).deliveries[0]!;
      check("sleep's next generation took over after the restart", sleeper.generation >= 2, `${sleeper.generation}`);
      check(
        "the message claimed by the killed session reached the next generation, marked a possible redelivery, and was acknowledged",
        kept.state === "acknowledged" && kept.redelivery === true,
        JSON.stringify(kept),
      );
      const redelivered = model.requests.some(
        (r) =>
          r.role === "sleeper" &&
          r.view.steps.some((s) =>
            json<Read>(s.result)?.messages?.some((m) => m.body === KEEP && m.redelivery === true),
          ),
      );
      check("the next generation's model was told the message may have been delivered before", redelivered);
      record(
        "kill-recipient-at-claim",
        "passed",
        "sleep's Claude Code held a claim inside its turn when the daemon stopped; the claim lapsed and the next generation received the message again, flagged redelivery, and acknowledged it.",
      );
      record(
        "restart-daemon",
        "passed",
        "orrery serve was stopped and started over the same store; every message and delivery state read back unchanged, and after an effect review the run resumed and finished.",
      );

      check(
        "the expired note stayed expired and never reached sleep's model",
        of(late.messageId).deliveries[0]!.state === "expired" &&
          !model.requests.some((r) => r.role === "sleeper" && r.view.raw.includes(LATE)),
      );
      record(
        "expire",
        "passed",
        "scribe (limits.ttlMs: 2000) sent sleep a note from its inbox turn while sleep's turn was held; the daemon's sweeper expired it, and sleep's next generation never saw it.",
      );

      const unsettled = final
        .flatMap((m) => m.deliveries)
        .filter((d) => d.state === "pending" || d.state === "claimed");
      check("nothing is left pending or claimed", unsettled.length === 0, JSON.stringify(unsettled));
      check(
        "every participant closed when its step completed",
        [...finalParticipants.values()].every((p) => p.state === "closed"),
        JSON.stringify([...finalParticipants.values()].map((p) => [p.label, p.state, p.closeReason])),
      );

      // The cases this run does not drive, and why.
      record(
        "kill-sender-after-admission",
        "skipped",
        "Not driven natively: killing a sender's agent process fails its step; the durable level covers the mailbox side.",
      );
      record(
        "replace-session-with-shim",
        "skipped",
        "The stdio shim is not offered to any agent yet (relayLocalOnly.stdioFallback is off while its token boundary is reviewed, #1855).",
      );
      record(
        "revoke-mid-delivery",
        "skipped",
        "Not driven natively: this daemon's runs belong to its local owner, whose peers.use cannot be revoked mid-run here.",
      );
      record(
        "drop-tunnel",
        "skipped",
        "No second daemon: the delegation bridge and its tunnel are not part of this run (two-daemon peer tests cover the bridge).",
      );

      const faults = FIVE_AGENT_FAULTS.map((fault) => cases.get(fault)!);
      const stateCounts: Record<string, number> = {};
      for (const d of final.flatMap((m) => m.deliveries)) stateCounts[d.state] = (stateCounts[d.state] ?? 0) + 1;
      const broken = invariants.some((i) => !i.held);
      const missing = faults.filter((f) => f.result === "skipped").map((f) => f.fault);
      const evidence: FiveAgentsEvidence = {
        kind: "orrery.peer-five-agents.evidence",
        version: 2,
        level: "native",
        seed: 0,
        scopeId: peerRunScopeId(runId),
        size: {
          agents: finalParticipants.size,
          messages: final.length,
          deliveries: final.reduce((n, m) => n + m.deliveries.length, 0),
          faults: faults.filter((f) => f.applied).length,
        },
        participants: [...finalParticipants.values()].map((p) => ({
          label: p.label,
          generation: p.generation,
          state: p.state,
          deliveryMode: p.deliveryMode,
          bridged: false,
        })),
        faults,
        states: stateCounts,
        invariants,
        status: broken ? "failed" : missing.length ? "incomplete" : "passed",
        missing,
        route: {
          driver: "claude-agent-sdk",
          agent: `Claude Code ${claudeVersion}`,
          model: "a scripted stand-in for the Messages API (peers-native-stand-in.ts), not a model",
        },
      };
      if (EVIDENCE) await writeFiveAgentEvidence(EVIDENCE, [evidence]);
      expect(evidence.status).toBe("incomplete");
    }, 600_000);
  },
);
