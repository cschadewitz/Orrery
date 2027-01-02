// @vitest-environment happy-dom
import { useLayoutEffect } from "react";
import { afterEach, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import type { DaemonConnectionBridge, DaemonTargetSnapshot, RemoteProfileView } from "../../src/daemon-connection.js";
import { ConnectionBoundary } from "../src/daemon-connection/boundary.js";
import { ConnectionDialog } from "../src/daemon-connection/dialog.js";
import { ConnectionSource } from "../src/daemon-connection/source.js";
import { useUpdateDraft } from "../src/update-drafts.js";
import { harness, installBridge, stubMatchMedia } from "./harness.js";
afterEach(cleanup);
function rig() {
  let target: DaemonTargetSnapshot = {
    epoch: 1,
    url: "http://localhost:6722",
    source: "saved",
    environmentOverride: false,
  };
  let listener: ((snapshot: DaemonTargetSnapshot) => void) | undefined;
  const bridge: DaemonConnectionBridge = {
    read: () => target,
    subscribe: (fn) => {
      listener = fn;
      return () => {
        listener = undefined;
      };
    },
    show: vi.fn(),
    onShow: () => () => {},
    cancel: vi.fn(),
    activate: vi.fn(),
    connect: vi.fn(async () => ({ ok: false as const, message: "Credential invalid or revoked" })),
  };
  return {
    bridge,
    target,
    change: () => {
      target = { ...target, epoch: target.epoch + 1 };
      listener?.(target);
    },
  };
}
function Draft() {
  useUpdateDraft(true);
  return <input aria-label="Pending edit" defaultValue="keep my edits" />;
}
it("keeps old drafts mounted and refuses target activation until explicit discard", async () => {
  const r = rig();
  render(
    <ConnectionBoundary bridge={r.bridge}>
      <Draft />
    </ConnectionBoundary>,
  );
  act(r.change);
  expect(screen.getByLabelText<HTMLInputElement>("Pending edit").value).toBe("keep my edits");
  expect(r.bridge.activate).toHaveBeenCalledExactlyOnceWith(1);
  fireEvent.click(screen.getByText("Discard pending edits and load this daemon"));
  await waitFor(() => expect(r.bridge.activate).toHaveBeenCalledWith(2));
});
it("clean target changes remount resource selections before activation", async () => {
  const r = rig();
  const gone = vi.fn();
  render(
    <ConnectionBoundary bridge={r.bridge}>
      <input
        ref={(node) => {
          if (!node) gone();
        }}
        aria-label="Selection"
        defaultValue=""
      />
    </ConnectionBoundary>,
  );
  fireEvent.change(screen.getByLabelText("Selection"), { target: { value: "old workspace run" } });
  act(r.change);
  await waitFor(() => expect(r.bridge.activate).toHaveBeenCalledWith(2));
  expect(screen.getByLabelText<HTMLInputElement>("Selection").value).toBe("");
  expect(gone).toHaveBeenCalled();
});
it("shows an inline auth failure and keeps the dialog open; Cancel fences the probe", async () => {
  const r = rig();
  stubMatchMedia(1200);
  const h = harness();
  const close = vi.fn();
  render(
    <h.Providers>
      <ConnectionDialog bridge={r.bridge} target={r.target} close={close} />
    </h.Providers>,
  );
  fireEvent.click(screen.getByText("Connect"));
  await screen.findByText("Credential invalid or revoked");
  expect(close).not.toHaveBeenCalled();
  fireEvent.click(screen.getByText("Cancel"));
  expect(r.bridge.cancel).toHaveBeenCalled();
  expect(close).toHaveBeenCalled();
  h.dispose();
});

it("synchronizes the initial preload epoch before child resource effects run", () => {
  const r = rig();
  let preloadEpoch = 0;
  r.bridge.activate = vi.fn((epoch) => {
    preloadEpoch = epoch;
  });
  const epochs: number[] = [];
  function Resource() {
    useLayoutEffect(() => {
      epochs.push(preloadEpoch);
    }, []);
    return null;
  }
  render(
    <ConnectionBoundary bridge={r.bridge}>
      <Resource />
    </ConnectionBoundary>,
  );
  expect(epochs).toEqual([1]);
  expect(r.bridge.activate).toHaveBeenCalledExactlyOnceWith(1);
});

it.each(["bundled", "store", "development", "saved", "env"] as const)(
  "prefills only a durable external target (%s)",
  (source) => {
    stubMatchMedia(1200);
    const h = harness();
    const r = rig();
    render(
      <h.Providers>
        <ConnectionDialog bridge={r.bridge} target={{ ...r.target, source }} close={() => {}} />
      </h.Providers>,
    );
    expect(screen.getByRole<HTMLInputElement>("textbox").value).toBe(
      source === "saved" || source === "env" ? r.target.url : "",
    );
    h.dispose();
  },
);

it("connects through a saved SSH profile and confirms removal on its row (#874)", async () => {
  stubMatchMedia(1200);
  const h = harness();
  const r = rig();
  const view = {
    id: "lab",
    name: "Lab",
    destination: "casey@lab",
    remotePort: 6722,
    hasCredential: true,
    hostKeyPinned: true,
  };
  const profiles = {
    list: vi.fn(async () => [view]),
    save: vi.fn(),
    remove: vi.fn(async () => ({ ok: true as const, value: { revoke: "not-reached" as const } })),
    importCredential: vi.fn(),
    forgetHostKey: vi.fn(),
    useAutomaticSignIn: vi.fn(),
  };
  r.bridge.connect = vi.fn(async () => ({ ok: false as const, message: "SSH authentication failed." }));
  render(
    <h.Providers>
      <ConnectionDialog bridge={{ ...r.bridge, profiles }} target={r.target} close={() => {}} />
    </h.Providers>,
  );
  await screen.findByText("casey@lab");
  fireEvent.click(screen.getAllByText("Connect")[0]!);
  await screen.findByText("SSH authentication failed.");
  expect(r.bridge.connect).toHaveBeenCalledWith({ profile: "lab" });
  fireEvent.click(screen.getByText("Remove"));
  expect(profiles.remove).not.toHaveBeenCalled();
  expect(document.activeElement?.textContent).toBe("Keep");
  fireEvent.click(screen.getByText("✕ Remove profile"));
  await waitFor(() => expect(profiles.remove).toHaveBeenCalledWith("lab"));
  // The server could not be reached: its credential stays valid there, and the person is told.
  await screen.findByText(/could not be reached, so its credential stays valid there/);
  h.dispose();
});

it("keeps the connected profile's credential from being replaced underneath, like its other changes (#1741)", async () => {
  stubMatchMedia(1200);
  const h = harness();
  const r = rig();
  const view = {
    id: "lab",
    name: "Lab",
    destination: "casey@lab",
    remotePort: 6722,
    hasCredential: true,
    hostKeyPinned: true,
  };
  const profiles = {
    list: vi.fn(async () => [view]),
    save: vi.fn(),
    remove: vi.fn(),
    importCredential: vi.fn(),
    forgetHostKey: vi.fn(),
    useAutomaticSignIn: vi.fn(),
  };
  const target = {
    ...r.target,
    source: "saved" as const,
    profile: { id: "lab", name: "Lab", destination: "casey@lab" },
  };
  render(
    <h.Providers>
      <ConnectionDialog bridge={{ ...r.bridge, profiles }} target={target} close={() => {}} />
    </h.Providers>,
  );
  await screen.findByText(/· connected/);
  for (const label of ["Import credential…", "Edit", "Remove", "Forget host key"])
    expect(screen.getByText(label).closest("button")?.getAttribute("aria-disabled")).toBe("true");
  fireEvent.click(screen.getByText("Import credential…"));
  expect(profiles.importCredential).not.toHaveBeenCalled();
  h.dispose();
});

it("offers Forget host key for the profile the app is set to once that connection is lost (#2680)", async () => {
  stubMatchMedia(1200);
  const h = harness();
  const fake = installBridge();
  const restore = fake.install();
  const r = rig();
  const view = {
    id: "lab",
    name: "Lab",
    destination: "casey@lab",
    remotePort: 6722,
    hasCredential: true,
    hostKeyPinned: true,
  };
  const profiles = {
    list: vi.fn(async () => [view]),
    save: vi.fn(),
    remove: vi.fn(),
    importCredential: vi.fn(),
    forgetHostKey: vi.fn(async () => ({ ok: true as const, value: { ...view, hostKeyPinned: false } })),
    useAutomaticSignIn: vi.fn(),
  };
  const target = {
    ...r.target,
    source: "saved" as const,
    profile: { id: "lab", name: "Lab", destination: "casey@lab" },
  };
  render(
    <h.Providers>
      <ConnectionDialog bridge={{ ...r.bridge, profiles }} target={target} close={() => {}} />
    </h.Providers>,
  );
  await screen.findByText(/· connected/);
  const forget = () => screen.getByText("Forget host key").closest("button")!;
  expect(forget().getAttribute("aria-disabled")).toBe("true");
  act(() => fake.connect({ ...fake.connection, state: "reconnecting" }));
  expect(forget().getAttribute("aria-disabled")).toBe("true");
  act(() => fake.connect({ ...fake.connection, state: "disconnected" }));
  expect(screen.getByText(/· disconnected/)).toBeTruthy();
  expect(forget().getAttribute("aria-disabled")).toBeNull();
  // Only what the way on needs: the rest still waits for another daemon.
  expect(screen.getByText("Remove").closest("button")?.getAttribute("aria-disabled")).toBe("true");
  fireEvent.click(forget());
  await waitFor(() => expect(profiles.forgetHostKey).toHaveBeenCalledWith("lab"));
  restore();
  h.dispose();
});

it("saves a profile's sign-in settings and says when it signs in (#875)", async () => {
  stubMatchMedia(1200);
  const h = harness();
  const r = rig();
  const saved = {
    id: "lab",
    name: "Lab",
    destination: "casey@lab",
    remotePort: 6722,
    serverCommand: "/opt/orrery/bin/orrery",
    readOnly: true as const,
    hasCredential: false,
    hostKeyPinned: false,
  };
  let views: (typeof saved)[] = [];
  const profiles = {
    list: vi.fn(async () => views),
    save: vi.fn(async () => {
      views = [saved];
      return { ok: true as const, value: saved };
    }),
    remove: vi.fn(),
    importCredential: vi.fn(),
    forgetHostKey: vi.fn(),
    useAutomaticSignIn: vi.fn(),
  };
  render(
    <h.Providers>
      <ConnectionDialog bridge={{ ...r.bridge, profiles }} target={r.target} close={() => {}} />
    </h.Providers>,
  );
  fireEvent.click(await screen.findByText("Add profile…"));
  // The editor's inputs in order: name, server, ssh port, key, jump, jump port, daemon port,
  // server command, workspace config; then the sign-in choice, client unless the person picks.
  const group = screen.getByRole("group", { name: "New profile" });
  const inputs = [...group.querySelectorAll("input")];
  const type = (index: number, value: string) => fireEvent.change(inputs[index]!, { target: { value } });
  type(0, "Lab");
  type(1, "casey@lab");
  type(7, "/opt/orrery/bin/orrery");
  const signIn = within(group).getByLabelText<HTMLSelectElement>(/^Sign in as/);
  expect(signIn.value).toBe("client");
  fireEvent.change(signIn, { target: { value: "viewer" } });
  fireEvent.click(screen.getByText("Save profile"));
  await waitFor(() =>
    expect(profiles.save).toHaveBeenCalledWith({
      name: "Lab",
      destination: "casey@lab",
      serverCommand: "/opt/orrery/bin/orrery",
      readOnly: true,
    }),
  );
  // No credential yet is not a blocker: Connect signs in.
  await screen.findByText("Signs in on first connect");
  expect((screen.getAllByText("Connect")[0] as HTMLButtonElement).disabled).toBe(false);
  h.dispose();
});

it("signs a profile in as the owner only when the person picks it, and says so (#1740)", async () => {
  stubMatchMedia(1200);
  const h = harness();
  const r = rig();
  const saved = {
    id: "lab",
    name: "Lab",
    destination: "casey@lab",
    remotePort: 6722,
    owner: true as const,
    hasCredential: true,
    hostKeyPinned: true,
  };
  let views: (typeof saved)[] = [];
  const profiles = {
    list: vi.fn(async () => views),
    save: vi.fn(async () => {
      views = [saved];
      return { ok: true as const, value: saved };
    }),
    remove: vi.fn(),
    importCredential: vi.fn(),
    forgetHostKey: vi.fn(),
    useAutomaticSignIn: vi.fn(),
  };
  render(
    <h.Providers>
      <ConnectionDialog bridge={{ ...r.bridge, profiles }} target={r.target} close={() => {}} />
    </h.Providers>,
  );
  fireEvent.click(await screen.findByText("Add profile…"));
  const group = screen.getByRole("group", { name: "New profile" });
  const inputs = [...group.querySelectorAll("input")];
  fireEvent.change(inputs[0]!, { target: { value: "Lab" } });
  fireEvent.change(inputs[1]!, { target: { value: "casey@lab" } });
  fireEvent.change(within(group).getByLabelText(/^Sign in as/), { target: { value: "owner" } });
  fireEvent.click(screen.getByText("Save profile"));
  await waitFor(() =>
    expect(profiles.save).toHaveBeenCalledWith({ name: "Lab", destination: "casey@lab", owner: true }),
  );
  await screen.findByText("Signed in as owner");
  // Editing it shows the choice it was saved with.
  fireEvent.click(screen.getByText("Edit"));
  expect(screen.getByLabelText<HTMLSelectElement>(/^Sign in as/).value).toBe("owner");
  h.dispose();
});

it("adds a machine: saves the profile, sets its server up, and says what each step did (#881)", async () => {
  stubMatchMedia(1200);
  const h = harness();
  const r = rig();
  const saved = {
    id: "lab",
    name: "Lab",
    destination: "casey@lab",
    remotePort: 6722,
    hasCredential: false,
    hostKeyPinned: false,
  };
  let views: (typeof saved)[] = [];
  let finish!: (value: unknown) => void;
  const profiles = {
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
          version: "0.8.0",
          root: "/home/casey/.local/share/orrery-server",
          current: null,
          scope: "install-and-sign-in" as const,
        },
      },
    })),
    setUpServer: vi.fn(() => new Promise((resolve) => (finish = resolve))),
  };
  render(
    <h.Providers>
      <ConnectionDialog bridge={{ ...r.bridge, profiles } as never} target={r.target} close={() => {}} />
    </h.Providers>,
  );
  fireEvent.click(await screen.findByText("Add a machine…"));
  await screen.findByText(/it sets the machine up as a managed Orrery server/);
  const inputs = [...screen.getByRole("group", { name: "New profile" }).querySelectorAll("input")];
  fireEvent.change(inputs[0]!, { target: { value: "Lab" } });
  fireEvent.change(inputs[1]!, { target: { value: "casey@lab" } });
  fireEvent.click(screen.getByText("Save profile"));
  // First a read-only check: nothing is set up until the person confirms what it found.
  await waitFor(() => expect(profiles.inspectServer).toHaveBeenCalledWith("lab"));
  const confirm = await screen.findByRole("group", { name: "Confirm server setup" });
  expect(confirm.textContent).toContain("ssh-ed25519 SHA256:Q2FzZXlzTGFiS2V5");
  expect(confirm.textContent).toContain("has not been connected to before");
  expect(confirm.textContent).toContain("casey");
  expect(confirm.textContent).toContain("install Orrery 0.8.0 from its signed server bundle");
  expect(profiles.setUpServer).not.toHaveBeenCalled();
  fireEvent.click(within(confirm).getByText("Set up"));
  await waitFor(() => expect(profiles.setUpServer).toHaveBeenCalledWith("lab", "abcd-ef01-2345"));
  await screen.findByText(/Setting up the Orrery server on casey@lab/);
  finish({
    ok: true,
    value: {
      setup: {
        kind: "ready",
        version: "0.8.0",
        steps: [
          { step: "stage", result: "changed", detail: "v0.8.0 staged from the signed bundle" },
          { step: "linger", result: "warning", detail: "could not enable lingering" },
        ],
      },
      signIn: { ok: true },
    },
  });
  await screen.findByText("Lab is an Orrery server (v0.8.0), and this computer is signed in.");
  await screen.findByText("stage: done (v0.8.0 staged from the signed bundle)");
  await screen.findByText("linger: warning (could not enable lingering)");

  // Set up again from the profile's row: a refusal found by the check says what to do, as an
  // alert, with nothing to confirm.
  profiles.inspectServer.mockImplementation(async () => ({
    ok: true,
    value: {
      setup: {
        kind: "refused",
        step: "inventory",
        detail: "Found an Orrery installation this setup did not make: launcher /usr/local/bin/orrery.",
        steps: [{ step: "inventory", result: "refused", detail: "Found an Orrery installation" }],
      },
    } as never,
  }));
  profiles.setUpServer.mockClear();
  fireEvent.click(screen.getByText("Set up Orrery server"));
  expect((await screen.findByRole("alert")).textContent).toContain(
    "Orrery was not set up on Lab: Found an Orrery installation",
  );
  expect(screen.queryByRole("group", { name: "Confirm server setup" })).toBeNull();
  expect(profiles.setUpServer).not.toHaveBeenCalled();
  h.dispose();
});

