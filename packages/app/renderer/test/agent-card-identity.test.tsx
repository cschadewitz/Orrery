// @vitest-environment happy-dom
/**
 * #1369: an agent card says what the agent is (display name, kind, default model, command),
 * still renders against a daemon that sends none of it, leads "Command not found" to that
 * agent's entry in Settings, and `orrery://agent/<id>` lands on its card.
 */
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import type { AgentView } from "@orrery/protocol";
import { AgentsSurface } from "../src/agents/agents-surface.js";
import { agentSettingsUrl, resolveRoute } from "../src/route-table.js";
import { AGENTS_LIST } from "./fixtures-agents.js";
import { installBridge, harness } from "./harness.js";
import type { FakeBridge } from "./fake-bridge.js";

let fake: FakeBridge;
const teardown: (() => void)[] = [];

const NAMED: AgentView = {
  id: "claude-main",
  name: "Claude for builds",
  kind: "claude",
  command: "/opt/acp/claude-agent-acp",
  defaultModel: "opus",
  hostId: "local",
  hostType: "local",
  roles: ["build"],
  state: "unknown",
  consecutiveFailures: 0,
};
const MISSING: AgentView = {
  id: "gone",
  kind: "custom",
  command: "/nonexistent/agent",
  hostId: "local",
  hostType: "local",
  roles: [],
  state: "unknown",
  consecutiveFailures: 0,
  commandMissing: true,
};
/** What a daemon before protocol 2.34 sends: no name, kind, command or model. */
const OLD: AgentView = {
  id: "older",
  hostId: "local",
  hostType: "local",
  roles: ["review"],
  state: "unknown",
  consecutiveFailures: 0,
};

function renderAgents(
  props: { onOpen?: (url: string) => void; focus?: { agentId: string } } = {},
  agents: AgentView[] = [NAMED, MISSING, OLD],
) {
  fake.script({ "agents.list": () => ({ ok: true, result: { ...AGENTS_LIST, agents } }) });
  const h = harness();
  teardown.push(h.dispose);
  const { Providers } = h;
  const view = (extra: typeof props) => (
    <Providers>
      <AgentsSurface connection="live" {...props} {...extra} />
    </Providers>
  );
  const result = render(view({}));
  return { rerender: (extra: typeof props) => result.rerender(view(extra)) };
}
const card = (id: string): HTMLElement => document.querySelector<HTMLElement>(`.orrery-agent[data-agent-id="${id}"]`)!;

describe("agent cards (#1369)", () => {
  beforeEach(() => {
    fake = installBridge();
  });
  afterEach(() => {
    cleanup();
    while (teardown.length) teardown.pop()?.();
  });

  it("lead with the display name and say the kind, the id, the default model and the command", async () => {
    renderAgents();
    await waitFor(() => expect(card("claude-main")).toBeTruthy());
    const named = card("claude-main");
    expect(named.querySelector(".orrery-agent__name")?.textContent).toBe("Claude for builds");
    expect(named.querySelector(".orrery-agent__about")?.textContent).toBe("Claude Code · claude-main · model opus");
    expect(named.querySelector(".orrery-agent__command")?.textContent).toBe("/opt/acp/claude-agent-acp");
    expect(named.getAttribute("aria-label")).toBe("unknown, Claude for builds (claude-main), Claude Code");
  });

  it("render the id alone against a daemon that sends none of it", async () => {
    renderAgents();
    await waitFor(() => expect(card("older")).toBeTruthy());
    const older = card("older");
    expect(older.querySelector(".orrery-agent__name")?.textContent).toBe("older");
    expect(older.querySelector(".orrery-agent__about")).toBeNull();
    expect(older.querySelector(".orrery-agent__command")).toBeNull();
    expect(older.getAttribute("aria-label")).toBe("unknown, older");
  });

  it("call a kind this app does not know, or an Object.prototype name, Custom command", async () => {
    const odd = ["constructor", "toString", "__proto__", "hasOwnProperty", "kind-from-a-newer-daemon"];
    renderAgents(
      {},
      odd.map((kind, i) => ({ ...OLD, id: `odd-${i}`, kind })),
    );
    await waitFor(() => expect(card("odd-0")).toBeTruthy());
    odd.forEach((_, i) => {
      expect(card(`odd-${i}`).querySelector(".orrery-agent__about")?.textContent).toBe("Custom command");
      expect(card(`odd-${i}`).getAttribute("aria-label")).toBe(`unknown, odd-${i}, Custom command`);
    });
  });

  it("lead Command not found to that agent's entry in Settings", async () => {
    const opened: string[] = [];
    renderAgents({ onOpen: (url) => opened.push(url) });
    await waitFor(() => expect(card("gone")).toBeTruthy());
    expect(card("gone").textContent).toContain("Command not found on this host.");
    fireEvent.click(screen.getByRole("button", { name: "Check the command of gone in Settings" }));
    expect(opened).toEqual([agentSettingsUrl("gone")]);
    expect(resolveRoute(opened[0]!)).toEqual({ kind: "agent-settings", surface: "config", agentId: "gone" });
  });

  it("land orrery://agent/<id> on its card: focused and selected, and again for a second link", async () => {
    const first = resolveRoute("orrery://agent/older");
    expect(first).toEqual({ kind: "agent", surface: "agents", agentId: "older" });
    const { rerender } = renderAgents({ focus: { agentId: "older" } });
    await waitFor(() => expect(document.activeElement).toBe(card("older")));
    expect(card("older").classList.contains("orrery-agent--selected")).toBe(true);
    expect(card("claude-main").classList.contains("orrery-agent--selected")).toBe(false);

    (document.activeElement as HTMLElement).blur();
    rerender({ focus: { agentId: "older" } });
    await waitFor(() => expect(document.activeElement).toBe(card("older")));

    rerender({ focus: { agentId: "claude-main" } });
    await waitFor(() => expect(document.activeElement).toBe(card("claude-main")));
    expect(card("older").classList.contains("orrery-agent--selected")).toBe(false);
  });
});
