/**
 * Native qualification of peer collaboration (#1856, #1854, #1855; experimental flag
 * `peer-collaboration`): the evidence level `native`. Unlike the five-agent driver (`synthetic`,
 * `durable`), nothing here calls the peer service. A real `orrery serve` runs with the flag on; a
 * workflow puts its collaborating agent steps in one collaboration group of one run (one scope);
 * each step is a real agent process making its own peer tool calls. A scripted stand-in answers for
 * the model (`peers-native-stand-in.ts`), so the run needs no account or key and costs nothing.
 * `peers-native.yml` installs the pinned Claude Code and the pinned ACP adapter and runs this with
 * `ORRERY_CLAUDE_SDK_CLAUDE` and `ORRERY_PEERS_ACP_AGENT` set, on a runner with sshd; without them
 * there is nothing to run.
 *
 * Around the daemon: a loopback sshd that is an SSH host (`hosts:`) for one agent; a second
 * `orrery serve` (the remote) that a delegated step runs on, reached over a second loopback sshd
 * through a TCP link the test can cut; and a second principal (`lead-1856`, a `client` credential
 * with `--peers`) that starts the run, so its `peers.use` can be revoked mid-run.
 *
 * The participants, in one parallel node:
 *
 * - `ask` (Claude Code on the SSH host) lists its peers, asks `answer` a question (and sends the same
 *   send again with the same idempotency key: a replay), waits for the answer with `inbox_wait`,
 *   reads and acknowledges it, then reports to `scribe`. Its tools reach the daemon through the SSH
 *   connection its session runs over;
 * - `answer` (`collaboration.steer: true`) waits, reads, acknowledges and replies, then waits again,
 *   and an operator's `peers.steer` lands in that running turn at its next tool boundary;
 * - `scribe` never reads its inbox: its turn is still running when the report arrives, so the report
 *   reaches it at the checkpoint, in an inbox turn Orrery composes;
 * - `send` sends `sleep` two messages and a third the mailbox refuses; the operator cancels the
 *   second before `sleep` reads. Then, once the test has cut the delegation tunnel, it sends `far`;
 * - `far` is a step delegated to the remote daemon (`type: orrery-daemon`), where Claude Code joins
 *   the group and is mirrored on the parent through the delegation bridge. While the tunnel is down
 *   the message to it stays pending and nothing reaches the remote; once restored it crosses once;
 * - `lost` (in a loop whose iteration may fail) sends `heir` a message; once it is admitted, the
 *   test kills its Claude Code. Its step fails and its participant closes; the message still
 *   reaches `heir`, which reads and acknowledges it;
 * - `late` runs on an ACP agent without MCP over ACP (Claude Code through the pinned
 *   `@agentclientprotocol/claude-agent-acp` 0.107.3). The daemon starts without the stdio shim, so
 *   its first generation is checkpoint-only; it holds its turn until the restart;
 * - `sleep` reads the first message and is still in that turn, holding the claim, when the daemon
 *   is stopped. It is started again over the same store, now with the owner's `peer-stdio-shim`
 *   opt-in. After the effect reviews and `runs.resume`, `sleep`'s next generation receives the
 *   message again, marked a possible redelivery, and acknowledges it; `late`'s next generation is
 *   the shim's, and reads with tools what `sleep` sends it. While `late` holds the second of those
 *   claimed, the test revokes the run owner's credential: `late`'s acknowledgment is refused, it
 *   closes as revoked, and that delivery becomes undeliverable (revoked). Its step completes.
 *
 * Presence (#2254) is read along the way through `peers.participants.list`: `sleep` and `late` are
 * `busy` in their held turns, `far`'s mirror is `unknown` (its remote daemon drives it), `answer` is
 * `listening` inside its wait before the steer, and after the restart `sleep` and `late`, the only
 * open participants, are `disconnected` until the run is resumed.
 *
 * What this does not show: a real model's behaviour (the stand-in follows a script; it does not
 * decide whether or when to use the tools); the Codex app-server and ACP-with-MCP-over-ACP routes;
 * a separate machine (the SSH host and the remote daemon are on this one, over loopback sshd).
 *
 * Set ORRERY_PEER_EVIDENCE to a path to keep the evidence (`tools/peer-evidence-report.js`).
 */
import { execFileSync } from "node:child_process";
import { randomUUID } from "node:crypto";
import { existsSync, mkdirSync, readFileSync } from "node:fs";
import { mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir, userInfo } from "node:os";
import { dirname, join } from "node:path";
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
import { loopbackSshd, startTestDaemon, type LoopbackSshd, type TestDaemon } from "@orrery/testing/two-daemons";
import { cli, cuttableLink, processesWith, type CuttableLink } from "./peers-native-fixtures.js";
import {
  json,
  modelStandIn,
  type ModelStandIn,
  type Move,
  type Script,
  type TurnView,
} from "./peers-native-stand-in.js";

const CLAUDE = process.env["ORRERY_CLAUDE_SDK_CLAUDE"];
/** An ACP agent's entry script that offers no MCP over ACP (peers-native.yml pins one). */
const ACP_AGENT = process.env["ORRERY_PEERS_ACP_AGENT"];
const EVIDENCE = process.env["ORRERY_PEER_EVIDENCE"];
const SSHD = existsSync("/usr/sbin/sshd") || process.env["ORRERY_REQUIRE_SSHD"] === "1";
const FLAG = { ORRERY_EXPERIMENTAL: "peer-collaboration" };
/**
 * In the environment of `lost`'s Claude Code only, so the test can find the process to kill. Unique
 * to this invocation: another one on the same machine marks its own process with its own value.
 */
