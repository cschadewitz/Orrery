/**
 * Bootstrap: config discovery, the workspace-provider and human-input choices
 * the config makes, plugin loading, and the two failures a user meets first -
 * an unparseable config and a workflow that does not validate.
 */
import { mkdir, mkdtemp, readdir, readFile, rm, writeFile } from "node:fs/promises";
import { homedir, tmpdir } from "node:os";
import { join, resolve, sep, win32 } from "node:path";
import { fileURLToPath } from "node:url";
import { afterAll, describe, expect, it, vi } from "vitest";
import { AgentSpecSchema, parseOrreryConfig, silentLogger, toGateOption, type OrreryConfig } from "@orrery/core";
import { GitWorktreeProvider, LocalWorkspaceProvider, PausingHumanInput } from "@orrery/engine";
import { KeplerTaskWorkspaceProvider } from "@orrery/integrations";
import {
  AgentRegistry,
  decidePermission,
  loadEffectivePermissionPolicy,
  recordAlwaysDecision,
  LocalHost,
  openAcpSession,
  permissionPolicyPath,
  type AgentSession,
  type OpenSessionOptions,
} from "@orrery/agents";
import {
  bootstrap,
  CONFIG_FILENAMES,
  findConfig,
  loadConfig,
  makeHumanInput,
  makeSessionFactory,
  makeWorkspaceProvider,
  configuredSecretFiles,
  orreryProtectedPaths,
} from "../src/bootstrap.js";

const dirs: string[] = [];
async function temp(prefix = "orrery-bootstrap-"): Promise<string> {
  const d = await mkdtemp(join(tmpdir(), prefix));
  dirs.push(d);
  return d;
}
afterAll(async () => {
  for (const d of dirs) await rm(d, { recursive: true, force: true });
});

const WORKFLOW = `
id: tiny
name: Tiny
start: s
nodes:
  s: { type: start }
  done: { type: end }
edges:
  - { from: s, to: done }
`;

/**
 * C4-01: with no `workspace:` the config directory is the run's workspace, so the files that
 * decide what an agent may do — and the owner token that can answer for a person — sit
 * inside it. These are the paths every session refuses to its agent whatever its policy says.
 */
