/** `orrery serve` goes on when nobody reads what it writes any more: its starter crashed, or `| head` has its line. */
import { spawn } from "node:child_process";
import { mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { afterEach, expect, it, vi } from "vitest";

const MAIN = fileURLToPath(new URL("../src/main.ts", import.meta.url));
const cleanups: (() => Promise<unknown>)[] = [];
afterEach(async () => {
  for (const cleanup of cleanups.splice(0).reverse()) await cleanup();
});

const WORKFLOW = {
  id: "short",
  name: "Short",
  version: "1",
  start: "start",
  nodes: { start: { type: "start" }, end: { type: "end", outcome: "success" } },
  edges: [{ from: "start", to: "end" }],
};

it("serves and stops as before once its output is closed", async () => {
  const dir = await mkdtemp(join(tmpdir(), "orrery-output-"));
  cleanups.push(() => rm(dir, { recursive: true, force: true }));
  await writeFile(join(dir, "short.json"), JSON.stringify(WORKFLOW));
  await writeFile(
    join(dir, "orrery.config.yaml"),
    JSON.stringify({ version: 1, workspace: { provider: "local", root: "." }, workflows: ["short.json"], agents: [] }),
  );
  const child = spawn(process.execPath, ["--import", "tsx", MAIN, "--cwd", dir, "serve", "--port", "0"], {
    env: { ...process.env, HOME: dir },
    stdio: ["ignore", "pipe", "pipe"],
  });
  const exited = new Promise<number | null>((resolve) => child.once("exit", resolve));
  cleanups.push(() => (child.kill("SIGKILL"), exited));
  let [said, logged] = ["", ""];
  child.stdout.on("data", (chunk) => (said += String(chunk)));
  child.stderr.on("data", (chunk) => (logged += String(chunk)));
  await vi.waitFor(() => expect(said).toMatch(/local token file: .+\n/), { timeout: 60_000, interval: 50 });
  const [url] = /http:\/\/[\d.:]+/.exec(said)!;
  const token = (await readFile(/local token file: (.+)/.exec(said)![1]!.trim(), "utf8")).trim();

  const call = async (method: string, params: object) => {
    const response = await fetch(`${url}/rpc`, {
      method: "POST",
      headers: { "content-type": "application/json", authorization: `Bearer ${token}` },
      body: JSON.stringify({ kind: "request", id: 1, method, params }),
      signal: AbortSignal.timeout(10_000),
    });
    const { result, error } = (await response.json()) as { result: any; error?: unknown };
    expect(error).toBeUndefined();
    return result;
  };
  const run = async () => {
    const { runId } = await call("runs.start", { workflowId: "short" });
    await vi.waitFor(async () => expect((await call("runs.get", { runId })).run.status).toBe("succeeded"), 10_000);
  };

  // A run is something the daemon writes about.
  const before = logged;
  await run();
  await vi.waitFor(() => expect(logged).not.toBe(before));

  child.stdout.destroy();
  child.stderr.destroy();
  await run();
  await run();
  child.kill("SIGTERM");
  await vi.waitFor(() => expect(child.exitCode ?? child.signalCode).not.toBeNull(), 15_000);
}, 120_000);
