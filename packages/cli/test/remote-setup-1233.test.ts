/**
 * The zero-touch host setup from the CLI (#1233): `orrery remote add <machine> --tailnet` carries
 * on after the install, joining this workspace's pool without YAML, enrolling, pushing a
 * repository and installing agents, and resumes from a journal bound to what was confirmed.
 * The transport is a fake that behaves like the real one about pins; enrollment, the push and
 * the agents are seams, each covered by its own tests.
 */
import { generateKeyPairSync } from "node:crypto";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { pinState, tunnelKeyIdentity, TunnelRefusal, type SshTunnelOptions } from "@orrery/protocol/remote-access";
import { newHostSetupJournal, markHostSetupStep } from "@orrery/protocol/host-setup";
import type { ReadTailnetOptions } from "@orrery/protocol/tailnet";
import { remoteCommand } from "../src/commands/remote.js";
import { continueHostSetup, hostSetupJournalFile, readHostSetupJournal } from "../src/commands/remote-setup.js";
import type { CommandContext } from "../src/commands/index.js";

function ed25519Key(): string {
  const { publicKey } = generateKeyPairSync("ed25519");
  const raw = Buffer.from(publicKey.export({ format: "jwk" }).x!, "base64url");
  const field = (bytes: Buffer) => Buffer.concat([Buffer.from([0, 0, 0, bytes.length]), bytes]);
  return `ssh-ed25519 ${Buffer.concat([field(Buffer.from("ssh-ed25519")), field(raw)]).toString("base64")}`;
}
const KEY = ed25519Key();
const ROOT = "/home/dev/.local/share/orrery-server";

const dirs: string[] = [];
const saved = { config: process.env.XDG_CONFIG_HOME };
let workspace: string;
let state: string;
const temp = () => {
  const dir = mkdtempSync(join(tmpdir(), "orrery-remote-setup-"));
  dirs.push(dir);
  return dir;
};
const CONFIG = `# my workspace
version: 2
storeDir: .orrery # kept as written
`;
beforeEach(() => {
  process.env.XDG_CONFIG_HOME = temp();
  workspace = temp();
  state = temp();
  writeFileSync(join(workspace, "orrery.config.yaml"), CONFIG);
});
afterEach(() => {
  if (saved.config === undefined) delete process.env.XDG_CONFIG_HOME;
  else process.env.XDG_CONFIG_HOME = saved.config;
  for (const d of dirs.splice(0)) rmSync(d, { recursive: true, force: true });
});

function scripts(): string {
  const dir = temp();
  writeFileSync(join(dir, "orrery-server-setup.py"), "print('setup')\n");
  writeFileSync(join(dir, "orrery-release.py"), "print('adapter')\n");
  return dir;
}

function ctx(positionals: string[], flags: CommandContext["flags"] = {}) {
  const lines: string[] = [];
  const errs: string[] = [];
  const context: CommandContext = {
    cwd: workspace,
    flags,
    positionals,
    out: (l) => lines.push(l),
    err: (l) => errs.push(l),
  };
  return { context, lines, errs };
}

const line = (value: unknown) => `orrery-setup: ${JSON.stringify(value)}`;

function tailnet(): ReadTailnetOptions {
  return {
    features: { env: { ORRERY_EXPERIMENTAL: "tailnet-hosts" } },
    cliPath: "/fake/tailscale",
    exists: () => true,
    run: () =>
      Promise.resolve({
        kind: "exited" as const,
        code: 0,
        stdout: JSON.stringify({
          BackendState: "Running",
          Peer: {
            "nodekey:1": {
              ID: "nBuild1",
              DNSName: "build-1.example-tailnet.ts.net.",
              OS: "linux",
              Online: true,
              TailscaleIPs: ["100.101.102.103"],
              sshHostKeys: [KEY],
            },
          },
        }),
      }),
  };
}

