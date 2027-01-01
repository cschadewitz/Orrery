import { describe, expect, it, vi } from "vitest";
import { parseOrreryConfig, parseWorkflow, parsePromptTemplate } from "@orrery/core";
import { AgentRegistry } from "@orrery/agents";
import { InMemoryWorkflowVersionStore } from "@orrery/store";
import {
  ConfigurationGenerations,
  restartRequired,
  type GenerationSnapshot,
  type GenerationAssets,
  type GenerationMaterial,
} from "../src/configuration-generation.js";
import { configuredGenerationSecrets, launchProvenance } from "../src/configuration-provenance.js";

const definition = (version = "1", prompt = "initial") =>
  parseWorkflow(`
id: flow
name: Flow
version: '${version}'
start: start
nodes:
  start: {type: start}
  agent: {type: agent, agent: {role: builder}, prompt: '${prompt}'}
  done: {type: end}
edges:
  - {from: start, to: agent}
  - {from: agent, to: done}
`);
const config = () =>
  parseOrreryConfig({
    agents: [
      { id: "a", command: "test", roles: ["builder"], env: { TOKEN: "credential-canary" }, defaultModel: "first" },
      { id: "b", command: "test", defaultModel: "second" },
    ],
    roles: { builder: "a" },
    program: { workflow: "flow", itemWorkflow: "flow" },
  });
async function fixture(agents?: AgentRegistry, runtimeFingerprint?: string) {
  const records = new Map<string, GenerationSnapshot>();
  const workflows = new InMemoryWorkflowVersionStore();
  let assets: GenerationAssets = {
    workflows: [definition()],
    templates: [],
    ...(agents ? { agents } : {}),
    ...(runtimeFingerprint ? { runtimeFingerprint } : {}),
  };
  const calls: { options: unknown; generation: GenerationMaterial }[] = [];
  const writes = vi.fn(async (id: string, value: GenerationSnapshot) => {
    records.set(id, structuredClone(value));
  });
  const options: ConstructorParameters<typeof ConfigurationGenerations>[0] = {
    store: { getGeneration: async (id) => structuredClone(records.get(id)), putGeneration: writes },
    workflows,
    loadAssets: async () => assets,
    admission: {
      validateStartRun: async (options, generation) => {
        calls.push({ options, generation });
      },
      startRun: async (options, generation) => {
        calls.push({ options, generation });
        return "run";
      },
    },
  };
  const generations = new ConfigurationGenerations(options);
  await generations.initialize(config(), "one");
  return {
    generations,
    restart: async (same = false) => {
      const next = new ConfigurationGenerations(options);
      if (same) await next.initialize(config(), "one");
      else await next.initialize({ ...config(), roles: { builder: "b" } }, "two");
      return next;
    },
    records,
    workflows,
    calls,
    writes,
    setAssets: (value: GenerationAssets) => {
      assets = value;
    },
  };
}
const recheck = async () => {};