const DOOMED_MARK = randomUUID();
const DOOMED = `ORRERY_1856_DOOMED=${DOOMED_MARK}`;

/** A tool as Claude Code names it: Orrery's in-process server, or the stdio shim's `orrery-peers`. */
const tool = (name: string, server = "orrery") => `mcp__${server}__${name}`;
const SHIM = "orrery-peers";
const QUESTION = "QUESTION-1856: what is six times seven?";
const ANSWER = "ANSWER-1856: forty-two";
const REPORT = "REPORT-1856: the answer is forty-two";
const KEEP = "KEEP-1856: the build is green";
const DROP = "DROP-1856: ignore the build";
const FULL = "FULL-1856: one more than the mailbox takes";
const LATE = "LATE-1856: nobody reads this in time";
const STEER = "STEER-1856: also say which test you ran";
const LOST = "LOST-1856: my last words before my process is killed";
const BRIDGE = "BRIDGE-1856: across the delegation tunnel";
const SHIMMED = "SHIM-1856: read this through the stdio shim";
const REVOKED = "REVOKE-1856: this one is in hand when peers.use goes";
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
function receiving(
  steps: readonly Step[],
  options: { timeoutMs?: number; server?: string; beforeAck?: Promise<unknown> } = {},
): { move: Move } | { read: Read; after: number } {
  const t = (name: string) => tool(name, options.server);
  let read: Read | undefined;
  for (const [i, step] of steps.entries()) {
    if (step.name === t("inbox_read")) {
      const got = json<Read>(step.result);
      if (got?.messages?.length) read = got;
    }
    if (step.name === t("inbox_ack") && read) return { read, after: i + 1 };
  }
  if (read) {
    const ack: Move = {
      call: t("inbox_ack"),
      input: {
        message_ids: read.messages.map((m) => m.message_id),
        ...(read.receipt ? { receipt: read.receipt } : {}),
      },
    };
    // Held with the messages read and not yet acknowledged: claimed, mid-delivery.
    return { move: options.beforeAck ? { hold: options.beforeAck, then: ack } : ack };
  }
  const last = steps[steps.length - 1];
  if (last?.name === t("inbox_wait") && json<{ outcome: string }>(last.result)?.outcome === "ready")
    return { move: { call: t("inbox_read"), input: {} } };
  return { move: { call: t("inbox_wait"), input: { timeout_ms: options.timeoutMs ?? 120_000 } } };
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
  bridgedFrom?: { workspaceId: string };
}
interface DeliveryView {
  recipient: string;
  undeliverableReason?: string;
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

describe.runIf(CLAUDE !== undefined && ACP_AGENT !== undefined && SSHD && process.platform === "linux")(
  "peer collaboration through a real daemon and real agents (#1856, native)",
  () => {
    let model: ModelStandIn;
    let daemon: TestDaemon;
    /** The second daemon the `far` step is delegated to. */
    let remote: TestDaemon;
    /** The SSH host `ask` runs on. */
    let hostSshd: LoopbackSshd;
    /** The sshd the delegation tunnel reaches `remote` through, behind `link`. */
    let tunnelSshd: LoopbackSshd;
    let link: CuttableLink;
    let root: string;
    let claudeVersion = "unknown";
    let acpAgentVersion = "unknown";
    /** The run owner's credential: a `client` with `peers.use`, revoked mid-run. */
    let lead: { token: string; credentialId: string };
    const reportAdmitted = signal();
    const goRead = signal();
    const senderDone = signal();
    const heirPrompted = signal();
    const lostSent = signal();
    const lostKilled = signal();
    const farWaiting = signal();
    const tunnelDown = signal();
    const lateGen1Prompted = signal();
    const lateGen2Prompted = signal();
    const lateShimAcked = signal();
    const revoked = signal();
    let tunnelIsDown = false;
    let sleeperSessions = 0;
    const forever = new Promise<void>(() => {});

    beforeAll(async () => {
      root = await mkdtemp(join(tmpdir(), "orrery-peers-native-"));
      claudeVersion = execFileSync(CLAUDE!, ["--version"], { encoding: "utf8" }).trim();
      // The adapter's own package, beside its entry script (`dist/index.js`).
      acpAgentVersion = (
        JSON.parse(readFileSync(join(dirname(dirname(ACP_AGENT!)), "package.json"), "utf8")) as { version: string }
      ).version;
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
            // Held until send has made its three sends: sleep's mailbox depth counts every live message
            // waiting for sleep, whoever sent it, so a note in it before then would take one of the two
            // places send's limit leaves, and send's second message would be refused instead of its third.
            if (!view.steps.some((s) => s.name === tool("peer_send")))
              return {
                hold: senderDone.promise,
                then: { call: tool("peer_send"), input: { to: [ids.get("sleep")], body: LATE } },
              };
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
          if (sends === 3) {
            senderDone.fire();
            // Then, once the test has cut the delegation tunnel, a message to the delegated agent.
            if (!tunnelIsDown) return { hold: tunnelDown.promise, then: { call: tool("peers_list"), input: {} } };
            const far = directory(view.steps, ["far"]);
            if (!(far instanceof Map)) return far;
            return { call: tool("peer_send"), input: { to: [far.get("far")], body: BRIDGE } };
          }
          return { text: "done: sent" };
        },
        sleeper: (view) => {
          if (view.prompt.includes(INBOX_TURN)) return { text: "done: nothing more" };
          if (view.steps.length === 0) sleeperSessions++;
          if (sleeperSessions === 1) {
            // The first generation reads once the operator has cancelled, then never ends its turn:
            // the daemon stops under it while it holds the claim.
            if (view.steps.length === 0) return { hold: goRead.promise, then: { call: tool("inbox_read"), input: {} } };
            return { hold: forever, then: { text: "never" } };
          }
          const got = receiving(view.steps);
          if ("move" in got) return got.move;
          // Then two messages for late's next generation, the shim's: one it reads and acknowledges,
          // and, once it has, one it is holding when the run owner's peers.use is revoked.
          const rest = view.steps.slice(got.after);
          const ids = directory(rest, ["late"]);
          if (!(ids instanceof Map)) return ids;
          const sends = rest.filter((s) => s.name === tool("peer_send")).length;
          if (sends === 0)
            return {
              hold: lateGen2Prompted.promise,
              then: { call: tool("peer_send"), input: { to: [ids.get("late")], body: SHIMMED } },
            };
          if (sends === 1)
            return {
              hold: lateShimAcked.promise,
              then: { call: tool("peer_send"), input: { to: [ids.get("late")], body: REVOKED } },
            };
          return { text: "done: kept, and wrote to late" };
        },
        heir: (view) => {
          if (view.prompt.includes(INBOX_TURN)) return { text: "done: nothing more" };
          // Waits to look until lost has sent and been killed: the message outlives its sender.
          if (view.steps.length === 0) {
            heirPrompted.fire();
            return { hold: lostKilled.promise, then: { call: tool("inbox_wait"), input: { timeout_ms: 120_000 } } };
          }
          const got = receiving(view.steps);
          if ("move" in got) return got.move;
          return { text: "done: inherited" };
        },
        lost: (view) => {
          const ids = directory(view.steps, ["heir"]);
          if (!(ids instanceof Map)) return ids;
          if (!view.steps.some((s) => s.name === tool("peer_send")))
            return {
              hold: heirPrompted.promise,
              then: { call: tool("peer_send"), input: { to: [ids.get("heir")], body: LOST } },
            };
          // Admitted: the turn stays open until the test kills this Claude Code.
          lostSent.fire();
          return { hold: forever, then: { text: "never" } };
        },
        late: (view) => {
          // The first generation has no peer tools (no MCP over ACP, and no shim yet): it holds its turn.
          if (!view.tools.includes(tool("inbox_read", SHIM))) {
            lateGen1Prompted.fire();
            return { hold: forever, then: { text: "never" } };
          }
          if (view.prompt.includes(INBOX_TURN)) return { text: "done: nothing more" };
          if (view.steps.length === 0) lateGen2Prompted.fire();
          const first = receiving(view.steps, { server: SHIM });
          if ("move" in first) return first.move;
          lateShimAcked.fire();
          const second = receiving(view.steps.slice(first.after), { server: SHIM, beforeAck: revoked.promise });
          if ("move" in second) return second.move;
          return { text: "done: read through the shim" };
        },
        far: (view) => {
          if (view.prompt.includes(INBOX_TURN)) return { text: "done: nothing more" };
          const got = receiving(view.steps);
          if ("move" in got) {
            if ("call" in got.move && got.move.call === tool("inbox_wait")) farWaiting.fire();
            return got.move;
          }
          return { text: "done: heard across the bridge" };
        },
      };
      model = await modelStandIn(scripts);
      const claudeEnv = {
        ANTHROPIC_BASE_URL: model.url,
        ANTHROPIC_API_KEY: "sk-orrery-1856-test",
        CLAUDE_CONFIG_DIR: join(root, "claude-config"),
        CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC: "1",
        // Claude Code defers MCP tools behind its tool search by default; the script calls them by name.
        ENABLE_TOOL_SEARCH: "false",
      };
      const claude = (id: string, extra: Record<string, unknown> = {}, env: Record<string, string> = {}) => ({
        id,
        driver: "claude-agent-sdk",
        command: CLAUDE,
        env: { ...claudeEnv, ...env },
        permissions: { default: "allow" },
        ...extra,
      });
      const team = (can: string, extra = "") => `collaboration: { group: team, can: [${can}]${extra} }`;
      const all = "discover, send, receive";
      const agentNode = (node: string, agent: string, role: string, collaboration: string) => `
            ${node}:
              type: agent
              agent: { id: ${agent} }
              prompt: "ROLE:${role}. Work with your peers through the orrery peer tools."
              ${collaboration}`;
      const branch = (key: string, node: string, agent: string, role: string, collaboration: string) => `
      ${key}:
        graph:
          start: s
          nodes:
            s: { type: start }${agentNode(node, agent, role, collaboration)}
            e: { type: end }
          edges: [{ from: s, to: ${node} }, { from: ${node}, to: e }]`;
      // lost's step fails when its process is killed; the loop takes that as its one iteration's
      // outcome (breakOnFailure: false), so its branch, and the run, go on.
      const lostBranch = `
      lost:
        graph:
          start: s
          nodes:
            s: { type: start }
            once:
              type: loop
              mode: forEach
              items: "[1]"
              breakOnFailure: false
              body:
                graph:
                  start: s
                  nodes:
                    s: { type: start }${agentNode("lost", "claude-doomed", "lost", team(all)).replace(/\n {12}/g, "\n                    ")}
                    e: { type: end }
                  edges: [{ from: s, to: lost }, { from: lost, to: e }]
            e: { type: end }
          edges: [{ from: s, to: once }, { from: once, to: e }]`;
      await writeFile(
        join(root, "team.yaml"),
        `
id: team
name: peer collaboration, native
start: s
nodes:
  s: { type: start }
  team:
    type: parallel
    concurrency: 9
    branches:${branch("asker", "ask", "claude-ssh", "asker", team(all))}${branch("answerer", "answer", "claude", "answerer", team(all, ", steer: true"))}${branch("scribe", "scribe", "claude", "scribe", team(all, ", limits: { ttlMs: 2000 }"))}${branch("sender", "send", "claude", "sender", team(all, ", limits: { mailboxDepth: 2 }"))}${branch("sleeper", "sleep", "claude", "sleeper", team(all))}${branch("heir", "heir", "claude", "heir", team(all))}${lostBranch}${branch("late", "late", "acp-no-mcp", "late", team("receive"))}${branch("far", "far", "remote", "far", team(all))}
  done: { type: end }
edges:
  - { from: s, to: team }
  - { from: team, to: done }
`,
      );

      // The remote daemon: Claude Code, and the workflow the parent delegates `far` to.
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
    ${team(all)}
  done: { type: end }
edges: [{ from: s, to: far }, { from: far, to: done }]
`,
      );
      remote = await startTestDaemon({
        name: "peers-native-remote",
        env: FLAG,
        config: JSON.stringify({
          version: 1,
          workflows: [join(root, "remote-workflows", "*.yaml")],
          templates: [],
          experimental: { "claude-agent-sdk": true },
          // The parent's eight mirrored participants count here too, with far as the ninth.
          collaboration: { groups: { team: { maxParticipants: 12 } } },
          agents: [claude("claude")],
        }),
      });
      hostSshd = (await loopbackSshd({ commands: true }))!;
      tunnelSshd = (await loopbackSshd())!;
      link = await cuttableLink(tunnelSshd.port);

      daemon = await startTestDaemon({
        name: "peers-native",
        env: FLAG,
        config: JSON.stringify({
          version: 1,
          workflows: [join(root, "*.yaml")],
          templates: [],
          // No `peer-stdio-shim` yet: the owner opts in before the restart.
          experimental: { "claude-agent-sdk": true },
          // A claim left by a session that died lapses after 5 s rather than the default 2 min.
          collaboration: { groups: { team: { maxParticipants: 12 } }, limits: { claimTtlMs: 5_000 } },
          hosts: [
            { id: "local", type: "local" },
            {
              id: "loopback",
              type: "ssh",
              host: "127.0.0.1",
              user: hostSshd.user,
              sshArgs: hostSshd.sshArgs.slice(0, -1),
            },
          ],
          // The remote daemon, through the cuttable link to its sshd.
          remotes: [
            {
              id: "far-box",
              destination: `${userInfo().username}@127.0.0.1`,
              sshPort: link.port,
              identityFile: tunnelSshd.identity,
              remotePort: remote.port,
            },
          ],
          agents: [
            claude("claude"),
            claude("claude-ssh", { hostId: "loopback" }),
            claude("claude-doomed", {}, { ORRERY_1856_DOOMED: DOOMED_MARK }),
            {
              id: "acp-no-mcp",
              command: process.execPath,
              args: [ACP_AGENT],
              env: claudeEnv,
              permissions: { default: "allow" },
            },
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
      // The run's owner: not the daemon's local owner, so its peers.use can be revoked mid-run.
      const owner = await cli(daemon, ["auth", "issue", "lead-1856", "--preset", "client", "--peers", "--json"], FLAG);
      if (owner.status !== 0) throw new Error(`auth issue: ${owner.stderr}`);
      const token = (JSON.parse(owner.stdout) as { token: string }).token;
      lead = { token, credentialId: token.split(".")[1]! };
    }, 120_000);

    afterAll(async () => {
      for (const s of [
        goRead,
        senderDone,
        reportAdmitted,
        heirPrompted,
        lostKilled,
        tunnelDown,
        lateGen2Prompted,
        lateShimAcked,
        revoked,
      ])
        s.fire();
      link?.restore();
      await daemon?.close();
      await remote?.close();
      await link?.close();
      await hostSshd?.close();
      await tunnelSshd?.close();
      await model?.close();
      await rm(root, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 });
    });

    const call = async (method: string, params: unknown, on?: TestDaemon): Promise<Record<string, unknown>> => {
      const answer = await (on ?? daemon).call(method, params);
      if (!answer.ok) throw new Error(`${method}: ${answer.error.code}: ${answer.error.message}`);
      return answer.result as Record<string, unknown>;
    };
    async function until<T>(what: string, read: () => Promise<T | undefined>, ms = 120_000): Promise<T> {
      const end = Date.now() + ms;
      for (;;) {
        // A read the loaded daemon answers too slowly (the rpc gives up after 10 s) is asked again.
        const value = await read().catch((error: unknown) => {
          if ((error as Error).name === "AbortError" || (error as Error).name === "TimeoutError") return undefined;
          throw error;
        });
        if (value !== undefined) return value;
        if (Date.now() > end) throw new Error(`timed out waiting for ${what}`);
        await sleep(250);
      }
    }
    const participants = async (runId: string) =>
      (await call("peers.participants.list", { runId })).participants as ParticipantView[];
    const messages = async (runId: string, on?: TestDaemon) =>
      (await call("peers.messages.list", { runId }, on)).messages as MessageView[];
    const body = async (runId: string, messageId: string, on?: TestDaemon) =>
      ((await call("peers.messages.get", { runId, messageId }, on)).message as { body: string }).body;
    /** The first message in `runId`'s scope whose body is `text`. */
    const withBody = async (runId: string, text: string, on?: TestDaemon) => {
      for (const m of await messages(runId, on)) if ((await body(runId, m.messageId, on)) === text) return m;
      return undefined;
    };
    const runOf = async (runId: string) =>
      (await call("runs.get", { runId })).run as { status: string; error?: { code: string; message: string } };
    const eventsOf = async (runId: string) =>
      (await call("runs.events", { runId })).events as { type: string; payload: Record<string, unknown> }[];
    /** What the stand-in saw of `role`'s conversations, as one string. */
    const seenBy = (role: string) =>
      model.requests
        .filter((r) => r.role === role)
        .map((r) => r.view.raw + r.view.prompt)
        .join("\n");

    it("runs every required case through real agents, two daemons, an SSH host, the shim and a revocation", async () => {
      const invariants: FiveAgentInvariant[] = [];
      const check = (name: string, held: boolean, detail?: string) => {
        invariants.push({ name, held, ...(detail === undefined ? {} : { detail }) });
        expect(held, `${name}${detail ? `: ${detail}` : ""}`).toBe(true);
      };
      const cases = new Map<FiveAgentFault, FiveAgentFaultRecord>();
      const record = (fault: FiveAgentFault, result: "passed" | "skipped", outcome: string) =>
        cases.set(fault, { fault, required: true, result, applied: result === "passed", outcome });

      // Started by `lead-1856`, which owns the run and its peers.use.
      const admitted = await daemon.call(
        "runs.admit",
        { workflowId: "team", vars: {}, idempotencyKey: "peers-native-1856" },
        lead.token,
      );
      if (!admitted.ok) throw new Error(`runs.admit: ${admitted.error.code}: ${admitted.error.message}`);
      const runId = (admitted.result as { runId: string }).runId;
      const labels = ["ask", "answer", "scribe", "send", "sleep", "heir", "lost", "late", "far"];
      const byLabel = async () => new Map((await participants(runId)).map((p) => [p.label, p]));
      const team = await until("every participant to register", async () => {
        const all = await byLabel();
        if (labels.every((label) => all.has(label))) return all;
        if ((await runOf(runId)).status === "failed")
          throw new Error("the run failed before every participant registered");
        return undefined;
      }).catch(async (error: unknown) => {
        // Say who is missing and why, from the runs that ended.
        const failed = async (on: TestDaemon) => {
          const runs = (await call("runs.list", {}, on)).runs as { id: string; workflowId: string; status: string }[];
          return Promise.all(
            runs
              .filter((r) => r.status === "failed")
              .map(async (r) => {
                const events = (await call("runs.events", { runId: r.id }, on)).events as {
                  type: string;
                  payload: Record<string, unknown>;
                }[];
                return {
                  workflow: r.workflowId,
                  error: ((await call("runs.get", { runId: r.id }, on)).run as { error?: unknown }).error,
                  failures: events.filter((e) => /fail/.test(e.type)).map((e) => [e.type, e.payload]),
                };
              }),
          );
        };
        throw new Error(
          `${(error as Error).message}: registered ${JSON.stringify([...(await byLabel()).keys()])}; failed here ${JSON.stringify(await failed(daemon))}; failed on the remote ${JSON.stringify(await failed(remote))}`,
        );
      });
      const local = labels.filter((label) => label !== "far");
      check(
        "nine participants in one scope: eight steps of their own child runs, and the delegated agent's mirror",
        new Set(local.map((label) => team.get(label)!.runId)).size === local.length &&
          team.get("far")!.bridgedFrom !== undefined &&
          local.every((label) => team.get(label)!.bridgedFrom === undefined),
        JSON.stringify([...team.values()].map((p) => [p.label, p.deliveryMode, p.bridgedFrom ?? null])),
      );
      check(
        "every participant reads through its tools but late, whose agent has no MCP over ACP and no shim yet",
        [...team.values()].every((p) => p.deliveryMode === (p.label === "late" ? "checkpoint" : "tools")),
        JSON.stringify([...team.values()].map((p) => [p.label, p.deliveryMode])),
      );
      const id = (label: string) => team.get(label)!.participantId;
      const presence = async (label: string) => (await byLabel()).get(label)?.presence;

      // ---- presence (#2254), read from the daemon's own state. sleep's first turn holds until the
      // test lets it read, and late's checkpoint-only turn holds until the restart: each is a turn
      // its step sent and the daemon has not seen end, on the Claude Agent SDK and on ACP.
      await lateGen1Prompted.promise;
      check(
        "a step whose turn is running is busy: sleep's, and late's on the ACP agent",
        (await until("sleep and late to be busy", async () =>
          (await presence("sleep")) === "busy" && (await presence("late")) === "busy" ? true : undefined,
        )) === true,
      );
      // far's mirror is open on the parent, and the remote daemon drives it: unknown here, by design.
      const farNow = (await byLabel()).get("far");
      check(
        "the delegated agent's open mirror reads unknown: its remote daemon drives it, not this one",
        farNow?.state !== "closed" && farNow?.presence === "unknown",
        JSON.stringify(farNow && [farNow.state, farNow.presence]),
      );

      // ---- the SSH host: ask's Claude Code runs over the host's SSH connection, and its tools with it.
      const askOpened = (await eventsOf(team.get("ask")!.runId)).find((e) => e.type === "agent.session.opened");
      check(
        "ask's session opened on the SSH host",
        askOpened?.payload.hostId === "loopback" && askOpened.payload.agentId === "claude-ssh",
        JSON.stringify(askOpened?.payload),
      );

      // ---- a killed sender: lost's message is admitted, then its Claude Code is killed.
      await lostSent.promise;
      const lost = await until("lost's message", async () =>
        (await messages(runId)).find((m) => m.sender.participantId === id("lost")),
      );
      check("lost's message was admitted from its real tool call", (await body(runId, lost.messageId)) === LOST);
      // Found by this invocation's marker, and signalled only if it descends from this fixture's daemon.
      const marked = processesWith(DOOMED, daemon.pid);
      const doomed = marked.filter((p) => p.ours);
      check(
        "lost's Claude Code is running under this fixture's daemon, found by the marker only its agent's environment carries",
        doomed.some((p) => p.command.startsWith(CLAUDE!)) && marked.every((p) => p.ours),
        JSON.stringify(marked.map((p) => [p.pid, p.ours, p.command.slice(0, 80)])),
      );
      for (const { pid } of doomed) process.kill(pid, "SIGKILL");
      const lostClosed = await until("lost's participant to close", async () => {
        const p = (await byLabel()).get("lost");
        return p?.state === "closed" ? p : undefined;
      });
      const lostRun = await until("lost's run to end", async () => {
        const run = await runOf(team.get("lost")!.runId);
        return run.status === "failed" || run.status === "succeeded" || run.status === "cancelled" ? run : undefined;
      });
      check(
        "killing the agent process failed lost's step and closed its participant",
        lostClosed.closeReason === "step-failed" && lostRun.status === "failed",
        `${lostClosed.closeReason}; ${JSON.stringify(lostRun)}`,
      );
      const afterDeath = (await messages(runId)).filter((m) => m.sender.participantId === id("lost"));
      check(
        "a message admitted before its sender died still waits for its recipient, and nothing more came from it",
        afterDeath.length === 1 && afterDeath[0]!.deliveries[0]!.state === "pending",
        JSON.stringify(afterDeath.map((m) => m.deliveries)),
      );
      lostKilled.fire();
      const inherited = await until("heir to acknowledge lost's message", async () => {
        const m = (await messages(runId)).find((x) => x.messageId === lost.messageId);
        return m?.deliveries[0]?.state === "acknowledged" ? m : undefined;
      });
      check(
        "heir received the dead sender's message through its tools, and its model saw it",
        inherited.deliveries[0]!.receivedVia === "tools" && seenBy("heir").includes(LOST),
        JSON.stringify(inherited.deliveries),
      );
      record(
        "kill-sender-after-admission",
        "passed",
        `lost's Claude Code was killed (SIGKILL) after its peer_send was admitted; its step failed (${lostRun.error?.code ?? "?"}) and its participant closed as step-failed, the message stayed pending, nothing more was admitted from it, and heir then read and acknowledged it through its tools.`,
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
        runId: team.get("answer")!.runId,
        stepRunId: team.get("answer")!.stepRunId,
        text: STEER,
      });
      check(
        "peers.steer answers steered for a node that opted in on a route with native steer",
        steered.outcome === "steered",
        JSON.stringify(steered),
      );

