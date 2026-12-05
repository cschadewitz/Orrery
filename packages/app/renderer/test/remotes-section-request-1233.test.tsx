// @vitest-environment happy-dom
/**
 * The connection dialog's "Add to this workspace" (#1233) lands on Remote daemons with "Add
 * from your tailnet" open and the machine it set up already picked, filled from its profile.
 * Nothing goes into the draft until the person adds it, and a request is taken once. It is
 * used only while the profile and the daemon connection are still the ones it was asked for,
 * and a newer request replaces what an open picker holds.
 */
import { afterEach, expect, it, vi } from "vitest";
import { act, cleanup, render, screen, waitFor, within } from "@testing-library/react";
import { RemotesListResultSchema } from "@orrery/protocol";
import type { RemoteProfileView } from "../../src/daemon-connection.js";

const studio = {
  value: { remotes: [] } as unknown,
  target: { epoch: 1 },
  mode: "form" as const,
  edits: [] as unknown[],
  subscribe: () => () => {},
  editAccess: () => ({ allowed: true as const }),
  edit(edits: unknown[]) {
    this.edits.push(...edits);
  },
};
vi.mock("../src/config/configuration-studio-context.js", () => ({ useConfigurationStudio: () => studio }));

const { RemotesSection } = await import("../src/config/remotes-section.js");
const { requestAddRemoteFromTailnet, takeRemoteFromTailnetRequest } = await import("../src/surface-requests.js");
const { profileBinding } = await import("../src/daemon-connection/profile-binding.js");
const { AS_OF, HELLO } = await import("./fixtures.js");
const { harness, installBridge } = await import("./harness.js");

afterEach(() => {
  cleanup();
  studio.edits = [];
  takeRemoteFromTailnetRequest();
});

const profile = (id: string, node: string): RemoteProfileView => ({
  id,
  name: id,
  destination: `casey@${id}.example-tailnet.ts.net`,
  remotePort: 6722,
  serverCommand: "/home/casey/.local/share/orrery-server/orrery",
  tailnet: { node, name: `${id}.example-tailnet.ts.net` },
  hasCredential: true,
  hostKeyPinned: true,
});
const machine = (id: string, node: string) => ({
  node,
  name: `${id}.example-tailnet.ts.net`,
  hostName: id,
  os: "linux",
  online: true,
  tailscaleSsh: true,
  sharedIn: false,
  hostSupported: true,
});
const LAB = profile("lab", "nLab");
const OTHER = profile("other", "nOther");
/** A request as the dialog makes it for a profile, on the connection with this epoch. */
const ask = (p: RemoteProfileView, epoch = 1) =>
  requestAddRemoteFromTailnet({ node: p.tailnet!.node, profileId: p.id, binding: profileBinding(p), epoch });

function show(options: { profiles?: RemoteProfileView[]; epoch?: number } = {}) {
  const fake = installBridge({
    connection: {
      state: "live",
      since: AS_OF,
      orreryVersion: HELLO.orreryVersion,
      capabilities: HELLO.capabilities,
      methods: [...(HELLO.methods ?? []), "remotes.list", "remotes.enroll", "remotes.binding"],
    },
  });
  (fake.bridge as { remotes?: unknown }).remotes = {
    list: async () => ({ ok: true, result: RemotesListResultSchema.parse({ remotes: [], canIssue: true }) }),
    binding: vi.fn(),
    enroll: vi.fn(),
    enrollFromTailnet: vi.fn(),
  };
  (fake.bridge as { daemonConnection?: unknown }).daemonConnection = {
    read: () => ({ epoch: options.epoch ?? 1 }),
    subscribe: () => () => {},
    profiles: {
      list: async () => options.profiles ?? [LAB, OTHER],
      tailnetMachines: async () => ({
        ok: true,
        value: { state: "running", machines: [machine("lab", "nLab"), machine("other", "nOther")] },
      }),
    },
  };
  const { Providers } = harness();
  render(
    <Providers>
      <RemotesSection />
    </Providers>,
  );
}

const form = () => screen.getByRole("form", { name: "Add a remote from your tailnet" });
const picked = () => within(form()).getByLabelText<HTMLSelectElement>(/Machine on your tailnet/).value;

it("opens Add from your tailnet with the machine picked when the section mounts after the request", async () => {
  ask(LAB);
  show();
  await waitFor(() => expect(picked()).toBe("nLab"));
  expect(within(form()).getByLabelText<HTMLInputElement>(/^Serverremotes\.destination$/).value).toBe(
    "casey@lab.example-tailnet.ts.net",
  );
  expect(studio.edits).toEqual([]);
  expect(takeRemoteFromTailnetRequest()).toBeUndefined();
});

it("takes a request made while the section is already on screen", async () => {
  show();
  await screen.findByRole("button", { name: "Add from your tailnet" });
  act(() => ask(LAB));
  await waitFor(() => expect(picked()).toBe("nLab"));
  expect(studio.edits).toEqual([]);
});

it("picks nothing when the profile changed after the request (inert: another SSH port)", async () => {
  ask(LAB);
  show({ profiles: [{ ...LAB, sshPort: 2222 }, OTHER] });
  await waitFor(() => expect(form().textContent).toContain("That machine's profile changed after it was set up"));
  expect(picked()).toBe("");
  expect(studio.edits).toEqual([]);
});

it("picks nothing when the app is connected to another daemon than at the request", async () => {
  ask(LAB, 1);
  show({ epoch: 2 });
  await waitFor(() => expect(form().textContent).toContain("connected to another daemon than when you asked"));
  expect(picked()).toBe("");
  expect(studio.edits).toEqual([]);
});

it("replaces an open picker's selection with a newer request, and clears it when that one fails its check", async () => {
  ask(LAB);
  show();
  await waitFor(() => expect(picked()).toBe("nLab"));
  act(() => ask(OTHER));
  await waitFor(() => expect(picked()).toBe("nOther"));
  expect(within(form()).getByLabelText<HTMLInputElement>(/^Serverremotes\.destination$/).value).toBe(
    "casey@other.example-tailnet.ts.net",
  );
  // A newer request for a workspace this is not: the previous pick does not stay on screen.
  act(() => ask(LAB, 7));
  await waitFor(() => expect(form().textContent).toContain("connected to another daemon"));
  expect(picked()).toBe("");
  expect(studio.edits).toEqual([]);
});

it("fills from the profile the request was checked against, not another one bound to the same node", async () => {
  // Inert: another saved profile on the same node, listed first, with another account and port.
  const first = {
    ...LAB,
    id: "lab-admin",
    name: "lab-admin",
    destination: "admin@lab.example-tailnet.ts.net",
    sshPort: 2200,
  };
  ask(LAB);
  show({ profiles: [first, LAB, OTHER] });
  await waitFor(() => expect(picked()).toBe("nLab"));
  expect(within(form()).getByLabelText<HTMLInputElement>(/^Serverremotes\.destination$/).value).toBe(
    "casey@lab.example-tailnet.ts.net",
  );
  expect(within(form()).queryByDisplayValue("2200")).toBeNull();
  expect(studio.edits).toEqual([]);
});
