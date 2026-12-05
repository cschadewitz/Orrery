// @vitest-environment happy-dom
/**
 * Test connection on each agent card (#1361): `agents.ping` through the fake bridge, and the
 * three outcomes a person can get from it — connected, failed (with the existing "Command not
 * found" text when that is why), and not tested because the agent uses secret references —
 * plus the button's presence and its disabled reason when the app is not connected live.
 */
import { afterEach, describe, expect, it } from "vitest";
import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import type { ConnectionSnapshot } from "../../src/bridge.js";
import { AgentsSurface } from "../src/agents/agents-surface.js";
import { changed } from "./fixtures-agents.js";
import { AS_OF, HELLO } from "./fixtures.js";
import { installBridge, harness } from "./harness.js";
import type { FakeBridge } from "./fake-bridge.js";

let fake: FakeBridge;
const teardown: (() => void)[] = [];

const withPing = (state: ConnectionSnapshot["state"] = "live"): ConnectionSnapshot => ({
  state,
  since: AS_OF,
  orreryVersion: HELLO.orreryVersion,
  capabilities: HELLO.capabilities,
  methods: [...(HELLO.methods ?? []), "agents.ping"],
});

function renderAgents(connection: ConnectionSnapshot, state: "live" | "disconnected" = "live"): void {
  fake = installBridge({ connection });
  const h = harness();
  teardown.push(h.dispose);
  const { Providers } = h;
  render(
    <Providers>
      <AgentsSurface connection={state} />
    </Providers>,
  );
}

const card = (id: string): HTMLElement => {
  const found = screen
    .queryAllByRole("article")
    .find((c) => c.querySelector(".orrery-agent__name")?.textContent === id);
  if (!found) throw new Error(`no card for ${id}`);
  return found;
};
const testButton = (id: string): HTMLElement =>
  within(card(id)).getByRole("button", { name: `Test connection to ${id}` });