it("sets up a Windows machine, and says when its daemon starts at logon rather than at boot (#1238)", async () => {
  stubMatchMedia(1200);
  const h = harness();
  const r = rig();
  const saved = {
    id: "desk",
    name: "Desk",
    destination: "casey@desk",
    remotePort: 6722,
    hasCredential: false,
    hostKeyPinned: false,
  };
  let views: (typeof saved)[] = [];
  let finish!: (value: unknown) => void;
  const profiles = {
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
          destination: "casey@desk",
          account: "DESK\\casey",
          fingerprints: { server: ["ssh-ed25519 SHA256:Q2FzZXlzTGFiS2V5"] },
          firstUse: true,
          version: "0.9.0",
          root: "C:\\Users\\casey\\AppData\\Local\\orrery-server",
          current: null,
          scope: "install-and-sign-in" as const,
          os: "windows" as const,
        },
      },
    })),
    setUpServer: vi.fn(() => new Promise((resolve) => (finish = resolve))),
  };
  render(
    <h.Providers>
      <ConnectionDialog bridge={{ ...r.bridge, profiles } as never} target={r.target} close={() => {}} />
    </h.Providers>,
  );
  fireEvent.click(await screen.findByText("Add a machine…"));
  const inputs = [...screen.getByRole("group", { name: "New profile" }).querySelectorAll("input")];
  fireEvent.change(inputs[0]!, { target: { value: "Desk" } });
  fireEvent.change(inputs[1]!, { target: { value: "casey@desk" } });
  fireEvent.click(screen.getByText("Save profile"));
  const confirm = await screen.findByRole("group", { name: "Confirm server setup" });
  // Not promised to run without a login: that holds only where the account may register it.
  expect(confirm.textContent).toContain("scheduled task (\\Orrery\\orrery-server: at boot, so it runs without a login");
  expect(confirm.textContent).toContain("otherwise at the account's logon, and the setup says so");
  fireEvent.click(within(confirm).getByText("Set up"));
  await waitFor(() => expect(profiles.setUpServer).toHaveBeenCalledWith("desk", "abcd-ef01-2345"));
  finish({
    ok: true,
    value: {
      setup: {
        kind: "ready",
        version: "0.9.0",
        startsAt: "logon",
        steps: [
          { step: "task", result: "changed", detail: "\\Orrery\\orrery-server" },
          { step: "boot", result: "warning", detail: "could not register a task that starts at boot" },
        ],
      },
      signIn: { ok: true },
    },
  });
  const summary = await screen.findByText(/Desk is an Orrery server \(v0\.9\.0\), and this computer is signed in\./);
  expect(summary.textContent).toContain("starts when its account logs on there, not at boot");
  expect(summary.textContent).toContain("set it up again while that account is an administrator there");
  await screen.findByText("boot: warning (could not register a task that starts at boot)");
  h.dispose();
});

