// @vitest-environment happy-dom
/**
 * "Connect an agent" on the Agents surface (#1371): the four steps, against the fake bridge and a
 * stand-in for Config's studio (`connect-agent-model.test.ts` covers the studio side).
 *
 * - Gemini CLI, an agent that needs arguments and a path, from the empty state to "ready": the
 *   entry written is the documented profile, the daemon restarts because agents changed, and the
 *   test runs on the new agent;
 * - a command that is not found shows its install command and cannot be saved without saying so;
 * - cancelling writes nothing; a read-only connection says why it cannot save;
 * - a failed test keeps the entry and offers a retry.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import type {
  AgentView,
  AgentsDetectParams,
  AgentsDetectResult,
  AgentsListResult,
  ConfigApplyResult,
  NotificationMessage,
} from "@orrery/protocol";
import type { BridgeResult, ConnectionSnapshot } from "../../src/bridge.js";
import type { AgentCommandLookup } from "../../src/agent-presets.js";
import type { AgentSignInView } from "../../src/daemon-connection.js";
import type { DaemonRestartState } from "../../src/daemon-restart-contract.js";
import type { EditIntent } from "../src/config/structured-form/contracts.js";
import type { EditorSnapshot } from "../src/config/structured-form/editor-session.js";
import type { StudioPort } from "../src/agents/connect-agent-model.js";
import { AgentsSurface } from "../src/agents/agents-surface.js";
import { rememberConnect, takeConnect } from "../src/agents/connect-resume.js";
import { changed } from "./fixtures-agents.js";
import { AS_OF, HELLO } from "./fixtures.js";
import { installBridge, harness } from "./harness.js";
import type { FakeBridge } from "./fake-bridge.js";

/** The studio the panel finds above it: records edits, saves, applies with `applies`. */
const studio = vi.hoisted(() => ({ current: undefined as StudioPort | undefined }));
vi.mock("../src/config/configuration-studio-context.js", () => ({
  useConfigurationStudio: () => studio.current,
}));

interface FakeStudio {
  port: StudioPort;
  edits: EditIntent[][];
  log: string[];
}

function fakeStudio(options: { applies?: ConfigApplyResult["outcome"]; reason?: string } = {}): FakeStudio {
  const edits: EditIntent[][] = [];
  const log: string[] = [];
  let dirty = false;
  let state: EditorSnapshot = { phase: "editing", sequence: 0, edits: [], errors: [], changes: [] };
  const port: StudioPort = {
    get dirty() {
      return dirty;
    },
    get retained() {
      return dirty;
    },
    busy: false,
    mode: "form",
    value: { agents: [] },
    get state() {
      return state;
    },
    reason: () => options.reason,
    editAccess: () => ({ allowed: true }),
    edit: (next) => {
      edits.push([...next]);
      dirty = true;
    },
    validate: async () => {
      log.push("validate");
      state = { ...state, phase: "reviewed" };
    },
    save: async () => {
      log.push("save");
      dirty = false;
      state = { ...state, phase: "saved" };
    },
    apply: async () => {
      log.push("apply");
      state = { ...state, phase: "saved", applyOutcome: options.applies ?? "restart-required" };
    },
    policyChange: () => false,
    discard: () => {
      dirty = false;
      log.push("discard");
    },
    switchMode: () => true,
  };
  return { port, edits, log };
}

/** An `agent.changed` frame, as the daemon pushes it for an agent it has started to list. */
const agentChanged = (agent: AgentView): NotificationMessage => ({
  kind: "notification",
  method: "agent.changed",
  params: { subscriptionId: "sub-1", at: AS_OF, agent },
});

let fake: FakeBridge;
const teardown: (() => void)[] = [];
const live: ConnectionSnapshot = {
  state: "live",
  since: AS_OF,
  orreryVersion: HELLO.orreryVersion,
  capabilities: HELLO.capabilities,
  methods: [...(HELLO.methods ?? []), "agents.ping"],
};
const EMPTY: AgentsListResult = { agents: [], claims: [], asOf: AS_OF };

type Detect = (params: { command: string }) => Promise<BridgeResult<AgentCommandLookup>>;

