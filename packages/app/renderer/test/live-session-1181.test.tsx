// @vitest-environment happy-dom
/**
 * The live session section of a running step (#1144, and #1181 for a Codex session) against the fake preload bridge: when it
 * is offered at all, the diagnostics panel as `runs.liveSession` answers it, and the controls,
 * each a `runs.controlSession` call whose answer is shown and announced. Only `default` and
 * `plan` are ever offered as permission modes, and stopping a task arms first.
 */
import { afterEach, describe, expect, it } from "vitest";
import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import type { LiveSessionView, RunsGetResult, StepView } from "@orrery/protocol";
import { StepDetail } from "../src/step/step-detail.js";
import { AS_OF, HELLO, RUN_DETAILS } from "./fixtures.js";
import { harness } from "./harness.js";
import { fakeBridge, type FakeBridge } from "./fake-bridge.js";

const LIVE_METHODS = ["runs.liveSession", "runs.controlSession"];
const PARENT = RUN_DETAILS["run-parent"]!;
const fan = PARENT.steps.find((s) => s.id === "s-fan")!;
const LIVE_STEP: StepView = {
  ...fan,
  id: "s-live",
  nodeId: "implement",
  nodeType: "agent",
  status: "running",
  agentId: "claude",
  children: [],
  finishedAt: undefined,
};
const DETAIL: RunsGetResult = { ...PARENT, steps: [...PARENT.steps, LIVE_STEP] };

const SESSION: LiveSessionView = {
  stepRunId: "s-live",
  sessionId: "sess_live",
  agentId: "claude",
  kinds: ["model", "permission-mode", "stop-task", "mcp-reconnect", "mcp-enabled"],
  diagnostics: {
    model: "default",
    effort: "high",
    permissionMode: "default",
    permissionModes: ["default", "plan"],
    turnRunning: true,
    models: [
      { value: "default", name: "Default (recommended)" },
      { value: "sonnet", name: "Sonnet" },
    ],
    commands: [{ name: "review", description: "Review a change", argumentHint: "<pr>" }],
    context: {
      totalTokens: 1200,
      maxTokens: 200000,
      percentage: 0.6,
      categories: [{ id: "system_prompt", name: "System prompt", tokens: 800, kind: "used" }],
    },
    mcpServers: [{ name: "tools", status: "connected", tools: 2 }],
    tasks: [{ taskId: "task-1", type: "local_bash", description: "npm test" }],
    unavailable: [],
  },
};

let fake: FakeBridge;
const teardown: (() => void)[] = [];
afterEach(() => {
  cleanup();
  for (const undo of teardown.splice(0)) undo();
});

function mount(options: { methods?: readonly string[]; detail?: RunsGetResult; stepRunId?: string } = {}) {
  fake = fakeBridge({
    connection: {
      state: "live",
      since: AS_OF,
      orreryVersion: HELLO.orreryVersion,
      capabilities: HELLO.capabilities,
      methods: [...(HELLO.methods ?? []), ...(options.methods ?? LIVE_METHODS)],
    },
  });
  teardown.push(fake.install());
  const h = harness();
  teardown.push(h.dispose);
  const { Providers } = h;
  render(
    <Providers>
      <StepDetail detail={options.detail ?? DETAIL} stepRunId={options.stepRunId ?? "s-live"} connection="live" />
    </Providers>,
  );
}

const section = (): HTMLElement => screen.getByRole("region", { name: "Live session" });
const calls = (method: string) => fake.calls.filter((c) => c.method === method);
const answering = (session: LiveSessionView | null = SESSION) => ({
  "runs.liveSession": () => ({ ok: true as const, result: { session, asOf: AS_OF } }),
});

