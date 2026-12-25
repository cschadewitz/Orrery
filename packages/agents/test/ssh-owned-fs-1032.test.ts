/**
 * Orrery's own `fs/*` I/O on an SSH host is checked on that host over SFTP (#1032): the path is
 * resolved physically and contained in the roots, and only an ordinary file is read or written.
 * Against the local SFTP server fixture, which answers REALPATH as OpenSSH does.
 */
import { spawn, execFileSync } from "node:child_process";
import { realpathSync } from "node:fs";
import { mkdir, mkdtemp, readFile, readdir, rm, symlink, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { HostSpecSchema } from "@orrery/core";
import {
  isHostFileMissing,
  OwnedFsFailedWithoutEffect,
  OwnedFsNotDispatched,
  SshHost,
  type SshHostOptions,
} from "@orrery/agents";

const server = fileURLToPath(new URL("./fixtures/fake-sftp-server.ts", import.meta.url));
let root: string;
let counter: string;
const hosts: SshHost[] = [];

beforeEach(async () => {
  root = realpathSync(await mkdtemp(join(tmpdir(), "orrery-ssh-owned-")));
  counter = join(root, "sessions.log");
});
afterEach(async () => {
  for (const h of hosts.splice(0)) h.close();
  await rm(root, { recursive: true, force: true });
});

function host(env: Record<string, string> = {}, options: SshHostOptions = {}) {
  const h = new SshHost(
    HostSpecSchema.parse({
      id: "remote",
      type: "ssh",
      host: "invalid",
      sshBinary: "orrery-no-such-ssh-binary",
    }) as never,
    {
      openSftpChannel: () =>
        spawn(process.execPath, ["--import", "tsx", server], {
          stdio: ["pipe", "pipe", "pipe"],
          env: { ...process.env, FAKE_SFTP_COUNT_FILE: counter, ...env },
        }),
      // These tests are of the SFTP path; the helper has its own (ssh-owned-helper-1032.test.ts).
      ownedHelper: false,
      ...options,
    },
  );
  hosts.push(h);
  return h;
}
const p = (...parts: string[]) => join(root, ...parts).replace(/\\/g, "/");
const owned = (h: SshHost) => h.fs.remoteOwned!;
const sessions = async () => (await readFile(counter, "utf8").catch(() => "")).split("\n").filter(Boolean).length;

describe.skipIf(process.platform === "win32")("resolving on the SSH host (#1032)", () => {
  it("resolves a file inside the roots to itself, and a path still to be created under its directory", async () => {
    await mkdir(p("ws", "src"), { recursive: true });
    await writeFile(p("ws", "src", "a.ts"), "a");
    const r = owned(host());
    expect(await r.resolve(p("ws", "src", "a.ts"), [p("ws")])).toEqual({
      ok: true,
      io: p("ws", "src", "a.ts"),
      asWritten: p("ws", "src", "a.ts"),
    });
    expect(await r.resolve(p("ws", "x", "y", "new.ts"), [p("ws")])).toMatchObject({
      ok: true,
      io: p("ws", "x", "y", "new.ts"),
    });
  });

  it("refuses a link inside the roots that leads outside them, existing target or dangling", async () => {
    await mkdir(p("ws"));
    await mkdir(p("outside"));
    await writeFile(p("outside", "victim"), "safe");
    await symlink(p("outside", "victim"), p("ws", "link"));
    await symlink(p("outside", "created"), p("ws", "dangling"));
    await symlink(p("outside"), p("ws", "out"));
    const r = owned(host());
    for (const path of [p("ws", "link"), p("ws", "dangling"), p("ws", "out", "new")])
      expect(await r.resolve(path, [p("ws")])).toEqual({ ok: false, reason: "outside" });
  });

  it("follows a link that stays inside the roots to the file it reaches, named under its root", async () => {
    await mkdir(p("ws", "real"), { recursive: true });
    await writeFile(p("ws", "real", "f"), "x");
    await symlink(p("ws", "real"), p("ws", "alias"));
    expect(await owned(host()).resolve(p("ws", "alias", "f"), [p("ws")])).toEqual({
      ok: true,
      io: p("ws", "real", "f"),
      asWritten: p("ws", "real", "f"),
    });
  });

  it("refuses a link loop as unresolvable", async () => {
    await mkdir(p("ws"));
    await symlink(p("ws", "b"), p("ws", "a"));
    await symlink(p("ws", "a"), p("ws", "b"));
    expect(await owned(host()).resolve(p("ws", "a"), [p("ws")])).toEqual({ ok: false, reason: "unresolvable" });
  });

  it("uses the path as written on a host with no SFTP subsystem", async () => {
    expect(await owned(host({ FAKE_SFTP_REFUSE: "1" })).resolve(p("ws", "a"), [p("ws")])).toBeUndefined();
  });
});

describe.skipIf(process.platform === "win32")("reading and writing on the SSH host (#1032)", () => {
  it("answers when the helper there cannot run, over SFTP, or says something else first", async () => {
    await mkdir(p("ws"));
    await writeFile(p("ws", "a"), "a");
    const saying = (hello: string) =>
      host(
        {},
        {
          ownedHelper: undefined,
          openOwnedHelper: () =>
            spawn("sh", ["-c", `echo '${hello}'; cat >/dev/null`], { stdio: ["pipe", "pipe", "pipe"] }),
        },
      );
    expect(await owned(saying('{"hello": 1, "usable": false}')).resolve(p("ws", "a"), [p("ws")])).toMatchObject({
      ok: true,
      io: p("ws", "a"),
    });
    await expect(owned(saying('{"hello": 2}')).resolve(p("ws", "a"), [p("ws")])).rejects.toMatchObject({
      code: "AGENT_TRANSPORT",
    });
  });

  it("reads an ordinary file and marks a missing one as missing", async () => {
    await writeFile(p("a"), "hello");
    const r = owned(host());
    expect(await r.read(p("a"))).toBe("hello");
    expect(isHostFileMissing(await r.read(p("gone")).catch((e: unknown) => e))).toBe(true);
  });

  it("never opens what is not an ordinary file: a directory, a link, a FIFO", async () => {
    await mkdir(p("d"));
    await writeFile(p("target"), "x");
    await symlink(p("target"), p("link"));
    execFileSync("mkfifo", [p("fifo")]);
    const r = owned(host());
    for (const path of [p("d"), p("link"), p("fifo")]) {
      await expect(r.read(path)).rejects.toBeInstanceOf(OwnedFsNotDispatched);
      await expect(r.write(path, "x")).rejects.toBeInstanceOf(OwnedFsNotDispatched);
    }
    expect(await readFile(p("target"), "utf8")).toBe("x");
  });

  it("rewrites an existing file whole, shorter content included", async () => {
    await writeFile(p("a"), "a much longer original");
    await owned(host()).write(p("a"), "short");
    expect(await readFile(p("a"), "utf8")).toBe("short");
  });

  it("creates a new file and the directories it needs", async () => {
    await mkdir(p("ws"));
    await owned(host()).write(p("ws", "x", "y", "new.ts"), "new");
    expect(await readFile(p("ws", "x", "y", "new.ts"), "utf8")).toBe("new");
  });

  it("makes nothing when the nearest existing directory became something else", async () => {
    await writeFile(p("file"), "x");
    await expect(owned(host()).write(p("file", "x", "new"), "new")).rejects.toBeInstanceOf(OwnedFsNotDispatched);
    expect(await readdir(root)).toEqual(expect.not.arrayContaining(["x"]));
  });

  it("does not run a write again on a new session when the one it was on dropped", async () => {
    await writeFile(p("a"), "original");
    // lstat, open, fstat answered; the session drops on the first WRITE.
    const error = await owned(host({ FAKE_SFTP_DROP_AFTER: "3" }))
      .write(p("a"), "new")
      .catch((e: unknown) => e);
    expect(error).toBeInstanceOf(Error);
    expect(error).not.toBeInstanceOf(OwnedFsNotDispatched);
    expect(await sessions()).toBe(1);
  });

  it("reports an unknown effect, never no effect, when the reply to a directory it made is lost", async () => {
    // The server makes the directory, then the session drops before its reply.
    const error = await owned(host({ FAKE_SFTP_WITHHOLD_REPLY_TO: "14" }))
      .write(p("made", "new"), "new")
      .catch((e: unknown) => e);
    expect(error).toBeInstanceOf(Error);
    expect(error).not.toBeInstanceOf(OwnedFsFailedWithoutEffect);
    expect(error).not.toBeInstanceOf(OwnedFsNotDispatched);
    expect(await readdir(root)).toContain("made");
    expect(await sessions()).toBe(1);
  });

  it("reports an unknown effect, never no effect, when the reply to its exclusive create is lost", async () => {
    // The server creates the file, then the session drops before its reply.
    const error = await owned(host({ FAKE_SFTP_WITHHOLD_REPLY_TO: "3" }))
      .write(p("created"), "new")
      .catch((e: unknown) => e);
    expect(error).toBeInstanceOf(Error);
    expect(error).not.toBeInstanceOf(OwnedFsFailedWithoutEffect);
    expect(error).not.toBeInstanceOf(OwnedFsNotDispatched);
    expect(await readdir(root)).toContain("created");
    expect(await sessions()).toBe(1);
  });
});
