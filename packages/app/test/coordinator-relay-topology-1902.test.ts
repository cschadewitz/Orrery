/**
 * The relay row of the coordinator's topology matrix (#1902, C4.6; incubating flag `coordinator`):
 * a remote coordinator reaching the daemon on this computer that no daemon can dial, through the open
 * app. Both daemons are the compiled CLI's `orrery serve` (`packages/testing/src/two-daemons.ts`): the
 * remote one hosts the coordinator, played by the Claude Agent SDK stand-in (no account, no model);
 * the other stands for the app's bundled daemon. The app's side is its own main-process relay
 * (`CoordinatorRelayClient`, Electron-free), with real daemon clients: the person's credential on the
 * remote, this computer's local credential on the bundled daemon, and a review that approves what it
 * is shown.
 *
 * Here the app reaches the remote over loopback; an SSH profile adds the ssh hop of the dialled rows
 * (`packages/cli/test/coordinator-topology-1902.test.ts`), which does not change the relay.
 *
 * Needs `pnpm run build`: it runs the compiled CLI.
 */
import { randomUUID } from "node:crypto";
import { writeFileSync } from "node:fs";
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterAll, beforeAll, describe, expect, it, vi } from "vitest";
import {
  openCoordinatorThread,
  standInCoordinator,
  startTestDaemon,
  type CoordinatorThread,
  type StandInCoordinator,
  type TestDaemon,
  type ThreadAction,
} from "@orrery/testing/two-daemons";
import { DaemonClient } from "../src/client/daemon-client.js";
import { CoordinatorRelayClient, type RelayStartPrompt } from "../src/main/coordinator-relay.js";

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
type Page = { target: Target; items: { runId?: string }[] };
type Refused = { error: { code: string; message: string } };

const client = (url: string, token: () => string) =>
  new DaemonClient(url, fetch, { requireAuthentication: true, auth: { read: token, refresh: () => false } });

