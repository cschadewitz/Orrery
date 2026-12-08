/** The production mount (#490): the real collector behind `operator.hostResources` on a token daemon. */
import { execFile } from "node:child_process";
import { mkdtemp, rm } from "node:fs/promises";
import { promisify } from "node:util";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import {
  HostResourceSnapshotSchema,
  OperatorHostResourcesResultSchema,
  PROTOCOL_VERSION,
  ResponseMessageSchema,
} from "@orrery/protocol";
import { CredentialStore, OwnershipStore, daemonHostResourceSource, startDaemon } from "@orrery/daemon";

const target = {
  workspaceId: "20000000-0000-4000-8000-000000000002",
  instanceId: "30000000-0000-4000-8000-000000000003",
};
const closers: (() => unknown)[] = [];
afterEach(async () => {
  for (const close of closers.splice(0).reverse()) await close();
});

async function mounted() {
  const dir = await mkdtemp(join(tmpdir(), "orrery-host-resources-"));
  closers.push(() => rm(dir, { recursive: true, force: true }));
  const resources = daemonHostResourceSource({
    daemonInstanceId: target.instanceId,
    storeDir: dir,
    workspaceDir: dir,
    tempDir: tmpdir(),
  });
  closers.push(resources.close);
  const credentials = new CredentialStore();
  const daemon = await startDaemon({
    identity: target,
    orreryVersion: "fixture",
    capabilities: [],
    hostResourceSource: resources.source,
    source: { subscribe: () => () => {}, eventsRange: async () => [] },
    auth: {
      mode: "token",
      credentials,
      ownership: new OwnershipStore(),
      resolver: {
        run: async () => undefined,
        inputRun: async () => undefined,
        artifactRun: async () => undefined,
        claimRun: async () => undefined,
        workflowExists: () => true,
      },
    },
  });
  closers.push(daemon.close);
  const rpc = async (token: string, method: string, params: unknown) => {
    const response = await fetch(`${daemon.url}/rpc`, {
      method: "POST",
      headers: { "content-type": "application/json", authorization: `Bearer ${token}` },
      body: JSON.stringify({ kind: "request", id: 1, method, params }),
    });
    return ResponseMessageSchema.parse(await response.json());
  };
  return { credentials, rpc };
}

describe("daemon host-resource mount", () => {
  it("answers a granted credential with a schema-valid snapshot of this daemon's machine", async () => {
    const { credentials, rpc } = await mounted();
    const { token } = await credentials.issue({
      principal: "watcher",
      permissions: ["host.telemetry.read"],
      scope: { runs: "owned", workflows: "*" },
    });
    const hello = await rpc(token, "hello", { client: "test", protocol: PROTOCOL_VERSION });
    expect(hello.ok && (hello.result as { capabilities: string[] }).capabilities).toContain("operator.hostResources");
    const read = await rpc(token, "operator.hostResources", { target });
    expect(read.ok).toBe(true);
    if (!read.ok) return;
    const snapshot = OperatorHostResourcesResultSchema.parse(read.result);
    expect(snapshot.daemonInstanceId).toBe(target.instanceId);
    expect(snapshot.storage.map((s) => s.role).sort()).toEqual(["store", "temp", "workspace"]);
    // Without runs.read the summary is denied, never zero active work.
    expect(snapshot.workstreams).toMatchObject({ status: "permission-denied", reason: "not-authorized" });
    // No path the daemon was given appears on the wire.
    expect(JSON.stringify(snapshot)).not.toContain(tmpdir());
  });

  it("refuses a credential without the grant (a viewer) before sampling", async () => {
    const { credentials, rpc } = await mounted();
    const { token } = await credentials.issue({ principal: "viewer", preset: "viewer" });
    const read = await rpc(token, "operator.hostResources", { target });
    expect(read.ok).toBe(false);
  });

  // The source tree has no compiled worker; the emitted package is what a daemon runs.
  it.runIf(process.platform === "linux")("reads this Linux machine through the compiled worker", async () => {
    const { stdout } = await promisify(execFile)(process.execPath, [
      "--input-type=module",
      "-e",
      `
        import { daemonHostResourceSource } from ${JSON.stringify(new URL("../dist/index.js", import.meta.url).href)};
        import { tmpdir } from "node:os";
        const resources = daemonHostResourceSource({
          daemonInstanceId: "30000000-0000-4000-8000-000000000003",
          storeDir: tmpdir(), workspaceDir: tmpdir(), tempDir: tmpdir(),
        });
        const snapshot = JSON.parse(await resources.source.snapshot(new AbortController().signal));
        resources.close();
        process.stdout.write(JSON.stringify(snapshot));
      `,
    ]);
    const snapshot = HostResourceSnapshotSchema.parse(JSON.parse(stdout));
    expect(snapshot.memory.status).toBe("available");
    expect(snapshot.storage.every((s) => s.measurement.status === "available")).toBe(true);
    // The first CPU sample has no interval yet: never a fabricated zero.
    expect(snapshot.cpu.status).not.toBe("available");
  });
});