describe("orreryProtectedPaths", () => {
  it("keeps the config, the sidecar and the store read-only, and auth and the store's keys unreadable", () => {
    const dir = resolve("/srv/project");
    const paths = orreryProtectedPaths({ configDir: dir, storeDir: ".orrery" });
    expect(paths.readOnly).toEqual([
      ...new Set([
        ...CONFIG_FILENAMES.map((name) => join(dir, name)),
        // The app still opens a config under these names, and a workspace's old sidecar is used in place.
        join(dir, "orca.config.yaml"), // rename-keep: pre-rename config name, still protected
        join(dir, "orca.config.yml"), // rename-keep: pre-rename config name, still protected
        join(dir, "orca.config.json"), // rename-keep: pre-rename config name, still protected
      ]),
      ...new Set([
        join(dir, "orrery.permissions.json"),
        join(dir, "orca.permissions.json"), // rename-keep: pre-rename sidecar, still protected
      ]),
      join(dir, ".orrery"),
    ]);
    expect(paths.noAccess).toEqual([
      join(dir, "auth"),
      join(dir, ".orrery", "private-execution"),
      join(dir, ".orrery", "private-workflows"),
      join(dir, ".orrery", "format-backups"),
      join(dir, ".orrery", "diagnostics"),
    ]);
    // Where the shipped workflows have agents write deliverables, which the store holds when
    // the workspace is the config directory: `.orrery/work/…` (ai-sdlc), `.orrery/program/…` (program).
    expect(paths.agentAreas).toEqual([join(dir, ".orrery", "work"), join(dir, ".orrery", "program")]);
  });

  it("leaves every store path the shipped workflows give an agent in an agent area", async () => {
    const dir = resolve("/srv/project");
    const areas = (orreryProtectedPaths({ configDir: dir, storeDir: ".orrery" }).agentAreas ?? []).map((area) =>
      area.slice(join(dir, ".orrery").length + 1),
    );
    const root = fileURLToPath(new URL("../../../workflows/", import.meta.url));
    const used = new Set<string>();
    for (const file of await readdir(root))
      for (const [, area] of (await readFile(join(root, file), "utf8")).matchAll(/["' ]\.orrery\/([^/"']+)\//g))
        used.add(area!);
    expect(used.size).toBeGreaterThan(0);
    expect([...used].filter((area) => !areas.includes(area))).toEqual([]);
  });

  it("follows a configured storeDir, and a config file loaded from somewhere else", () => {
    const dir = resolve("/srv/project");
    const elsewhere = resolve("/etc/orrery/team.yaml");
    const paths = orreryProtectedPaths({ configDir: dir, storeDir: "../state", configFile: elsewhere });
    expect(paths.readOnly).toContain(elsewhere);
    expect(paths.readOnly).toContain(resolve(dir, "../state"));
    expect(paths.readOnly).not.toContain(join(dir, ".orrery"));
    expect(paths.noAccess).toContain(join(resolve(dir, "../state"), "private-execution"));
  });
});

describe("configuredSecretFiles", () => {
  const dir = resolve("/srv/project");
  const hosts = (identityFile?: string) => [
    { id: "local", type: "local" },
    { id: "far", type: "ssh", host: "far.example", ...(identityFile ? { identityFile } : {}) },
  ];
  const named = (config: Record<string, unknown>, ...rest: [string, typeof win32] | []) =>
    configuredSecretFiles(parseOrreryConfig({ version: 1, hosts: hosts(), ...config }), rest[0] ?? dir, rest[1]);
  const remote = (more: Record<string, unknown>) => ({ remotes: [{ id: "r", destination: "u@r.example", ...more }] });
  const push = (credentialFile: string) => ({
    mobile: { push: { provider: "relay", url: "https://push.example", credentialFile } },
  });
  const secret = (path: string, host: string) => ({ secrets: { t: { provider: "file", path, host } } });

  it("has the key of an SSH connection where `ssh` looks for it", () => {
    expect(named({ hosts: hosts("~/keys/far") })).toEqual([join(homedir(), "keys", "far")]);
    expect(named({ hosts: hosts("keys/far") })).toEqual([resolve("keys/far")]);
    expect(named({ hosts: hosts("/keys/link/../far") })).toEqual(["/keys/link/../far"]);
    expect(named({ hosts: hosts("link/../far") })).toEqual([`${process.cwd()}${sep}link/../far`]);
    const jump = { destination: "u@jump.example", identityFile: "/keys/jump" };
    expect(named(remote({ identityFile: "/keys/r", jump }))).toEqual(["/keys/r", "/keys/jump"]);
  });

  it("has a credential where the daemon reads it: under the config directory, with no home folder in `~`", () => {
    for (const config of [(path: string) => remote({ credentialFile: path }), push]) {
      expect(named(config("keys/r.token"))).toEqual([join(dir, "keys", "r.token")]);
      expect(named(config("/keys/link/../r.token"))).toEqual(["/keys/link/../r.token"]);
      expect(named(config("~/r.token"))).toEqual([join(dir, "~", "r.token")]);
    }
    const apns = { provider: "apns", keyFile: "keys/k.p8", keyId: "ABCDEFGHIJ", teamId: "ABCDEFGHIJ", topic: "a.b" };
    expect(named({ mobile: { push: apns } })).toEqual([join(dir, "keys", "k.p8")]);
  });

  it("has a secret's file as it is written, also when this daemon runs on Windows", () => {
    for (const host of ["local", "far"])
      expect(named(secret("/home/u/link/../token", host))).toEqual(["/home/u/link/../token"]);
    const windows = (config: Record<string, unknown>) => named(config, "C:\\project", win32);
    expect(windows(secret("/home/u/link/../token", "far"))).toEqual(["/home/u/link/../token"]);
    expect(windows(secret("C:/keys/t", "local"))).toEqual(["C:/keys/t"]);
    expect(windows(remote({ credentialFile: "keys/r.token" }))).toEqual(["C:\\project\\keys\\r.token"]);
  });

  it("is empty for a configuration that names none", () => {
    expect(named({ secrets: { e: { provider: "env", name: "E", host: "local" } } })).toEqual([]);
  });
});

describe("findConfig", () => {
  it("walks up from cwd to the nearest config file", async () => {
    const root = await temp();
    const nested = join(root, "a", "b");
    await mkdir(nested, { recursive: true });
    await writeFile(join(root, "orrery.config.yaml"), "version: 1\n", "utf8");
    expect(await findConfig(nested)).toBe(join(root, "orrery.config.yaml"));
  });

  it("accepts every supported filename, and gives up at the filesystem root", async () => {
    for (const name of CONFIG_FILENAMES) {
      const dir = await temp();
      await writeFile(join(dir, name), name.endsWith(".json") ? "{}" : "version: 1\n", "utf8");
      expect(await findConfig(dir)).toBe(join(dir, name));
    }
    // A machine could have a config somewhere above tmpdir; all that is
    // guaranteed is that the walk terminates instead of looping at the root.
    const above = await findConfig(await temp());
    expect(above === undefined || above.endsWith(".yaml") || above.endsWith(".yml") || above.endsWith(".json")).toBe(
      true,
    );
  });

  // rename-keep-start: workspaces from before the rename
  it("refuses a config under its name from before the rename, unless a current one is beside it", async () => {
    const dir = await temp();
    const legacy = join(dir, "orca.config.yaml");
    await writeFile(legacy, "version: 1\n", "utf8");
    await mkdir(join(dir, "sub"));
    for (const from of [dir, join(dir, "sub")])
      await expect(findConfig(from)).rejects.toMatchObject({
        code: "CONFIG_INVALID",
        message: expect.stringMatching(/rename it to orrery\.config\.yaml, or name it with --config$/),
      });
    // Named explicitly, it opens: a server set up on 0.8 starts its daemon this way.
    expect((await loadConfig(dir, legacy)).configFile).toBe(legacy);
    await writeFile(join(dir, "orrery.config.yaml"), "version: 1\n", "utf8");
    expect(await findConfig(dir)).toBe(join(dir, "orrery.config.yaml"));
  });

  it("finds the old config of a workspace the desktop app set up on 0.8, which keeps its names", async () => {
    const dir = await temp();
    await writeFile(join(dir, "orca.config.yaml"), "version: 1\n", "utf8");
    await mkdir(join(dir, ".orca-first-run-ownership"));
    expect(await findConfig(dir)).toBe(join(dir, "orca.config.yaml"));
  });
});

describe("a workspace's permission rules from before the rename (#1813)", () => {
  /** What a session reading `file` decides on an in-workspace edit, which the defaults allow. */
  async function edit(dir: string, file: string, name: string): Promise<string> {
    const agent = AgentSpecSchema.parse({ id: "a", command: "x" });
    return decidePermission(await loadEffectivePermissionPolicy(agent, [file]), request(dir, name), {
      workspaceCwd: dir,
    });
  }
  const request = (dir: string, name: string) => ({
    sessionId: "s",
    toolCall: { toolCallId: "t", kind: "edit" as const, title: `Edit ${name}`, locations: [{ path: join(dir, name) }] },
    options: [],
  });

  // A managed update that fails starts the previous release again: 0.8 knows only the old name.
  it("are still all enforced by the previous release after this one started, saved a denial and failed", async () => {
    const dir = await temp();
    const legacy = join(dir, "orca.permissions.json");
    await writeFile(join(dir, "orrery.config.yaml"), "version: 1\nplugins: [./fails.mjs]\n", "utf8");
    await writeFile(
      join(dir, "fails.mjs"),
      "export default { name: 'fails', register() { throw new Error('candidate failed'); } };\n",
      "utf8",
    );
    const deny = (file: string, name: string) =>
      recordAlwaysDecision({ file, agentId: "a", request: request(dir, name), decision: "deny", workspaceCwd: dir });
    await deny(legacy, "one.ts");

    expect(await edit(dir, permissionPolicyPath(dir), "one.ts")).toBe("deny");
    await deny(permissionPolicyPath(dir), "two.ts");
    await expect(bootstrap({ cwd: dir, logger: silentLogger })).rejects.toThrow("candidate failed");

    expect([await edit(dir, legacy, "one.ts"), await edit(dir, legacy, "two.ts")]).toEqual(["deny", "deny"]);
    expect(await edit(dir, legacy, "three.ts")).toBe("allow");
    expect(await readdir(dir)).not.toContain("orrery.permissions.json");
  });

  it("stop the start when the two names hold different rules", async () => {
    const dir = await temp();
    await writeFile(join(dir, "orrery.config.yaml"), "version: 1\n", "utf8");
    await writeFile(join(dir, "orrery.permissions.json"), '{"version":1,"agents":{}}', "utf8");
    await writeFile(join(dir, "orca.permissions.json"), '{"version":1,"agents":{"a":{"rules":[]}}}', "utf8");
    await expect(bootstrap({ cwd: dir, logger: silentLogger })).rejects.toMatchObject({ code: "CONFIG_INVALID" });
  });
});
// rename-keep-end

describe("loadConfig", () => {
  it("opens a store kept under its name from before the rename, moved to the current one when it can be", async () => {
    const dir = await temp();
    await writeFile(join(dir, CONFIG_FILENAMES[0]!), "version: 1\n", "utf8");
    const legacy = join(dir, ".orca"); // rename-keep: a store from before the rename
    await mkdir(join(legacy, "runs"), { recursive: true });
    await writeFile(join(legacy, "runs", "run_old.jsonl"), "");
    const { config, configDir } = await loadConfig(dir);
    const storeDir = resolve(configDir, config.storeDir);
    expect(await readdir(join(storeDir, "runs"))).toEqual(["run_old.jsonl"]);
  });

  it("reads YAML and JSON, and reports the config directory", async () => {
    const dir = await temp();
    await writeFile(join(dir, "orrery.config.yaml"), "version: 1\nstoreDir: .state\n", "utf8");
    expect(await loadConfig(dir)).toMatchObject({ config: { storeDir: ".state" }, configDir: resolve(dir) });

    const jsonDir = await temp();
    const jsonFile = join(jsonDir, "orrery.config.json");
    await writeFile(jsonFile, JSON.stringify({ version: 1, storeDir: ".json-store" }), "utf8");
    expect(await loadConfig(jsonDir, jsonFile)).toMatchObject({ config: { storeDir: ".json-store" } });
  });

  it("falls back to the defaults when there is no config at all", async () => {
    const dir = await temp();
    const { config } = await loadConfig(dir, undefined);
    // findConfig may find a config above a temp dir on an odd machine; compare
    // against the defaults only when it genuinely found nothing.
    if (!(await findConfig(dir))) expect(config).toEqual(parseOrreryConfig({}));
  });

  it("names the offending file when the config does not parse", async () => {
    const dir = await temp();
    await writeFile(join(dir, "orrery.config.yaml"), "version: 9\n", "utf8");
    await expect(loadConfig(dir)).rejects.toMatchObject({
      code: "CONFIG_INVALID",
      message: expect.stringContaining("orrery.config.yaml"),
    });
  });
});

describe("makeWorkspaceProvider", () => {
  const agents = () => new AgentRegistry().addHost(new LocalHost({ id: "local", type: "local" }));

  it("builds each provider the config can name, resolving relative paths against the config dir", () => {
    const local = makeWorkspaceProvider(
      parseOrreryConfig({ workspace: { provider: "local", root: "sub" } }),
      "/cfg",
      new AgentRegistry(),
    );
    expect(local).toBeInstanceOf(LocalWorkspaceProvider);

    const kepler = makeWorkspaceProvider(
      parseOrreryConfig({ workspace: { provider: "kepler", taskDir: "/tasks/x" } }),
      "/cfg",
      new AgentRegistry(),
    );
    expect(kepler).toBeInstanceOf(KeplerTaskWorkspaceProvider);
    expect(kepler.name).toBe("kepler");

    const worktree = makeWorkspaceProvider(
      parseOrreryConfig({ workspace: { provider: "git-worktree", repo: "repo", worktreeRoot: "wt" } }),
      "/cfg",
      agents(),
    );
    expect(worktree).toBeInstanceOf(GitWorktreeProvider);

    // Absolute paths are kept as they are.
    expect(
      makeWorkspaceProvider(
        parseOrreryConfig({ workspace: { provider: "git-worktree", repo: "/abs/repo", worktreeRoot: "/abs/wt" } }),
        "/cfg",
        agents(),
      ),
    ).toBeInstanceOf(GitWorktreeProvider);
  });

  it("uses KEPLER_TASK_DIR, then the config dir, when the kepler provider names no task dir", () => {
    const previous = process.env.KEPLER_TASK_DIR;
    try {
      process.env.KEPLER_TASK_DIR = "/tasks/from-env";
      expect(
        makeWorkspaceProvider(parseOrreryConfig({ workspace: { provider: "kepler" } }), "/cfg", new AgentRegistry()),
      ).toBeInstanceOf(KeplerTaskWorkspaceProvider);
      delete process.env.KEPLER_TASK_DIR;
      expect(
        makeWorkspaceProvider(parseOrreryConfig({ workspace: { provider: "kepler" } }), "/cfg", new AgentRegistry()),
      ).toBeInstanceOf(KeplerTaskWorkspaceProvider);
    } finally {
      if (previous === undefined) delete process.env.KEPLER_TASK_DIR;
      else process.env.KEPLER_TASK_DIR = previous;
    }
  });
});

describe("makeHumanInput", () => {
  it("maps each mode to its port", async () => {
    const auto = makeHumanInput(parseOrreryConfig({ humanInput: { mode: "auto", option: "hold" } }));
    await expect(
      auto.ask({
        runId: "r",
        stepRunId: "s",
        requestId: "hi",
        kind: "decision",
        question: "?",
        options: ["ship"].map(toGateOption),
        context: {},
      }),
    ).resolves.toBe("hold");
    expect(makeHumanInput(parseOrreryConfig({ humanInput: { mode: "pause" } }))).toBeInstanceOf(PausingHumanInput);
    // The CLI port only reads stdin once something asks it a question.
    expect(typeof makeHumanInput(parseOrreryConfig({ humanInput: { mode: "cli" } })).ask).toBe("function");
  });
});

describe("bootstrap", () => {
  it("stamps the store format and refuses a store from a newer format (#566)", async () => {
    const dir = await temp();
    await writeFile(join(dir, "tiny.yaml"), WORKFLOW, "utf8");
    await writeFile(join(dir, "orrery.config.yaml"), "version: 1\nworkflows: [tiny.yaml]\ntemplates: []\n", "utf8");
    await bootstrap({ cwd: dir, logger: silentLogger });
    const marker = JSON.parse(await readFile(join(dir, ".orrery", "store-format.json"), "utf8")) as { epoch: string };
    const manifest = JSON.parse(
      await readFile(fileURLToPath(new URL("../../../release-compatibility.json", import.meta.url)), "utf8"),
    ) as { storeEpoch: string };
    expect(marker.epoch).toBe(manifest.storeEpoch);
    const newer = JSON.stringify({ ...marker, epoch: "future-format-v9", writtenBy: "9.0.0" });
    await writeFile(join(dir, ".orrery", "store-format.json"), newer, "utf8");
    await expect(bootstrap({ cwd: dir, logger: silentLogger })).rejects.toMatchObject({
      code: "STORE_FORMAT",
      details: { reason: "NEWER" },
    });
    expect(await readFile(join(dir, ".orrery", "store-format.json"), "utf8")).toBe(newer);
  });

  it("wires an app from a config file on disk", async () => {
    const dir = await temp();
    await writeFile(join(dir, "tiny.yaml"), WORKFLOW, "utf8");
    await writeFile(join(dir, "orrery.config.yaml"), "version: 1\nworkflows: [tiny.yaml]\ntemplates: []\n", "utf8");
    const app = await bootstrap({ cwd: dir, logger: silentLogger });
    expect(app.configDir).toBe(resolve(dir));
    expect(app.workflows.has("tiny")).toBe(true);
    expect(app.program).toBeDefined();
    expect(await app.plan.listPlans()).toEqual([]);
  });

  it("takes a programmatic config and in-memory stores, skipping discovery entirely", async () => {
    const dir = await temp();
    await writeFile(join(dir, "tiny.yaml"), WORKFLOW, "utf8");
    const config: OrreryConfig = parseOrreryConfig({ version: 1, workflows: [join(dir, "tiny.yaml")], templates: [] });
    const app = await bootstrap({ config, configDir: dir, cwd: dir, ephemeral: true, logger: silentLogger });
    expect(app.config).toBe(config);
    expect(app.workflows.has("tiny")).toBe(true);
    // configDir defaults to cwd when a programmatic config does not name one.
    expect((await bootstrap({ config, cwd: dir, ephemeral: true, logger: silentLogger })).configDir).toBe(dir);
  });

  it("loads plugins by relative path and lets them register executors", async () => {
    const dir = await temp();
    await writeFile(join(dir, "tiny.yaml"), WORKFLOW, "utf8");
    await writeFile(
      join(dir, "plugin.mjs"),
      `export default { name: "test-plugin", register(api) { api.executors.register({ type: "custom:noop", async execute() { return { status: "completed" }; } }); } };\n`,
      "utf8",
    );
    await writeFile(
      join(dir, "orrery.config.yaml"),
      'version: 1\nworkflows: [tiny.yaml]\ntemplates: []\nplugins: ["./plugin.mjs"]\n',
      "utf8",
    );
    const app = await bootstrap({ cwd: dir, ephemeral: true, logLevel: "debug", logger: silentLogger });
    expect(app.workflows.has("tiny")).toBe(true);
  });

  it("refuses a module that is not a plugin", async () => {
    const dir = await temp();
    await writeFile(join(dir, "tiny.yaml"), WORKFLOW, "utf8");
    await writeFile(join(dir, "not-a-plugin.mjs"), "export default { name: 'nope' };\n", "utf8");
    await writeFile(
      join(dir, "orrery.config.yaml"),
      'version: 1\nworkflows: [tiny.yaml]\ntemplates: []\nplugins: ["./not-a-plugin.mjs"]\n',
      "utf8",
    );
    await expect(bootstrap({ cwd: dir, ephemeral: true, logger: silentLogger })).rejects.toMatchObject({
      code: "CONFIG_INVALID",
      message: expect.stringContaining("no default OrreryPlugin export"),
    });
  });

  /**
   * #271: the sidecar a run's session evaluates has to be the file the daemon's
   * `inputs.answer` appends to - `permissionPolicyPath(app.configDir)` - or an "allow
   * always" the person was told was recorded never decides anything.
   */
  it("binds the permission sidecar the daemon writes to every session it opens", async () => {
    const dir = await temp();
    let opened: OpenSessionOptions | undefined;
    const factory = makeSessionFactory({ configDir: dir, storeDir: ".orrery" }, async (options) => {
      opened = options;
      return { closed: new Promise<void>(() => undefined), close: async () => undefined } as unknown as AgentSession;
    });
    await factory({
      host: new LocalHost({ id: "local", type: "local" }),
      agent: AgentSpecSchema.parse({ id: "a", command: "x" }),
      cwd: dir,
    });
    // The workspace sidecar, first and alone: a user-scoped file layers under it later (ADR 0009).
    expect(opened?.permissionFiles).toEqual([permissionPolicyPath(dir)]);
    expect(permissionPolicyPath(dir)).toBe(join(dir, "orrery.permissions.json"));
    // And Orrery's own files beside it, so no agent policy can open them (C4-01).
    expect(opened?.protectedPaths).toEqual(orreryProtectedPaths({ configDir: dir, storeDir: ".orrery" }));

    // And an app over a real config directory gets that factory rather than the bare
    // `openAcpSession` an Orchestrator falls back to.
    await writeFile(join(dir, "orrery.config.yaml"), "version: 1\nworkflows: []\ntemplates: []\n", "utf8");
    const app = await bootstrap({ cwd: dir, logger: silentLogger });
    expect(app.orchestrator.sessionFactory).not.toBe(openAcpSession);
    // Ephemeral is the one-shot (`orrery agent ping`): no durable workspace state, no sidecar.
    const throwaway = await bootstrap({ cwd: dir, ephemeral: true, logger: silentLogger });
    expect(throwaway.orchestrator.sessionFactory).toBe(openAcpSession);
  });

  it("refuses a read-only session for an agent that is not a Codex app-server one, opening nothing (#1176)", async () => {
    const dir = await temp();
    const open = vi.fn(async () => ({}) as AgentSession);
    const factory = makeSessionFactory({ configDir: dir, storeDir: ".orrery" }, open);
    await expect(
      factory({
        host: new LocalHost({ id: "local", type: "local" }),
        agent: AgentSpecSchema.parse({ id: "a", command: "x" }),
        cwd: dir,
        readOnly: true,
      }),
    ).rejects.toMatchObject({ code: "NOT_SUPPORTED", message: expect.stringMatching(/cannot run a code review step/) });
    expect(open).not.toHaveBeenCalled();
    // And the ACP launch itself never opens a session read-only.
    await expect(
      openAcpSession({
        host: new LocalHost({ id: "local", type: "local" }),
        agent: AgentSpecSchema.parse({ id: "a", command: "x" }),
        cwd: dir,
        readOnly: true,
      }),
    ).rejects.toMatchObject({ code: "NOT_SUPPORTED", message: expect.stringMatching(/cannot be opened read-only/) });
  });

  it("refuses to start when a workflow does not validate, listing every problem", async () => {
    const dir = await temp();
    await writeFile(
      join(dir, "broken.yaml"),
      "id: broken\nname: Broken\nstart: s\nnodes:\n  s: { type: start }\n  gone: { type: subworkflow, workflow: missing }\nedges:\n  - { from: s, to: gone }\n",
      "utf8",
    );
    await writeFile(join(dir, "orrery.config.yaml"), "version: 1\nworkflows: [broken.yaml]\ntemplates: []\n", "utf8");
    await expect(bootstrap({ cwd: dir, ephemeral: true, logger: silentLogger })).rejects.toMatchObject({
      code: "WORKFLOW_INVALID",
      details: { problems: expect.arrayContaining([expect.stringContaining("broken")]) },
    });
  });

  it("refuses to start when a plugin's executor rejects its own custom node (#308)", async () => {
    const dir = await temp();
    await writeFile(
      join(dir, "custom.yaml"),
      'id: custom\nname: Custom\nstart: s\nnodes:\n  s: { type: start }\n  bad: { type: "custom:strict" }\n  done: { type: end }\nedges:\n  - { from: s, to: bad }\n  - { from: bad, to: done }\n',
      "utf8",
    );
    await writeFile(
      join(dir, "plugin.mjs"),
      'export default { name: "strict", register(api) { api.executors.register({ type: "custom:strict", validate: (node) => ("field" in node ? {} : { errors: [{ path: "field", message: "Required" }] }), async execute() { return { kind: "completed", result: { artifactIds: [], data: {} } }; } }); } };\n',
      "utf8",
    );
    await writeFile(
      join(dir, "orrery.config.yaml"),
      'version: 1\nworkflows: [custom.yaml]\ntemplates: []\nplugins: ["./plugin.mjs"]\n',
      "utf8",
    );
    await expect(bootstrap({ cwd: dir, ephemeral: true, logger: silentLogger })).rejects.toMatchObject({
      code: "WORKFLOW_INVALID",
      details: { problems: ["custom: workflow(custom).nodes.bad.field: Required"] },
    });
  });
});