it("shows a profile connection by name in the Config header (#874)", () => {
  const r = rig();
  const bridge = {
    ...r.bridge,
    read: () => ({ ...r.target, profile: { id: "lab", name: "Lab", destination: "casey@lab" } }),
  };
  render(<ConnectionSource bridge={bridge} />);
  expect(screen.getByText(/Lab \(ssh casey@lab\)/)).toBeTruthy();
});

it("adds a machine picked from the tailnet, and passes Tailscale SSH approval on (#1226, #1227, #1228)", async () => {
  stubMatchMedia(1200);
  const h = harness();
  const r = rig();
  const saved = {
    id: "build-1",
    name: "build-1",
    destination: "casey@build-1.example-tailnet.ts.net",
    remotePort: 6722,
    tailnet: { node: "nBuild1", name: "build-1.example-tailnet.ts.net" },
    hasCredential: false,
    hostKeyPinned: false,
  };
  let views: (typeof saved)[] = [];
  let approve!: (approval: { profileId: string; host: string }) => void;
  const machine = (node: string, name: string, extra: Record<string, unknown> = {}) => ({
    node,
    name,
    hostName: name.split(".")[0],
    os: "linux",
    online: true,
    tailscaleSsh: true,
    sharedIn: false,
    hostSupported: true,
    ...extra,
  });
  const profiles = {
    list: vi.fn(async () => views),
    save: vi.fn(async () => {
      views = [saved];
      return { ok: true as const, value: saved };
    }),
    remove: vi.fn(),
    importCredential: vi.fn(),
    forgetHostKey: vi.fn(),
    useAutomaticSignIn: vi.fn(),
    inspectServer: vi.fn(async () => {
      approve({ profileId: "build-1", host: "login.tailscale.com" });
      return new Promise(() => {});
    }),
    setUpServer: vi.fn(),
    tailnetMachines: vi.fn(async () => ({
      ok: true as const,
      value: {
        state: "running" as const,
        machines: [
          machine("nBuild1", "build-1.example-tailnet.ts.net"),
          machine("nMac", "desk.example-tailnet.ts.net", { os: "macOS", hostSupported: false }),
          machine("nOff", "old.example-tailnet.ts.net", { online: false }),
          machine("nWin", "pc.example-tailnet.ts.net", {
            os: "windows",
            windowsSsh: { command: "Invoke-WebRequest the-bootstrap", sha256: "0123456789ABCDEF".repeat(4) },
          }),
        ],
      },
    })),
    onLoginApproval: vi.fn((listener: typeof approve) => {
      approve = (approval) => act(() => listener(approval));
      return () => {};
    }),
    openLoginApproval: vi.fn(async () => ({ ok: true as const, value: null })),
  };
  render(
    <h.Providers>
      <ConnectionDialog bridge={{ ...r.bridge, profiles } as never} target={r.target} close={() => {}} />
    </h.Providers>,
  );
  fireEvent.click(await screen.findByText("Add a machine…"));
  const group = screen.getByRole("group", { name: "New profile" });
  await within(group).findByText("Machine on your tailnet");
  const select = group.querySelector("select")!;
  const option = (name: string) => [...select.options].find((o) => o.textContent?.startsWith(name))!;
  // Setting up needs a Linux or Windows machine that is online.
  expect(option("desk.").disabled).toBe(true);
  expect(option("desk.").textContent).toContain("not Linux or Windows");
  expect(option("old.").disabled).toBe(true);
  const inputs = () => [...group.querySelectorAll("input")];
  fireEvent.change(inputs()[1]!, { target: { value: "casey@" } });
  // A Windows machine: the step that turns its OpenSSH Server on, told before it is run (#1238).
  fireEvent.change(select, { target: { value: "nWin" } });
  const step = within(group).getByRole("group", { name: "Turn on OpenSSH on Windows" });
  expect(step.textContent).toContain("First, on pc.example-tailnet.ts.net: turn on its OpenSSH Server");
  expect(step.textContent).toContain("you maintain nothing for it beyond Windows Update");
  expect(step.textContent).toContain("If the OpenSSH Server is already on, it changes nothing");
  expect(step.textContent).toContain("asks before making any");
  expect(step.textContent).toContain("only if it is exactly the file this app ships (SHA-256 0123456789AB");
  expect(within(step).getByLabelText("PowerShell command").textContent).toBe("Invoke-WebRequest the-bootstrap");
  fireEvent.change(inputs()[0]!, { target: { value: "" } });
  fireEvent.change(select, { target: { value: "nBuild1" } });
  expect(within(group).queryByRole("group", { name: "Turn on OpenSSH on Windows" })).toBeNull();
  expect(inputs()[0]!.value).toBe("build-1");
  expect(inputs()[1]!.value).toBe("casey@build-1.example-tailnet.ts.net");
  // A machine on the tailnet is reached directly.
  expect(within(group).queryByText("Jump host")).toBeNull();
  fireEvent.click(screen.getByText("Save profile"));
  await waitFor(() =>
    expect(profiles.save).toHaveBeenCalledWith({
      name: "build-1",
      destination: "casey@build-1.example-tailnet.ts.net",
      tailnet: { node: "nBuild1", name: "build-1.example-tailnet.ts.net" },
    }),
  );
  // Tailscale SSH check mode: the page's host is shown, and main opens it on the person's click.
  const waiting = await screen.findByText(/Tailscale SSH is waiting for you to approve the connection to build-1/);
  expect(waiting.textContent).toContain("login.tailscale.com");
  fireEvent.click(screen.getByText("Open approval page"));
  expect(profiles.openLoginApproval).toHaveBeenCalledWith("build-1");
  await screen.findByText("On your tailnet");
  h.dispose();
});

