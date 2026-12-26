// @vitest-environment happy-dom
/**
 * The agents on a managed server, in its Machines section (#1236): read through the Agents
 * dialog's own `hostAgents`, only with the `tailnet-hosts` flag on, only for a server Orrery set
 * up, only while it is connected and the surface is open, once per epoch and profile binding.
 * Each agent reads in the Agents card's fields with its state as a word and a glyph; a status
 * that could not be read is `unknown` with the reason, and a reply for another epoch or another
 * binding of the profile is dropped and never shown.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import type {
  DaemonConnectionBridge,
  DaemonTargetSnapshot,
  FleetMachine,
  FleetSnapshot,
  HostAgentView,
  ProfileResult,
  RemoteProfileView,
} from "../../src/daemon-connection.js";
import { MachinesSurface } from "../src/machines/machines-surface.js";
import {
  hostAgentCard,
  hostAgentState,
  managedServer,
  profileBinding,
  reportBelongs,
} from "../src/machines/host-agent-model.js";
import { harness, installBridge, type Harness } from "./harness.js";

const ROOT = "/home/a/.local/share/orrery-server";
const codexEntry = {
  id: "codex",
  name: "Codex",
  command: `${ROOT}/current/runtime/bin/node`,
  args: [`${ROOT}/agents/codex/0.180.0/files/node_modules/@agentclientprotocol/codex-acp/dist/index.js`],
  env: { CODEX_HOME: `${ROOT}/agents/codex/home` },
};
const AGENTS: HostAgentView[] = [
  {
    agent: "claude",
    name: "Claude Code",
    version: "0.2.0",
    installed: true,
    signedIn: "unknown",
    signIn: "yourself",
    entry: {
      ...codexEntry,
      id: "claude",
      name: "Claude Code",
      env: { CLAUDE_CONFIG_DIR: `${ROOT}/agents/claude/home` },
    },
  },
  {
    agent: "codex",
    name: "Codex",
    version: "0.180.0",
    installed: true,
    signedIn: "yes",
    signIn: "device-code",
    entry: codexEntry,
  },
  {
    agent: "copilot",
    name: "GitHub Copilot CLI",
    version: "1.0.0",
    installed: false,
    signedIn: "no",
    signIn: "device-code",
  },
];

const profile = (id: string, over: Partial<RemoteProfileView> = {}): RemoteProfileView => ({
  id,
  name: id[0]!.toUpperCase() + id.slice(1),
  destination: `a@${id}.example`,
  remotePort: 6722,
  hasCredential: true,
  hostKeyPinned: true,
  serverCommand: `${ROOT}/orrery`,
  ...over,
});
const machine = (id: string, over: Partial<FleetMachine> = {}): FleetMachine => ({
  key: `profile:${id}`,
  name: id[0]!.toUpperCase() + id.slice(1),
  detail: `ssh a@${id}.example`,
  focused: false,
  watched: true,
  state: "live",
  request: { profile: id },
  work: { runs: [], activeTotal: 0, inputs: [], waiting: 0, asOf: "2026-12-01T00:00:00.000Z" },
  ...over,
});

let h: Harness;
const teardown: (() => void)[] = [];
let profiles: RemoteProfileView[];
let snapshot: FleetSnapshot;
let target: DaemonTargetSnapshot;
let targetListeners: Set<(t: DaemonTargetSnapshot) => void>;
let pending: { id: string; resolve: (r: ProfileResult<HostAgentView[]>) => void }[];
let hostAgents: ReturnType<typeof vi.fn<(id: string) => Promise<ProfileResult<HostAgentView[]>>>>;
let connection: DaemonConnectionBridge;

function install({ flag = true }: { flag?: boolean } = {}) {
  hostAgents = vi.fn(
    (id: string) =>
      new Promise<ProfileResult<HostAgentView[]>>((resolve) => {
        pending.push({ id, resolve });
      }),
  );
  connection = {
    read: () => target,
    subscribe: (listener) => {
      targetListeners.add(listener);
      return () => targetListeners.delete(listener);
    },
    show: vi.fn(),
    onShow: () => () => {},
    cancel: vi.fn(),
    activate: vi.fn(),
    connect: vi.fn(async () => ({ ok: true as const })),
    profiles: {
      list: vi.fn(async () => profiles),
      save: vi.fn(),
      remove: vi.fn(),
      importCredential: vi.fn(),
      forgetHostKey: vi.fn(),
      useAutomaticSignIn: vi.fn(),
      ...(flag ? { hostAgents } : {}),
    },
    fleet: {
      read: () => snapshot,
      subscribe: () => () => {},
      watch: vi.fn(async () => ({ ok: true as const, value: null })),
    },
  };
  (window.orrery as { daemonConnection?: DaemonConnectionBridge }).daemonConnection = connection;
}

beforeEach(() => {
  const fake = installBridge();
  teardown.push(fake.install());
  profiles = [profile("alpha")];
  snapshot = { machines: [machine("alpha")] };
  target = { epoch: 1, url: "http://127.0.0.1:1", source: "bundled", environmentOverride: false };
  targetListeners = new Set();
  pending = [];
  h = harness();
});
afterEach(async () => {
  // Every read answered, so the per-profile queue is clear for the next test.
  for (const read of pending.splice(0)) read.resolve({ ok: false, message: "done" });
  await act(async () => {});
  cleanup();
  h.dispose();
  while (teardown.length) teardown.pop()?.();
});

async function renderSurface() {
  render(
    <h.Providers>
      <MachinesSurface onOpenRun={vi.fn()} onOpenInput={vi.fn()} />
    </h.Providers>,
  );
  await act(async () => {});
}
/** Answer the oldest read still waiting. */
async function answer(result: ProfileResult<HostAgentView[]>) {
  const read = pending.shift();
  expect(read).toBeDefined();
  await act(async () => {
    read!.resolve(result);
  });
  await act(async () => {});
}
const group = (name: string) => screen.getByRole("group", { name: `Agents on ${name}` });