function mount(
  options: {
    found?: boolean;
    platform?: string;
    restart?: DaemonRestartState["phase"];
    detect?: Detect;
    reconnects?: boolean;
    /** The daemon answers `agents.detect` (#1370) with this for every command. */
    daemon?: AgentsDetectResult["commands"][number]["state"];
    daemonHost?: AgentsDetectResult["host"];
    remote?: boolean;
    targetSource?: "env" | "saved" | "bundled" | "development" | "store";
    environmentOverride?: boolean;
  } = {},
) {
  fake = installBridge({
    platform: options.platform ?? "darwin",
    connection: options.daemon ? { ...live, methods: [...(live.methods ?? []), "agents.detect"] } : live,
  });
  fake.script({ "agents.list": () => ({ ok: true, result: EMPTY }) });
  const detects: string[] = [];
  const restarts: (string | undefined)[] = [];
  let epoch = 1;
  // Main's default local target, plus an SSH profile when this fixture is remote.
  Object.assign(fake.bridge, {
    daemonConnection: {
      read: () => ({
        epoch,
        url: "http://127.0.0.1:6722",
        source: options.targetSource ?? (options.remote ? "saved" : "bundled"),
        environmentOverride: options.environmentOverride ?? false,
        ...(options.remote ? { profile: { id: "remote", name: "Remote", destination: "daemon" } } : {}),
      }),
    },
  });
  const daemonDetects: unknown[] = [];
  if (options.daemon) {
    const state = options.daemon;
    Object.assign(fake.bridge.agents, {
      detect: async (params: AgentsDetectParams = {}): Promise<BridgeResult<AgentsDetectResult>> => {
        daemonDetects.push(params);
        return {
          ok: true,
          result: {
            host: options.daemonHost ?? { platform: "linux", arch: "arm64" },
            commands: (params.presets ?? []).map((preset) => ({ preset, state })),
            asOf: AS_OF,
          },
        };
      },
    });
  }
  Object.assign(fake.bridge, {
    agentConnect: {
      detect: async ({ command }: { command: string }): Promise<BridgeResult<AgentCommandLookup>> => {
        detects.push(command);
        return options.detect
          ? options.detect({ command })
          : {
              ok: true,
              result:
                options.found === false ? { state: "missing" } : { state: "found", path: `/usr/local/bin/${command}` },
            };
      },
    },
    daemonRestart: {
      read: (): DaemonRestartState => ({ phase: "ready" }),
      restart: async (confirmation?: string) => {
        restarts.push(confirmation);
        if (options.reconnects) epoch += 1;
        // The restarted daemon lists the new agent; the app is not remounted in this test.
        fake.notify(agentChanged(changed("gemini", { state: "unknown" })));
        const state: DaemonRestartState = { phase: options.restart ?? "restarted" };
        return { ok: true, result: state };
      },
      dismiss: async () => ({ ok: true, result: { phase: "ready" } }),
      subscribe: () => () => {},
    },
  });
  const h = harness(options.platform ?? "darwin");
  teardown.push(h.dispose);
  render(
    <h.Providers>
      <AgentsSurface connection="live" />
    </h.Providers>,
  );
  return { detects, restarts, daemonDetects };
}

const panel = () => screen.getByRole("complementary", { name: "Connect an agent" });
const open = async () => fireEvent.click((await screen.findAllByRole("button", { name: "Connect an agent" }))[0]!);
const next = () => fireEvent.click(within(panel()).getByRole("button", { name: "Next" }));