it("lists no tailnet while the flag is off, and says why Tailscale is not listed", async () => {
  stubMatchMedia(1200);
  const h = harness();
  const r = rig();
  let state: string = "off";
  const profiles = {
    list: vi.fn(async () => []),
    save: vi.fn(),
    remove: vi.fn(),
    importCredential: vi.fn(),
    forgetHostKey: vi.fn(),
    useAutomaticSignIn: vi.fn(),
    tailnetMachines: vi.fn(async () => ({ ok: true as const, value: { state } })),
  };
  render(
    <h.Providers>
      <ConnectionDialog bridge={{ ...r.bridge, profiles } as never} target={r.target} close={() => {}} />
    </h.Providers>,
  );
  fireEvent.click(await screen.findByText("Add profile…"));
  await waitFor(() => expect(profiles.tailnetMachines).toHaveBeenCalled());
  expect(screen.queryByText("Machine on your tailnet")).toBeNull();
  expect(screen.queryByText(/Tailscale/)).toBeNull();
  fireEvent.click(within(screen.getByRole("group", { name: "New profile" })).getByText("Cancel"));
  state = "stopped";
  fireEvent.click(await screen.findByText("Add profile…"));
  await screen.findByText(/Tailscale is not connected on this computer/);
  h.dispose();
});

