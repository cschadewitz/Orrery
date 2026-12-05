/** What the production fixture's helper says when a request to it times out (#1455's flake). */
import { mkdir, mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterAll, expect, it } from "vitest";
import { Helper, timedOutError } from "./mcp-operator-production-fixture.js";

const dirs: string[] = [];
afterAll(async () => {
  for (const dir of dirs) await rm(dir, { recursive: true, force: true });
});

it("gives the timeout alone when collecting the report fails, never a stranded request", async () => {
  const error = await timedOutError("Synthetic credential administration failed", () =>
    Promise.reject(new Error("diagnostic broke")),
  );
  expect(error.message).toBe("Synthetic credential administration failed (timed out)");
});

it("gives the timeout alone when collecting the report runs over its budget", async () => {
  const started = Date.now();
  const error = await timedOutError("Synthetic credential administration failed", () => new Promise(() => {}), 200);
  expect(error.message).toBe("Synthetic credential administration failed (timed out)");
  expect(Date.now() - started).toBeLessThan(2_000);
});

it("gives the timeout alone when the report cannot be written", async () => {
  const circular: Record<string, unknown> = {};
  circular.self = circular;
  const error = await timedOutError("Compiled MCP HTTP bridge failed", async () => circular);
  expect(error.message).toBe("Compiled MCP HTTP bridge failed (timed out)");
});

it("reports helper state and the credentials lock's owner, and of stderr only its size", async () => {
  // A credentials lock held by a live process (init) that never lets go: the issue waits on it.
  const dir = await mkdtemp(join(tmpdir(), "orrery-helper-timeout-"));
  dirs.push(dir);
  const lock = join(dir, "credentials.json.lock");
  await mkdir(lock, { recursive: true });
  await writeFile(join(lock, "owner.1.held.json"), JSON.stringify({ pid: 1, at: Date.now() }));
  const helper = new Helper();
  try {
    const error = (await helper
      .request("administer", { action: "issue", value: { principal: "x", preset: "owner" }, dir }, 1_000)
      .catch((e: unknown) => e)) as Error;
    expect(error.message.startsWith("Synthetic credential administration failed (timed out) {")).toBe(true);
    const report = JSON.parse(error.message.slice(error.message.indexOf("{"))) as Record<string, unknown>;
    expect(Object.keys(report).sort()).toEqual(["credentialsLock", "helper", "running", "stderrBytes"]);
    expect(report).toMatchObject({
      running: true,
      helper: { inflight: expect.arrayContaining([expect.objectContaining({ op: "administer" })]) },
      credentialsLock: [{ name: "owner.1.held.json", pid: 1, alive: true, helper: false }],
      stderrBytes: expect.any(Number),
    });
  } finally {
    await helper.shutdown();
  }
}, 30_000);
