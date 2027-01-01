/** A write still waiting for the run's lease when the run is stopped is never made (#2597). */
import { describe, expect, it } from "vitest";
import { AgentRegistry, LocalHost } from "@orrery/agents";
import { FakeClock, OrreryError, parseWorkflow, TemplateRegistry, WorkflowRegistry } from "@orrery/core";
import { builtinExecutors, completed, LocalWorkspaceProvider, Orchestrator, PausingHumanInput } from "@orrery/engine";
import { memoryStores, type Lease } from "@orrery/store";

const WORKFLOW = `
id: two
name: two
start: s
nodes: { s: { type: start }, first: { type: "custom:first" }, next: { type: "custom:next" }, e: { type: end } }
edges: [{ from: s, to: first }, { from: first, to: next }, { from: next, to: e }]
`;

function deferred() {
  let resolve!: () => void;
  const promise = new Promise<void>((done) => (resolve = done));
  return { promise, resolve };
}
const settle = () => new Promise((resolve) => setTimeout(resolve, 30));

/** A run whose first step is working; `finish` ends that step. */
async function working() {
  const stores = memoryStores();
  const started = deferred();
  const finish = deferred();
  const counts = { next: 0 };
  const executors = builtinExecutors();
  executors.register({
    type: "custom:first",
    execute: async () => {
      started.resolve();
      await finish.promise;
      return completed();
    },
  });
  executors.register({
    type: "custom:next",
    execute: async () => {
      counts.next++;
      return completed();
    },
  });
  const orchestrator = new Orchestrator({
    stores,
    agents: new AgentRegistry().addHost(new LocalHost({ id: "local", type: "local" })),
    workflows: new WorkflowRegistry().register(parseWorkflow(WORKFLOW)),
    templates: new TemplateRegistry(),
    executors,
    workspaceProvider: new LocalWorkspaceProvider("/tmp"),
    clock: new FakeClock(),
    humanInput: new PausingHumanInput(),
  });
  const runId = await orchestrator.startRun({ workflowId: "two" });
  const outcome = orchestrator.run(runId).then(
    (state) => state.run.status,
    (error: unknown) => error,
  );
  await started.promise;
  const rc = orchestrator["live"].get(runId)!;
  const types = async () => (await stores.events.read(runId)).map((event) => event.type);
  return { stores, orchestrator, runId, rc, outcome, finish, counts, types };
}

/** Queues the interpreter's next write behind another holder of the run's own lease mutex. */
function queueNextWrite(leases: ReturnType<typeof memoryStores>["leases"]) {
  const queued = deferred();
  const release = deferred();
  const original = leases.withOwnership.bind(leases);
  let settled: Promise<unknown> | undefined;
  leases.withOwnership = <T>(lease: Lease, write: () => Promise<T>): Promise<T> => {
    if (settled) return original(lease, write);
    const holder = original(lease, () => release.promise);
    const waiting = original(lease, write);
    settled = Promise.allSettled([holder, waiting]);
    queued.resolve();
    return waiting;
  };
  return {
    queued: queued.promise,
    releaseQueue: async () => {
      release.resolve();
      await settled;
      await settle();
    },
    /** Whether the mutex is free: nobody waits for ever while holding it. */
    free: (lease: Lease) => original(lease, () => Promise.resolve("free")),
  };
}

describe("a run stopped while its next write waits for the lease", () => {
  it("records nothing and starts nothing once the process is stopping", async () => {
    const f = await working();
    const queue = queueNextWrite(f.stores.leases);
    f.finish.resolve();
    await queue.queued;
    const before = await f.types();
    f.orchestrator.halt();
    await queue.releaseQueue();
    expect(await f.types()).toEqual(before);
    expect(before.at(-1)).toBe("step.started");
    expect(f.counts.next).toBe(0);
    expect(await f.outcome).toMatchObject({ code: "RUN_STATE" });
    expect(await queue.free(f.rc.lease!)).toBe("free");
  });

  it("records nothing and starts nothing once the run is interrupted", async () => {
    const f = await working();
    const queue = queueNextWrite(f.stores.leases);
    f.finish.resolve();
    await queue.queued;
    const before = await f.types();
    const lease = f.rc.lease!;
    const error = new OrreryError("RUN_STATE", "authority ended");
    f.rc.interrupt(error);
    const free = queue.free(lease);
    await queue.releaseQueue();
    expect(await free).toBe("free");
    expect(await f.types()).toEqual(before);
    expect(f.counts.next).toBe(0);
    expect(await f.outcome).toBe(error);
  });
});