      // ---- the dropped tunnel: far's Claude Code waits on the remote daemon; the link its SSH
      // connection runs over is cut, and send writes to it.
      await farWaiting.promise;
      link.cut();
      tunnelIsDown = true;
      tunnelDown.fire();
      const bridged = await until("send's message to far", async () => withBody(runId, BRIDGE));
      check(
        "the message to the delegated agent was admitted on the parent, addressed to its mirror",
        bridged.deliveries.length === 1 && bridged.deliveries[0]!.recipient === id("far"),
        JSON.stringify(bridged.deliveries),
      );
      const remoteRunId = await until("the delegated run on the remote", async () => {
        const runs = (await call("runs.list", {}, remote)).runs as { id: string; workflowId: string }[];
        return runs.find((r) => r.workflowId === "far-task")?.id;
      });
      // Several of the delegating session's polls (every 2 s at most) while the link is down.
      const whileDown: string[] = [];
      for (let i = 0; i < 8; i++) {
        const state = (await messages(runId)).find((m) => m.messageId === bridged.messageId)!.deliveries[0]!.state;
        const across = (await messages(remoteRunId, remote)).length;
        whileDown.push(`${state}/${across}`);
        await sleep(1_000);
      }
      check(
        "while the tunnel is down the delivery to the delegate stays pending, and nothing reaches the remote",
        whileDown.every((x) => x === "pending/0"),
        whileDown.join(" "),
      );
      const before = link.opened();
      link.restore();
      const crossed = await until(
        "the message to cross and far to acknowledge it",
        async () => {
          const there = await messages(remoteRunId, remote);
          return there.length > 0 && there.every((m) => m.deliveries[0]?.state === "acknowledged") ? there : undefined;
        },
        120_000,
      );
      const copies = crossed.length;
      // Each request carries the turn so far, so a read is counted once per turn: in its fullest request.
      const farReads = model.requests
        .filter((r) => r.role === "far")
        .map((r) =>
          r.view.steps
            .filter((s) => s.name === tool("inbox_read"))
            .flatMap((s) => json<Read>(s.result)?.messages ?? [])
            .filter((m) => m.body === BRIDGE),
        )
        .reduce((most, reads) => (reads.length > most.length ? reads : most), [] as Read["messages"]);
      const home = (await messages(runId)).find((m) => m.messageId === bridged.messageId)!.deliveries[0]!;
      check(
        "once the tunnel is back the message crosses exactly once, and the remote agent's model read it once",
        copies === 1 &&
          (await body(remoteRunId, crossed[0]!.messageId, remote)) === BRIDGE &&
          farReads.length === 1 &&
          farReads[0]!.redelivery !== true &&
          (home.state === "received" || home.state === "acknowledged") &&
          link.opened() > before,
        `${copies} copies, ${farReads.length} reads, home ${home.state}, ${link.opened() - before} new connections`,
      );
      record(
        "drop-tunnel",
        "passed",
        `far ran on a second orrery serve through a delegated step over SSH; with the link under that SSH connection cut, send's message to far's mirror stayed pending through ${whileDown.length} s of polls and nothing reached the remote; after the link came back the delegating session reconnected and the message crossed once (${copies} copy on the remote), where far's Claude Code read and acknowledged it.`,
      );

