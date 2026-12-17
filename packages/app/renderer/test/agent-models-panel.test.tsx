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
import { AgentsSurface } from "../src/agents/agents-surface.js";
import { AgentModelsPanel } from "../src/agents/agent-models-panel.js";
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

function renderPanel(fromCard = false): void {
  fake = installBridge({
    connection: {
      state: "live",
      since: AS_OF,
      orreryVersion: HELLO.orreryVersion,
      capabilities: HELLO.capabilities,
      methods: [...(HELLO.methods ?? []), "agents.ping", "config.get", "config.set"],
    },
  });
  editableConfig(fake);
  fake.script({ "config.get": () => ({ ok: true, result: CONFIG }) });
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
    ["an empty list", { models: [] }],
    ["an older daemon that sends no list", {}],
  ])("explains %s and keeps saved choices", async (_label, extra) => {
    renderPanel();
    await screen.findByRole("checkbox", { name: /my-manual-model/ });
    fake.script({ "agents.ping": answer(extra) });
    fireEvent.click(refresh());
    await waitFor(() => expect(pings()).toHaveLength(1));
    await waitFor(() => expect(screen.getByRole("status").textContent).toMatch(/model/i));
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
