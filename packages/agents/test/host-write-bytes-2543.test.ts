/**
 * `HostFileSystem.writeFileBytes` (#2543): a file's exact bytes onto every kind of host, whole or
 * not at all. An SSH host writes through one command, here an `ssh` stand-in that runs it in a local
 * shell, as sshd does; `ssh-file-bytes-native-2535.test.ts` has it over a real sshd.
 */
import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { existsSync } from "node:fs";
import { chmod, lstat, mkdir, mkdtemp, readdir, readFile, rm, stat, symlink, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { HostSpecSchema } from "@orrery/core";
import { LocalHost, shellQuote, SshHost, type AgentHost } from "@orrery/agents";

const sha = (b: Uint8Array) => createHash("sha256").update(b).digest("hex");
const everyByte = Buffer.from(Array.from({ length: 256 }, (_, i) => i));

let root: string;
beforeEach(async () => {
  root = await mkdtemp(join(tmpdir(), "orrery-write-bytes-"));
});
afterEach(async () => {
  await rm(root, { recursive: true, force: true });
});
const p = (...parts: string[]) => join(root, ...parts).replace(/\\/g, "/");

const local = () => Promise.resolve(new LocalHost({ id: "local", type: "local" }));

/** An SSH host whose `ssh` is `body`: bash, with the remote command in `$*`. */
async function sshHost(body = `/bin/sh -c "$*"`, requestTimeoutMs?: number): Promise<SshHost> {
  const bin = p("ssh");
  await writeFile(
    bin,
    `#!/bin/bash
while [ "$#" -gt 0 ] && [ "$1" != "--" ]; do shift; done
shift
${body}
`,
  );
  await chmod(bin, 0o755);
  return new SshHost(
    HostSpecSchema.parse({
      id: "remote",
      type: "ssh",
      host: "build.example",
      sshBinary: bin,
      remoteShell: "sh -c",
    }) as never,
    { sftp: false, ...(requestTimeoutMs === undefined ? {} : { requestTimeoutMs }) },
  );
}

/**
 * As over a real connection: the remote command does not end with `ssh`, only its input does. It says
 * when it has `started` and when it is `over`. The `exit` keeps the stand-in a process of its own, which
 * alone is killed.
 */
const OUTLIVES_SSH = `/bin/bash -c 'touch "$2/started"; cat | /bin/sh -c "$1"; touch "$2/over"' - "$*" "$(dirname "$0")" <&0; exit $?`;

/** A host of the same kind, and what waits until nothing more is done there for a write that was stopped. */
async function stoppable(host: AgentHost): Promise<{ host: AgentHost; over: () => Promise<void> }> {
  if (!(host instanceof SshHost)) return { host, over: () => Promise.resolve() };
  return {
    host: await sshHost(OUTLIVES_SSH),
    over: () => expect.poll(() => existsSync(p("over"))).toBe(true),
  };
}

async function* pieces(...parts: Uint8Array[]): AsyncGenerator<Uint8Array> {
  for (const part of parts) yield Promise.resolve(part);
}
const inFolder = async (folder: string) => (await readdir(p(folder))).sort();

const windows = process.platform === "win32";
const kinds: [string, () => Promise<AgentHost>][] = [
  ["a local host", local],
  // The stand-in is a shell script.
  ...(windows ? [] : [["an SSH host", () => sshHost()] as [string, () => Promise<AgentHost>]]),
];

describe.each(kinds)("writeFileBytes on %s", (_, make) => {
  it("writes every byte value in order, makes the folder, and leaves nothing else there", async () => {
    const host = await make();
    const big = Buffer.concat(Array.from({ length: 12_000 }, () => everyByte));
    const target = p("out", "it's a picture.bin");
    await host.fs.writeFileBytes(target, {
      size: big.length,
      pieces: pieces(big.subarray(0, 1), big.subarray(1, 1_048_577), big.subarray(1_048_577)),
    });
    expect(sha(await readFile(target))).toBe(sha(big));
    expect(await inFolder("out")).toEqual(["it's a picture.bin"]);
    if (!windows) expect((await stat(target)).mode & 0o777).toBe(0o600);

    await host.fs.writeFileBytes(p("out", "empty.bin"), { size: 0, pieces: pieces() });
    expect((await readFile(p("out", "empty.bin"))).byteLength).toBe(0);
  });

  it("replaces what is there, and a link in its place is not followed", async () => {
    const host = await make();
    await mkdir(p("out"));
    await writeFile(p("out", "a.bin"), "old");
    await host.fs.writeFileBytes(p("out", "a.bin"), { size: 256, pieces: pieces(everyByte) });
    expect(sha(await readFile(p("out", "a.bin")))).toBe(sha(everyByte));
    if (windows) return;
    await writeFile(p("elsewhere"), "not to be touched");
    await symlink(p("elsewhere"), p("out", "link.bin"));
    await host.fs.writeFileBytes(p("out", "link.bin"), { size: 256, pieces: pieces(everyByte) });
    expect(await readFile(p("elsewhere"), "utf8")).toBe("not to be touched");
    expect(sha(await readFile(p("out", "link.bin")))).toBe(sha(everyByte));
    // Nor is the file put into a folder that the link leads to.
    await mkdir(p("folder"));
    await symlink(p("folder"), p("out", "to-folder.bin"));
    await host.fs.writeFileBytes(p("out", "to-folder.bin"), { size: 256, pieces: pieces(everyByte) });
    expect((await lstat(p("out", "to-folder.bin"))).isFile()).toBe(true);
    expect(sha(await readFile(p("out", "to-folder.bin")))).toBe(sha(everyByte));
    expect(await inFolder("folder")).toEqual([]);
    expect(await inFolder("out")).toEqual(["a.bin", "link.bin", "to-folder.bin"]);
  });

  it("leaves the old file, and another write's staging file, when the pieces fail, come short or are too many", async () => {
    const host = await make();
    const leftover = ".orrery-000000000000000000000000.part";
    await mkdir(p("out"));
    await writeFile(p("out", "a.bin"), "old");
    await writeFile(p("out", leftover), "of a write that was killed");
    const broken = async function* () {
      yield Promise.resolve(everyByte);
      throw new Error("the source broke");
    };
    const attempt = (size: number, source: AsyncIterable<Uint8Array>) =>
      host.fs.writeFileBytes(p("out", "a.bin"), { size, pieces: source });
    // As many bytes as were promised had come: a source that then fails still publishes nothing.
    await expect(attempt(256, broken())).rejects.toThrow("the source broke");
    await expect(attempt(512, broken())).rejects.toThrow("the source broke");
    await expect(attempt(257, pieces(everyByte))).rejects.toThrow("got 256 of the 257 bytes");
    await expect(attempt(255, pieces(everyByte))).rejects.toThrow("more than the 255 bytes");
    await expect(attempt(256, pieces(everyByte, everyByte))).rejects.toThrow("more than the 256 bytes");
    await expect.poll(() => inFolder("out")).toEqual([leftover, "a.bin"]);
    expect(await readFile(p("out", "a.bin"), "utf8")).toBe("old");

    await attempt(256, pieces(everyByte));
    expect(sha(await readFile(p("out", "a.bin")))).toBe(sha(everyByte));
    expect(await readFile(p("out", leftover), "utf8")).toBe("of a write that was killed");
  });

  it("stops when it is no longer wanted, and leaves nothing", async () => {
    const { host, over } = await stoppable(await make());
    const stop = new AbortController();
    const source = async function* () {
      yield everyByte;
      // Not before there is something to clear up.
      await expect.poll(async () => (await inFolder("out")).length).toBe(1);
      stop.abort(new Error("no longer wanted"));
      yield everyByte;
    };
    await mkdir(p("out"));
    await expect(
      host.fs.writeFileBytes(p("out", "a.bin"), { size: 512, pieces: source(), signal: stop.signal }),
    ).rejects.toThrow("no longer wanted");
    await over();
    expect(await inFolder("out")).toEqual([]);
  });
});

describe.skipIf(windows)("writeFileBytes over an SSH connection that fails", () => {
  it("publishes nothing when the connection is cut before the last byte", async () => {
    // The remote command gets only the first 100 bytes, then the end of its input.
    const host = await sshHost(`head -c 100 | /bin/sh -c "$*"`);
    await mkdir(p("out"));
    await writeFile(p("out", "a.bin"), "old");
    await expect(
      host.fs.writeFileBytes(p("out", "a.bin"), { size: 256, pieces: pieces(everyByte) }),
    ).rejects.toMatchObject({ code: "AGENT_TRANSPORT", message: expect.stringContaining("got 100 of 256 bytes") });
    expect(await inFolder("out")).toEqual(["a.bin"]);
    expect(await readFile(p("out", "a.bin"), "utf8")).toBe("old");
  });

  it("publishes nothing when more bytes come than were promised, though the host goes on without us", async () => {
    const host = await sshHost(OUTLIVES_SSH);
    const tooMany = async function* () {
      yield everyByte;
      yield new Uint8Array(0);
      await expect.poll(() => existsSync(p("started"))).toBe(true);
      yield everyByte;
    };
    await mkdir(p("out"));
    await writeFile(p("out", "a.bin"), "old");
    await expect(host.fs.writeFileBytes(p("out", "a.bin"), { size: 256, pieces: tooMany() })).rejects.toThrow(
      "more than the 256 bytes",
    );
    await expect.poll(() => existsSync(p("over"))).toBe(true);
    expect(await readFile(p("out", "a.bin"), "utf8")).toBe("old");
    expect(await inFolder("out")).toEqual(["a.bin"]);
  });

  /**
   * An SSH host whose commands are those named and no others. The last thing that is asked of `renamer`
   * finds `swap` done: what stands at the target changed after the script looked.
   */
  async function hostWith(renamer: "mv" | "perl" | "python3" | undefined, swap = ":"): Promise<SshHost> {
    const bin = p("bin");
    await mkdir(bin);
    // The system's own first: what else is in this process's path may need more than is in that folder.
    const which = (name: string) =>
      ["/bin", "/usr/bin", ...process.env.PATH!.split(":")].map((at) => join(at, name)).find((at) => existsSync(at))!;
    for (const name of ["sh", "mkdir", "cat", "wc", "rm", "sync"]) await symlink(which(name), join(bin, name));
    const command = async (name: string, body: string) => {
      await writeFile(join(bin, name), `#!/bin/sh\n${body}\n`);
      await chmod(join(bin, name), 0o755);
    };
    // As on macOS: a `mv` that does not know the option does nothing.
    if (renamer !== "mv") await command("mv", `echo "mv: illegal option -- T" >&2; exit 64`);
    if (renamer) {
      const aside = `PATH=${process.env.PATH} /bin/sh -c ${shellQuote(swap)}`;
      const last = `for last; do :; done; if [ "$last" = ${shellQuote(p("out", "a.bin"))} ]; then ${aside}; fi`;
      await command(renamer, `${last}; exec ${which(renamer)} "$@"`);
    }
    return sshHost(`PATH=${shellQuote(bin)} /bin/sh -c "$*"`);
  }
  const write = (host: AgentHost) =>
    host.fs.writeFileBytes(p("out", "a.bin"), { size: 256, pieces: pieces(everyByte) });

  // A machine without GNU's `mv` renames with Perl, and one without that with Python.
  const renamers = (["mv", "perl", "python3"] as const).filter(
    (name) => spawnSync(name, [name === "mv" ? "--help" : "--version"]).status === 0,
  );
  it.each(renamers)("puts the file at its very name with %s, whatever stands there by then", async (renamer) => {
    await mkdir(p("out"));
    await mkdir(p("folder"));
    const link = `ln -s ${shellQuote(p("folder"))} ${shellQuote(p("out", "a.bin"))}`;
    await write(await hostWith(renamer, link));
    expect((await lstat(p("out", "a.bin"))).isFile()).toBe(true);
    expect(sha(await readFile(p("out", "a.bin")))).toBe(sha(everyByte));
    expect(await inFolder("folder")).toEqual([]);
    expect(await inFolder("out")).toEqual(["a.bin"]);
  });

  it.each(renamers)("fails with %s when a folder stands there by then, and puts nothing in it", async (renamer) => {
    await mkdir(p("out"));
    const host = await hostWith(renamer, `mkdir ${shellQuote(p("out", "a.bin"))}`);
    await expect(write(host)).rejects.toMatchObject({ code: "AGENT_TRANSPORT" });
    expect(await inFolder("out/a.bin")).toEqual([]);
    expect(await inFolder("out")).toEqual(["a.bin"]);
  });

  it("writes nothing on a host that has no way to rename to an exact name", async () => {
    await mkdir(p("out"));
    await writeFile(p("out", "a.bin"), "old");
    await expect(write(await hostWith(undefined))).rejects.toThrow("no mv -T, perl or python3");
    expect(await readFile(p("out", "a.bin"), "utf8")).toBe("old");
    expect(await inFolder("out")).toEqual(["a.bin"]);
  });

  it("says what the host said when it cannot write there", async () => {
    const host = await sshHost();
    await mkdir(p("out", "a.bin"), { recursive: true });
    await expect(
      host.fs.writeFileBytes(p("out", "a.bin"), { size: 256, pieces: pieces(everyByte) }),
    ).rejects.toMatchObject({
      code: "AGENT_TRANSPORT",
      message: expect.stringContaining("a folder is in its place"),
      details: { hostId: "remote", path: p("out", "a.bin") },
    });
    expect(await inFolder("out/a.bin")).toEqual([]);
    expect(await inFolder("out")).toEqual(["a.bin"]);
  });

  it("gives up on a host that takes nothing, and does not reach it for a source that fails at once", async () => {
    const host = await sshHost(`touch "$(dirname "$0")/reached"; exec sleep 60`, 300);
    // eslint-disable-next-line require-yield -- it fails before its first piece.
    const broken = async function* (): AsyncGenerator<Uint8Array> {
      await Promise.resolve();
      throw new Error("no such file there");
    };
    await expect(host.fs.writeFileBytes(p("out", "a.bin"), { size: 0, pieces: broken() })).rejects.toThrow(
      "no such file there",
    );
    expect(existsSync(p("reached"))).toBe(false);
    await expect(
      host.fs.writeFileBytes(p("out", "a.bin"), { size: 256, pieces: pieces(everyByte) }),
    ).rejects.toMatchObject({
      code: "AGENT_TRANSPORT",
      message: expect.stringContaining("the host took nothing for 300 ms"),
    });
  });
});
