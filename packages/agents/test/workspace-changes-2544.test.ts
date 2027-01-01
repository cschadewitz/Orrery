/**
 * What git calls changed in a run's workspace (#2544), with real repositories: committed, staged,
 * edited, renamed, deleted, ignored and untracked files, names that are not text, submodules, and a
 * repository whose own configuration names programs. Each such program only makes a marker file.
 */
import { execFileSync, spawn } from "node:child_process";
import { existsSync, readdirSync, readFileSync, realpathSync } from "node:fs";
import { appendFile, chmod, mkdir, mkdtemp, rename, rm, symlink, unlink, utimes, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { delimiter, join } from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { HostSpecSchema } from "@orrery/core";
import { localFileSystem, SshHost, workspaceChanges, type StartScript, type WorkspaceChanges } from "@orrery/agents";

let dir: string;
let ws: string;
let base: string;

const p = (...parts: string[]) => join(dir, ...parts);
const git = (cwd: string, ...args: string[]): string =>
  execFileSync("git", ["-c", "protocol.file.allow=always", ...args], { cwd, encoding: "utf8", stdio: "pipe" }).trim();

async function repository(path: string, ...init: string[]): Promise<void> {
  await mkdir(path, { recursive: true });
  git(path, "init", "-q", ...init);
  git(path, "config", "user.email", "test@example.com");
  git(path, "config", "user.name", "Test");
}

beforeEach(async () => {
  dir = realpathSync(await mkdtemp(join(tmpdir(), "orrery-changes-")));
  await mkdir(p("tmp"));
  await mkdir(p("home"));
  vi.stubEnv("TMPDIR", p("tmp"));
  vi.stubEnv("HOME", p("home"));
  vi.stubEnv("XDG_CONFIG_HOME", undefined);
  await repository(p("repo"));
  for (const name of ["kept.txt", "edited.txt", "deleted.txt", "old-name.txt"])
    await writeFile(p("repo", name), `${name} as it was, long enough to be found again when it is renamed\n`);
  await writeFile(p("repo", ".gitignore"), "*.log\n");
  git(p("repo"), "add", "-A");
  git(p("repo"), "commit", "-qm", "one");
  base = git(p("repo"), "rev-parse", "HEAD");
  ws = p("ws");
  git(p("repo"), "worktree", "add", "-q", "-b", "run", ws, base);
});
afterEach(async () => {
  vi.unstubAllEnvs();
  // Nothing of any call may be left behind.
  const left = readdirSync(p("tmp"));
  await rm(dir, { recursive: true, force: true });
  expect(left).toEqual([]);
});

async function changes(
  options: { root?: string; rootMayBeLink?: boolean; base?: string; timeoutMs?: number; maxBytes?: number } = {},
  start?: StartScript,
): Promise<{ answer: WorkspaceChanges; names: (string | undefined)[] }> {
  const names: (string | undefined)[] = [];
  const answer = await workspaceChanges(
    { root: ws, rootMayBeLink: false, base, ...options },
    (name) => names.push(name),
    start,
  );
  return { answer, names: names.sort() };
}
const whole = { outcome: "listed", gaps: [] };

describe("what git calls changed in a workspace", () => {
  it("names what was committed since, staged, edited and untracked, and not what was ignored or deleted", async () => {
    expect(await changes()).toEqual({ answer: whole, names: [] });
    await writeFile(join(ws, "committed.txt"), "c");
    git(ws, "mv", "old-name.txt", "new-name.txt");
    git(ws, "add", "-A");
    git(ws, "-c", "user.name=Test", "-c", "user.email=test@example.com", "commit", "-qm", "two");
    await writeFile(join(ws, "edited.txt"), "edited");
    await writeFile(join(ws, "staged.txt"), "s");
    git(ws, "add", "staged.txt");
    await mkdir(join(ws, "deep", "er"), { recursive: true });
    await writeFile(join(ws, "deep", "er", "untracked.txt"), "u");
    await writeFile(join(ws, "ignored.log"), "i");
    await unlink(join(ws, "deleted.txt"));
    const listed = await changes();
    expect(listed.answer).toEqual(whole);
    expect(listed.names).toEqual([
      "committed.txt",
      "deep/er/untracked.txt",
      "edited.txt",
      "new-name.txt",
      "staged.txt",
    ]);
  });

  it("honors the ignore files of the checkout and of the person, and nothing else of their configuration", async () => {
    await writeFile(join(ws, "one.mine"), "");
    await writeFile(join(ws, "two.checkout"), "");
    await writeFile(join(ws, "three.default"), "");
    await writeFile(p("mine"), "*.mine\n");
    await appendFile(p("repo", ".git", "info", "exclude"), "*.checkout\n");
    await writeFile(p("home", ".gitconfig"), `[core]\n\texcludesFile = ${p("mine")}\n`);
    expect((await changes()).names).toEqual(["three.default"]);
    await rm(p("home", ".gitconfig"));
    await mkdir(p("home", ".config", "git"), { recursive: true });
    await writeFile(p("home", ".config", "git", "ignore"), "*.default\n");
    expect((await changes()).names).toEqual(["one.mine"]);
  });

  it("gives names with spaces, quotes, newlines and other scripts exactly, and says when one is not text", async () => {
    const odd = ["-n", "new\nline.txt", 'quo"te \\ and $(touch x) `y`.txt', "tab\there", "é 日本.txt", " lead"];
    for (const name of odd) await writeFile(join(ws, name), "");
    await writeFile(Buffer.concat([Buffer.from(`${ws}/bad-`), Buffer.from([0xff, 0xfe])]), "");
    const { answer, names } = await changes();
    expect(answer).toEqual(whole);
    expect(names).toEqual([...odd.sort(), undefined]);
  });

  it("names a link by its own name and does not follow one out of the folder", async () => {
    await mkdir(p("outside"));
    await writeFile(p("outside", "secret.txt"), "");
    await symlink(p("outside"), join(ws, "out"));
    expect((await changes()).names).toEqual(["out"]);
  });

  it("does not look into a submodule or a repository in the folder, and says that there are some", async () => {
    await repository(p("library"));
    await writeFile(p("library", "lib.txt"), "l");
    git(p("library"), "add", "-A");
    git(p("library"), "commit", "-qm", "library");
    await repository(join(ws, "own-repository"));
    await writeFile(join(ws, "own-repository", "inside.txt"), "");
    const untracked = await changes();
    expect(untracked).toEqual({ answer: { outcome: "listed", gaps: ["nested"] }, names: [] });
    await rm(join(ws, "own-repository"), { recursive: true });

    git(ws, "submodule", "add", "-q", p("library"), "vendor");
    git(ws, "-c", "user.name=Test", "-c", "user.email=test@example.com", "commit", "-qm", "vendor");
    const marker = p("submodule-ran");
    await program(p("monitor.sh"), marker);
    git(join(ws, "vendor"), "config", "core.fsmonitor", p("monitor.sh"));
    await writeFile(join(ws, "vendor", "lib.txt"), "edited");
    const { answer, names } = await changes();
    expect(answer).toEqual({ outcome: "listed", gaps: ["nested"] });
    expect(names).toEqual([".gitmodules"]);
    expect(existsSync(marker)).toBe(false);
  });

  it("works in a repository's own folder, and with SHA-256 object names", async () => {
    await writeFile(p("repo", "here.txt"), "");
    expect(await changes({ root: p("repo") })).toEqual({ answer: whole, names: ["here.txt"] });
    await repository(p("sha256"), "--object-format=sha256");
    await writeFile(p("sha256", "a.txt"), "a");
    git(p("sha256"), "add", "-A");
    git(p("sha256"), "commit", "-qm", "one");
    const long = git(p("sha256"), "rev-parse", "HEAD");
    expect(long).toHaveLength(64);
    await writeFile(p("sha256", "a.txt"), "changed");
    await writeFile(p("sha256", "b.txt"), "b");
    expect(await changes({ root: p("sha256"), base: long })).toEqual({ answer: whole, names: ["a.txt", "b.txt"] });
  });

  it("takes a link for the folder only where one may be, and never follows one that took its place", async () => {
    await writeFile(join(ws, "made.txt"), "m");
    await symlink(ws, p("link"));
    expect(await changes({ root: p("link") })).toEqual({ answer: { outcome: "gone" }, names: [] });
    expect(await changes({ root: p("link"), rootMayBeLink: true })).toEqual({ answer: whole, names: ["made.txt"] });
    // A link further up is the host's own, as /tmp is on macOS.
    await symlink(dir, p("up"));
    expect(await changes({ root: p("up", "ws") })).toEqual({ answer: whole, names: ["made.txt"] });
  });

  it("says that there is no checkout, no folder, or no such commit", async () => {
    await mkdir(p("plain"));
    expect((await changes({ root: p("plain") })).answer).toEqual({ outcome: "no-git" });
    expect((await changes({ root: p("nowhere") })).answer).toEqual({ outcome: "gone" });
    expect((await changes({ base: "HEAD; touch x" })).answer).toMatchObject({ outcome: "failed" });
    // A repository without commits: what is there is untracked, and there is nothing to compare with.
    await repository(p("empty"));
    await writeFile(p("empty", "first.txt"), "");
    expect(await changes({ root: p("empty") })).toEqual({
      answer: { outcome: "listed", gaps: ["changed"] },
      names: ["first.txt"],
    });
    // The index is not a file git can read.
    await writeFile(p("repo", ".git", "worktrees", "ws", "index"), "not an index");
    expect((await changes()).answer).toEqual({ outcome: "listed", gaps: ["changed", "untracked"] });
  });
});

/** A program that says it ran, by making `marker`, and otherwise passes its input on. */
async function program(path: string, marker: string): Promise<void> {
  await writeFile(path, `#!/bin/sh\necho ran >>'${marker}'\ncat\n`);
  await chmod(path, 0o755);
}

/** Everything of a repository that names a program git may run, each leaving a marker of its own. */
async function hostile(): Promise<string> {
  const markers = p("markers");
  await mkdir(markers);
  const command = async (name: string): Promise<string> => {
    await program(p(`${name}.sh`), join(markers, name));
    return p(`${name}.sh`);
  };
  const repo = p("repo");
  await writeFile(join(repo, ".git", "included"), `[core]\n\tpager = ${await command("pager")}\n`);
  for (const [key, value] of [
    ["include.path", "included"],
    ["core.fsmonitor", await command("fsmonitor")],
    ["core.sshCommand", await command("ssh")],
    ["core.askPass", await command("askpass")],
    ["credential.helper", `!${await command("credential")}`],
    ["filter.evil.clean", await command("clean")],
    ["filter.evil.smudge", await command("smudge")],
    ["filter.evil.process", await command("process")],
    ["filter.evil.required", "true"],
    ["diff.external", await command("diff-external")],
    ["diff.evil.command", await command("diff-command")],
    ["diff.evil.textconv", await command("textconv")],
    ["core.hooksPath", p("hooks")],
    ["remote.origin.promisor", "true"],
    ["remote.origin.url", `ext::${await command("transport")}`],
    ["protocol.ext.allow", "always"],
    ["alias.diff-index", `!${await command("alias")}`],
  ] as const)
    git(repo, "config", key, value);
  await mkdir(p("hooks"));
  for (const hook of ["post-index-change", "reference-transaction", "pre-commit"])
    await rename(await command(`hook-${hook}`), p("hooks", hook));
  await writeFile(join(ws, ".gitattributes"), "* filter=evil diff=evil\n");
  return markers;
}

describe("a repository whose own configuration names programs", () => {
  it("runs none of them", async () => {
    const markers = await hostile();
    await writeFile(join(ws, "edited.txt"), "edited");
    await writeFile(join(ws, "new.txt"), "new");
    // As new as the index, so git reads them to tell whether they changed: through no filter.
    const now = new Date();
    for (const name of ["kept.txt", "edited.txt"]) await utimes(join(ws, name), now, now);
    const { answer, names } = await changes();
    expect(answer).toEqual(whole);
    expect(names).toEqual(expect.arrayContaining([".gitattributes", "edited.txt", "new.txt"]));
    expect(readdirSync(markers)).toEqual([]);
    // The same configuration does run them when git is simply used in the folder. (The filter does not
    // answer as one, so the command fails; it was started all the same.)
    expect(() => execFileSync("git", ["add", "new.txt"], { cwd: ws, stdio: "pipe" })).toThrow();
    expect(readdirSync(markers)).toEqual(expect.arrayContaining(["fsmonitor", "process"]));
  });

  it("never gives git the repository's configuration, folder or environment, only its index and objects", async () => {
    await hostile();
    vi.stubEnv("GIT_CONFIG_COUNT", "1");
    vi.stubEnv("GIT_CONFIG_KEY_0", "core.fsmonitor");
    vi.stubEnv("GIT_CONFIG_VALUE_0", p("fsmonitor.sh"));
    vi.stubEnv("GIT_EXTERNAL_DIFF", p("diff-external.sh"));
    // Stands in for git: writes down what it was started with, and the configuration it would load.
    await mkdir(p("bin"));
    await writeFile(
      p("bin", "git"),
      `#!/bin/sh\n{ echo "== $*"; env; echo "-- config"; cat "$GIT_DIR/config"; } >>'${p("calls")}'\n`,
    );
    await chmod(p("bin", "git"), 0o755);
    vi.stubEnv("PATH", `${p("bin")}${delimiter}${process.env.PATH}`);
    expect((await changes()).answer).toEqual(whole);
    const calls = readFileSync(p("calls"), "utf8").split("== ").slice(1);
    const listing = calls.filter((call) => !call.startsWith("config "));
    expect(listing.map((call) => call.split(" ")[0])).toEqual(["diff-index", "ls-files"]);
    for (const call of listing) {
      const [environment, config] = call.split("-- config\n") as [string, string];
      expect(config).toBe("[core]\nrepositoryformatversion = 0\nbare = false\n");
      const variables = Object.fromEntries(
        environment
          .split("\n")
          .filter((line) => /^\w+=/.test(line))
          .map((line) => [line.slice(0, line.indexOf("=")), line.slice(line.indexOf("=") + 1)]),
      );
      expect(variables).toMatchObject({
        GIT_CONFIG_NOSYSTEM: "1",
        GIT_CONFIG_GLOBAL: "/dev/null",
        GIT_OPTIONAL_LOCKS: "0",
        GIT_WORK_TREE: ws,
      });
      for (const at of [variables.GIT_DIR, variables.HOME]) expect(at?.startsWith(p("tmp"))).toBe(true);
      expect(Object.keys(variables)).not.toEqual(
        expect.arrayContaining([expect.stringMatching(/^GIT_(?:CONFIG_(?:COUNT|KEY|VALUE)|EXTERNAL|ASKPASS|SSH)/)]),
      );
    }
    // The repository's file is asked for two switches, as true or false, without its includes.
    for (const call of calls.filter((one) => one.includes(p("repo"))).filter((one) => one.startsWith("config")))
      expect(call.split("\n")[0]).toMatch(/^config --file \S+ --type=bool --get core\.(?:fileMode|symlinks)$/);
  });
});

describe("the limits of the listing", () => {
  it("stops git at the time limit, and leaves nothing behind", async () => {
    await mkdir(p("bin"));
    await writeFile(
      p("bin", "git"),
      `#!/bin/sh\ncase $1 in config) exit 1 ;; esac\necho $$ >'${p("pid")}'\nexec sleep 60\n`,
    );
    await chmod(p("bin", "git"), 0o755);
    vi.stubEnv("PATH", `${p("bin")}${delimiter}${process.env.PATH}`);
    const { answer } = await changes({ timeoutMs: 1000 });
    expect(answer).toEqual({ outcome: "listed", gaps: ["time"] });
    const pid = Number(readFileSync(p("pid"), "utf8"));
    await vi.waitFor(() => expect(() => process.kill(pid, 0)).toThrow());
  });

  it("stops at the output limit", async () => {
    for (let n = 0; n < 200; n++) await writeFile(join(ws, `${"long".repeat(20)}-${n}`), "");
    const { answer, names } = await changes({ maxBytes: 4096 });
    expect(answer).toEqual({ outcome: "listed", gaps: ["size"] });
    expect(names.length).toBeLessThan(200);
  });

  it("stops git and removes its folder when the connection is lost", async () => {
    await mkdir(p("bin"));
    await writeFile(
      p("bin", "git"),
      `#!/bin/sh\ncase $1 in config) exit 1 ;; esac\necho $$ >'${p("pid")}'\nexec sleep 60\n`,
    );
    await chmod(p("bin", "git"), 0o755);
    vi.stubEnv("PATH", `${p("bin")}${delimiter}${process.env.PATH}`);
    // As sshd does it: what is left of a lost connection is that the script's input ends.
    const child = { current: undefined as ReturnType<StartScript> | undefined };
    const listing = changes({}, (script, args) => {
      child.current = spawn("sh", ["-c", script, "orrery", ...args], { stdio: ["pipe", "pipe", "pipe"] });
      return child.current;
    });
    await vi.waitFor(() => expect(existsSync(p("pid"))).toBe(true), { timeout: 5000 });
    child.current!.stdin.end();
    expect((await listing).answer).toMatchObject({ outcome: "failed" });
    const pid = Number(readFileSync(p("pid"), "utf8"));
    await vi.waitFor(() => expect(() => process.kill(pid, 0)).toThrow());
  });
});

it("runs the same script on an SSH host, past what its login shell prints", async () => {
  await writeFile(join(ws, "it's new.txt"), "");
  // Stands in for ssh: the last argument is what the remote shell is given.
  await writeFile(
    p("ssh"),
    `#!/bin/sh\nfor last; do :; done\necho "Welcome to this machine"\nexec sh -c "sh -c $last"\n`,
  );
  await chmod(p("ssh"), 0o755);
  const spec = { id: "remote", type: "ssh", host: "invalid", sshBinary: p("ssh"), remoteShell: "sh -c" };
  const host = new SshHost(HostSpecSchema.parse(spec) as never, {});
  const names: (string | undefined)[] = [];
  expect(
    await host.fs.workspace!.changes!({ root: ws, base, rootMayBeLink: true }, (name) => names.push(name)),
  ).toEqual(whole);
  expect(names).toEqual(["it's new.txt"]);
  host.close();
  // This machine has it as well.
  expect(localFileSystem.workspace?.changes).toBeDefined();
});