describe("agents on a managed server, in Machines", () => {
  it("shows each agent in the card's fields, with its state as a word and a glyph", async () => {
    install();
    await renderSurface();
    expect(hostAgents).toHaveBeenCalledTimes(1);
    expect(hostAgents).toHaveBeenCalledWith("alpha");
    expect(within(group("Alpha")).getByText("Checking its agents…")).toBeTruthy();
    await answer({ ok: true, value: AGENTS });
    const rows = within(group("Alpha")).getAllByRole("listitem");
    expect(rows.map((row) => row.getAttribute("aria-label"))).toEqual([
      "sign-in unknown, Claude Code (claude), Claude Code · claude · version 0.2.0",
      "signed in, Codex (codex), Codex · codex · version 0.180.0",
      "not installed, GitHub Copilot CLI (copilot), GitHub Copilot CLI · copilot",
    ]);
    // The word and the glyph, never colour alone.
    expect(rows[1]!.querySelector(".orrery-chip__glyph")?.textContent).toBe("✓");
    expect(within(rows[1]!).getByText("signed in")).toBeTruthy();
    expect(rows[2]!.querySelector(".orrery-chip__glyph")?.textContent).toBe("⊘");
    // The command, verbatim, once installed; none for one that is not.
    expect(within(rows[1]!).getByText(codexEntry.command)).toBeTruthy();
    expect(rows[2]!.querySelector(".orrery-machine__agent-command")).toBeNull();
    // Claude Code's sign-in is never read, and the section says so.
    expect(within(group("Alpha")).getByText(/Orrery does not read Claude Code.s sign-in/)).toBeTruthy();
    // Not a run status: no StatusChip.
    expect(group("Alpha").querySelector(".orrery-chip--running, .orrery-chip--succeeded")).toBeNull();
  });

  it("says unknown, with the reason, when the status could not be read, and says nothing about any agent", async () => {
    install();
    await renderSurface();
    await answer({ ok: false, message: "Another agent action is running on that machine." });
    const alpha = group("Alpha");
    expect(within(alpha).getByText("unknown")).toBeTruthy();
    expect(
      within(alpha).getByText("Could not read its agents: Another agent action is running on that machine."),
    ).toBeTruthy();
    expect(within(alpha).queryAllByRole("listitem")).toHaveLength(0);
  });

  it("says unknown when the app could not ask at all", async () => {
    install();
    hostAgents.mockImplementationOnce(() => Promise.reject(new Error("ipc gone")));
    await renderSurface();
    await act(async () => {});
    expect(
      within(group("Alpha")).getByText(/Could not read its agents: The app could not ask that machine\./),
    ).toBeTruthy();
  });

  it("reads nothing and shows nothing with the flag off", async () => {
    install({ flag: false });
    await renderSurface();
    expect(screen.queryByRole("group", { name: /Agents on/ })).toBeNull();
    expect(screen.queryByText(/Checking its agents/)).toBeNull();
  });

  it("reads only a server Orrery set up: not a profile trusted on first use, not its own command, not the bundled daemon", async () => {
    profiles = [
      profile("alpha"),
      (({ serverCommand: _none, ...rest }) => rest)(profile("beta")),
      profile("gamma", { serverCommand: "/usr/local/bin/orrery" }),
      profile("delta", { hostKeyPinned: false }),
    ];
    snapshot = {
      machines: [
        machine("bundled", { key: "bundled", name: "This computer", focused: true, watched: false }),
        machine("alpha"),
        machine("beta"),
        machine("gamma"),
        machine("delta"),
      ],
    };
    install();
    await renderSurface();
    expect(hostAgents.mock.calls.map(([id]) => id)).toEqual(["alpha"]);
    expect(screen.getAllByRole("group", { name: /Agents on/ }).map((g) => g.getAttribute("aria-label"))).toEqual([
      "Agents on Alpha",
    ]);
  });

  it("reads a machine only while it is connected, and says why it has not", async () => {
    snapshot = { machines: [machine("alpha", { state: "disconnected" })] };
    install();
    await renderSurface();
    expect(hostAgents).not.toHaveBeenCalled();
    const alpha = group("Alpha");
    expect(within(alpha).getByText("unknown")).toBeTruthy();
    expect(within(alpha).getByText(/Not read: its agents are read while it is connected\./)).toBeTruthy();
    const again = within(alpha).getByRole("button", { name: "Check the agents on Alpha again" });
    expect(again.getAttribute("aria-disabled")).toBe("true");
    expect(again.getAttribute("title")).toBe("Its agents are read while it is connected");
    fireEvent.click(again);
    expect(hostAgents).not.toHaveBeenCalled();
  });

  it("reads once per epoch and binding, with no polling, and again only when asked", async () => {
    install();
    await renderSurface();
    await answer({ ok: true, value: AGENTS });
    // Re-renders and re-listed profiles with the same binding read nothing more.
    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "Watch a machine" }));
    });
    await act(async () => {});
    expect(hostAgents).toHaveBeenCalledTimes(1);
    fireEvent.keyDown(document.activeElement ?? document.body, { key: "Escape" });
    await act(async () => {
      fireEvent.click(within(group("Alpha")).getByRole("button", { name: "Check the agents on Alpha again" }));
    });
    expect(hostAgents).toHaveBeenCalledTimes(2);
    // The last report stays while the check runs, and the button says why it waits.
    const again = within(group("Alpha")).getByRole("button", { name: "Check the agents on Alpha again" });
    expect(again.getAttribute("aria-disabled")).toBe("true");
    expect(again.getAttribute("title")).toBe("Checking its agents");
    expect(within(group("Alpha")).getAllByRole("listitem")).toHaveLength(3);
    await answer({ ok: true, value: AGENTS.map((a) => (a.agent === "codex" ? { ...a, signedIn: "no" as const } : a)) });
    expect(within(group("Alpha")).getByText("not signed in")).toBeTruthy();
  });

  it("stops reading when the surface closes, and a late reply changes nothing", async () => {
    install();
    await renderSurface();
    cleanup();
    await act(async () => {
      pending.shift()!.resolve({ ok: true, value: AGENTS });
    });
    expect(hostAgents).toHaveBeenCalledTimes(1);
    expect(screen.queryByRole("group", { name: /Agents on/ })).toBeNull();
  });

  it("drops a reply that arrives under another epoch, and shows only the new epoch's", async () => {
    install();
    await renderSurface();
    // A new connection before the first read answers.
    await act(async () => {
      target = { ...target, epoch: 2 };
      for (const listener of targetListeners) listener(target);
    });
    await act(async () => {});
    await answer({ ok: true, value: AGENTS });
    expect(within(group("Alpha")).queryAllByRole("listitem")).toHaveLength(0);
    // The new epoch's read, queued behind the first, is the one shown.
    expect(hostAgents).toHaveBeenCalledTimes(2);
    await answer({ ok: false, message: "Read under epoch 2." });
    expect(within(group("Alpha")).getByText(/Read under epoch 2\./)).toBeTruthy();
  });

  it("hides a shown report as soon as the epoch changes", async () => {
    install();
    await renderSurface();
    await answer({ ok: true, value: AGENTS });
    expect(within(group("Alpha")).getAllByRole("listitem")).toHaveLength(3);
    await act(async () => {
      target = { ...target, epoch: 2 };
      for (const listener of targetListeners) listener(target);
    });
    expect(within(group("Alpha")).queryAllByRole("listitem")).toHaveLength(0);
  });

  it("drops a reply when the profile was repointed while it was read, and reads the new binding", async () => {
    install();
    await renderSurface();
    // Edited elsewhere: the same id now points at another machine.
    profiles = [profile("alpha", { destination: "a@other.example" })];
    await answer({ ok: true, value: AGENTS });
    expect(within(group("Alpha")).queryAllByRole("listitem")).toHaveLength(0);
    expect(hostAgents).toHaveBeenCalledTimes(2);
    await answer({ ok: true, value: AGENTS.slice(1, 2) });
    expect(within(group("Alpha")).getAllByRole("listitem")).toHaveLength(1);
  });

  it("lets only the newer of two reads land when their answers come back out of order", async () => {
    install();
    await renderSurface();
    // From here each read's profile list answers only when the test says.
    const lists: ((value: RemoteProfileView[]) => void)[] = [];
    connection.profiles!.list = vi.fn(() => new Promise<RemoteProfileView[]>((resolve) => lists.push(resolve)));
    // A second read of the same profile while the first is in flight.
    await act(async () => {
      target = { ...target, epoch: 2 };
      for (const listener of targetListeners) listener(target);
    });
    // The surface's own listing for the new epoch answers with the profile as it is.
    await act(async () => {
      for (const resolve of lists.splice(0)) resolve([profile("alpha")]);
    });
    await answer({ ok: true, value: AGENTS.slice(0, 1) });
    await answer({ ok: true, value: AGENTS.slice(1, 2) });
    const [older, newer] = lists.splice(0, 2);
    expect(older && newer).toBeTruthy();
    // The newer read's check answers first, and lands.
    await act(async () => {
      newer!([profile("alpha")]);
    });
    expect(
      within(group("Alpha"))
        .getAllByRole("listitem")
        .map((row) => row.getAttribute("aria-label")),
    ).toEqual(["signed in, Codex (codex), Codex · codex · version 0.180.0"]);
    // The older one answers last, with the profile as it was then: neither its profiles nor its
    // report may replace the newer ones.
    await act(async () => {
      older!([profile("alpha", { destination: "a@before.example" })]);
    });
    await act(async () => {});
    expect(
      within(group("Alpha"))
        .getAllByRole("listitem")
        .map((row) => row.getAttribute("aria-label")),
    ).toEqual(["signed in, Codex (codex), Codex · codex · version 0.180.0"]);
    expect(hostAgents).toHaveBeenCalledTimes(2);
    expect(screen.queryByText(/Checking its agents/)).toBeNull();
  });

  it("keeps only the newest profile listing when two answer out of order", async () => {
    install();
    await renderSurface();
    await answer({ ok: true, value: AGENTS.slice(1, 2) });
    const lists: ((value: RemoteProfileView[]) => void)[] = [];
    connection.profiles!.list = vi.fn(() => new Promise<RemoteProfileView[]>((resolve) => lists.push(resolve)));
    // Two listings (the watch menu opened, closed and opened again); the older answers last, with a
    // repointed profile.
    for (let i = 0; i < 3; i++)
      await act(async () => {
        fireEvent.click(screen.getByRole("button", { name: "Watch a machine" }));
      });
    expect(lists.length).toBe(2);
    const [older, newer] = lists.splice(0, 2);
    await act(async () => {
      newer!([profile("alpha")]);
    });
    await act(async () => {
      older!([profile("alpha", { destination: "a@before.example" })]);
    });
    // The report still belongs, and nothing was read again for the older binding.
    expect(within(group("Alpha")).getAllByRole("listitem")).toHaveLength(1);
    expect(hostAgents).toHaveBeenCalledTimes(1);
  });

  it("drops a reply when the profile is no longer a managed server", async () => {
    install();
    await renderSurface();
    profiles = [profile("alpha", { hostKeyPinned: false, hostKeyMissing: true })];
    await answer({ ok: true, value: AGENTS });
    expect(screen.queryByRole("group", { name: /Agents on/ })).toBeNull();
    expect(hostAgents).toHaveBeenCalledTimes(1);
  });
});

