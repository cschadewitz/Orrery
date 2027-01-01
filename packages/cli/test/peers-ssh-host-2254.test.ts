/**
 * Agents on an SSH host get the peer tools through the tunnel (#2254, from #376; experimental flag
 * `peer-collaboration`). A real `orrery serve` runs a workflow with two collaborating steps: `writer`
 * on Orrery's own machine and `reader` on an SSH host (`hosts:`, a throwaway loopback sshd that lets
 * the fixture key run commands). Both agents are the scripted ACP agent offering MCP over ACP, so
 * Orrery serves them its `orrery-peers` server over the ACP connection: for `reader`, that is the
 * stdio of the `ssh` session the step runs over, and nothing is opened on the host for it.
 *
 * Checked: `reader`'s session opened on the SSH host; it listed its peers, waited for, read and
 * acknowledged the writer's message, and replied, all through its tools; the writer read the reply;
 * and the daemon's audit log, which recorded both admissions, records no session token: this relay
 * path issued none. The daemon runs without the owner's `peer-stdio-shim` opt-in, so this is not a
 * test that the shim, when enabled, is withheld from an SSH host.
 *
 * The native proof (`peers-native-1856.test.ts`) does the same with Claude Code on the Claude Agent
 * SDK route. Skipped without `/usr/sbin/sshd`, unless ORRERY_REQUIRE_SSHD=1 (the Two daemons
 * workflow sets it). Needs `pnpm run build`. Synthetic values only.
 */
