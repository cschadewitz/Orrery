// @vitest-environment happy-dom
/**
 * Remote daemons from the tailnet (#1229): with the `tailnet-hosts` flag, a remote is picked from
 * this computer's tailnet and put into the configuration draft (optionally into a pool) without
 * YAML, and enrolled with the keys the tailnet advertises, which main reads: the renderer sends
 * no host key then. Without the flag nothing of this is offered.
 */
import { afterEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { RemotesListResultSchema, type RemotesEnrollParams, type RemoteView } from "@orrery/protocol";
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
const BINDING = `sha256:${"a".repeat(64)}`;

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
  /** The daemon lists `remotes.binding` (default), answering with this remote. */
  binds?: boolean;
  bound?: RemoteView;
}) {
  const binds = options.binds ?? true;
  const fake = installBridge({
    connection: {
      state: "live",
      since: AS_OF,
      orreryVersion: HELLO.orreryVersion,
      capabilities: HELLO.capabilities,
      methods: binds ? [...BOTH, "remotes.binding"] : BOTH,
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
    binding: async ({ id }: { id: string }) => {
      const found = options.bound ?? (options.remotes ?? []).find((r) => r.id === id);
      return found
        ? { ok: true, result: { remote: found, binding: BINDING } }
        : { ok: false, error: { code: "CONFIG_INVALID", message: "gone" } };
    },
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
          serverCommand: "/home/casey/.local/share/orrery-server/current/bin/orrery",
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
            serverCommand: "/home/casey/.local/share/orrery-server/current/bin/orrery",
            // Bound to the picked node: delegation dials its current address (#1229).
            tailnet: { node: "nBuild1", name: "build-1.example-tailnet.ts.net" },
          },
        },
        { kind: "insert", path: ["pools", 0, "remotes"], index: 1, value: "build-1" },
      ]),
    );
    expect(screen.queryByRole("form", { name: "Add a remote from your tailnet" })).toBeNull();
  });

  it("makes the first pool and the agent that delegates to it, without YAML", async () => {
    const before = studio.value;
    studio.value = { agents: [{ id: "builders" }] };
    try {
      show({ flag: true });
      fireEvent.click(await waitFor(() => screen.getByRole("button", { name: "Add from your tailnet" })));
      const form = screen.getByRole("form", { name: "Add a remote from your tailnet" });
      fireEvent.change(await waitFor(() => within(form).getByLabelText(/Machine on your tailnet/)), {
        target: { value: "nBuild1" },
      });
      const type = (label: RegExp, value: string) =>
        fireEvent.change(within(form).getByLabelText(label), { target: { value } });
      const add = () => within(form).getByRole("button", { name: "Add to configuration" });
      type(/Add to pool/, "new pool");
      expect(within(form).getByLabelText<HTMLInputElement>(/^New pool/).value).toBe("builders");
      type(/^New pool/, "");
      expect(add().getAttribute("title")).toMatch(/new pool's name/);
      type(/^New pool/, "builders");
      type(/^Workflow to run there/, "build");
      // The agent takes the pool's name unless told otherwise, and another agent has it here.
      expect(add().getAttribute("title")).toMatch(/Another agent has the id builders/);
      type(/^Agent id/, "remote-builder");
      fireEvent.click(add());
      await waitFor(() =>
        expect(studio.edits).toMatchObject([
          { kind: "set", path: ["remotes"], value: [{ id: "build-1" }] },
          { kind: "set", path: ["pools"], value: [{ id: "builders", remotes: ["build-1"] }] },
          {
            kind: "insert",
            path: ["agents"],
            index: 1,
            value: {
              id: "remote-builder",
              type: "orrery-daemon",
              pool: "builders",
              workflow: "build",
              sessionMode: "per-step",
            },
          },
        ]),
      );
    } finally {
      studio.value = before;
    }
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
    // Enabled once the daemon has answered the remote and its binding.
    await waitFor(() =>
      expect(within(form).getByRole("button", { name: "Enroll remote" }).getAttribute("aria-disabled")).toBeNull(),
    );
    expect(within(form).queryByLabelText(/Host key fingerprint/)).toBeNull();
    fireEvent.click(within(form).getByRole("button", { name: "Enroll remote" }));
    await waitFor(() => expect(tailnetSent).toEqual([{ id: "build-1", expect: BINDING, jumpHostKeys: [] }]));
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
    // Enabled once the daemon has answered the remote and its binding.
    await waitFor(() =>
      expect(within(form).getByRole("button", { name: "Enroll remote" }).getAttribute("aria-disabled")).toBeNull(),
    );
    fireEvent.click(within(form).getByRole("button", { name: "Enroll remote" }));
    await waitFor(() => expect(within(form).getByText(/advertises no SSH host keys/)).toBeTruthy());
    expect(screen.getByText("not enrolled")).toBeTruthy();
  });

  it("does not offer the tailnet's keys to a daemon that cannot hold enrollment to a binding", async () => {
    show({ flag: true, binds: false, remotes: [remote()] });
    fireEvent.click(await waitFor(() => screen.getByRole("button", { name: "Enroll build-1" })));
    expect(screen.queryByLabelText("Use the keys your tailnet advertises")).toBeNull();
  });

  it("shows the remote the daemon resolves now and holds a typed enrollment to its binding", async () => {
    // The list was read earlier; the form shows the remote as it is now, and that is what is bound.
    const { typed } = show({
      flag: true,
      remotes: [remote()],
      bound: remote({ pinned: [KEY], destination: "ci@build-1.example-tailnet.ts.net" }),
    });
    fireEvent.click(await waitFor(() => screen.getByRole("button", { name: "Enroll build-1" })));
    const form = screen.getByRole("form", { name: "Enroll remote build-1" });
    await waitFor(() => expect(within(form).getByText(new RegExp(`Already pinned: ${KEY}`))).toBeTruthy());
    fireEvent.click(within(form).getByRole("button", { name: "Enroll remote" }));
    await waitFor(() => expect(typed).toEqual([{ id: "build-1", expect: BINDING, hostKeys: [], jumpHostKeys: [] }]));
  });

  it("enrolls nothing while the remote cannot be read again", async () => {
    const { typed, tailnetSent } = show({
      flag: true,
      remotes: [remote({ id: "gone", pinned: [KEY] })],
    });
    // The binding read answers that the remote is gone; the button stays disabled with why.
    (window.orrery.remotes as { binding: unknown }).binding = async () => ({
      ok: false,
      error: { code: "CONFIG_INVALID", message: "gone" },
    });
    fireEvent.click(await waitFor(() => screen.getByRole("button", { name: "Enroll gone" })));
    const form = screen.getByRole("form", { name: "Enroll remote gone" });
    const submit = within(form).getByRole("button", { name: "Enroll remote" });
    await waitFor(() => expect(submit.getAttribute("title")).toMatch(/could not be read again/));
    fireEvent.click(submit);
    expect(typed).toEqual([]);
    expect(tailnetSent).toEqual([]);
  });
});
