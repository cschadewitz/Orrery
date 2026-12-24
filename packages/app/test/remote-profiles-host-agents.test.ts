/**
 * Agents on a profile's managed server from the app (#1236). The tunnel is a seam whose "server"
 * is a temporary home on this machine, where each command runs as its words, so the shipped
 * `orrery-host-agents.py` really reports there. Installing real agents is covered in
 * `packages/protocol/test/server-agents.test.ts`.
 */
import { execFileSync, spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { copyFileSync, existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { afterEach, describe, expect, it } from "vitest";
import type { SecretCipher, SshTunnel, SshTunnelOptions } from "@orrery/protocol/remote-access";
import { RemoteProfiles } from "../src/main/remote-profiles.js";

const scripts = fileURLToPath(new URL("../../../tools/deploy/", import.meta.url));
const cipher: SecretCipher = {
  isEncryptionAvailable: () => true,
  encryptString: (value) => Buffer.from(value),
  decryptString: (value) => value.toString(),
};
const ON = { env: { ORRERY_EXPERIMENTAL: "tailnet-hosts" } };

const dirs: string[] = [];
afterEach(() => {
  for (const dir of dirs.splice(0)) rmSync(dir, { recursive: true, force: true });
});
const temp = () => {
  const dir = mkdtempSync(join(tmpdir(), "orrery-app-host-agents-"));
  dirs.push(dir);
  return dir;
};

interface Rig {
  features?: { env: Record<string, string> };
  fetch?: (url: string) => Promise<Buffer>;
  exec?: (command: readonly string[]) => Promise<{ code: number; stdout: string; serverLines: string[] }>;
  closed?: () => void;
}

const BYTES = Buffer.from("not really a tarball");
const PACKAGES = {
  codex: [
    {
      path: "node_modules/@openai/codex",
      version: "0.171.0",
      tarball: "https://registry.example/codex.tgz",
      integrity: `sha512-${createHash("sha512").update(BYTES).digest("base64")}`,
    },
  ],
};

function store(features: { env: Record<string, string> } = ON, rig: Rig = {}) {
  const dir = temp();
  const home = temp();
  mkdirSync(join(home, ".local/share/orrery-server"), { recursive: true });
  const opened: SshTunnelOptions[] = [];
  const profiles = new RemoteProfiles({
    dir,
    cipher,
    hostname: "test",
    tailnet: { features },
    hostAgentPackages: PACKAGES,
    ...(rig.fetch ? { courierFetch: rig.fetch } : {}),
    tunnel: (options) => {
      opened.push(options);
      return {
        open: async () => "http://127.0.0.1:1",
        exec: async (command: readonly string[], _timeout?: number, input?: string) => {
          if (rig.exec) return rig.exec(command);
          const result = spawnSync(command[0]!, command.slice(1), {
            cwd: home,
            env: { PATH: process.env.PATH ?? "/usr/bin:/bin", HOME: home },
            encoding: "utf8",
            input,
          });
          return { code: result.status ?? 255, stdout: result.stdout ?? "", serverLines: [] };
        },
        upload: async (path: string, remotePath: string) =>
          copyFileSync(path, remotePath.startsWith("/") ? remotePath : join(home, remotePath)),
        close: async () => rig.closed?.(),
      } as unknown as SshTunnel;
    },
  });
  profiles.save({ name: "Lab", destination: "casey@lab" });
  const pin = () => {
    mkdirSync(join(dir, "known_hosts"), { recursive: true });
    writeFileSync(join(dir, "known_hosts", "lab"), "lab ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIAAAA\n");
  };
  return { profiles, opened, pin, dir, home };
}

describe("agents on a profile's server", () => {
  // The agents' program runs on a Linux server (the bundle is linux-x64 only): a Windows runner
  // has no POSIX home to stand in for one.
  it.skipIf(process.platform === "win32")(
    "lists each pinned agent's state there over a pinned-only connection",
    async () => {
      const { profiles, opened, pin } = store();
      pin();
      await expect(profiles.hostAgents("lab", scripts)).resolves.toEqual([
        { agent: "codex", name: "Codex", version: "0.171.0", installed: false, signedIn: "no", signIn: "device-code" },
        {
          agent: "copilot",
          name: "GitHub Copilot CLI",
          version: "1.0.114",
          installed: false,
          signedIn: "no",
          signIn: "device-code",
        },
        {
          agent: "claude",
          name: "Claude Code",
          version: "0.109.1",
          installed: false,
          signedIn: "no",
          signIn: "yourself",
        },
      ]);
      expect(opened[0]).toMatchObject({ pinnedOnly: true });
    },
  );

  it("is refused with the flag off, before the server is set up, and for an unknown agent", async () => {
    const off = store({ env: {} });
    off.pin();
    await expect(off.profiles.hostAgents("lab", scripts)).rejects.toThrow(/turned off\. Turn on Tailnet hosts/);
    const unpinned = store();
    await expect(unpinned.profiles.hostAgents("lab", scripts)).rejects.toThrow(/Set up the Orrery server/);
    await expect(unpinned.profiles.installHostAgent("lab", "gemini", scripts)).rejects.toThrow(
      /No agent called gemini/,
    );
    expect([...off.opened, ...unpinned.opened]).toEqual([]);
  });
});

describe("repositories on a profile's server", () => {
  it.skipIf(process.platform === "win32")(
    "lists what pushes put there over a pinned-only connection, only with the flag on and the server set up",
    async () => {
      const { profiles, opened, pin, home } = store();
      pin();
      await expect(profiles.hostRepositories("lab")).resolves.toEqual([]);
      const env = {
        ...process.env,
        GIT_AUTHOR_NAME: "t",
        GIT_AUTHOR_EMAIL: "t@example.invalid",
        GIT_COMMITTER_NAME: "t",
        GIT_COMMITTER_EMAIL: "t@example.invalid",
        GIT_CONFIG_GLOBAL: "/dev/null",
        GIT_CONFIG_NOSYSTEM: "1",
      };
      const git = (cwd: string, ...args: string[]) => execFileSync("git", args, { cwd, env });
      const local = temp();
      git(local, "init", "-q", "-b", "main");
      writeFileSync(join(local, "README.md"), "one\n");
      git(local, "add", ".");
      git(local, "commit", "-q", "-m", "one");
      const root = join(home, ".local/share/orrery-server");
      mkdirSync(join(root, "repos"));
      mkdirSync(join(root, "checkouts"));
      git(root, "clone", "-q", "--bare", local, join(root, "repos/app.git"));
      git(root, "clone", "-q", join(root, "repos/app.git"), join(root, "checkouts/app"));
      await expect(profiles.hostRepositories("lab")).resolves.toEqual([
        {
          name: "app",
          checkout: join(root, "checkouts/app"),
          branches: ["refs/heads/main"],
          workspace: {
            provider: "git-worktree",
            repo: join(root, "checkouts/app"),
            baseBranch: "refs/heads/main",
            fetchRemote: "origin",
            allowedRefs: ["refs/heads/main"],
          },
        },
      ]);
      expect(opened.every((options) => options.pinnedOnly)).toBe(true);

      const off = store({ env: {} });
      off.pin();
      await expect(off.profiles.hostRepositories("lab")).rejects.toThrow(/turned off\. Turn on Tailnet hosts/);
      const unpinned = store();
      await expect(unpinned.profiles.hostRepositories("lab")).rejects.toThrow(/Set up the Orrery server/);
      expect([...off.opened, ...unpinned.opened]).toEqual([]);
    },
  );
});

describe("workflow copies on a profile's server", () => {
  it.skipIf(process.platform === "win32")(
    "go under copied/ over a pinned-only connection, only with the flag on and the server set up",
    async () => {
      const { profiles, opened, pin, home } = store();
      pin();
      const root = join(home, ".local/share/orrery-server");
      await expect(profiles.workflowServerRoot("lab")).resolves.toBe(root);
      const file = join(temp(), "build.yaml");
      // A whole, hook-free workflow: the copy refuses anything it cannot show has no hooks (#1947).
      const text =
        "id: build\nname: Build\nstart: s\nnodes:\n  s: { type: start }\n  e: { type: end }\nedges: [{ from: s, to: e }]\n";
      writeFileSync(file, text);
      const digest = createHash("sha256").update(text).digest("hex");
      const dest = `${root}/copied/workflows/build.${digest.slice(0, 16)}.yaml`;
      await expect(profiles.copyWorkflowFiles("lab", [{ file, sha256: digest, dest }])).resolves.toEqual({
        installed: [dest],
        notInstalled: [],
      });
      expect(readFileSync(dest, "utf8")).toBe(text);
      expect(opened.every((options) => options.pinnedOnly)).toBe(true);

      const off = store({ env: {} });
      off.pin();
      await expect(off.profiles.workflowServerRoot("lab")).rejects.toThrow(/turned off\. Turn on Tailnet hosts/);
      await expect(off.profiles.copyWorkflowFiles("lab", [{ file, sha256: digest, dest }])).rejects.toThrow(
        /turned off\. Turn on Tailnet hosts/,
      );
      const unpinned = store();
      await expect(unpinned.profiles.copyWorkflowFiles("lab", [{ file, sha256: digest, dest }])).rejects.toThrow(
        /Set up the Orrery server/,
      );
      expect([...off.opened, ...unpinned.opened]).toEqual([]);
    },
  );
});

describe("Claude Code on a profile's server", () => {
  it("offers no sign-in: refused before any connection, even with the profile ready", async () => {
    const { profiles, opened, pin } = store();
    pin();
    await expect(profiles.signInHostAgent("lab", "claude", scripts, () => {})).rejects.toThrow(
      /does not sign Claude Code in/,
    );
    expect(() => profiles.signInOffered("claude")).toThrow(/does not sign Claude Code in/);
    expect(opened).toEqual([]);
  });
});

describe("agent work on a profile", () => {
  /** A fetch that waits until the test lets it go. */
  function heldFetch() {
    const calls: string[] = [];
    let release: () => void = () => {};
    const gate = new Promise<void>((resolve) => (release = resolve));
    let started: () => void = () => {};
    const begun = new Promise<void>((resolve) => (started = resolve));
    const fetch = async (url: string) => {
      calls.push(url);
      started();
      await gate;
      return BYTES;
    };
    return { calls, fetch, release, begun };
  }

  it("fetches and caches nothing for an install that is refused", async () => {
    const held = heldFetch();
    const off = store({ env: {} }, { fetch: held.fetch });
    off.pin();
    await expect(off.profiles.installHostAgent("lab", "codex", scripts)).rejects.toThrow(/turned off/);
    const unpinned = store(ON, { fetch: held.fetch });
    await expect(unpinned.profiles.installHostAgent("lab", "codex", scripts)).rejects.toThrow(
      /Set up the Orrery server/,
    );
    await expect(unpinned.profiles.installHostAgent("gone", "codex", scripts)).rejects.toThrow(/no longer exists/);
    expect(held.calls).toEqual([]);
    for (const { dir } of [off, unpinned]) expect(existsSync(join(dir, "courier"))).toBe(false);
    expect([...off.opened, ...unpinned.opened]).toEqual([]);
  });

  it("holds the profile while it works, and installs nothing once its host keys changed", async () => {
    const held = heldFetch();
    const rig = store(ON, { fetch: held.fetch });
    rig.pin();
    const install = rig.profiles.installHostAgent("lab", "codex", scripts);
    await held.begun;
    // While the agent is prepared, nothing else may act on the profile.
    await expect(rig.profiles.hostAgents("lab", scripts)).rejects.toThrow(/Another agent action/);
    expect(() => rig.profiles.save({ id: "lab", name: "Lab", destination: "casey@other" })).toThrow(
      /agent action is running/,
    );
    expect(() => rig.profiles.forgetHostKey("lab")).toThrow(/agent action is running/);
    await expect(rig.profiles.remove("lab")).rejects.toThrow(/agent action is running/);
    // The pins file changed on disk underneath it: another server now.
    writeFileSync(join(rig.dir, "known_hosts", "lab"), "lab ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIBBBB\n");
    held.release();
    await expect(install).rejects.toThrow(/profile changed while the agent was being prepared/);
    // Only to ask which system it runs, before anything was fetched for it.
    expect(rig.opened).toHaveLength(1);
    // The lease is gone with the work.
    expect(() => rig.profiles.forgetHostKey("lab")).not.toThrow();
  });

  it("closes an agent's connection when the app closes", async () => {
    let closes = 0;
    let started: () => void = () => {};
    const begun = new Promise<void>((resolve) => (started = resolve));
    const rig = store(ON, {
      exec: () => {
        started();
        return new Promise(() => {});
      },
      closed: () => {
        closes += 1;
      },
    });
    rig.pin();
    void rig.profiles.hostAgents("lab", scripts).catch(() => undefined);
    await begun;
    await rig.profiles.close();
    expect(closes).toBe(1);
  });
});
