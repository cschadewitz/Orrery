/** Real temporary directory/Git setup tests with synthetic native connection candidates. No daemon or provider runs. */
import { execFileSync } from "node:child_process";
import { createHash, randomUUID } from "node:crypto";
import { chmod, mkdtemp, mkdir, readFile, readdir, rename, rm, symlink, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, it, vi } from "vitest";
import { parse as parseYaml, stringify as stringifyYaml } from "yaml";
import { OrreryConfigSchema } from "../../core/src/config.js";
import { PROTOCOL_VERSION, type ConfigSetResult, type HelloResult } from "@orrery/protocol";
import type { DaemonClient } from "../src/client/daemon-client.js";
import { FIRST_RUN_SAMPLE, FIRST_RUN_SAMPLE_FILES } from "../src/first-run-sample.js";
import {
  FIRST_RUN_CONFIG,
  FIRST_RUN_STORE_DIR,
  FIRST_RUN_TEMPLATE_PATTERNS,
  FIRST_RUN_WORKFLOW_PATTERNS,
  FirstRunSetup,
  LEGACY_FIRST_RUN_CONFIG,
  UNBOUND_CONFIGURATION,
  type FirstRunDeps,
} from "../src/main/first-run/setup.js";
import { SavedConfiguration } from "../src/main/first-run/settle-save.js";
import { ownedDirectory } from "../src/main/first-run/directories.js";

// A passthrough mock: tests can run a hook just before setup re-checks a directory identity (#1375 review).
const identityHook = vi.hoisted(() => ({ before: undefined as ((path: string) => Promise<void>) | undefined }));
vi.mock("../src/main/first-run/directories.js", async (importOriginal) => {
  const real = await importOriginal<typeof import("../src/main/first-run/directories.js")>();
  return {
    ...real,
    ownedDirectory: async (...args: Parameters<typeof real.ownedDirectory>) => {
      await identityHook.before?.(args[0]);
      return real.ownedDirectory(...args);
    },
  };
});
import { syntheticFirstRunWriter } from "./fixtures/synthetic-first-run-writer.js";
import { FirstRunOwnershipRefusal } from "../src/main/first-run/ownership.js";
import { selectFenceDirectory } from "../../protocol/test/fixtures/fence-ports.js";

const dirs: string[] = [];
afterEach(async () => {
  identityHook.before = undefined;
  vi.unstubAllEnvs();
  for (const dir of dirs.splice(0)) await rm(dir, { recursive: true, force: true });
});
async function rig() {
  const root = await mkdtemp(join(process.cwd(), ".orrery-first-run-test-"));
  dirs.push(root);
  const home = join(root, "Home"),
    project = join(root, "Sample α project"),
    workspace = join(root, "App β workspace");
  for (const path of [home, project, workspace]) await mkdir(path);
  // Its first-run fence port lies outside kernel autobind (#1088).
  await selectFenceDirectory(workspace, [], { firstRun: true });
  const git = (...args: string[]) =>
    execFileSync("git", ["-C", project, ...args], { encoding: "utf8", stdio: "pipe" }).trim();
  git("init", "-b", "prepared");
  await writeFile(join(project, "sentinel.txt"), "unchanged synthetic project\n");
  git("add", "sentinel.txt");
  git(
    "-c",
    "user.name=Fixture",
    "-c",
    "user.email=fixture@example.invalid",
    "commit",
    "--no-gpg-sign",
    "-m",
    "synthetic fixture",
  );
  let epoch = 1;
  let active = false;
  const assertCurrent = () => {
    if (epoch !== 1) throw new Error("stale epoch");
  };
  const choose = vi.fn<FirstRunDeps["choose"]>().mockResolvedValueOnce(project).mockResolvedValueOnce(workspace);
  const hello: HelloResult = {
    protocol: PROTOCOL_VERSION,
    orreryVersion: "fixture",
    capabilities: ["runs.read", "runs.control", "runs.subscribe"],
    identity: {
      workspaceId: "11111111-1111-4111-8111-111111111111",
      instanceId: "22222222-2222-4222-8222-222222222222",
    },
    storeDir: join(workspace, ".orrery"),
    processId: 123,
  };
  const handshake = vi.fn().mockResolvedValue(hello);
  const discovery = { target: hello.identity!, authentication: "credential", operations: ["operator.admitRun"] };
  const client = {
    hello: handshake,
    call: vi.fn().mockResolvedValue(discovery),
    withCapturedAuthentication: () => client,
  };
  const dispose = vi.fn(async () => {});
  const activate = vi.fn(() => {
    active = true;
  });
  const prepareConnection = vi.fn<FirstRunDeps["prepareConnection"]>().mockResolvedValue({
    expectedProcessId: 123,
    client: client as unknown as DaemonClient,
    activate,
    dispose,
    check: assertCurrent,
  });
  const deps: FirstRunDeps = {
    home,
    receiptPath: join(root, "profile", "first-run.json"),
    choose,
    prepareConnection,
    current: () => active,
  };
  const setup = new FirstRunSetup(deps);
  const prepare = async () => {
    const selected = await setup.choose(assertCurrent);
    if (selected.state !== "review") throw new Error("expected review");
    return setup.prepare(selected.review.id, assertCurrent);
  };
  return {
    root,
    project,
    workspace,
    home,
    git,
    setup,
    deps,
    choose,
    hello,
    discovery,
    handshake,
    dispose,
    activate,
    prepareConnection,
    prepare,
    assertCurrent,
    changeEpoch: () => {
      epoch = 2;
    },
  };
}

