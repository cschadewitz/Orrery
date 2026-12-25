/**
 * `readFileBytes` and `writeFileBytes` (#2543) over a real SSH connection (#2535): a throwaway loopback sshd, the real `ssh`
 * client and the default `bash -lc` remote shell, once with sshd's SFTP subsystem and once with
 * an sshd that refuses it, so the host goes the one-command way by itself. Skipped without
 * `/usr/sbin/sshd`, unless ORRERY_REQUIRE_SSHD=1 (the Two daemons workflow sets it).
 */
import { createHash } from "node:crypto";
import { mkdtemp, readdir, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { afterAll, beforeAll, describe, expect, it, vi } from "vitest";
import { HostSpecSchema } from "@orrery/core";
import { HostFileTooLarge, SshHost } from "@orrery/agents";
import { loopbackSshd, type LoopbackSshd } from "@orrery/testing/two-daemons";

const png = fileURLToPath(new URL("../../../docs/agents/model-discovery/claude.png", import.meta.url));
const LIMIT = { maxBytes: 64 * 1024 * 1024 };
const sha = (b: Uint8Array) => createHash("sha256").update(b).digest("hex");

describe.each([
  ["with its SFTP subsystem", true],
  ["that refuses the SFTP subsystem", false],
])("file bytes over a real sshd %s", (_, sftp) => {
  let sshd: LoopbackSshd | undefined;
  let host: SshHost;
  let dir: string;
  beforeAll(async () => {
    dir = await mkdtemp(join(tmpdir(), "orrery-ssh-bytes-"));
    sshd = await loopbackSshd({ commands: true, sftp });
    if (!sshd) return;
    host = new SshHost(
      HostSpecSchema.parse({
        id: "loopback",
        type: "ssh",
        host: "127.0.0.1",
        user: sshd.user,
        sshArgs: sshd.sshArgs.slice(0, -1),
      }) as never,
    );
  }, 60_000);
  afterAll(async () => {
    host?.close();
    await sshd?.close();
    await rm(dir, { recursive: true, force: true });
  });

  it("gives the exact bytes of a PNG, of every byte value and of a large file, and refuses one over the limit", async (context) => {
    if (!sshd) return context.skip("no /usr/sbin/sshd; set ORRERY_REQUIRE_SSHD=1 to require it");
    const commands = vi.spyOn(host, "spawnSsh");
    const everyByte = Buffer.from(Array.from({ length: 256 }, (_, i) => i));
    const big = Buffer.concat(Array.from({ length: 40_000 }, () => everyByte)); // 10 MB
    await writeFile(join(dir, "every byte.bin"), everyByte);
    await writeFile(join(dir, "big.bin"), big);

    expect(sha(await host.fs.readFileBytes(png, LIMIT))).toBe(sha(await readFile(png)));
    expect(sha(await host.fs.readFileBytes(join(dir, "every byte.bin"), LIMIT))).toBe(sha(everyByte));
    expect(sha(await host.fs.readFileBytes(join(dir, "big.bin"), LIMIT))).toBe(sha(big));
    await expect(host.fs.readFileBytes(join(dir, "big.bin"), { maxBytes: 1_000_000 })).rejects.toBeInstanceOf(
      HostFileTooLarge,
    );
    await expect(host.fs.readFileBytes(join(dir, "none.bin"), LIMIT)).rejects.toMatchObject({
      code: "AGENT_TRANSPORT",
      message: expect.stringMatching(/no such file/i),
    });
    // Which way it went: a command for each read, or none at all.
    expect(commands).toHaveBeenCalledTimes(sftp ? 0 : 5);
  }, 60_000);

  it("writes a large file's exact bytes, and nothing of one whose connection is cut", async (context) => {
    if (!sshd) return context.skip("no /usr/sbin/sshd; set ORRERY_REQUIRE_SSHD=1 to require it");
    const piece = Buffer.from(Array.from({ length: 1_048_576 }, (_, i) => (i * 7) % 256));
    const pieces = async function* (cutAfter?: number) {
      for (let i = 0; i < 10; i++) {
        if (i === cutAfter) commands.mock.results.at(-1)!.value.kill("SIGKILL");
        yield Promise.resolve(piece);
      }
    };
    const commands = vi.spyOn(host, "spawnSsh");
    const out = join(dir, "it's written", "big.bin");
    await host.fs.writeFileBytes(out, { size: 10 * piece.length, pieces: pieces() });
    const whole = sha(Buffer.concat(Array.from({ length: 10 }, () => piece)));
    expect(sha(await readFile(out))).toBe(whole);

    await expect(
      host.fs.writeFileBytes(join(dir, "it's written", "cut.bin"), { size: 10 * piece.length, pieces: pieces(5) }),
    ).rejects.toMatchObject({ code: "AGENT_TRANSPORT" });
    await expect.poll(() => readdir(join(dir, "it's written")), { timeout: 20_000 }).toEqual(["big.bin"]);
  }, 60_000);
});