      // ---- the conversation ends: ask, answer, scribe, send, heir and the delegated step complete.
      await until(
        "ask, answer, scribe, send and heir to complete, and far's mirror and step to end",
        async () => {
          const all = await byLabel();
          return ["ask", "answer", "scribe", "send", "heir"].every(
            (label) => all.get(label)?.closeReason === "step-completed",
          ) &&
            all.get("far")?.state === "closed" &&
            // The mirror closes before the delegating step is recorded as completed. A daemon stopped
            // in between leaves that step for a person to review too.
            (await runOf(team.get("far")!.runId)).status === "succeeded"
            ? true
            : undefined;
        },
        180_000,
      );

      // ---- expiry: scribe's note to sleep (scribe's limits.ttlMs is 2 s) expires before sleep reads.
      const lateNote = await until("scribe's note to sleep to expire", async () =>
        (await messages(runId)).find(
          (m) => m.sender.participantId === id("scribe") && m.deliveries[0]?.state === "expired",
        ),
      );

      // ---- restart: `sleep` reads, holds the claim inside its turn, and the daemon stops under it;
      // `late` holds its checkpoint-only turn. The owner opts in to the stdio shim for the next start.
      await lateGen1Prompted.promise;
      goRead.fire();
      await until("sleep to hold its claim", async () => {
        const m = (await messages(runId)).find((x) => x.messageId === keep.messageId);
        return m?.deliveries[0]?.state === "claimed" ? true : undefined;
      });
      const beforeRestart = await messages(runId);
      const journal = join(daemon.dir, ".orrery");
      await daemon.stop();
      await daemon.start({ env: { ORRERY_EXPERIMENTAL: "peer-collaboration,peer-stdio-shim" } });
      const afterRestart = await messages(runId);
      // Nothing drives the interrupted steps' runs until they are resumed: no live process holds
      // their leases, so their participants read disconnected, not unknown.
      const openAfterRestart = [...(await byLabel()).values()].filter((p) => p.state !== "closed");
      check(
        "after the restart, the open participants are the two interrupted steps', sleep and late, and both are disconnected",
        openAfterRestart
          .map((p) => p.label)
          .sort()
          .join(",") === "late,sleep" && openAfterRestart.every((p) => p.presence === "disconnected"),
        JSON.stringify(openAfterRestart.map((p) => [p.label, p.presence])),
      );
      const states = (list: MessageView[]) =>
        JSON.stringify(list.map((m) => [m.messageId, m.deliveries.map((d) => [d.recipient, d.state, d.attempts])]));
      check(
        "the restarted daemon reads every message and delivery state back from the journal",
        states(afterRestart) === states(beforeRestart),
        `${states(beforeRestart)} vs ${states(afterRestart)} (${journal})`,
      );
      check(
        "the claim held by the session the restart killed is still recorded as claimed",
        afterRestart.find((m) => m.messageId === keep.messageId)?.deliveries[0]?.state === "claimed",
      );

