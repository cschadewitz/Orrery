/**
 * The Claude Agent SDK session driver (#1120): one streaming `query()` per session, turns that
 * settle on `result`, interrupt and close, ACP-shaped updates. Orrery's permission answers on
 * these sessions (#1122) are tested in `claude-sdk-permissions-1122.test.ts`.
 *
 * `claude` here is a stand-in (fixtures/claude-sdk-stand-in.mjs) that speaks the SDK's control
 * protocol, so no account and no model are involved.
 */
import { chmod, mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { realpathSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { OrreryError, configOptionValues } from "@orrery/core";
import {
  claudeContent,
  CLAUDE_AGENT_SDK_VERSION,
  CLAUDE_REFUSAL_SETTINGS,
  claudeModelChoices,
  claudeSdkConfigOptions,
  openClaudeSdkSession,
  sessionUpdates,
  startupTermination,
  type AgentSession,
  type ClaudeSdkSessionOptions,
  type SessionUpdateEvent,
} from "../src/index.js";
import { alive } from "./process-alive.js";

const STAND_IN = fileURLToPath(new URL("./fixtures/claude-sdk-stand-in.mjs", import.meta.url));
const SENTINEL = "SENTINEL-7c1e-cli-text";

let dir: string;
let claude: string;
const sessions: AgentSession[] = [];
beforeEach(async () => {
  dir = realpathSync(await mkdtemp(join(tmpdir(), "orrery-claude-sdk-session-")));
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
    ...extra,
  });
  sessions.push(session);
  return session;
}

function collect(session: AgentSession): SessionUpdateEvent[] {
  const events: SessionUpdateEvent[] = [];
  session.onUpdate((e) => events.push(e));
  return events;
}

async function until(check: () => boolean, ms = 5_000): Promise<void> {
  const end = Date.now() + ms;
  while (!check()) {
    if (Date.now() > end) throw new Error("condition not reached");
    await new Promise((r) => setTimeout(r, 25));
  }
}

/** The values of `key` in the stand-in's log, in order. */
async function logged(file: string, key: string): Promise<unknown[]> {
  return (await readFile(file, "utf8"))
    .split("\n")
    .filter(Boolean)
    .map((l) => JSON.parse(l) as Record<string, unknown>)
    .flatMap((l) => (key in l ? [l[key]] : []));
}

/** The stand-in's own pid, from its log. */
async function loggedPid(file: string): Promise<number> {
  const [pid] = await logged(file, "pid");
  return pid as number;
}

const texts = (events: SessionUpdateEvent[]) =>
  events.filter((e) => e.summary.kind === "agent_message_chunk").map((e) => e.summary.text);

describe.runIf(process.platform !== "win32")("Claude Agent SDK session (#1120)", () => {
  it("runs turns over one claude, with the fixed launch flags and no MCP", async () => {
    const logFile = join(dir, "log.jsonl");
    const session = await open({ STAND_IN_LOG: logFile });
    const events = collect(session);
    const first = await session.prompt("hello there");
    expect(first.stopReason).toBe("end_turn");
    const second = await session.prompt([{ type: "text", text: "hello again" }]);
    expect(second.stopReason).toBe("end_turn");
    expect(texts(events)).toEqual(["you said: hello there", "you said: hello again"]);
    expect(events.map((e) => e.summary.kind)).toContain("agent_thought_chunk");
    expect(session.configOptions.map((o) => o.id)).toEqual(["model", "effort"]);
    expect(session.promptCapabilities).toEqual({ embeddedContext: false });

    const lines = (await readFile(logFile, "utf8"))
      .trim()
      .split("\n")
      .map((l) => JSON.parse(l) as Record<string, unknown>);
    const starts = lines.filter((l) => l.argv);
    expect(starts).toHaveLength(1); // one process for every turn
    const argv = starts[0]!.argv as string[];
    expect(argv).toEqual(
      expect.arrayContaining([
        "--input-format",
        "stream-json",
        "--setting-sources=",
        "--permission-mode=default",
        "--strict-mcp-config",
        `--session-id=${session.acpSessionId}`,
      ]),
    );
    // Claude Code keeps the transcript, so the session can be resumed (#1121).
    expect(argv).not.toContain("--no-session-persistence");
    expect(starts[0]!.cwd).toBe(dir);
    const init = lines.find((l) => (l.in as { request?: { subtype?: string } })?.request?.subtype === "initialize");
    expect((init!.in as { request: Record<string, unknown> }).request).toMatchObject({
      hooks: { PreToolUse: [{ onFailure: "block" }] },
    });
  });

  it("switches Claude Code's own memory in its --settings layer and records it, only when asked (#1585)", async () => {
    const settingsOf = async (logFile: string) => {
      const argv = (await readFile(logFile, "utf8"))
        .trim()
        .split("\n")
        .map((l) => JSON.parse(l) as { argv?: string[] })
        .find((l) => l.argv)!.argv!;
      const i = argv.findIndex((a) => a === "--settings" || a.startsWith("--settings="));
      if (i < 0) return undefined;
      return JSON.parse(argv[i] === "--settings" ? argv[i + 1]! : argv[i]!.slice("--settings=".length)) as unknown;
    };
    const plain = await open({ STAND_IN_LOG: join(dir, "plain.jsonl") });
    expect(plain.ownMemory).toBeUndefined();
    // Only the setting that keeps a refused turn refused (#1135), and no memory switch.
    expect(await settingsOf(join(dir, "plain.jsonl"))).toEqual(CLAUDE_REFUSAL_SETTINGS);

    for (const mode of ["off", "on"] as const) {
      const log = join(dir, `${mode}.jsonl`);
      const session = await open({ STAND_IN_LOG: log }, { ownMemory: mode });
      expect(await settingsOf(log)).toEqual({
        ...CLAUDE_REFUSAL_SETTINGS,
        autoMemoryEnabled: mode === "on",
        env: { CLAUDE_CODE_DISABLE_AUTO_MEMORY: mode === "on" ? "0" : "1" },
      });
      expect(session.ownMemory).toEqual({
        asked: mode,
        switch: "claude-code-settings",
        sent: mode,
        effect: "unknown",
        acceptanceCoveredAdapter: true,
        agentInfo: { name: "@anthropic-ai/claude-agent-sdk", version: CLAUDE_AGENT_SDK_VERSION },
      });
    }
  });

  it("offers Claude Code's models and effort levels and applies a choice through the SDK", async () => {
    const session = await open();
    const events = collect(session);
    const [model, effort] = session.configOptions;
    expect(model).toMatchObject({ id: "model", category: "model", type: "select", currentValue: "default" });
    expect(configOptionValues(model!).map((o) => o.value)).toEqual(["default", "sonnet", "old-model"]);
    const names = configOptionValues(model!).map((o) => o.name);
    expect(names[1]).toBe("Sonnet  stand-in"); // control character taken out
    expect(configOptionValues(model!)[2]!.description!.length).toBeLessThanOrEqual(200);
    expect(effort).toMatchObject({ id: "effort", category: "thought_level", currentValue: "default" });
    expect(configOptionValues(effort!).map((o) => o.value)).toEqual([
      "default",
      "low",
      "medium",
      "high",
      "xhigh",
      "max",
    ]);

    // The engine's model selection (#187) goes through the `category: "model"` option.
    await session.setConfigOption("effort", "max");
    let options = await session.setConfigOption("model", "sonnet");
    expect(options[0]!.currentValue).toBe("sonnet");
    // max is not a sonnet effort here, so it went back to the default.
    expect(options[1]).toMatchObject({ currentValue: "default" });
    expect(configOptionValues(options[1]!).map((o) => o.value)).toEqual(["default", "low", "high"]);
    options = await session.setConfigOption("effort", "high");
    expect(options[1]!.currentValue).toBe("high");
    await session.prompt("config");
    expect(JSON.parse(texts(events).at(-1)!)).toEqual({ model: "sonnet", effort: "high" });

    // A model without effort levels has no effort option; back to default effort.
    options = await session.setConfigOption("model", "old-model");
    expect(options.map((o) => o.id)).toEqual(["model"]);
    await session.prompt("config");
    expect(JSON.parse(texts(events).at(-1)!)).toEqual({ model: "old-model", effort: null });

    await expect(session.setConfigOption("model", "opus")).rejects.toMatchObject({
      code: "AGENT_PROTOCOL",
      details: { available: ["default", "sonnet", "old-model"] },
    });
    await expect(session.setConfigOption("effort", "high")).rejects.toThrow(/no such option/);
    await expect(session.setConfigOption("model", true)).rejects.toThrow(/takes a value from its list/);
    expect(session.configOptions[0]!.currentValue).toBe("old-model");
  });

  it("keeps the options as they were when Claude Code refuses a change, with none of its text", async () => {
    const session = await open({ STAND_IN_REFUSE_CONFIG: SENTINEL });
    const failure = (await session.setConfigOption("model", "sonnet").catch((x: unknown) => x)) as OrreryError;
    expect(failure.code).toBe("AGENT_PROTOCOL");
    expect(failure.message + JSON.stringify(failure.details)).not.toContain(SENTINEL);
    expect(session.configOptions[0]!.currentValue).toBe("default");
  });

  it("undoes the effort reset when the model change is refused, and changes nothing (#1295 review)", async () => {
    const session = await open({ STAND_IN_REFUSE_SET_MODEL: "1" });
    const events = collect(session);
    await session.setConfigOption("effort", "max");
    // sonnet does not take max: the reset to default goes first, then the model is refused.
    await expect(session.setConfigOption("model", "sonnet")).rejects.toMatchObject({ code: "AGENT_PROTOCOL" });
    expect(session.configOptions.map((o) => o.currentValue)).toEqual(["default", "max"]);
    await session.prompt("config");
    expect(JSON.parse(texts(events).at(-1)!)).toEqual({ model: null, effort: "max" });
  });

  it("changes nothing when the effort reset itself is refused", async () => {
    const session = await open({ STAND_IN_FLAGS_OK: "1" });
    const events = collect(session);
    await session.setConfigOption("effort", "max");
    await expect(session.setConfigOption("model", "sonnet")).rejects.toMatchObject({ code: "AGENT_PROTOCOL" });
    expect(session.configOptions.map((o) => o.currentValue)).toEqual(["default", "max"]);
    await session.prompt("config");
    expect(JSON.parse(texts(events).at(-1)!)).toEqual({ model: null, effort: "max" });
  });

  it("stops the session when a partial change cannot be undone", async () => {
    // max (ok), the reset to default (ok), the model (refused), putting max back (refused).
    const session = await open({ STAND_IN_REFUSE_SET_MODEL: "1", STAND_IN_FLAGS_OK: "2" });
    await session.setConfigOption("effort", "max");
    const failure = (await session.setConfigOption("model", "sonnet").catch((x: unknown) => x)) as OrreryError;
    expect(failure.code).toBe("AGENT_TRANSPORT");
    expect(failure.message).toMatch(/refused to undo it; the session was stopped/);
    expect(failure.message + JSON.stringify(failure.details)).not.toContain(SENTINEL);
    await session.closed;
    await session.terminated;
    await expect(session.prompt("hello")).rejects.toThrow(/session has ended/);
  });

  it("starts no turn while a change is applied, and no change while a turn runs", async () => {
    const session = await open({ STAND_IN_CONFIG_DELAY_MS: "300" });
    const events = collect(session);
    const change = session.setConfigOption("model", "sonnet");
    await expect(session.prompt("config")).rejects.toMatchObject({ code: "RUN_STATE" });
    await change;
    await session.prompt("config");
    expect(JSON.parse(texts(events).at(-1)!)).toMatchObject({ model: "sonnet" });

    const turn = session.prompt("slow");
    await until(() => texts(events).includes("working"));
    await expect(session.setConfigOption("effort", "low")).rejects.toMatchObject({ code: "RUN_STATE" });
    await session.cancel();
    await turn;
    expect((await session.setConfigOption("effort", "low"))[1]!.currentValue).toBe("low");
  });

  it("gives claude only the environment it was handed, not the daemon's", async () => {
    process.env.ORRERY_TEST_DAEMON_ONLY = "leak";
    try {
      const session = await open({ ORRERY_TEST_AGENT_VALUE: "kept" });
      const events = collect(session);
      await session.prompt("env");
      const env = JSON.parse(texts(events)[0]!) as Record<string, string>;
      expect(env.ORRERY_TEST_AGENT_VALUE).toBe("kept");
      expect(env.ORRERY_TEST_DAEMON_ONLY).toBeUndefined();
      expect(Object.keys(env).filter((k) => k.startsWith("ANTHROPIC_"))).toEqual([]);
    } finally {
      delete process.env.ORRERY_TEST_DAEMON_ONLY;
    }
  });

  it("maps tool calls and plans; with nobody to answer, an asked call is denied", async () => {
    const session = await open();
    const events = collect(session);
    await session.prompt(`tools ${join(dir, "notes.txt")}`);
    // The read is Orrery's default allow, Bash is asked and nobody answers, Grep is never run.
    expect(JSON.parse(texts(events).at(-1)!)).toEqual({ read: "ran", bash: "deny", grep: "denied", todo: "ran" });
    const calls = events.filter((e) => e.summary.kind === "tool_call").map((e) => e.summary);
    expect(calls.map((c) => [c.title, c.toolKind])).toEqual([
      ["Read", "read"],
      ["Bash", "execute"],
      ["Grep", "search"],
      ["TodoWrite", "think"],
    ]);
    expect(calls[0]!.locations).toEqual([join(dir, "notes.txt")]);
    const updates = events.filter((e) => e.summary.kind === "tool_call_update").map((e) => e.summary);
    expect(updates.map((u) => [u.toolCallId, u.status])).toEqual([
      ["t1", "completed"],
      ["t2", "failed"],
      ["t2g", "failed"],
      ["t3", "completed"],
    ]);
    const plan = events.find((e) => e.summary.kind === "plan")!.summary;
    expect(plan.planEntries).toEqual([
      { content: "look", status: "completed", priority: "medium" },
      { content: "write", status: "in_progress", priority: "medium" },
    ]);

    // A read of a path Orrery protects is denied too.
    const guarded = await open({}, { protectedPaths: { readOnly: [], noAccess: [join(dir, "secret")] } });
    const guardedEvents = collect(guarded);
    await guarded.prompt(`tools ${join(dir, "secret", "key")}`);
    expect(JSON.parse(texts(guardedEvents).at(-1)!)).toMatchObject({ read: "denied" });

    // An ask Claude's own rules raise is answered no.
    const asker = await open();
    const askEvents = collect(asker);
    await asker.prompt("ask");
    expect(texts(askEvents).at(-1)).toBe("deny");
  });

  it("ends a turn as cancelled on cancel, a prompt signal or a timeout, and the session goes on", async () => {
    const session = await open();
    const events = collect(session);
    const turn = session.prompt("slow");
    await until(() => texts(events).includes("working"));
    await session.cancel();
    expect((await turn).stopReason).toBe("cancelled");

    const ac = new AbortController();
    const signalled = session.prompt("slow", { signal: ac.signal });
    await until(() => texts(events).filter((t) => t === "working").length === 2);
    ac.abort("stop");
    const stopped = await signalled;
    expect(stopped.stopReason).toBe("cancelled");
    expect(stopped.timedOut).toBeUndefined();

    expect(await session.prompt("slow", { timeoutMs: 200 })).toMatchObject({ stopReason: "cancelled", timedOut: true });
    expect((await session.prompt("hello")).stopReason).toBe("end_turn");
    await expect(session.prompt("hello", { signal: AbortSignal.abort() })).rejects.toMatchObject({ code: "CANCELLED" });
  });

  it("fails a turn that does not end after the interrupt and stops claude", async () => {
    const session = await open({}, { cancelGraceMs: 300 });
    const events = collect(session);
    const turn = session.prompt("wedge");
    await until(() => texts(events).includes("working"));
    await session.cancel();
    await expect(turn).rejects.toThrow(/did not end its turn within 300ms of an interrupt/);
    await session.terminated;
    await session.closed;
    await expect(session.prompt("hello")).rejects.toThrow(/session has ended/);
  });

  it("refuses a second turn while one runs", async () => {
    const session = await open();
    const events = collect(session);
    const turn = session.prompt("slow");
    await until(() => texts(events).includes("working"));
    await expect(session.prompt("hello")).rejects.toMatchObject({ code: "RUN_STATE" });
    await session.cancel();
    await turn;
  });

  it("maps result errors without any CLI text, and max turns to max_turn_requests", async () => {
    const session = await open();
    const failure = (await session.prompt(`fail ${SENTINEL}`).catch((x: unknown) => x)) as OrreryError;
    expect(failure).toBeInstanceOf(OrreryError);
    expect(failure.code).toBe("AGENT_PROTOCOL");
    expect(failure.message + JSON.stringify(failure.details)).not.toContain(SENTINEL);
    expect((await session.prompt("maxturns")).stopReason).toBe("max_turn_requests");
  });

  it("fails the turn when claude exits during it, and ends the session", async () => {
    const session = await open();
    const failure = (await session.prompt("die").catch((x: unknown) => x)) as OrreryError;
    expect(failure.code).toBe("AGENT_TRANSPORT");
    await session.closed;
    await session.terminated;
  });

  it("close stops claude and leaves what it started running (#1951)", async () => {
    const session = await open();
    const events = collect(session);
    await session.prompt("grandchild");
    const pid = Number(texts(events)[0]);
    try {
      expect(alive(pid)).toBe(true);
      await session.close();
      // Claude Code's exit was observed; the command it started in its group was not touched.
      await session.terminated;
      expect(alive(pid)).toBe(true);
    } finally {
      process.kill(pid, "SIGKILL");
    }
  });

  it("stops the whole process group when a turn does not end after the interrupt (#1951)", async () => {
    const session = await open({}, { cancelGraceMs: 300 });
    const events = collect(session);
    await session.prompt("grandchild");
    const pid = Number(texts(events)[0]);
    expect(alive(pid)).toBe(true);
    const turn = session.prompt("wedge");
    await until(() => texts(events).includes("working"));
    await session.cancel();
    await expect(turn).rejects.toThrow(/did not end its turn within 300ms of an interrupt/);
    await session.closed;
    await until(() => !alive(pid));
  });

  it("stops the whole process group when claude fails, exiting with an error (#1951)", async () => {
    const session = await open();
    const events = collect(session);
    await session.prompt("grandchild");
    const pid = Number(texts(events)[0]);
    expect(alive(pid)).toBe(true);
    await expect(session.prompt("die")).rejects.toThrow(/session failed/);
    await session.closed;
    await until(() => !alive(pid));
  });

  it("stops the whole process group when the stream ends under a running turn (#1951)", async () => {
    const session = await open();
    const events = collect(session);
    await session.prompt("grandchild");
    const pid = Number(texts(events)[0]);
    try {
      expect(alive(pid)).toBe(true);
      // A clean exit mid-turn: the stream ends without a result and without an error, which is a
      // dead session, not a close.
      const failure = (await session.prompt("eof").catch((x: unknown) => x)) as OrreryError;
      expect(failure.code).toBe("AGENT_TRANSPORT");
      await session.closed;
      await until(() => !alive(pid));
    } finally {
      // Cleanup must not throw: it would replace the failure it runs after.
      try {
        process.kill(pid, "SIGKILL");
      } catch {
        // Already gone.
      }
    }
  });

  it("sends SIGTERM to a claude that outlives the end of its input, and SIGKILL if it stays", async () => {
    const logFile = join(dir, "log.jsonl");
    const session = await open({ STAND_IN_STUBBORN: "1", STAND_IN_LOG: logFile }, { exitGraceMs: 300 });
    const events = collect(session);
    await session.prompt("grandchild");
    const descendant = Number(texts(events)[0]);
    const claudePid = await loggedPid(logFile);
    try {
      const started = Date.now();
      await session.close();
      await session.terminated;
      expect(Date.now() - started).toBeLessThan(5_000);
      // It ignored the SIGTERM, so only the SIGKILL that followed stopped it; nothing else was.
      expect(await logged(logFile, "sigterm")).toEqual([claudePid]);
      expect(alive(claudePid)).toBe(false);
      expect(alive(descendant)).toBe(true);
    } finally {
      process.kill(descendant, "SIGKILL");
    }
  });

  it("stops a claude that exits on SIGTERM with that, and leaves what it started", async () => {
    const logFile = join(dir, "log.jsonl");
    const session = await open({ STAND_IN_STUBBORN: "term", STAND_IN_LOG: logFile }, { exitGraceMs: 300 });
    const events = collect(session);
    await session.prompt("grandchild");
    const descendant = Number(texts(events)[0]);
    const claudePid = await loggedPid(logFile);
    try {
      await session.close();
      await session.terminated;
      expect(await logged(logFile, "sigterm")).toEqual([claudePid]);
      expect(alive(claudePid)).toBe(false);
      expect(alive(descendant)).toBe(true);
    } finally {
      process.kill(descendant, "SIGKILL");
    }
  });

  it("refuses an SSH host from a Windows computer before starting anything (#1803)", async () => {
    const platform = Object.getOwnPropertyDescriptor(process, "platform")!;
    let started = 0;
    const count = () => {
      started++;
      throw new Error("started");
    };
    Object.defineProperty(process, "platform", { value: "win32" });
    try {
      await expect(
        open({}, { remote: { hostId: "build-box", spawn: count, stop: count, leaveOnEnd: count } }),
      ).rejects.toThrow(/ssh host build-box, which Orrery does not support yet from a Windows computer/);
    } finally {
      Object.defineProperty(process, "platform", platform);
    }
    expect(started).toBe(0);
  });

  it("fails the open, with nothing left running, when claude does not start a session", async () => {
    const silent = (await open({ STAND_IN_STARTUP: "silent" }, { startupTimeoutMs: 300 }).catch(
      (x: unknown) => x,
    )) as OrreryError;
    expect(silent.code).toBe("AGENT_TRANSPORT");
    expect(silent.message).toMatch(/did not answer in time/);
    await startupTermination(silent);

    const exits = (await open({ STAND_IN_STARTUP: "exit" }).catch((x: unknown) => x)) as OrreryError;
    expect(exits.message).toMatch(/exited before it answered|refused to start a session/);
    await startupTermination(exits);

    const old = (await open({ STAND_IN_STARTUP: "old" }).catch((x: unknown) => x)) as OrreryError;
    expect(old.message).toMatch(/refused to start a session/);
    expect(old.message + JSON.stringify(old.details)).not.toMatch(/onFailure/);
    await startupTermination(old);

    const ac = new AbortController();
    const opening = open({ STAND_IN_STARTUP: "silent" }, { signal: ac.signal });
    setTimeout(() => ac.abort(), 100);
    await expect(opening).rejects.toMatchObject({ code: "CANCELLED" });
    await expect(open({}, { signal: AbortSignal.abort() })).rejects.toMatchObject({ code: "CANCELLED" });
  });
});

describe("prompt content and update mapping (#1120)", () => {
  it("turns Orrery prompt blocks into Claude content and refuses what it cannot carry", () => {
    expect(claudeContent("hi")).toEqual([{ type: "text", text: "hi" }]);
    expect(
      claudeContent([
        { type: "text", text: "a" },
        { type: "image", mimeType: "image/png", data: "AAAA" },
        { type: "resource_link", name: "spec", uri: "file:///w/spec.md" },
      ]),
    ).toEqual([
      { type: "text", text: "a" },
      { type: "image", source: { type: "base64", media_type: "image/png", data: "AAAA" } },
      { type: "text", text: "[spec](file:///w/spec.md)" },
    ]);
    expect(() => claudeContent([{ type: "image", mimeType: "image/tiff", data: "" }])).toThrow(/image\/tiff/);
    expect(() => claudeContent([{ type: "resource", resource: { uri: "file:///x", text: "x" } }])).toThrow(
      /resource block/,
    );
  });

  it("hands over a picture a tool returned beside an update that only notes it (#2536)", async () => {
    const data = Buffer.from("a picture, told apart by nothing here").toString("base64");
    const session = await open();
    const events = collect(session);
    await session.prompt(`picture ${data}`);
    const done = events.find((e) => e.summary.kind === "tool_call_update")!;
    expect(done.media).toEqual([{ data, mediaType: "image/png" }]);
    expect(done.summary.result!.text).toContain("the picture");
    expect(done.summary.result!.text).toContain("[image]");
    expect(JSON.stringify(events.map((e) => e.summary))).not.toContain(data);
  });

  it("reports a tool result only for a tool call it saw", () => {
    const tools = new Map<string, string>();
    const stray = sessionUpdates(
      {
        type: "user",
        parent_tool_use_id: null,
        session_id: "s",
        message: { role: "user", content: [{ type: "tool_result", tool_use_id: "nope", content: "x" }] },
      } as never,
      tools,
    );
    expect(stray).toEqual([]);
  });
});

describe("model choices (#1120)", () => {
  it("leaves out rows it cannot offer and caps what it shows", () => {
    const choices = claudeModelChoices([
      { value: "a", displayName: "A", supportsEffort: true, supportedEffortLevels: ["high", "turbo"] },
      { value: "", displayName: "empty" },
      { value: "x".repeat(200) },
      { value: "../../etc", displayName: "path" },
      null,
      "sonnet",
      { value: "b", displayName: "‮evil", description: 7 },
    ]);
    expect(choices).toEqual([
      { value: "a", name: "A", efforts: ["high"] },
      { value: "b", name: "evil", efforts: [] },
    ]);
    expect(claudeModelChoices(undefined)).toEqual([]);
    expect(claudeSdkConfigOptions([], undefined, "default")).toEqual([]);
  });
});
