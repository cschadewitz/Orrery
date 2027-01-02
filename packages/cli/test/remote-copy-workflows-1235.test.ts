/**
 * Workflows copied from this computer's workspace to a managed server, from the command line
 * (#1235): `applyServerConfig` with `workflows`, against a real daemon as the tunnel reaches it.
 * The files go through the real `copyWorkflowFiles`, with every "remote" command run as its words
 * in the daemon's own home, as ssh would run them; the daemon then loads them from there.
 *
 * Needs `pnpm run build` (it runs the compiled CLI), like the other two-daemon tests.
 */
import { execFile } from "node:child_process";
import { copyFileSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { assertRemoteCommand, type RemoteResult } from "@orrery/protocol/remote-access";
import type { CourierTransport } from "@orrery/protocol/server-courier";
import { copyWorkflowFiles, serverRoot, workflowCatalog, workflowOffers } from "@orrery/protocol/server-workflows";
import { CLI_ENTRY, startTestDaemon, type TestDaemon } from "@orrery/testing/two-daemons";
import type { CommandContext } from "../src/commands/index.js";
import { remoteCommand } from "../src/commands/remote.js";
import {
  applyServerConfig,
  workflowCopyOrder,
  type ServerWorkflowWants,
} from "../src/commands/remote-server-config.js";

const CONFIG = [
  "# the server's own config",
  "workflows: []",
  "templates: []",
  "agents:",
  "  - { id: worker, name: Worker, command: node, args: [] }",
  "roles: { worker: worker }",
  "",
].join("\n");

const PARENT = `id: parent
name: Parent
start: s
nodes:
  s:
    type: start
  child:
    type: subworkflow
    workflow: child
  done:
    type: end
    outcome: success
edges:
  - { from: s, to: child }
  - { from: child, to: done }
`;
const CHILD = `id: child
name: Child
start: s
nodes:
  s:
    type: start
  ask:
    type: agent
    agent: { role: worker }
    template: copied/ask
  done:
    type: end
    outcome: success
edges:
  - { from: s, to: ask }
  - { from: ask, to: done }
`;
const ASK = "---\nid: copied/ask\n---\nAsk the question.\n";

const dirs: string[] = [];
const tmp = () => {
  const dir = mkdtempSync(join(tmpdir(), "orrery-copy-workflows-test-"));
  dirs.push(dir);
  return dir;
};

/** This computer's workspace: a workflow that runs another, which uses a template. */
function workspace() {
  const dir = tmp();
  mkdirSync(join(dir, "workflows"));
  mkdirSync(join(dir, "templates"));
  writeFileSync(join(dir, "workflows/parent.yaml"), PARENT);
  writeFileSync(join(dir, "workflows/child.yaml"), CHILD);
  writeFileSync(join(dir, "templates/ask.md"), ASK);
  return join(dir, "orrery.config.yaml");
}

let server: TestDaemon;
let home: string;
beforeAll(async () => {
  server = await startTestDaemon({ name: "copy-workflows", config: CONFIG });
  home = join(server.dir, "..", "home");
  mkdirSync(join(home, ".local/share/orrery-server"), { recursive: true });
}, 90_000);
afterAll(async () => {
  await server?.close();
  for (const dir of dirs.splice(0)) rmSync(dir, { recursive: true, force: true });
});

/** Every command the change runs on the "server": the CLI in its workspace, anything else in its home. */
const commands: string[][] = [];
async function exec(command: readonly string[]): Promise<RemoteResult> {
  assertRemoteCommand(command);
  commands.push([...command]);
  const cli = command[0] === "orrery";
  // Not blocking, as over ssh: a blocked process misses that the daemon closed an idle connection.
  return new Promise((done) => {
    const child = execFile(
      cli ? process.execPath : command[0]!,
      cli ? [CLI_ENTRY, ...command.slice(1)] : command.slice(1),
      {
        cwd: cli ? server.dir : home,
        encoding: "utf8",
        env: { PATH: process.env.PATH ?? "", HOME: home },
      },
      (_error, stdout, stderr) =>
        done({ code: child.exitCode ?? 1, stdout, serverLines: stderr.split("\n").filter(Boolean) }),
    );
  });
}
const transport: CourierTransport = {
  exec,
  upload: (path, remotePath) => {
    copyFileSync(path, remotePath.startsWith("/") ? remotePath : join(home, remotePath));
    return Promise.resolve();
  },
};

async function wants(ids: string[], copy?: ServerWorkflowWants["copy"]): Promise<ServerWorkflowWants> {
  const config = workspace();
  return {
    catalog: await workflowCatalog(config, {}),
    ids,
    root: await serverRoot(transport),
    copy: copy ?? ((files) => copyWorkflowFiles(transport, files)),
  };
}

const configText = () => readFileSync(join(server.dir, "orrery.config.yaml"), "utf8");

describe("copying workflows to the server from the command line (#1235)", () => {
  it("leaves everything as it is when not every file arrived", async () => {
    const asked = await wants(["parent"], async (files) => ({
      installed: files.slice(1).map((file) => file.dest),
      notInstalled: [{ dest: files[0]!.dest, reason: "it did not arrive intact on the server" }],
    }));
    const outcome = await applyServerConfig({
      exec,
      url: server.url,
      serverCommand: "orrery",
      wants: { agents: [], workflows: asked },
    });
    expect(outcome.kind).toBe("current");
    expect(outcome.left).toEqual([
      expect.stringMatching(/^child, parent: not all of their files arrived on the server, so none of them was added/),
    ]);
    expect(configText()).toBe(CONFIG);
  }, 60_000);

  it("copies a workflow, the one it runs and the template that one uses, lists them and applies it", async () => {
    commands.length = 0;
    const asked = await wants(["parent"]);
    const outcome = await applyServerConfig({
      exec,
      url: server.url,
      serverCommand: "orrery",
      wants: { agents: [], workflows: asked },
    });
    expect(outcome).toMatchObject({ kind: "applied", left: [], credential: { revoked: true } });
    const root = asked.root;
    const copied = readdirSync(join(root, "copied/workflows")).sort();
    expect(copied).toEqual([
      expect.stringMatching(/^child\.[0-9a-f]{16}\.yaml$/),
      expect.stringMatching(/^parent\.[0-9a-f]{16}\.yaml$/),
    ]);
    expect(readdirSync(join(root, "copied/templates"))).toEqual([
      expect.stringMatching(/^copied_ask\.[0-9a-f]{16}\.md$/),
    ]);
    const text = configText();
    expect(text.startsWith("# the server's own config")).toBe(true);
    // The one it runs is listed first, so the server has it before the workflow that runs it.
    expect(text.indexOf(`${root}/copied/workflows/child.`)).toBeGreaterThan(0);
    expect(text.indexOf(`${root}/copied/workflows/child.`)).toBeLessThan(
      text.indexOf(`${root}/copied/workflows/parent.`),
    );
    expect(text).toContain(`${root}/copied/templates/copied_ask.`);
    // This change's credential could also list the server's workflows, and nothing more.
    const issue = commands.find((command) => command[2] === "issue")!;
    expect(issue.filter((_, i) => issue[i - 1] === "--permission").sort()).toEqual([
      "config.read",
      "config.write",
      "workflows.read",
    ]);

    // Again: the daemon runs them already, nothing is copied or written.
    const again = await applyServerConfig({
      exec,
      url: server.url,
      serverCommand: "orrery",
      wants: { agents: [], workflows: await wants(["parent"]) },
    });
    expect(again).toEqual({ kind: "current", left: [], credential: { revoked: true } });
    expect(configText()).toBe(text);
  }, 120_000);

  it("leaves a workflow whose id the server already has from elsewhere, and one this workspace lacks", async () => {
    const before = configText();
    const asked = await wants(["parent", "child", "missing"]);
    // Another copy of `child` on this computer: the server's is from elsewhere now.
    writeFileSync(
      asked.catalog.workflows.find((w) => w.id === "child")!.file,
      CHILD.replace("name: Child", "name: Other"),
    );
    asked.catalog = await workflowCatalog(join(asked.catalog.workflows[0]!.file, "..", "..", "orrery.config.yaml"), {});
    const outcome = await applyServerConfig({
      exec,
      url: server.url,
      serverCommand: "orrery",
      wants: { agents: [], workflows: asked },
    });
    expect(outcome.kind).toBe("current");
    expect(outcome.left).toEqual([
      "missing: this computer's workspace has no workflow called missing.",
      // `parent` is unchanged and listed already: current. The other `child` is never copied over the server's.
      "child: The server already has a workflow called child. Orrery does not copy over it, whatever it holds.",
    ]);
    expect(configText()).toBe(before);
  }, 60_000);
});

describe("workflowCopyOrder", () => {
  it("puts each workflow after the ones it runs that the server lacks, once each", async () => {
    const config = workspace();
    const view = workflowOffers(await workflowCatalog(config, {}), new Set(), new Map(), "/srv/orrery");
    expect(workflowCopyOrder(view, ["parent", "child", "parent"])).toEqual({ order: ["child", "parent"], left: [] });
    // The server has `child`: only `parent` goes.
    const served = workflowOffers(await workflowCatalog(config, {}), new Set(["child"]), new Map(), "/srv/orrery");
    expect(workflowCopyOrder(served, ["parent"])).toEqual({ order: ["parent"], left: [] });
  });
});

describe("orrery remote copy-workflows", () => {
  const ctx = (flags: CommandContext["flags"] = {}): CommandContext => ({
    cwd: tmp(),
    flags,
    positionals: ["copy-workflows", "casey@lab"],
    out: () => {},
    err: () => {},
  });
  const ON = { features: { env: { ORRERY_EXPERIMENTAL: "tailnet-hosts" } } };
  const tunnel = () => {
    throw new Error("no connection should be opened");
  };

  it("is not available with the flag off, needs a --workflow, and needs a workspace to copy from", async () => {
    await expect(remoteCommand(ctx({ workflow: "parent" }), { tunnel })).rejects.toThrow(
      /needs? the tailnet-hosts feature/,
    );
    await expect(remoteCommand(ctx(), { tunnel, tailnet: ON })).rejects.toThrow(/usage: orrery remote copy-workflows/);
    await expect(remoteCommand(ctx({ workflow: ["parent"] }), { tunnel, tailnet: ON })).rejects.toThrow(
      /no orrery.config.yaml here to copy workflows from/,
    );
  });
});
