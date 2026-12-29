/**
 * `operator.discover` for an owner, asked of a real `orrery serve` with every feature flag off and
 * with every one on. The legacy `operations` list holds at most 100 methods for clients from before
 * protocol 2.37 and is full without any flag, so a flagged method missing from
 * `DISCOVERY_ADDED_AFTER_2_36` makes discovery fail for an owner, and the app then cannot connect.
 *
 * Needs `pnpm run build` (the daemon is `packages/cli/dist/main.js`); CI builds before it tests.
 */
import { spawn } from "node:child_process";
import { mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { afterEach, expect, it } from "vitest";
import { featuresAt } from "@orrery/core";
import { OperatorDiscoverySchema, type OperatorDiscovery } from "@orrery/protocol";

const CLI = fileURLToPath(new URL("../dist/main.js", import.meta.url));
const cleanups: (() => Promise<void>)[] = [];
afterEach(async () => {
  for (const cleanup of cleanups.splice(0).reverse()) await cleanup();
});

/** What a daemon started with `flags` answers its own bootstrap owner. */
async function discover(flags: Record<string, string>): Promise<OperatorDiscovery> {
  const dir = await mkdtemp(join(tmpdir(), "orrery-discovery-"));
  cleanups.push(() => rm(dir, { recursive: true, force: true }));
  await writeFile(
    join(dir, "orrery.config.yaml"),
    JSON.stringify({ version: 1, workflows: [], templates: [], agents: [] }),
  );
  const env: NodeJS.ProcessEnv = { ...process.env, HOME: dir, ...flags };
  for (const name of ["ORRERY_EXPERIMENTAL", "ORRERY_INCUBATING"]) if (!(name in flags)) delete env[name];
  const child = spawn(process.execPath, [CLI, "serve", "--port", "0"], { cwd: dir, env });
  const exited = new Promise<void>((resolve) => child.once("exit", () => resolve()));
  cleanups.push(async () => {
    child.kill();
    await exited;
  });
  const url = await new Promise<string>((resolve, reject) => {
    let output = "";
    const read = (chunk: Buffer) => {
      output += chunk.toString();
      const found = /listening on (http:\/\/[^\s]+)/.exec(output);
      if (found) resolve(found[1]!);
    };
    child.stdout.on("data", read);
    child.stderr.on("data", read);
    child.once("error", reject);
    child.once("exit", (code) => reject(new Error(`serve exited with ${code}: ${output}`)));
  });
  const token = (await readFile(join(dir, "auth", "local-client.token"), "utf8")).trim();
  const response = await fetch(`${url.replace(/\/$/, "")}/rpc`, {
    method: "POST",
    headers: { "content-type": "application/json", authorization: `Bearer ${token}` },
    body: JSON.stringify({ kind: "request", id: 1, method: "operator.discover", params: {} }),
  });
  const body = (await response.json()) as { result?: unknown; error?: unknown };
  expect(body.error).toBeUndefined();
  return OperatorDiscoverySchema.parse(body.result);
}

it("answers an owner with every flag on, and gives an earlier client the same list as with none", async () => {
  const off = await discover({});
  const on = await discover({
    ORRERY_EXPERIMENTAL: featuresAt("experimental")
      .map((flag) => flag.name)
      .join(","),
    ORRERY_INCUBATING: "all",
  });
  // The flags did turn methods on, in the list current clients read.
  expect(on.allOperations).toEqual(
    expect.arrayContaining(["hooks.list", "peers.messages.list", "devices.list", "triggers.list", "files.read"]),
  );
  expect([...on.operations].sort()).toEqual([...off.operations].sort());
}, 60_000);
