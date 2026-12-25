/**
 * `HostFileSystem.readFileBytes` (#2535): a file's exact bytes from every kind of host. The SSH
 * host runs both of its ways: SFTP against the local SFTP server fixture, and the one-command
 * fallback through an `ssh` stand-in that runs the remote command in a local shell, as sshd does.
 * `ssh-file-bytes-native-2535.test.ts` is the same over a real sshd.
 */
import { createHash } from "node:crypto";
import { execFileSync, spawn } from "node:child_process";
import { chmod, mkdtemp, open, readFile, rm, symlink, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { HostSpecSchema } from "@orrery/core";
import { HostFileTooLarge, isHostFileMissing, LocalHost, SshHost, type AgentHost } from "@orrery/agents";

const server = fileURLToPath(new URL("./fixtures/fake-sftp-server.ts", import.meta.url));
const png = fileURLToPath(new URL("../../../docs/agents/model-discovery/claude.png", import.meta.url));
const LIMIT = { maxBytes: 64 * 1024 * 1024 };
const everyByte = Buffer.from(Array.from({ length: 256 }, (_, i) => i));
const sha = (b: Uint8Array) => createHash("sha256").update(b).digest("hex");

let root: string;
const hosts: SshHost[] = [];
beforeEach(async () => {
  root = await mkdtemp(join(tmpdir(), "orrery-bytes-"));
});
afterEach(async () => {
  for (const h of hosts.splice(0)) h.close();
  await rm(root, { recursive: true, force: true });
});
const p = (...parts: string[]) => join(root, ...parts).replace(/\\/g, "/");

const local = () => new LocalHost({ id: "local", type: "local" });

/** An SSH host whose SFTP channel is the fixture, with the fixture's knobs in `env`. */
function sftpHost(env: Record<string, string> = {}, maxReadBytes?: number): SshHost {
  const h = new SshHost(
    HostSpecSchema.parse({ id: "remote", type: "ssh", host: "invalid", sshBinary: "orrery-no-such-ssh" }) as never,
    {
      openSftpChannel: () =>
        spawn(process.execPath, ["--import", "tsx", server], {
          stdio: ["pipe", "pipe", "pipe"],
          env: { ...process.env, ...env },
        }),
      ...(maxReadBytes === undefined ? {} : { maxReadBytes }),
    },
  );
  hosts.push(h);
  return h;
}

/**
 * An SSH host with no SFTP subsystem. Its `ssh` prints a login banner, runs the remote command in
 * a local shell, and prints a goodbye. With `filter`, a shell command, what the remote command
 * prints goes through that instead, with no goodbye: a channel that cuts or changes it.
 */
async function shellHost(filter?: string): Promise<SshHost> {
  const bin = p(`ssh-${hosts.length}`);
  await writeFile(
    bin,
    `#!/bin/bash
while [ "$#" -gt 0 ] && [ "$1" != "--" ]; do shift; done
shift
printf 'Welcome to the build box (no newline)'
${filter ? `/bin/sh -c "$*" | ${filter}; exit \${PIPESTATUS[0]}` : `/bin/sh -c "$*"; code=$?; printf 'Goodbye\\n'; exit $code`}
`,
  );
  await chmod(bin, 0o755);
  const h = new SshHost(
    HostSpecSchema.parse({
      id: "remote",
      type: "ssh",
      host: "build.example",
      sshBinary: bin,
      remoteShell: "sh -c",
    }) as never,
    { sftp: false },
  );
  hosts.push(h);
  return h;
}

const windows = process.platform === "win32";
const kinds: [string, () => AgentHost | Promise<AgentHost>][] = [
  ["a local host", local],
  ["an SSH host over SFTP", () => sftpHost()],
  // The stand-in is a shell script.
  ...(windows ? [] : [["an SSH host without SFTP", () => shellHost()] as [string, () => Promise<AgentHost>]]),
];

describe.each(kinds)("readFileBytes on %s", (_, make) => {
  it("gives the exact bytes of a PNG, of every byte value, and of an empty file", async () => {
    const host = await make();
    const picture = await readFile(png);
    expect(picture.subarray(1, 4).toString("latin1")).toBe("PNG");
    expect(sha(await host.fs.readFileBytes(png, LIMIT))).toBe(sha(picture));

    await writeFile(p("every byte's file.bin"), everyByte);
    const bytes = await host.fs.readFileBytes(p("every byte's file.bin"), LIMIT);
    expect(sha(bytes)).toBe(sha(everyByte));
    // What the text read makes of the same file, which is why there is a byte read.
    expect(sha(Buffer.from(await host.fs.readFile(p("every byte's file.bin")), "utf8"))).not.toBe(sha(everyByte));

    await writeFile(p("empty.bin"), "");
    expect((await host.fs.readFileBytes(p("empty.bin"), LIMIT)).byteLength).toBe(0);
  });

  it("gives a file of many read windows whole", async () => {
    const big = Buffer.alloc(5 * 1024 * 1024 + 17);
    for (let i = 0; i < big.length; i++) big[i] = (i * 31 + (i >> 8)) & 0xff;
    await writeFile(p("big.bin"), big);
    const host = await make();
    expect(sha(await host.fs.readFileBytes(p("big.bin"), LIMIT))).toBe(sha(big));
  });

  it("gives a file at the limit and refuses one byte more by name, returning nothing of it", async () => {
    await writeFile(p("f.bin"), everyByte);
    const host = await make();
    expect((await host.fs.readFileBytes(p("f.bin"), { maxBytes: 256 })).byteLength).toBe(256);
    const error = await host.fs.readFileBytes(p("f.bin"), { maxBytes: 255 }).catch((e: unknown) => e);
    expect(error).toBeInstanceOf(HostFileTooLarge);
    expect(error).toMatchObject({ maxBytes: 255, size: 256 });
  });

  it("refuses a huge file by its size, without reading it", async () => {
    const sparse = await open(p("huge.bin"), "w");
    await sparse.truncate(3 * 1024 ** 3);
    await sparse.close();
    const host = await make();
    const started = Date.now();
    await expect(host.fs.readFileBytes(p("huge.bin"), LIMIT)).rejects.toBeInstanceOf(HostFileTooLarge);
    expect(Date.now() - started).toBeLessThan(10_000);
  });

  it("follows a link as the text read does", async () => {
    if (windows) return;
    await writeFile(p("target.bin"), everyByte);
    await symlink(p("target.bin"), p("link.bin"));
    const host = await make();
    expect(sha(await host.fs.readFileBytes(p("link.bin"), LIMIT))).toBe(sha(everyByte));
  });

  it("fails for a missing file and for a directory", async () => {
    const host = await make();
    await expect(host.fs.readFileBytes(p("missing.bin"), LIMIT)).rejects.toThrow(/no such file/i);
    await expect(host.fs.readFileBytes(root.replace(/\\/g, "/"), LIMIT)).rejects.toThrow();
  });
});

it("marks a missing file where the host can tell, as the text read does", async () => {
  for (const host of [local(), sftpHost()])
    expect(isHostFileMissing(await host.fs.readFileBytes(p("no.bin"), LIMIT).catch((e: unknown) => e))).toBe(true);
  if (windows) return;
  const host = await shellHost();
  const error = await host.fs.readFileBytes(p("no.bin"), LIMIT).catch((e: unknown) => e);
  expect(error).toMatchObject({ code: "AGENT_TRANSPORT", details: { hostId: "remote", path: p("no.bin") } });
  expect(isHostFileMissing(error)).toBe(false);
});

it.skipIf(windows)("refuses a FIFO instead of waiting for a writer", async () => {
  execFileSync("mkfifo", [p("pipe.bin")]);
  for (const host of [local(), await shellHost()])
    await expect(host.fs.readFileBytes(p("pipe.bin"), LIMIT)).rejects.toThrow(/not an ordinary file/);
});

describe("over SFTP", () => {
  it("is an error, never a short or long file, when the bytes are not as many as the server reported", async () => {
    await writeFile(p("f.bin"), Buffer.alloc(100_000, 7));
    // The server says more than it sends (a file cut meanwhile) or less (one that grew).
    await expect(sftpHost({ FAKE_SFTP_STAT_SIZE: "100001" }).fs.readFileBytes(p("f.bin"), LIMIT)).rejects.toMatchObject(
      {
        code: "AGENT_TRANSPORT",
        message: expect.stringContaining("got 100000 of the 100001 bytes the host reported"),
      },
    );
    await expect(sftpHost({ FAKE_SFTP_STAT_SIZE: "10" }).fs.readFileBytes(p("f.bin"), LIMIT)).rejects.toMatchObject({
      code: "AGENT_TRANSPORT",
      message: expect.stringContaining("of the 10 bytes the host reported"),
    });
    // One that lies its way under the limit still cannot send more than it.
    await expect(
      sftpHost({ FAKE_SFTP_STAT_SIZE: "10" }).fs.readFileBytes(p("f.bin"), { maxBytes: 50_000 }),
    ).rejects.toBeInstanceOf(HostFileTooLarge);
  });

  it("holds to the host's own read cap when that is the smaller one", async () => {
    await writeFile(p("f.bin"), Buffer.alloc(2_000));
    const error = await sftpHost({}, 1_000)
      .fs.readFileBytes(p("f.bin"), LIMIT)
      .catch((e: unknown) => e);
    expect(error).toBeInstanceOf(HostFileTooLarge);
    expect(error).toMatchObject({ maxBytes: 1_000, size: 2_000 });
  });

  it.skipIf(windows)("takes the one-command way when the subsystem is refused", async () => {
    await writeFile(p("f.bin"), everyByte);
    const viaShell = await shellHost();
    const h = new SshHost(viaShell.spec, {
      openSftpChannel: () =>
        spawn(process.execPath, ["--import", "tsx", server], {
          stdio: ["pipe", "pipe", "pipe"],
          env: { ...process.env, FAKE_SFTP_REFUSE: "1" },
        }),
    });
    hosts.push(h);
    expect(sha(await h.fs.readFileBytes(p("f.bin"), LIMIT))).toBe(sha(everyByte));
  });
});

describe.skipIf(windows)("without SFTP", () => {
  /** Bytes the remote command prints before the file: a newline, the token, the size line. */
  const PREFIX = 1 + 32 + 1 + "100000".length + 1;

  it.each([
    ["the connection ends inside the file", `head -c ${PREFIX + 60_000}`, /got 60000 of the 100000 bytes/],
    [
      "it ends after the file, before the closing line",
      `head -c ${PREFIX + 100_000}`,
      /ended .* before the host said that was all/,
    ],
    ["it ends before the size", "head -c 10", /ssh read failed for .*: exit/],
    ["the channel rewrites line ends", "sed 's/$/\\r/'", /ssh read failed for/],
  ])("is an error, never a short or damaged file, when %s", async (_, filter, message) => {
    // Newlines all through it, so a channel that rewrites them shows.
    const body = Buffer.alloc(100_000, "0123456\n");
    await writeFile(p("f.bin"), body);
    const host = await shellHost(filter);
    await expect(host.fs.readFileBytes(p("f.bin"), LIMIT)).rejects.toMatchObject({
      code: "AGENT_TRANSPORT",
      message: expect.stringMatching(message),
      details: { hostId: "remote", path: p("f.bin") },
    });
  });

  it("stops, with an error, when more comes than the host reported", async () => {
    // The stand-in changes the reported size, as if the file grew after it was measured.
    await writeFile(p("f.bin"), Buffer.alloc(100_000, 1));
    const host = await shellHost("sed -u '2s/100000/99999/'");
    await expect(host.fs.readFileBytes(p("f.bin"), LIMIT)).rejects.toMatchObject({
      code: "AGENT_TRANSPORT",
      message: expect.stringContaining("more than the 99999 bytes the host reported came"),
    });
  });

  it("fails typed when ssh cannot be started", async () => {
    const h = new SshHost(
      HostSpecSchema.parse({ id: "remote", type: "ssh", host: "invalid", sshBinary: "orrery-no-such-ssh" }) as never,
      { sftp: false },
    );
    await expect(h.fs.readFileBytes("/w/a.bin", LIMIT)).rejects.toMatchObject({
      code: "AGENT_TRANSPORT",
      details: { hostId: "remote", path: "/w/a.bin" },
    });
  });
});
