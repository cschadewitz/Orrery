// @vitest-environment happy-dom
/**
 * Adding a machine from Machines (#1233): the button opens the connection dialog straight into
 * Add a machine, and a setup that ends signed in says what is left, in order, with a way to do
 * each: its agents, its own configuration once connected, and delegation from this workspace.
 */
import { afterEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import type { DaemonConnectionBridge, DaemonTargetSnapshot } from "../../src/daemon-connection.js";
import { ConnectionBoundary } from "../src/daemon-connection/boundary.js";
import { showAddMachine, takeConnectionIntent } from "../src/daemon-connection/intent.js";
import { MachinesSurface } from "../src/machines/machines-surface.js";
import { setUpProfile } from "../src/daemon-connection/profiles.js";
import { launcherCommand } from "@orca/protocol/server-setup";
import { harness, installBridge, stubMatchMedia } from "./harness.js";

afterEach(cleanup);

const target: DaemonTargetSnapshot = {
  epoch: 1,
  url: "http://localhost:6722",
  source: "saved",
  environmentOverride: false,
};
const ROOT = "/home/casey/.local/share/orca-server";
const saved: {
  id: string;
  name: string;
  destination: string;
  remotePort: number;
  hasCredential: boolean;
  hostKeyPinned: boolean;
  sshPort?: number;
  serverCommand?: string;
} = {
  id: "lab",
  name: "Lab",
  destination: "casey@lab",
  remotePort: 6722,
  hasCredential: false,
  hostKeyPinned: false,
};

function setupProfiles(
  signIn: { ok: true } | { ok: false; message: string },
  /** What else happens to the saved profile while it is set up (an inert change for the tests). */
  meanwhile: Partial<typeof saved> = {},
) {
  let views: (typeof saved)[] = [];
  return {
    /** Another profile saved under the same id while the dialog is open. */
    replace: (other: typeof saved) => {
      views = [other];
    },
    list: vi.fn(async () => views),
    save: vi.fn(async () => {
      views = [saved];
      return { ok: true as const, value: saved };
    }),
    remove: vi.fn(),
    importCredential: vi.fn(),
    forgetHostKey: vi.fn(),
    useAutomaticSignIn: vi.fn(),
    inspectServer: vi.fn(async () => ({
      ok: true as const,
      value: {
        inspection: {
          confirmation: "abcd-ef01-2345",
          destination: "casey@lab",
          account: "casey",
          fingerprints: { server: ["ssh-ed25519 SHA256:Q2FzZXlzTGFiS2V5"] },
          firstUse: true,
          version: "0.9.0",
          root: ROOT,
          current: null,
          scope: "install-and-sign-in" as const,
        },
      },
    })),
    setUpServer: vi.fn(async () => {
      // As main does on success: the launcher in the confirmed directory, and no server config.
      views = views.map((view) => ({ ...view, serverCommand: `${ROOT}/orca`, ...meanwhile }));
      return { ok: true as const, value: { setup: { kind: "ready", version: "0.9.0", steps: [] }, signIn } };
    }),
    hostAgents: vi.fn(async () => ({ ok: true as const, value: [] })),
  };
}

function boundaryRig(profiles: ReturnType<typeof setupProfiles>) {
  let open: (() => void) | undefined;
  const bridge: DaemonConnectionBridge = {
    read: () => target,
    subscribe: () => () => {},
    // As main does: show() comes back to this window as onShow.
    show: vi.fn(() => open?.()),
    onShow: (listener) => {
      open = listener;
      return () => {
        open = undefined;
      };
    },
    cancel: vi.fn(),
    activate: vi.fn(),
    connect: vi.fn(async () => ({ ok: true as const })),
    profiles: profiles as never,
  };
  return bridge;
}

async function addLab(bridge: DaemonConnectionBridge) {
  act(() => showAddMachine(bridge));
  const editor = await screen.findByRole("group", { name: "New profile" });
  const inputs = [...editor.querySelectorAll("input")];
  // The dialog opened into the editor, and its first field has focus.
  expect(document.activeElement).toBe(inputs[0]);
  fireEvent.change(inputs[0]!, { target: { value: "Lab" } });
  fireEvent.change(inputs[1]!, { target: { value: "casey@lab" } });
  fireEvent.click(screen.getByText("Save profile"));
  fireEvent.click(within(await screen.findByRole("group", { name: "Confirm server setup" })).getByText("Set up"));
}

it("opens the dialog into Add a machine, and lists what is left once the machine is set up and signed in", async () => {
  stubMatchMedia(1200);
  const h = harness();
  const profiles = setupProfiles({ ok: true });
  const bridge = boundaryRig(profiles);
  render(
    <h.Providers>
      <ConnectionBoundary bridge={bridge}>
        <div />
      </ConnectionBoundary>
    </h.Providers>,
  );
  await addLab(bridge);
  const next = await screen.findByRole("group", { name: "Next steps for Lab" });
  expect([...next.querySelectorAll("li")].map((li) => li.textContent)).toEqual([
    expect.stringMatching(/^Install and sign in the agents/),
    expect.stringMatching(/^Connect to it\. Under Configuration, its pushed repositories and installed agents/),
    expect.stringMatching(/add Lab under Configuration, Remote daemons, then enroll it\.$/),
  ]);
  fireEvent.click(within(next).getByText("Agents"));
  await waitFor(() => expect(profiles.hostAgents).toHaveBeenCalledWith("lab"));
  fireEvent.click(within(next).getByText("Connect to Lab"));
  await waitFor(() => expect(bridge.connect).toHaveBeenCalledWith({ profile: "lab" }));
  h.dispose();
});

it("puts focus back on the profiles when the next steps are done", async () => {
  stubMatchMedia(1200);
  const h = harness();
  const profiles = setupProfiles({ ok: true });
  const bridge = { ...boundaryRig(profiles), connect: vi.fn(async () => ({ ok: false as const, message: "x" })) };
  render(
    <h.Providers>
      <ConnectionBoundary bridge={bridge}>
        <div />
      </ConnectionBoundary>
    </h.Providers>,
  );
  await addLab(bridge);
  const next = await screen.findByRole("group", { name: "Next steps for Lab" });
  const done = within(next).getByText("Done");
  done.focus();
  fireEvent.click(done);
  expect(screen.queryByRole("group", { name: "Next steps for Lab" })).toBeNull();
  expect(document.activeElement?.textContent).toBe("SSH profiles");
  h.dispose();
});

it("lists no next steps when signing in failed, and a plain opening is not Add a machine", async () => {
  stubMatchMedia(1200);
  const h = harness();
  const profiles = setupProfiles({ ok: false, message: "no route" });
  const bridge = boundaryRig(profiles);
  render(
    <h.Providers>
      <ConnectionBoundary bridge={bridge}>
        <div />
      </ConnectionBoundary>
    </h.Providers>,
  );
  await addLab(bridge);
  expect((await screen.findByRole("alert")).textContent).toContain("signing in failed: no route");
  expect(screen.queryByRole("group", { name: "Next steps for Lab" })).toBeNull();
  expect(takeConnectionIntent()).toBeUndefined();
  h.dispose();
});

it("offers Add a machine on Machines only where this build can set a machine up", () => {
  const fake = installBridge();
  const restore = fake.install();
  const h = harness();
  const fleet = { read: () => ({ machines: [] }), subscribe: () => () => {}, watch: vi.fn() };
  const connection = { ...boundaryRig(setupProfiles({ ok: true })), fleet, show: vi.fn() };
  (window.orca as { daemonConnection?: unknown }).daemonConnection = connection;
  render(
    <h.Providers>
      <MachinesSurface onOpenRun={vi.fn()} onOpenInput={vi.fn()} />
    </h.Providers>,
  );
  fireEvent.click(screen.getByRole("button", { name: "Add a machine…" }));
  expect(connection.show).toHaveBeenCalledTimes(1);
  expect(takeConnectionIntent()).toBe("add-machine");
  cleanup();

  const { setUpServer: _none, ...plain } = setupProfiles({ ok: true });
  (window.orca as { daemonConnection?: unknown }).daemonConnection = { ...connection, profiles: plain };
  render(
    <h.Providers>
      <MachinesSurface onOpenRun={vi.fn()} onOpenInput={vi.fn()} />
    </h.Providers>,
  );
  expect(screen.queryByRole("button", { name: "Add a machine…" })).toBeNull();
  h.dispose();
  restore();
});

describe.each(["Agents", "Connect to Lab"])("a profile replaced under the same id (#1233 review): %s", (action) => {
  it("acts on nothing and drops the next steps", async () => {
    stubMatchMedia(1200);
    const h = harness();
    const profiles = setupProfiles({ ok: true });
    const bridge = boundaryRig(profiles);
    render(
      <h.Providers>
        <ConnectionBoundary bridge={bridge}>
          <div />
        </ConnectionBoundary>
      </h.Providers>,
    );
    await addLab(bridge);
    const next = await screen.findByRole("group", { name: "Next steps for Lab" });
    // Inert: the same id and label, another destination. Nothing here reaches it.
    profiles.replace({ ...saved, destination: "someone@elsewhere.invalid" });
    fireEvent.click(within(next).getByText(action));
    expect((await screen.findByRole("alert")).textContent).toContain(
      "Lab was changed or removed after it was set up, so its next steps no longer apply.",
    );
    expect(screen.queryByRole("group", { name: "Next steps for Lab" })).toBeNull();
    expect(profiles.hostAgents).not.toHaveBeenCalled();
    expect(bridge.connect).not.toHaveBeenCalled();
    h.dispose();
  });
});

it("binds no next steps when the profile changed in anything but setup's own change before they appear (#1233 review)", async () => {
  stubMatchMedia(1200);
  const h = harness();
  // Inert: the same id, label and destination, another SSH port, saved while it was set up.
  const profiles = setupProfiles({ ok: true }, { sshPort: 2222 });
  const bridge = boundaryRig(profiles);
  render(
    <h.Providers>
      <ConnectionBoundary bridge={bridge}>
        <div />
      </ConnectionBoundary>
    </h.Providers>,
  );
  await addLab(bridge);
  expect((await screen.findByRole("alert")).textContent).toContain("Lab was changed or removed");
  expect(screen.queryByRole("group", { name: "Next steps for Lab" })).toBeNull();
  expect(screen.queryByText("Connect to Lab")).toBeNull();
  expect(profiles.hostAgents).not.toHaveBeenCalled();
  expect(bridge.connect).not.toHaveBeenCalled();
  h.dispose();
});

it("expects exactly the launcher setup writes, as the protocol derives it", () => {
  const profile = { ...saved, serverCommand: "orca", serverConfig: "/etc/orca.yaml" };
  for (const [root, os] of [
    [ROOT, undefined],
    [`${ROOT}//`, undefined],
    ["C:\\Users\\casey\\AppData\\Local\\orca-server", "windows"],
  ] as const) {
    const after = setUpProfile(profile, { root, ...(os ? { os } : {}) });
    expect(after.serverCommand).toBe(launcherCommand(root, os ?? "linux"));
    expect(after.serverConfig).toBeUndefined();
    expect(after.sshPort).toBe(profile.sshPort);
  }
});
