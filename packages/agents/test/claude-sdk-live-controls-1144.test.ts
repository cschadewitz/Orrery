/**
 * Live controls and diagnostics of a Claude Agent SDK session (#1144): switch the model (in a
 * running turn too), the permission mode (never one Orrery does not offer), stop a background
 * task, reconnect or turn off one of Orrery's MCP servers, and read what Claude Code reports, all
 * with none of the CLI's text.
 *
 * `claude` here is a stand-in (fixtures/claude-sdk-stand-in.mjs), so no account and no model.
 */
import { chmod, mkdtemp, rm, writeFile } from "node:fs/promises";
import { realpathSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { OrreryError, silentLogger } from "@orrery/core";
import {
  LiveTaskSet,
  LocalHost,
  liveCommands,
  liveContextUsage,
  liveMcpServers,
  openClaudeSdkSession,
  type AgentSession,
  type ClaudeSdkSessionOptions,
  type LiveSessionControls,
} from "../src/index.js";

const STAND_IN = fileURLToPath(new URL("./fixtures/claude-sdk-stand-in.mjs", import.meta.url));
const SENTINEL = "SENTINEL-7c1e-cli-text";

let dir: string;
let claude: string;
const sessions: AgentSession[] = [];
beforeEach(async () => {
  dir = realpathSync(await mkdtemp(join(tmpdir(), "orrery-claude-sdk-live-")));
  claude = join(dir, "claude");
  await writeFile(claude, `#!/bin/sh\nexec "${process.execPath}" "${STAND_IN}" "$@"\n`);
  await chmod(claude, 0o755);
});
afterEach(async () => {
  await Promise.all(sessions.splice(0).map((s) => s.close()));
  await rm(dir, { recursive: true, force: true });
});

async function open(env: Record<string, string> = {}, extra: Partial<ClaudeSdkSessionOptions> = {}) {
  const session = await openClaudeSdkSession({
    agent: { id: "claude-sdk", cancelGraceMs: 2_000 },
    hostId: "local",
    cwd: dir,
    preflight: { executable: claude, env: { PATH: process.env.PATH ?? "", ...env } },
    startupTimeoutMs: 10_000,
    exitGraceMs: 2_000,
    logger: silentLogger,
    ...extra,
  });
  sessions.push(session);
  return session;
}

/** A session given one MCP server by Orrery; the stand-in never calls it, so it never starts. */
const withServer = (): Partial<ClaudeSdkSessionOptions> => ({
  host: new LocalHost({ id: "local", type: "local" }),
  mcpServers: [{ name: "tools", command: process.execPath, args: ["-e", ""], env: {} }],
});

function controls(session: AgentSession): LiveSessionControls {
  expect(session.liveControls).toBeDefined();
  return session.liveControls!;
}

async function said(session: AgentSession, prompt: string): Promise<Record<string, unknown>> {
  let text = "";
  const off = session.onUpdate((e) => {
    const u = e.raw as { sessionUpdate: string; content?: { type: string; text?: string } };
    if (u.sessionUpdate === "agent_message_chunk" && u.content?.type === "text") text += u.content.text ?? "";
  });
  await session.prompt(prompt);
  off();
  return JSON.parse(text) as Record<string, unknown>;
}

async function refusal(work: Promise<unknown>): Promise<OrreryError> {
  const error = await work.then(
    () => undefined,
    (e: unknown) => e,
  );
  expect(error).toBeInstanceOf(OrreryError);
  expect(
    JSON.stringify({ message: (error as OrreryError).message, details: (error as OrreryError).details }),
  ).not.toContain(SENTINEL);
  return error as OrreryError;
}

describe.runIf(process.platform !== "win32")("Claude Agent SDK live controls (#1144)", () => {
  it("reports models, commands, context, its own MCP servers and background tasks, cleaned", async () => {
    const session = await open({}, withServer());
    const live = controls(session);
    expect(live.kinds).toEqual(["model", "permission-mode", "stop-task", "mcp-reconnect", "mcp-enabled"]);
    await session.prompt("bg");
    const d = await live.diagnostics();
    expect(d.model).toBe("default");
    expect(d.permissionMode).toBe("default");
    expect(d.permissionModes).toEqual(["default", "plan"]);
    expect(d.turnRunning).toBe(false);
    expect(d.models.map((m) => m.value)).toEqual(["default", "sonnet", "old-model"]);
    expect(d.commands).toEqual([{ name: "review", description: "Review  a change", argumentHint: "<pr>" }]);
    expect(d.context).toEqual({
      totalTokens: 1200,
      maxTokens: 200000,
      percentage: 0.6,
      categories: [
        { id: "system_prompt", name: "System  prompt", tokens: 800, kind: "used" },
        { name: "Messages", tokens: 400, kind: "used" },
      ],
    });
    // Only Orrery's server, and none of its error text.
    expect(d.mcpServers).toEqual([{ name: "tools", status: "connected", tools: 2 }]);
    expect(d.tasks).toEqual([{ taskId: "task-1", type: "local_bash", description: "npm test" }]);
    expect(d.unavailable).toEqual([]);
    expect(JSON.stringify(d)).not.toContain(SENTINEL);
    expect(JSON.stringify(d)).not.toContain("/secret/");
  });

  it("offers no MCP controls to a session without Orrery's servers", async () => {
    const live = controls(await open());
    expect(live.kinds).toEqual(["model", "permission-mode", "stop-task"]);
    expect((await live.diagnostics()).mcpServers).toEqual([]);
    const e = await refusal(live.apply({ kind: "mcp-reconnect", server: "foreign" }));
    expect(e.code).toBe("AGENT_PROTOCOL");
  });

  it("switches the model in a running turn, and the next turn runs on it", async () => {
    const session = await open();
    const live = controls(session);
    const turn = session.prompt("slow");
    await new Promise((r) => setTimeout(r, 200));
    expect((await live.diagnostics()).turnRunning).toBe(true);
    const outcome = await live.apply({ kind: "model", model: "sonnet" });
    expect(outcome.record).toBe("model switched to sonnet (was default)");
    expect(session.configOptions.find((o) => o.id === "model")?.currentValue).toBe("sonnet");
    await session.cancel();
    await turn;
    expect((await said(session, "live")).model).toBe("sonnet");
  });

  it("refuses a model it does not offer, and Claude Code's refusal, with none of its text", async () => {
    const live = controls(await open({ STAND_IN_REFUSE_SET_MODEL: "1" }));
    expect((await refusal(live.apply({ kind: "model", model: "opus-made-up" }))).code).toBe("AGENT_PROTOCOL");
    expect((await refusal(live.apply({ kind: "model", model: "sonnet" }))).code).toBe("AGENT_PROTOCOL");
    expect((await live.diagnostics()).model).toBe("default");
  });

  it("sets plan and default, and never a mode Orrery does not offer", async () => {
    const session = await open();
    const live = controls(session);
    expect((await live.apply({ kind: "permission-mode", mode: "plan" })).record).toBe(
      "permission mode set to plan (was default)",
    );
    expect((await live.diagnostics()).permissionMode).toBe("plan");
    for (const mode of ["bypassPermissions", "auto", "acceptEdits", "dontAsk"])
      await refusal(live.apply({ kind: "permission-mode", mode } as never));
    expect((await said(session, "live")).mode).toBe("plan");
  });

  it("goes on only once Claude Code confirms default after answering a mode Orrery does not offer", async () => {
    const session = await open({ STAND_IN_MODE_ANSWER: "bypassPermissions", STAND_IN_MODE_RECOVERY: "confirm" });
    const live = controls(session);
    expect((await refusal(live.apply({ kind: "permission-mode", mode: "plan" }))).code).toBe("AGENT_PROTOCOL");
    expect((await live.diagnostics()).permissionMode).toBe("default");
    expect((await said(session, "live")).mode).toBe("default");
  });

  for (const recovery of ["none", "acceptEdits"])
    it(`stops the session when Claude Code's answer to default is ${recovery === "none" ? "no mode" : "another mode"}`, async () => {
      const session = await open({ STAND_IN_MODE_ANSWER: "bypassPermissions", STAND_IN_MODE_RECOVERY: recovery });
      const live = controls(session);
      expect((await refusal(live.apply({ kind: "permission-mode", mode: "plan" }))).code).toBe("AGENT_TRANSPORT");
      // No later turn reaches Claude Code.
      expect((await refusal(session.prompt("hello there"))).code).toBe("AGENT_TRANSPORT");
      await session.closed;
      expect((await refusal(live.diagnostics())).code).toBe("AGENT_TRANSPORT");
    });

  it("takes a first answer with no mode as no confirmation, and goes on only once default is confirmed", async () => {
    const session = await open({ STAND_IN_MODE_ANSWER: "none", STAND_IN_MODE_RECOVERY: "confirm" });
    const live = controls(session);
    expect((await refusal(live.apply({ kind: "permission-mode", mode: "plan" }))).code).toBe("AGENT_PROTOCOL");
    expect((await live.diagnostics()).permissionMode).toBe("default");
    expect((await said(session, "live")).mode).toBe("default");
  });

  it("stops the session when neither the first answer nor the recovery names a mode", async () => {
    const session = await open({ STAND_IN_MODE_ANSWER: "none", STAND_IN_MODE_RECOVERY: "none" });
    const live = controls(session);
    expect((await refusal(live.apply({ kind: "permission-mode", mode: "plan" }))).code).toBe("AGENT_TRANSPORT");
    expect((await refusal(session.prompt("hello there"))).code).toBe("AGENT_TRANSPORT");
  });

  it("records the allowed mode Claude Code names, and refuses when it is not the one asked for", async () => {
    const session = await open({ STAND_IN_MODE_ANSWER: "default" });
    const live = controls(session);
    expect((await refusal(live.apply({ kind: "permission-mode", mode: "plan" }))).code).toBe("AGENT_PROTOCOL");
    expect((await live.diagnostics()).permissionMode).toBe("default");
    expect((await said(session, "live")).mode).toBe("default");
  });

  it("interrupts a running turn while it puts a disallowed mode back", async () => {
    const session = await open({ STAND_IN_MODE_ANSWER: "bypassPermissions", STAND_IN_MODE_RECOVERY: "confirm" });
    const live = controls(session);
    const turn = session.prompt("slow");
    await new Promise((r) => setTimeout(r, 200));
    await refusal(live.apply({ kind: "permission-mode", mode: "plan" }));
    expect((await turn).stopReason).toBe("cancelled");
    expect((await said(session, "live")).mode).toBe("default");
  });

  it("stops a background task it reported, and only such a task", async () => {
    const session = await open();
    const live = controls(session);
    await session.prompt("bg");
    expect((await refusal(live.apply({ kind: "stop-task", taskId: "watch-1" }))).code).toBe("AGENT_PROTOCOL");
    expect((await refusal(live.apply({ kind: "stop-task", taskId: "task-9" }))).code).toBe("AGENT_PROTOCOL");
    expect((await live.apply({ kind: "stop-task", taskId: "task-1" })).record).toBe("background task task-1 stopped");
    expect((await said(session, "live")).stopped).toEqual(["task-1"]);
    expect((await live.diagnostics()).tasks).toEqual([]);
  });

  it("reconnects and turns off only Orrery's own MCP servers", async () => {
    const session = await open({}, withServer());
    const live = controls(session);
    await refusal(live.apply({ kind: "mcp-enabled", server: "foreign", enabled: false }));
    expect((await live.apply({ kind: "mcp-enabled", server: "tools", enabled: false })).record).toBe(
      "MCP server tools turned off",
    );
    expect((await live.diagnostics()).mcpServers).toEqual([{ name: "tools", status: "disabled" }]);
    expect((await live.apply({ kind: "mcp-reconnect", server: "tools" })).record).toBe("MCP server tools reconnected");
    expect(await said(session, "live")).toMatchObject({ toggled: { tools: false }, reconnected: ["tools"] });
  });

  it("reports Claude Code's refusal of a change without its text", async () => {
    const session = await open({ STAND_IN_REFUSE_LIVE: "1" }, withServer());
    const live = controls(session);
    await session.prompt("bg");
    await refusal(live.apply({ kind: "stop-task", taskId: "task-1" }));
    await refusal(live.apply({ kind: "mcp-reconnect", server: "tools" }));
    expect((await live.diagnostics()).tasks.map((t) => t.taskId)).toContain("task-1");
    // A mode change Claude Code answers with an error may have happened all the same: its
    // put-back is refused too, so the session stops (#1144 review).
    expect((await refusal(live.apply({ kind: "permission-mode", mode: "plan" }))).code).toBe("AGENT_TRANSPORT");
    expect((await refusal(session.prompt("hello there"))).code).toBe("AGENT_TRANSPORT");
  });

  it("puts the step's mode back when Claude Code answers a mode change with an error (#1144 review)", async () => {
    // The stand-in takes plan and then answers with an error: the change happened, unanswered.
    const session = await open({ STAND_IN_MODE_ANSWER: "error", STAND_IN_MODE_RECOVERY: "confirm" });
    const live = controls(session);
    const checkpoint = live.checkpoint!();
    const error = await refusal(live.apply({ kind: "permission-mode", mode: "plan" }));
    expect(error.code).toBe("AGENT_PROTOCOL");
    expect(error.message).toContain("it confirmed it is back to default");
    expect((await live.diagnostics()).permissionMode).toBe("default");
    // The next prompt runs in the mode the step had; nothing is left for the handoff.
    expect((await said(session, "live")).mode).toBe("default");
    expect(await checkpoint.restore()).toEqual([]);
  });

  for (const recovery of ["error", "none", "plan"])
    it(`stops the session when a mode change answered with an error is not put back (${recovery})`, async () => {
      const session = await open({ STAND_IN_MODE_ANSWER: "error", STAND_IN_MODE_RECOVERY: recovery });
      const live = controls(session);
      expect((await refusal(live.apply({ kind: "permission-mode", mode: "plan" }))).code).toBe("AGENT_TRANSPORT");
      expect((await refusal(session.prompt("hello there"))).code).toBe("AGENT_TRANSPORT");
    });

  it("puts the step's mode back when Claude Code names another mode Orrery offers (#1144 review)", async () => {
    const session = await open({ STAND_IN_MODE_ANSWER: "plan", STAND_IN_MODE_RECOVERY: "confirm" });
    const live = controls(session);
    const checkpoint = live.checkpoint!();
    const error = await refusal(live.apply({ kind: "permission-mode", mode: "default" }));
    expect(error.message).toContain("with plan; it confirmed it is back to default");
    expect((await live.diagnostics()).permissionMode).toBe("default");
    expect((await said(session, "live")).mode).toBe("default");
    expect(await checkpoint.restore()).toEqual([]);
  });

  it("stops the session when another mode Claude Code named is not put back", async () => {
    const session = await open({ STAND_IN_MODE_ANSWER: "plan", STAND_IN_MODE_RECOVERY: "none" });
    const live = controls(session);
    expect((await refusal(live.apply({ kind: "permission-mode", mode: "default" }))).code).toBe("AGENT_TRANSPORT");
    expect((await refusal(session.prompt("hello there"))).code).toBe("AGENT_TRANSPORT");
  });

  it("takes secret values out of what it reports", async () => {
    const live = controls(await open({}, { secretValues: ["npm test"] }));
    const session = sessions.at(-1)!;
    await session.prompt("bg");
    expect(JSON.stringify(await live.diagnostics())).not.toContain("npm test");
  });

  it("refuses a model switch while Claude Code's retry offer is put to a person (#1135)", async () => {
    let refused: OrreryError | undefined;
    const session: AgentSession = await open(
      {},
      {
        modelFallbackOffer: { state: () => Promise.resolve("on"), answered: () => Promise.resolve() },
        askElicitation: async () => {
          refused = await refusal(session.liveControls!.apply({ kind: "model", model: "sonnet" }));
          return undefined;
        },
      },
    );
    const result = await session.prompt("refuse");
    expect(result.stopReason).toBe("refusal");
    expect(refused?.code).toBe("RUN_STATE");
    expect((await session.liveControls!.diagnostics()).model).toBe("default");
    // Once the offer is answered, a switch goes through.
    expect((await session.liveControls!.apply({ kind: "model", model: "sonnet" })).record).toContain("sonnet");
  });

  it("changes nothing for a step that let go of the session (Cal on PR 1639)", async () => {
    const session = await open({}, withServer());
    const live = controls(session);
    const gone = { held: () => false };
    for (const control of [
      { kind: "model", model: "sonnet" },
      { kind: "permission-mode", mode: "plan" },
      { kind: "mcp-enabled", server: "tools", enabled: false },
    ] as const)
      expect((await refusal(live.apply(control, gone))).code).toBe("RUN_STATE");
    expect(await said(session, "live")).toMatchObject({ model: null, mode: null, toggled: {} });
  });

  it("puts back what a step's controls changed when the step lets go", async () => {
    const session = await open({}, withServer());
    const live = controls(session);
    const checkpoint = live.checkpoint!();
    await live.apply({ kind: "model", model: "sonnet" });
    await live.apply({ kind: "permission-mode", mode: "plan" });
    await live.apply({ kind: "mcp-enabled", server: "tools", enabled: false });
    const restored = await checkpoint.restore();
    expect(restored.map((r) => r.kind)).toEqual(["model", "permission-mode", "mcp-enabled"]);
    expect(restored[0]!.record).toBe("model put back to default (was sonnet) as its step ended");
    const d = await live.diagnostics();
    expect([d.model, d.permissionMode]).toEqual(["default", "default"]);
    expect(await said(session, "live")).toMatchObject({ model: "default", mode: "default", toggled: { tools: true } });
    // Nothing changed since: nothing to put back.
    expect(await live.checkpoint!().restore()).toEqual([]);
  });

  it("stops the session when a step's change cannot be put back with Claude Code's confirmation", async () => {
    const session = await open({ STAND_IN_MODE_RECOVERY: "none" });
    const live = controls(session);
    const checkpoint = live.checkpoint!();
    await live.apply({ kind: "permission-mode", mode: "plan" });
    await checkpoint.restore();
    expect((await refusal(session.prompt("hello there"))).code).toBe("AGENT_TRANSPORT");
  });

  it("refuses every control once the session has ended", async () => {
    const session = await open();
    const live = controls(session);
    await session.close();
    expect((await refusal(live.diagnostics())).code).toBe("AGENT_TRANSPORT");
    expect((await refusal(live.apply({ kind: "model", model: "sonnet" }))).code).toBe("AGENT_TRANSPORT");
  });
});

describe("live diagnostics cleaning (#1144)", () => {
  it("leaves out rows it cannot use and caps what it keeps", () => {
    expect(liveCommands("nope")).toEqual([]);
    expect(liveCommands([{ name: "a", description: "‮b" }, { name: "a" }, null, { name: "" }])).toEqual([
      { name: "a", description: "b" },
    ]);
    expect(liveCommands(Array.from({ length: 300 }, (_, i) => ({ name: `c${i}` })))).toHaveLength(200);
    expect(liveContextUsage(undefined)).toBeUndefined();
    expect(liveContextUsage({ totalTokens: "x", maxTokens: 1 } as never)).toBeUndefined();
    expect(liveContextUsage({ totalTokens: 50, maxTokens: 100, categories: [] } as never)?.percentage).toBe(50);
    expect(liveMcpServers([{ name: "x", status: "weird" }], ["x", "y"])).toEqual([
      { name: "x", status: "pending" },
      { name: "y", status: "pending" },
    ]);
  });

  it("tracks background tasks from Claude Code's level signal", () => {
    const tasks = new LiveTaskSet();
    const changed = (list: unknown[]) =>
      tasks.handle({ type: "system", subtype: "background_tasks_changed", tasks: list } as never);
    changed([
      { task_id: "a", task_type: "local_bash", description: "x" },
      { task_id: "bad id", task_type: "t", description: "y" },
      { task_id: "w", task_type: "monitor", description: "z", ambient: true },
    ]);
    expect(tasks.list().map((t) => t.taskId)).toEqual(["a"]);
    tasks.handle({ type: "system", subtype: "task_notification", task_id: "a", status: "completed" } as never);
    expect(tasks.has("a")).toBe(false);
    changed(Array.from({ length: 100 }, (_, i) => ({ task_id: `t${i}`, task_type: "x", description: "" })));
    expect(tasks.list()).toHaveLength(64);
  });
});
