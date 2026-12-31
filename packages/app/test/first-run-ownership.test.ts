/** Real filesystem evidence and app recreation: uncertainty never becomes a second startup. */
import { mkdtemp, mkdir, readFile, readdir, rm, rename, link, symlink, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, expect, it, vi } from "vitest";
import type { IpcMainInvokeEvent } from "electron";
import { PROTOCOL_VERSION, type HelloResult } from "@orrery/protocol";
import { DaemonClient } from "../src/client/daemon-client.js";
import type { DaemonSubscription } from "../src/client/subscription.js";
import type { BundledDaemon } from "../src/main/daemon-process.js";
import { Workspace, type WorkspaceDeps } from "../src/main/workspace.js";
import {
  OWNERSHIP_ANCHOR,
  OWNERSHIP_DIRECTORY,
  FirstRunOwnershipRefusal,
  FOLDED_REBIND,
  foldRebinds,
  hash,
  inspectFirstRunOwnership,
  reserveFirstRunOwnership,
} from "../src/main/first-run/ownership.js";
import { bindQuiescentConfiguration } from "../src/main/first-run/recovery.js";
import { installFirstRunIPC } from "../src/main/first-run/ipc.js";
import { syntheticFirstRunWriter } from "./fixtures/synthetic-first-run-writer.js";
import { FirstRunSetup } from "../src/main/first-run/setup.js";

const roots: string[] = [];
it.each([true, false])(
  "IPC exposes the safe reconciliation route through the setup wrapper (%s)",
  async (ownership) => {
    const handlers = new Map<string, (event: IpcMainInvokeEvent, input: unknown, epoch: number) => unknown>();
    const setup = new FirstRunSetup({
      home: tmpdir(),
      receiptPath: "/unused/receipt.json",
      choose: async () => {
        throw ownership ? new FirstRunOwnershipRefusal() : new Error("sensitive raw startup failure");
      },
      current: () => false,
      prepareConnection: async () => {
        throw new Error("unused");
      },
    });
    installFirstRunIPC(setup, {
      ipc: {
        handle: (channel, listener) => {
          handlers.set(channel, listener);
        },
      },
      ready: async () => {},
      held: () => false,
      capture: () => () => {},
      connect: (check) => setup.connect(check),
    });
    // Exercise the real setup operation wrapper before the IPC error boundary.
    const result = await handlers.get("orrery:workspace.firstRun.choose")!({} as IpcMainInvokeEvent, undefined, 0);
    expect(result).toMatchObject({
      ok: false,
      error: {
        code: "AGENT_TRANSPORT",
        message: ownership
          ? expect.stringContaining("Review same-boot recovery")
          : expect.stringContaining("Project setup could not verify"),
      },
    });
    expect(JSON.stringify(result)).not.toContain("sensitive raw startup failure");
  },
);
afterEach(async () => {
  for (const root of roots.splice(0)) await rm(root, { recursive: true, force: true });
});
async function selected() {
  const path = await mkdtemp(join(tmpdir(), "orrery-durable-first-run-"));
  roots.push(path);
  await writeFile(join(path, "orrery.config.yaml"), "synthetic config\n");
  return path;
}
function child(path: string, pid = 123) {
  let exited = false;
  const stop = vi.fn(async () => {
    exited = true;
  });
  const daemon: BundledDaemon = {
    url: "http://127.0.0.1:7654",
    pid,
    tokenFile: join(path, "auth", "local-client.token"),
    get exited() {
      return exited;
    },
    stop,
  };
  return {
    daemon,
    stop,
    exit: () => {
      exited = true;
    },
  };
}
const hello = (path: string): HelloResult => ({
  protocol: PROTOCOL_VERSION,
  orreryVersion: "test",
  capabilities: ["runs.read", "runs.control", "runs.subscribe"],
  identity: {
    workspaceId: "11111111-1111-4111-8111-111111111111",
    instanceId: "22222222-2222-4222-8222-222222222222",
  },
  processId: 123,
  storeDir: join(path, ".orrery"),
});
function app(path: string, options: Partial<WorkspaceDeps> = {}) {
  const owned = child(path);
  const start = vi.fn<WorkspaceDeps["start"]>().mockImplementation(async () => {
    syntheticFirstRunWriter(path, 123);
    return owned.daemon;
  });
  const subscribe = vi.fn(() => ({ close: vi.fn() }) as unknown as DaemonSubscription);
  const client = vi.fn((url: string) => new DaemonClient(url));
  const workspace = new Workspace({
    findEntry: () => "/synthetic-bundle.mjs",
    start,
    client,
    subscribe,
    onSwitch: () => {},
    onSnapshot: () => {},
    onDaemonGone: () => {},
    defaultPath: () => undefined,
    defaultUrl: "http://127.0.0.1:6722",
    ...options,
  });
  return { workspace, start, subscribe, client, ...owned };
}
const attempt = (path: string, name = "000001") => join(path, OWNERSHIP_DIRECTORY, name);
async function evidence(path: string) {
  const result: Record<string, string> = {};
  result[OWNERSHIP_ANCHOR] = await readFile(join(path, OWNERSHIP_ANCHOR), "utf8");
  for (const name of await readdir(join(path, OWNERSHIP_DIRECTORY))) {
    for (const file of await readdir(attempt(path, name)))
      result[`${name}/${file}`] = await readFile(join(attempt(path, name), file), "utf8");
  }
  return result;
}