describe("Connect an agent", () => {
  beforeEach(() => {
    studio.current = undefined;
  });
  afterEach(() => {
    cleanup();
    while (teardown.length) teardown.pop()?.();
  });

  it("shows pinned Windows setup only when the daemon host is Windows x64", async () => {
    mount({ platform: "win32", daemon: "missing", daemonHost: { platform: "win32", arch: "x64" } });
    await open();
    fireEvent.click(within(panel()).getByRole("radio", { name: /GitHub Copilot CLI/ }));
    next();
    await within(panel()).findByText("Not found where the daemon runs.");
    expect(panel().textContent).toContain("@github/copilot-win32-x64@1.0.114");
    expect(panel().textContent).not.toContain("@github/copilot-linux-x64");
    expect(within(panel()).getByRole("link", { name: "Windows x64 setup guide" }).getAttribute("href")).toContain(
      "copilot-cli.md#windows-x64",
    );
  });

  it.each([
    { platform: "linux", arch: "x64" },
    { platform: "win32", arch: "arm64" },
  ])("uses platform guidance when the agent host is $platform $arch", async ({ platform, arch }) => {
    mount({ platform: "win32", daemon: "missing", daemonHost: { platform, arch } });
    await open();
    fireEvent.click(within(panel()).getByRole("radio", { name: /GitHub Copilot CLI/ }));
    next();
    await within(panel()).findByText("Not found where the daemon runs.");
    expect(panel().textContent).toContain("Install Copilot CLI on the machine where the agent runs.");
    expect(within(panel()).getByRole("link", { name: "Copilot CLI platform guide" }).getAttribute("href")).toContain(
      "docs/agents/copilot-cli.md",
    );
    expect(panel().textContent).not.toContain("@github/copilot-win32-x64@1.0.114");
    expect(panel().textContent).not.toContain("@github/copilot-linux-x64@1.0.114");
  });

  it("formats PowerShell sign-in for a manually selected Windows executable", async () => {
    mount({
      platform: "win32",
      daemon: "missing",
      daemonHost: { platform: "win32", arch: "x64" },
      found: false,
    });
    await open();
    fireEvent.click(within(panel()).getByRole("radio", { name: /GitHub Copilot CLI/ }));
    next();
    await within(panel()).findByText("Not found where the daemon runs.");
    fireEvent.change(within(panel()).getByLabelText(/^Command/), {
      target: {
        value: [
          "C:",
          "Users",
          "Matthew",
          "AppData",
          "Local",
          "orrery-agents",
          "copilot-cli",
          "1.0.114",
          "copilot.exe",
        ].join("\\"),
      },
    });
    fireEvent.click(within(panel()).getByRole("button", { name: /Look for it|Recheck/ }));
    await within(panel()).findByText("Not found on this computer.");
    expect(panel().textContent).toContain("@github/copilot-win32-x64@1.0.114");
    expect(panel().textContent).not.toContain("@github/copilot-linux-x64");
    expect(within(panel()).getByRole("link", { name: "Windows x64 setup guide" }).getAttribute("href")).toContain(
      "copilot-cli.md#windows-x64",
    );
    fireEvent.change(within(panel()).getByLabelText(/^Command/), {
      target: {
        value: [
          "C:",
          "Users",
          "Matthew",
          "AppData",
          "Local",
          "orrery-agents",
          "copilot-cli",
          "1.0.114",
          "node_modules",
          "@github",
          "copilot-win32-x64",
          "copilot.exe",
        ].join("\\\\"),
      },
    });
    fireEvent.change(within(panel()).getByLabelText(/Copilot profile/), {
      target: {
        value: ["C:", "Users", "Matthew", "AppData", "Local", "orrery-agents", "copilot-cli", "profile"].join("\\\\"),
      },
    });
    expect(panel().textContent).toContain("$env:COPILOT_HOME");
    expect(panel().textContent).toContain("--no-auto-update login");
  });

  it("does not treat the daemon's Copilot preset as a custom remote path check", async () => {
    studio.current = fakeStudio().port;
    const { detects, daemonDetects } = mount({
      platform: "win32",
      daemon: "found",
      daemonHost: { platform: "win32", arch: "x64" },
      remote: true,
    });
    await open();
    fireEvent.click(within(panel()).getByRole("radio", { name: /GitHub Copilot CLI/ }));
    next();
    await within(panel()).findByText("Found where the daemon runs.");
    fireEvent.change(within(panel()).getByLabelText(/^Command/), {
      target: { value: "C:\\private\\copilot.exe" },
    });
    fireEvent.click(within(panel()).getByRole("button", { name: /Look for it|Recheck/ }));
    await within(panel()).findByText(
      "Cannot check this custom path on the daemon. Verify it on the machine where the agent runs.",
    );
    expect(panel().textContent).toContain("@github/copilot-win32-x64@1.0.114");
    next();
    next();
    expect(within(panel()).getByRole("checkbox", { name: /Save it anyway/ })).toBeTruthy();
    expect(detects).toEqual([]);
    expect(daemonDetects).toEqual([{ presets: ["copilot"] }, { presets: ["copilot"] }]);
  });

  it.each([
    { targetSource: "saved" as const, environmentOverride: false },
    { targetSource: "env" as const, environmentOverride: true },
  ])("keeps a custom path unverified for a profile-less $targetSource URL", async (target) => {
    studio.current = fakeStudio().port;
    const { detects } = mount({
      platform: "win32",
      detect: async ({ command }) => ({ ok: true, result: { state: "found", path: `C:\\desktop\\${command}` } }),
      ...target,
    });
    await open();
    fireEvent.click(within(panel()).getByRole("radio", { name: /GitHub Copilot CLI/ }));
    next();
    await waitFor(() => expect(detects).toEqual([""]));
    fireEvent.change(within(panel()).getByLabelText(/^Command/), {
      target: { value: "C:\\private\\copilot.exe" },
    });
    fireEvent.click(within(panel()).getByRole("button", { name: /Look for it|Recheck/ }));
    await within(panel()).findByText(
      "Cannot check this custom path on the daemon. Verify it on the machine where the agent runs.",
    );
    expect(detects).toEqual([""]);
    next();
    next();
    expect(
      within(panel()).getByText(
        "This custom path could not be verified on the machine where the agent runs. Save it anyway and verify it there before testing.",
      ),
    ).toBeTruthy();
  });
  it("connects Gemini CLI from the empty state, writing the documented entry, and ends ready", async () => {
    const s = fakeStudio();
    studio.current = s.port;
    const { detects, restarts } = mount();
    const empty = await screen.findByText("No agents configured");
    fireEvent.click(
      within(empty.closest<HTMLElement>(".orrery-state")!).getByRole("button", { name: "Connect an agent" }),
    );

    fireEvent.click(within(panel()).getByRole("radio", { name: /Gemini CLI/ }));
    next();
    await within(panel()).findByText("Found at /usr/local/bin/gemini");
    expect(detects).toEqual(["gemini"]);
    fireEvent.change(within(panel()).getByLabelText(/Gemini home/), {
      target: { value: "/home/me/.local/share/orrery-agents/gemini-home" },
    });
    expect(panel().textContent).toContain("GEMINI_CLI_HOME=/home/me/.local/share/orrery-agents/gemini-home gemini");
    next();
    expect(within(panel()).getByRole("checkbox", { name: "builder" })).toHaveProperty("checked", true);
    next();
    expect(s.edits).toEqual([]);

    fake.script({
      "agents.ping": ({ agentId }) => ({
        ok: true,
        result: { agent: changed(agentId, { state: "ok" }), ok: true, roundTripMs: 120, asOf: AS_OF },
      }),
    });
    fireEvent.click(within(panel()).getByRole("button", { name: "Save and test" }));
    await within(panel()).findByText(/Gemini CLI is connected and ready \(answered in 120 ms\)\./);

    expect(s.edits).toEqual([
      [
        {
          kind: "insert",
          path: ["agents"],
          index: 0,
          value: {
            id: "gemini",
            name: "Gemini CLI",
            command: "gemini",
            args: ["--acp"],
            env: { GEMINI_CLI_HOME: "/home/me/.local/share/orrery-agents/gemini-home" },
            roles: ["builder", "reviewer"],
          },
        },
      ],
    ]);
    expect(s.log).toEqual(["validate", "save", "apply"]);
    expect(restarts).toEqual([undefined]);
    expect(fake.calls.filter((c) => c.method === "agents.ping").map((c) => c.params)).toEqual([{ agentId: "gemini" }]);
  });

  it("looks where the daemon runs when the daemon answers agents.detect, not on this computer (#1370)", async () => {
    studio.current = fakeStudio().port;
    const { detects, daemonDetects } = mount({ daemon: "found" });
    await open();
    next();
    await within(panel()).findByText("Found where the daemon runs.");
    // The daemon is asked by preset, never handed a command or a path.
    expect(daemonDetects).toEqual([{ presets: ["claude"] }]);
    expect(detects).toEqual([]);
    cleanup();
    studio.current = fakeStudio().port;
    mount({ daemon: "missing" });
    await open();
    next();
    await within(panel()).findByText("Not found where the daemon runs.");
    next();
    next();
    expect(panel().textContent).toContain("The command was not found where the daemon runs.");
  });

  it("never hands the daemon a path: an edited command is looked for on this computer and says so (#1370)", async () => {
    studio.current = fakeStudio().port;
    const { detects, daemonDetects } = mount({ daemon: "found" });
    await open();
    next();
    await within(panel()).findByText("Found where the daemon runs.");
    fireEvent.change(within(panel()).getByLabelText(/^Command/), { target: { value: "/opt/claude/claude-agent-acp" } });
    fireEvent.click(within(panel()).getByRole("button", { name: /Look for it|Recheck/ }));
    await within(panel()).findByText("Found at /usr/local/bin//opt/claude/claude-agent-acp");
    expect(detects).toEqual(["/opt/claude/claude-agent-acp"]);
    expect(daemonDetects).toEqual([{ presets: ["claude"] }]);
  });

  it("shows the install command for a command it cannot find, and saves only once told to", async () => {
    studio.current = fakeStudio().port;
    mount({ found: false });
    await open();
    next();
    await within(panel()).findByText("Not found on this computer.");
    expect(panel().textContent).toContain("npm install -g @agentclientprotocol/claude-agent-acp@0.109.1");
    expect(panel().textContent).toContain("Needs Node.js 22 or later with npm");
    expect(panel().textContent).toContain("claude /login");
    next();
    next();
    const save = within(panel()).getByRole("button", { name: "Save and test" });
    expect(save.getAttribute("aria-disabled")).toBe("true");
    expect(save.getAttribute("title")).toMatch(/not found/);
    fireEvent.click(within(panel()).getByRole("checkbox", { name: /Save it anyway/ }));
    expect(within(panel()).getByRole("button", { name: "Save and test" }).getAttribute("aria-disabled")).toBeNull();
  });

  it("says Claude Code is installed when only its adapter is missing on this computer", async () => {
    studio.current = fakeStudio().port;
    const asked: string[] = [];
    mount({
      detect: async ({ command }) => {
        asked.push(command);
        return command === "claude"
          ? { ok: true, result: { state: "found", path: "C:\\Tools\\claude.exe" } }
          : { ok: true, result: { state: "missing" } };
      },
    });
    await open();
    next();
    await within(panel()).findByText("Not found on this computer.");
    await within(panel()).findByText(
      "Claude Code itself is installed here (claude was found). Only its adapter, claude-agent-acp, is missing: install it below.",
    );
    expect(asked).toEqual(["claude-agent-acp", "claude"]);
  });

  it("says Claude Code is missing too when neither is on this computer", async () => {
    studio.current = fakeStudio().port;
    mount({ found: false });
    await open();
    next();
    await within(panel()).findByText(
      "Claude Code (claude) was not found here either. Install it as well as the adapter.",
    );
  });

  it("does not look for Claude Code when the adapter is found on this computer", async () => {
    studio.current = fakeStudio().port;
    const { detects } = mount();
    await open();
    next();
    await within(panel()).findByText("Found at /usr/local/bin/claude-agent-acp");
    await new Promise((resolve) => setTimeout(resolve, 20));
    expect(detects).toEqual(["claude-agent-acp"]);
    expect(panel().textContent).not.toContain("itself is installed here");
  });

  it("gives no install diagnosis for a command the person typed, even with Claude Code found", async () => {
    studio.current = fakeStudio().port;
    const asked: string[] = [];
    mount({
      detect: async ({ command }) => {
        asked.push(command);
        return command === "claude"
          ? { ok: true, result: { state: "found", path: "/usr/bin/claude" } }
          : { ok: true, result: { state: "missing" } };
      },
    });
    await open();
    next();
    await within(panel()).findByText("Not found on this computer.");
    fireEvent.change(within(panel()).getByLabelText(/^Command/), { target: { value: "/opt/claude/claude-agent-acp" } });
    fireEvent.click(within(panel()).getByRole("button", { name: /Look for it|Recheck/ }));
    await waitFor(() => expect(asked).toContain("/opt/claude/claude-agent-acp"));
    await within(panel()).findByText("Not found on this computer.");
    await new Promise((resolve) => setTimeout(resolve, 20));
    expect(asked.slice(asked.indexOf("/opt/claude/claude-agent-acp"))).toEqual(["/opt/claude/claude-agent-acp"]);
    expect(panel().textContent).not.toContain("itself is installed here");
    expect(panel().textContent).not.toContain("was not found here either");
    // The stock install cannot fill a typed path, so it is not offered as the fix for one.
    expect(panel().textContent).not.toContain("npm install -g @agentclientprotocol/claude-agent-acp");
    expect(panel().textContent).toContain(
      "Check that /opt/claude/claude-agent-acp is the right path or wrapper, or put back claude-agent-acp to see how to install the adapter.",
    );
  });

  it("does not look for Claude Code on the daemon's machine", async () => {
    studio.current = fakeStudio().port;
    const { detects } = mount({ daemon: "missing" });
    await open();
    next();
    await within(panel()).findByText("Not found where the daemon runs.");
    await new Promise((resolve) => setTimeout(resolve, 20));
    expect(detects).toEqual([]);
    expect(panel().textContent).not.toContain("itself is installed here");
  });

  it("shows a look-up that fails as a failure, asks once, and tries again only on Recheck", async () => {
    studio.current = fakeStudio().port;
    let calls = 0;
    mount({
      detect: async () => {
        calls++;
        return { ok: false, error: { code: "APP_IPC", message: "The look-up broke." } };
      },
    });
    await open();
    next();
    await within(panel()).findByText("Could not look for it: The look-up broke. Recheck to try again.");
    // Settled on the failure: nothing asks again by itself.
    await new Promise((resolve) => setTimeout(resolve, 50));
    expect(calls).toBe(1);
    fireEvent.click(within(panel()).getByRole("button", { name: "Recheck" }));
    await waitFor(() => expect(calls).toBe(2));
    // A failed look-up says nothing about the command: it does not hold Save back.
    next();
    next();
    expect(within(panel()).queryByRole("checkbox", { name: /Save it anyway/ })).toBeNull();
  });

  it("shows the look-up for the command in the field, never an older one that settled late", async () => {
    studio.current = fakeStudio().port;
    const pending = new Map<string, (result: BridgeResult<AgentCommandLookup>) => void>();
    mount({
      detect: ({ command }) =>
        new Promise((resolve) => {
          pending.set(command, resolve);
        }),
    });
    await open();
    next();
    await waitFor(() => expect(pending.has("claude-agent-acp")).toBe(true));
    fireEvent.change(within(panel()).getByLabelText(/^Command/), { target: { value: "/opt/claude/claude-agent-acp" } });
    fireEvent.click(within(panel()).getByRole("button", { name: /Look for it|Recheck/ }));
    await waitFor(() => expect(pending.has("/opt/claude/claude-agent-acp")).toBe(true));
    // The newer answer first, then the older one late: the line keeps the newer.
    await act(async () => pending.get("/opt/claude/claude-agent-acp")!({ ok: true, result: { state: "missing" } }));
    await act(async () =>
      pending.get("claude-agent-acp")!({ ok: true, result: { state: "found", path: "/usr/bin/claude-agent-acp" } }),
    );
    expect(panel().textContent).toContain("Not found on this computer.");
    expect(panel().textContent).not.toContain("Found at /usr/bin/claude-agent-acp");
  });

  it("drops a look-up still pending when another agent is chosen, and looks for the new one", async () => {
    studio.current = fakeStudio().port;
    const pending = new Map<string, (result: BridgeResult<AgentCommandLookup>) => void>();
    mount({
      detect: ({ command }) =>
        new Promise((resolve) => {
          pending.set(command, resolve);
        }),
    });
    await open();
    next();
    await waitFor(() => expect(pending.has("claude-agent-acp")).toBe(true));
    // Back, choose Codex, and the Claude look-up settles before Install and sign in is back.
    fireEvent.click(within(panel()).getByRole("button", { name: "Back" }));
    fireEvent.click(within(panel()).getByRole("radio", { name: /^Codex/ }));
    await act(async () =>
      pending.get("claude-agent-acp")!({ ok: true, result: { state: "found", path: "/usr/bin/claude-agent-acp" } }),
    );
    next();
    await waitFor(() => expect(pending.has("codex-acp")).toBe(true));
    expect(panel().textContent).not.toContain("Found at /usr/bin/claude-agent-acp");
    await act(async () => pending.get("codex-acp")!({ ok: true, result: { state: "missing" } }));
    expect(panel().textContent).toContain("Not found on this computer.");
  });

  it("writes nothing when cancelled, at any step", async () => {
    const s = fakeStudio();
    studio.current = s.port;
    mount();
    await open();
    next();
    next();
    next();
    fireEvent.click(within(panel()).getByRole("button", { name: "Cancel" }));
    expect(screen.queryByRole("complementary", { name: "Connect an agent" })).toBeNull();
    expect(s.edits).toEqual([]);
    expect(s.log).toEqual([]);
  });

  it("says why it cannot save on a read-only connection", async () => {
    studio.current = fakeStudio({ reason: "This daemon does not offer config.set." }).port;
    mount();
    await open();
    next();
    next();
    next();
    expect(panel().textContent).toContain("Connecting is unavailable: This daemon does not offer config.set.");
    expect(within(panel()).getByRole("button", { name: "Save and test" }).getAttribute("aria-disabled")).toBe("true");
  });

  it("leaves the test to the remount when the restart reconnected, even if its answer comes first", async () => {
    studio.current = fakeStudio().port;
    const { restarts } = mount({ reconnects: true });
    await open();
    next();
    next();
    next();
    fireEvent.click(within(panel()).getByRole("button", { name: "Save and test" }));
    await vi.waitFor(() => expect(restarts).toEqual([undefined]));
    await act(async () => {});
    // The remount has not happened yet in this test: the panel that asked must not take the test.
    expect(fake.calls.filter((c) => c.method === "agents.ping")).toEqual([]);
    expect(takeConnect()).toEqual({ agentId: "claude", label: "Claude Code" });
  });

  it("keeps the entry when the test fails, and retries it", async () => {
    const s = fakeStudio({ applies: "applied" });
    studio.current = s.port;
    mount();
    await open();
    next();
    next();
    next();
    const error = { code: "AGENT_SPAWN", message: "spawn claude-agent-acp ENOENT" };
    fake.script({
      "agents.ping": () => ({
        ok: true,
        result: { agent: changed("claude", { state: "down" }), ok: false, error, asOf: AS_OF },
      }),
    });
    fireEvent.click(within(panel()).getByRole("button", { name: "Save and test" }));
    // An applied change takes effect without a restart: the daemon announces the agent.
    act(() => fake.notify(agentChanged(changed("claude", { state: "unknown" }))));
    await within(panel()).findByText(/Saved, but the test failed: spawn claude-agent-acp ENOENT/);
    expect(s.log).not.toContain("discard");
    fake.script({
      "agents.ping": () => ({ ok: true, result: { agent: changed("claude", { state: "ok" }), ok: true, asOf: AS_OF } }),
    });
    fireEvent.click(within(panel()).getByRole("button", { name: "Retry test" }));
    await within(panel()).findByText("Claude Code is connected and ready.");
    expect(fake.calls.filter((c) => c.method === "agents.ping")).toHaveLength(2);
  });
});

