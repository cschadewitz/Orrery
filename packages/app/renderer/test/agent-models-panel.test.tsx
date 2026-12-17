// @vitest-environment happy-dom
/**
 * Refresh models (#2260): the panel asks the agent for its models only when pressed, lists
 * names and IDs, and a refresh that fails, comes back empty or comes from an older daemon
 * explains itself without touching what was saved or typed. Saving goes through
 * `config.set` and names only the agent being edited.
 */
import { parse as parseYaml, stringify as stringifyYaml } from "yaml";
import { afterEach, describe, expect, it } from "vitest";
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import type { ConfigGetResult } from "@orrery/protocol";
import type { GuidedLaunchSnapshot } from "../../src/guided-launch-bridge.js";
import { AgentsSurface } from "../src/agents/agents-surface.js";
import { AgentModelsPanel } from "../src/agents/agent-models-panel.js";
import { GuidedLaunch } from "../src/guided-launch/guided-launch.js";
import { GuidedLaunchController } from "../src/guided-launch/controller.js";
import { launchContext as guidedLaunchContext } from "../src/guided-launch/production-bindings.js";
import { launchDraft, launchPorts } from "./guided-launch-fixtures.js";
import { ConfigProvider } from "../src/config/config-context.js";
import { CONFIG_GET_WITH_FORM as CONFIG_GET, editableConfig } from "./fixtures-config-form.js";
import { AS_OF, HELLO } from "./fixtures.js";
import { AGENTS } from "./fixtures-agents.js";
import { harness, installBridge } from "./harness.js";
import type { FakeBridge } from "./fake-bridge.js";

let fake: FakeBridge;
const teardown: (() => void)[] = [];

const TEXT = `version: 1
agents:
  - id: claude
    command: claude-code
    models:
      - { id: opus, name: Opus }
      - { id: my-manual-model, name: my-manual-model }
    defaultModel: opus
  - id: codex
    command: codex-acp
    models:
      - { id: gpt-keep, name: Keep }
`;

const CONFIG: ConfigGetResult = {
  ...CONFIG_GET,
  config: {
    ...CONFIG_GET.config,
    text: TEXT,
    parsed: {
      version: 1,
      agents: [
        {
          id: "claude",
          command: "claude-code",
          models: [
            { id: "opus", name: "Opus" },
            { id: "my-manual-model", name: "my-manual-model" },
          ],
          defaultModel: "opus",
        },
        { id: "codex", command: "codex-acp", models: [{ id: "gpt-keep", name: "Keep" }] },
      ],
    },
  },
};

const pings = () => fake.calls.filter((c) => c.method === "agents.ping");
const sets = () => fake.calls.filter((c) => c.method === "config.set");

function answer(extra: Record<string, unknown>, ok = true) {
  const agent = AGENTS.find((a) => a.id === "claude") ?? AGENTS[0]!;
  return () => ({
    ok: true as const,
    result: { agent: { ...agent, id: "claude" }, ok, asOf: AS_OF, ...extra },
  });
}

function renderPanel(fromCard = false, config: ConfigGetResult = CONFIG, canApply = false) {
  fake = installBridge({
    connection: {
      state: "live",
      since: AS_OF,
      orreryVersion: HELLO.orreryVersion,
      capabilities: HELLO.capabilities,
      methods: [
        ...(HELLO.methods ?? []),
        "agents.ping",
        "config.get",
        "config.set",
        ...(canApply ? ["config.apply"] : []),
      ],
    },
  });
  editableConfig(fake);
  fake.script({ "config.get": () => ({ ok: true, result: structuredClone(config) }) });
  const h = harness();
  teardown.push(h.dispose);
  const { Providers } = h;
  render(
    <Providers>
      <ConfigProvider>
        {fromCard ? <AgentsSurface connection="live" /> : <AgentModelsPanel agentId="claude" onClose={() => {}} />}
      </ConfigProvider>
    </Providers>,
  );
  return h;
}