it("persists the reservation before startup, and app recreation cannot retry interrupted startup", async () => {
  const path = await selected();
  const first = app(path, {
    start: async () => {
      expect(await readdir(attempt(path))).toEqual(["claim.json"]);
      throw new Error("startup result lost");
    },
  });
  await expect(first.workspace.prepareFirstRunConnection(path)).rejects.toThrow("Review same-boot recovery");
  const before = await evidence(path);
  await first.workspace.close();
  const second = app(path);
  await expect(second.workspace.prepareFirstRunConnection(path)).rejects.toThrow("ownership requires reconciliation");
  await expect(second.workspace.prepareFirstRunConnection(path)).rejects.toThrow("ownership requires reconciliation");
  expect(second.start).not.toHaveBeenCalled();
  expect(second.subscribe).not.toHaveBeenCalled();
  expect(await evidence(path)).toEqual(before);
});

it.each(["timeout", "throw"])(
  "uncertain %s cleanup remains reserved after recreation and blocks read-only/legacy starts",
  async (kind) => {
    const path = await selected();
    const first = app(path);
    first.stop.mockImplementation(async () => {
      if (kind === "throw") throw new Error("uncertain cleanup");
    });
    const candidate = await first.workspace.prepareFirstRunConnection(path);
    await expect(candidate.dispose()).rejects.toThrow();
    await candidate.dispose();
    await first.workspace.close().catch(() => {});
    const before = await evidence(path);
    const second = app(path, { defaultPath: () => path });
    await expect(second.workspace.prepareFirstRunConnection(path)).rejects.toThrow("reconciliation");
    await expect(second.workspace.open(join(path, ".orrery"))).rejects.toThrow("reconciliation");
    await expect(second.workspace.prepareConnection(null)).rejects.toThrow("reconciliation");
    await expect(second.workspace.connect()).rejects.toThrow("reconciliation");
    const storeAlias = app(path, { defaultPath: () => join(path, ".orrery") });
    await expect(storeAlias.workspace.prepareConnection(null)).rejects.toThrow("reconciliation");
    expect(storeAlias.start).not.toHaveBeenCalled();
    const nested = app(path, { defaultPath: () => join(path, "nested") });
    await expect(nested.workspace.prepareConnection(null)).rejects.toThrow("reconciliation");
    expect(nested.start).not.toHaveBeenCalled();
    expect(second.start).not.toHaveBeenCalled();
    expect(second.subscribe).not.toHaveBeenCalled();
    expect(before["000001/terminal.json"]).toBeUndefined();
    expect(await evidence(path)).toEqual(before);
  },
);

