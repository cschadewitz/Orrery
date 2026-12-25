/**
 * The coordinator's tailnet row (#1902, C4.6; incubating flag `coordinator-remote`): a daemon whose
 * coordinator dials a linked daemon over a real tailnet, the official Tailscale client on both
 * machines and a Headscale control plane (packages/testing/src/tailnet-machines.ts). `hub` hosts the
 * coordinator; `box` runs Tailscale SSH and no sshd, and holds a run waiting at a gate.
 *
 * It is `tools/coordinator-topology/tailnet-manual.sh` without the person: the same steps, and the
 * same reviewed read-only inventory (`daemon-row.mjs`). The coordinator's agent is the Claude Agent
 * SDK stand-in, copied to the hub: no account, no model, one scripted tool call per turn.
 *
 * What it does not cover: Tailscale's own coordination server, and a real model.
 *
 * Runs only where `ORRERY_TAILNET_MACHINES=1` (the Tailnet workflow). Needs `pnpm run build`. The
 * cases share the machines and run in order.
 */
import { randomUUID } from "node:crypto";
import { readFile } from "node:fs/promises";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { startTailnet, type Tailnet } from "@orrery/testing/tailnet-machines";
import {
  CLAUDE_SDK_STAND_IN,
  openCoordinatorThread,
  standInClaude,
  standInTurn,
  type CoordinatorThread,
  type StandInCoordinator,
} from "@orrery/testing/two-daemons";
import { MACHINE_NODE, MACHINE_WORKSPACE, type Machine } from "@orrery/testing/two-machines";
import { assessTools } from "../../../tools/coordinator-topology/daemon-row.mjs";

const FLAG = "coordinator-remote";
const STAND_IN = "/home/orrery/stand-in";
/** `orrery` as a login over ssh finds it: such a login has none of the service's environment. */
const REMOTE_CLI = "/home/orrery/orrery-coordinator";
const GATE = `
id: hold
name: hold
start: s
nodes:
  s: { type: start }
  ask: { type: gate, question: "Ship it?", options: [ship, hold] }
  done: { type: end }
edges:
  - { from: s, to: ask }
  - { from: ask, to: done }
`;

type Target = { workspaceId: string; instanceId: string };
type Row = {
  id: string;
  link: string;
  reachable: boolean;
  lastHeardAt?: string;
  checkedAt?: string;
  tools?: unknown;
};
type Routed = { daemon: string; result: { target: Target; items: { runId?: string }[] } };

async function call(machine: Machine, method: string, params: unknown = {}): Promise<Record<string, unknown>> {
  const answer = await machine.call(method, params);
  if (!answer.ok) throw new Error(`${machine.name}: ${method}: ${answer.error.code}: ${answer.error.message}`);
  return answer.result as Record<string, unknown>;
}

async function until<T>(what: string, read: () => Promise<T | undefined>, ms = 60_000): Promise<T> {
  const end = Date.now() + ms;
  for (;;) {
    const value = await read();
    if (value !== undefined) return value;
    if (Date.now() > end) throw new Error(`timed out waiting for ${what}`);
    await new Promise((r) => setTimeout(r, 1_000));
  }
}