describe.skipIf(typeof process.getuid !== "function")("dedicated first-run project selection", () => {
  it("reopens a workspace set up before the rename, under its old config and store names, and sets up new ones under the new names", async () => {
    const f = await rig();
    await f.prepare();
    // New setups write only the new config name, naming only the new store directory.
    const names = await readdir(f.workspace);
    expect(names).toContain(FIRST_RUN_CONFIG);
    if (LEGACY_FIRST_RUN_CONFIG !== FIRST_RUN_CONFIG) expect(names).not.toContain(LEGACY_FIRST_RUN_CONFIG);
    const written = parseYaml(await readFile(join(f.workspace, FIRST_RUN_CONFIG), "utf8")) as { storeDir: string };
    expect(written.storeDir).toBe(FIRST_RUN_STORE_DIR);
    // Turn it into what a pre-rename app left: the old config name, naming the old store
    // directory, and a receipt keyed by the old name with that file's digest.
    // A pre-rename app also left its ownership journal under the old name, which is how the
    // protocol's firstRunLayout tells the workspace's names apart.
    const legacyStore = ".orca"; // rename-keep: the store directory a pre-rename workspace has
    await mkdir(join(f.workspace, ".orca-first-run-ownership"), { mode: 0o700 }); // rename-keep: its journal
    const legacyText = JSON.stringify({ ...written, storeDir: legacyStore }, null, 2) + "\n";
    await rm(join(f.workspace, FIRST_RUN_CONFIG));
    await writeFile(join(f.workspace, LEGACY_FIRST_RUN_CONFIG), legacyText, { mode: 0o600 });
    await mkdir(join(f.workspace, legacyStore), { mode: 0o700 });
    const receipt = JSON.parse(await readFile(f.deps.receiptPath, "utf8")) as { files: Record<string, string> };
    const { [FIRST_RUN_CONFIG]: _current, ...sample } = receipt.files;
    const digest = createHash("sha256").update(legacyText).digest("hex");
    receipt.files = { ...sample, [LEGACY_FIRST_RUN_CONFIG]: digest };
    await writeFile(f.deps.receiptPath, JSON.stringify(receipt) + "\n", { mode: 0o600 });
    f.handshake.mockResolvedValue({ ...f.hello, storeDir: join(f.workspace, legacyStore) });

    expect(await f.setup.status()).toMatchObject({ state: "prepared", workspace: f.workspace });
    await f.setup.connect(f.assertCurrent);
    expect(f.activate).toHaveBeenCalledOnce();
    // Nothing was renamed or rewritten in the workspace.
    expect(await readFile(join(f.workspace, LEGACY_FIRST_RUN_CONFIG), "utf8")).toBe(legacyText);
    // A changed legacy config is still refused, as the new one would be.
    await writeFile(join(f.workspace, LEGACY_FIRST_RUN_CONFIG), legacyText + "\n");
    expect(await f.setup.status()).toMatchObject({ state: "selection-required" });
  });
  it("refuses a mixed-name workspace whose on-disk layout is not the one its receipt was bound under (#2192)", async () => {
    // The receipt names the old config, but the workspace also holds the new config and no old
    // ownership, so launch would take the new names: it must refuse, not start another config.
    const a = await rig();
    await a.prepare();
    const written = await readFile(join(a.workspace, FIRST_RUN_CONFIG), "utf8");
    await writeFile(join(a.workspace, LEGACY_FIRST_RUN_CONFIG), written, { mode: 0o600 });
    const receiptA = JSON.parse(await readFile(a.deps.receiptPath, "utf8")) as { files: Record<string, string> };
    const { [FIRST_RUN_CONFIG]: digestA, ...restA } = receiptA.files;
    receiptA.files = { ...restA, [LEGACY_FIRST_RUN_CONFIG]: digestA! };
    await writeFile(a.deps.receiptPath, JSON.stringify(receiptA) + "\n", { mode: 0o600 });
    expect(await a.setup.status()).toMatchObject({ state: "selection-required" });
    await expect(a.setup.connect(a.assertCurrent)).rejects.toThrow();
    expect(a.activate).not.toHaveBeenCalled();

    // The receipt names the new config, but only old ownership is on disk, so launch would take
    // the old config and store: it must refuse as well.
    const b = await rig();
    await b.prepare();
    for (const name of await readdir(b.workspace))
      if (name.startsWith(".orrery-first-run-ownership")) await rm(join(b.workspace, name), { recursive: true });
    await mkdir(join(b.workspace, ".orca-first-run-ownership"), { mode: 0o700 }); // rename-keep: old journal
    expect(await b.setup.status()).toMatchObject({ state: "selection-required" });
    await expect(b.setup.connect(b.assertCurrent)).rejects.toThrow();
    expect(b.activate).not.toHaveBeenCalled();
  });
  it("binds update recovery to the exact saved workspace before consulting current or creating a candidate", async () => {
    const f = await rig();
    await f.prepare();
    const prepareConnection = vi.fn((path: string) => f.deps.prepareConnection(path));
    const current = vi.spyOn(f.deps, "current");
    await expect(
      f.setup.connect(f.assertCurrent, {
        workspace: join(f.workspace, "other"),
        prepareConnection,
      }),
    ).rejects.toThrow();
    expect(current).not.toHaveBeenCalled();
    expect(prepareConnection).not.toHaveBeenCalled();
    expect(f.prepareConnection).not.toHaveBeenCalled();
    await f.setup.connect(f.assertCurrent, { workspace: f.workspace, prepareConnection });
    expect(prepareConnection).toHaveBeenCalledExactlyOnceWith(f.workspace);
    expect(f.activate).toHaveBeenCalledOnce();
  });
  it("rechecks recovery cancellation after authentication and disposes without activation", async () => {
    const f = await rig();
    await f.prepare();
    const before = await readFile(f.deps.receiptPath, "utf8");
    let finish!: (hello: HelloResult) => void;
    f.handshake.mockImplementationOnce(
      () =>
        new Promise((resolve) => {
          finish = resolve;
        }),
    );
    const pending = f.setup.connect(f.assertCurrent, {
      workspace: f.workspace,
      prepareConnection: (path) => f.deps.prepareConnection(path),
    });
    const refused = expect(pending).rejects.toThrow();
    await vi.waitFor(() => expect(f.handshake).toHaveBeenCalledOnce());
    f.changeEpoch();
    finish(f.hello);
    await refused;
    expect(f.activate).not.toHaveBeenCalled();
    expect(f.dispose).toHaveBeenCalledOnce();
    expect(await readFile(f.deps.receiptPath, "utf8")).toBe(before);
  });
  it("enrolls the reviewed workspace before configuration writes and refuses failed enrollment", async () => {
    const f = await rig();
    const enroll = vi.fn(async (path: string) => {
      expect(path).toBe(f.workspace);
      expect(await readdir(path)).toEqual([]);
      throw new Error("Enrollment did not settle");
    });
    f.deps.enroll = enroll;
    await expect(f.prepare()).rejects.toThrow("Project setup could not verify");
    expect(enroll).toHaveBeenCalledOnce();
    expect(await readdir(f.workspace)).toEqual([]);
    expect(f.prepareConnection).not.toHaveBeenCalled();
  });
  it.each(["first-run", "workflows", "templates"] as const)(
    "refuses when the workspace is replaced just before creating %s and writes nothing into the replacement",
    async (folder) => {
      const f = await rig();
      const created = { "first-run": [], workflows: ["first-run"], templates: ["first-run", "workflows"] }[folder];
      const selected = await f.setup.choose(f.assertCurrent);
      if (selected.state !== "review") throw new Error("expected review");
      // The first workspace check in prepare is the review comparison; the next ones guard each new folder.
      let checks = 0;
      let swapped = false;
      identityHook.before = async (path) => {
        if (swapped || path !== f.workspace || ++checks === 1) return;
        const entries = (await readdir(f.workspace)).sort();
        if (JSON.stringify(entries) !== JSON.stringify(created)) return;
        swapped = true;
        await rename(f.workspace, `${f.workspace}.old`);
        await mkdir(f.workspace);
      };
      await expect(f.setup.prepare(selected.review.id, f.assertCurrent)).rejects.toThrow(
        "changed while setup was writing",
      );
      expect(swapped).toBe(true);
      expect(await readdir(f.workspace)).toEqual([]);
      expect((await readdir(`${f.workspace}.old`)).sort()).toEqual(created);
      await expect(readFile(f.deps.receiptPath, "utf8")).rejects.toThrow();
      expect(f.prepareConnection).not.toHaveBeenCalled();
    },
  );
  it("says that a port is in use, and prepares the same review when asked again (#2782)", async () => {
    const f = await rig();
    f.deps.enroll = vi
      .fn<NonNullable<FirstRunDeps["enroll"]>>()
      .mockRejectedValueOnce(Object.assign(new Error("listen EADDRINUSE"), { code: "EADDRINUSE" }))
      .mockResolvedValueOnce(undefined);
    const selected = await f.setup.choose(() => {});
    if (selected.state !== "review") throw new Error("expected review");
    const refused = f.setup.prepare(selected.review.id, () => {});
    await expect(refused).rejects.toThrow(/port .* is in use by another program\. Try again in a moment\./);
    expect(await readdir(f.workspace)).toEqual([]);
    expect(await f.setup.prepare(selected.review.id, () => {})).toMatchObject({ state: "prepared" });
  });
  it("writes configuration only after reviewed-root enrollment has settled", async () => {
    const f = await rig();
    const enroll = vi.fn(async (path: string) => {
      expect(await readdir(path)).toEqual([]);
      await writeFile(join(path, ".orca-update-window.json"), "fixture enrollment anchor\n", { mode: 0o600 }); // rename-keep: mirrors protocol's update-window guard, which keeps its pre-rename name
    });
    f.deps.enroll = enroll;
    await f.prepare();
    expect(enroll).toHaveBeenCalledOnce();
    expect(await readFile(join(f.workspace, ".orca-update-window.json"), "utf8")).toBe("fixture enrollment anchor\n"); // rename-keep: mirrors protocol's update-window guard, which keeps its pre-rename name
    expect(await readdir(f.workspace)).toContain("orrery.config.yaml");
    expect(f.prepareConnection).not.toHaveBeenCalled();
  });
  it.each(["current", "prepare", "hello", "dispose"] as const)(
    "preserves ownership reconciliation refusal from %s through the setup wrapper",
    async (stage) => {
      const f = await rig();
      await f.prepare();
      const refusal = new FirstRunOwnershipRefusal();
      const fail = () => {
        throw refusal;
      };
      if (stage === "current") f.deps.current = fail;
      if (stage === "prepare") f.prepareConnection.mockRejectedValueOnce(refusal);
      if (stage === "hello") f.handshake.mockRejectedValueOnce(refusal);
      if (stage === "dispose") {
        f.handshake.mockRejectedValueOnce(new Error("synthetic handshake failure"));
        f.dispose.mockImplementationOnce(fail);
      }
      await expect(f.setup.connect(f.assertCurrent)).rejects.toBe(refusal);
      expect(f.activate).not.toHaveBeenCalled();
      expect(f.setup.isBusy).toBe(false);
    },
  );
  it.each([".orrery", "auth", ".orrery/nested"])(
    "refuses redirected %s before spawning and preserves the external directory",
    async (name) => {
      const f = await rig();
      await f.prepare();
      if (name.includes("/")) await mkdir(join(f.workspace, ".orrery"));
      await symlink(f.project, join(f.workspace, name), "dir");
      expect((await f.setup.status()).state).toBe("selection-required");
      await expect(f.setup.connect(f.assertCurrent)).rejects.toThrow();
      expect(f.prepareConnection).not.toHaveBeenCalled();
      expect(await readFile(join(f.project, "sentinel.txt"), "utf8")).toBe("unchanged synthetic project\n");
    },
  );
  it("requires review, preserves project checkout, writes only new JEV-free assets, and reconnects exact saved selection", async () => {
    const f = await rig();
    const before = {
      head: f.git("rev-parse", "HEAD"),
      status: f.git("status", "--porcelain"),
      sentinel: await readFile(join(f.project, "sentinel.txt"), "utf8"),
    };
    expect((await f.setup.status()).state).toBe("selection-required");
    const selected = await f.setup.choose(f.assertCurrent);
    expect(selected).toMatchObject({
      state: "review",
      review: { project: f.project, workspace: f.workspace, sample: FIRST_RUN_SAMPLE },
    });
    expect(await readdir(f.workspace)).toEqual([]);
    expect(f.prepareConnection).not.toHaveBeenCalled();
    if (selected.state !== "review") throw new Error("expected review");
    expect(await f.setup.prepare(selected.review.id, f.assertCurrent)).toMatchObject({ state: "prepared" });
    const configText = await readFile(join(f.workspace, "orrery.config.yaml"), "utf8");
    // Block YAML, never a JSON document in a `.yaml` file (#1200).
    expect(configText.trimStart().startsWith("{")).toBe(false);
    expect(configText).toMatch(/^version: 1$/m);
    expect(configText).toMatch(/^humanInput:\n {2}mode: pause$/m);
    const config = parseYaml(configText) as Record<string, unknown>;
    expect(config).toMatchObject({
      agents: [],
      roles: {},
      plugins: [],
      templates: ["templates/**/*.md"],
      humanInput: { mode: "pause" },
      workspace: { provider: "local", root: f.project },
      workflows: ["first-run/workflow.yaml", "workflows/**/*.yaml", "workflows/**/*.yml"],
    });
    // The default folders exist, empty, so a new workflow or prompt has somewhere to go (#1375).
    expect(await readdir(join(f.workspace, "workflows"))).toEqual([]);
    expect(await readdir(join(f.workspace, "templates"))).toEqual([]);
    for (const [name, text] of Object.entries(FIRST_RUN_SAMPLE_FILES))
      expect(await readFile(join(f.workspace, name), "utf8")).toBe(text);
    expect(f.prepareConnection).not.toHaveBeenCalled();
    const restarted = new FirstRunSetup(f.deps);
    await restarted.connect(f.assertCurrent);
    expect(f.prepareConnection).toHaveBeenCalledExactlyOnceWith(f.workspace);
    expect(f.activate).toHaveBeenCalledExactlyOnceWith(f.hello);
    await restarted.connect(f.assertCurrent);
    expect(f.prepareConnection).toHaveBeenCalledTimes(1);
    expect(f.dispose).not.toHaveBeenCalled();
    expect({
      head: f.git("rev-parse", "HEAD"),
      status: f.git("status", "--porcelain"),
      sentinel: await readFile(join(f.project, "sentinel.txt"), "utf8"),
    }).toEqual(before);
    await expect(f.setup.prepare(selected.review.id, f.assertCurrent)).rejects.toThrow();
  });
  it("keeps the schema's default workflow and template patterns beside the sample (#1375)", async () => {
    const schema = OrreryConfigSchema.parse({});
    expect([...FIRST_RUN_WORKFLOW_PATTERNS]).toEqual(schema.workflows);
    expect([...FIRST_RUN_TEMPLATE_PATTERNS]).toEqual(schema.templates);
  });
  it("reopens after a person adds a workflow and a prompt to the default folders (#1375)", async () => {
    const f = await rig();
    await f.prepare();
    await writeFile(join(f.workspace, "workflows", "mine.yaml"), "id: mine\n");
    await mkdir(join(f.workspace, "templates", "team"));
    await writeFile(join(f.workspace, "templates", "team", "review.md"), "Review {{task}}\n");
    expect((await f.setup.status()).state).toBe("prepared");
    await new FirstRunSetup(f.deps).connect(f.assertCurrent);
    expect(f.prepareConnection).toHaveBeenCalledExactlyOnceWith(f.workspace);
    expect(f.activate).toHaveBeenCalledOnce();
  });
  it("reopens a workspace an earlier version set up with only the sample's path (#1375)", async () => {
    const f = await rig();
    await f.prepare();
    // What 0.8.x wrote: the sample's path alone and no templates, and no default folders.
    const path = join(f.workspace, "orrery.config.yaml");
    const config = parseYaml(await readFile(path, "utf8")) as Record<string, unknown>;
    const earlier = stringifyYaml({ ...config, workflows: ["first-run/workflow.yaml"], templates: [] });
    await writeFile(path, earlier);
    await rm(join(f.workspace, "workflows"), { recursive: true });
    await rm(join(f.workspace, "templates"), { recursive: true });
    const receipt = JSON.parse(await readFile(f.deps.receiptPath, "utf8")) as { files: Record<string, string> };
    receipt.files["orrery.config.yaml"] = createHash("sha256").update(earlier).digest("hex");
    await writeFile(f.deps.receiptPath, JSON.stringify(receipt) + "\n");
    expect((await f.setup.status()).state).toBe("prepared");
    await new FirstRunSetup(f.deps).connect(f.assertCurrent);
    expect(f.activate).toHaveBeenCalledOnce();
    expect(await readFile(path, "utf8")).toBe(earlier);
  });
  it.each(["project", "workspace"] as const)(
    "cancelling the %s picker keeps the prior review and writes nothing",
    async (which) => {
      const f = await rig();
      const selected = await f.setup.choose(f.assertCurrent);
      if (which === "project") f.choose.mockResolvedValueOnce(undefined);
      else f.choose.mockResolvedValueOnce(f.project).mockResolvedValueOnce(undefined);
      expect(await f.setup.choose(f.assertCurrent)).toEqual(selected);
      expect(await readdir(f.workspace)).toEqual([]);
    },
  );
  it.each(["nonempty", "symlink", "inside-project", "home", "non-git", "denied"] as const)(
    "refuses %s selection without writing files",
    async (kind) => {
      const f = await rig();
      let selected = f.workspace;
      if (kind === "nonempty") await writeFile(join(selected, "personal.txt"), "preserve");
      if (kind === "symlink") {
        selected = join(f.root, "alias");
        await symlink(f.workspace, selected, "dir");
      }
      if (kind === "inside-project") {
        selected = join(f.project, "app");
        await mkdir(selected);
      }
      if (kind === "home") selected = f.home;
      if (kind === "denied") await chmod(f.workspace, 0o500);
      f.choose
        .mockReset()
        .mockResolvedValueOnce(kind === "non-git" ? f.home : f.project)
        .mockResolvedValueOnce(selected);
      // Each refusal names its own reason, so the person knows what to change.
      await expect(f.setup.choose(f.assertCurrent)).rejects.toThrow(
        {
          nonempty: "app workspace folder is not empty",
          symlink: "app workspace folder is a symbolic link",
          "inside-project": "project and the app workspace overlap",
          home: "app workspace folder is your home folder",
          "non-git": "project folder is your home folder",
          denied: "cannot read and write the app workspace folder",
        }[kind],
      );
      expect(await readdir(f.workspace)).toEqual(kind === "nonempty" ? ["personal.txt"] : []);
      expect(f.prepareConnection).not.toHaveBeenCalled();
    },
  );
  it.each(["replaced", "filled", "stale", "head-changed"] as const)(
    "refuses a %s reviewed root before creating assets",
    async (kind) => {
      const f = await rig();
      const selected = await f.setup.choose(f.assertCurrent);
      if (selected.state !== "review") throw new Error("expected review");
      if (kind === "replaced") {
        await rename(f.workspace, `${f.workspace}.old`);
        await mkdir(f.workspace);
      }
      if (kind === "filled") await writeFile(join(f.workspace, "personal.txt"), "preserve");
      if (kind === "stale") f.changeEpoch();
      if (kind === "head-changed")
        f.git(
          "-c",
          "user.name=Fixture",
          "-c",
          "user.email=fixture@example.invalid",
          "commit",
          "--allow-empty",
          "--no-gpg-sign",
          "-m",
          "changed",
        );
      await expect(f.setup.prepare(selected.review.id, f.assertCurrent)).rejects.toThrow();
      expect(await readdir(f.workspace)).toEqual(kind === "filled" ? ["personal.txt"] : []);
      expect(f.prepareConnection).not.toHaveBeenCalled();
    },
  );
  it.each(["identity", "store", "pid", "readonly", "protocol", "principal-target"] as const)(
    "disposes a candidate with wrong %s and never activates a fallback",
    async (kind) => {
      const f = await rig();
      await f.prepare();
      if (kind === "identity") delete f.hello.identity;
      if (kind === "store") f.hello.storeDir = join(f.home, ".orrery");
      if (kind === "pid") f.hello.processId = 999;
      if (kind === "readonly") f.hello.capabilities = ["runs.read"];
      if (kind === "protocol") f.hello.protocol = { major: 99, minor: 0 };
      if (kind === "principal-target")
        f.discovery.target = { ...f.discovery.target, workspaceId: "33333333-3333-4333-8333-333333333333" };
      await expect(f.setup.connect(f.assertCurrent)).rejects.toThrow("No alternate daemon");
      expect(f.activate).not.toHaveBeenCalled();
      expect(f.dispose).toHaveBeenCalledTimes(1);
    },
  );
  describe("the agent first run writes (#1131)", () => {
    /**
     * A PATH holding only `git` (setup's own) and, when asked, a `claude` that would mark it ran: finding it must not
     * run it.
     */
    async function toolsPath(root: string, claude: boolean): Promise<{ bin: string; ran: string }> {
      const bin = join(root, "bin");
      const ran = join(root, "claude-ran");
      await mkdir(bin);
      await symlink(execFileSync("sh", ["-c", "command -v git"], { encoding: "utf8" }).trim(), join(bin, "git"));
      if (claude) {
        // A builtin redirection, so it leaves the marker under this same PATH if anything runs it.
        await writeFile(join(bin, "claude"), `#!/bin/sh\n: > '${ran}'\n`);
        await chmod(join(bin, "claude"), 0o755);
      }
      return { bin, ran };
    }
    it("offers the SDK driver when claude is on PATH, without running it, and writes the person's pick", async () => {
      const f = await rig();
      const { bin, ran } = await toolsPath(f.root, true);
      vi.stubEnv("PATH", bin);
      const selected = await f.setup.choose(f.assertCurrent);
      if (selected.state !== "review") throw new Error("expected review");
      expect(selected.review.agentChoices).toEqual(["claude-acp", "claude-sdk", "none"]);
      expect(await f.setup.prepare(selected.review.id, f.assertCurrent, "claude-sdk")).toMatchObject({
        state: "prepared",
      });
      const config = parseYaml(await readFile(join(f.workspace, "orrery.config.yaml"), "utf8")) as Record<
        string,
        unknown
      >;
      expect(config.agents).toEqual([{ id: "claude", driver: "claude-agent-sdk" }]);
      // Picking the experimental route, after its warning, is the owner's opt-in (#1132).
      expect(config.experimental).toEqual({ "claude-agent-sdk": true });
      expect((await new FirstRunSetup(f.deps).status()).state).toBe("prepared");
      await expect(readFile(ran)).rejects.toThrow();
      // The marker can fire: run under the same PATH, the fake leaves it.
      execFileSync(join(bin, "claude"), { env: { PATH: bin } });
      expect(await readFile(ran, "utf8")).toBe("");
    });
    it("offers ACP and none without claude, refuses a choice it did not offer, and writes the ACP adapter", async () => {
      const f = await rig();
      vi.stubEnv("PATH", (await toolsPath(f.root, false)).bin);
      const selected = await f.setup.choose(f.assertCurrent);
      if (selected.state !== "review") throw new Error("expected review");
      expect(selected.review.agentChoices).toEqual(["claude-acp", "none"]);
      await expect(f.setup.prepare(selected.review.id, f.assertCurrent, "claude-sdk")).rejects.toThrow(
        /not one setup offered here/,
      );
      expect(await readdir(f.workspace)).toEqual([]);
      expect(await f.setup.prepare(selected.review.id, f.assertCurrent, "claude-acp")).toMatchObject({
        state: "prepared",
      });
      const config = parseYaml(await readFile(join(f.workspace, "orrery.config.yaml"), "utf8")) as Record<
        string,
        unknown
      >;
      expect(config.agents).toEqual([{ id: "claude", command: "claude-agent-acp" }]);
      expect(config.experimental).toBeUndefined();
    });
    it("refuses the SDK driver when claude is gone by the time setup writes", async () => {
      const f = await rig();
      const { bin } = await toolsPath(f.root, true);
      vi.stubEnv("PATH", bin);
      const selected = await f.setup.choose(f.assertCurrent);
      if (selected.state !== "review") throw new Error("expected review");
      await rm(join(bin, "claude"));
      await expect(f.setup.prepare(selected.review.id, f.assertCurrent, "claude-sdk")).rejects.toThrow(
        /no longer found on PATH/,
      );
      expect(await readdir(f.workspace)).toEqual([]);
    });
  });

  it("keeps the saved selection through commits, a branch switch and a detached HEAD in the project", async () => {
    const f = await rig();
    await f.prepare();
    const commit = (message: string) =>
      f.git(
        "-c",
        "user.name=Fixture",
        "-c",
        "user.email=fixture@example.invalid",
        "commit",
        "--allow-empty",
        "--no-gpg-sign",
        "-m",
        message,
      );
    const receipt = await readFile(f.deps.receiptPath, "utf8");
    commit("ordinary work after setup");
    expect((await new FirstRunSetup(f.deps).status()).state).toBe("prepared");
    f.git("checkout", "-b", "feature");
    commit("work on another branch");
    expect((await new FirstRunSetup(f.deps).status()).state).toBe("prepared");
    await new FirstRunSetup(f.deps).connect(f.assertCurrent);
    expect(f.activate).toHaveBeenCalledExactlyOnceWith(f.hello);
    f.git("checkout", "--detach", "prepared");
    expect((await new FirstRunSetup(f.deps).status()).state).toBe("prepared");
    // The reviewed branch and base stay as recorded provenance; nothing rewrites the receipt.
    expect(await readFile(f.deps.receiptPath, "utf8")).toBe(receipt);
  });
  it.each(["replaced", "not-a-repository"] as const)(
    "refuses a %s project at the saved path without starting anything",
    async (kind) => {
      const f = await rig();
      await f.prepare();
      if (kind === "replaced") {
        await rename(f.project, `${f.project}.old`);
        await mkdir(f.project);
        f.git("init", "-b", "prepared");
        f.git(
          "-c",
          "user.name=Fixture",
          "-c",
          "user.email=fixture@example.invalid",
          "commit",
          "--allow-empty",
          "--no-gpg-sign",
          "-m",
          "a different repository",
        );
      } else await rename(join(f.project, ".git"), join(f.root, "preserved-git"));
      expect((await new FirstRunSetup(f.deps).status()).state).toBe("selection-required");
      await expect(new FirstRunSetup(f.deps).connect(f.assertCurrent)).rejects.toThrow();
      expect(f.prepareConnection).not.toHaveBeenCalled();
    },
  );
  it("refuses tampered assets after restart, preserves them, and ignores ambient Git routing", async () => {
    const f = await rig();
    vi.stubEnv("GIT_DIR", "/not-this-project");
    await f.prepare();
    await writeFile(join(f.workspace, "first-run/instruction.md"), "changed instruction");
    const restarted = new FirstRunSetup(f.deps);
    expect((await restarted.status()).state).toBe("selection-required");
    await expect(restarted.connect(f.assertCurrent)).rejects.toThrow();
    expect(f.prepareConnection).not.toHaveBeenCalled();
    expect(await readFile(join(f.workspace, "first-run/instruction.md"), "utf8")).toBe("changed instruction");
  });
});
it.skipIf(typeof process.getuid === "function")("unknown owner identity fails closed", async () => {
  await expect(ownedDirectory(tmpdir(), tmpdir())).rejects.toThrow();
});