      // ---- the operator reviews the two steps that never finished and resumes the run.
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
      check(
        "the interrupted agent steps are the ones recovery asks a person to review",
        uncertain
          .map((s) => s.nodeId)
          .sort()
          .join(",") === "late,sleep",
        JSON.stringify(runsAgain),
      );
      for (const step of uncertain)
        await call("runs.reviewEffect", {
          runId: step.runId,
          stepRunId: step.stepRunId,
          decision: "run-again",
          note: "native peer qualification: the step only waited and read its inbox",
        });
      const resuming = longCall(daemon, "runs.resume", { runId }, 300_000);
      resuming.catch(() => undefined);

      // ---- the shim: late's next generation opens on the ACP agent with the shim, and reads with tools.
      const shimmed = await until("late to acknowledge sleep's first message", async () => {
        const m = await withBody(runId, SHIMMED);
        return m?.deliveries[0]?.state === "acknowledged" ? m : undefined;
      });
      const lateNow = (await byLabel()).get("late")!;
      check(
        "late's checkpoint-only generation was replaced by one on the stdio shim, which read and acknowledged with tools",
        lateNow.generation >= 2 &&
          lateNow.deliveryMode === "tools" &&
          shimmed.deliveries[0]!.receivedVia === "tools" &&
          model.requests.some(
            (r) =>
              r.role === "late" &&
              r.view.steps.some((s) => s.name === tool("inbox_read", SHIM) && s.result.includes(SHIMMED)),
          ),
        `${JSON.stringify(lateNow)} ${JSON.stringify(shimmed.deliveries)}`,
      );
      record(
        "replace-session-with-shim",
        "passed",
        `late ran on an ACP agent without MCP over ACP (@agentclientprotocol/claude-agent-acp ${acpAgentVersion}); before the owner's peer-stdio-shim opt-in its first generation was checkpoint-only. After the restart with the opt-in, its generation ${lateNow.generation} opened with the orrery mcp --toolset peers shim, and Claude Code read and acknowledged a message through mcp__orrery-peers__inbox_read and inbox_ack.`,
      );

