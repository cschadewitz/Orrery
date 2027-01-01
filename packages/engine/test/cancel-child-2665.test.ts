/**
 * Cancelling a run whose child is just starting or being closed (#2665). For a moment such a child
 * has no context to abort, only a lease somebody holds, and the refusal that gave was thrown away:
 * unhandled, and with the child left to run on.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { AgentRegistry, LocalHost } from "@orrery/agents";
import { OrreryError, parseWorkflow, silentLogger, TemplateRegistry, WorkflowRegistry } from "@orrery/core";
import { LocalWorkspaceProvider, Orchestrator, builtinExecutors, completed, runLeaseResource } from "@orrery/engine";
import { memoryStores, type EventStore, type LeaseStore, type Stores } from "@orrery/store";

const workflow = (id: string, step: string) =>
  parseWorkflow(`
id: ${id}
name: ${id}
start: s
nodes:
  s: { type: start }
  work: { type: "custom:${step}" }
  e: { type: end }
edges: [{ from: s, to: work }, { from: work, to: e }]
`);

/** A point the code under test stops at until the test lets it go. */
function stop() {
  let release = () => {};
  let arrive = () => {};
  const open = new Promise<void>((r) => (release = r));
  const reached = new Promise<void>((r) => (arrive = r));
  return { reached, release: () => release(), here: async () => (arrive(), open) };
}

type Hook = (runId: string) => Promise<void> | void;
interface Hooks {
  /** After a lease on a run was asked for, with whether it was given. */
  acquired?: (runId: string, note: string | undefined, given: boolean) => Promise<void> | void;
  /** Before something is written under a lease. */
  owned?: () => Promise<void>;
  read?: Hook;
  appended?: (runId: string, type: string) => Promise<void> | void;
}

function hooked(inner: Stores, hooks: Hooks): Stores {
  const wrap = <T extends object>(target: T, own: Partial<T>): T =>
    new Proxy(target, {
      get(from, key) {
        if (key in own) return own[key as keyof T];
        const value = Reflect.get(from, key, from) as unknown;
        return typeof value === "function" ? (value.bind(from) as unknown) : value;
      },
    });
  const leases = wrap<LeaseStore>(inner.leases, {
    acquire: async (request) => {
      const lease = await inner.leases.acquire(request);
      await hooks.acquired?.(request.resource.replace(/^run:/, ""), request.note, lease.holder === request.holder);
      return lease;
    },
    withOwnership: async (lease, write) => {
      await hooks.owned?.();
      return inner.leases.withOwnership(lease, write);
    },
  });
  const events = wrap<EventStore>(inner.events, {
    read: async (runId) => {
      await hooks.read?.(runId);
      return inner.events.read(runId);
    },
    append: async (event) => {
      const appended = await inner.events.append(event);
      await hooks.appended?.(event.runId, event.type);
      return appended;
    },
  });
  return { ...inner, leases, events };
}

const unhandled: unknown[] = [];
const onUnhandled = (error: unknown) => void unhandled.push(error);
beforeEach(() => {
  unhandled.length = 0;
  process.on("unhandledRejection", onUnhandled);
});
afterEach(async () => {
  await new Promise((r) => setTimeout(r, 20));
  process.off("unhandledRejection", onUnhandled);
  expect(unhandled).toEqual([]);
});

interface AppOptions {
  signal?: AbortSignal;
  stores?: Stores;
  /** What the child's own step does. */
  work?: () => Promise<void>;
  leaseRenewMs?: number;
}