it("active and parked owners block a competing recreated app without disturbing its remote target", async () => {
  const path = await selected();
  const first = app(path);
  (await first.workspace.prepareFirstRunConnection(path)).activate(hello(path));
  const second = app(path, { savedUrl: "http://remote:6722" });
  await second.workspace.connect();
  const target = second.workspace.connectionTarget,
    client = second.workspace.client,
    stream = second.workspace.subscription;
  await expect(second.workspace.prepareFirstRunConnection(path)).rejects.toThrow("reconciliation");
  expect(second.workspace.connectionTarget).toEqual(target);
  expect(second.workspace.client).toBe(client);
  expect(second.workspace.subscription).toBe(stream);
  expect(second.start).not.toHaveBeenCalled();
  const remote = await first.workspace.prepareConnection("http://remote:6722");
  remote.activate(hello(path));
  await expect(app(path).workspace.prepareFirstRunConnection(path)).rejects.toThrow("reconciliation");
  const back = await first.workspace.prepareFirstRunConnection(path);
  back.activate(hello(path));
  expect(first.start).toHaveBeenCalledOnce();
  await first.workspace.close();
  await second.workspace.close();
});

it("confirmed direct-child termination permits a new app attempt while retaining all prior evidence", async () => {
  const path = await selected();
  const first = app(path);
  (await first.workspace.prepareFirstRunConnection(path)).activate(hello(path));
  await first.workspace.close();
  const before = await evidence(path);
  expect(before["000001/terminal.json"]).toContain("direct-child-terminal");
  const second = app(path);
  const candidate = await second.workspace.prepareFirstRunConnection(path);
  for (const [name, text] of Object.entries(before)) expect((await evidence(path))[name]).toBe(text);
  await candidate.dispose();
  await candidate.dispose();
  expect(second.stop).toHaveBeenCalledOnce();
  expect(await readdir(join(path, OWNERSHIP_DIRECTORY))).toEqual(["000001", "000002"]);
  await second.workspace.close();
});

it("an exit callback alone cannot settle ownership without matching direct-child terminal fields", async () => {
  const path = await selected();
  const first = app(path);
  (await first.workspace.prepareFirstRunConnection(path)).activate(hello(path));
  first.start.mock.calls[0]![0].onExit({ code: 0, signal: null, output: "" });
  expect((await evidence(path))["000001/terminal.json"]).toBeUndefined();
  await expect(app(path).workspace.prepareFirstRunConnection(path)).rejects.toThrow("reconciliation");
  first.exit();
  first.start.mock.calls[0]![0].onExit({ code: 0, signal: null, output: "" });
  const next = app(path);
  await (await next.workspace.prepareFirstRunConnection(path)).dispose();
});

it("app loss before persisting even an otherwise terminal child exit leaves relaunch blocked", async () => {
  const path = await selected();
  const lostApp = app(path);
  (await lostApp.workspace.prepareFirstRunConnection(path)).activate(hello(path));
  // The OS terminates the child after the app is gone; no surviving app callback/cleanup records it.
  lostApp.exit();
  const before = await evidence(path);
  const relaunched = app(path);
  await expect(relaunched.workspace.prepareFirstRunConnection(path)).rejects.toThrow("Review same-boot recovery");
  expect(relaunched.start).not.toHaveBeenCalled();
  expect(before["000001/terminal.json"]).toBeUndefined();
  expect(await evidence(path)).toEqual(before);
});

it("a stale prior terminal marker cannot release a new attempt even with the same PID and identity", async () => {
  const path = await selected();
  const first = app(path);
  (await first.workspace.prepareFirstRunConnection(path)).activate(hello(path));
  await first.workspace.close();
  const stale = await readFile(join(attempt(path), "terminal.json"), "utf8");
  const second = app(path);
  (await second.workspace.prepareFirstRunConnection(path)).activate(hello(path));
  await writeFile(join(attempt(path, "000002"), "terminal.json"), stale);
  await expect(app(path).workspace.prepareFirstRunConnection(path)).rejects.toThrow("reconciliation");
  expect(await readFile(join(attempt(path, "000002"), "terminal.json"), "utf8")).toBe(stale);
});

it("a transplanted journal and anchor cannot establish ownership of another workspace", async () => {
  const original = await selected(),
    other = await selected();
  reserveFirstRunOwnership(original);
  await rename(join(original, OWNERSHIP_DIRECTORY), join(other, OWNERSHIP_DIRECTORY));
  await rename(join(original, OWNERSHIP_ANCHOR), join(other, OWNERSHIP_ANCHOR));
  const next = app(other);
  await expect(next.workspace.prepareFirstRunConnection(other)).rejects.toThrow("reconciliation");
  expect(next.start).not.toHaveBeenCalled();
});