      // ---- revocation: late holds sleep's second message, claimed and not acknowledged, when the
      // run owner's credential is revoked.
      const held = await until("late to hold sleep's second message", async () => {
        const all = await byLabel();
        const m = await withBody(runId, REVOKED);
        return m?.deliveries[0]?.state === "claimed" && all.get("sleep")?.closeReason === "step-completed"
          ? m
          : undefined;
      });
      const revokedCli = await cli(daemon, ["auth", "revoke", lead.credentialId], FLAG);
      check("the run owner's credential was revoked", revokedCli.status === 0, revokedCli.stderr);
      revoked.fire();
      const gone = await until("late's delivery to end", async () => {
        const m = (await messages(runId)).find((x) => x.messageId === held.messageId);
        return m?.deliveries[0]?.state === "undeliverable" ? m : undefined;
      });
      const lateAfter = (await byLabel()).get("late")!;
      check(
        "revoking peers.use mid-delivery made it undeliverable, by revocation, and closed the participant as revoked",
        gone.deliveries[0]!.undeliverableReason === "revoked" &&
          lateAfter.state === "closed" &&
          lateAfter.closeReason === "revoked",
        `${JSON.stringify(gone.deliveries)} ${lateAfter.closeReason}`,
      );
      // The daemon records the refusal before the shim's answer gets back to Claude Code and on to the
      // model's next request: wait for that request on its own.
      const ackRefused = await until("late's model to see its acknowledgment refused", async () =>
        model.requests
          .filter((r) => r.role === "late")
          .flatMap((r) => r.view.steps)
          .find(
            (s) => s.name === tool("inbox_ack", SHIM) && JSON.stringify(s.input).includes(held.messageId) && s.isError,
          ),
      );
      // Its step goes on without peer messages and completes: the step's own completion, not the participant's.
      const lateRun = team.get("late")!.runId;
      const lateCompleted = await until(
        "late's step to complete",
        async () => {
          const events = await eventsOf(lateRun);
          const failed = events.find((e) => e.type === "step.failed" && e.payload.stepRunId === lateAfter.stepRunId);
          if (failed) throw new Error(`late's step failed after the revocation: ${JSON.stringify(failed.payload)}`);
          return events.find((e) => e.type === "step.completed" && e.payload.stepRunId === lateAfter.stepRunId);
        },
        180_000,
      );
      check(
        "late's model saw its acknowledgment refused, and its step still completed",
        ackRefused.isError === true && lateCompleted.payload.stepRunId === lateAfter.stepRunId,
        `${ackRefused.result} ${JSON.stringify(lateCompleted.payload)}`,
      );
      record(
        "revoke-mid-delivery",
        "passed",
        `the run was started by a second principal holding peers.use; while late held a message it had read and not acknowledged, that principal's credential was revoked (orrery auth revoke). late's acknowledgment through the shim was refused ("${(ackRefused?.result ?? "").slice(0, 80)}"), late closed as revoked, the delivery became undeliverable (revoked), and late's step still completed.`,
      );