import { existsSync, readFileSync } from "node:fs";
import { mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { loopbackSshd, startTestDaemon, type LoopbackSshd, type TestDaemon } from "@orrery/testing/two-daemons";
import { repoRoot } from "@orrery/testing/child-bundle";

const SCRIPTED = join(repoRoot, "packages", "testing", "dist", "scripted-agent", "main.js");
const QUESTION = "Synthetic question from the writer: which schema version?";
const REPLY = "Synthetic reply from the SSH host: v2.";

const branch = (key: string, node: string) => `
      ${key}:
        graph:
          start: s
          nodes:
            s: { type: start }
            ${node}:
              type: agent
              agent: { id: ${node} }
              prompt: "Work with your peer."
              produces:
                - { kind: note, name: note, path: "out/${node}.md" }
              collaboration: { group: team, can: [discover, send, receive], inboxTurns: 0 }
            e: { type: end }
          edges: [{ from: s, to: ${node} }, { from: ${node}, to: e }]`;

const WORKFLOW = `
id: ssh-peers
name: ssh peers
start: s
nodes:
  s: { type: start }
  fan:
    type: parallel
    branches:${branch("w", "writer")}${branch("r", "reader")}
  done: { type: end }
edges:
  - { from: s, to: fan }
  - { from: fan, to: done }
`;

interface Logged {
  mcpCall?: { tool: string; isError?: boolean; json?: Record<string, unknown> };
}

let work: string;
let sshd: LoopbackSshd | undefined;
let daemon: TestDaemon;

const log = (id: string) => join(work, `${id}.prompts.jsonl`);
const calls = (id: string) =>
  existsSync(log(id))
    ? readFileSync(log(id), "utf8")
        .split("\n")
        .filter(Boolean)
        .map((line) => JSON.parse(line) as Logged)
        .flatMap((entry) => (entry.mcpCall ? [entry.mcpCall] : []))
    : [];

function agent(id: string, playbook: Record<string, unknown>, hostId?: string) {
  return {
    id,
    command: process.execPath,
    args: [SCRIPTED, "--log", log(id)],
    env: {
      ORRERY_PLAYBOOK_JSON: JSON.stringify({
        mcpOverAcp: true,
        mcpTrace: "full",
        kinds: { note: [{ body: `${id} done` }] },
        ...playbook,
      }),
    },
    permissions: { default: "allow" },
    ...(hostId ? { hostId } : {}),
  };
}

beforeAll(async () => {
  sshd = await loopbackSshd({ commands: true });
  if (!sshd) return;
  work = await mkdtemp(join(tmpdir(), "orrery-2254-"));
  await writeFile(join(work, "ssh-peers.yaml"), WORKFLOW);
  const wait = { tool: "inbox_wait", arguments: { timeout_ms: 60_000 }, stopOnError: true };
  const read = { tool: "inbox_read", stopOnError: true };
  const ack = { tool: "inbox_ack", arguments: { message_ids: "{received}", receipt: "{receipt}" }, stopOnError: true };
  daemon = await startTestDaemon({
    name: "ssh-peers-2254",
    env: { ORRERY_EXPERIMENTAL: "peer-collaboration" },
    config: JSON.stringify({
      version: 1,
      workflows: [join(work, "*.yaml")],
      templates: [],
      hosts: [
        { id: "local", type: "local" },
        { id: "loopback", type: "ssh", host: "127.0.0.1", user: sshd.user, sshArgs: sshd.sshArgs.slice(0, -1) },
      ],
      collaboration: { groups: { team: {} } },
      agents: [
        agent("writer", {
          turnCalls: [
            [
              // Sent before the reader's turn began, the question would go with its prompt instead.
              { tool: "peers_list", untilPeer: "reader", untilPresence: "listening", stopOnError: true },
              { tool: "peer_send", arguments: { to: ["{peer:reader}"], body: QUESTION }, stopOnError: true },
              wait,
              read,
              ack,
            ],
          ],
        }),
        agent(
          "reader",
          {
            turnCalls: [
              [
                wait,
                read,
                ack,
                { tool: "peers_list", untilPeer: "writer", stopOnError: true },
                { tool: "peer_send", arguments: { to: ["{peer:writer}"], body: REPLY }, stopOnError: true },
              ],
            ],
          },
          "loopback",
        ),
      ],
    }),
  });
}, 60_000);

afterAll(async () => {
  await daemon?.close();
  await sshd?.close();
  if (work) await rm(work, { recursive: true, force: true });
});

async function rpc(method: string, params: unknown): Promise<Record<string, unknown>> {
  const answer = await daemon.call(method, params);
  if (!answer.ok) throw new Error(`${method}: ${answer.error.code}: ${answer.error.message}`);
  return answer.result as Record<string, unknown>;
}

describe("peer tools for an agent on an SSH host (#2254)", () => {
  it("serves the agent its peer tools over the SSH session its step runs on", async (ctx) => {
    if (!sshd) return ctx.skip();
    const response = await fetch(`${daemon.url}/rpc`, {
      method: "POST",
      headers: { "content-type": "application/json", authorization: `Bearer ${daemon.token}` },
      body: JSON.stringify({ kind: "request", id: 1, method: "runs.start", params: { workflowId: "ssh-peers" } }),
      signal: AbortSignal.timeout(120_000),
    });
    const started = (await response.json()) as { ok: boolean; result?: { run: { id: string; status: string } } };
    expect(started.ok, JSON.stringify(started)).toBe(true);
    const runId = started.result!.run.id;
    expect(started.result!.run.status).toBe("succeeded");

    const participants = (await rpc("peers.participants.list", { runId })).participants as {
      label: string;
      runId: string;
      deliveryMode: string;
      closeReason?: string;
    }[];
    const reader = participants.find((p) => p.label === "reader")!;
    expect(participants.map((p) => [p.label, p.deliveryMode, p.closeReason]).sort()).toEqual([
      ["reader", "tools", "step-completed"],
      ["writer", "tools", "step-completed"],
    ]);
    // The reader's session ran on the SSH host.
    const events = (await rpc("runs.events", { runId: reader.runId })).events as {
      type: string;
      payload: Record<string, unknown>;
    }[];
    const opened = events.find((e) => e.type === "agent.session.opened");
    expect(opened?.payload).toMatchObject({ agentId: "reader", hostId: "loopback" });

    // Both messages went through the tools and were acknowledged.
    const messages = (await rpc("peers.messages.list", { runId })).messages as {
      messageId: string;
      deliveries: { state: string; receivedVia?: string }[];
    }[];
    expect(messages).toHaveLength(2);
    for (const m of messages)
      expect(m.deliveries).toEqual([expect.objectContaining({ state: "acknowledged", receivedVia: "tools" })]);

    // What the agent on the SSH host called, and what it was answered.
    const readerCalls = calls("reader");
    expect(readerCalls.map((c) => c.tool)).toEqual([
      "inbox_wait",
      "inbox_read",
      "inbox_ack",
      "peers_list",
      "peer_send",
    ]);
    expect(readerCalls.every((c) => c.isError !== true)).toBe(true);
    const got = readerCalls.find((c) => c.tool === "inbox_read")!.json as { messages: { body: string }[] };
    expect(got.messages.map((m) => m.body)).toEqual([QUESTION]);
    const answered = calls("writer").find((c) => c.tool === "inbox_read")!.json as { messages: { body: string }[] };
    expect(answered.messages.map((m) => m.body)).toEqual([REPLY]);

    // This relay path issued no session token. The shim is not enabled here (no `peer-stdio-shim`
    // opt-in), so this says nothing about it being withheld from an SSH host when it is. The audit
    // log must be there and hold this run's two admissions before its silence on tokens counts.
    const auditFile = join(daemon.dir, "auth", "audit.jsonl");
    const admittedIds = messages.map((m) => m.messageId).sort();
    let audit: { event: string; operation?: string; target?: Record<string, string> }[] = [];
    for (const end = Date.now() + 10_000; ;) {
      audit = existsSync(auditFile)
        ? readFileSync(auditFile, "utf8")
            .split("\n")
            .filter(Boolean)
            .map((line) => JSON.parse(line) as (typeof audit)[number])
        : [];
      const admitted = audit
        .filter((r) => r.event === "peer.mailbox" && r.operation === "peers.admitted")
        .map((r) => r.target?.messageId);
      if (admittedIds.every((id) => admitted.includes(id)) || Date.now() > end) break;
      await new Promise((resolve) => setTimeout(resolve, 200));
    }
    expect(existsSync(auditFile), `${auditFile} is missing`).toBe(true);
    expect(
      audit
        .filter((r) => r.event === "peer.mailbox" && r.operation === "peers.admitted")
        .map((r) => r.target?.messageId)
        .sort(),
    ).toEqual(admittedIds);
    expect(audit.filter((r) => r.event === "session.token")).toEqual([]);
  }, 180_000);
});