describe("host agent words", () => {
  it("never guesses a state", () => {
    const base = AGENTS[1]!;
    expect(hostAgentState(base)).toBe("signed-in");
    expect(hostAgentState({ ...base, signedIn: "no" })).toBe("signed-out");
    expect(hostAgentState({ ...base, signedIn: "unknown" })).toBe("sign-in-unknown");
    expect(hostAgentState({ ...base, installed: false, signedIn: "yes" })).toBe("not-installed");
    expect(hostAgentState({ ...base, problem: "changed since install" })).toBe("not-usable");
  });

  it("gives a changed install its reason and no version or command", () => {
    const card = hostAgentCard({ ...AGENTS[1]!, installed: false, problem: "changed since install" });
    expect(card).toMatchObject({ state: "not-usable", problem: "changed since install", about: "Codex · codex" });
    expect(card.command).toBeUndefined();
  });

  it("knows a managed server only by its pinned key and the managed launcher", () => {
    expect(managedServer(profile("a"))).toBe(true);
    expect(managedServer(profile("a", { hostKeyPinned: false }))).toBe(false);
    expect(managedServer(profile("a", { hostKeyMissing: true }))).toBe(false);
    expect(managedServer(profile("a", { serverCommand: "orrery" }))).toBe(false);
    expect(managedServer(profile("a", { serverCommand: "/home/a/../b/.local/share/orrery-server/orrery" }))).toBe(
      false,
    );
    expect(managedServer(profile("a", { serverCommand: "/home/a/.local/share/orrery-server/orrery --x" }))).toBe(false);
    // A Windows server's, as its server command is written (#2414).
    const windows = "C:/Users/casey/AppData/Local/orrery-server/orrery.cmd";
    expect(managedServer(profile("a", { serverCommand: windows }))).toBe(true);
    for (const other of [
      windows.replace("casey", ".."),
      windows.replace(".cmd", ""),
      windows.slice(2),
      `${windows} --x`,
    ])
      expect(managedServer(profile("a", { serverCommand: other })), other).toBe(false);
  });

  it("binds a report to its epoch and every part of the profile's binding", () => {
    const p = profile("a");
    const report = {
      profileId: "a",
      epoch: 3,
      binding: profileBinding(p),
      at: "",
      result: { ok: true as const, value: [] },
    };
    expect(reportBelongs(report, 3, p)).toBe(true);
    expect(reportBelongs(report, 4, p)).toBe(false);
    expect(reportBelongs(report, 3, undefined)).toBe(false);
    for (const over of [
      { destination: "b@a.example" },
      { sshPort: 2222 },
      { jump: { destination: "j@jump" } },
      { remotePort: 7000 },
      { serverCommand: "/home/b/.local/share/orrery-server/orrery" },
      { tailnet: { node: "n2", name: "a.ts.net" } },
    ])
      expect(reportBelongs(report, 3, profile("a", over))).toBe(false);
  });
});
