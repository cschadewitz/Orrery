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
import { onSurfaceRequest, takeRemoteFromTailnetRequest } from "../src/surface-requests.js";
import { profileBinding } from "../src/daemon-connection/profile-binding.js";
import { MachinesSurface } from "../src/machines/machines-surface.js";
import { harness, installBridge, stubMatchMedia } from "./harness.js";

afterEach(cleanup);

const target: DaemonTargetSnapshot = {
  epoch: 1,
  url: "http://localhost:6722",
  source: "saved",
  environmentOverride: false,
};
const ROOT = "/home/casey/.local/share/orrery-server";
const saved: {
  id: string;
  name: string;
  destination: string;
  remotePort: number;
  hasCredential: boolean;
  hostKeyPinned: boolean;
  sshPort?: number;
  serverCommand?: string;
  tailnet?: { node: string; name: string };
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
  /** The profile Add a machine saves. */
  added: typeof saved = saved,
) {
  let views: (typeof saved)[] = [];
  return {
    /** Another profile saved under the same id while the dialog is open. */
    replace: (other: typeof saved) => {
      views = [other];
    },
    list: vi.fn(async () => views),
    save: vi.fn(async () => {
      views = [added];
      return { ok: true as const, value: added };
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
      views = views.map((view) => ({ ...view, serverCommand: `${ROOT}/orrery`, ...meanwhile }));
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
    expect.stringMatching(/add Lab there under Configuration, Remote daemons, then enroll it\.$/),
    expect.stringMatching(/^Connect to it\. Under Configuration, its pushed repositories and installed agents/),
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
  (window.orrery as { daemonConnection?: unknown }).daemonConnection = connection;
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
  (window.orrery as { daemonConnection?: unknown }).daemonConnection = { ...connection, profiles: plain };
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

describe("Add to this workspace (#1233, with #1229's picker)", () => {
  const onTailnet = { ...saved, tailnet: { node: "nLab", name: "lab.example-tailnet.ts.net" } };
  const withRemotes = (run: () => Promise<void>) => async () => {
    const orrery = window.orrery as unknown as Record<string, unknown> | undefined;
    const before = orrery?.remotes;
    (window as unknown as { orrery: Record<string, unknown> }).orrery = {
      ...(orrery ?? {}),
      remotes: { enrollFromTailnet: vi.fn() },
    };
    try {
      await run();
    } finally {
      (window as unknown as { orrery: Record<string, unknown> }).orrery = { ...(orrery ?? {}), remotes: before };
      takeRemoteFromTailnetRequest();
    }
  };

  it(
    "closes the dialog and asks Configuration for Add from your tailnet on the node set up",
    withRemotes(async () => {
      stubMatchMedia(1200);
      const h = harness();
      const profiles = setupProfiles({ ok: true }, {}, onTailnet);
      const bridge = boundaryRig(profiles);
      const asked: string[] = [];
      const off = onSurfaceRequest((surface) => asked.push(surface));
      render(
        <h.Providers>
          <ConnectionBoundary bridge={bridge}>
            <div />
          </ConnectionBoundary>
        </h.Providers>,
      );
      await addLab(bridge);
      const next = await screen.findByRole("group", { name: "Next steps for Lab" });
      fireEvent.click(within(next).getByText("Add to this workspace"));
      await waitFor(() => expect(asked).toEqual(["config"]));
      // What the picker checks: the profile as setup confirmed it, and the connection then.
      expect(takeRemoteFromTailnetRequest()).toMatchObject({
        node: "nLab",
        profileId: "lab",
        binding: profileBinding({ ...onTailnet, serverCommand: `${ROOT}/orrery` }),
        epoch: 1,
      });
      expect(screen.queryByRole("dialog")).toBeNull();
      off();
      h.dispose();
    }),
  );

  it(
    "asks for nothing when the profile under that id now reaches another machine",
    withRemotes(async () => {
      stubMatchMedia(1200);
      const h = harness();
      const profiles = setupProfiles({ ok: true }, {}, onTailnet);
      const bridge = boundaryRig(profiles);
      const asked: string[] = [];
      const off = onSurfaceRequest((surface) => asked.push(surface));
      render(
        <h.Providers>
          <ConnectionBoundary bridge={bridge}>
            <div />
          </ConnectionBoundary>
        </h.Providers>,
      );
      await addLab(bridge);
      const next = await screen.findByRole("group", { name: "Next steps for Lab" });
      // Inert: the same id and label, bound to another node.
      profiles.replace({ ...onTailnet, tailnet: { node: "nOther", name: "other.example-tailnet.ts.net" } });
      fireEvent.click(within(next).getByText("Add to this workspace"));
      expect((await screen.findByRole("alert")).textContent).toContain("Lab was changed or removed");
      expect(asked).toEqual([]);
      expect(takeRemoteFromTailnetRequest()).toBeUndefined();
      off();
      h.dispose();
    }),
  );
});
