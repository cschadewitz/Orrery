// @vitest-environment happy-dom
/**
 * What an agent step can name (#1374): the roles and agent ids a configuration offers, resolved
 * the way the daemon's registry resolves them, and the selector a new agent step starts with.
 */
import { afterEach, describe, expect, it } from "vitest";
import { act, cleanup, renderHook } from "@testing-library/react";
import { newNode } from "../src/workflow/editor/draft-model.js";
import { agentChoices, defaultSelector, readSelector, useTemplateIds } from "../src/workflow/editor/step-choices.js";

describe("agent step choices", () => {
  it("lists the roles some agent fills and every agent id", () => {
    const choices = agentChoices({
      agents: [
        { id: "claude", roles: ["planner", "builder"] },
        { id: "codex", roles: ["reviewer", "builder"] },
        { id: "" },
        { roles: ["orphan"] },
      ],
      roles: { lead: "claude", ghost: "missing" },
    });
    // A role mapped to an agent that is not configured fills nothing, as in the registry.
    expect(choices).toEqual({
      roles: ["builder", "lead", "orphan", "planner", "reviewer"],
      agents: ["claude", "codex"],
    });
  });

  it("is undefined when the configuration cannot be read, and empty when it has no agents", () => {
    expect(agentChoices(undefined)).toBeUndefined();
    expect(agentChoices("agents: []")).toBeUndefined();
    expect(agentChoices({})).toEqual({ roles: [], agents: [] });
  });

  it("reads a selector in each of its forms", () => {
    expect(readSelector({ role: "builder" })).toEqual({ kind: "role", name: "builder" });
    expect(readSelector({ id: "codex" })).toEqual({ kind: "id", name: "codex" });
    expect(readSelector("codex")).toEqual({ kind: "id", name: "codex" });
    expect(readSelector("")).toBeUndefined();
    expect(readSelector(undefined)).toBeUndefined();
  });

  it("starts a new agent step on the first configured role, else the first agent, else none", () => {
    expect(newNode("agent", { agent: { selector: defaultSelector({ roles: ["planner"], agents: ["a"] }) } })).toEqual({
      type: "agent",
      agent: { role: "planner" },
      prompt: "Describe what this step should do.",
    });
    expect(newNode("agent", { agent: { selector: defaultSelector({ roles: [], agents: ["a"] }) } }).agent).toEqual({
      id: "a",
    });
    const empty = newNode("agent", { agent: { selector: defaultSelector({ roles: [], agents: [] }) } });
    expect("agent" in empty).toBe(false);
    // Without the configuration the old placeholder stays.
    expect(newNode("agent").agent).toEqual({ role: "builder" });
    expect(newNode("agent", { agent: { selector: defaultSelector(undefined) } }).agent).toEqual({ role: "builder" });
  });
});

/**
 * A bridge with just what the template list reads: the connection (state, methods, authority),
 * the daemon target, and `templates.get` answered by hand so a test decides when each lands.
 */
function templateBridge() {
  type Listener = () => void;
  const connections = new Set<Listener>();
  const targets = new Set<Listener>();
  let connection: Record<string, unknown> = { state: "connecting", methods: [], authority: 1 };
  let target = { identity: { workspaceId: "ws-a", instanceId: "inst-a" }, epoch: 1 };
  const pending: { resolve: (ids: string[]) => void }[] = [];
  const bridge = {
    connection: {
      read: () => connection,
      subscribe: (listener: Listener) => (connections.add(listener), () => connections.delete(listener)),
    },
    daemonConnection: {
      read: () => target,
      subscribe: (listener: Listener) => (targets.add(listener), () => targets.delete(listener)),
    },
    templates: {
      call: () =>
        new Promise((resolve) =>
          pending.push({
            resolve: (ids) =>
              resolve({ ok: true, result: { assets: ids.map((id) => ({ id, key: id })), assignments: [] } }),
          }),
        ),
    },
  };
  const had = Object.getOwnPropertyDescriptor(window, "orrery");
  Object.defineProperty(window, "orrery", { configurable: true, writable: true, value: bridge });
  return {
    pending,
    live(authority = 1, methods = ["templates.get"]) {
      connection = { state: "live", methods, authority };
      connections.forEach((listener) => listener());
    },
    down() {
      connection = { state: "reconnecting", methods: [], authority: connection.authority };
      connections.forEach((listener) => listener());
    },
    retarget(workspaceId: string, epoch: number) {
      target = { identity: { workspaceId, instanceId: `inst-${workspaceId}` }, epoch };
      targets.forEach((listener) => listener());
    },
    restore() {
      if (had) Object.defineProperty(window, "orrery", had);
      else delete (window as { orrery?: unknown }).orrery;
    },
  };
}