/** A server presenting KEY that inspects as `account` and sets up when asked. */
function fakeServer(account = "dev", serverRoot = ROOT) {
  const commands: string[][] = [];
  const opened: SshTunnelOptions[] = [];
  const uploads: string[] = [];
  const make = (options: SshTunnelOptions) => {
    opened.push(options);
    let sealed: string | undefined;
    return {
      get pinnedKeys() {
        return sealed;
      },
      open: async () => {
        const pins = options.knownHostsFile;
        if (pinState(pins) === "none") {
          if (options.pinnedOnly) throw new TunnelRefusal("host-key-missing");
          mkdirSync(dirname(pins), { recursive: true });
          writeFileSync(pins, `orrery-build-1 ${KEY}\n`);
        }
        if (!readFileSync(pins, "utf8").includes(KEY)) throw new TunnelRefusal("host-key-changed");
        sealed = tunnelKeyIdentity(pins, false);
        return "http://127.0.0.1:1";
      },
      upload: async (_path: string, remotePath: string) => {
        uploads.push(remotePath);
      },
      exec: async (command: string[]) => {
        commands.push(command);
        // Where the server's root resolves now (`serverRoot`).
        if (command[0] === "realpath") return { code: 0, serverLines: [], stdout: `${serverRoot}\n` };
        return {
          code: 0,
          serverLines: [],
          stdout: command.includes("--inspect")
            ? line({ inspected: true, account, root: ROOT, current: null })
            : [
                line({ step: "stage", result: "changed", detail: "" }),
                line({ done: true, account, root: ROOT, command: `${ROOT}/orrery`, version: "0.9.0", port: 6722 }),
              ].join("\n"),
        };
      },
      close: async () => {},
    };
  };
  return { make, commands, opened, uploads };
}

const codeOf = (errs: string[]) => /--confirm (\S+)/.exec(errs.join("\n"))![1]!;