describe("the coordinator over a real tailnet (#1902)", () => {
  let tailnet: Tailnet | undefined;
  let hub: Machine;
  let box: Machine;
  let runId: string;
  let thread: CoordinatorThread;

  /** The linked daemon's row, as the CLI on the hub prints it. */
  const row = async (): Promise<Row> => {
    const out = await hub.exec(["sh", "-c", `cd ${MACHINE_WORKSPACE} && orrery coordinator daemons --json`]);
    expect(out.status, out.stderr).toBe(0);
    const found = (JSON.parse(out.stdout) as { daemons: Row[] }).daemons.find((d) => d.id === "box");
    if (!found) throw new Error(`box is not listed: ${out.stdout}`);
    return found;
  };
  const rowWhere = (what: string, reachable: boolean) =>
    until(what, async () => {
      const now = await row();
      return now.reachable === reachable ? now : undefined;
    });

  beforeAll(async () => {
    tailnet = await startTailnet(["hub", "box"], { ssh: ["box"], env: { ORRERY_INCUBATING: FLAG } });
    if (!tailnet) return;
    hub = tailnet.machines.hub!;
    box = tailnet.machines.box!;
    await box.writeFile(REMOTE_CLI, `#!/bin/sh\nORRERY_INCUBATING=${FLAG} exec orrery "$@"\n`, 0o755);
    await hub.writeFile(`${STAND_IN}/agent.mjs`, await readFile(CLAUDE_SDK_STAND_IN));
    await hub.writeFile(`${STAND_IN}/script`, "hello");
    await hub.writeFile(
      `${STAND_IN}/claude`,
      standInClaude({ node: MACHINE_NODE, standIn: `${STAND_IN}/agent.mjs`, script: `${STAND_IN}/script` }),
      0o755,
    );
    const agent: StandInCoordinator = {
      agent: { id: "coordinator", driver: "claude-agent-sdk", command: `${STAND_IN}/claude` },
      env: {},
      next: (tool, args = {}) => hub.writeFile(`${STAND_IN}/script`, standInTurn(tool, args)),
      close: async () => undefined,
    };
    const base = { version: 1, workflows: [`${MACHINE_WORKSPACE}/workflows/*.yaml`], templates: [] };
    const files = { "workflows/hold.yaml": GATE };
    await box.serve(JSON.stringify({ ...base, experimental: { coordinator: true } }), files);
    await hub.serve(
      JSON.stringify({
        ...base,
        experimental: { "tailnet-hosts": true, coordinator: true, "claude-agent-sdk": true },
        agents: [agent.agent],
        remotes: [
          {
            id: "box",
            name: "Build box",
            destination: "orrery@box",
            tailnet: { node: await tailnet.nodeId(hub, "box") },
            serverConfig: `${MACHINE_WORKSPACE}/orrery.config.yaml`,
            serverCommand: REMOTE_CLI,
          },
        ],
        coordinator: { agent: agent.agent.id, linkedDaemons: ["box"] },
      }),
      files,
    );
    runId = (await call(box, "runs.admit", { workflowId: "hold", vars: {}, idempotencyKey: randomUUID() }))
      .runId as string;
    thread = await openCoordinatorThread((method, params) => hub.call(method, params), agent);
  }, 900_000);

  afterAll(async () => {
    await tailnet?.close();
  }, 60_000);

  it("enrolls the linked daemon with the host keys the tailnet advertises, and offers only reads there", async (ctx) => {
    if (!tailnet) return ctx.skip();
    const out = await hub.exec(
      ["sh", "-c", `cd ${MACHINE_WORKSPACE} && orrery remote enroll box --coordinator --tailnet`],
      { timeoutMs: 60_000 },
    );
    expect(out, out.stderr).toMatchObject({ status: 0 });
    expect(out.stdout + out.stderr).toContain(box.hostKeyFingerprint);
    // The login can only have been Tailscale's.
    expect((await box.exec(["pgrep", "-x", "sshd"])).status).not.toBe(0);
    const listed = await rowWhere("box to be reachable", true);
    expect(listed).toMatchObject({ link: "dial" });
    expect(assessTools(listed.tools)).toEqual({ readOnly: true, problem: "none" });
  }, 120_000);

  it("reads the linked daemon's runs once the person approves its first use", async (ctx) => {
    if (!tailnet) return ctx.skip();
    expect(await thread.use("list_runs", { daemon: "box" })).toMatchObject({ waiting: true });
    const [card] = await thread.actions();
    expect(card).toMatchObject({ tool: "list_runs", daemon: "box", status: "proposed" });
    const decided = await thread.approve(card!);
    expect(decided.ok, JSON.stringify(decided)).toBe(true);
    const read = (await thread.use("list_runs", { daemon: "box" })) as unknown as Routed;
    expect(read.daemon, JSON.stringify(read)).toBe("box");
    expect(read.result.items.map((i) => i.runId)).toContain(runId);
    // A change there is refused, and proposed to nobody.
    const cancel = await thread.use("cancel_run", { daemon: "box", runId, reason: "matrix" });
    expect(cancel).toMatchObject({ error: { code: "AUTH_FORBIDDEN" } });
    expect(await thread.actions()).toHaveLength(1);
  }, 120_000);

  it("off the tailnet, says it is unreachable and when it was last heard; back, reads it with no new approval", async (ctx) => {
    if (!tailnet) return ctx.skip();
    const heard = (await row()).lastHeardAt!;
    await tailnet.down(box);
    const away = await rowWhere("box to be unreachable", false);
    expect(Date.parse(away.lastHeardAt!)).toBeGreaterThanOrEqual(Date.parse(heard));
    expect(await thread.use("list_runs", { daemon: "box" })).toMatchObject({
      error: { code: "LINKED_DAEMON_UNREACHABLE" },
    });
    await tailnet.up(box);
    const back = await rowWhere("box to be reachable again", true);
    expect(assessTools(back.tools)).toEqual({ readOnly: true, problem: "none" });
    const read = (await thread.use("list_runs", { daemon: "box" })) as unknown as Routed;
    expect(
      read.result?.items.map((i) => i.runId),
      JSON.stringify(read),
    ).toContain(runId);
    expect(await thread.actions()).toHaveLength(1);
  }, 180_000);
});