describe("the template list (#1413 review)", () => {
  const restores: (() => void)[] = [];
  afterEach(() => {
    cleanup();
    while (restores.length) restores.pop()?.();
  });
  const mount = () => {
    const fake = templateBridge();
    restores.push(() => fake.restore());
    return { fake, hook: renderHook(() => useTemplateIds()) };
  };

  it("reads the catalog when templates.get is advertised after the editor mounted", async () => {
    const { fake, hook } = mount();
    expect(hook.result.current).toBeUndefined();
    expect(fake.pending).toHaveLength(0);
    act(() => fake.live());
    expect(fake.pending).toHaveLength(1);
    await act(async () => fake.pending[0]!.resolve(["sdlc/review", "sdlc/plan"]));
    expect(hook.result.current).toEqual(["sdlc/plan", "sdlc/review"]);
  });

  it("drops the list at once when the daemon stops offering the method", async () => {
    const { fake, hook } = mount();
    act(() => fake.live());
    await act(async () => fake.pending[0]!.resolve(["a"]));
    expect(hook.result.current).toEqual(["a"]);
    act(() => fake.live(1, []));
    expect(hook.result.current).toBeUndefined();
  });

  it("shows nothing after the method is withdrawn and restored at the same target, until the fresh read answers", async () => {
    const { fake, hook } = mount();
    act(() => fake.live());
    await act(async () => fake.pending[0]!.resolve(["before"]));
    expect(hook.result.current).toEqual(["before"]);
    act(() => fake.live(1, []));
    act(() => fake.live());
    expect(hook.result.current).toBeUndefined();
    expect(fake.pending).toHaveLength(2);
    await act(async () => fake.pending[1]!.resolve(["after"]));
    expect(hook.result.current).toEqual(["after"]);
  });

  it("shows nothing after the same daemon drops and reattaches, until the fresh read answers", async () => {
    const { fake, hook } = mount();
    act(() => fake.live());
    await act(async () => fake.pending[0]!.resolve(["before"]));
    act(() => fake.down());
    act(() => fake.live());
    expect(hook.result.current).toBeUndefined();
    await act(async () => fake.pending[1]!.resolve(["after"]));
    expect(hook.result.current).toEqual(["after"]);
  });

  it("clears the old target's ids on a target change and discards its late answer", async () => {
    const { fake, hook } = mount();
    act(() => fake.live());
    await act(async () => fake.pending[0]!.resolve(["old/a"]));
    // A second read for the same target is in flight when the target changes.
    act(() => fake.retarget("ws-a", 2));
    expect(hook.result.current).toBeUndefined();
    expect(fake.pending).toHaveLength(2);
    act(() => fake.retarget("ws-b", 1));
    expect(fake.pending).toHaveLength(3);
    await act(async () => fake.pending[1]!.resolve(["old/late"]));
    expect(hook.result.current).toBeUndefined();
    await act(async () => fake.pending[2]!.resolve(["new/b"]));
    expect(hook.result.current).toEqual(["new/b"]);
  });

  it("reads again when the connection's authority changes, and ignores the answer for the old one", async () => {
    const { fake, hook } = mount();
    act(() => fake.live(1));
    act(() => fake.live(2));
    await act(async () => fake.pending[0]!.resolve(["authority-1"]));
    expect(hook.result.current).toBeUndefined();
    await act(async () => fake.pending[1]!.resolve(["authority-2"]));
    expect(hook.result.current).toEqual(["authority-2"]);
  });
});