describe("configuration generations", () => {
  it("attributes only trusted injected Request item-workflow defaults", async () => {
    const { generations, calls } = await fixture();
    const launch = await generations.captureLaunch({ purpose: "request" });
    await launch.validateStartRun({ vars: {} });
    expect(calls.at(-1)?.options).toMatchObject({
      vars: { itemWorkflow: "flow" },
      itemWorkflowSource: "config.program.itemWorkflow",
    });
    await launch.validateStartRun({ vars: { itemWorkflow: "flow" } });
    expect(calls.at(-1)?.options).toMatchObject({ vars: { itemWorkflow: "flow" } });
    expect(calls.at(-1)?.options).not.toHaveProperty("itemWorkflowSource");
    const admitted = calls.length;
    await expect(launch.validateStartRun({ vars: { itemWorkflow: "missing" } })).rejects.toMatchObject({
      code: "WORKFLOW_NOT_FOUND",
    });
    await expect(launch.startRun({ vars: { itemWorkflow: "missing" } })).rejects.toMatchObject({
      code: "WORKFLOW_NOT_FOUND",
    });
    expect(calls).toHaveLength(admitted);
    const direct = await generations.captureLaunch({ purpose: "workflow", workflowId: "flow" });
    await direct.validateStartRun({ vars: { itemWorkflow: "caller" } });
    expect(calls.at(-1)?.options).not.toHaveProperty("itemWorkflowSource");
  });
  it("distinguishes saved, validated, activated and restart-only changes", async () => {
    const { generations, writes } = await fixture();
    const initial = generations.current.snapshot.id;
    const candidate = { ...config(), roles: { builder: "b" } };
    expect(generations.status(candidate, "two")).toMatchObject({ state: "pending", activeGeneration: initial });
    expect((await generations.apply(candidate, "two", initial, true, recheck)).outcome).toBe("validated");
    expect(writes).toHaveBeenCalledTimes(1);
    expect(generations.current.snapshot.id).toBe(initial);
    const applied = await generations.apply(candidate, "two", initial, false, recheck);
    expect(applied).toMatchObject({ outcome: "applied", status: { state: "active", activeRevision: "two" } });
    expect(applied.status.activeGeneration).not.toBe(initial);
    expect((await generations.apply(candidate, "two", applied.status.activeGeneration, false, recheck)).outcome).toBe(
      "unchanged",
    );
    const restart = await generations.apply(
      { ...candidate, storeDir: "elsewhere" },
      "three",
      applied.status.activeGeneration,
      false,
      recheck,
    );
    expect(restart).toMatchObject({ outcome: "restart-required", status: { restartRequired: ["storeDir"] } });
    expect(generations.current.snapshot.id).toBe(applied.status.activeGeneration);
  });
  it("defaults new settings and security/agent transport changes to restart-only", () => {
    expect(
      restartRequired(
        { roles: {}, agents: [], hosts: [] },
        { roles: { builder: "x" }, agents: ["x"], hosts: ["y"], auth: {} },
      ),
    ).toEqual(["agents", "auth", "hosts"]);
  });
  it("rejects unknown fields rather than losing them to schema stripping", async () => {
    const { generations } = await fixture();
    const result = await generations.apply(
      { ...config(), network: { token: "credential-canary" } },
      "two",
      generations.current.snapshot.id,
      false,
      recheck,
    );
    expect(result.outcome).toBe("restart-required");
    expect(JSON.stringify(result)).not.toContain("credential-canary");
  });
  it("keeps generation registries immutable and refuses unknown nested settings", async () => {
    const { generations } = await fixture();
    expect(() => generations.current.workflows.register(definition("2"))).toThrow("immutable");
    expect(() => generations.current.agents.mapRole("builder", "b")).toThrow("immutable");
    expect(() => {
      generations.current.snapshot.config.roles.builder = "b";
    }).toThrow();
    const raw = { ...config(), program: { ...config().program, futureSetting: "credential-canary" } };
    expect(generations.status(raw, "two").restartRequired).toEqual(["program.futureSetting"]);
    const invalid = await generations.apply(
      { ...config(), roles: { builder: "missing" } },
      "two",
      generations.current.snapshot.id,
      false,
      recheck,
    );
    expect(invalid).toMatchObject({ outcome: "invalid", validation: { errors: [{ path: "roles.builder" }] } });
  });
  it("failed validation and same-version collisions leave activation unchanged", async () => {
    const { generations, setAssets } = await fixture();
    const initial = generations.current.snapshot.id;
    expect((await generations.apply({ agents: "credential-canary" }, "bad", initial, false, recheck)).outcome).toBe(
      "invalid",
    );
    setAssets({ workflows: [definition("1", "changed")], templates: [] });
    const result = await generations.apply(config(), "one", initial, false, recheck);
    expect(result.outcome).toBe("invalid");
    expect(JSON.stringify(result)).not.toContain("credential-canary");
    expect(generations.current.snapshot.id).toBe(initial);
  });
  it("captures without writes and keeps both admission callbacks on that generation across apply", async () => {
    const { generations, calls, writes, setAssets } = await fixture();
    const old = await generations.captureLaunch({ purpose: "request" });
    expect(writes).toHaveBeenCalledTimes(1);
    setAssets({ workflows: [definition("2")], templates: [] });
    await generations.apply({ ...config(), roles: { builder: "b" } }, "two", old.generationId, false, recheck);
    await old.validateStartRun({ vars: { input: "x" } });
    await old.startRun({ vars: { input: "x" } });
    const next = await generations.captureLaunch({ purpose: "workflow", workflowId: "flow" });
    await next.startRun({});
    expect(calls.map((call) => call.generation.agents.resolve({ role: "builder" }).agent.id)).toEqual(["a", "a", "b"]);
    expect(calls[0]?.options).toMatchObject({
      workflowId: "flow",
      workflowVersion: "1",
      expectedWorkflowRevision: old.workflow.revision,
    });
    expect(next.workflow.version).toBe("2");
    expect(next.generationId).not.toBe(old.generationId);
  });
  it("refuses stale capture guards and strips attempted runtime substitution", async () => {
    const { generations, calls } = await fixture();
    await expect(
      generations.captureLaunch({ purpose: "workflow", workflowId: "flow", expectedConfigGeneration: "stale" }),
    ).rejects.toMatchObject({ code: "CONFIG_STALE" });
    await expect(
      generations.captureLaunch({ purpose: "workflow", workflowId: "flow", expectedWorkflowRevision: "stale" }),
    ).rejects.toMatchObject({ code: "WORKFLOW_INVALID" });
    await expect(generations.captureLaunch({ purpose: "workflow" })).rejects.toMatchObject({
      code: "WORKFLOW_NOT_FOUND",
    });
    const captured = await generations.captureLaunch({ purpose: "request" });
    const smuggled = { vars: {}, workflowId: "other", inline: { id: "other" } };
    await captured.startRun(smuggled);
    expect(calls[0]?.options).not.toHaveProperty("inline");
    expect(calls[0]?.options).toHaveProperty("workflowId", "flow");
  });
  it("captures Request item-workflow defaults while preserving explicit vars", async () => {
    const { generations, calls, setAssets } = await fixture();
    setAssets({ workflows: [definition(), { ...definition(), id: "caller-choice" }], templates: [] });
    await generations.apply(config(), "registered-choice", generations.current.snapshot.id, false, recheck);
    const captured = await generations.captureLaunch({ purpose: "request" });
    await captured.startRun({});
    await captured.startRun({ vars: { itemWorkflow: "caller-choice" } });
    expect(calls[0]?.options).toMatchObject({ vars: { itemWorkflow: "flow" } });
    expect(calls[1]?.options).toMatchObject({ vars: { itemWorkflow: "caller-choice" } });
  });
  it("two concurrent apply operations have one activation winner", async () => {
    const { generations } = await fixture();
    const id = generations.current.snapshot.id;
    const results = await Promise.allSettled([
      generations.apply(config(), "two", id, false, recheck),
      generations.apply(config(), "three", id, false, recheck),
    ]);
    expect(results.filter((result) => result.status === "fulfilled")).toHaveLength(1);
    expect(results.filter((result) => result.status === "rejected")).toHaveLength(1);
  });
  it("notifies only activation, isolates observers, and includes changed/removed workflows", async () => {
    const { generations, setAssets } = await fixture();
    const notify = vi.fn();
    generations.onChange(() => {
      throw Error("broken observer");
    });
    const detach = generations.onChange(notify);
    const id = generations.current.snapshot.id;
    await generations.apply(config(), "one", id, true, recheck);
    expect(notify).not.toHaveBeenCalled();
    setAssets({ workflows: [definition("2")], templates: [] });
    const applied = await generations.apply(config(), "one", id, false, recheck);
    expect(notify).toHaveBeenCalledWith(applied.status, [{ id: "flow", version: "2" }]);
    const replacement = { ...definition(), id: "replacement" };
    setAssets({ workflows: [replacement], templates: [] });
    await generations.apply(
      { ...config(), program: { ...config().program, workflow: "replacement", itemWorkflow: "replacement" } },
      "one",
      applied.status.activeGeneration,
      false,
      recheck,
    );
    expect(notify).toHaveBeenLastCalledWith(expect.anything(), [
      { id: "replacement", version: "1" },
      { id: "flow", version: "2", removed: true },
    ]);
    detach();
  });
  it("restores admitted material and fails closed on missing generation or workflow pin", async () => {
    const { generations, records, workflows } = await fixture();
    const id = generations.current.snapshot.id;
    const restored = await generations.restore(id);
    expect(restored.agents.resolve({ role: "builder" }).agent.id).toBe("a");
    const snapshot = records.get(id)!;
    records.set(id, { ...snapshot, workflows: [{ id: "missing", version: "1", revision: "missing" }] });
    await expect(generations.restore(id)).rejects.toMatchObject({ code: "RUN_STATE" });
    records.delete(id);
    await expect(generations.restore(id)).rejects.toMatchObject({ code: "RUN_STATE" });
    expect(await workflows.versions("flow")).toEqual([]);
  });
  it("a failed durable write or external edit during apply never replaces active material", async () => {
    const { generations, writes } = await fixture();
    const id = generations.current.snapshot.id;
    writes.mockRejectedValueOnce(Error("disk full"));
    await expect(generations.apply(config(), "two", id, false, recheck)).rejects.toThrow("disk full");
    expect(generations.current.snapshot.id).toBe(id);
    await expect(
      generations.apply(config(), "two", id, false, async () => {
        throw Error("external edit");
      }),
    ).rejects.toThrow("external edit");
    expect(generations.current.snapshot.id).toBe(id);
  });
  it("records resolution sources while withholding credentials and all artifact/input values", async () => {
    const { generations, setAssets } = await fixture();
    const template = parsePromptTemplate("---\nid: pack/prompt\n---\ncredential-canary");
    setAssets({ workflows: [definition("2")], templates: [template] });
    await generations.apply(config(), "two", generations.current.snapshot.id, false, recheck);
    const provenance = launchProvenance(
      generations.current,
      definition(),
      { secret: "credential-canary", artifact: "art_inaccessible" },
      { secret: "credential-canary" },
      { roles: { builder: "b" }, model: "chosen", templatePack: "pack" },
    );
    expect(provenance.selections[0]).toMatchObject({
      agent: { value: "b", source: "run.overrides.roles" },
      model: { value: "chosen", source: "run.overrides.model" },
      host: { value: "local" },
    });
    expect(provenance.inputs).toEqual([
      { name: "secret", source: "caller", value: "[REDACTED]" },
      { name: "artifact", source: "workflow", value: "[REDACTED]" },
    ]);
    expect(JSON.stringify(provenance)).not.toMatch(/credential-canary|art_inaccessible/);
  });
});

