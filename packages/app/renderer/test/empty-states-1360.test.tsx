// @vitest-environment happy-dom
/**
 * The Agents and Workflows empty states (#1360): what a first-run workspace shows before
 * anything is configured. Each names the real file (`orca.config.yaml`), describes a step that
 * works today, and offers one action that opens Config, reachable by keyboard.
 */
import type { JSX } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { AgentsSurface } from "../src/agents/agents-surface.js";
import { WorkflowsSurface } from "../src/workflow/workflows-surface.js";
import { AS_OF } from "./fixtures.js";
import { installBridge, harness } from "./harness.js";
import type { FakeBridge } from "./fake-bridge.js";

let fake: FakeBridge;
const teardown: (() => void)[] = [];

function mount(element: (onOpen: (url: string) => void) => JSX.Element): ReturnType<typeof vi.fn> {
  const h = harness();
  teardown.push(h.dispose);
  const onOpen = vi.fn<(url: string) => void>();
  const { Providers } = h;
  render(<Providers>{element(onOpen)}</Providers>);
  return onOpen;
}

/** The action is a real button: focusable, and pressed with Enter as a click. */
function openConfig(): HTMLElement {
  const action = screen.getByRole("button", { name: "Open Config" });
  action.focus();
  expect(document.activeElement).toBe(action);
  fireEvent.click(action);
  return action;
}

describe("empty states (#1360)", () => {
  beforeEach(() => {
    fake = installBridge();
  });
  afterEach(() => {
    cleanup();
    while (teardown.length) teardown.pop()?.();
  });

  it("Agents names orca.config.yaml and opens Config", async () => {
    fake.script({ "agents.list": () => ({ ok: true, result: { agents: [], claims: [], asOf: AS_OF } }) });
    const onOpen = mount((open) => <AgentsSurface connection="live" onOpen={open} />);
    await screen.findByText("No agents configured");

    const body = screen.getByText(/under agents:/).textContent ?? "";
    expect(body).toBe("Add one under agents: in orca.config.yaml, and it appears here with its host.");
    expect(body).not.toMatch(/\borca\.yaml\b/);

    openConfig();
    expect(onOpen).toHaveBeenCalledWith("orca://config");
  });

  it("Agents draws no action where there is nowhere to open Config", async () => {
    fake.script({ "agents.list": () => ({ ok: true, result: { agents: [], claims: [], asOf: AS_OF } }) });
    mount(() => <AgentsSurface connection="live" />);
    await screen.findByText("No agents configured");
    expect(screen.queryByRole("button", { name: "Open Config" })).toBeNull();
  });

  it("Workflows describes a step that works today and opens Config", async () => {
    fake.script({ "workflows.list": () => ({ ok: true, result: { workflows: [], asOf: AS_OF } }) });
    const onOpen = mount((open) => <WorkflowsSurface connection="live" onOpen={open} />);
    await screen.findByText("No workflows are configured");

    const body = screen.getByText(/workflow file/).textContent ?? "";
    expect(body).toBe(
      "Add a workflow file where the workflows: patterns in orca.config.yaml look (workflows/ by default), then restart the daemon.",
    );
    expect(body).not.toMatch(/\bApply\b/);
    expect(body).not.toMatch(/\borca\.yaml\b/);

    openConfig();
    expect(onOpen).toHaveBeenCalledWith("orca://config");
  });
});