it("a late startup result after quit settles only when its own exit is actually observed", async () => {
  const path = await selected();
  let finish!: (daemon: BundledDaemon) => void;
  const first = app(path, {
    start: () =>
      new Promise((resolve) => {
        finish = resolve;
      }),
  });
  first.stop.mockImplementation(async () => {});
  const preparing = first.workspace.prepareFirstRunConnection(path);
  const refused = expect(preparing).rejects.toThrow("changed");
  await first.workspace.close();
  syntheticFirstRunWriter(path, 123);
  finish(first.daemon);
  await refused;
  await expect(app(path).workspace.prepareFirstRunConnection(path)).rejects.toThrow("reconciliation");
  expect((await evidence(path))["000001/terminal.json"]).toBeUndefined();
});

it.each(["anchor", "journal", "claim.json", "child.json", "identity.json", "terminal.json"])(
  "missing %s evidence fails closed and is never regenerated",
  async (missing) => {
    const path = await selected();
    const first = app(path);
    (await first.workspace.prepareFirstRunConnection(path)).activate(hello(path));
    await first.workspace.close();
    await rm(
      missing === "anchor"
        ? join(path, OWNERSHIP_ANCHOR)
        : missing === "journal"
          ? join(path, OWNERSHIP_DIRECTORY)
          : join(attempt(path), missing),
      { recursive: true },
    );
    const next = app(path);
    await expect(next.workspace.prepareFirstRunConnection(path)).rejects.toThrow("reconciliation");
    expect(next.start).not.toHaveBeenCalled();
  },
);

it.each([
  "malformed",
  "wrong-reservation",
  "wrong-child",
  "wrong-identity",
  "changed-config",
  "extra-file",
  "journal-replaced",
])("%s evidence refuses a new attempt without deleting or repairing it", async (kind) => {
  const path = await selected();
  const first = app(path);
  (await first.workspace.prepareFirstRunConnection(path)).activate(hello(path));
  await first.workspace.close();
  const terminal = join(attempt(path), "terminal.json");
  if (kind === "malformed") await writeFile(terminal, "{");
  if (kind === "wrong-reservation") {
    const value: unknown = JSON.parse(await readFile(terminal, "utf8"));
    await writeFile(
      terminal,
      JSON.stringify({ ...(value as Record<string, unknown>), reservationId: "33333333-3333-4333-8333-333333333333" }),
    );
  }
  if (kind === "wrong-child")
    await writeFile(
      join(attempt(path), "child.json"),
      JSON.stringify({ reservationId: "33333333-3333-4333-8333-333333333333", processId: 124 }),
    );
  if (kind === "wrong-identity") await writeFile(join(attempt(path), "identity.json"), "{}");
  if (kind === "changed-config") await writeFile(join(path, "orrery.config.yaml"), "changed\n");
  if (kind === "extra-file") await writeFile(join(attempt(path), "unexpected"), "preserve");
  if (kind === "journal-replaced") {
    await rename(join(path, OWNERSHIP_DIRECTORY), join(path, "preserved-journal"));
    await mkdir(join(path, OWNERSHIP_DIRECTORY));
  }
  const terminalBefore = kind === "journal-replaced" ? undefined : await readFile(terminal, "utf8");
  const next = app(path);
  await expect(next.workspace.prepareFirstRunConnection(path)).rejects.toThrow("reconciliation");
  expect(next.start).not.toHaveBeenCalled();
  if (terminalBefore !== undefined) expect(await readFile(terminal, "utf8")).toBe(terminalBefore);
});

it.each([".orrery", "auth"])("pre-ledger %s state is preserved and cannot be silently adopted", async (tree) => {
  const path = await selected();
  await mkdir(join(path, tree));
  const next = app(path);
  await expect(next.workspace.prepareFirstRunConnection(path)).rejects.toThrow("reconciliation");
  expect(await readdir(path)).toContain(tree);
  expect(await readdir(path)).not.toContain(OWNERSHIP_DIRECTORY);
  expect(next.start).not.toHaveBeenCalled();
});