it.each(["workflow", "itemWorkflow"] as const)("rejects removal of unchanged program.%s", async (field) => {
  const { generations, setAssets, writes } = await fixture();
  const initial = generations.current;
  const replacement = { ...definition(), id: "replacement" };
  setAssets({ workflows: [replacement], templates: [] });
  const other = field === "workflow" ? "itemWorkflow" : "workflow";
  const candidate = { ...config(), workflows: [], program: { ...config().program, [other]: "replacement" } };
  for (const validateOnly of [true, false]) {
    expect(await generations.apply(candidate, "two", initial.snapshot.id, validateOnly, recheck)).toMatchObject({
      outcome: "invalid",
      validation: { errors: [{ path: `program.${field}` }] },
    });
    expect(generations.current).toBe(initial);
    expect(writes).toHaveBeenCalledTimes(1);
  }
});

describe("a start that names the generation before a restart (#2677)", () => {
  const start = (generations: ConfigurationGenerations, expectedConfigGeneration: string, acrossRestart = true) =>
    generations.captureLaunch({ purpose: "workflow", workflowId: "flow", expectedConfigGeneration, acrossRestart });
  const stale = { code: "CONFIG_STALE" };

  it("is captured from the generation in use when nothing changed", async () => {
    const { generations, restart } = await fixture();
    const before = generations.current.snapshot.id;
    const next = await restart(true);
    expect(next.current.snapshot.id).not.toBe(before);
    expect((await start(next, before)).generationId).toBe(next.current.snapshot.id);
    // Only for a start that says it may be from before a restart: anyone else reads the one in use first.
    await expect(start(next, before, false)).rejects.toMatchObject(stale);
  });

  it("is refused when the configuration, a workflow, a template or the saved file changed", async () => {
    const { generations, restart, setAssets, records } = await fixture();
    const before = generations.current.snapshot.id;
    await expect(start(await restart(), before)).rejects.toMatchObject(stale);
    setAssets({ workflows: [{ ...definition(), version: "2" }], templates: [] });
    await expect(start(await restart(true), before)).rejects.toMatchObject(stale);
    setAssets({ workflows: [definition()], templates: [parsePromptTemplate("---\nid: added\n---\nhello")] });
    await expect(start(await restart(true), before)).rejects.toMatchObject(stale);
    setAssets({ workflows: [definition()], templates: [] });
    records.set(before, { ...records.get(before)!, savedRevision: "edited" });
    await expect(start(await restart(true), before)).rejects.toMatchObject(stale);
    records.delete(before);
    await expect(start(await restart(true), before)).rejects.toMatchObject(stale);
  });

  it("needs the same runtime, as its loader reports it", async () => {
    for (const [first, second, same] of [
      ["sha-a", "sha-a", true],
      ["sha-a", "sha-b", false],
      [undefined, undefined, false],
    ] as const) {
      const agents = AgentRegistry.fromConfig(config());
      const { generations, restart, setAssets } = await fixture(agents, first);
      await generations.apply(config(), "one", generations.current.snapshot.id, false, recheck);
      const before = (await start(generations, generations.current.snapshot.id)).generationId;
      setAssets({
        workflows: [definition()],
        templates: [],
        agents,
        ...(second ? { runtimeFingerprint: second } : {}),
      });
      const next = await restart(true);
      if (same) expect((await start(next, before)).generationId).toBe(next.current.snapshot.id);
      else await expect(start(next, before)).rejects.toMatchObject(stale);
    }
  });
});