describe("Connect an agent after a daemon restart", () => {
  afterEach(() => {
    cleanup();
    while (teardown.length) teardown.pop()?.();
  });

  it("finishes with the test on the Agents surface the restart remounted", async () => {
    studio.current = undefined;
    rememberConnect({ agentId: "gemini", label: "Gemini CLI" });
    fake = installBridge({
      connection: live,
    });
    fake.script({
      "agents.ping": () => ({
        ok: true,
        result: { agent: changed("gemini", { state: "ok" }), ok: true, roundTripMs: 80, asOf: AS_OF },
      }),
    });
    const h = harness();
    teardown.push(h.dispose);
    render(
      <h.Providers>
        <AgentsSurface connection="live" />
      </h.Providers>,
    );
    await within(panel()).findByText("Gemini CLI is connected and ready (answered in 80 ms).");
    expect(fake.calls.filter((c) => c.method === "agents.ping").map((c) => c.params)).toEqual([{ agentId: "gemini" }]);
    // Taken once: the next mount does not test it again.
    expect(takeConnect()).toBeUndefined();
    // Closed, the panel opens again on a new connect, not on the agent it just tested.
    fireEvent.click(within(panel()).getByRole("button", { name: /^Close$/ }));
    await open();
    expect(within(panel()).getByRole("radio", { name: /Gemini CLI/ })).toBeTruthy();
    expect(fake.calls.filter((c) => c.method === "agents.ping")).toHaveLength(1);
  });
});