it("lets a machine on the tailnet download the bundle itself instead of carrying it (#1234)", async () => {
  stubMatchMedia(1200);
  const h = harness();
  const r = rig();
  const view = {
    id: "build-1",
    name: "build-1",
    destination: "casey@build-1.example-tailnet.ts.net",
    remotePort: 6722,
    tailnet: { node: "nBuild1", name: "build-1.example-tailnet.ts.net" },
    hasCredential: false,
    hostKeyPinned: false,
  };
  const profiles = {
    list: vi.fn(async () => [view]),
    save: vi.fn(),
    remove: vi.fn(),
    importCredential: vi.fn(),
    forgetHostKey: vi.fn(),
    useAutomaticSignIn: vi.fn(),
    inspectServer: vi.fn(async () => ({
      ok: true as const,
      value: {
        inspection: {
          confirmation: "abcd-ef01-2345",
          destination: view.destination,
          account: "casey",
          fingerprints: { server: ["ssh-ed25519 SHA256:Q2FzZXlzTGFiS2V5"] },
          firstUse: true,
          advertised: true as const,
          version: "0.9.0",
          root: "/home/casey/.local/share/orrery-server",
          current: null,
          scope: "install-and-sign-in" as const,
        },
      },
    })),
    setUpServer: vi.fn(() => new Promise(() => {})),
  };
  render(
    <h.Providers>
      <ConnectionDialog bridge={{ ...r.bridge, profiles } as never} target={r.target} close={() => {}} />
    </h.Providers>,
  );
  fireEvent.click(await screen.findByText("Set up Orrery server"));
  const confirm = await screen.findByRole("group", { name: "Confirm server setup" });
  expect(confirm.textContent).toContain("Your tailnet's coordination server advertises these host keys");
  const carry = within(confirm).getByRole<HTMLInputElement>("checkbox");
  expect(carry.checked).toBe(true);
  fireEvent.click(carry);
  fireEvent.click(within(confirm).getByText("Set up"));
  await waitFor(() =>
    expect(profiles.setUpServer).toHaveBeenCalledWith("build-1", "abcd-ef01-2345", { carryBundle: false }),
  );
  h.dispose();
});