it("recovers an original Request admission after restart without weakening fresh capture", async () => {
  const { generations, restart, calls, records } = await fixture();
  const original = await generations.captureLaunch({ purpose: "request" });
  const next = await restart();
  await expect(
    next.captureLaunch({ purpose: "request", expectedConfigGeneration: original.generationId }),
  ).rejects.toMatchObject({ code: "CONFIG_STALE" });
  const recorded = { generationId: original.generationId, workflow: original.workflow, requestId: "req-original" };
  const recovered = await next.restoreLaunch(recorded);
  await recovered.validateStartRun({});
  await recovered.startRun({});
  expect(calls.map((call) => call.generation.agents.resolve({ role: "builder" }).agent.id)).toEqual(["a", "a"]);
  expect(calls[1]?.options).toMatchObject({ requestId: "req-original", workflowVersion: original.workflow.version });
  await expect(recovered.startRun({ requestId: "other" })).rejects.toMatchObject({ code: "RUN_STATE" });
  await expect(
    next.restoreLaunch({ ...recorded, workflow: { ...original.workflow, revision: "corrupt" } }),
  ).rejects.toMatchObject({ code: "WORKFLOW_INVALID" });
  records.delete(original.generationId);
  await expect(next.restoreLaunch(recorded)).rejects.toMatchObject({ code: "RUN_STATE" });
});