it.each(["symlink", "hardlink"])("%s evidence is refused before startup", async (kind) => {
  const path = await selected();
  const claim = reserveFirstRunOwnership(path);
  syntheticFirstRunWriter(path, 123);
  claim.attach(child(path).daemon);
  const file = join(attempt(path), "child.json"),
    copied = join(path, "preserved-child.json");
  await rename(file, copied);
  if (kind === "symlink") await symlink(copied, file);
  else await link(copied, file);
  expect(() => claim.check()).toThrow("reconciliation");
  await expect(app(path).workspace.prepareFirstRunConnection(path)).rejects.toThrow("reconciliation");
});

it("wrong PID/store/instance cannot activate or rewrite the recorded identity", async () => {
  const path = await selected();
  const first = app(path);
  const candidate = await first.workspace.prepareFirstRunConnection(path);
  expect(() => candidate.activate({ ...hello(path), processId: 124 })).toThrow("identity changed");
  expect(() => candidate.activate({ ...hello(path), storeDir: "/other/.orrery" })).toThrow("identity changed");
  candidate.validateActivation(hello(path));
  const before = await readFile(join(attempt(path), "identity.json"), "utf8");
  expect(() =>
    candidate.activate({
      ...hello(path),
      identity: { ...hello(path).identity!, instanceId: "33333333-3333-4333-8333-333333333333" },
    }),
  ).toThrow("reconciliation");
  expect(await readFile(join(attempt(path), "identity.json"), "utf8")).toBe(before);
  await candidate.dispose();
});

it("live evidence tampering blocks repeated Connect and cleanup preserves the uncertain record", async () => {
  const path = await selected();
  const first = app(path);
  (await first.workspace.prepareFirstRunConnection(path)).activate(hello(path));
  await writeFile(join(attempt(path), "child.json"), "{}");
  expect(() => first.workspace.currentFirstRun(path)).toThrow("reconciliation");
  await expect(first.workspace.prepareFirstRunConnection(path)).rejects.toThrow("reconciliation");
  expect(first.stop).not.toHaveBeenCalled();
  await expect(first.workspace.close()).rejects.toThrow("reconciliation");
  expect(await readFile(join(attempt(path), "child.json"), "utf8")).toBe("{}");
  expect((await evidence(path))["000001/terminal.json"]).toBeUndefined();
});

it("no selection, no bundle and explicit remote precedence start no child and create no ownership files", async () => {
  const path = await selected();
  const noSelection = app(path);
  await noSelection.workspace.connect();
  const noBundle = app(path, { findEntry: () => undefined });
  await expect(noBundle.workspace.prepareFirstRunConnection(path)).rejects.toThrow("no bundled daemon");
  const explicit = app(path, { explicitUrl: "http://remote:6722" });
  await expect(explicit.workspace.prepareFirstRunConnection(path)).rejects.toThrow("ORRERY_DAEMON_URL");
  for (const f of [noSelection, noBundle, explicit]) expect(f.start).not.toHaveBeenCalled();
  expect(await readdir(path)).toEqual(["orrery.config.yaml"]);
});

it("update stop retains the captured attempt until safe abort, then settles exact-child evidence", async () => {
  const path = await selected();
  const f = app(path);
  (await f.workspace.prepareFirstRunConnection(path)).activate(hello(path));
  vi.spyOn(f.workspace.client, "maintenance").mockResolvedValue({ ready: true, active: [] });
  await f.workspace.prepareUpdate("exact-update");
  await f.workspace.stopForUpdate("exact-update");
  const before = await evidence(path);
  expect(before["000001/terminal.json"]).toBeUndefined();
  // Even observed old-child exit does not allow a competing app during installer uncertainty.
  const rival = app(path);
  await expect(rival.workspace.prepareFirstRunConnection(path)).rejects.toThrow("reconciliation");
  expect(rival.start).not.toHaveBeenCalled();
  await expect(f.workspace.cancelUpdate("wrong-token")).rejects.toThrow();
  expect(await evidence(path)).toEqual(before);
  // No receipt recovery port: preserve the honest failure, but exact termination is recorded.
  await expect(f.workspace.cancelUpdate("exact-update")).rejects.toThrow();
  expect((await evidence(path))["000001/terminal.json"]).toContain("direct-child-terminal");
  await expect(f.workspace.prepareFirstRunConnection(path)).rejects.toThrow();
  expect(f.start).toHaveBeenCalledOnce();
});