it("offers to sign in again when a saved sign-in can't be read, also one a connect found out (#2378)", async () => {
  stubMatchMedia(1200);
  const h = harness();
  const r = rig();
  const base = { destination: "casey@lab", remotePort: 6722, hasCredential: true, hostKeyPinned: true };
  let views: RemoteProfileView[] = [
    { ...base, id: "lab", name: "Lab", credentialUnreadable: true },
    { ...base, id: "imported", name: "Imported", credentialImported: true },
  ];
  const profiles = {
    list: vi.fn(async () => views),
    save: vi.fn(),
    remove: vi.fn(),
    importCredential: vi.fn(),
    forgetHostKey: vi.fn(),
    useAutomaticSignIn: vi.fn(),
  };
  r.bridge.connect = vi.fn(async () => {
    views = views.map((view) => ({ ...view, credentialUnreadable: true as const }));
    return { ok: false as const, message: "It can no longer be read." };
  });
  render(
    <h.Providers>
      <ConnectionDialog bridge={{ ...r.bridge, profiles }} target={r.target} close={() => {}} />
    </h.Providers>,
  );
  await screen.findByText("Saved sign-in can't be read");
  expect(screen.queryByText("Signed in")).toBeNull();
  expect(screen.getByText("Imported credential")).toBeTruthy();
  fireEvent.click(screen.getByText("Sign in again"));
  await waitFor(() => expect(r.bridge.connect).toHaveBeenCalledWith({ profile: "lab", signInAgain: true }));
  // The list is read again after a connect. An import is only the person's to replace.
  const chip = await screen.findByText("Imported credential can't be read");
  const row = chip.closest<HTMLElement>(".orrery-connection-stack")!;
  expect(within(row).queryByText("Sign in again")).toBeNull();
  expect(within(row).getByText("Use automatic sign-in")).toBeTruthy();
  h.dispose();
});