describe.runIf(process.platform !== "win32")("coordinator topology: the app relay between real daemons (#1902)", () => {
  const dirs: string[] = [];
  let agent: StandInCoordinator;
  let remote: TestDaemon;
  let bundled: TestDaemon;
  let relay: CoordinatorRelayClient;
  let thread: CoordinatorThread;
  let relayId: string;
  let localRun: string;
  /** The app is open: the bundled daemon is there for the relay. */
  let appOpen = true;
  const prompts: RelayStartPrompt[] = [];
  const dropped: string[] = [];

  beforeAll(async () => {
    const wf = await mkdtemp(join(tmpdir(), "orrery-1902-relay-wf-"));
    dirs.push(wf);
    writeFileSync(join(wf, "hold.yaml"), GATE);
    agent = await standInCoordinator();
    remote = await startTestDaemon({
      name: "remote",
      env: agent.env,
      config: JSON.stringify({
        version: 1,
        workflows: [],
        templates: [],
        agents: [agent.agent],
        coordinator: { agent: agent.agent.id },
      }),
    });
    bundled = await startTestDaemon({
      name: "bundled",
      env: { ORRERY_EXPERIMENTAL: "coordinator", ORRERY_INCUBATING: "coordinator-remote" },
      config: JSON.stringify({ version: 1, workflows: [join(wf, "*.yaml")], templates: [] }),
    });
    const admitted = await bundled.call("runs.admit", { workflowId: "hold", vars: {}, idempotencyKey: randomUUID() });
    if (!admitted.ok) throw new Error(JSON.stringify(admitted));
    localRun = (admitted.result as { runId: string }).runId;
    // Admission is accepted before the run is listed: wait until it waits at its gate.
    await vi.waitFor(
      async () =>
        expect(
          ((await bundled.call("runs.get", { runId: localRun })) as { result?: { run: { status: string } } }).result
            ?.run.status,
        ).toBe("waiting"),
      { timeout: 30_000, interval: 100 },
    );
    const identity = ((await remote.call("operator.discover", {})) as { result: { target: Target } }).result.target;
    relay = new CoordinatorRelayClient({
      remote: () => ({ epoch: 1, identity, name: "remote", client: client(remote.url, () => remote.token) }),
      local: () =>
        appOpen
          ? {
              url: bundled.url,
              client: client(bundled.url, () => bundled.token),
              withToken: (token) => client(bundled.url, () => token),
            }
          : undefined,
      isOn: (workspaceId) => workspaceId === identity.workspaceId,
      computerName: "Test laptop",
      canAsk: () => true,
      // The person approves what they are shown, by the snapshot shown.
      confirmStart: async (prompt) => {
        prompts.push(prompt);
        return { decision: "approved", snapshot: prompt.snapshot };
      },
      dropped: (message) => dropped.push(message),
    });
    relay.refresh();
    await vi.waitFor(() => expect(relay.state.state).toBe("live"), { timeout: 20_000, interval: 100 });
    relayId = (relay.state as { relay: string }).relay;
    thread = await openCoordinatorThread((method, params) => remote.call(method, params), agent);
  }, 120_000);

  afterAll(async () => {
    await relay?.close();
    await remote?.close();
    await bundled?.close();
    await agent?.close();
    for (const dir of dirs) await rm(dir, { recursive: true, force: true });
  });

  async function approve(id: string): Promise<ThreadAction> {
    const proposed = (await thread.actions()).find((a) => a.id === id)!;
    const decided = await thread.approve(proposed);
    expect(decided.ok, JSON.stringify(decided)).toBe(true);
    return (await thread.actions()).find((a) => a.id === id)!;
  }

  it("lists this computer as a relay, and reads its runs after the person approves the first use", async () => {
    const listed = (await thread.use("list_daemons", {})) as {
      daemons: { id: string; link: string; reachable: boolean }[];
    };
    expect(listed.daemons.find((d) => d.id === relayId)).toMatchObject({ link: "relay", reachable: true });
    const card = await thread.use("list_runs", { daemon: relayId });
    expect(card).toMatchObject({ waiting: true });
    const proposed = (await thread.actions()).find((a) => a.daemon === relayId && a.status === "proposed")!;
    expect(await approve(proposed.id)).toMatchObject({ status: "executed", outcome: "ok" });
    const read = (await thread.use("list_runs", { daemon: relayId })) as { result: Page };
    const bundledTarget = ((await bundled.call("operator.discover", {})) as { result: { target: Target } }).result
      .target;
    expect(read.result.target).toEqual(bundledTarget);
    expect(read.result.items.map((i) => i.runId)).toEqual([localRun]);
  }, 90_000);

  it("refuses any other change through the relay, and nothing moves", async () => {
    const cancel = (await thread.use("cancel_run", { daemon: relayId, runId: localRun, reason: "x" })) as Refused;
    expect(cancel.error.code).toBe("AUTH_FORBIDDEN");
    const run = await bundled.call("runs.get", { runId: localRun });
    expect((run as { result: { run: { status: string } } }).result.run.status).toBe("waiting");
  }, 60_000);

  it("starts a workflow on this computer only once approved in the thread and then in the app, with the app's own key", async () => {
    const listed = (await thread.use("list_workflows", { daemon: relayId })) as {
      result: {
        items: { workflowId: string; workflowVersion: string; workflowRevision: string; configGeneration: string }[];
      };
    };
    const hold = listed.result.items.find((w) => w.workflowId === "hold")!;
    const command = {
      workflowId: "hold",
      vars: {},
      workflowVersion: hold.workflowVersion,
      expectedWorkflowRevision: hold.workflowRevision,
      expectedConfigGeneration: hold.configGeneration,
    };
    const card = await thread.use("start_workflow", { daemon: relayId, command });
    expect(card).toMatchObject({ waiting: true });
    // Nothing is asked in the app, and nothing starts, before the person approves the card in the thread.
    expect(prompts).toEqual([]);
    const proposed = (await thread.actions()).find((a) => a.tool === "start_workflow" && a.status === "proposed")!;
    expect(proposed).toMatchObject({ daemon: relayId });
    const executed = await approve(proposed.id);
    expect(executed).toMatchObject({ status: "executed", outcome: "ok" });
    // The app asked the person, with what it would start.
    expect(prompts).toHaveLength(1);
    expect(prompts[0]).toMatchObject({
      workflowId: "hold",
      workflowVersion: hold.workflowVersion,
      action: proposed.id,
    });
    // Admitted on this computer, stating who asked.
    const runs = (
      (await bundled.call("runs.list", {})) as {
        result: { runs: { id: string; startedBy?: { principalId: string }; coordinator?: Record<string, unknown> }[] };
      }
    ).result.runs;
    const started = runs.filter((r) => r.id !== localRun);
    expect(started).toHaveLength(1);
    expect(started[0]).toMatchObject({
      // The app's own credential admitted it; the remote's thread and action are what the caller said.
      startedBy: { principalId: "local-owner" },
      coordinator: { threadId: thread.id, actionId: proposed.id, attribution: "caller-reported" },
    });
  }, 90_000);

  it("quitting the app makes this computer unreachable to the remote coordinator", async () => {
    appOpen = false;
    await relay.close();
    // The relay is withdrawn: the remote no longer lists this computer, and a read names no daemon.
    const listed = (await thread.use("list_daemons", {})) as { daemons: { id: string }[] };
    expect(listed.daemons.map((d) => d.id)).toEqual(["here"]);
    const gone = (await thread.use("list_runs", { daemon: relayId })) as Refused;
    expect(gone.error.code).toBe("NOT_SUPPORTED");
    // Quitting is asked for, not a drop.
    expect(dropped).toEqual([]);
  }, 60_000);
});