it.each(["returned", "thrown"] as const)(
  "retains exact journal and handle after %s uncertain stop, including late exit and close",
  async (kind) => {
    const path = await selected();
    const f = app(path);
    (await f.workspace.prepareFirstRunConnection(path)).activate(hello(path));
    vi.spyOn(f.workspace.client, "maintenance").mockResolvedValue({ ready: true, active: [] });
    f.stop.mockImplementation(async () => {
      if (kind === "thrown") throw new Error("stop uncertain");
    });
    await f.workspace.prepareUpdate("captured");
    await expect(f.workspace.stopForUpdate("stale")).rejects.toThrow();
    expect(f.stop).not.toHaveBeenCalled();
    await expect(f.workspace.stopForUpdate("captured")).rejects.toThrow();
    const before = await evidence(path);
    await expect(f.workspace.cancelUpdate("captured")).rejects.toThrow("termination is uncertain");
    await expect(f.workspace.prepareUpdate("new-token")).rejects.toThrow("busy");
    await expect(f.workspace.connect()).rejects.toThrow("busy");
    await expect(f.workspace.ready()).rejects.toThrow("admission is closed");
    expect(() => f.workspace.assertEpoch(f.workspace.connectionTarget.epoch)).toThrow("admission is closed");
    f.exit();
    f.start.mock.calls[0]![0].onExit({ code: 0, signal: null, output: "" });
    await expect(f.workspace.stopForUpdate("captured")).rejects.toThrow("already attempted");
    await f.workspace.close();
    expect(await evidence(path)).toEqual(before);
    const rival = app(path);
    await expect(rival.workspace.prepareFirstRunConnection(path)).rejects.toThrow("reconciliation");
    expect(rival.start).not.toHaveBeenCalled();
  },
);
it("rejects changed identity after maintenance and preserves the original attempt", async () => {
  const path = await selected();
  const f = app(path);
  (await f.workspace.prepareFirstRunConnection(path)).activate(hello(path));
  let done!: (result: { ready: boolean; active: [] }) => void;
  vi.spyOn(f.workspace.client, "maintenance").mockImplementation(
    () =>
      new Promise((resolve) => {
        done = resolve;
      }),
  );
  const pending = f.workspace.prepareUpdate("captured");
  await vi.waitFor(() => expect(done).toBeDefined());
  f.workspace.observeHello(f.workspace.client, {
    ...hello(path),
    identity: { ...hello(path).identity!, instanceId: "33333333-3333-4333-8333-333333333333" },
  });
  done({ ready: true, active: [] });
  await expect(pending).rejects.toThrow("target changed");
  const before = await evidence(path);
  await expect(f.workspace.stopForUpdate("captured")).rejects.toThrow("target changed");
  await expect(f.workspace.cancelUpdate("captured")).rejects.toThrow("target changed");
  expect(f.stop).not.toHaveBeenCalled();
  await f.workspace.close();
  expect(await evidence(path)).toEqual(before);
});
it.each(["throw", "wrong-path", "wrong-identity", "uncertain-replacement"] as const)(
  "fails closed on %s recovery and never uses generic reconnect",
  async (kind) => {
    const path = await selected();
    let latePrepare!: (path: string) => Promise<unknown>;
    const f = app(path, {
      recoverFirstRun: async (captured, check, prepare) => {
        expect(captured).toBe(path);
        latePrepare = prepare;
        check();
        if (kind === "throw") throw new Error("receipt refused");
        const candidate = await prepare(kind === "wrong-path" ? join(path, "other") : path);
        if (kind === "uncertain-replacement") {
          await expect(f.workspace.prepareFirstRunConnection(path)).rejects.toThrow("busy");
          await candidate.dispose();
        } else {
          try {
            candidate.activate({
              ...hello(path),
              processId: 124,
              identity: { ...hello(path).identity!, workspaceId: "44444444-4444-4444-8444-444444444444" },
            });
          } finally {
            await candidate.dispose();
          }
        }
      },
    });
    (await f.workspace.prepareFirstRunConnection(path)).activate(hello(path));
    vi.spyOn(f.workspace.client, "maintenance").mockResolvedValue({ ready: true, active: [] });
    await f.workspace.prepareUpdate("captured");
    await f.workspace.stopForUpdate("captured");
    if (kind === "uncertain-replacement" || kind === "wrong-identity") {
      // Distinct replacement handle, never the exited old child.
      const replacement = child(path, 124);
      if (kind === "uncertain-replacement") replacement.stop.mockImplementation(async () => {});
      f.start.mockImplementationOnce(async () => {
        syntheticFirstRunWriter(path, 124);
        return replacement.daemon;
      });
    }
    const generic = vi.spyOn(f.workspace, "connect");
    await expect(f.workspace.cancelUpdate("captured")).rejects.toThrow();
    expect(generic).not.toHaveBeenCalled();
    expect((await evidence(path))["000001/terminal.json"]).toContain("direct-child-terminal");
    await expect(latePrepare(path)).rejects.toThrow();
    await expect(f.workspace.cancelUpdate("captured")).rejects.toThrow();
    await expect(f.workspace.connectLive()).rejects.toThrow("in progress");
    if (kind === "uncertain-replacement") {
      expect((await evidence(path))["000002/terminal.json"]).toBeUndefined();
      const rival = app(path);
      await expect(rival.workspace.prepareFirstRunConnection(path)).rejects.toThrow("reconciliation");
      expect(rival.start).not.toHaveBeenCalled();
    }
  },
);

