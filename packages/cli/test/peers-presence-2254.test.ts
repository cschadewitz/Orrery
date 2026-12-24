/**
 * Live presence through a real `orrery serve` (#2254): the compiled CLI is the daemon, and two
 * scripted ACP agents with MCP over ACP make their own peer tool calls. While `listener`'s turn
 * sits in a blocking `inbox_wait`, `peers.participants.list` says `listening`; while `worker`'s
 * turn runs, `busy`. Once the daemon is stopped under them and started again, nothing holds the
 * run's lease and both are `disconnected`. Before this, a live daemon answered `unknown` for
 * every open participant. A subscribed client hears those changes with no message written: a
 * `peers.changed` frame with `reason: "presence"` (2.166, Cal on PR 2359).
 *
 * What this does not show: `idle` (a step holding its session between turns) and `unknown` (a run
 * another process drives), both covered in packages/engine/test/peers-presence-2254.test.ts, and
 * real agents (packages/cli/test/peers-native-1856.test.ts).
 *
 * Needs `pnpm run build` first, as every `startTestDaemon` suite does. Synthetic values only.
 */
import { mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { socketUrlFor } from "@orrery/protocol";
import { startTestDaemon, type TestDaemon } from "@orrery/testing/two-daemons";
import { repoRoot } from "@orrery/testing/child-bundle";

const SCRIPTED = join(repoRoot, "packages", "testing", "dist", "scripted-agent", "main.js");
/** Longer than the test needs to look: the daemon is stopped under both turns. */
const HOLD_MS = 120_000;

const branch = (key: string, node: string, can: string) => `
      ${key}:
        graph:
          start: start
          nodes:
            start: { type: start }
            ${node}:
              type: agent
              name: ${node}
              agent: { id: ${node} }
              prompt: "Work with your peer."
              produces:
                - { kind: note, name: note, path: "out/${node}.md" }
              collaboration: { group: build-team, can: [${can}], inboxTurns: 0 }
            done: { type: end }
          edges:
            - { from: start, to: ${node} }
            - { from: ${node}, to: done }`;

const WORKFLOW = `
id: presence
name: presence
version: "1"
start: s
nodes:
  s: { type: start }
  fan:
    type: parallel
    branches:${branch("l", "listener", "receive")}${branch("w", "worker", "discover, send, receive")}
  done: { type: end }
edges:
  - { from: s, to: fan }
  - { from: fan, to: done }
`;

let work: string;

function agent(id: string, playbook: unknown) {
  return {
    id,
    command: process.execPath,
    args: [SCRIPTED, "--log", join(work, `${id}.prompts.jsonl`)],
    env: { ORRERY_PLAYBOOK_JSON: JSON.stringify(playbook) },
    permissions: { default: "allow" },
  };
}

interface ParticipantView {
  label: string;
  presence: string;
  state: string;
}

beforeAll(async () => {
  work = await mkdtemp(join(tmpdir(), "orrery-peer-presence-"));
});
afterAll(async () => {
  await rm(work, { recursive: true, force: true });
});

describe("live presence through orrery serve (#2254)", () => {
  let daemon: TestDaemon | undefined;
  afterAll(async () => daemon?.close());

  it("says listening inside inbox_wait and busy during a turn, then disconnected without a live lease", async () => {
    const workflow = join(work, "presence.yaml");
    await writeFile(workflow, WORKFLOW);
    daemon = await startTestDaemon({
      name: "peer-presence",
      env: { ORRERY_EXPERIMENTAL: "peer-collaboration" },
      config: JSON.stringify({
        version: 1,
        workflows: [workflow],
        templates: [],
        collaboration: { groups: { "build-team": { maxParticipants: 4 } } },
        agents: [
          // Waits for a message nobody sends, inside its first turn.
          agent("listener", {
            mcpOverAcp: true,
            turnCalls: [[{ tool: "inbox_wait", arguments: { timeout_ms: HOLD_MS } }]],
            kinds: { note: [{ body: "waited" }] },
          }),
          // Works (a long turn) without calling a tool.
          agent("worker", { mcpOverAcp: true, kinds: { note: [{ delayMs: HOLD_MS, body: "worked" }] } }),
        ],
      }),
    });
    const call = async (method: string, params: unknown) => {
      const answer = await daemon!.call(method, params);
      if (!answer.ok) throw new Error(`${method}: ${answer.error.code}: ${answer.error.message}`);
      return answer.result as Record<string, unknown>;
    };
    const presences = async (runId: string) =>
      new Map(
        ((await call("peers.participants.list", { runId })).participants as ParticipantView[]).map((p) => [
          p.label,
          p.presence,
        ]),
      );
    const until = async (what: string, check: (now: Map<string, string>) => boolean, runId: string) => {
      let last = new Map<string, string>();
      for (let i = 0; i < 600; i++) {
        last = await presences(runId);
        if (check(last)) return last;
        await new Promise((resolve) => setTimeout(resolve, 100));
      }
      throw new Error(`timed out waiting for ${what}: ${JSON.stringify([...last])}`);
    };

    // A client subscribed before the run starts: every peers.changed it hears.
    const socket = new WebSocket(socketUrlFor(daemon.url), ["orrery.v1", `orrery.bearer.${daemon.token}`]);
    const frames: { reason?: string; runId: string }[] = [];
    await new Promise<void>((resolve, reject) => {
      socket.addEventListener("error", () => reject(new Error("socket error")), { once: true });
      socket.addEventListener("message", (event: MessageEvent) => {
        const frame = JSON.parse(String(event.data)) as { kind: string; id?: number; method?: string; params?: never };
        if (frame.kind === "response" && frame.id === 1) resolve();
        if (frame.method === "peers.changed") frames.push(frame.params!);
      });
      socket.addEventListener(
        "open",
        () => socket.send(JSON.stringify({ kind: "request", id: 1, method: "subscribe", params: {} })),
        { once: true },
      );
    });

    const runId = (await call("runs.admit", { workflowId: "presence", vars: {}, idempotencyKey: "presence-2254" }))
      .runId as string;
    const live = await until(
      "listener listening and worker busy",
      (now) => now.get("listener") === "listening" && now.get("worker") === "busy",
      runId,
    );
    expect(Object.fromEntries(live)).toEqual({ listener: "listening", worker: "busy" });
    // The turns and the wait wrote nothing to the mailbox; the client still heard them.
    for (let i = 0; i < 100 && !frames.some((f) => f.reason === "presence"); i++)
      await new Promise((resolve) => setTimeout(resolve, 50));
    expect(frames.filter((f) => f.reason === "presence").map((f) => f.runId)).toContain(runId);
    socket.close();

    // The daemon stops under both turns and comes back: no live process holds the run's lease.
    await daemon.stop();
    await daemon.start();
    expect(Object.fromEntries(await presences(runId))).toEqual({ listener: "disconnected", worker: "disconnected" });
  }, 120_000);
});