async function configurationRig() {
  const f = await rig();
  await f.prepare();
  const { hash, reserveFirstRunOwnership } = await import("../src/main/first-run/ownership.js");
  const owner = reserveFirstRunOwnership(f.workspace);
  let exited = false;
  syntheticFirstRunWriter(f.workspace, 123);
  owner.attach({
    pid: 123,
    url: "http://127.0.0.1:12345",
    get exited() {
      return exited;
    },
    stop: async () => {
      exited = true;
    },
  });
  owner.verify(f.hello);
  const path = join(f.workspace, "orrery.config.yaml");
  const before = parseYaml(await readFile(path, "utf8")) as Record<string, unknown>;
  const config: Record<string, unknown> & {
    agents: { id: string; command: string; env: Record<string, string> }[];
    roles: Record<string, string>;
  } = {
    ...before,
    agents: [{ id: "local-agent", command: process.execPath, env: { SECRET: "synthetic private value" } }],
    roles: { builder: "local-agent" },
  };
  let text = JSON.stringify(config) + "\n";
  await writeFile(path, text);
  let wrongTarget = false;
  const snapshot = () => ({
    config: { document: "config", path, exists: true, revision: hash(text), text, parsed: config },
    permissions: {
      document: "permissions",
      path: join(f.workspace, "orrery.permissions.json"),
      exists: false,
      revision: "",
      text: "",
    },
    schema: [],
    effective: { agents: {} },
    generation: {
      savedRevision: hash(text),
      activeRevision: hash(text),
      activeGeneration: "fixture-generation",
      state: "active",
      restartRequired: [],
    },
    asOf: "2026-10-09T00:00:00Z",
  });
  const call = vi.fn().mockImplementation(async () => snapshot());
  const client = { withCapturedAuthentication: () => client, call };
  const rebind = vi.fn((expected: string, saved: string) => owner.rebindConfig!(expected, saved));
  const deps = {
    ...f.deps,
    configuration: () => ({
      client: client as unknown as DaemonClient,
      check: () => {
        if (wrongTarget) throw new Error("target changed");
      },
      rebind,
    }),
  };
  const setup = new FirstRunSetup(deps);
  return {
    ...f,
    deps,
    setup,
    path,
    config,
    hash,
    owner,
    call,
    rebind,
    snapshot,
    exit: () => {
      exited = true;
    },
    changeTarget: () => {
      wrongTarget = true;
    },
    save: async () => {
      text = JSON.stringify(config) + "\n";
      await writeFile(path, text);
    },
  };
}
it("explicitly binds a private saved real-agent config, reopens it and preserves exact sample/store/project identity and old journal", async () => {
  const f = await configurationRig();
  expect((await f.setup.status()).state).toBe("selection-required");
  const before = await readFile(join(f.workspace, ".orrery-first-run-ownership", "000001", "claim.json"), "utf8");
  const reviewed = await f.setup.reviewConfiguration(f.assertCurrent);
  if (reviewed.state !== "configuration-review") throw new Error("Expected config review");
  expect(reviewed.review.checks).toMatchObject([
    {
      agentId: "local-agent",
      state: "handshake-required",
      evidence: {
        support: "unknown",
        version: "unknown",
        acp: "not-checked",
        signIn: "unknown",
        exactCommand: "unsupported",
      },
    },
  ]);
  expect(JSON.stringify(reviewed)).not.toContain("synthetic private value");
  expect(f.call.mock.calls.map((call) => call[0])).toEqual(["config.get"]);
  const result = await f.setup.bindConfiguration(reviewed.review.id, f.assertCurrent);
  expect(result.state).toBe("prepared");
  expect(f.rebind).toHaveBeenCalledOnce();
  const reopen = new FirstRunSetup(f.deps);
  expect((await reopen.status()).state).toBe("prepared");
  expect(await readFile(join(f.project, "sentinel.txt"), "utf8")).toBe("unchanged synthetic project\n");
  expect(await readFile(join(f.workspace, ".orrery-first-run-ownership", "000001", "claim.json"), "utf8")).toBe(before);
  const binding = await readFile(
    join(f.workspace, ".orrery-first-run-ownership", "000001", "config-rebind-000001.json"),
    "utf8",
  );
  expect(binding).not.toContain("synthetic private value");
  expect(binding).toContain("reviewed-config-read");
  f.exit();
  expect(f.owner.complete()).toBe(true);
  const { reserveFirstRunOwnership } = await import("../src/main/first-run/ownership.js");
  expect(() => reserveFirstRunOwnership(f.workspace)).not.toThrow();
});
it("names an unbound Config save as the reason the workspace will not reopen, and binding it reopens (#1192)", async () => {
  const f = await configurationRig();
  const status = await f.setup.status();
  expect(status).toEqual({
    state: "selection-required",
    reason: UNBOUND_CONFIGURATION,
    changedConfiguration: { workspace: f.workspace },
  });
  // A fresh selection that never verified says nothing about a changed configuration.
  const fresh = new FirstRunSetup({ ...f.deps, receiptPath: join(f.home, "no-such-receipt.json") });
  expect(await fresh.status()).not.toHaveProperty("changedConfiguration");
  // What Config's save now does: review, then bind exactly that revision while the owner is live.
  const reviewed = await f.setup.reviewConfiguration(f.assertCurrent);
  if (reviewed.state !== "configuration-review") throw new Error("Expected config review");
  expect(reviewed.review.revision).toBe(f.hash(JSON.stringify(f.config) + "\n"));
  expect((await f.setup.bindConfiguration(reviewed.review.id, f.assertCurrent)).state).toBe("prepared");
  expect((await new FirstRunSetup(f.deps).status()).state).toBe("prepared");
  f.exit();
  expect(f.owner.complete()).toBe(true);
  const { reserveFirstRunOwnership } = await import("../src/main/first-run/ownership.js");
  expect(() => reserveFirstRunOwnership(f.workspace)).not.toThrow();
});
it.each([
  "root",
  "store",
  "host",
  "plugin",
  "sample",
  "outside-workflow",
  "invalid-generation",
  "wrong-revision",
  "wrong-path",
  "altered-asset",
])("refuses real-agent configuration rebind failure %s without rewriting receipt or ownership", async (failure) => {
  const f = await configurationRig();
  const receiptBefore = await readFile(f.deps.receiptPath, "utf8");
  if (failure === "root") f.config.workspace = { provider: "local", root: f.home, hostId: "local" };
  if (failure === "store") f.config.storeDir = "elsewhere";
  if (failure === "host") f.config.hosts = [{ id: "local", type: "ssh", host: "unrelated" }];
  if (failure === "plugin") f.config.plugins = ["unrelated-plugin"];
  if (failure === "sample") f.config.workflows = [];
  if (failure === "outside-workflow") f.config.workflows = ["first-run/workflow.yaml", "../outside.yaml"];
  await f.save();
  if (failure === "invalid-generation" || failure === "wrong-revision" || failure === "wrong-path")
    f.call.mockImplementation(async () => {
      const snapshot = f.snapshot();
      if (failure === "invalid-generation") snapshot.generation.state = "invalid";
      if (failure === "wrong-revision") snapshot.config.revision = f.hash("stale");
      if (failure === "wrong-path") snapshot.config.path = join(f.home, "other.yaml");
      return snapshot;
    });
  if (failure === "altered-asset") await writeFile(join(f.workspace, "first-run", "workflow.yaml"), "altered");
  // A shape the app cannot reopen is named, with the file to change it in (#2596).
  const named: Record<string, string> = {
    root: "The workspace folder has to stay the project chosen in setup.",
    store: "The store folder has to stay .orrery.",
    host: "This computer has to be the only host.",
    plugin: "Plugins cannot be used.",
    sample: "The workflow list has to keep first-run/workflow.yaml.",
    "outside-workflow": "Workflow and prompt folders have to be inside the app workspace.",
  };
  const refused = expect(f.setup.reviewConfiguration(f.assertCurrent)).rejects;
  if (named[failure]) {
    await refused.toThrow(named[failure]);
    await expect(f.setup.reviewConfiguration(f.assertCurrent)).rejects.toThrow(join(f.workspace, "orrery.config.yaml"));
  } else await refused.toThrow();
  expect(f.rebind).not.toHaveBeenCalled();
  expect(await readFile(f.deps.receiptPath, "utf8")).toBe(receiptBefore);
  expect(await readdir(join(f.workspace, ".orrery-first-run-ownership", "000001"))).not.toContain(
    "config-rebind-000001.json",
  );
});
it.each(["target", "epoch", "config", "receipt", "stale-review"])(
  "keeps a reviewed config draft unbound after %s changes",
  async (failure) => {
    const f = await configurationRig();
    const reviewed = await f.setup.reviewConfiguration(f.assertCurrent);
    if (reviewed.state !== "configuration-review") throw new Error("Expected config review");
    if (failure === "target") f.changeTarget();
    if (failure === "epoch") f.changeEpoch();
    if (failure === "config") {
      f.config.roles = {};
      await f.save();
    }
    if (failure === "receipt") await writeFile(f.deps.receiptPath, "{}");
    await expect(
      f.setup.bindConfiguration(
        failure === "stale-review" ? "00000000-0000-4000-8000-000000000000" : reviewed.review.id,
        f.assertCurrent,
      ),
    ).rejects.toThrow();
    expect(f.rebind).not.toHaveBeenCalled();
  },
);
it("reports a Finder PATH miss without starting an agent, auto-installing it, changing permission grants or persisting env values", async () => {
  const f = await configurationRig();
  f.config.agents[0]!.command = "unavailable-synthetic-agent";
  f.config.agents[0]!.env = { PATH: "/unavailable/synthetic/bin", SECRET: "synthetic private value" };
  await f.save();
  const reviewed = await f.setup.reviewConfiguration(f.assertCurrent);
  if (reviewed.state !== "configuration-review") throw new Error("Expected config review");
  expect(reviewed.review.checks).toMatchObject([
    { agentId: "local-agent", state: "missing", evidence: { support: "unknown", signIn: "unknown" } },
  ]);
  expect(f.rebind).not.toHaveBeenCalled();
  expect(JSON.stringify(reviewed)).not.toContain("synthetic private value");
});