function app(hooks: Hooks, { signal, stores: inner = memoryStores(), work, leaseRenewMs }: AppOptions = {}) {
  const stores = hooked(inner, hooks);
  const worked = vi.fn();
  const orchestrator = new Orchestrator({
    stores,
    agents: new AgentRegistry().addHost(new LocalHost({ id: "local", type: "local" })),
    workflows: new WorkflowRegistry()
      .register(workflow("parent", "container"))
      .register(workflow("child", "work"))
      .register(workflow("cancel", "work")),
    templates: new TemplateRegistry(),
    executors: builtinExecutors()
      .register({
        type: "custom:container",
        execute: async (ctx) => {
          const child = await ctx.runChild({ workflow: "child" }, signal ? { signal } : {});
          return completed({ message: child.run.status });
        },
      })
      .register({ type: "custom:work", execute: async () => (worked(), await work?.(), completed()) }),
    workspaceProvider: new LocalWorkspaceProvider("/tmp"),
    logger: silentLogger,
    ...(leaseRenewMs === undefined ? {} : { lease: { renewMs: leaseRenewMs } }),
  });
  const childOf = async (parent: string) => {
    for (const id of await stores.events.listRuns())
      if ((await orchestrator.getState(id)).run.parentRunId === parent) return id;
    throw new Error("no child yet");
  };
  return { orchestrator, stores, worked, childOf };
}