it("retains effective registry registrations and refuses restoration by another provider", async () => {
  const agents = AgentRegistry.fromConfig(config());
  agents.mapRole("builder", "b");
  const { generations, restart, records } = await fixture(agents);
  const id = generations.current.snapshot.id;
  agents.mapRole("builder", "a");
  agents.resolve("b").agent.command = "changed-after-capture";
  expect((await generations.restore(id)).agents.resolve({ role: "builder" }).agent).toMatchObject({
    id: "b",
    command: "test",
  });
  expect(generations.current.agents.host("local")).toBe(agents.host("local"));
  const next = await restart();
  await expect(next.restore(id)).rejects.toMatchObject({ code: "RUN_STATE" });
  const saved = records.get(id)!;
  delete saved.effectiveAgents;
  await expect(generations.restore(id)).rejects.toMatchObject({ code: "RUN_STATE" });
});

it("restores plugin-bound material in a later provider only for the same described runtime", async () => {
  const { generations, restart, setAssets } = await fixture(AgentRegistry.fromConfig(config()), "plugins-a");
  const id = generations.current.snapshot.id;
  const later = (runtimeFingerprint?: string, agents = AgentRegistry.fromConfig(config())) => {
    setAssets({
      workflows: [definition()],
      templates: [],
      agents,
      ...(runtimeFingerprint ? { runtimeFingerprint } : {}),
    });
    return restart();
  };
  const same = AgentRegistry.fromConfig(config());
  same.mapRole("builder", "b");
  const restored = await (await later("plugins-a", same)).restore(id);
  // Executable hosts come from the matching boot; recorded specs and roles still win.
  expect(restored.agents.resolve({ role: "builder" }).agent.id).toBe("a");
  expect(restored.agents.host("local")).toBe(same.host("local"));
  await expect((await later("plugins-b")).restore(id)).rejects.toMatchObject({ code: "RUN_STATE" });
  await expect((await later()).restore(id)).rejects.toMatchObject({ code: "RUN_STATE" });
  const extra = AgentRegistry.fromConfig(config());
  const host = Object.create(extra.host("local")) as ReturnType<AgentRegistry["host"]>;
  Object.defineProperty(host, "id", { value: "plugin-host" });
  extra.addHost(host);
  await expect((await later("plugins-a", extra)).restore(id)).rejects.toMatchObject({ code: "RUN_STATE" });
});

