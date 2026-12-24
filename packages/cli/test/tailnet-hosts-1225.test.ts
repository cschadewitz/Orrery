/**
 * Delegating to daemon hosts over a real tailnet, end to end (#1225): the official Tailscale
 * client on every machine, a Headscale control plane, and this checkout's server bundle
 * (packages/testing/src/tailnet-machines.ts). `build-1` and `build-2` run Tailscale SSH and no
 * sshd; `plain` joined without it; `parent` delegates to a pool of the first two, each bound to
 * its node.
 *
 * Runs only where `ORRERY_TAILNET_MACHINES=1` (the Tailnet workflow). Needs `pnpm run build`.
 * The cases share the machines and run in order; each leaves both workers able to take a step.
 */
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { startTailnet, type Tailnet } from "@orrery/testing/tailnet-machines";
import { MACHINE_NODE, MACHINE_SCRIPTED_AGENT, MACHINE_WORKSPACE, type Machine } from "@orrery/testing/two-machines";

const WORKFLOWS = `${MACHINE_WORKSPACE}/workflows`;

const workflow = (id: string, agent: string) => `
id: ${id}
name: ${id}
start: s
nodes:
  s: { type: start }
  work:
    type: agent
    agent: { id: ${agent} }
    prompt: "Write the report"
    produces:
      - { kind: report, name: report, path: "out/report.md" }
  done: { type: end }
edges:
  - { from: s, to: work }
  - { from: work, to: done }
`;

const workerConfig = JSON.stringify({
  version: 1,
  workflows: [`${WORKFLOWS}/*.yaml`],
  templates: [],
  limits: { maxAgentSessions: 2 },
  agents: [
    {
      id: "writer",
      command: MACHINE_NODE,
      args: [MACHINE_SCRIPTED_AGENT],
      env: {
        ORRERY_PLAYBOOK_JSON: JSON.stringify({
          kinds: { report: [{ data: { status: "done" }, body: "Remote report", delayMs: 5_000 }] },
        }),
      },
      permissions: { default: "allow" },
    },
  ],
});

const parentConfig = (nodes: Record<string, string>) =>
  JSON.stringify({
    version: 1,
    experimental: { "tailnet-hosts": true },
    workflows: [`${WORKFLOWS}/*.yaml`],
    templates: [],
    remotes: [
      ...Object.entries(nodes).map(([id, node]) => ({
        id,
        destination: `orrery@${id}`,
        tailnet: { node },
        serverConfig: `${MACHINE_WORKSPACE}/orrery.config.yaml`,
        serverCommand: "orrery",
      })),
      { id: "plain", destination: "orrery@plain", serverCommand: "orrery" },
    ],
    pools: [{ id: "builders", remotes: Object.keys(nodes) }],
    agents: [
      { id: "pooled", type: "orrery-daemon", pool: "builders", workflow: "remote-task", sessionMode: "per-step" },
    ],
  });

type RunView = { id: string; status: string; error?: { code: string; message: string } };

async function call(machine: Machine, method: string, params: unknown): Promise<Record<string, unknown>> {
  const answer = await machine.call(method, params);
  if (!answer.ok) throw new Error(`${machine.name}: ${method}: ${answer.error.code}: ${answer.error.message}`);
  return answer.result as Record<string, unknown>;
}

const runs = async (machine: Machine) => (await call(machine, "runs.list", {})).runs as RunView[];

async function until<T>(what: string, read: () => Promise<T | undefined>, ms = 60_000): Promise<T> {
  const end = Date.now() + ms;
  for (;;) {
    // A read that races a write to the run's log is refused with RUN_STATE; read again.
    const value = await read().catch((error: unknown) => {
      if (String(error).includes("RUN_STATE")) return undefined;
      throw error;
    });
    if (value !== undefined) return value;
    if (Date.now() > end) throw new Error(`timed out waiting for ${what}`);
    await new Promise((r) => setTimeout(r, 250));
  }
}