describe("Connect an agent: signing in from the app (#1372)", () => {
  afterEach(() => {
    cleanup();
    while (teardown.length) teardown.pop()?.();
  });

  /** The app's sign-in, answered by the test: `finish` settles the waiting call. */
  function signInBridge() {
    const calls: { kind: string; command: string; values: Readonly<Record<string, string>> }[] = [];
    const cancels: string[] = [];
    const opens: [string, string][] = [];
    let prompt: ((view: AgentSignInView) => void) | undefined;
    let finish: (result: BridgeResult<null>) => void = () => {};
    Object.assign(fake.bridge.agentConnect!, {
      signIn: (params: { kind: string; command: string; values: Readonly<Record<string, string>> }) => {
        calls.push(params);
        return new Promise<BridgeResult<null>>((resolve) => (finish = resolve));
      },
      cancelSignIn: async (kind: string) => {
        cancels.push(kind);
        finish({ ok: false, error: { code: "AGENT_SIGN_IN", message: "GitHub Copilot CLI's sign-in was cancelled." } });
        return { ok: true, result: null };
      },
      openSignIn: async (kind: string, attempt: string) => {
        opens.push([kind, attempt]);
        return { ok: true, result: null };
      },
      onSignInPrompt: (listener: (view: AgentSignInView) => void) => {
        prompt = listener;
        return () => {
          if (prompt === listener) prompt = undefined;
        };
      },
    });
    return {
      calls,
      cancels,
      opens,
      prompt: (view: Partial<AgentSignInView>) =>
        act(() => prompt?.({ profileId: "local", agent: "copilot", attempt: "attempt-1", ...view })),
      finish: (result: BridgeResult<null>) => act(async () => finish(result)),
    };
  }

  const COPILOT = "/opt/copilot/copilot";
  const PROFILE = "/home/me/.local/share/orrery-agents/copilot-cli/profile";

  async function toCopilotSignIn() {
    studio.current = fakeStudio().port;
    mount({ detect: async ({ command }) => ({ ok: true, result: { state: "found", path: command } }) });
    const bridge = signInBridge();
    await open();
    fireEvent.click(within(panel()).getByRole("radio", { name: /GitHub Copilot CLI/ }));
    next();
    fireEvent.change(within(panel()).getByLabelText(/^Command/), { target: { value: COPILOT } });
    fireEvent.click(within(panel()).getByRole("button", { name: /Look for it|Recheck/ }));
    await within(panel()).findByText(`Found at ${COPILOT}`);
    fireEvent.change(within(panel()).getByLabelText(/Copilot profile/), { target: { value: PROFILE } });
    return bridge;
  }

  it("shows Copilot's code, opens its page on request, and says when it is signed in", async () => {
    const bridge = await toCopilotSignIn();
    expect(within(panel()).getByText("Or sign in yourself")).toBeTruthy();
    fireEvent.click(within(panel()).getByRole("button", { name: "Sign in to GitHub Copilot CLI" }));
    expect(bridge.calls).toEqual([{ kind: "copilot", command: COPILOT, values: { COPILOT_HOME: PROFILE } }]);
    bridge.prompt({ host: "github.com", code: "WXYZ-1234" });
    expect(within(panel()).getByLabelText("Sign-in code").textContent).toBe("WXYZ-1234");
    expect(within(panel()).getByText("github.com")).toBeTruthy();
    fireEvent.click(within(panel()).getByRole("button", { name: "Open sign-in page" }));
    expect(bridge.opens).toEqual([["copilot", "attempt-1"]]);
    // Another agent's prompt is not this one's.
    bridge.prompt({ agent: "codex", code: "QRST-0000" });
    expect(within(panel()).getByLabelText("Sign-in code").textContent).toBe("WXYZ-1234");
    await bridge.finish({ ok: true, result: null });
    expect(
      within(panel()).getByText("GitHub Copilot CLI is signed in. Save and test checks the connection."),
    ).toBeTruthy();
  });

  it("stops the sign-in on Cancel and on leaving the step, and shows a failure as one", async () => {
    const bridge = await toCopilotSignIn();
    const start = () => within(panel()).getByRole("button", { name: "Sign in to GitHub Copilot CLI" });
    fireEvent.click(start());
    bridge.prompt({ code: "WXYZ-1234" });
    fireEvent.click(within(panel()).getByRole("button", { name: "Cancel sign-in" }));
    expect(bridge.cancels).toEqual(["copilot"]);
    await act(async () => {});
    // The cancelled call's answer is not shown: the step is back where it started.
    expect(start()).toBeTruthy();
    expect(panel().textContent).not.toContain("cancelled");

    fireEvent.click(start());
    await bridge.finish({
      ok: false,
      error: { code: "AGENT_SIGN_IN", message: "GitHub Copilot CLI was not signed in. Try again." },
    });
    expect(within(panel()).getByText("GitHub Copilot CLI was not signed in. Try again.")).toBeTruthy();

    fireEvent.click(within(panel()).getByRole("button", { name: "Try again" }));
    next();
    expect(bridge.cancels).toEqual(["copilot", "copilot"]);
  });

  it("does not start for a profile that could not be saved, and offers nothing where the agent has no such sign-in", async () => {
    studio.current = fakeStudio().port;
    mount();
    signInBridge();
    await open();
    fireEvent.click(within(panel()).getByRole("radio", { name: /GitHub Copilot CLI/ }));
    next();
    const start = within(panel()).getByRole("button", { name: "Sign in to GitHub Copilot CLI" });
    expect(start.getAttribute("aria-disabled")).toBe("true");
    expect(start.getAttribute("title")).toMatch(/absolute path/);
    // Claude Code has no build Orrery verified: the person signs it in.
    fireEvent.click(within(panel()).getByRole("button", { name: "Back" }));
    fireEvent.click(within(panel()).getByRole("radio", { name: /Claude Code/ }));
    next();
    expect(within(panel()).queryByRole("group", { name: /Sign in to/ })).toBeNull();
    expect(within(panel()).getByText("Then sign in yourself")).toBeTruthy();
  });

  it("signs Codex in with its own executable and home, and says it needs both first", async () => {
    studio.current = fakeStudio().port;
    mount({ detect: async ({ command }) => ({ ok: true, result: { state: "found", path: command } }) });
    const bridge = signInBridge();
    await open();
    fireEvent.click(within(panel()).getByRole("radio", { name: /^Codex/ }));
    next();
    const start = () => within(panel()).getByRole("button", { name: "Sign in to Codex" });
    // Optional for the launch, needed to sign in from the app: the button says why it waits.
    expect(start().getAttribute("aria-disabled")).toBe("true");
    expect(
      within(panel()).getByText(
        "Codex home is needed to sign in from the app. Codex executable is needed to sign in from the app.",
      ),
    ).toBeTruthy();
    expect(within(panel()).getByText("codex login")).toBeTruthy();
    const CODEX = "/opt/codex/vendor/x86_64-unknown-linux-musl/bin/codex";
    const HOME = "/home/me/.local/share/orrery-agents/codex-home";
    fireEvent.change(within(panel()).getByLabelText(/Codex executable/), { target: { value: CODEX } });
    fireEvent.change(within(panel()).getByLabelText(/Codex home/), { target: { value: HOME } });
    // The command to copy signs in to the same home.
    expect(within(panel()).getByText(`CODEX_HOME=${HOME} codex login`)).toBeTruthy();
    expect(within(panel()).getByText("Or sign in yourself")).toBeTruthy();
    fireEvent.click(start());
    expect(bridge.calls).toEqual([
      { kind: "codex", command: "codex-acp", values: { CODEX_PATH: CODEX, CODEX_HOME: HOME } },
    ]);
    bridge.prompt({ agent: "codex", host: "auth.openai.com", code: "ABCD-EFGHI" });
    expect(within(panel()).getByLabelText("Sign-in code").textContent).toBe("ABCD-EFGHI");
    expect(within(panel()).getByText("auth.openai.com")).toBeTruthy();
    await bridge.finish({ ok: true, result: null });
    expect(within(panel()).getByText("Codex is signed in. Save and test checks the connection.")).toBeTruthy();
  });
});