describe("Test connection on an agent card", () => {
  afterEach(() => {
    cleanup();
    while (teardown.length) teardown.pop()?.();
  });

  it("turns a never-contacted agent's card to ok with a handshake time, without starting a run", async () => {
    renderAgents(withPing());
    await screen.findByText("4 agents on 2 hosts");
    expect(card("codex").textContent).toContain("Not contacted since the daemon started.");

    const release = fake.hold("agents.ping");
    fireEvent.click(testButton("codex"));
    // In progress: the label says so and a second press sends nothing.
    await waitFor(() => expect(testButton("codex").textContent).toBe("Testing…"));
    expect(testButton("codex").getAttribute("aria-disabled")).toBe("true");
    expect(testButton("codex").getAttribute("aria-busy")).toBe("true");
    release();

    await waitFor(() => expect(card("codex").getAttribute("aria-label")).toMatch(/^ok, codex/i));
    const after = card("codex");
    expect(after.textContent).not.toContain("Not contacted since the daemon started.");
    expect(after.textContent).toContain("Last connected");
    expect(after.textContent).toContain("Connected in 90 ms.");
    expect(testButton("codex").textContent).toBe("Test connection");

    const sent = fake.calls.filter((c) => c.method === "agents.ping");
    expect(sent.map((c) => c.params)).toEqual([{ agentId: "codex" }]);
    expect(fake.calls.some((c) => c.method === "runs.start")).toBe(false);
  });

  it("shows the failure, and the existing Command not found text, for an agent whose command is missing", async () => {
    renderAgents(withPing());
    await screen.findByText("4 agents on 2 hosts");
    const error = { code: "AGENT_SPAWN", message: "spawn codex-acp ENOENT" };
    fake.script({
      "agents.ping": () => ({
        ok: true,
        result: {
          agent: changed("codex", { state: "down", consecutiveFailures: 1, commandMissing: true, lastError: error }),
          ok: false,
          error,
          asOf: AS_OF,
        },
      }),
    });

    fireEvent.click(testButton("codex"));
    await waitFor(() => expect(card("codex").textContent).toContain("spawn codex-acp ENOENT"));
    const after = card("codex");
    expect(after.textContent).toContain("Command not found on this host.");
    // With nowhere to open Config (no route table here), the hint stays words (#1369).
    expect(after.textContent).toContain("Check the agent's command in Settings.");
    expect(after.textContent).toContain("AGENT_SPAWN");
    // The test's failure is the one the daemon recorded, so it is said once.
    expect(after.querySelectorAll(".orrery-agents__error")).toHaveLength(1);
    expect(after.getAttribute("aria-label")).toMatch(/command not found/);
  });

  it("says why an agent that uses secret references cannot be tested this way", async () => {
    renderAgents(withPing());
    await screen.findByText("4 agents on 2 hosts");
    fake.script({
      "agents.ping": () => ({
        ok: true,
        result: {
          // The daemon leaves the agent's health untouched: nothing was learned about it.
          agent: changed("codex", {}),
          ok: false,
          error: {
            code: "CONFIG_INVALID",
            message:
              "agent 'codex' uses secret references ('openai'), which a ping does not deliver; it is not started",
          },
          asOf: AS_OF,
        },
      }),
    });

    fireEvent.click(testButton("codex"));
    await waitFor(() => expect(card("codex").textContent).toContain("Not tested: this agent uses secret references"));
    const after = card("codex");
    // Not a failure: no error block, and the state is still the honest `unknown`.
    expect(after.querySelector(".orrery-agents__error")).toBeNull();
    expect(after.textContent).not.toContain("CONFIG_INVALID");
    expect(after.getAttribute("aria-label")).toMatch(/^unknown, codex/i);
  });

  it("shows a call that failed before the daemon answered in the card's error block", async () => {
    renderAgents(withPing());
    await screen.findByText("4 agents on 2 hosts");
    fake.fail("agents.ping", { code: "DAEMON_UNAVAILABLE", message: "the daemon closed the connection" });

    fireEvent.click(testButton("codex"));
    await waitFor(() => expect(card("codex").textContent).toContain("the daemon closed the connection"));
    expect(card("codex").textContent).toContain("DAEMON_UNAVAILABLE");
  });

  it("drops a ping that settles after the screen has re-read for a new connection generation", async () => {
    renderAgents(withPing());
    await screen.findByText("4 agents on 2 hosts");

    const release = fake.hold("agents.ping");
    fireEvent.click(testButton("codex"));
    await waitFor(() => expect(testButton("codex").getAttribute("aria-busy")).toBe("true"));

    // Another daemon (or the same one after a reattach): the list is read again, and the old
    // ping's in-flight state goes with the read it belonged to.
    const reads = fake.calls.filter((c) => c.method === "agents.list").length;
    fake.connect({ ...withPing(), generation: 2 });
    await waitFor(() => expect(fake.calls.filter((c) => c.method === "agents.list").length).toBe(reads + 1));
    await screen.findByText("4 agents on 2 hosts");
    expect(testButton("codex").getAttribute("aria-busy")).toBeNull();
    expect(testButton("codex").textContent).toBe("Test connection");

    // The stale answer (ok, from the old daemon) arrives and changes nothing on this card.
    release();
    await new Promise((resolve) => setTimeout(resolve, 0));
    await waitFor(() => expect(fake.calls.filter((c) => c.method === "agents.ping").length).toBe(1));
    const after = card("codex");
    expect(after.getAttribute("aria-label")).toMatch(/^unknown, codex/i);
    expect(after.textContent).toContain("Not contacted since the daemon started.");
    expect(after.textContent).not.toContain("Connected in");
    expect(testButton("codex").getAttribute("aria-busy")).toBeNull();
  });

  it("reports a rejected ping as a failure on the card and clears the in-progress state", async () => {
    renderAgents(withPing());
    await screen.findByText("4 agents on 2 hosts");
    fake.script({
      "agents.ping": () => Promise.reject(new Error("Error invoking remote method 'orrery:agents.ping'")),
    });

    fireEvent.click(testButton("codex"));
    await waitFor(() => expect(card("codex").textContent).toContain("APP_IPC"));
    expect(card("codex").textContent).toContain("The app could not get an answer from the daemon. Try again.");
    expect(card("codex").textContent).not.toContain("Error invoking remote method");
    expect(testButton("codex").textContent).toBe("Test connection");
    expect(testButton("codex").getAttribute("aria-busy")).toBeNull();
  });

  it("shows a retry's failure beside a down agent's earlier error, keeping the daemon's health", async () => {
    renderAgents(withPing());
    await screen.findByText("4 agents on 2 hosts");
    const before = card("sandbox");
    expect(before.textContent).toContain("connection refused");
    expect(before.querySelector("[data-test-error]")).toBeNull();
    fake.script({
      "agents.ping": () => Promise.reject(new Error("Error invoking remote method 'orrery:agents.ping'")),
    });

    fireEvent.click(testButton("sandbox"));
    await waitFor(() => expect(card("sandbox").querySelector("[data-test-error]")).not.toBeNull());
    const after = card("sandbox");
    // The daemon's recorded health is untouched: still down, with its own error.
    expect(after.getAttribute("aria-label")).toMatch(/^down, sandbox/i);
    expect(after.textContent).toContain("ssh: connect to host build-box port 22: connection refused");
    // And the latest test says what happened this time.
    const latest = after.querySelector("[data-test-error]")!;
    expect(latest.textContent).toContain("Test connection failed · APP_IPC");
    expect(latest.textContent).toContain("The app could not get an answer from the daemon. Try again.");
  });

  it("is disabled with the reason when the app is not connected live", async () => {
    renderAgents(withPing("disconnected"), "disconnected");
    await screen.findByText("4 agents on 2 hosts");
    const button = testButton("codex");
    expect(button.getAttribute("aria-disabled")).toBe("true");
    expect(button.getAttribute("title")).toBe("no daemon is answering");
    fireEvent.click(button);
    expect(fake.calls.some((c) => c.method === "agents.ping")).toBe(false);
  });

  it("is absent where the daemon does not list agents.ping", async () => {
    renderAgents({ ...withPing(), methods: HELLO.methods ?? [] });
    await screen.findByText("4 agents on 2 hosts");
    expect(within(card("codex")).queryByRole("button", { name: /Test connection/ })).toBeNull();
    // The other action is still there.
    expect(within(card("codex")).getByRole("button", { name: "Permissions for codex" })).toBeTruthy();
  });
});
