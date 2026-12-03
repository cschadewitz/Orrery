// @vitest-environment happy-dom
/**
 * The connection dialog's "Add to this workspace" (#1233) lands on Remote daemons with "Add
 * from your tailnet" open and the machine it set up already picked, filled from its profile.
 * Nothing goes into the draft until the person adds it, and a request is taken once.
 */
import { afterEach, expect, it, vi } from "vitest";
import { act, cleanup, render, screen, waitFor, within } from "@testing-library/react";
import { RemotesListResultSchema } from "@orca/protocol";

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
const { requestAddRemoteFromTailnet, takeRequestedRemoteNode } = await import("../src/surface-requests.js");
const { AS_OF, HELLO } = await import("./fixtures.js");
const { harness, installBridge } = await import("./harness.js");

afterEach(() => {
  cleanup();
  studio.edits = [];
  takeRequestedRemoteNode();
});

function show() {
  const fake = installBridge({
    connection: {
      state: "live",
      since: AS_OF,
      orcaVersion: HELLO.orcaVersion,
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
    read: () => ({ epoch: 1 }),
    subscribe: () => () => {},
    profiles: {
      list: async () => [
        {
          id: "lab",
          name: "Lab",
          destination: "casey@lab.example-tailnet.ts.net",
          remotePort: 6722,
          serverCommand: "/home/casey/.local/share/orca-server/orca",
          tailnet: { node: "nLab", name: "lab.example-tailnet.ts.net" },
          hasCredential: true,
          hostKeyPinned: true,
        },
      ],
      tailnetMachines: async () => ({
        ok: true,
        value: {
          state: "running",
          machines: [
            {
              node: "nLab",
              name: "lab.example-tailnet.ts.net",
              hostName: "lab",
              os: "linux",
              online: true,
              tailscaleSsh: true,
              sharedIn: false,
              hostSupported: true,
            },
          ],
        },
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

it("opens Add from your tailnet with the requested machine picked, when the section mounts after the request", async () => {
  requestAddRemoteFromTailnet("nLab");
  show();
  await waitFor(() =>
    expect(within(form()).getByLabelText<HTMLSelectElement>(/Machine on your tailnet/).value).toBe("nLab"),
  );
  expect(within(form()).getByLabelText<HTMLInputElement>(/^Serverremotes\.destination$/).value).toBe(
    "casey@lab.example-tailnet.ts.net",
  );
  expect(studio.edits).toEqual([]);
  expect(takeRequestedRemoteNode()).toBeUndefined();
});

it("takes a request made while the section is already on screen", async () => {
  show();
  await screen.findByRole("button", { name: "Add from your tailnet" });
  act(() => requestAddRemoteFromTailnet("nLab"));
  await waitFor(() =>
    expect(within(form()).getByLabelText<HTMLSelectElement>(/Machine on your tailnet/).value).toBe("nLab"),
  );
  expect(studio.edits).toEqual([]);
});