const refresh = () => screen.getByRole("button", { name: /refresh models/i });

describe("AgentModelsPanel", () => {
  afterEach(() => {
    cleanup();
    while (teardown.length) teardown.pop()?.();
  });

  it("opens from the agent card and returns focus without starting a session", async () => {
    renderPanel(true);
    const button = await screen.findByRole("button", { name: "Models for codex" });
    button.focus();
    fireEvent.click(button);
    await screen.findByRole("checkbox", { name: /Keep/ });
    expect(screen.queryByRole("checkbox", { name: /Opus/ })).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Close" }));
    expect(document.activeElement).toBe(button);
    expect(pings()).toHaveLength(0);
  });

  it("does not probe the agent on render, and shows saved choices including manual ones", async () => {
    renderPanel();
    await screen.findByRole("checkbox", { name: /my-manual-model/ });
    expect(pings()).toHaveLength(0);
    expect(sets()).toHaveLength(0);
  });

  it("shows refresh feedback without adding a second live region", async () => {
    renderPanel();
    await screen.findByRole("checkbox", { name: /my-manual-model/ });
    fake.script({ "agents.ping": answer({ models: [] }) });
    fireEvent.click(refresh());
    await screen.findByText("The agent offered no models. You can still enter a model ID.");
    const panel = screen.getByRole("region", { name: "Models for claude" });
    expect(panel.querySelector('[role="status"], [aria-live]')).toBeNull();
  });

  it("returns focus to Model ID if an unchecked manual model disappears", async () => {
    renderPanel();
    const saved = await screen.findByRole<HTMLInputElement>("checkbox", { name: /my-manual-model/ });
    const input = screen.getByRole("textbox", { name: "Model ID" });
    fireEvent.change(input, { target: { value: "local-example" } });
    fireEvent.click(screen.getByRole("button", { name: "Add model" }));
    const manual = screen.getByRole("checkbox", { name: "local-example" });
    manual.focus();
    fireEvent.click(manual);
    expect(screen.queryByRole("checkbox", { name: "local-example" })).toBeNull();
    expect(document.activeElement).toBe(input);
    saved.focus();
    fireEvent.click(saved);
    expect(saved.checked).toBe(false);
    expect(document.activeElement).toBe(saved);
    expect(sets()).toHaveLength(0);
  });

  it("asks for models only on request, scoped to this agent, and lists names and IDs", async () => {
    renderPanel();
    await screen.findByRole("checkbox", { name: /my-manual-model/ });
    fake.script({
      "agents.ping": answer({
        models: [
          { id: "sonnet-5", name: "Sonnet Five" },
          { id: "haiku-5", name: "Haiku Five" },
        ],
      }),
    });
    fireEvent.click(refresh());
    await screen.findByText(/Sonnet Five/);
    expect(screen.getByText(/sonnet-5/)).toBeTruthy();
    expect(screen.getByText(/haiku-5/)).toBeTruthy();
    expect(pings().map((c) => c.params)).toEqual([{ agentId: "claude", includeModels: true }]);
    // Refreshing alone writes nothing, and the saved manual entry is still there.
    expect(sets()).toHaveLength(0);
    expect(screen.getByRole("checkbox", { name: /my-manual-model/ })).toBeTruthy();
  });

  it.each([
    ["an empty list", { models: [] }, "The agent offered no models. You can still enter a model ID."],
    ["an older daemon that sends no list", {}, "This daemon does not report models. Enter a model ID manually."],
  ])("explains %s and keeps saved choices", async (_label, extra, message) => {
    renderPanel();
    await screen.findByRole("checkbox", { name: /my-manual-model/ });
    fake.script({ "agents.ping": answer(extra) });
    fireEvent.click(refresh());
    await waitFor(() => expect(pings()).toHaveLength(1));
    await screen.findByText(message);
    expect(screen.getByRole("checkbox", { name: /my-manual-model/ })).toBeTruthy();
    expect(sets()).toHaveLength(0);
  });

  it("clears stale offers after a populated refresh is followed by an empty one", async () => {
    renderPanel();
    await screen.findByRole("checkbox", { name: /my-manual-model/ });
    fake.script({ "agents.ping": answer({ models: [{ id: "new-offer", name: "New offer" }] }) });
    fireEvent.click(refresh());
    await screen.findByRole("checkbox", { name: /New offer/ });
    expect(screen.getByRole("checkbox", { name: /my-manual-model/ })).toBeTruthy();

    fake.script({ "agents.ping": answer({ models: [] }) });
    fireEvent.click(refresh());
    await screen.findByText(/agent offered no models/i);
    expect(screen.queryByRole("checkbox", { name: /New offer/ })).toBeNull();
    expect(screen.getByRole("checkbox", { name: /my-manual-model/ })).toBeTruthy();
    expect(sets()).toHaveLength(0);
  });
  it("explains a failed refresh and keeps saved choices", async () => {
    renderPanel();
    await screen.findByRole("checkbox", { name: /my-manual-model/ });
    fireEvent.change(screen.getByLabelText("Model ID"), { target: { value: "local-id" } });
    fireEvent.click(screen.getByRole("button", { name: "Add model" }));
    fireEvent.change(screen.getByRole("combobox"), { target: { value: "local-id" } });
    fake.script({
      "agents.ping": () => ({
        ok: true,
        result: {
          agent: AGENTS[0]!,
          ok: false,
          error: { code: "AGENT_SPAWN", message: "spawn claude-code ENOENT" },
          asOf: AS_OF,
        },
      }),
    });
    fireEvent.click(refresh());
    await screen.findByText(/spawn claude-code ENOENT/);
    expect(screen.getByRole("checkbox", { name: "local-id" })).toHaveProperty("checked", true);
    expect(screen.getByRole("combobox")).toHaveProperty("value", "local-id");
    expect(screen.getByRole("checkbox", { name: /my-manual-model/ })).toBeTruthy();
    expect(sets()).toHaveLength(0);
  });

  it("enables a discovered model and sets its ID as this agent's default", async () => {
    renderPanel();
    await screen.findByRole("checkbox", { name: /Opus/ });
    fake.script({ "agents.ping": answer({ models: [{ id: "sonnet", name: "Sonnet" }] }) });
    fireEvent.click(refresh());
    fireEvent.click(await screen.findByRole("checkbox", { name: /Sonnet/ }));
    fireEvent.change(screen.getByRole("combobox"), { target: { value: "sonnet" } });
    fireEvent.click(screen.getByRole("button", { name: "Save models" }));
    await waitFor(() =>
      expect(sets()[0]?.params).toMatchObject({
        validateOnly: true,
        edits: [
          {
            kind: "set",
            path: ["agents", 0, "models"],
            value: [
              { id: "opus", name: "Opus" },
              { id: "my-manual-model", name: "my-manual-model" },
              { id: "sonnet", name: "Sonnet" },
            ],
          },
          { kind: "set", path: ["agents", 0, "defaultModel"], value: "sonnet" },
        ],
      }),
    );
  });

  it("saves a discovered default for restart and exposes it to Guided Launch", async () => {
    let configOnDisk = structuredClone(CONFIG);
    const applyCalls: unknown[] = [];
    renderPanel(false, configOnDisk, true);
    await screen.findByRole("checkbox", { name: /Opus/ });
    fake.script({
      "agents.ping": answer({ models: [{ id: "sonnet-5", name: "Sonnet Five" }] }),
      "config.set": (params) => {
        const parsed = parseYaml(params.text ?? configOnDisk.config.text) as {
          agents: { id: string; models?: { id: string; name: string }[]; defaultModel?: string }[];
        };
        for (const edit of params.edits ?? []) {
          const agent = parsed.agents[Number(edit.path[1])];
          if (!agent || edit.path[0] !== "agents") continue;
          if (edit.path[2] === "models" && edit.kind === "set")
            agent.models = edit.value as { id: string; name: string }[];
          if (edit.path[2] === "defaultModel" && edit.kind === "set") agent.defaultModel = edit.value as string;
        }
        const text = params.text ?? stringifyYaml(parsed);
        const document = {
          ...configOnDisk.config,
          text,
          parsed,
          revision: "models-saved",
        };
        if (params.validateOnly)
          return {
            ok: true as const,
            result: { document, written: false, validation: { errors: [] }, asOf: AS_OF },
          };
        const generation = {
          savedRevision: document.revision,
          activeGeneration: "generation-1",
          activeRevision: "generation-1",
          state: "restart-required" as const,
          restartRequired: ["agents"],
        };
        configOnDisk = { ...configOnDisk, config: document, generation };
        return { ok: true as const, result: { document, written: true, generation, asOf: AS_OF } };
      },
    });
    Object.assign(fake.bridge.config, {
      apply: async (params: unknown) => {
        applyCalls.push(params);
        return {
          ok: true as const,
          result: {
            outcome: "restart-required" as const,
            status: configOnDisk.generation!,
            validation: { errors: [] },
          },
        };
      },
    });
    fireEvent.click(refresh());
    fireEvent.click(await screen.findByRole("checkbox", { name: /Sonnet Five/ }));
    expect(screen.getByRole("checkbox", { name: /Sonnet Five/ })).toHaveProperty("checked", true);
    fireEvent.change(screen.getByRole("combobox"), { target: { value: "sonnet-5" } });
    expect(screen.getByRole("combobox")).toHaveProperty("value", "sonnet-5");
    fireEvent.click(screen.getByRole("button", { name: "Save models" }));
    await screen.findByText("Models saved. Restart the daemon from Settings.");
    expect(applyCalls).toHaveLength(1);
    const reopenedConfig = parseYaml(configOnDisk.config.text) as {
      agents: { id: string; command: string; models?: { id: string; name: string }[]; defaultModel?: string }[];
    };
    expect(reopenedConfig.agents[0]).toMatchObject({
      defaultModel: "sonnet-5",
      models: [
        { id: "opus", name: "Opus" },
        { id: "my-manual-model", name: "my-manual-model" },
        { id: "sonnet-5", name: "Sonnet Five" },
      ],
    });
    expect(reopenedConfig.agents[1]).toEqual({
      id: "codex",
      command: "codex-acp",
      models: [{ id: "gpt-keep", name: "Keep" }],
    });

    cleanup();
    while (teardown.length) teardown.pop()?.();
    const restarted = renderPanel(false, configOnDisk, true);
    expect(await screen.findByRole("combobox")).toHaveProperty("value", "sonnet-5");
    expect(await screen.findByRole("checkbox", { name: /Sonnet Five/ })).toHaveProperty("checked", true);
    cleanup();

    const savedAgents = reopenedConfig.agents;
    const activeTarget = {
      workspaceId: "workspace",
      instanceId: "daemon",
      epoch: 1,
    };
    const context = guidedLaunchContext({
      target: activeTarget,
      endpointId: "local",
      principalId: "operator",
      activeGeneration: configOnDisk.generation!.activeGeneration,
      operations: ["operator.admitRun", "operator.submitRequest", "operator.reconcileAdmission"],
      checkout: {
        state: "verified",
        target: activeTarget,
        configGeneration: configOnDisk.generation!.activeGeneration,
        evidenceId: "checkout-1",
        profile: "prepared-local",
        repository: "orrery",
        cwd: "C:/Repos/Orrery",
        branch: "main",
        baseCommit: "base-1",
        asOf: AS_OF,
      },
      workflows: [
        {
          id: "synthetic-work",
          name: "Synthetic work",
          version: "1",
          revision: "revision-1",
          inputSchema: { fields: {} },
        },
      ],
      choices: savedAgents.flatMap((agent) => [
        { id: `${agent.id}-agent`, kind: "agent", agentId: agent.id },
        ...(agent.models ?? []).map((model) => ({
          id: `${agent.id}-${model.id}`,
          kind: "model",
          agentId: agent.id,
          modelId: model.id,
        })),
      ]),
    } satisfies GuidedLaunchSnapshot);
    const ports = launchPorts(context);
    ports.submit.mockResolvedValue({
      state: "accepted",
      admissionId: "admission-request",
      requestId: "request-1",
      runId: "run-1",
    });
    ports.preflight.mockResolvedValue({
      target: context.target,
      workflowId: "synthetic-work",
      workflowVersion: "1",
      expectedWorkflowRevision: "revision-1",
      expectedConfigGeneration: context.activeGeneration,
      rootId: context.roots[0]!.id,
      rootRevision: "checkout-1",
      validation: { ok: true, errors: [], warnings: [] },
      inputSchema: context.workflows[0]!.inputSchema!,
    });
    const controller = new GuidedLaunchController(
      context,
      { ...launchDraft(), mode: "request", rootId: context.roots[0]!.id },
      ports,
    );
    render(
      <restarted.Providers>
        <GuidedLaunch
          controller={controller}
          overrideChoices={context.overrideChoices!}
          onClose={() => {}}
          onConfiguration={() => {}}
          onConnections={() => {}}
        />
      </restarted.Providers>,
    );
    fireEvent.click(screen.getByRole("button", { name: "Model for claude" }));
    expect(screen.getByRole("menuitem", { name: "sonnet-5" })).toBeTruthy();
    fireEvent.click(screen.getByRole("menuitem", { name: "Use configured default" }));
    expect(controller.read().draft.overrides?.model).toBeUndefined();
    fireEvent.click(screen.getByRole("button", { name: "Preview launch" }));
    await waitFor(() => expect(controller.read().phase).toBe("review"));
    fireEvent.click(screen.getByRole("button", { name: "Launch" }));
    await waitFor(() => expect(controller.read().phase).toBe("admitted"));
    const submittedCommand = ports.retain.mock.calls[0]![0].command;
    expect(submittedCommand.mode).toBe("request");
    if (submittedCommand.mode === "request") expect(submittedCommand.params.overrides?.model).toBeUndefined();
  });

  it("saves through config.set naming only this agent, leaving others unchanged", async () => {
    renderPanel();
    await screen.findByRole("checkbox", { name: /my-manual-model/ });
    const expected = parseYaml(TEXT);
    expected.agents[0].models.shift();
    delete expected.agents[0].defaultModel;
    fake.script({
      "config.set": (params) => {
        const text = params.edits ? stringifyYaml(expected) : params.text!;
        return {
          ok: true,
          result: {
            document: { ...CONFIG.config, text, parsed: parseYaml(text) },
            written: !params.validateOnly,
            ...(params.validateOnly ? { validation: { errors: [] } } : {}),
            asOf: AS_OF,
          },
        };
      },
    });
    fireEvent.click(screen.getByRole("checkbox", { name: /Opus/ }));
    fireEvent.click(screen.getByRole("button", { name: /^save/i }));

    await screen.findByText(/Saved, but not applied/);
    const edits = [
      { kind: "set", path: ["agents", 0, "models"], value: [{ id: "my-manual-model", name: "my-manual-model" }] },
      { kind: "remove", path: ["agents", 0, "defaultModel"] },
    ];
    expect(sets()[0]!.params).toMatchObject({ validateOnly: true, edits });
    const writes = sets().filter((c) => !(c.params as { validateOnly?: boolean }).validateOnly);
    expect(writes).toHaveLength(1);
    expect(writes[0]!.params).toMatchObject({ text: stringifyYaml(expected) });
  });
});