describe("orrery remote add --tailnet, all the way into the pool (#1233)", () => {
  it("installs, joins the pool without YAML, enrolls with the confirmed keys, and resumes without redoing", async () => {
    const server = fakeServer();
    const enrolled: [string, readonly string[]][] = [];
    const deps = {
      tunnel: server.make,
      scripts: scripts(),
      version: "0.9.0",
      tailnet: tailnet(),
      stateDir: state,
      now: () => "2026-12-03T06:00:00.000Z",
      enroll: async (_: CommandContext, id: string, keys: readonly string[]) => {
        enrolled.push([id, keys]);
        return 0;
      },
    };
    const first = ctx(["add", "build-1"], { tailnet: true, pool: "builders" });
    expect(await remoteCommand(first.context, deps)).toBe(3);
    // Nothing is written before the confirmation.
    expect(readFileSync(join(workspace, "orrery.config.yaml"), "utf8")).toBe(CONFIG);

    const run = ctx(["add", "build-1"], { tailnet: true, pool: "builders", confirm: codeOf(first.errs) });
    expect(await remoteCommand(run.context, deps)).toBe(0);
    const text = readFileSync(join(workspace, "orrery.config.yaml"), "utf8");
    expect(text.startsWith(CONFIG.trimEnd())).toBe(true); // comments and bytes kept
    expect(text).toContain("destination: dev@build-1.example-tailnet.ts.net");
    expect(text).toContain(`serverCommand: ${ROOT}/orrery`);
    expect(text).toMatch(/pools:\n\s+- id: builders\n\s+remotes:\n\s+- build-1/);
    expect(enrolled).toEqual([["build-1", [expect.stringMatching(/^SHA256:/)]]]);
    const journal = readHostSetupJournal(hostSetupJournalFile("nBuild1", state)) as Record<string, unknown>;
    expect(journal).toMatchObject({
      remoteId: "build-1",
      binding: { node: "nBuild1", account: "dev", root: ROOT },
      done: { install: expect.any(String), join: expect.any(String), enroll: expect.any(String) },
    });

    // Run again with a repository: no new confirmation, no new install, no second join or enroll.
    const installs = server.commands.length;
    const pushed: string[] = [];
    const again = ctx(["add", "build-1"], { tailnet: true, pool: "builders", repo: "." });
    // It gets as far as the push, which the fake git refuses.
    await expect(
      remoteCommand(again.context, {
        ...deps,
        git: async () => {
          pushed.push("git");
          return { code: 1, stdout: "", stderr: "" };
        },
      }),
    ).rejects.toThrow(/not in a git repository/);
    expect(pushed).toEqual(["git"]);
    expect(server.commands.slice(installs).some((c) => c.includes("--expect-account"))).toBe(false); // no new install
    expect(enrolled).toHaveLength(1);
    expect(again.errs.join("\n")).toContain("carrying on from there");
    expect(again.errs.join("\n")).toContain("Join this workspace: already done.");
  });

  it("refuses to resume on another account, and starts over only with --restart", async () => {
    const file = hostSetupJournalFile("nBuild1", state);
    mkdirSync(dirname(file), { recursive: true });
    const journal = markHostSetupStep(
      newHostSetupJournal({ node: "nBuild1", account: "dev", root: ROOT, fingerprints: ["SHA256:x"] }, "build-1"),
      "install",
      "t",
    );
    writeFileSync(file, JSON.stringify(journal));
    const server = fakeServer();
    const deps = { tunnel: server.make, scripts: scripts(), version: "0.9.0", tailnet: tailnet(), stateDir: state };
    const run = ctx(["add", "build-1"], { tailnet: true, join: true });
    expect(await remoteCommand(run.context, deps)).toBe(2);
    expect(run.errs.join("\n")).toMatch(/confirmed with other details: the host keys/);
    expect(run.errs.join("\n")).toContain("--restart");
    expect(server.commands.some((c) => c.includes("--expect-account"))).toBe(false);

    const restart = ctx(["add", "build-1"], { tailnet: true, join: true, restart: true });
    expect(await remoteCommand(restart.context, deps)).toBe(3);
    expect(readHostSetupJournal(file)).toBeUndefined();
  });

  it("copies workflows only through the confirmed connection, and never to a server whose root moved", async () => {
    mkdirSync(join(workspace, "workflows"));
    writeFileSync(
      join(workspace, "workflows/review.yaml"),
      "id: review\nname: Review\nstart: s\nnodes:\n  s: { type: start }\n  done: { type: end, outcome: success }\nedges:\n  - { from: s, to: done }\n",
    );
    // The machine answers the confirmed setup, then its Orrery server resolves somewhere else.
    const server = fakeServer("dev", "/srv/elsewhere/orrery-server");
    const deps = { tunnel: server.make, scripts: scripts(), version: "0.9.0", tailnet: tailnet(), stateDir: state };
    const first = ctx(["add", "build-1"], { tailnet: true, workflow: ["review"] });
    expect(await remoteCommand(first.context, deps)).toBe(3);
    const before = server.opened.length;
    const run = ctx(["add", "build-1"], { tailnet: true, workflow: ["review"], confirm: codeOf(first.errs) });
    expect(await remoteCommand(run.context, deps)).toBe(2);
    expect(run.errs.join("\n")).toContain(
      `now at /srv/elsewhere/orrery-server, not at ${ROOT} as confirmed. Nothing was copied or changed there.`,
    );
    // No file went over, and no credential was issued, so nothing in its config could change.
    expect(server.uploads).toEqual([]);
    expect(server.commands.some((c) => c.includes("auth"))).toBe(false);
    // The config step used the profile the setup confirmed, held to exactly the keys it checked.
    const step = server.opened.at(-1)!;
    expect(step).toMatchObject({ pinnedOnly: true, expectKeys: expect.any(String) });
    expect(step.profile).toBe(server.opened[before]!.profile);
    expect(step.resolveHost).toBe(server.opened[before]!.resolveHost);
  });

  it("refuses the setup steps without --tailnet", async () => {
    const server = fakeServer();
    const run = ctx(["add", "dev@lab"], { pool: "builders" });
    await expect(
      remoteCommand(run.context, { tunnel: server.make, scripts: scripts(), version: "0.9.0", stateDir: state }),
    ).rejects.toThrow(/continue the setup of a machine named with --tailnet/);
  });

  it("joins a Windows machine to the pool as its login and launcher, and refuses only --agent (#2415)", async () => {
    const server = fakeServer();
    const root = "C:\\Users\\dev\\AppData\\Local\\orrery-server";
    const account = "BUILD-1\\dev";
    const deps = {
      tunnel: (options: SshTunnelOptions) =>
        Object.assign(server.make(options), {
          exec: async (command: string[], _timeoutMs?: number, input?: string) => ({
            code: 0,
            serverLines: [],
            stdout:
              command[0] === "ver"
                ? "\r\nMicrosoft Windows [Version 10.0.26100.1]\r\n"
                : line(
                    input?.includes("Inspect=$true")
                      ? { inspected: true, account, root, current: null }
                      : { done: true, account, root, command: `${root}\\orrery.cmd`, version: "0.9.0", port: 6722 },
                  ),
          }),
        }),
      scripts: fileURLToPath(new URL("../../../tools/deploy/", import.meta.url)),
      version: "0.9.0",
      tailnet: tailnet(),
      stateDir: state,
      enroll: async () => 0,
    };
    const agent = ctx(["add", "build-1"], { tailnet: true, agent: ["codex"] });
    await expect(remoteCommand(agent.context, deps)).rejects.toThrow(/--agent is not available for a Windows server/);

    const first = ctx(["add", "build-1"], { tailnet: true, pool: "builders" });
    expect(await remoteCommand(first.context, deps)).toBe(3);
    const run = ctx(["add", "build-1"], { tailnet: true, pool: "builders", confirm: codeOf(first.errs) });
    expect(await remoteCommand(run.context, deps)).toBe(0);
    const text = readFileSync(join(workspace, "orrery.config.yaml"), "utf8");
    expect(text).toContain("destination: dev@build-1.example-tailnet.ts.net");
    expect(text).toContain("serverCommand: C:/Users/dev/AppData/Local/orrery-server/orrery.cmd");
    expect(text).toMatch(/pools:\n\s+- id: builders/);
  });
});

