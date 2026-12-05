/**
 * Enrolling a machine that serves a pool (#1237, #1233): the credential is checked against the
 * workflows of the agents that reach it through `pool:` as well as through `profile:`. A saved
 * credential that may not start one of them is refused with the workflow it lacks, and nothing
 * is rotated, issued or recorded; delegation is not ready because the pool lists the machine.
 *
 * Over a throwaway loopback sshd (skipped where sshd is not installed), against a real daemon.
 * Needs `pnpm run build`, like the other two-daemon tests.
 */
import { spawnSync } from "node:child_process";
import { existsSync } from "node:fs";
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir, userInfo } from "node:os";
import { join } from "node:path";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { RemoteDaemonSpecSchema, workflowsDelegatedTo } from "@orrery/core";
import { enrollRemote, remoteFiles, remoteProfile } from "@orrery/daemon";
import {
  CLI_ENTRY,
  loopbackSshd,
  startTestDaemon,
  type LoopbackSshd,
  type TestDaemon,
} from "@orrery/testing/two-daemons";

const dirs: string[] = [];
let sshd: LoopbackSshd | undefined;
let worker: TestDaemon | undefined;

beforeAll(async () => {
  sshd = await loopbackSshd();
  if (!sshd) return;
  worker = await startTestDaemon({
    name: "pool-worker",
    config: JSON.stringify({ version: 1, workflows: [], templates: [], agents: [] }),
  });
}, 90_000);

afterAll(async () => {
  await worker?.close();
  await sshd?.close();
  for (const dir of dirs) await rm(dir, { recursive: true, force: true });
});

/** A client credential the worker issues for `workflows` only. */
function issue(workflows: string[]): string {
  const out = spawnSync(
    process.execPath,
    [
      CLI_ENTRY,
      "auth",
      "issue",
      "parent-daemon",
      "--preset",
      "client",
      "--json",
      ...workflows.flatMap((w) => ["--workflow-scope", w]),
    ],
    {
      cwd: worker!.dir,
      encoding: "utf8",
      env: { PATH: process.env.PATH ?? "", HOME: join(worker!.dir, "..", "home") },
    },
  );
  if (out.status !== 0) throw new Error(`auth issue failed: ${out.stderr}`);
  return (JSON.parse(out.stdout) as { token: string }).token;
}

function credentialCount(): number {
  const out = spawnSync(process.execPath, [CLI_ENTRY, "auth", "list", "--json"], {
    cwd: worker!.dir,
    encoding: "utf8",
    env: { PATH: process.env.PATH ?? "", HOME: join(worker!.dir, "..", "home") },
  });
  if (out.status !== 0) throw new Error(`auth list failed: ${out.stderr}`);
  return (JSON.parse(out.stdout) as unknown[]).length;
}

describe("enrolling a pool member (#1233, #1237)", () => {
  it("refuses a saved credential that may not start the pool's workflow, changing nothing", async (ctx) => {
    if (!sshd || !worker) return ctx.skip();
    const parent = await mkdtemp(join(tmpdir(), "orrery-pool-enroll-"));
    dirs.push(parent);
    const remote = RemoteDaemonSpecSchema.parse({
      id: "build-1",
      destination: `${userInfo().username}@127.0.0.1`,
      sshPort: sshd.port,
      identityFile: sshd.identity,
      remotePort: worker.port,
    });
    // One agent names the machine; another reaches it only through the pool.
    const config = {
      agents: [
        { type: "orrery-daemon", profile: "build-1", workflow: "direct" },
        { type: "orrery-daemon", pool: "builders", workflow: "pooled" },
      ],
      pools: [{ id: "builders", remotes: ["build-1"] }],
    };
    const workflows = workflowsDelegatedTo(config, "build-1");
    expect(workflows).toEqual(["direct", "pooled"]);
    const token = issue(["direct"]);
    const before = credentialCount();
    const files = remoteFiles(parent, remote);
    await expect(
      enrollRemote({
        remote,
        profile: remoteProfile(remote),
        knownHostsFile: files.knownHostsFile,
        file: files.enrollmentFile,
        workflows,
        receiptsDir: join(parent, ".orrery", "delegations"),
        token,
        hostKeys: [sshd.hostKeyFingerprint],
      }),
    ).rejects.toThrow(/may not start pooled there/);
    // Not enrolled, nothing issued or rotated on the worker, the saved credential left as it was.
    expect(existsSync(files.enrollmentFile)).toBe(false);
    expect(credentialCount()).toBe(before);

    // A credential for both enrolls.
    const record = await enrollRemote({
      remote,
      profile: remoteProfile(remote),
      knownHostsFile: files.knownHostsFile,
      file: files.enrollmentFile,
      workflows,
      receiptsDir: join(parent, ".orrery", "delegations"),
      token: issue(["direct", "pooled"]),
      hostKeys: [sshd.hostKeyFingerprint],
    });
    expect(record.issued).toBeUndefined();
    expect(existsSync(files.enrollmentFile)).toBe(true);
  }, 120_000);
});
