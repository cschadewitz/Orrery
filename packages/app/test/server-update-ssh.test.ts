/**
 * Updating a server from the app (#879), end to end on loopback: a real `orrery serve` launched
 * with the managed updater's environment reports it in `hello.deployment`; nothing runs until
 * that updater is approved; then it runs over a real `SshTunnel` to a real sshd, whose key's
 * forced command stands in for `orrery-release.py` and records exactly what the app asked to
 * run; and success is confirmed by a fresh hello through the same tunnel.
 *
 * Needs `pnpm run build` (the daemon is the compiled CLI) and `/usr/sbin/sshd`; it skips
 * without sshd unless `ORRERY_REQUIRE_SSHD=1`, which the two-daemon workflow sets.
 */
import { chmod, mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { CLIENT_PROTOCOL, HELLO_METHOD, HelloResultSchema } from "@orrery/protocol";
import { ConnectionProfileSchema, SshTunnel } from "@orrery/protocol/remote-access";
import { loopbackSshd, rpc, startTestDaemon, type LoopbackSshd, type TestDaemon } from "@orrery/testing/two-daemons";
import { ServerUpdater, type SavedApproval } from "../src/main/server-update.js";
import { serverUpdateCommand, type ServerUpdateProgress } from "../src/server-update.js";

let root: string;
let sshd: LoopbackSshd | undefined;
let daemon: TestDaemon;
let tunnel: SshTunnel | undefined;
const updater = () => join(root, "orrery-release.py");
const manifest = () => join(root, "deployment.json");

beforeAll(async () => {
  root = await mkdtemp(join(tmpdir(), "orrery-server-update-"));
  // The stand-in updater: what the server's own would print for each outcome.
  const fake = join(root, "fake-updater.sh");
  await writeFile(
    fake,
    [
      "#!/bin/sh",
      '[ "$SSH_ORIGINAL_COMMAND" = "true" ] && exit 0',
      `printf '%s\\n' "$SSH_ORIGINAL_COMMAND" >> ${join(root, "asked")}`,
      // Where the real updater commits, it checks the release the app confirmed.
      `case "$SSH_ORIGINAL_COMMAND" in *" --expect-current $(cat ${join(root, "current")})") ;; *) echo "orrery-release: Server moved: it runs $(cat ${join(root, "current")})" >&2; exit 1 ;; esac`,
      `case "$(cat ${join(root, "mode")})" in`,
      '  ok) echo "/srv/orrery/releases/v0.8.0"; exit 0 ;;',
      '  lock) echo "orrery-release: Busy: update.lock; another update is running" >&2; exit 1 ;;',
      '  busy) echo "checking the daemon"; echo "orrery-release: Daemon busy: 1 run active" >&2; exit 1 ;;',
      "esac",
      "exit 2",
      "",
    ].join("\n"),
  );
  await chmod(fake, 0o755);
  sshd = await loopbackSshd({ forcedCommand: `/bin/sh ${fake}` });
  daemon = await startTestDaemon({
    name: "managed",
    env: {
      ORRERY_DEPLOYMENT_ADAPTER: updater(),
      ORRERY_DEPLOYMENT_MANIFEST: manifest(),
      ORRERY_DEPLOYMENT_RING: "preview",
    },
  });
}, 60_000);
afterAll(async () => {
  await tunnel?.close();
  await daemon?.close();
  await sshd?.close();
  await rm(root, { recursive: true, force: true });
});

describe("updating a managed server over its SSH profile", () => {
  it("runs only the approved updater, over the pinned connection, and confirms with a fresh hello", async (context) => {
    if (!sshd) return context.skip("no /usr/sbin/sshd; set ORRERY_REQUIRE_SSHD=1 to require it");
    tunnel = new SshTunnel({
      profile: ConnectionProfileSchema.parse({
        id: "loopback",
        name: "Loopback",
        destination: `${sshd.user}@127.0.0.1`,
        sshPort: sshd.port,
        identityFile: sshd.identity,
        remotePort: daemon.port,
      }),
      knownHostsFile: join(root, "loopback.known_hosts"),
    });
    const url = await tunnel.open();
    // Every hello, the first and the confirming one, goes through the profile's ssh.
    const hello = async () => {
      const answer = await rpc(url, HELLO_METHOD, { client: "server-update", protocol: CLIENT_PROTOCOL }, daemon.token);
      if (!answer.ok) throw new Error(answer.error.message);
      return HelloResultSchema.parse(answer.result);
    };
    const first = await hello();
    const deployment = first.deployment;
    expect(deployment).toEqual({ kind: "managed", adapter: updater(), manifest: manifest(), ring: "preview" });
    const workspaceId = first.identity!.workspaceId;
    // The stand-in updater installs nothing, so the target is a release past what the daemon
    // runs, and the confirming hello (which really goes through the tunnel) is read as it.
    const target = "99.0.0";
    let approved: SavedApproval | undefined;
    let confirming = false;
    const progress: ServerUpdateProgress[] = [];
    const run = new ServerUpdater({
      version: target,
      connection: () => ({ epoch: 1, profile: "loopback", hostKey: tunnel!.hostKeyFingerprint!, workspaceId }),
      serverVersion: () => first.orreryVersion,
      declared: () => (deployment?.kind === "managed" ? deployment : undefined),
      approved: () => approved,
      approve: (_profile, approval) => (approved = approval),
      run: (command, onLine) => {
        confirming = true;
        return { command: tunnel!.execStreaming(command, onLine) };
      },
      hello: async () => {
        const answer = await hello();
        expect(confirming).toBe(true);
        // Through the same tunnel, from the same workspace; only the version is the stand-in's.
        return { orreryVersion: target, workspaceId: answer.identity!.workspaceId };
      },
      windowsRoot: () => undefined,
      windowsUpdate: () => {
        throw new Error("not a Windows server");
      },
      onProgress: (line) => progress.push(line),
      confirm: { attempts: 3, delayMs: 50 },
    });
    const preview = run.read()!;
    expect(preview).toMatchObject({ hostKey: expect.stringMatching(/^SHA256:/), workspaceId, targetVersion: target });

    const mode = (value: string) => writeFile(join(root, "mode"), value);
    await writeFile(join(root, "current"), first.orreryVersion);
    await mode("ok");
    // Nothing runs before the person enters and approves the updater for this server.
    expect(await run.update({ preview: preview.id })).toMatchObject({ status: "unavailable" });
    expect(run.approve({ preview: preview.id, adapter: updater(), manifest: manifest() })).toEqual({ ok: true });
    expect(approved).toMatchObject({ hostKey: preview.hostKey, workspaceId });
    const request = { preview: run.read()!.id };
    expect(await run.update(request)).toEqual({ status: "updated", version: target });
    expect(progress).toEqual([{ stream: "stdout", line: "/srv/orrery/releases/v0.8.0" }]);
    await mode("lock");
    expect(await run.update(request)).toMatchObject({ status: "another-update" });
    await mode("busy");
    progress.length = 0;
    expect(await run.update(request)).toEqual({ status: "work-running", detail: "Daemon busy: 1 run active" });
    // stdout and stderr arrive on their own pipes, so only each stream keeps its order.
    expect(progress).toHaveLength(2);
    expect(progress).toEqual(
      expect.arrayContaining([
        { stream: "stdout", line: "checking the daemon" },
        { stream: "stderr", line: "orrery-release: Daemon busy: 1 run active" },
      ]),
    );
    // Another update landed after the preview: the updater refuses under its lock.
    await mode("ok");
    await writeFile(join(root, "current"), "50.0.0");
    expect(await run.update(request)).toEqual({ status: "moved", detail: "Server moved: it runs 50.0.0" });

    // Each time, the server was asked for exactly the operator's command, word for word.
    const asked = serverUpdateCommand(approved!, target, first.orreryVersion).join(" ");
    expect((await readFile(join(root, "asked"), "utf8")).trim().split("\n")).toEqual([asked, asked, asked, asked]);
  }, 60_000);
});