describe("continueHostSetup", () => {
  const binding = { node: "nBuild1", account: "dev", root: ROOT, fingerprints: ["SHA256:a"] };
  const profile = {
    id: "build-1",
    name: "build-1.example-tailnet.ts.net",
    destination: "build-1.example-tailnet.ts.net",
    tailnet: { node: "nBuild1", name: "build-1.example-tailnet.ts.net" },
    remotePort: 6722,
  };

  it("stops with 4 until an agent delegates to the machine, then resumes at enrollment", async () => {
    const file = hostSetupJournalFile("nBuild1", state);
    const journal = markHostSetupStep(newHostSetupJournal(binding, profile.name), "install", "t");
    writeFileSync(join(workspace, "orrery.config.yaml"), "version: 2\n");
    const run = ctx([], {});
    const refuse = async () => {
      throw new Error("No agent delegates to remote build-1, so there is no workflow to issue a credential for.");
    };
    const plan = { join: true, pool: "spare", agents: [], workflows: [] };
    const steps = {
      pushRepo: async () => 0,
      agent: async () => 0,
      signsIn: () => true,
      serverConfig: async () => 0,
      enroll: refuse,
    };
    expect(await continueHostSetup(run.context, { profile, journal, journalFile: file, plan, steps })).toBe(4);
    expect(run.errs.join("\n")).toContain("Add an orrery-daemon agent with pool: spare");
    const stored = readHostSetupJournal(file) as { done: Record<string, string> };
    expect(Object.keys(stored.done).sort()).toEqual(["install", "join"]);
  });

  it("installs each agent and signs in only those Orrery signs in, once each", async () => {
    const file = hostSetupJournalFile("nBuild1", state);
    const journal = markHostSetupStep(newHostSetupJournal(binding, profile.name), "install", "t");
    const calls: string[] = [];
    const steps = {
      pushRepo: async () => 0,
      agent: async (c: CommandContext, action: string) => {
        calls.push(`${action}:${String(c.flags.agent)}`);
        return 0;
      },
      signsIn: (id: string) => id !== "claude",
      serverConfig: async () => {
        calls.push("config");
        return 0;
      },
    };
    const plan = { join: false, agents: ["codex", "claude"], workflows: [] };
    expect(await continueHostSetup(ctx([]).context, { profile, journal, journalFile: file, plan, steps })).toBe(0);
    expect(calls).toEqual(["install:codex", "login:codex", "install:claude", "config"]);
    const stored = readHostSetupJournal(file) as Parameters<typeof continueHostSetup>[1]["journal"];
    calls.length = 0;
    expect(await continueHostSetup(ctx([]).context, { profile, journal: stored, journalFile: file, plan, steps })).toBe(
      0,
    );
    // Only the server's config is checked again: it is idempotent and not journaled.
    expect(calls).toEqual(["config"]);
  });

  it("refuses to rewrite a remote someone else wrote with the same id", async () => {
    writeFileSync(
      join(workspace, "orrery.config.yaml"),
      "version: 2\nremotes:\n  - id: build-1\n    destination: me@elsewhere\n",
    );
    const file = hostSetupJournalFile("nBuild1", state);
    const journal = markHostSetupStep(newHostSetupJournal(binding, profile.name), "install", "t");
    const run = ctx([]);
    const steps = { pushRepo: async () => 0, agent: async () => 0, signsIn: () => true, serverConfig: async () => 0 };
    const plan = { join: true, remoteId: "build-1", agents: [], workflows: [] };
    expect(await continueHostSetup(run.context, { profile, journal, journalFile: file, plan, steps })).toBe(2);
    expect(run.errs.join("\n")).toContain("already points somewhere else");
    expect(readFileSync(join(workspace, "orrery.config.yaml"), "utf8")).toContain("me@elsewhere");
  });
});
