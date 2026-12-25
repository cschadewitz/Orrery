/**
 * How a start of the SSH host's `python3` helper settles (#2530) when the helper's first line is not a
 * usable hello: a host that cannot bind files goes the SFTP way, and anything else fails the
 * call. Neither may leave the call waiting.
 */
import { spawn } from "node:child_process";
import { realpathSync } from "node:fs";
import { mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { HostSpecSchema } from "@orrery/core";
import { SshHost } from "@orrery/agents";

const server = fileURLToPath(new URL("./fixtures/fake-sftp-server.ts", import.meta.url));
let root: string;
const hosts: SshHost[] = [];

beforeEach(async () => {
  root = realpathSync(await mkdtemp(join(tmpdir(), "orrery-ssh-helper-")));
});
afterEach(async () => {
  for (const h of hosts.splice(0)) h.close();
  await rm(root, { recursive: true, force: true });
});

/** A host whose helper prints `lines` in one write and then stays up; `starts` counts its sessions. */
function hostSaying(...lines: unknown[]) {
  const text = lines.map((line) => `${JSON.stringify(line)}\n`).join("");
  const counts = { starts: 0 };
  const h = new SshHost(
    HostSpecSchema.parse({
      id: "remote",
      type: "ssh",
      host: "invalid",
      sshBinary: "orrery-no-such-ssh-binary",
    }) as never,
    {
      openSftpChannel: () => spawn(process.execPath, ["--import", "tsx", server], { stdio: ["pipe", "pipe", "pipe"] }),
      openOwnedHelper: () => {
        counts.starts++;
        return spawn(
          process.execPath,
          ["-e", `process.stdout.write(${JSON.stringify(text)}); setInterval(() => {}, 1000)`],
          { stdio: ["pipe", "pipe", "pipe"] },
        );
      },
    },
  );
  hosts.push(h);
  return { owned: h.fs.remoteOwned!, counts };
}
const p = (...parts: string[]) => join(root, ...parts).replace(/\\/g, "/");

describe("the start of the helper on an SSH host", () => {
  it("falls back to SFTP, and remembers it, when the helper says it cannot bind files there", async () => {
    await writeFile(p("a.txt"), "a");
    const { owned, counts } = hostSaying({ hello: 1, usable: false });
    const target = await owned.resolve(p("a.txt"), [p()]);
    expect(target).toMatchObject({ ok: true, io: p("a.txt") });
    // Resolved over SFTP, so nothing the helper bound comes with it.
    expect(target).not.toHaveProperty("bound");
    await owned.resolve(p("a.txt"), [p()]);
    expect(counts.starts).toBe(1);
  });

  it("fails every waiting call when the first line is not a hello, and starts afresh for the next", async () => {
    const { owned, counts } = hostSaying({ id: 1 });
    const calls = await Promise.allSettled([owned.resolve(p("a"), [p()]), owned.resolve(p("b"), [p()])]);
    for (const call of calls) expect(call).toMatchObject({ status: "rejected", reason: { code: "AGENT_TRANSPORT" } });
    expect(counts.starts).toBe(1);
    await expect(owned.resolve(p("a"), [p()])).rejects.toThrow("did not say hello");
    expect(counts.starts).toBe(2);
  });

  it("fails the call when the first line is JSON but no message", async () => {
    const { owned } = hostSaying(null);
    await expect(owned.resolve(p("a"), [p()])).rejects.toMatchObject({ code: "AGENT_TRANSPORT" });
  });

  it("does not take a hello that follows a line that was not one", async () => {
    const { owned } = hostSaying({ id: 1 }, { hello: 1, usable: true });
    await expect(owned.resolve(p("a"), [p()])).rejects.toMatchObject({ code: "AGENT_TRANSPORT" });
  });
});