describe("cancelling a run with a child in between (#2665)", () => {
  it("ends a child that took its lease and has no context yet", async () => {
    const loading = stop();
    let parent = "";
    let child = "";
    const { orchestrator, worked, childOf } = app({
      acquired: async (runId, note, given) => {
        if (runId === parent || note === "cancel" || !given) return;
        child = runId;
        await loading.here();
      },
    });
    parent = await orchestrator.startRun({ workflowId: "parent" });
    const running = orchestrator.run(parent);
    await loading.reached;
    const cancelled = orchestrator.cancel(parent, "enough");
    // Let every refusal there is happen before the child gets on.
    await new Promise((r) => setTimeout(r, 40));
    loading.release();
    await cancelled;
    expect((await running).run.status).toBe("cancelled");
    expect(await childOf(parent)).toBe(child);
    expect((await orchestrator.getState(child)).run.status).toBe("cancelled");
    expect(worked).not.toHaveBeenCalled();
  });

  it("ends a child whose lease another cancel holds and gives back unused", async () => {
    let parent = "";
    const spawned = stop();
    const asking = stop();
    const { orchestrator, worked, childOf } = app({
      appended: async (runId, type) => {
        if (runId === parent && type === "child.spawned") await spawned.here();
      },
    });
    parent = await orchestrator.startRun({ workflowId: "parent" });
    const running = orchestrator.run(parent);
    await spawned.reached;
    const child = await childOf(parent);
    const beforeCancel = async () => {
      await asking.here();
      throw new Error("no longer wanted");
    };
    const other = expect(orchestrator.cancel(child, "never mind", undefined, { beforeCancel })).rejects.toThrow(
      "no longer wanted",
    );
    await asking.reached;
    const cancelled = orchestrator.cancel(parent, "enough");
    spawned.release();
    await new Promise((r) => setTimeout(r, 40));
    asking.release();
    await other;
    await cancelled;
    expect((await running).run.status).toBe("cancelled");
    expect((await orchestrator.getState(child)).run.status).toBe("cancelled");
    expect(worked).not.toHaveBeenCalled();
  });

  it("refuses at once to cancel a run of a workflow named cancel that another interpreter drives", async () => {
    const working = stop();
    const shared = memoryStores();
    const elsewhere = app({}, { stores: shared, work: working.here });
    const asked = vi.fn();
    const here = app({ acquired: asked }, { stores: shared });
    const runId = await elsewhere.orchestrator.startRun({ workflowId: "cancel" });
    const running = elsewhere.orchestrator.run(runId);
    await working.reached;
    // The note on its lease is the workflow's name, as it is on the lease of a cancel.
    const lease = await shared.leases.get(runLeaseResource(runId));
    expect(lease?.note).toBe("cancel");
    const log = await shared.events.read(runId);
    await expect(here.orchestrator.cancel(runId, "enough")).rejects.toMatchObject({
      code: "RUN_LEASED",
      details: { runId, holder: lease?.holder },
    });
    expect(asked).toHaveBeenCalledTimes(1);
    expect(await shared.events.read(runId)).toEqual(log);
    expect((await shared.leases.get(runLeaseResource(runId)))?.holder).toBe(lease?.holder);
    working.release();
    expect((await running).run.status).toBe("completed");
  });

  /** Take a run away from whoever drives it, for an interpreter that is not here. */
  async function takeOver(stores: Stores, runId: string) {
    const resource = runLeaseResource(runId);
    await stores.leases.forceRelease(resource);
    const lease = await stores.leases.acquire({ resource, holder: "elsewhere", ttlMs: 60_000, note: "child" });
    expect(lease.holder).toBe("elsewhere");
    // Long enough for the interpreter here to have found out.
    await new Promise((r) => setTimeout(r, 40));
  }

  it("does not say a run was cancelled that was taken over while it was loaded here", async () => {
    const shared = memoryStores();
    const loading = stop();
    const looking = stop();
    const holds: (typeof loading)[] = [];
    const { orchestrator, worked } = app(
      { acquired: () => void holds.push(loading, looking), read: async () => holds.shift()?.here() },
      { stores: shared, leaseRenewMs: 5 },
    );
    const runId = await orchestrator.startRun({ workflowId: "child" });
    const running = expect(orchestrator.run(runId)).rejects.toMatchObject({ code: "RUN_LEASED" });
    await loading.reached;
    const cancelled = expect(orchestrator.cancel(runId, "enough")).rejects.toMatchObject({
      code: "RUN_LEASED",
      details: { runId, holder: "elsewhere" },
    });
    await looking.reached;
    await takeOver(shared, runId);
    const log = await shared.events.read(runId);
    loading.release();
    await running;
    looking.release();
    await cancelled;
    expect(await shared.events.read(runId)).toEqual(log);
    expect((await shared.leases.get(runLeaseResource(runId)))?.holder).toBe("elsewhere");
    expect(worked).not.toHaveBeenCalled();
  });

  it("does not say a run was cancelled that was taken over while its step still ends here", async () => {
    const shared = memoryStores();
    const working = stop();
    const { orchestrator } = app({}, { stores: shared, work: working.here, leaseRenewMs: 5 });
    const runId = await orchestrator.startRun({ workflowId: "child" });
    const running = orchestrator.run(runId).catch(() => undefined);
    await working.reached;
    await takeOver(shared, runId);
    const log = await shared.events.read(runId);
    await expect(orchestrator.cancel(runId, "enough")).rejects.toMatchObject({
      code: "RUN_LEASED",
      details: { runId, holder: "elsewhere" },
    });
    working.release();
    await running;
    expect(await shared.events.read(runId)).toEqual(log);
  });

  it("gives up a child that was taken over while its step still ends here", async () => {
    const shared = memoryStores();
    const working = stop();
    const asked = vi.fn();
    const made = app({ acquired: asked }, { stores: shared, work: working.here, leaseRenewMs: 5 });
    const parent = await made.orchestrator.startRun({ workflowId: "parent" });
    const running = made.orchestrator.run(parent);
    await working.reached;
    const child = await made.childOf(parent);
    await takeOver(shared, child);
    asked.mockClear();
    await expect(made.orchestrator.cancel(parent, "enough")).rejects.toMatchObject({
      code: "RUN_LEASED",
      details: { runId: child, holder: "elsewhere" },
    });
    await new Promise((r) => setTimeout(r, 40));
    // Once for the cancel of the parent, once for the step that waits for the child.
    expect(asked.mock.calls.filter(([runId]) => runId === child)).toHaveLength(2);
    working.release();
    expect((await running).run.status).toBe("cancelled");
  });

  it("asks for the lease again when a run was taken over during the check of a cancel", async () => {
    const shared = memoryStores();
    const working = stop();
    const { orchestrator } = app({}, { stores: shared, work: working.here, leaseRenewMs: 5 });
    const runId = await orchestrator.startRun({ workflowId: "child" });
    const running = orchestrator.run(runId).catch(() => undefined);
    await working.reached;
    const beforeCancel = vi.fn(() => takeOver(shared, runId));
    await expect(orchestrator.cancel(runId, "enough", undefined, { beforeCancel })).rejects.toMatchObject({
      code: "RUN_LEASED",
      details: { runId, holder: "elsewhere" },
    });
    expect(beforeCancel).toHaveBeenCalledTimes(1);
    working.release();
    await running;
  });

  it.each([
    ["is refused", true],
    ["goes on", false],
  ])("ends a run cancelled while it is prepared, when that %s", async (_how, refused) => {
    const preparing = stop();
    let first = false;
    const { orchestrator, worked } = app({
      owned: async () => {
        if (!first) return;
        first = false;
        await preparing.here();
        if (refused) throw new Error("cannot prepare");
      },
    });
    const runId = await orchestrator.startRun({ workflowId: "child" });
    first = true;
    const running = orchestrator.run(runId).catch((error: unknown) => error);
    await preparing.reached;
    // The run has a context by now, and nothing that would read an abort of it.
    const ended = vi.fn();
    const cancelled = orchestrator.cancel(runId, "enough").then(ended);
    await new Promise((r) => setTimeout(r, 40));
    expect(ended).not.toHaveBeenCalled();
    preparing.release();
    await cancelled;
    const outcome = await running;
    if (refused) expect(outcome).toMatchObject({ message: "cannot prepare" });
    const events = await orchestrator.events(runId);
    expect(events.filter((event) => event.type === "run.cancelled").map((event) => event.payload)).toEqual([
      { reason: "enough" },
    ]);
    expect(worked).not.toHaveBeenCalled();
  });

  it("ends a run whose attachment was refused after the run was loaded", async () => {
    const loading = stop();
    const looking = stop();
    const holds: (typeof loading)[] = [];
    const { orchestrator, worked } = app({
      acquired: (_runId, note) => void (note !== "cancel" && holds.push(loading, looking)),
      read: async () => holds.shift()?.here(),
    });
    const runId = await orchestrator.startRun({ workflowId: "child" });
    orchestrator.refuseRun = () => new OrreryError("RUN_STATE", "not this one");
    const running = expect(orchestrator.run(runId)).rejects.toThrow("not this one");
    await loading.reached;
    const cancelled = orchestrator.cancel(runId, "enough");
    await looking.reached;
    loading.release();
    await running;
    looking.release();
    await cancelled;
    expect((await orchestrator.getState(runId)).run.status).toBe("cancelled");
    expect(worked).not.toHaveBeenCalled();
  });

  /** A run that has its lease and hangs there, with a cancel that waits for it. */
  async function hanging() {
    const loading = stop();
    let parent = "";
    const made = app({
      acquired: async (runId, note, given) => {
        if (runId !== parent && note !== "cancel" && given) await loading.here();
      },
    });
    parent = await made.orchestrator.startRun({ workflowId: "parent" });
    const running = made.orchestrator.run(parent);
    await loading.reached;
    return { ...made, parent, running, loading, child: await made.childOf(parent) };
  }

  it("lets go of a cancel that waits when Orrery stops, and writes nothing", async () => {
    const { orchestrator, running, loading, child, worked } = await hanging();
    const cancelled = expect(orchestrator.cancel(child, "enough")).rejects.toMatchObject({ code: "RUN_LEASED" });
    await new Promise((r) => setTimeout(r, 20));
    const log = await orchestrator.events(child);
    orchestrator.halt();
    await cancelled;
    await expect(running).rejects.toMatchObject({ code: "RUN_STATE" });
    loading.release();
    await new Promise((r) => setTimeout(r, 20));
    expect(await orchestrator.events(child)).toEqual(log);
    expect(worked).not.toHaveBeenCalled();
  });

  it("refuses a cancel when the run hangs for too long, and still ends the child once it gets on", async () => {
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    try {
      const { orchestrator, parent, running, loading, child, worked } = await hanging();
      const cancelled = expect(orchestrator.cancel(parent, "enough")).rejects.toMatchObject({
        code: "RUN_LEASED",
        details: { runId: child },
      });
      await vi.advanceTimersByTimeAsync(10_000);
      await cancelled;
      // Longer than a cancel waits once: the parent has not given the child up.
      await vi.advanceTimersByTimeAsync(25_000);
      loading.release();
      expect((await running).run.status).toBe("cancelled");
      expect((await orchestrator.getState(child)).run.status).toBe("cancelled");
      expect(worked).not.toHaveBeenCalled();
    } finally {
      vi.useRealTimers();
    }
  });

  it.each([
    ["first looks at the child", 0],
    ["looks again after it waited for too long", 10_000],
  ])("ends a child that gets its context while its cancel %s", async (_when, hangs) => {
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    try {
      const loading = stop();
      const looking = stop();
      const own = new AbortController();
      let parent = "";
      let armed = false;
      const { orchestrator, worked, childOf } = app(
        {
          acquired: async (runId, note, given) => {
            if (runId !== parent && note !== "cancel" && given) await loading.here();
          },
          read: async (runId) => {
            if (!armed || runId === parent) return;
            armed = false;
            await looking.here();
          },
        },
        { signal: own.signal },
      );
      parent = await orchestrator.startRun({ workflowId: "parent" });
      const running = orchestrator.run(parent);
      await loading.reached;
      const child = await childOf(parent);
      if (hangs) {
        own.abort("a sibling decided");
        await vi.advanceTimersByTimeAsync(hangs - 1);
        armed = true;
        await vi.advanceTimersByTimeAsync(1);
      } else {
        armed = true;
        own.abort("a sibling decided");
      }
      await looking.reached;
      // The cancel is stuck in the store, and the child is as quick as it can be.
      loading.release();
      await vi.waitFor(async () =>
        expect(["completed", "cancelled"]).toContain((await orchestrator.getState(child)).run.status),
      );
      expect((await orchestrator.getState(child)).run.status).toBe("cancelled");
      expect(worked).not.toHaveBeenCalled();
      looking.release();
      await running;
      const events = await orchestrator.events(child);
      expect(events.filter((event) => event.type === "run.cancelled")).toHaveLength(1);
    } finally {
      vi.useRealTimers();
    }
  });

  it("ends a child that was still being created when its parent was cancelled", async () => {
    let parent = "";
    const creating = stop();
    const { orchestrator, worked, childOf } = app({
      appended: async (runId, type) => {
        if (runId !== parent && type === "run.created" && parent) await creating.here();
      },
    });
    parent = await orchestrator.startRun({ workflowId: "parent" });
    const running = orchestrator.run(parent);
    await creating.reached;
    await orchestrator.cancel(parent, "enough");
    creating.release();
    expect((await running).run.status).toBe("cancelled");
    expect((await orchestrator.getState(await childOf(parent))).run.status).toBe("cancelled");
    expect(worked).not.toHaveBeenCalled();
  });

  it("ends one child its step gives up while it takes its lease", async () => {
    const loading = stop();
    const own = new AbortController();
    let parent = "";
    const { orchestrator, worked, childOf } = app(
      {
        acquired: async (runId, note, given) => {
          if (runId !== parent && note !== "cancel" && given) await loading.here();
        },
      },
      { signal: own.signal },
    );
    parent = await orchestrator.startRun({ workflowId: "parent" });
    const running = orchestrator.run(parent);
    await loading.reached;
    own.abort("a sibling decided");
    await new Promise((r) => setTimeout(r, 40));
    loading.release();
    await running;
    const child = await orchestrator.getState(await childOf(parent));
    expect(child.run.status).toBe("cancelled");
    expect(worked).not.toHaveBeenCalled();
  });

  it("goes on with a child its own cancel closed before the child could start", async () => {
    const closing = stop();
    const own = new AbortController();
    let parent = "";
    const { orchestrator, worked, childOf } = app(
      {
        read: async (runId) => {
          if (!parent || runId === parent || own.signal.aborted) return;
          // The child is about to ask for its lease: its cancel is first.
          own.abort("a sibling decided");
          await closing.reached;
        },
        acquired: async (_runId, note, given) => {
          if (note !== "cancel" || !given) return;
          setTimeout(closing.release, 40);
          await closing.here();
        },
      },
      { signal: own.signal },
    );
    parent = await orchestrator.startRun({ workflowId: "parent" });
    const { run, steps } = await orchestrator.run(parent);
    expect(run.status).toBe("completed");
    expect(Object.values(steps).map((step) => step.result?.message)).toContain("cancelled");
    const events = await orchestrator.events(await childOf(parent));
    expect(events.filter((event) => event.type === "run.cancelled").map((event) => event.payload)).toEqual([
      { reason: "a sibling decided" },
    ]);
    expect(worked).not.toHaveBeenCalled();
  });
});
