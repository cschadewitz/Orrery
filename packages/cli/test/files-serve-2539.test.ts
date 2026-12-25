/**
 * What a real `orrery serve` refuses of a run's workspace (#2539) when the workspace is the folder it is
 * set up in: its sign-in, configuration, permission file and store, which the read model is told of
 * here and nowhere else. And where it keeps its copies, and that the next start removes them.
 *
 * Needs `pnpm run build` (the daemon is `packages/cli/dist/main.js`); CI builds before it tests.
 */
import { spawn } from "node:child_process";
import { link, mkdir, mkdtemp, readdir, readFile, realpath, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { afterEach, beforeEach, expect, it } from "vitest";
import { sha256 } from "@orrery/core";
import { workspaceCopiesDir } from "@orrery/daemon";

const CLI = fileURLToPath(new URL("../dist/main.js", import.meta.url));
const WORKFLOW = `
id: gated
name: gated
start: s
nodes:
  s: { type: start }
  gate: { type: gate, question: "Ship it?", options: [ship] }
  shipped: { type: end }
edges:
  - { from: s, to: gate }
  - { from: gate, to: shipped }
`;

let dir: string;
let cache: string;
const cleanups: (() => Promise<unknown>)[] = [];
beforeEach(async () => {
  const root = await realpath(await mkdtemp(join(tmpdir(), "orrery-files-serve-")));
  cleanups.push(() => rm(root, { recursive: true, force: true }));
  dir = join(root, "project");
  cache = join(root, "cache");
  await mkdir(dir);
  await writeFile(join(dir, "flow.yaml"), WORKFLOW);
  await writeFile(
    join(dir, "orrery.config.yaml"),
    JSON.stringify({
      version: 1,
      workflows: ["flow.yaml"],
      templates: [],
      agents: [],
      workspace: { provider: "local" },
      humanInput: { mode: "pause" },
    }),
  );
  await writeFile(join(dir, "main.ts"), "export {};\n");
});
afterEach(async () => {
  for (const cleanup of cleanups.splice(0).reverse()) await cleanup();
});

async function serve() {
  const env = { ...process.env, HOME: dir, XDG_CACHE_HOME: cache, ORRERY_INCUBATING: "remote-files" };
  const child = spawn(process.execPath, [CLI, "serve", "--port", "0"], { cwd: dir, env });
  const exited = new Promise<void>((resolve) => child.once("exit", () => resolve()));
  const stop = async (signal: NodeJS.Signals = "SIGTERM") => {
    child.kill(signal);
    await exited;
  };
  cleanups.push(() => stop("SIGKILL"));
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
  const rpc = async (method: string, params: unknown) => {
    const response = await fetch(`${url.replace(/\/$/, "")}/rpc`, {
      method: "POST",
      headers: { "content-type": "application/json", authorization: `Bearer ${token}` },
      body: JSON.stringify({ kind: "request", id: 1, method, params }),
    });
    return (await response.json()) as { result?: Record<string, unknown>; error?: { code: string } };
  };
  return { rpc, stop };
}

it("refuses its own files in the workspace, and serves the others from a copy the next start removes", async () => {
  const first = await serve();
  const started = await first.rpc("runs.start", { workflowId: "gated" });
  const runId = started.result?.runId as string;
  expect(started.error).toBeUndefined();
  const stat = (path: string) => first.rpc("files.stat", { ref: { kind: "workspace", runId, path } });

  const hash = sha256("export {};\n");
  expect((await stat("main.ts")).result).toMatchObject({ file: { contentHash: hash, mediaType: "text/plain" } });
  const copies = workspaceCopiesDir(join(dir, ".orrery"), { XDG_CACHE_HOME: cache });
  expect(await readdir(copies)).toEqual([hash]);

  await writeFile(join(dir, "orrery.permissions.json"), JSON.stringify({ version: 1, rules: [] }));
  await link(join(dir, "auth", "local-client.token"), join(dir, "notes.txt"));
  const store = await readdir(join(dir, ".orrery"));
  expect(store.length).toBeGreaterThan(0);
  const auth = await readdir(join(dir, "auth"));
  expect(auth).toEqual(expect.arrayContaining(["credentials.json", "local-client.token"]));
  for (const path of [
    ...auth.map((name) => `auth/${name}`),
    ...store.map((name) => `.orrery/${name}`),
    `.orrery/runs/${runId}.jsonl`,
    "orrery.config.yaml",
    "orrery.permissions.json",
    "notes.txt",
    "nothing.txt",
  ])
    expect((await stat(path)).error, path).toEqual({
      code: "FILE_NOT_FOUND",
      message: "no such file in this run's workspace",
    });
  const denied = (await readFile(join(dir, "auth", "audit.jsonl"), "utf8"))
    .split("\n")
    .filter(Boolean)
    .map((line) => JSON.parse(line) as { reason?: string; target?: { path?: string } })
    .filter((entry) => entry.target?.path === "notes.txt");
  expect(denied).toEqual([expect.objectContaining({ reason: "protected" })]);

  await first.stop("SIGKILL");
  expect(await readdir(copies)).toEqual([hash]);
  await serve();
  await expect.poll(() => readdir(copies)).toEqual([]);
}, 90_000);