describe("the live session section (#1144, #1181)", () => {
  it("is not offered by a daemon that does not list runs.liveSession", () => {
    mount({ methods: [] });
    expect(screen.queryByRole("region", { name: "Live session" })).toBeNull();
    expect(calls("runs.liveSession")).toHaveLength(0);
  });

  it("is not offered for a step that is not running", () => {
    mount({ stepRunId: PARENT.steps[0]!.id });
    expect(screen.queryByRole("region", { name: "Live session" })).toBeNull();
  });

  it("is absent when the daemon holds no live session for the step", async () => {
    mount();
    fake.script(answering(null));
    await waitFor(() => expect(calls("runs.liveSession").length).toBeGreaterThan(0));
    await waitFor(() => expect(screen.queryByRole("region", { name: "Live session" })).toBeNull());
  });

  it("shows the diagnostics panel as the daemon answers it", async () => {
    mount();
    fake.script(answering());
    await screen.findByText("1,200 of 200,000 tokens (0.6%)");
    const panel = section();
    expect(calls("runs.liveSession")[0]!.params).toEqual({ runId: "run-parent", stepRunId: "s-live" });
    expect(within(panel).getByText("high")).toBeTruthy();
    expect(within(panel).getByText("running")).toBeTruthy();
    expect(within(panel).getByText(/connected, 2.tools/)).toBeTruthy();
    expect(within(panel).getByText("local_bash · task-1")).toBeTruthy();
    expect(within(panel).getByText("/review <pr>")).toBeTruthy();
    expect(within(panel).getByText("800 tokens")).toBeTruthy();
    // Only the two modes Orrery offers.
    const modes = within(panel).getByRole("combobox", { name: "Permission mode" });
    expect([...modes.querySelectorAll("option")].map((o) => o.getAttribute("value"))).toEqual(["default", "plan"]);
  });

  it("names a part the agent did not report", async () => {
    mount();
    fake.script(
      answering({
        ...SESSION,
        diagnostics: { ...SESSION.diagnostics, context: undefined, unavailable: ["context", "commands"] },
      }),
    );
    await screen.findByText("Not reported in time: context usage, commands.");
  });

  it("switches the model and shows the daemon's record", async () => {
    mount();
    fake.script({
      ...answering(),
      "runs.controlSession": () => ({
        ok: true,
        result: { record: "model switched to sonnet (was default)", asOf: AS_OF },
      }),
    });
    const select = await screen.findByRole("combobox", { name: "Model" });
    fireEvent.change(select, { target: { value: "sonnet" } });
    fireEvent.click(within(section()).getByRole("button", { name: "Switch model" }));
    await within(section()).findByText("Model switched to sonnet (was default).");
    expect(calls("runs.controlSession")[0]!.params).toEqual({
      runId: "run-parent",
      stepRunId: "s-live",
      sessionId: "sess_live",
      control: { kind: "model", model: "sonnet" },
    });
  });

  it("sets plan mode, and shows a refusal with the daemon's code", async () => {
    mount();
    fake.script({
      ...answering(),
      "runs.controlSession": () => ({
        ok: false,
        error: { code: "RUN_STATE", message: "the offer is open" },
      }),
    });
    const select = await screen.findByRole("combobox", { name: "Permission mode" });
    fireEvent.change(select, { target: { value: "plan" } });
    fireEvent.click(within(section()).getByRole("button", { name: "Set mode" }));
    await within(section()).findByText("RUN_STATE: the offer is open");
    expect(calls("runs.controlSession")[0]!.params).toMatchObject({
      control: { kind: "permission-mode", mode: "plan" },
    });
  });

  it("arms before it stops a background task", async () => {
    mount();
    fake.script({
      ...answering(),
      "runs.controlSession": () => ({ ok: true, result: { record: "background task task-1 stopped", asOf: AS_OF } }),
    });
    fireEvent.click(
      await within(await screen.findByRole("region", { name: "Live session" })).findByRole("button", {
        name: "Stop task",
      }),
    );
    expect(calls("runs.controlSession")).toHaveLength(0);
    fireEvent.click(within(section()).getByRole("button", { name: "Keep" }));
    expect(within(section()).queryByRole("button", { name: "✕ Confirm stop" })).toBeNull();
    fireEvent.click(within(section()).getByRole("button", { name: "Stop task" }));
    fireEvent.click(within(section()).getByRole("button", { name: "✕ Confirm stop" }));
    await within(section()).findByText("Background task task-1 stopped.");
    expect(calls("runs.controlSession")[0]!.params).toMatchObject({
      control: { kind: "stop-task", taskId: "task-1" },
    });
  });

  it("reconnects and turns off an MCP server", async () => {
    mount();
    fake.script({
      ...answering(),
      "runs.controlSession": (params) => ({
        ok: true,
        result: { record: `did ${params.control.kind}`, asOf: AS_OF },
      }),
    });
    fireEvent.click(
      await within(await screen.findByRole("region", { name: "Live session" })).findByRole("button", {
        name: "Reconnect",
      }),
    );
    await within(section()).findByText("Did mcp-reconnect.");
    fireEvent.click(within(section()).getByRole("button", { name: "Turn off" }));
    await within(section()).findByText("Did mcp-enabled.");
    expect(calls("runs.controlSession").map((c) => c.params)).toMatchObject([
      { control: { kind: "mcp-reconnect", server: "tools" } },
      { control: { kind: "mcp-enabled", server: "tools", enabled: false } },
    ]);
  });

  it("offers no control without runs.controlSession, and still shows the diagnostics", async () => {
    mount({ methods: ["runs.liveSession"] });
    fake.script(answering());
    await screen.findByText("1,200 of 200,000 tokens (0.6%)");
    expect(within(section()).queryByRole("button", { name: "Switch model" })).toBeNull();
    expect(within(section()).queryByRole("button", { name: "Stop task" })).toBeNull();
  });

  describe("on a Codex session (#1181)", () => {
    const CODEX: LiveSessionView = {
      stepRunId: "s-live",
      sessionId: "sess_codex",
      agentId: "codex",
      kinds: ["model", "effort"],
      diagnostics: {
        model: "gpt-5.5",
        effort: "low",
        permissionModes: [],
        turnRunning: false,
        models: [
          { value: "gpt-5.5", name: "GPT-5.5" },
          { value: "gpt-5", name: "GPT-5" },
        ],
        commands: [],
        mcpServers: [{ name: "m", status: "connected", tools: 2 }],
        tasks: [],
        efforts: ["low", "high"],
        hooks: [{ event: "preToolUse", source: "sessionFlags", enabled: true }],
        settingsApply: "next-turn",
        unavailable: [],
      },
    };

    it("shows the model, effort, servers and hooks, says switches apply next turn, and leaves out what Codex has not", async () => {
      mount();
      fake.script(answering(CODEX));
      await screen.findByText("A model or effort switch applies from this step's next turn and ends with the step.");
      const panel = section();
      expect(within(panel).getByText("between turns")).toBeTruthy();
      expect(within(panel).getByText(/connected, 2.tools/)).toBeTruthy();
      expect(within(panel).getByText("preToolUse")).toBeTruthy();
      expect(within(panel).getByText(/from sessionFlags/)).toBeTruthy();
      expect(within(panel).queryByText(/Background tasks/)).toBeNull();
      expect(within(panel).queryByRole("combobox", { name: "Permission mode" })).toBeNull();
      expect(within(panel).queryByText(/tokens/)).toBeNull();
      expect(within(panel).queryByRole("button", { name: "Reconnect" })).toBeNull();
      expect(within(panel).queryByRole("button", { name: /Reload/ })).toBeNull();
      expect(within(panel).queryByRole("button", { name: /Stop task/ })).toBeNull();
    });

    it("lists Codex's background terminals and stops one after a second click (#1652)", async () => {
      const terminals: LiveSessionView = {
        ...CODEX,
        kinds: ["model", "effort", "stop-task"],
        diagnostics: {
          ...CODEX.diagnostics,
          tasks: [{ taskId: "1000", type: "terminal", description: "npm run dev" }],
        },
      };
      mount();
      fake.script({
        ...answering(terminals),
        "runs.controlSession": () => ({ ok: true as const, result: { record: "did stop-task", asOf: AS_OF } }),
      });
      await screen.findByText("terminal · 1000");
      expect(within(section()).getByText("npm run dev")).toBeTruthy();
      fireEvent.click(within(section()).getByRole("button", { name: "Stop task" }));
      expect(calls("runs.controlSession")).toHaveLength(0);
      fireEvent.click(within(section()).getByRole("button", { name: /Confirm stop/ }));
      await waitFor(() => expect(calls("runs.controlSession")).toHaveLength(1));
      expect(calls("runs.controlSession")[0]!.params).toMatchObject({ control: { kind: "stop-task", taskId: "1000" } });
    });

    it("does not say that nothing runs when the agent did not list its tasks (#1652)", async () => {
      mount();
      fake.script(
        answering({
          ...CODEX,
          kinds: ["stop-task"],
          diagnostics: { ...CODEX.diagnostics, tasksUnavailable: true },
        }),
      );
      await screen.findByText("The agent did not say which background tasks are running.");
      expect(within(section()).queryByText("No background task is running.")).toBeNull();
    });

    it("switches the model and the effort", async () => {
      mount();
      fake.script({
        ...answering(CODEX),
        "runs.controlSession": (params: unknown) => ({
          ok: true as const,
          result: { record: `did ${(params as { control: { kind: string } }).control.kind}`, asOf: AS_OF },
        }),
      });
      fireEvent.change(await screen.findByRole("combobox", { name: "Model" }), { target: { value: "gpt-5" } });
      fireEvent.click(within(section()).getByRole("button", { name: "Switch model" }));
      await within(section()).findByText("Did model.");
      fireEvent.change(screen.getByRole("combobox", { name: "Reasoning effort" }), { target: { value: "high" } });
      fireEvent.click(within(section()).getByRole("button", { name: "Switch effort" }));
      await within(section()).findByText("Did effort.");
      expect(calls("runs.controlSession").map((c) => c.params)).toEqual([
        {
          runId: "run-parent",
          stepRunId: "s-live",
          sessionId: "sess_codex",
          control: { kind: "model", model: "gpt-5" },
        },
        {
          runId: "run-parent",
          stepRunId: "s-live",
          sessionId: "sess_codex",
          control: { kind: "effort", effort: "high" },
        },
      ]);
    });

    it("sends a person's guidance (#1174), shows where it went, and empties the box", async () => {
      mount();
      fake.script({
        ...answering({
          ...CODEX,
          kinds: ["model", "effort", "steer"],
          diagnostics: { ...CODEX.diagnostics, turnRunning: true },
        }),
        "runs.controlSession": () => ({
          ok: true as const,
          result: { record: "guidance sent into the running turn", asOf: AS_OF },
        }),
      });
      const box = await screen.findByRole<HTMLTextAreaElement>("textbox", { name: "Guidance" });
      const send = within(section()).getByRole("button", { name: "Send guidance" });
      expect(send.getAttribute("aria-disabled")).toBe("true");
      expect(within(section()).getByText("Goes into the running turn.")).toBeTruthy();
      fireEvent.change(box, { target: { value: "  check the failing test first " } });
      fireEvent.click(send);
      await within(section()).findByText("Guidance sent into the running turn.");
      expect(calls("runs.controlSession").map((c) => c.params)).toEqual([
        {
          runId: "run-parent",
          stepRunId: "s-live",
          sessionId: "sess_codex",
          control: { kind: "steer", text: "check the failing test first" },
        },
      ]);
      await waitFor(() => expect(box.value).toBe(""));
    });

    it("offers no guidance box when the session does not take guidance, and refuses guidance too long to send", async () => {
      mount();
      fake.script(answering({ ...CODEX, kinds: ["model", "effort", "steer"] }));
      const box = await screen.findByRole("textbox", { name: "Guidance" });
      expect(within(section()).getByText("Goes first in the step's next prompt.")).toBeTruthy();
      fireEvent.change(box, { target: { value: "é".repeat(8193) } });
      expect(await within(section()).findByText(/Too long: guidance is at most 16,384 bytes/)).toBeTruthy();
      expect(within(section()).getByRole("button", { name: "Send guidance" }).getAttribute("aria-disabled")).toBe(
        "true",
      );
      cleanup();
      mount();
      fake.script(answering(CODEX));
      await screen.findByRole("combobox", { name: "Model" });
      expect(screen.queryByRole("textbox", { name: "Guidance" })).toBeNull();
    });
  });
});