it.each(["process", "store", "capabilities"] as const)(
  "rejects changed %s facts even when workspace/instance IDs are unchanged",
  async (kind) => {
    const path = await selected();
    const f = app(path);
    (await f.workspace.prepareFirstRunConnection(path)).activate(hello(path));
    vi.spyOn(f.workspace.client, "maintenance").mockResolvedValue({ ready: true, active: [] });
    await f.workspace.prepareUpdate("captured");
    const changed = hello(path);
    if (kind === "process") changed.processId = 999;
    if (kind === "store") changed.storeDir = join(path, "foreign");
    if (kind === "capabilities") changed.capabilities = ["runs.read"];
    f.workspace.observeHello(f.workspace.client, changed);
    const before = await evidence(path);
    await expect(f.workspace.stopForUpdate("captured")).rejects.toThrow("target changed");
    await expect(f.workspace.cancelUpdate("captured")).rejects.toThrow("target changed");
    expect(f.stop).not.toHaveBeenCalled();
    expect(await evidence(path)).toEqual(before);
  },
);
it("a still-held resume response is a failure and duplicate abort cannot issue another maintenance call", async () => {
  const path = await selected();
  const f = app(path);
  (await f.workspace.prepareFirstRunConnection(path)).activate(hello(path));
  const maintenance = vi.spyOn(f.workspace.client, "maintenance").mockResolvedValue({ ready: true, active: [] });
  await f.workspace.prepareUpdate("captured");
  await expect(f.workspace.cancelUpdate("captured")).rejects.toThrow("admission is still held");
  await expect(f.workspace.cancelUpdate("captured")).rejects.toThrow("already attempted");
  expect(maintenance).toHaveBeenCalledTimes(2);
  expect(f.stop).not.toHaveBeenCalled();
  await expect(f.workspace.ready()).rejects.toThrow("admission is closed");
});

it("serializes the exact captured stop and refuses duplicate or late abort while it is pending", async () => {
  const path = await selected();
  const f = app(path);
  (await f.workspace.prepareFirstRunConnection(path)).activate(hello(path));
  vi.spyOn(f.workspace.client, "maintenance").mockResolvedValue({ ready: true, active: [] });
  let finish!: () => void;
  f.stop.mockImplementation(
    () =>
      new Promise((resolve) => {
        finish = () => {
          f.exit();
          resolve();
        };
      }),
  );
  await f.workspace.prepareUpdate("captured");
  const stopping = f.workspace.stopForUpdate("captured");
  await expect(f.workspace.stopForUpdate("captured")).rejects.toThrow("already attempted");
  await expect(f.workspace.cancelUpdate("captured")).rejects.toThrow("already attempted");
  await expect(f.workspace.cancelUpdate("stale")).rejects.toThrow("stale");
  expect(f.stop).toHaveBeenCalledOnce();
  finish();
  await stopping;
  expect((await evidence(path))["000001/terminal.json"]).toBeUndefined();
  // No automatic settlement just because the delayed stop finally supplied exit proof.
  f.start.mock.calls[0]![0].onExit({ code: 0, signal: null, output: "" });
  expect((await evidence(path))["000001/terminal.json"]).toBeUndefined();
});

