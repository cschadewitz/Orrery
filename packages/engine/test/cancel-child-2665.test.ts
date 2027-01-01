/**
 * Cancelling a run whose child is just starting or being closed (#2665). For a moment such a child
 * has no context to abort, only a lease somebody holds, and the refusal that gave was thrown away:
 * unhandled, and with the child left to run on.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { AgentRegistry, LocalHost } from "@orrery/agents";
import { parseWorkflow, silentLogger, TemplateRegistry, WorkflowRegistry } from "@orrery/core";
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

function app(hooks: Hooks, options: { signal?: AbortSignal } = {}) {
  const stores = hooked(memoryStores(), hooks);
  const worked = vi.fn();
  const orchestrator = new Orchestrator({
    stores,
    agents: new AgentRegistry().addHost(new LocalHost({ id: "local", type: "local" })),
    workflows: new WorkflowRegistry().register(workflow("parent", "container")).register(workflow("child", "work")),
    templates: new TemplateRegistry(),
    executors: builtinExecutors()
      .register({
        type: "custom:container",
        execute: async (ctx) => {
          const child = await ctx.runChild({ workflow: "child" }, options);
          return completed({ message: child.run.status });
        },
      })
      .register({ type: "custom:work", execute: async () => (worked(), completed()) }),
    workspaceProvider: new LocalWorkspaceProvider("/tmp"),
    logger: silentLogger,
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
    let other: (() => Promise<void>) | undefined;
    const held = stop();
    const { orchestrator, stores, worked, childOf } = app({
      appended: async (runId, type) => {
        if (runId !== parent || type !== "child.spawned") return;
        const id = await childOf(parent);
        const lease = await stores.leases.acquire({
          resource: runLeaseResource(id),
          holder: "orc_other",
          note: "cancel",
        });
        other = () => stores.leases.release(lease);
        await held.here();
      },
    });
    parent = await orchestrator.startRun({ workflowId: "parent" });
    const running = orchestrator.run(parent);
    await held.reached;
    const cancelled = orchestrator.cancel(parent, "enough");
    held.release();
    await new Promise((r) => setTimeout(r, 40));
    await other!();
    await cancelled;
    expect((await running).run.status).toBe("cancelled");
    expect((await orchestrator.getState(await childOf(parent))).run.status).toBe("cancelled");
    expect(worked).not.toHaveBeenCalled();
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