it("binds a config edited by hand after a clean quit, then reopens it with exactly those bytes (#1839)", async () => {
  const f = await rig();
  await f.prepare();
  const { reserveFirstRunOwnership, inspectFirstRunOwnership } = await import("../src/main/first-run/ownership.js");
  // A session that ended cleanly: its child's end is on record, so the attempt is settled.
  const owner = reserveFirstRunOwnership(f.workspace);
  let exited = false;
  syntheticFirstRunWriter(f.workspace, 123);
  owner.attach({
    pid: 123,
    url: "http://127.0.0.1:12345",
    get exited() {
      return exited;
    },
    stop: async () => {
      exited = true;
    },
  });
  owner.verify(f.hello);
  exited = true;
  expect(owner.complete()).toBe(true);
  expect(inspectFirstRunOwnership(f.workspace).latest!.settled).toBe(true);
  // With the app closed, the person adds an agent to the file by hand.
  const path = join(f.workspace, "orrery.config.yaml");
  const config = parseYaml(await readFile(path, "utf8")) as Record<string, unknown>;
  config.agents = [{ id: "probe", command: process.execPath, roles: ["builder"], hostId: "local" }];
  await writeFile(path, stringifyYaml(config));
  const reopened = new FirstRunSetup(f.deps);
  expect(await reopened.status()).toMatchObject({ state: "selection-required", reason: UNBOUND_CONFIGURATION });
  const review = await reopened.reviewConfiguration(f.assertCurrent);
  if (review.state !== "configuration-review") throw new Error("Expected config review");
  // Bind was refused here before (#1839): the settled attempt had no binding route.
  expect(await reopened.bindConfiguration(review.review.id, f.assertCurrent)).toMatchObject({ state: "prepared" });
  const latest = inspectFirstRunOwnership(f.workspace).latest!;
  expect(latest.settled).toBe(true);
  expect(Object.keys(latest.texts)).toContain("config-rebind-settled-000001.json");
  expect(latest.texts["config-rebind-settled-000001.json"]).toContain("reviewed-quiescent-config-after-settlement");
  expect((await new FirstRunSetup(f.deps).status()).state).toBe("prepared");
  // Another hand edit before reopening is unbound again, and binds as the next record in the chain.
  await writeFile(path, (await readFile(path, "utf8")) + "# edited again\n");
  const again = new FirstRunSetup(f.deps);
  expect(await again.status()).toMatchObject({ state: "selection-required", reason: UNBOUND_CONFIGURATION });
  const second = await again.reviewConfiguration(f.assertCurrent);
  if (second.state !== "configuration-review") throw new Error("Expected config review");
  expect(await again.bindConfiguration(second.review.id, f.assertCurrent)).toMatchObject({ state: "prepared" });
  expect(Object.keys(inspectFirstRunOwnership(f.workspace, true).latest!.texts)).toContain(
    "config-rebind-settled-000002.json",
  );
  // The next attempt claims exactly the reviewed bytes.
  expect(() => reserveFirstRunOwnership(f.workspace)).not.toThrow();
  expect(f.prepareConnection).not.toHaveBeenCalled();
});
it("refuses a settled-attempt binding that skips, reorders or forges the chain (#1839)", async () => {
  const f = await rig();
  await f.prepare();
  const { reserveFirstRunOwnership, inspectFirstRunOwnership, hash } =
    await import("../src/main/first-run/ownership.js");
  const owner = reserveFirstRunOwnership(f.workspace);
  syntheticFirstRunWriter(f.workspace, 123);
  let exited = false;
  owner.attach({
    pid: 123,
    url: "http://127.0.0.1:12345",
    get exited() {
      return exited;
    },
    stop: async () => {},
  });
  owner.verify(f.hello);
  exited = true;
  owner.complete();
  const attempt = join(f.workspace, ".orrery-first-run-ownership", "000001");
  const effective = inspectFirstRunOwnership(f.workspace).effectiveHash!;
  const record = (previousHash: string, savedHash: string) =>
    JSON.stringify({
      version: 1,
      reservationId: inspectFirstRunOwnership(f.workspace).latest!.reservationId,
      previousHash,
      savedHash,
      authority: "reviewed-quiescent-config-after-settlement",
    }) + "\n";
  // A record that does not chain from the attempt's effective hash.
  await writeFile(join(attempt, "config-rebind-settled-000001.json"), record(hash("other"), hash("saved")));
  expect(() => inspectFirstRunOwnership(f.workspace, true, true)).toThrow(FirstRunOwnershipRefusal);
  await rm(join(attempt, "config-rebind-settled-000001.json"));
  // A gap in the numbering.
  await writeFile(join(attempt, "config-rebind-settled-000002.json"), record(effective, hash("saved")));
  expect(() => inspectFirstRunOwnership(f.workspace, true, true)).toThrow(FirstRunOwnershipRefusal);
  await rm(join(attempt, "config-rebind-settled-000002.json"));
  // Another reservation's record.
  const forged = JSON.parse(record(effective, hash("saved"))) as Record<string, unknown>;
  await writeFile(
    join(attempt, "config-rebind-settled-000001.json"),
    JSON.stringify({ ...forged, reservationId: randomUUID() }) + "\n",
  );
  expect(() => inspectFirstRunOwnership(f.workspace, true, true)).toThrow(FirstRunOwnershipRefusal);
  await rm(join(attempt, "config-rebind-settled-000001.json"));
  // An unknown authority.
  await writeFile(
    join(attempt, "config-rebind-settled-000001.json"),
    JSON.stringify({ ...forged, authority: "reviewed-config-read" }) + "\n",
  );
  expect(() => inspectFirstRunOwnership(f.workspace, true, true)).toThrow(FirstRunOwnershipRefusal);
});
it("refuses a settled-attempt binding record on an attempt that has not settled (#1839)", async () => {
  const f = await rig();
  await f.prepare();
  const { reserveFirstRunOwnership, inspectFirstRunOwnership, hash } =
    await import("../src/main/first-run/ownership.js");
  reserveFirstRunOwnership(f.workspace);
  const latest = inspectFirstRunOwnership(f.workspace, true).latest!;
  expect(latest.settled).toBe(false);
  await writeFile(
    join(f.workspace, ".orrery-first-run-ownership", "000001", "config-rebind-settled-000001.json"),
    JSON.stringify({
      version: 1,
      reservationId: latest.reservationId,
      previousHash: inspectFirstRunOwnership(f.workspace, true).effectiveHash,
      savedHash: hash("saved"),
      authority: "reviewed-quiescent-config-after-settlement",
    }) + "\n",
  );
  expect(() => inspectFirstRunOwnership(f.workspace, true, true)).toThrow(FirstRunOwnershipRefusal);
});
describe("quitting right after a configuration save (#2604)", () => {
  const written = (path: string, revision: string) =>
    ({ document: { document: "config", path, revision, exists: true, text: "" }, written: true }) as ConfigSetResult;
  const params = { document: "config" as const, expectedRevision: "before", text: "" };
  const saving = async () => {
    const f = await configurationRig();
    const saved = new SavedConfiguration(f.setup);
    return { ...f, saved, revision: f.hash(JSON.stringify(f.config) + "\n") };
  };

  it("waits for the write, then binds what it wrote, so the workspace reopens", async () => {
    const f = await saving();
    expect(f.saved.unsettled).toBe(false);
    let acknowledge!: (result: ConfigSetResult) => void;
    const write = new Promise<ConfigSetResult>((resolve) => (acknowledge = resolve));
    void f.saved.track(params, write);
    expect(f.saved.unsettled).toBe(true);
    const settled = f.saved.settle();
    await new Promise((resolve) => setTimeout(resolve, 20));
    expect(f.rebind).not.toHaveBeenCalled();
    acknowledge(written(f.path, f.revision));
    await settled;
    expect(f.rebind).toHaveBeenCalledOnce();
    expect((await new FirstRunSetup(f.deps).status()).state).toBe("prepared");
  });

  it("finishes a bind that lost its window between the journal and the receipt", async () => {
    const f = await saving();
    await f.saved.track(params, Promise.resolve(written(f.path, f.revision)));
    const review = await f.setup.reviewConfiguration(f.assertCurrent);
    if (review.state !== "configuration-review") throw new Error("Expected config review");
    const closed = () => {
      if (f.rebind.mock.calls.length > 0) throw new Error("window closed");
    };
    await expect(f.setup.bindConfiguration(review.review.id, closed)).rejects.toThrow();
    expect((await f.setup.status()).state).toBe("selection-required");
    await f.saved.settle();
    expect((await new FirstRunSetup(f.deps).status()).state).toBe("prepared");
  });

  it("waits for the window's own bind and then has nothing left to do", async () => {
    const f = await saving();
    await f.saved.track(params, Promise.resolve(written(f.path, f.revision)));
    const review = await f.setup.reviewConfiguration(f.assertCurrent);
    if (review.state !== "configuration-review") throw new Error("Expected config review");
    const bound = f.setup.bindConfiguration(review.review.id, f.assertCurrent);
    expect(f.setup.isBusy).toBe(true);
    await f.saved.settle();
    expect((await bound).state).toBe("prepared");
    expect(f.rebind).toHaveBeenCalledOnce();
  });

  it("binds only the revision this app saved, in the workspace it saved it in", async () => {
    for (const [path, revision] of [
      ["same", "0".repeat(64)],
      ["/elsewhere/orrery.config.yaml", "same"],
    ] as const) {
      const f = await saving();
      await f.saved.track(
        params,
        Promise.resolve(written(path === "same" ? f.path : path, revision === "same" ? f.revision : revision)),
      );
      await f.saved.settle();
      expect(f.rebind).not.toHaveBeenCalled();
      expect((await f.setup.status()).state).toBe("selection-required");
    }
  });

  it("follows no validation, no permission file and no refused save", async () => {
    const f = await saving();
    const result = Promise.resolve(written(f.path, f.revision));
    await f.saved.track({ ...params, validateOnly: true }, result);
    await f.saved.track({ ...params, document: "permissions" }, result);
    const refused = f.saved.track(params, Promise.reject(new Error("stale")));
    await expect(refused).rejects.toThrow("stale");
    await f.saved.settle();
    expect(f.saved.unsettled).toBe(false);
    expect(f.rebind).not.toHaveBeenCalled();
  });

  it("stops waiting for a daemon that does not answer, and binds nothing afterwards", async () => {
    const f = await saving();
    let acknowledge!: (result: ConfigSetResult) => void;
    void f.saved.track(params, new Promise<ConfigSetResult>((resolve) => (acknowledge = resolve)));
    await f.saved.settle(30);
    acknowledge(written(f.path, f.revision));
    await new Promise((resolve) => setTimeout(resolve, 50));
    expect(f.rebind).not.toHaveBeenCalled();
  });
});

