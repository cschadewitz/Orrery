/**
 * #1943: one tool call to a real stdio MCP server process (`callHookMcpTool`). It starts in a fresh
 * scratch directory with the short hook environment, is asked for nothing before `confirm` allows
 * it, is ended after every call, and a failure says truly whether the tool was called.
 */
import { existsSync, readFileSync } from "node:fs";
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { callHookMcpTool, hookProcessSlots, McpToolNotSent, type HookMcpToolOptions } from "../src/index.js";

const SERVER = fileURLToPath(new URL("fixtures/hook-runner/mcp-server.mjs", import.meta.url));
let dir: string;
let log: string;

beforeEach(async () => {
  dir = await mkdtemp(join(tmpdir(), "orrery-hook-mcp-"));
  log = join(dir, "log.jsonl");
  vi.stubEnv("SYNTHETIC_DAEMON_ONLY", "not-for-hooks");
});
afterEach(async () => {
  vi.unstubAllEnvs();
  await rm(dir, { recursive: true, force: true, maxRetries: 5 });
});

type Entry = Record<string, unknown> & { env?: Record<string, string> };
const seen = (): Entry[] =>
  existsSync(log)
    ? readFileSync(log, "utf8")
        .split("\n")
        .filter(Boolean)
        .map((line) => JSON.parse(line) as Entry)
    : [];
const called = () => seen().filter((entry) => entry.call !== undefined);
const alive = (pid: number) => {
  try {
    process.kill(pid, 0);
    return true;
  } catch {
    return false;
  }
};

function run(mode: string, over: Partial<HookMcpToolOptions> = {}) {
  const slots = hookProcessSlots(1);
  let ended: Promise<void> | undefined;
  const answer = callHookMcpTool(
    {
      command: process.execPath,
      args: [SERVER, log, mode],
      env: { TOKEN: "given" },
      tool: "page",
      arguments: { run: "r1" },
      event: "run.finished",
      hookId: "page",
      deliveryId: "hd_0123456789ABCDEFGHJKMNPQRS",
      runId: "run_1",
    },
    {
      slots,
      confirm: () => true,
      signal: AbortSignal.timeout(20_000),
      clientInfo: { name: "orrery", version: "0" },
      onStarted: (end) => (ended = end),
      scratchRoot: dir,
      exitGraceMs: 300,
      ...over,
    },
  );
  answer.catch(() => undefined);
  return { answer, slots, ended: () => ended };
}

/** After the call: the server's process, its scratch directory and its slot are all gone. */
async function expectEnded(r: ReturnType<typeof run>) {
  await r.ended();
  const [start] = seen();
  expect(alive(start!.started as number)).toBe(false);
  expect(existsSync(start!.cwd as string)).toBe(false);
  expect(r.slots.running).toBe(0);
}

describe("callHookMcpTool (#1943)", () => {
  it("calls the tool once, in a scratch directory and the hook's environment, and ends the server", async () => {
    const r = run("ok");
    expect(await r.answer).toMatchObject({ isError: false, content: { content: [{ type: "text" }] } });
    await expectEnded(r);
    const [start] = seen();
    expect(called()).toEqual([{ call: { name: "page", arguments: { run: "r1" } } }]);
    expect(start!.env).toMatchObject({ TOKEN: "given", ORRERY_HOOK_ID: "page", ORRERY_RUN_ID: "run_1" });
    expect(start!.env).not.toHaveProperty("SYNTHETIC_DAEMON_ONLY");
    // The server's own request is refused, not left hanging.
    expect(seen()).toContainEqual({ refused: -32601 });
  });

  it.each(["error", "refuse"])("a tool that answers %s is an error, without a protocol error's text", async (mode) => {
    const r = run(mode);
    const answer = await r.answer;
    expect(answer.isError).toBe(true);
    if (mode === "refuse") expect(answer.content).toBeNull();
    await expectEnded(r);
  });

  it("starts nothing when confirm refuses, and calls nothing when it refuses once the server is up", async () => {
    const never = run("ok", { confirm: () => false });
    await expect(never.answer).rejects.toBeInstanceOf(McpToolNotSent);
    expect(seen()).toEqual([]);
    expect(never.slots.running).toBe(0);

    let asked = 0;
    const late = run("ok", { confirm: () => ++asked === 1 });
    await expect(late.answer).rejects.toBeInstanceOf(McpToolNotSent);
    await expectEnded(late);
    expect(asked).toBe(2);
    expect(called()).toEqual([]);
  });

  it.each(["exit", "flood-first"])("a server that fails before the call (%s) was not called", async (mode) => {
    const r = run(mode);
    await expect(r.answer).rejects.toBeInstanceOf(McpToolNotSent);
    await expectEnded(r);
    expect(called()).toEqual([]);
  });

  it("a server that never initializes is stopped by the signal, not called", async () => {
    const r = run("silent", { signal: AbortSignal.timeout(1_000) });
    await expect(r.answer).rejects.toBeInstanceOf(McpToolNotSent);
    await expectEnded(r);
  });

  it("a server that dies during the call, or is stopped during it, may have done the work", async () => {
    const died = run("die");
    await expect(died.answer).rejects.not.toBeInstanceOf(McpToolNotSent);
    await expectEnded(died);
    await rm(log);
    const stop = new AbortController();
    const hung = run("hang", { signal: stop.signal });
    await vi.waitFor(() => expect(called()).toHaveLength(1), { timeout: 10_000 });
    stop.abort();
    await expect(hung.answer).rejects.not.toBeInstanceOf(McpToolNotSent);
    await expectEnded(hung);
  });

  it("stops reading an answer over the bound", async () => {
    const r = run("flood");
    expect(await r.answer).toEqual({ isError: false, content: null, overBound: true });
    await expectEnded(r);
  });

  it("ends a server that ignores its closed input and SIGTERM", async () => {
    const r = run("stubborn");
    await r.answer;
    await expectEnded(r);
    if (process.platform !== "win32") expect(seen()).toContainEqual({ sigterm: true });
  });

  it("a program that cannot start was not called, and gives its slot back", async () => {
    const slots = hookProcessSlots(1);
    const answer = callHookMcpTool(
      {
        command: join(dir, "missing"),
        args: [],
        env: {},
        tool: "page",
        arguments: {},
        event: "run.finished",
        hookId: "page",
        deliveryId: "hd_0123456789ABCDEFGHJKMNPQRS",
      },
      { slots, confirm: () => true, signal: AbortSignal.timeout(5_000), clientInfo: { name: "o", version: "0" } },
    );
    await expect(answer).rejects.toBeInstanceOf(McpToolNotSent);
    await vi.waitFor(() => expect(slots.running).toBe(0));
  });
});