      const resumed = (await resuming).run as { status: string };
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
        "Claude Code (on the SSH host) sent the same peer_send twice under one idempotency key; the second answered replayed and the scope holds one message.",
      );
      check(
        "answer received the question through its tools and acknowledged it",
        question[0]!.deliveries[0]!.state === "acknowledged" && question[0]!.deliveries[0]!.receivedVia === "tools",
        JSON.stringify(question[0]!.deliveries),
      );
      check(
        "ask, on the SSH host, received the reply through inbox_wait and inbox_read, and acknowledged it",
        of(answer.messageId).deliveries[0]!.state === "acknowledged" &&
          of(answer.messageId).deliveries[0]!.receivedVia === "tools" &&
          of(answer.messageId).inReplyTo === question[0]!.messageId,
        JSON.stringify(of(answer.messageId).deliveries),
      );
      check("the reply's body reached the asking agent's model", seenBy("asker").includes(ANSWER));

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
        of(drop.messageId).deliveries[0]!.state === "cancelled" && !seenBy("sleeper").includes(DROP),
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
        "orrery serve was stopped and started over the same store; every message and delivery state read back unchanged, and after effect reviews the run resumed and finished.",
      );

      check(
        "the expired note stayed expired and never reached sleep's model",
        of(lateNote.messageId).deliveries[0]!.state === "expired" && !seenBy("sleeper").includes(LATE),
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
      const reasons = Object.fromEntries([...finalParticipants.values()].map((p) => [p.label, p.closeReason]));
      check(
        "every participant closed: lost as its step failed, late as revoked, far's mirror with its run, the rest with their steps",
        [...finalParticipants.values()].every((p) => p.state === "closed") &&
          reasons.lost === "step-failed" &&
          reasons.late === "revoked" &&
          ["ask", "answer", "scribe", "send", "sleep", "heir"].every((label) => reasons[label] === "step-completed"),
        JSON.stringify(reasons),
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
          bridged: p.bridgedFrom !== undefined,
        })),
        faults,
        states: stateCounts,
        invariants,
        status: broken ? "failed" : missing.length ? "incomplete" : "passed",
        missing,
        route: {
          driver: "claude-agent-sdk, and acp for one participant",
          agent:
            `Claude Code ${claudeVersion.replace(/\s*\(Claude Code\)$/, "")} for eight participants (six local, one on a loopback SSH host, ` +
            `one on a second orrery serve), and Claude Code through @agentclientprotocol/claude-agent-acp ${acpAgentVersion}, ` +
            "an ACP agent without MCP over ACP, for one",
          model: "a scripted stand-in for the Messages API (peers-native-stand-in.ts), not a model",
        },
      };
      if (EVIDENCE) await writeFiveAgentEvidence(EVIDENCE, [evidence]);
      expect(evidence.status).toBe("passed");
    }, 900_000);
  },
);