describe("a write in progress when the process stops", () => {
  const waiting = (stepRunId: string) =>
    ({ type: "step.waiting", payload: { stepRunId, on: "human-input", detail: "x" } }) as const;

  it("is not made when the stop comes while it is being prepared", async () => {
    const f = await working();
    const before = await f.types();
    const preparing = deferred();
    const prepared = deferred();
    let ended = false;
    void f.rc
      .emit(waiting(f.rc.state.stepOrder.at(-1)!), async () => {
        preparing.resolve();
        await prepared.promise;
      })
      .finally(() => (ended = true));
    await preparing.promise;
    f.orchestrator.halt();
    prepared.resolve();
    await settle();
    expect(await f.types()).toEqual(before);
    expect(ended).toBe(false);
    expect(await f.stores.leases.withOwnership(f.rc.lease!, () => Promise.resolve("free"))).toBe("free");
  });

  it("lets nothing follow a write that had just been made", async () => {
    const f = await working();
    const append = f.stores.events.append.bind(f.stores.events);
    f.stores.events.append = async (event, ...rest) => {
      const written = await append(event, ...rest);
      f.orchestrator.halt();
      return written;
    };
    let ended = false;
    void f.rc.emit(waiting(f.rc.state.stepOrder.at(-1)!)).finally(() => (ended = true));
    await settle();
    expect((await f.types()).at(-1)).toBe("step.waiting");
    expect(ended).toBe(false);
  });

  it("refuses a caller that is not the interpreter instead of holding it", async () => {
    const f = await working();
    f.orchestrator.halt();
    await expect(f.rc.ownedWrite(() => Promise.resolve())).rejects.toMatchObject({ code: "RUN_STATE" });
  });
});

/** What an agent was allowed, told by its session: nothing there waits for the record. */
describe("the record of a decision that waits for the lease", () => {
  function deciding(rc: Awaited<ReturnType<typeof working>>["rc"]) {
    const failed: unknown[] = [];
    const stepRunId = rc.state.stepOrder.at(-1)!;
    return {
      failed,
      decide: (title: string) =>
        rc.emitDetached(
          { type: "agent.permission", payload: { stepRunId, sessionId: "sess_1", title, decision: "allow" } },
          (error) => failed.push(error),
        ),
    };
  }

  it("is made when the run's authority ends meanwhile, and none that comes later", async () => {
    const f = await working();
    const queue = queueNextWrite(f.stores.leases);
    const { decide, failed } = deciding(f.rc);
    const before = await f.types();
    decide("Read a.md");
    await queue.queued;
    const error = new OrreryError("RUN_STATE", "authority ended");
    f.rc.interrupt(error);
    decide("Read b.md");
    f.finish.resolve();
    await queue.releaseQueue();
    expect(await f.outcome).toBe(error);
    expect(await f.types()).toEqual([...before, "agent.permission"]);
    expect((await f.stores.events.read(f.runId)).at(-1)?.payload).toMatchObject({ title: "Read a.md" });
    expect(failed).toEqual([error]);
    expect(f.counts.next).toBe(0);
  });

  it("is not made once the process is stopping, and nobody is told", async () => {
    const f = await working();
    const queue = queueNextWrite(f.stores.leases);
    const { decide, failed } = deciding(f.rc);
    const before = await f.types();
    decide("Read a.md");
    await queue.queued;
    f.orchestrator.halt();
    decide("Read b.md");
    await queue.releaseQueue();
    expect(await f.types()).toEqual(before);
    expect(failed).toEqual([]);
    expect(await queue.free(f.rc.lease!)).toBe("free");
  });
});