it("boots edited unlaunched workflows without reserving versions and retains each frozen catalog", async () => {
  const { generations, workflows, setAssets, restart } = await fixture();
  const original = generations.current.snapshot.id;
  setAssets({ workflows: [definition("1", "edited")], templates: [] });
  const next = await restart();
  expect(await workflows.versions("flow")).toEqual([]);
  expect((await next.restore(original)).workflows.get("flow")).toEqual(definition());
  expect((await next.restore(next.current.snapshot.id)).workflows.get("flow")).toEqual(definition("1", "edited"));
  await expect(next.captureLaunch({ purpose: "workflow", workflowId: "flow" })).resolves.toBeDefined();
  // An actual earlier launch's version pin changes admission, never boot/recovery.
  await workflows.put(definition());
  const again = await restart();
  await expect(again.captureLaunch({ purpose: "workflow", workflowId: "flow" })).rejects.toMatchObject({
    code: "WORKFLOW_INVALID",
  });
  await expect(
    again.captureLaunch({ purpose: "workflow", workflowId: "flow", workflowVersion: "1" }),
  ).resolves.toBeDefined();
  expect((await again.restore(original)).workflows.get("flow")).toEqual(definition());
});

it("restores legacy version-pin snapshots and rejects missing or changed protected definitions", async () => {
  const { generations, records, workflows } = await fixture();
  const id = generations.current.snapshot.id;
  const original = structuredClone(records.get(id)!);
  const legacy = structuredClone(original);
  delete legacy.workflowDefinitions;
  records.set(id, legacy);
  await expect(generations.restore(id)).rejects.toMatchObject({ code: "RUN_STATE" });
  await workflows.put(definition());
  expect((await generations.restore(id)).workflows.get("flow")).toEqual(definition());
  for (const workflowDefinitions of [[], [definition("1", "tampered")], [{ ...definition(), id: "other" }]]) {
    records.set(id, { ...original, workflowDefinitions });
    await expect(generations.restore(id)).rejects.toMatchObject({ code: "RUN_STATE" });
  }
});

it("collects configured credentials without treating transport words and settings as secret literals", async () => {
  const { generations } = await fixture();
  const agents = AgentRegistry.fromConfig(
    parseOrreryConfig({
      agents: [
        {
          id: "worker",
          command: "agent",
          args: ["acp", "--api-key=arg-canary", "--password", "pass-canary", "ghp_1234567890abcdefghij"],
          env: {
            FORCE_COLOR: "1",
            MODE: "mcp",
            API_TOKEN: "env-canary",
            URL: "https://user:url-canary@example.com/?api_key=query-canary",
          },
          mcpServers: [
            {
              name: "tools",
              command: "tool",
              args: [
                "mcp",
                "--auth-token",
                "mcp-arg-canary",
                "Authorization: Bearer bearer-canary",
                "X-Api-Key: header-canary",
              ],
              env: { SECRET: "mcp-env-canary", FORCE_COLOR: "1" },
            },
          ],
        },
      ],
    }),
  );
  const secrets = configuredGenerationSecrets({ ...generations.current, agents });
  expect(secrets).toEqual(
    expect.arrayContaining([
      "arg-canary",
      "pass-canary",
      "ghp_1234567890abcdefghij",
      "env-canary",
      "url-canary",
      "query-canary",
      "mcp-arg-canary",
      "bearer-canary",
      "mcp-env-canary",
    ]),
  );
  expect(secrets).not.toEqual(expect.arrayContaining(["acp"]));
  expect(secrets).not.toEqual(expect.arrayContaining(["mcp"]));
  expect(secrets).not.toEqual(expect.arrayContaining(["1"]));
});

it("does not turn credential metadata or basic prose into needles while preserving actual short credentials", async () => {
  const { generations } = await fixture();
  const agents = AgentRegistry.fromConfig(
    parseOrreryConfig({
      agents: [
        {
          id: "worker",
          command: "agent",
          args: [
            "--no-auth",
            "serve",
            "--token-file",
            "/home/u/x.json",
            "--name",
            "basic worker",
            "--password",
            "tiny",
            "Basic dXNlcjpwYXNz",
            "--api-token",
            "/actual/credential",
          ],
          env: {
            AUTH_MODE: "oauth",
            PASSWORD_PROMPT: "true",
            AUTH_ENABLED: "false",
            TOKEN: "1",
            TOKEN_FILE: "ghp_1234567890abcdefghij",
          },
        },
      ],
    }),
  );
  const secrets = configuredGenerationSecrets({ ...generations.current, agents });
  for (const value of ["serve", "/home/u/x.json", "worker", "oauth", "true", "false"])
    expect(secrets).not.toContain(value);
  for (const value of ["tiny", "1", "/actual/credential", "dXNlcjpwYXNz", "ghp_1234567890abcdefghij"])
    expect(secrets).toContain(value);
});
