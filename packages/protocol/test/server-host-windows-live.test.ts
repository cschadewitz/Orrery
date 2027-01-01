/**
 * Repositories and workflows on a Windows server (#2415), over a real Windows OpenSSH server: the
 * same pushes, copies and refusals as on Linux (server-repository.test.ts, server-workflows.test.ts),
 * run by the server's own Windows PowerShell and git. Runs when `ORRERY_SSH_TUNNEL_TEST` names a
 * Windows sshd (the SSH tunnel check's Windows job; see remote-access.test.ts).
 */
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import {
  existsSync,
  mkdirSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  renameSync,
  rmSync,
  symlinkSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { ConnectionProfileSchema, SshTunnel } from "../src/remote-access.js";
import { sameServerRoot, serverRootCommand, serverTransport, type ServerTransport } from "../src/server-host.js";
import {
  bundleRepository,
  hostRepositories,
  localGit,
  pushRepository,
  refsToPush,
  workspaceSnippet,
} from "../src/server-repository.js";
import { copiedWorkflowPath, copyWorkflowFiles, serverRoot } from "../src/server-workflows.js";

const live = process.env.ORRERY_SSH_TUNNEL_TEST
  ? (JSON.parse(process.env.ORRERY_SSH_TUNNEL_TEST) as { destination: string; sshPort?: number; identity: string })
  : undefined;

/**
 * The account's one server directory, lent to these tests: an install already there is moved to
 * `aside` and put back. `restore` removes only what `create` made, so a move that failed (a running
 * daemon has the directory open) leaves that install as it was.
 */
function borrowedRoot(root: string, aside: string) {
  let moved = false;
  let created = false;
  return {
    take() {
      if (!existsSync(root)) return;
      renameSync(root, aside);
      moved = true;
    },
    create() {
      mkdirSync(root);
      created = true;
    },
    restore() {
      if (created) rmSync(root, { recursive: true, force: true });
      created = false;
      if (moved) renameSync(aside, root);
      moved = false;
    },
  };
}

describe("the server directory these tests borrow", () => {
  const lent = (test: (root: string, aside: string) => void) => {
    const dir = mkdtempSync(join(tmpdir(), "orrery-borrowed-root-"));
    try {
      test(join(dir, "orrery-server"), join(dir, "aside"));
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  };
  const install = (root: string) => {
    mkdirSync(root);
    writeFileSync(join(root, "current.txt"), "theirs");
  };

  it("leaves an install it could not move aside untouched", () => {
    lent((root, aside) => {
      install(root);
      // A directory with a file in it cannot be renamed over, on any system.
      mkdirSync(aside);
      writeFileSync(join(aside, "in-the-way"), "");
      const borrowed = borrowedRoot(root, aside);
      expect(() => borrowed.take()).toThrow();
      borrowed.restore();
      expect(readdirSync(root)).toEqual(["current.txt"]);
      expect(readFileSync(join(root, "current.txt"), "utf8")).toBe("theirs");
      expect(readdirSync(aside)).toEqual(["in-the-way"]);
    });
  });

  it("puts a moved install back in place of its own directory", () => {
    lent((root, aside) => {
      install(root);
      const borrowed = borrowedRoot(root, aside);
      borrowed.take();
      borrowed.create();
      writeFileSync(join(root, "ours"), "");
      borrowed.restore();
      expect(readdirSync(root)).toEqual(["current.txt"]);
      expect(existsSync(aside)).toBe(false);
    });
  });

  it("never removes a directory that something else made", () => {
    lent((root, aside) => {
      const borrowed = borrowedRoot(root, aside);
      borrowed.take();
      install(root);
      expect(() => borrowed.create()).toThrow(/EEXIST/);
      borrowed.restore();
      expect(readdirSync(root)).toEqual(["current.txt"]);
    });
  });
});

describe.skipIf(!live || process.platform !== "win32")("files on a Windows server over a real sshd", () => {
  const dir = mkdtempSync(join(tmpdir(), "orrery-windows-host-live-"));
  const root = join(process.env.LOCALAPPDATA ?? dir, "orrery-server");
  const borrowed = borrowedRoot(root, `${root}.aside-${process.pid}`);
  const local = join(dir, "local");
  let tunnel: SshTunnel;
  let host: ServerTransport;

  const git = (cwd: string, ...args: string[]) =>
    execFileSync("git", ["-c", "user.name=t", "-c", "user.email=t@example.invalid", ...args], {
      cwd,
      encoding: "utf8",
    }).trim();
  const commit = (text: string) => {
    writeFileSync(join(local, "README.md"), text);
    git(local, "add", ".");
    git(local, "commit", "-q", "-m", text);
  };
  const push = async (name = "app") => {
    const refs = await refsToPush(localGit, local, []);
    const bundle = await bundleRepository(localGit, local, refs);
    try {
      return await pushRepository(host, bundle, { name, refs });
    } finally {
      rmSync(bundle.dir, { recursive: true, force: true });
    }
  };

  beforeAll(async () => {
    // What the setup's own test left there, or someone's server: put back afterwards.
    borrowed.take();
    mkdirSync(local);
    git(local, "init", "-q", "-b", "main");
    commit("one");
    const options = {
      profile: ConnectionProfileSchema.parse({
        id: "winhost",
        name: "Windows host",
        destination: live!.destination,
        ...(live!.sshPort ? { sshPort: live!.sshPort } : {}),
        identityFile: live!.identity,
        remotePort: 6722,
      }),
      knownHostsFile: join(dir, "winhost"),
    };
    tunnel = new SshTunnel(options);
    await tunnel.open();
    host = await serverTransport(tunnel);
  }, 120_000);
  afterAll(async () => {
    try {
      await tunnel?.close();
    } finally {
      borrowed.restore();
    }
    rmSync(dir, { recursive: true, force: true });
  });

  it("is told from Linux, and refused before it is an Orrery server", async () => {
    expect(host.os).toBe("windows");
    await expect(push()).rejects.toThrow(/not an Orrery server yet/);
    borrowed.create();
    const found = await serverRoot(host);
    expect(found).toMatch(/^[A-Z]:\/.*\/orrery-server$/);
    expect(sameServerRoot(found, root)).toBe(true);
    expect(serverRootCommand(found)).toBe(`${found}/orrery.cmd`);
  }, 120_000);

  it("pushes a repository, moves it forward, and lists it as a workspace", async () => {
    const first = await push();
    expect(first.checkoutState).toEqual({ kind: "created" });
    expect(git(first.checkout, "rev-parse", "HEAD")).toBe(git(local, "rev-parse", "HEAD"));
    expect(git(first.checkout, "remote", "get-url", "origin")).toBe(first.hub);
    expect(workspaceSnippet(first)).toContain(`repo: ${first.checkout}`);

    commit("two");
    expect((await push()).checkoutState).toEqual({ kind: "updated" });
    expect(git(first.checkout, "rev-parse", "HEAD")).toBe(git(local, "rev-parse", "HEAD"));

    expect(await hostRepositories(host)).toEqual([
      expect.objectContaining({
        name: "app",
        checkout: first.checkout,
        branches: ["refs/heads/main"],
        workspace: expect.objectContaining({ repo: first.checkout, baseBranch: "refs/heads/main" }),
      }),
    ]);
  }, 300_000);

  it("belongs to the account, so the daemon's unelevated git trusts it", () => {
    const owner = (path: string) =>
      execFileSync(
        "powershell",
        [
          "-NoProfile",
          "-Command",
          `[IO.Directory]::GetAccessControl('${path}').GetOwner([Security.Principal.SecurityIdentifier]).Value`,
        ],
        { encoding: "utf8" },
      ).trim();
    const me = execFileSync(
      "powershell",
      ["-NoProfile", "-Command", "[Security.Principal.WindowsIdentity]::GetCurrent().User.Value"],
      { encoding: "utf8" },
    ).trim();
    for (const path of ["repos/app.git", "checkouts/app", "checkouts/app/.git"])
      expect(owner(join(root, path))).toBe(me);
  }, 60_000);

  it("never overwrites a branch the push does not build on", async () => {
    const before = git(join(root, "repos/app.git"), "rev-parse", "refs/heads/main");
    git(local, "commit", "-q", "--amend", "-m", "other");
    await expect(push()).rejects.toThrow(/Nothing was overwritten/);
    expect(git(join(root, "repos/app.git"), "rev-parse", "refs/heads/main")).toBe(before);
  }, 300_000);

  it("copies a workflow once, and never over another file", async () => {
    const file = join(dir, "hello.yaml");
    writeFileSync(
      file,
      "id: hello\nname: Hello\nstart: s\nnodes:\n  s: { type: start }\n  e: { type: end }\nedges: [{ from: s, to: e }]\n",
    );
    const digest = createHash("sha256").update(readFileSync(file)).digest("hex");
    const dest = copiedWorkflowPath(await serverRoot(host), "hello", digest);
    const files = [{ file, sha256: digest, dest }];
    expect(await copyWorkflowFiles(host, files)).toEqual({ installed: [dest], notInstalled: [] });
    expect(readFileSync(dest)).toEqual(readFileSync(file));
    expect(await copyWorkflowFiles(host, files)).toEqual({ installed: [dest], notInstalled: [] });
    expect(readdirSync(join(root, "copied/workflows"))).toHaveLength(1);

    writeFileSync(dest, "someone else's");
    await expect(copyWorkflowFiles(host, files)).rejects.toThrow(/Nothing was overwritten/);
    expect(readFileSync(dest, "utf8")).toBe("someone else's");
  }, 300_000);

  it("refuses a directory that is a junction out of the server root", async () => {
    const outside = join(dir, "outside");
    mkdirSync(outside);
    rmSync(join(root, "copied"), { recursive: true });
    symlinkSync(outside, join(root, "copied"), "junction");
    const file = join(dir, "hello.yaml");
    const digest = createHash("sha256").update(readFileSync(file)).digest("hex");
    const dest = copiedWorkflowPath(await serverRoot(host), "hello", digest);
    await expect(copyWorkflowFiles(host, [{ file, sha256: digest, dest }])).rejects.toThrow(/not a directory of/);
    expect(existsSync(join(outside, "workflows", "hello"))).toBe(false);

    rmSync(join(root, "checkouts"), { recursive: true });
    symlinkSync(outside, join(root, "checkouts"), "junction");
    await expect(push("other")).rejects.toThrow(/not a directory of/);
    expect(existsSync(join(outside, "other"))).toBe(false);
  }, 300_000);
});