describe("delegation over a real tailnet (#1225)", () => {
  let tailnet: Tailnet | undefined;
  let parent: Machine;
  let build1: Machine;
  let build2: Machine;
  const nodes: Record<string, string> = {};

  const start = async () => {
    const params = { workflowId: "delegate", vars: {}, idempotencyKey: crypto.randomUUID() };
    return (await call(parent, "runs.admit", params)).runId as string;
  };
  const finished = (runId: string, ms?: number) =>
    until(
      `run ${runId}`,
      async () => {
        const run = (await call(parent, "runs.get", { runId })).run as RunView;
        return ["succeeded", "failed", "cancelled"].includes(run.status) ? run : undefined;
      },
      ms,
    );
  /** A step that no member can take, and why each refused it. */
  const refusal = async (ms?: number) => {
    const run = await finished(await start(), ms);
    expect(run).toMatchObject({ status: "failed", error: { code: "DELEGATION_REFUSED" } });
    expect(run.error!.message).toContain("Nothing was sent to run");
    return run.error!.message;
  };
  /** The worker that has taken the one step now running. */
  const busyWorker = () =>
    until("a worker to start the step", async () => {
      for (const candidate of [build1, build2])
        if ((await runs(candidate)).some((r) => r.status === "running")) return candidate;
      return undefined;
    });
  const enroll = (id: string) =>
    parent.exec(["sh", "-c", `cd ${MACHINE_WORKSPACE} && orrery remote enroll ${id} --tailnet`], {
      timeoutMs: 60_000,
    });

  beforeAll(async () => {
    tailnet = await startTailnet(["parent", "build-1", "build-2", "plain"], { ssh: ["build-1", "build-2"] });
    if (!tailnet) return;
    parent = tailnet.machines.parent!;
    build1 = tailnet.machines["build-1"]!;
    build2 = tailnet.machines["build-2"]!;
    for (const id of ["build-1", "build-2"]) nodes[id] = await tailnet.nodeId(parent, id);
    await Promise.all([
      ...[build1, build2].map((worker) =>
        worker.serve(workerConfig, { "workflows/remote-task.yaml": workflow("remote-task", "writer") }),
      ),
      parent.serve(parentConfig(nodes), { "workflows/delegate.yaml": workflow("delegate", "pooled") }),
    ]);
  }, 900_000);

  afterAll(async () => {
    await tailnet?.close();
  }, 60_000);

  it("enrolls each machine with the host keys the tailnet advertises, and no other", async (ctx) => {
    if (!tailnet) return ctx.skip();
    for (const worker of [build1, build2]) {
      const out = await enroll(worker.name);
      expect(out, out.stderr).toMatchObject({ status: 0 });
      // Advertised by the tailnet, and the machine's own.
      expect(out.stdout + out.stderr).toContain(worker.hostKeyFingerprint);
      expect((await worker.exec(["pgrep", "-x", "sshd"])).status).not.toBe(0);
    }
    const plain = await enroll("plain");
    expect(plain.status).not.toBe(0);
    expect(plain.stderr).toContain("advertises no SSH host keys");
  }, 120_000);

  it("spreads a pool's steps over its members", async (ctx) => {
    if (!tailnet) return ctx.skip();
    const ids = [await start(), await start()];
    for (const id of ids) expect(await finished(id)).toMatchObject({ status: "succeeded" });
    expect(await runs(build1)).toHaveLength(1);
    expect(await runs(build2)).toHaveLength(1);
  }, 120_000);

  it("follows a renamed machine, and passes over one that is off the tailnet", async (ctx) => {
    if (!tailnet) return ctx.skip();
    await tailnet.rename(nodes["build-1"]!, "renamed");
    await tailnet.down(build2);
    const before = (await runs(build1)).length;
    expect(await finished(await start())).toMatchObject({ status: "succeeded" });
    expect(await runs(build1)).toHaveLength(before + 1);
    await tailnet.up(build2);
    await tailnet.rename(nodes["build-1"]!, "build-1");
  }, 120_000);

  it("reattaches to the same run after the machine drops off the tailnet mid-step", async (ctx) => {
    if (!tailnet) return ctx.skip();
    const before = [...(await runs(build1)), ...(await runs(build2))].map((r) => r.id);
    const runId = await start();
    const worker = await busyWorker();
    await tailnet.down(worker);
    await new Promise((r) => setTimeout(r, 4_000));
    await tailnet.up(worker);
    expect(await finished(runId, 120_000)).toMatchObject({ status: "succeeded" });
    const after = [...(await runs(build1)), ...(await runs(build2))].filter((r) => !before.includes(r.id));
    expect(after).toEqual([expect.objectContaining({ status: "succeeded" })]);
  }, 180_000);

  it("says a login needs approval, and holds a running step until a person approved one", async (ctx) => {
    if (!tailnet) return ctx.skip();
    const held = await start();
    const worker = await busyWorker();
    const remote = (await runs(worker)).find((r) => r.status === "running")!.id;
    await tailnet.setSshPolicy("check");
    await tailnet.down(worker);
    await tailnet.up(worker);
    // The step ends on its machine, and the parent can't log in to read that.
    await until("the worker to end the step", async () =>
      (await runs(worker)).some((r) => r.id === remote && r.status === "succeeded") ? true : undefined,
    );
    // Well inside the 30 seconds each member's login would otherwise wait.
    const message = await refusal(20_000);
    expect(message.match(/asks you to approve the login in your browser/g)).toHaveLength(2);
    const before = [...(await runs(build1)), ...(await runs(build2))].length;
    expect((await call(parent, "runs.get", { runId: held })).run).toMatchObject({ status: "running" });
    for (const worker of [build1, build2]) {
      // The person's own login from this machine, as the same account.
      const log = `/tmp/approve-${worker.name}`;
      const ssh = `ssh -o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null orrery@${worker.name} true`;
      await parent.exec(["sh", "-c", `(${ssh} > ${log} 2>&1; echo "exit $?" >> ${log}) > /dev/null 2>&1 &`]);
      const read = async (what: RegExp) => what.exec((await parent.exec(["cat", log])).stdout)?.[1];
      await tailnet.approve(await until("the approval link", () => read(/visit: (https:\S+)/)));
      expect(await until("the approved login", () => read(/exit (\d+)/))).toBe("0");
    }
    // The held step is read from the run it already had, not started again.
    expect(await finished(held, 120_000)).toMatchObject({ status: "succeeded" });
    expect([...(await runs(build1)), ...(await runs(build2))]).toHaveLength(before);
    expect(await finished(await start())).toMatchObject({ status: "succeeded" });
    await tailnet.setSshPolicy("accept");
  }, 180_000);

  it("refuses a machine with other host keys, and another machine under an enrolled one's name", async (ctx) => {
    if (!tailnet) return ctx.skip();
    await tailnet.replaceHostKeys(build2);
    await tailnet.rejoin(build1, nodes["build-1"]!);
    expect(await tailnet.nodeId(parent, "build-1")).not.toBe(nodes["build-1"]);
    const before = [(await runs(build1)).length, (await runs(build2)).length];
    const message = await refusal();
    expect(message).toContain("its name now belongs to a different machine");
    expect(message).toContain("does not match the key pinned");
    expect([(await runs(build1)).length, (await runs(build2)).length]).toEqual(before);
  }, 180_000);
});