it("explicitly binds Save-before-Bind after app recreation, without a live daemon or replay", async () => {
  const f = await rig();
  await f.prepare();
  const { reserveFirstRunOwnership, inspectFirstRunOwnership } = await import("../src/main/first-run/ownership.js");
  reserveFirstRunOwnership(f.workspace);
  const path = join(f.workspace, "orrery.config.yaml");
  const config = parseYaml(await readFile(path, "utf8")) as Record<string, unknown>;
  config.agents = [
    {
      id: "offline-agent",
      command: process.execPath,
      env: { SECRET: "offline synthetic private", RETAINED: "x".repeat(7000) },
    },
  ];
  await writeFile(path, JSON.stringify(config) + "\n");
  const restored = new FirstRunSetup(f.deps);
  const review = await restored.reviewConfiguration(f.assertCurrent);
  if (review.state !== "configuration-review") throw new Error("Expected offline config review");
  const originalReceipt = await readFile(f.deps.receiptPath, "utf8");
  expect(await restored.bindConfiguration(review.review.id, f.assertCurrent)).toMatchObject({ state: "prepared" });
  // Simulate interruption after the durable journal append but before receipt rename.
  await writeFile(f.deps.receiptPath, originalReceipt);
  const resumed = new FirstRunSetup(f.deps);
  const retry = await resumed.reviewConfiguration(f.assertCurrent);
  if (retry.state !== "configuration-review") throw new Error("Expected retry review");
  await resumed.bindConfiguration(retry.review.id, f.assertCurrent);
  expect(
    Object.keys(inspectFirstRunOwnership(f.workspace, true).latest!.texts).filter((name) =>
      name.startsWith("config-rebind-"),
    ),
  ).toHaveLength(1);
  expect(f.prepareConnection).not.toHaveBeenCalled();
  expect(await readFile(f.deps.receiptPath, "utf8")).not.toContain("offline synthetic private");
});