/** A live owner of a first-run workspace, and a save that it binds. */
async function savingOwner() {
  const path = await selected();
  const owner = reserveFirstRunOwnership(path);
  syntheticFirstRunWriter(path, 123);
  const running = child(path);
  owner.attach(running.daemon);
  let text = "synthetic config\n";
  const save = async (n: number) => {
    const before = hash(text);
    text = `synthetic config ${n}\n`;
    await writeFile(join(path, "orrery.config.yaml"), text);
    owner.rebindConfig!(before, hash(text));
  };
  const bindings = async () => (await readdir(attempt(path))).filter((name) => name.startsWith("config-rebind-"));
  return { path, owner, running, save, bindings, saved: () => hash(text) };
}

it("binds any number of saves without a restart, and the workspace still reopens (#2605)", async () => {
  const f = await savingOwner();
  for (let n = 1; n <= 32; n++) await f.save(n);
  expect(await f.bindings()).toHaveLength(32);
  await f.save(33);
  // The first 32 became one that chains the claim to the 32nd save, as an earlier release reads it too.
  expect(await f.bindings()).toEqual(["config-rebind-000001.json", "config-rebind-000002.json"]);
  const first = JSON.parse(await readFile(join(attempt(f.path), "config-rebind-000001.json"), "utf8")) as unknown;
  expect(first).toMatchObject({ previousHash: hash("synthetic config\n"), savedHash: hash("synthetic config 32\n") });
  for (let n = 34; n <= 80; n++) await f.save(n);
  expect(inspectFirstRunOwnership(f.path, true).effectiveHash).toBe(f.saved());
  f.running.exit();
  expect(f.owner.complete()).toBe(true);
  expect(() => reserveFirstRunOwnership(f.path)).not.toThrow();
});

it("reads and finishes a fold that was interrupted at any step (#2605)", async () => {
  for (const kept of [32, 31, 2, 1]) {
    const f = await savingOwner();
    for (let n = 1; n <= 32; n++) await f.save(n);
    const texts = inspectFirstRunOwnership(f.path, true).latest!.texts;
    const last = JSON.parse(texts["config-rebind-000032.json"]!) as object;
    // As a crash leaves it: the folded record is there and the newest bindings are already gone.
    await writeFile(
      join(attempt(f.path), FOLDED_REBIND),
      JSON.stringify({ ...last, previousHash: hash("synthetic config\n") }) + "\n",
    );
    for (const name of (await f.bindings()).slice(kept, -1)) await rm(join(attempt(f.path), name));
    const read = inspectFirstRunOwnership(f.path, true);
    expect(read.effectiveHash).toBe(f.saved());
    const folded = foldRebinds(read.latest!.attempt, read.latest!.texts);
    expect(Object.keys(folded).filter((name) => name.startsWith("config-rebind-"))).toEqual([
      "config-rebind-000001.json",
    ]);
    expect(inspectFirstRunOwnership(f.path, true).latest!.texts).toEqual(folded);
    expect(inspectFirstRunOwnership(f.path, true).effectiveHash).toBe(f.saved());
  }
});

it("refuses a folded record that does not start at the claim (#2605)", async () => {
  const f = await savingOwner();
  await f.save(1);
  const record = JSON.parse(await readFile(join(attempt(f.path), "config-rebind-000001.json"), "utf8")) as object;
  await writeFile(join(attempt(f.path), FOLDED_REBIND), JSON.stringify({ ...record, previousHash: hash("other") }));
  expect(() => inspectFirstRunOwnership(f.path, true)).toThrow(FirstRunOwnershipRefusal);
});

it("binds a saved configuration for a workspace already stuck at 32 saves (#2605)", async () => {
  const f = await savingOwner();
  for (let n = 1; n <= 32; n++) await f.save(n);
  // The 33rd save, which an earlier release wrote and could not bind.
  await writeFile(join(f.path, "orrery.config.yaml"), "synthetic config 33\n");
  await mkdir(join(f.path, ".orrery"), { recursive: true });
  await bindQuiescentConfiguration(f.path, f.saved(), hash("synthetic config 33\n"), () => {});
  expect(inspectFirstRunOwnership(f.path, true).effectiveHash).toBe(hash("synthetic config 33\n"));
  expect(await f.bindings()).toHaveLength(2);
});
