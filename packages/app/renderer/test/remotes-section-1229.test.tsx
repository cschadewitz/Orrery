// @vitest-environment happy-dom
/**
 * Remote daemons from the tailnet (#1229): with the `tailnet-hosts` flag, a remote is picked from
 * this computer's tailnet and put into the configuration draft (optionally into a pool) without
 * YAML, and enrolled with the keys the tailnet advertises, which main reads: the renderer sends
 * no host key then. Without the flag nothing of this is offered.
 */
import { afterEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { RemotesListResultSchema, type RemotesEnrollParams, type RemoteView } from "@orca/protocol";
import type { RemoteProfileView, TailnetMachinesView } from "../../src/daemon-connection.js";

const studio = {
  value: {
    pools: [{ id: "builders", remotes: ["old-box"] }],
    remotes: [{ id: "old-box", destination: "ci@old" }],
  } as unknown,
  target: { epoch: 1 },
  mode: "form" as "form" | "raw",
  edits: [] as unknown[],
  subscribe: () => () => {},
  editAccess: () => ({ allowed: true as const }),
  edit(edits: unknown[]) {
    this.edits.push(...edits);
  },
};
vi.mock("../src/config/configuration-studio-context.js", () => ({ useConfigurationStudio: () => studio }));

const { RemotesSection } = await import("../src/config/remotes-section.js");
const { AS_OF, HELLO } = await import("./fixtures.js");
const { harness, installBridge } = await import("./harness.js");

const KEY = `SHA256:${"k".repeat(43)}`;
const remote = (over: Partial<RemoteView> = {}): RemoteView => ({
  id: "build-1",
  name: "build-1",
  destination: "ci@build-1.example-tailnet.ts.net",
  workflows: ["build"],
  pinned: [],
  jumpPinned: [],
  credentialSaved: false,
  enrollment: { state: "none" },
  ...over,
});
const machine = (over: Partial<Extract<TailnetMachinesView, { state: "running" }>["machines"][number]> = {}) => ({
  node: "nBuild1",
  name: "build-1.example-tailnet.ts.net",
  hostName: "Build_1",
  os: "linux",
  online: true,
  tailscaleSsh: true,
  sharedIn: false,
  hostSupported: true,
  ...over,
});
const BOTH = [...(HELLO.methods ?? []), "remotes.list", "remotes.enroll"];

afterEach(() => {
  cleanup();
  studio.edits = [];
  studio.mode = "form";
});

function show(options: {
  flag: boolean;
  remotes?: RemoteView[];
  machines?: TailnetMachinesView[];
  profiles?: RemoteProfileView[];
  fromTailnet?: (params: Omit<RemotesEnrollParams, "hostKeys">) => Promise<unknown>;
}) {
  const fake = installBridge({
    connection: {
      state: "live",
      since: AS_OF,
      orcaVersion: HELLO.orcaVersion,
      capabilities: HELLO.capabilities,
      methods: BOTH,
    },
  });
  const typed: RemotesEnrollParams[] = [];
  const tailnetSent: unknown[] = [];
  const reads = [...(options.machines ?? [{ state: "running", machines: [machine()] }])];
  (fake.bridge as { remotes?: unknown }).remotes = {
    list: async () => ({
      ok: true,
      result: RemotesListResultSchema.parse({ remotes: options.remotes ?? [], canIssue: true }),
    }),
    enroll: async (params: RemotesEnrollParams) => {
      typed.push(params);
      return { ok: false, error: { code: "DELEGATION_REFUSED", message: "no" } };
    },
    ...(options.flag
      ? {
          enrollFromTailnet: async (params: Omit<RemotesEnrollParams, "hostKeys">) => {
            tailnetSent.push(params);
            return options.fromTailnet
              ? options.fromTailnet(params)
              : {
                  ok: true,
                  result: {
                    remote: remote({ pinned: [KEY] }),
                    warnings: [],
                    advertised: { machine: "build-1.example-tailnet.ts.net", fingerprints: [KEY] },
                  },
                };
          },
        }
      : {}),
  };
  (fake.bridge as { daemonConnection?: unknown }).daemonConnection = {
    read: () => ({ epoch: 1 }),
    subscribe: () => () => {},
    profiles: {
      list: async () => options.profiles ?? [],
      tailnetMachines: async () => ({ ok: true, value: reads.length > 1 ? reads.shift() : reads[0] }),
    },
  };
  const { Providers } = harness();
  render(
    <Providers>
      <RemotesSection />
    </Providers>,
  );
  return { typed, tailnetSent };
}

describe("#1229 Remote daemons from the tailnet", () => {
  it("offers neither the tailnet picker nor the tailnet keys without the flag", async () => {
    show({ flag: false, remotes: [remote()] });
    fireEvent.click(await waitFor(() => screen.getByRole("button", { name: "Enroll build-1" })));
    expect(screen.queryByRole("button", { name: "Add from your tailnet" })).toBeNull();
    expect(screen.queryByLabelText("Use the keys your tailnet advertises")).toBeNull();
  });

  it("adds the picked machine's remote and its pool membership to the draft, filled from its saved profile", async () => {
    show({
      flag: true,
      profiles: [
        {
          id: "p1",
          name: "Build",
          destination: "casey@build-1.example-tailnet.ts.net",
          sshPort: 2222,
          remotePort: 6722,
          serverCommand: "/home/casey/.local/share/orca-server/current/bin/orca-cli",
          tailnet: { node: "nBuild1", name: "build-1.example-tailnet.ts.net" },
          hasCredential: true,
          hostKeyPinned: true,
        },
      ],
    });
    fireEvent.click(await waitFor(() => screen.getByRole("button", { name: "Add from your tailnet" })));
    const form = screen.getByRole("form", { name: "Add a remote from your tailnet" });
    const add = within(form).getByRole("button", { name: "Add to configuration" });
    expect(add.getAttribute("aria-disabled")).toBe("true");
    fireEvent.change(await waitFor(() => within(form).getByLabelText(/Machine on your tailnet/)), {
      target: { value: "nBuild1" },
    });
    expect(within(form).getByLabelText<HTMLInputElement>(/^Id/).value).toBe("build-1");
    expect(within(form).getByLabelText<HTMLInputElement>(/^Serverremotes\.destination$/).value).toBe(
      "casey@build-1.example-tailnet.ts.net",
    );
    fireEvent.change(within(form).getByLabelText(/Add to pool/), { target: { value: "builders" } });
    fireEvent.click(within(form).getByRole("button", { name: "Add to configuration" }));
    await waitFor(() =>
      expect(studio.edits).toEqual([
        {
          kind: "insert",
          path: ["remotes"],
          index: 1,
          value: {
            id: "build-1",
            name: "Build_1",
            destination: "casey@build-1.example-tailnet.ts.net",
            sshPort: 2222,
            serverCommand: "/home/casey/.local/share/orca-server/current/bin/orca-cli",
          },
        },
        { kind: "insert", path: ["pools", 0, "remotes"], index: 1, value: "build-1" },
      ]),
    );
    expect(screen.queryByRole("form", { name: "Add a remote from your tailnet" })).toBeNull();
  });

  it("refuses a server moved off the picked machine, and a duplicate id", async () => {
    show({ flag: true });
    fireEvent.click(await waitFor(() => screen.getByRole("button", { name: "Add from your tailnet" })));
    const form = screen.getByRole("form", { name: "Add a remote from your tailnet" });
    fireEvent.change(await waitFor(() => within(form).getByLabelText(/Machine on your tailnet/)), {
      target: { value: "nBuild1" },
    });
    const add = () => within(form).getByRole("button", { name: "Add to configuration" });
    fireEvent.change(within(form).getByLabelText(/^Serverremotes\.destination$/), {
      target: { value: "ci@elsewhere.example" },
    });
    expect(add().getAttribute("title")).toMatch(/must stay the machine picked/);
    fireEvent.change(within(form).getByLabelText(/^Serverremotes\.destination$/), {
      target: { value: "ci@build-1.example-tailnet.ts.net" },
    });
    fireEvent.change(within(form).getByLabelText(/^Id/), { target: { value: "old-box" } });
    expect(add().getAttribute("title")).toMatch(/already points somewhere else/);
    fireEvent.click(add());
    expect(studio.edits).toEqual([]);
  });

  it("adds nothing when the machine is not the same one on the tailnet at the click", async () => {
    show({
      flag: true,
      machines: [
        { state: "running", machines: [machine()] },
        { state: "running", machines: [machine({ name: "renamed.example-tailnet.ts.net" })] },
      ],
    });
    fireEvent.click(await waitFor(() => screen.getByRole("button", { name: "Add from your tailnet" })));
    const form = screen.getByRole("form", { name: "Add a remote from your tailnet" });
    fireEvent.change(await waitFor(() => within(form).getByLabelText(/Machine on your tailnet/)), {
      target: { value: "nBuild1" },
    });
    fireEvent.click(within(form).getByRole("button", { name: "Add to configuration" }));
    await waitFor(() => expect(within(form).getByText(/no longer that machine/)).toBeTruthy());
    expect(studio.edits).toEqual([]);
  });

  it("enrolls with the tailnet's keys through main, sending no host key, and shows which were pinned", async () => {
    const { typed, tailnetSent } = show({ flag: true, remotes: [remote()] });
    fireEvent.click(await waitFor(() => screen.getByRole("button", { name: "Enroll build-1" })));
    const form = screen.getByRole("form", { name: "Enroll remote build-1" });
    fireEvent.click(within(form).getByLabelText("Use the keys your tailnet advertises"));
    expect(within(form).queryByLabelText(/Host key fingerprint/)).toBeNull();
    fireEvent.click(within(form).getByRole("button", { name: "Enroll remote" }));
    await waitFor(() => expect(tailnetSent).toEqual([{ id: "build-1", jumpHostKeys: [] }]));
    expect(typed).toEqual([]);
    await waitFor(() => expect(screen.getByText(/Pinned from the host keys your tailnet advertises/)).toBeTruthy());
  });

  it("shows main's refusal when the tailnet advertises no keys, and stays not enrolled", async () => {
    show({
      flag: true,
      remotes: [remote()],
      fromTailnet: async () => ({
        ok: false,
        error: { code: "DELEGATION_REFUSED", message: "build-1.example-tailnet.ts.net advertises no SSH host keys" },
      }),
    });
    fireEvent.click(await waitFor(() => screen.getByRole("button", { name: "Enroll build-1" })));
    const form = screen.getByRole("form", { name: "Enroll remote build-1" });
    fireEvent.click(within(form).getByLabelText("Use the keys your tailnet advertises"));
    fireEvent.click(within(form).getByRole("button", { name: "Enroll remote" }));
    await waitFor(() => expect(within(form).getByText(/advertises no SSH host keys/)).toBeTruthy());
    expect(screen.getByText("not enrolled")).toBeTruthy();
  });
});