it("cancels configuration review without writing and retires the handle before retrying", async () => {
  const f = await configurationRig();
  const before = await readFile(f.deps.receiptPath, "utf8");
  const selected = await readFile(f.path, "utf8");
  const review = await f.setup.reviewConfiguration(f.assertCurrent);
  if (review.state !== "configuration-review") throw new Error("Expected review");
  await f.setup.cancelConfigurationReview(f.assertCurrent);
  await expect(f.setup.bindConfiguration(review.review.id, f.assertCurrent)).rejects.toThrow();
  expect(f.rebind).not.toHaveBeenCalled();
  expect(await readFile(f.deps.receiptPath, "utf8")).toBe(before);
  expect(await readFile(f.path, "utf8")).toBe(selected);
  const retry = await f.setup.reviewConfiguration(f.assertCurrent);
  if (retry.state !== "configuration-review") throw new Error("Expected retry review");
  expect(retry.review.id).not.toBe(review.review.id);
  await f.setup.bindConfiguration(retry.review.id, f.assertCurrent);
  expect(f.rebind).toHaveBeenCalledOnce();
  expect(f.prepareConnection).not.toHaveBeenCalled();
});
it("failed rereview retires the old handle and permits a fresh review after recovery", async () => {
  const f = await configurationRig();
  const before = await readFile(f.deps.receiptPath, "utf8");
  const review = await f.setup.reviewConfiguration(f.assertCurrent);
  if (review.state !== "configuration-review") throw new Error("Expected review");
  f.call.mockRejectedValueOnce(new Error("private transport/error needle"));
  await expect(f.setup.reviewConfiguration(f.assertCurrent)).rejects.toThrow();
  expect(f.setup.isBusy).toBe(false);
  await expect(f.setup.bindConfiguration(review.review.id, f.assertCurrent)).rejects.toThrow();
  expect(await readFile(f.deps.receiptPath, "utf8")).toBe(before);
  const retry = await f.setup.reviewConfiguration(f.assertCurrent);
  expect(retry.state).toBe("configuration-review");
  expect(f.rebind).not.toHaveBeenCalled();
});
