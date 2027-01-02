/**
 * The server's own configuration from this computer (#1233 steps 7 and 8): against a real
 * daemon, as the tunnel reaches it, with the server's CLI run where the ssh would run it. The
 * credential is issued for this change only and revoked afterwards; the edits are the Config
 * surface's own plans, applied once and then `current`.
 *
 * Needs `pnpm run build` (it runs the compiled CLI), like the other two-daemon tests.
 */
import { execFile, spawnSync } from "node:child_process";
import { mkdirSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import type { RemoteResult } from "@orrery/protocol/remote-access";
import { CLI_ENTRY, startTestDaemon, type TestDaemon } from "@orrery/testing/two-daemons";
import { applyServerConfig, serverConfigEdits } from "../src/commands/remote-server-config.js";

let server: TestDaemon;
const CONFIG = "# the server's own config\nworkflows: []\ntemplates: []\n";

beforeAll(async () => {
  server = await startTestDaemon({ name: "host-config", config: CONFIG });
}, 90_000);
afterAll(async () => {
  await server?.close();
});

/**
 * The server's CLI, run in its workspace as the ssh login would run the managed launcher. This process
 * goes on meanwhile, as it does while ssh runs: stopped for six seconds, it would send its next request
 * on the connection that the daemon has closed by then.
 */
const run = (server: TestDaemon, command: readonly string[]) =>
  new Promise<RemoteResult>((resolve) => {
    const child = execFile(
      process.execPath,
      [CLI_ENTRY, ...command.slice(1)],
      { cwd: server.dir, env: { PATH: process.env.PATH ?? "", HOME: join(server.dir, "..", "home") } },
      (_error, stdout, stderr) =>
        resolve({ code: child.exitCode ?? 1, stdout, serverLines: stderr.split("\n").filter(Boolean) }),
    );
  });

const commands: string[][] = [];
async function exec(command: readonly string[]): Promise<RemoteResult> {
  commands.push([...command]);
  return run(server, command);
}

function credentials(): { label?: string; revokedAt?: string; expiresAt?: string; permissions?: string[] }[] {
  const out = spawnSync(process.execPath, [CLI_ENTRY, "auth", "list", "--json"], {
    cwd: server.dir,
    encoding: "utf8",
    env: { PATH: process.env.PATH ?? "", HOME: join(server.dir, "..", "home") },
  });
  return JSON.parse(out.stdout) as never;
}

const checkout = () => {
  const dir = join(server.dir, "..", "checkouts", "app");
  mkdirSync(dir, { recursive: true });
  return dir;
};

describe("the server's configuration from this computer (#1233)", () => {
  it("writes and applies the workspace and agents, keeps the file's comments, and revokes its credential", async () => {
    const repository = {
      name: "app",
      workspace: {
        provider: "git-worktree" as const,
        repo: checkout(),
        baseBranch: "refs/heads/main",
        fetchRemote: "origin" as const,
        allowedRefs: ["refs/heads/main"],
      },
    };
    const agent = {
      id: "codex",
      name: "Codex",
      command: process.execPath,
      args: ["/srv/orrery/agents/codex/2.18.0/files/index.js"],
      env: { CODEX_HOME: "/srv/orrery/agents/codex/home" },
    };
    const before = credentials().length;
    const outcome = await applyServerConfig({
      exec,
      url: server.url,
      serverCommand: "orrery",
      wants: { repository, agents: [agent] },
    });
    expect(outcome).toMatchObject({ left: [], credential: { revoked: true } });
    expect(["applied", "restart-required"]).toContain(outcome.kind);
    const text = readFileSync(join(server.dir, "orrery.config.yaml"), "utf8");
    expect(text.startsWith("# the server's own config")).toBe(true);
    expect(text).toContain(`repo: ${repository.workspace.repo}`);
    expect(text).toContain("CODEX_HOME: /srv/orrery/agents/codex/home");
    // One credential for this change, labelled, short-lived and revoked.
    const issued = credentials();
    expect(issued).toHaveLength(before + 1);
    const mine = issued.at(-1)!;
    expect(mine.label).toMatch(/^orrery-host-setup-[0-9a-f]{16}$/);
    expect(mine.revokedAt).toBeDefined();
    // Only what the change needs: no runs, secrets or anything else the owner holds.
    expect([...(mine.permissions ?? [])].sort()).toEqual(["config.read", "config.write"]);
    expect(Date.parse(mine.expiresAt!) - Date.now()).toBeLessThanOrEqual(15 * 60_000);
    expect(commands.map((c) => c.slice(1, 3))).toEqual([
      ["auth", "issue"],
      ["auth", "list"],
      ["auth", "revoke"],
      ["auth", "list"],
    ]);

    // Again: nothing to change, and that credential is revoked too.
    const again = await applyServerConfig({
      exec,
      url: server.url,
      serverCommand: "orrery",
      wants: { repository, agents: [agent] },
    });
    // A workspace change waits for the daemon's restart: until it runs, a second run never calls
    // it current and writes nothing.
    expect(again).toEqual(
      outcome.kind === "applied"
        ? { kind: "current", left: [], credential: { revoked: true } }
        : { kind: "pending", state: "restart-required", left: [], credential: { revoked: true } },
    );
    expect(
      credentials().every(
        (c) => c.revokedAt !== undefined || c.label === undefined || !c.label.startsWith("orrery-host-setup-"),
      ),
    ).toBe(true);
  }, 120_000);

  it("refuses a daemon address that is not the tunnel's loopback port, before issuing anything", async () => {
    commands.length = 0;
    await expect(
      applyServerConfig({ exec, url: "http://192.0.2.1:6722", serverCommand: "orrery", wants: { agents: [] } }),
    ).rejects.toThrow(/loopback port/);
    expect(commands).toEqual([]);
  });

  it("revokes its credential when the server's shell prints text around the answer", async () => {
    const noisy = async (command: readonly string[]) => {
      const result = await exec(command);
      // Another credential's token too, as a banner or a log may hold: never a reason to revoke it.
      return { ...result, stdout: `Welcome\n${other.token}\n${result.stdout}` };
    };
    const other = JSON.parse(
      (await exec(["orrery", "auth", "issue", "someone", "--preset", "viewer", "--label", "other", "--json"])).stdout,
    ) as { token: string };
    const before = credentials().length;
    await expect(
      applyServerConfig({ exec: noisy, url: server.url, serverCommand: "orrery", wants: { agents: [] } }),
    ).rejects.toThrow(/Nothing was changed there\.$/);
    const issued = credentials().slice(before);
    expect(issued).toHaveLength(1);
    expect(issued[0]!.revokedAt).toBeDefined();
    expect(credentials().find((c) => c.label === "other")!.revokedAt).toBeUndefined();
  }, 60_000);

  it.each(["thrown", "255"])(
    "revokes a credential whose answer was lost (%s), and no other",
    async (how) => {
      const label = `other-${how}`;
      await exec(["orrery", "auth", "issue", "orrery-host-setup", "--preset", "viewer", "--label", label, "--json"]);
      const before = credentials().length;
      const lossy = async (command: readonly string[]) => {
        const result = await exec(command);
        if (command[2] !== "issue") return result;
        if (how === "thrown") throw new Error("The command took too long.");
        return { ...result, code: 255, stdout: "" };
      };
      await expect(
        applyServerConfig({ exec: lossy, url: server.url, serverCommand: "orrery", wants: { agents: [] } }),
      ).rejects.toThrow(/Nothing was changed there\.$/);
      const issued = credentials().slice(before);
      expect(issued).toHaveLength(1);
      expect(issued[0]!.revokedAt).toBeDefined();
      expect(credentials().find((c) => c.label === label)!.revokedAt).toBeUndefined();
    },
    60_000,
  );

  it.each([
    ["the list cannot be read either", undefined],
    ["the list does not have it yet, as the command may still be running", "[]"],
  ])("says when a lost credential would expire: %s", async (_what, list) => {
    const calls: string[][] = [];
    await expect(
      applyServerConfig({
        exec: async (command) => {
          calls.push([...command]);
          if (command[2] === "issue" || list === undefined) throw new Error("The connection was lost.");
          return { code: 0, serverLines: [], stdout: list };
        },
        url: "http://127.0.0.1:1",
        serverCommand: "orrery",
        wants: { agents: [] },
        now: () => new Date("2030-01-01T00:00:00.000Z"),
      }),
    ).rejects.toThrow(/connection was lost.*could not be confirmed revoked; it expires at 2030-01-01T00:15:00\.000Z/);
    expect(calls.map((c) => c.slice(1, 3))).toEqual([
      ["auth", "issue"],
      ["auth", "list"],
    ]);
  });

  it.each([
    ["principal", { principal: "someone" }],
    ["label", { label: "orrery-host-setup-0123456789abcdef" }],
    ["expiry", { expiresAt: "2031-01-01T00:00:00.000Z" }],
  ])("refuses a credential with another %s, and does not revoke it by the id it names", async (_what, change) => {
    const calls: string[][] = [];
    await expect(
      applyServerConfig({
        exec: async (command) => {
          calls.push([...command]);
          const flag = (name: string) => command[command.indexOf(name) + 1];
          if (command[2] !== "issue") return { code: 1, serverLines: [], stdout: "" };
          const credential = {
            id: "AAAAAAAAAAAA",
            principal: command[3],
            label: flag("--label"),
            expiresAt: flag("--expires-at"),
            ...change,
          };
          return { code: 0, serverLines: [], stdout: JSON.stringify({ token: "orca1.AAAAAAAAAAAA.x", credential }) };
        },
        url: "http://127.0.0.1:1",
        serverCommand: "orrery",
        wants: { agents: [] },
      }),
    ).rejects.toThrow(/did not issue the credential.*could not be confirmed revoked; it expires at/);
    expect(calls.map((c) => c.slice(1, 3))).toEqual([
      ["auth", "issue"],
      ["auth", "list"],
    ]);
  });
});

describe("an interrupted change on the server (#1233)", () => {
  let server: TestDaemon;
  beforeAll(async () => {
    server = await startTestDaemon({ name: "host-config-2", config: CONFIG });
  }, 90_000);
  afterAll(async () => {
    await server?.close();
  });
  const exec = (command: readonly string[]) => run(server, command);
  const copilot = {
    id: "copilot",
    name: "Copilot",
    command: "/srv/orrery/agents/copilot/1.0.114/files/copilot",
    args: ["--acp"],
    env: { COPILOT_HOME: "/srv/orrery/agents/copilot/home" },
  };

  it("says when its credential could not be confirmed revoked, with when it expires", async () => {
    const outcome = await applyServerConfig({
      exec: async (command) =>
        command[2] === "revoke" ? { code: 1, stdout: "", serverLines: ["error"] } : exec(command),
      url: server.url,
      serverCommand: "orrery",
      wants: { agents: [] },
      now: () => new Date("2030-01-01T00:00:00.000Z"),
    });
    expect(outcome).toEqual({
      kind: "current",
      left: [],
      credential: { revoked: false, expiresAt: "2030-01-01T00:15:00.000Z" },
    });
  });

  it("reports a saved change whose apply was lost, then never calls the saved bytes current or applies them", async () => {
    const lost: typeof fetch = async (target, init) => {
      if ((init?.body as string).includes('"config.apply"')) throw new Error("connection reset");
      return fetch(target, init);
    };
    const first = await applyServerConfig({
      exec,
      url: server.url,
      serverCommand: "orrery",
      wants: { agents: [copilot] },
      fetch: lost,
    });
    expect(first).toMatchObject({ kind: "apply-unknown", credential: { revoked: true } });
    expect(readFileSync(join(server.dir, "orrery.config.yaml"), "utf8")).toContain("COPILOT_HOME");

    // Run again: the saved file has it, the daemon does not run it. Pending, and nothing written.
    const sent: string[] = [];
    const watch: typeof fetch = async (target, init) => {
      sent.push(String((JSON.parse(init?.body as string) as { method: string }).method));
      return fetch(target, init);
    };
    const again = await applyServerConfig({
      exec,
      url: server.url,
      serverCommand: "orrery",
      wants: { agents: [copilot] },
      fetch: watch,
    });
    expect(again).toMatchObject({ kind: "pending", credential: { revoked: true } });
    expect(sent).toEqual(["config.get"]);
  }, 60_000);
});

describe("serverConfigEdits", () => {
  it("plans each agent against what the one before adds, and reports what it leaves", () => {
    const entry = (id: string) => ({
      id,
      name: id,
      command: "/r/current/runtime/bin/node",
      args: [`/r/agents/${id}/1.0.0/files/x.js`],
      env: { HOME_DIR: `/r/agents/${id}/home` },
    });
    const { edits, left } = serverConfigEdits(undefined, { agents: [entry("codex"), entry("copilot")] });
    expect(edits).toEqual([
      { kind: "set", path: ["agents"], value: [entry("codex")] },
      { kind: "insert", path: ["agents"], index: 1, value: entry("copilot") },
    ]);
    expect(left).toEqual([]);
    const conflict = serverConfigEdits({ agents: [{ id: "codex", type: "ssh" }] }, { agents: [entry("codex")] });
    expect(conflict.edits).toEqual([]);
    expect(conflict.left[0]).toMatch(/^codex: .*not an ACP agent/);
  });
});
