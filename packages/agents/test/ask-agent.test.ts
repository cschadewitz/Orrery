/**
 * Asking an agent one question on its own sign-in (`src/ask-agent/`), each route against a
 * stand-in for its agent: no account, no model and no network.
 */
import { existsSync, readFileSync } from "node:fs";
import { chmod, mkdir, mkdtemp, readdir, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { PassThrough } from "node:stream";
import { fileURLToPath } from "node:url";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { AgentSpecSchema, type AgentSpec } from "@orrery/core";
import { AgentAskFailed, openAgentAsker, type AgentAsker, type AgentAskerOptions } from "../src/ask-agent/index.js";
import { openAgentAskerWith } from "../src/ask-agent/asker.js";
import type { AskRouteSeams } from "../src/ask-agent/routes.js";
import { LocalHost, type AgentHost, type AgentProcessHandle } from "../src/index.js";
import { CONFIG_ANSWERS, configRead, VERIFIED_IMAGE } from "./codex-config-fixture.js";

const fixture = (name: string) => fileURLToPath(new URL(`./fixtures/${name}`, import.meta.url));
const SYSTEM = "You judge one thing.";
const SCHEMA = { type: "object", properties: { ok: { type: "boolean" } }, required: ["ok"] };

let dir: string;
let log: string;
const askers: AgentAsker[] = [];
beforeEach(async () => {
  dir = await mkdtemp(join(tmpdir(), "ask-agent-test-"));
  log = join(dir, "log.jsonl");
});
afterEach(async () => {
  vi.unstubAllEnvs();
  await Promise.all(askers.splice(0).map((a) => a.close()));
  await rm(dir, { recursive: true, force: true });
});

type Line = Record<string, unknown>;
const lines = (): Line[] =>
  existsSync(log)
    ? readFileSync(log, "utf8")
        .split("\n")
        .filter(Boolean)
        .map((l) => JSON.parse(l) as Line)
    : [];

async function open(agent: AgentSpec, more: Partial<AgentAskerOptions> = {}, seams?: AskRouteSeams) {
  const options = { agent, system: SYSTEM, schema: SCHEMA, ...more };
  const asker = await (seams ? openAgentAskerWith(options, seams) : openAgentAsker(options));
  askers.push(asker);
  return asker;
}

/** The code a rejected call failed with; anything but an `AgentAskFailed` fails the test. */
const codeOf = async (work: Promise<unknown>) => {
  const error = await work.then(
    () => undefined,
    (e: unknown) => e,
  );
  expect(error).toBeInstanceOf(AgentAskFailed);
  return (error as AgentAskFailed).code;
};

const acpAgent = (env: Record<string, string> = {}, more: Record<string, unknown> = {}) =>
  AgentSpecSchema.parse({
    id: "other",
    command: process.execPath,
    args: [fixture("ask-acp-stand-in.mjs")],
    env: { ASK_LOG: log, ...env },
    ...more,
  });

const running = (pid: number) => {
  try {
    process.kill(pid, 0);
    return true;
  } catch {
    return false;
  }
};

describe("asking over ACP", () => {
  it("answers each question in a new session that was already running", async () => {
    const asker = await open(acpAgent());
    expect(asker.route).toBe("acp");
    expect(asker.ownTools).toBe("present");
    expect(asker.identity).toEqual({
      version: "stand-in 1.2.3",
      model: "large",
      effort: undefined,
      account: "unknown",
    });
    expect(await asker.ask("first")).toEqual({ text: '{"ok":true}', ownTools: "present", warm: true, model: "large" });
    await asker.ready();
    expect(await asker.ask("second")).toMatchObject({ text: '{"ok":true}', warm: true });

    const prompts = lines().filter((l) => l.method === "session/prompt");
    const sent = prompts.map((l) => (l.params as { prompt: { text: string }[] }).prompt[0]!.text);
    expect(sent).toHaveLength(2);
    expect(sent[0]).toContain(SYSTEM);
    expect(sent[0]).toContain(JSON.stringify(SCHEMA));
    expect(sent[1]).toMatch(/second$/);
    expect(sent[1]).not.toContain("first");
    // One process a question, each in the asker's own empty directory.
    expect(new Set(lines().flatMap((l) => (l.pid ? [l.pid] : []))).size).toBeGreaterThanOrEqual(2);
  });

  it("says when a question met no running session", async () => {
    const asker = await open(acpAgent());
    await asker.ask("first");
    expect(await asker.ask("at once")).toMatchObject({ warm: false });
  });

  it("sends nothing when the caller's last check throws", async () => {
    const asker = await open(acpAgent());
    const beforeSend = () => {
      throw new Error("no longer allowed");
    };
    expect(await codeOf(asker.ask("held back", { beforeSend }))).toBe("agent-failed");
    expect(lines().filter((l) => l.method === "session/prompt")).toEqual([]);
    expect(await asker.ask("again")).toMatchObject({ text: '{"ok":true}' });
  });

  it.each(["tool", "permission", "read"])("drops the answer of a turn that used a tool (%s)", async (script) => {
    const asker = await open(acpAgent());
    expect(await codeOf(asker.ask(script))).toBe("used-a-tool");
    // The next question is not spoiled by it.
    expect(await asker.ask("again")).toMatchObject({ text: '{"ok":true}' });
  });

  it("asks Claude only in the mode where its tool calls come to Orrery", async () => {
    const asker = await open(acpAgent({ ASK_CLAUDE_MODES: "auto,default" }));
    await asker.ask("first");
    const sent = lines().filter((l) => l.method === "session/set_config_option" || l.method === "session/prompt");
    expect(sent[0]).toMatchObject({ params: { configId: "mode", value: "default" } });
    expect(sent.some((l) => l.method === "session/prompt")).toBe(true);
  });

  it("does not ask a Claude that cannot leave a mode where it settles its own calls", async () => {
    expect(await codeOf(open(acpAgent({ ASK_CLAUDE_MODES: "auto" })))).toBe("unsupported");
    expect(lines().filter((l) => l.method === "session/prompt")).toEqual([]);
  });

  it.each([
    ["silent", "no-answer"],
    ["cut", "truncated"],
    ["refuse", "refused"],
  ])("a turn that ends without a whole answer (%s) is %s", async (script, code) => {
    const asker = await open(acpAgent());
    expect(await codeOf(asker.ask(script))).toBe(code);
  });

  it("takes one question at a time, and a cancelled one frees it", async () => {
    const asker = await open(acpAgent());
    const stop = new AbortController();
    const first = codeOf(asker.ask("hang", { signal: stop.signal }));
    expect(await codeOf(asker.ask("me too"))).toBe("busy");
    stop.abort();
    expect(await first).toBe("cancelled");
    expect(await asker.ask("now")).toMatchObject({ text: '{"ok":true}' });
  });

  it("runs on the model it was given, and refuses one the agent does not offer", async () => {
    const asker = await open(acpAgent(), { model: "small" });
    expect(asker.identity.model).toBe("small");
    expect(await asker.ask("q")).toMatchObject({ model: "small" });
    expect(await codeOf(open(acpAgent(), { model: "huge" }))).toBe("unsupported");
    expect(await codeOf(open(acpAgent(), { effort: "high" }))).toBe("unsupported");
    // The judge lab tells these two apart by their reason.
    await expect(open(acpAgent(), { model: "huge" })).rejects.toMatchObject({
      cause: { details: { reason: "model-not-offered" } },
    });
    await expect(open(acpAgent(), { effort: "high" })).rejects.toMatchObject({
      cause: { details: { reason: "effort-not-offered" } },
    });
  });

  it("does not hand the agent Orrery's API keys, but does hand it the agent's own", async () => {
    vi.stubEnv("OPENAI_API_KEY", "daemon");
    vi.stubEnv("ANTHROPIC_AUTH_TOKEN", "daemon");
    vi.stubEnv("GEMINI_API_KEY", "daemon");
    await open(acpAgent({ GEMINI_API_KEY: "own" }));
    const env = lines().find((l) => l.env)!.env as string[];
    expect(env).toContain("GEMINI_API_KEY");
    expect(env).not.toContain("OPENAI_API_KEY");
    expect(env).not.toContain("ANTHROPIC_AUTH_TOKEN");
  });

  it("says why an agent cannot start", async () => {
    expect(await codeOf(open(acpAgent({ ASK_AUTH: "required" })))).toBe("not-signed-in");
    expect(await codeOf(open(acpAgent({}, { command: join(dir, "missing") })))).toBe("start-failed");
    expect(await codeOf(open(acpAgent({}, { hostId: "elsewhere" })))).toBe("unsupported");
    expect(await codeOf(open(acpAgent({}, { env: { KEY: { secret: "k" } } })))).toBe("unsupported");
    expect(await codeOf(open(acpAgent(), { signal: AbortSignal.abort() }))).toBe("cancelled");
    expect(await codeOf(open(acpAgent(), { account: "plan" }))).toBe("not-on-a-plan");
  });

  it("gives each question its own directory, so nothing written in one reaches the next", async () => {
    const asker = await open(acpAgent());
    expect(await codeOf(asker.ask("mark"))).toBe("used-a-tool");
    await asker.ask("again");
    const starts = () => lines().filter((l) => l.env);
    // The next one was started while the marker's session was still there, the third after it.
    await vi.waitFor(() => expect(starts()).toHaveLength(3));
    expect(new Set(starts().map((l) => l.cwd)).size).toBe(3);
    expect(starts().map((l) => l.files)).toEqual([[], [], []]);
    // Each directory goes with its session, not only when the asker closes.
    await vi.waitFor(() => expect(existsSync(starts()[0]!.cwd as string)).toBe(false), { timeout: 5_000 });
  });

  it("stops a start cancelled while it is being set up, before the agent runs", async () => {
    const scratch = join(dir, "scratch");
    await mkdir(scratch);
    vi.stubEnv("TMPDIR", scratch);
    const stop = new AbortController();
    const opening = codeOf(open(acpAgent(), { signal: stop.signal }));
    // Not aborted when it was called; its directory is still being made.
    stop.abort();
    expect(await opening).toBe("cancelled");
    await vi.waitFor(async () => expect(await readdir(scratch)).toEqual([]));
    expect(lines()).toEqual([]);
  });

  it("stops a start cancelled while the agent is starting", async () => {
    const stop = new AbortController();
    const opening = codeOf(open(acpAgent({ ASK_AUTH: "silent" }), { signal: stop.signal }));
    await vi.waitFor(() => expect(lines().some((l) => l.method === "session/new")).toBe(true));
    stop.abort();
    expect(await opening).toBe("cancelled");
    const { pid, cwd } = lines().find((l) => l.pid)! as { pid: number; cwd: string };
    await vi.waitFor(() => expect(running(pid)).toBe(false), { timeout: 5_000 });
    await vi.waitFor(() => expect(existsSync(cwd)).toBe(false));
  });

  it("leaves no process and no directory behind", async () => {
    const asker = await open(acpAgent());
    const asked = codeOf(asker.ask("hang"));
    await vi.waitFor(() => expect(lines().some((l) => l.method === "session/prompt")).toBe(true));
    await asker.close();
    expect(await asked).toBe("cancelled");
    expect(await codeOf(asker.ask("late"))).toBe("cancelled");
    expect(await codeOf(asker.ready())).toBe("cancelled");
    for (const l of lines()) {
      if (typeof l.pid === "number") expect(running(l.pid)).toBe(false);
      if (typeof l.cwd === "string") expect(existsSync(l.cwd)).toBe(false);
    }
  });
});

describe.runIf(process.platform !== "win32")("asking through the Claude Agent SDK", () => {
  /** What `claude auth status` answers for each way of being signed in, or for not being. */
  const STATUS = {
    plan: `{"loggedIn":true,"authMethod":"claude.ai","apiProvider":"firstParty"}`,
    key: `{"loggedIn":true,"authMethod":"api_key","apiProvider":"firstParty"}`,
    none: `{"loggedIn":false,"authMethod":"none","apiProvider":"firstParty"}`,
  };
  async function claude(env: Record<string, string> = {}, signedIn: keyof typeof STATUS = "plan") {
    const command = join(dir, "claude");
    await writeFile(
      command,
      `#!/bin/sh
case "$1" in
  --version) echo "2.1.357 (Claude Code)"; exit 0;;
  auth) echo '${STATUS[signedIn]}'; exit ${signedIn === "none" ? 1 : 0};;
esac
exec "${process.execPath}" "${fixture("claude-sdk-stand-in.mjs")}" "$@"
`,
    );
    await chmod(command, 0o755);
    return AgentSpecSchema.parse({
      id: "claude",
      driver: "claude-agent-sdk",
      command,
      env: { STAND_IN_LOG: log, STAND_IN_INIT_SDK: "1", ...env },
    });
  }

  it("asks a Claude with no tools, only the caller's instructions and no transcript", async () => {
    const asker = await open(await claude());
    expect(asker.route).toBe("claude-agent-sdk");
    expect(asker.ownTools).toBe("none");
    expect(asker.identity).toMatchObject({ version: "2.1.357", account: "plan" });
    expect(await asker.ask("hello there")).toEqual({
      text: "you said: hello there",
      ownTools: "none",
      warm: true,
      model: "stand-in",
    });

    const argv = lines().find((l) => l.argv)!.argv as string[];
    expect(argv).toEqual(expect.arrayContaining(["--tools=", "--setting-sources=", "--no-session-persistence"]));
    const initialize = lines()
      .map((l) => (l.in as { request?: Line } | undefined)?.request)
      .find((r) => r?.subtype === "initialize")!;
    const instructions = JSON.stringify(initialize.systemPrompt);
    expect(instructions).toContain(SYSTEM);
    expect(instructions).toContain(JSON.stringify(JSON.stringify(SCHEMA)).slice(1, -1));
    // Without a title of its own Claude Code would ask a model for one, with the question in it.
    expect(initialize.title).toBe("Orrery question");
  });

  it("reports the tokens the answer took, cached ones included", async () => {
    const asker = await open(await claude());
    expect(await asker.ask("usage")).toMatchObject({
      model: "claude-stand-in",
      usage: { inputTokens: 31_700, outputTokens: 300 },
    });
  });

  it.each([
    ["tools /etc/hostname", "used-a-tool"],
    ["limit", "usage-limit"],
    ["throttle", "usage-limit"],
    ["refuse", "refused"],
    ["fail", "agent-failed"],
    ["die", "agent-failed"],
  ])("a turn that goes wrong (%s) is %s", async (script, code) => {
    const asker = await open(await claude());
    expect(await codeOf(asker.ask(script))).toBe(code);
  });

  it("refuses a Claude Code that reports a tool or a plugin of its own", async () => {
    const tool = await open(await claude({ STAND_IN_INIT_TOOLS: '["Read"]' }));
    expect(await codeOf(tool.ask("hello"))).toBe("unsupported");
    const plugin = await open(await claude({ STAND_IN_INIT_PLUGINS: '[{"name":"new"}]' }));
    expect(await codeOf(plugin.ask("hello"))).toBe("unsupported");
  });

  it("knows an API key from a plan, and a Claude nobody signed in to", async () => {
    expect((await open(await claude({}, "key"))).identity.account).toBe("api-key");
    expect(await codeOf(open(await claude({}, "none")))).toBe("not-signed-in");
    expect(await codeOf(open(await claude({}, "key"), { account: "plan" }))).toBe("not-on-a-plan");
  });
});

describe("asking through Codex app-server", () => {
  type Msg = { id?: number; method?: string; params?: Line };
  /** Codex app-servers scripted in this process, one for each session; `turn` plays each turn. */
  function codex(
    turn: (notify: (method: string, params: Line) => void) => void,
    answers: Record<string, unknown> = {},
  ) {
    const received: Msg[] = [];
    const ends: (() => void)[] = [];
    const host = (): AgentHost => {
      const stdin = new PassThrough();
      const stdout = new PassThrough();
      const say = (m: unknown) => stdout.write(JSON.stringify(m) + "\n");
      const notify = (method: string, params: Line) => say({ method, params: { threadId: "thr_1", ...params } });
      const scripted: Record<string, () => unknown> = {
        ...CONFIG_ANSWERS,
        "config/read": () => configRead({ sandbox_mode: "read-only" }),
        initialize: () => ({
          userAgent: "orrery/0.171.0 (test)",
          codexHome: "/h/.codex",
          platformFamily: "unix",
          platformOs: "linux",
        }),
        "account/read": () => ({
          account: { type: "chatgpt", planType: "plus" },
          requiresOpenaiAuth: true,
          userId: "u",
        }),
        "model/list": () => ({
          data: [
            {
              model: "gpt-5.5",
              displayName: "GPT-5.5",
              description: "",
              hidden: false,
              supportedReasoningEfforts: ["low", "high"].map((e) => ({ reasoningEffort: e, description: "" })),
            },
          ],
          nextCursor: null,
        }),
        "thread/start": () => ({
          thread: { id: "thr_1" },
          model: "gpt-5.5",
          modelProvider: "openai",
          reasoningEffort: "high",
          approvalPolicy: "on-request",
          approvalsReviewer: "user",
          sandbox: { type: "readOnly", networkAccess: false },
          cwd: cwd(),
        }),
        "turn/start": () => {
          setTimeout(() => turn(notify), 5);
          return { turn: { id: "turn_1", status: "inProgress" } };
        },
        "turn/interrupt": () => ({}),
        "thread/unsubscribe": () => ({}),
        ...Object.fromEntries(Object.entries(answers).map(([k, v]) => [k, () => v])),
      };
      let started = "";
      const cwd = () => started;
      let buffer = "";
      stdin.on("data", (d: Buffer) => {
        buffer += d.toString();
        for (let nl = buffer.indexOf("\n"); nl !== -1; nl = buffer.indexOf("\n")) {
          const m = JSON.parse(buffer.slice(0, nl)) as Msg;
          buffer = buffer.slice(nl + 1);
          received.push(m);
          if (!m.method || m.id === undefined) continue;
          const answer = scripted[m.method];
          say(
            answer ? { id: m.id, result: answer() } : { id: m.id, error: { code: -32600, message: "unknown variant" } },
          );
        }
      });
      let exit!: (e: { code: number | null; signal: NodeJS.Signals | null }) => void;
      const handle: AgentProcessHandle = {
        get stream(): never {
          throw new Error("no ACP stream");
        },
        stdio: () => ({ stdin, stdout }),
        pid: 4242,
        exited: new Promise((r) => {
          exit = r;
          ends.push(() => (stdout.end(), r({ code: 1, signal: null })));
        }),
        stderrTail: () => "",
        kill: () => exit({ code: null, signal: "SIGTERM" }),
      };
      const local = new LocalHost({ id: "local", type: "local" }) as AgentHost;
      local.spawnAgent = async (_agent, options) => {
        started = options.cwd;
        return handle;
      };
      return local;
    };
    const sent = (method: string) => received.filter((m) => m.method === method).map((m) => m.params!);
    return { sent, ends, seams: { host, codex: VERIFIED_IMAGE } satisfies AskRouteSeams };
  }
  const agent = AgentSpecSchema.parse({ id: "codex", driver: "codex-app-server", command: process.execPath });
  const message = (text: string, more: Line = {}) => ({
    turnId: "turn_1",
    item: { type: "agentMessage", id: "m1", text, phase: "final_answer", ...more },
  });
  const completed = { turn: { id: "turn_1", status: "completed", error: null } };
  const tokens = (n: number) => ({
    totalTokens: n,
    inputTokens: n,
    cachedInputTokens: 0,
    cacheWriteInputTokens: 0,
    outputTokens: 7,
    reasoningOutputTokens: 0,
  });

  it("asks on a throwaway read-only thread and takes only the final answer", async () => {
    const c = codex((notify) => {
      notify("item/completed", message("Let me think.", { id: "m0", phase: "commentary" }));
      notify("thread/tokenUsage/updated", {
        turnId: "turn_1",
        tokenUsage: { total: tokens(40), last: tokens(40), modelContextWindow: null },
      });
      notify("item/completed", message('{"ok":true}'));
      notify("turn/completed", completed);
    });
    const asker = await open(agent, { effort: "low" }, c.seams);
    expect(asker.route).toBe("codex-app-server");
    expect(asker.ownTools).toBe("present");
    expect(asker.identity).toEqual({ version: "0.171.0", model: "gpt-5.5", effort: "low", account: "plan" });
    expect(await asker.ask("is it?")).toEqual({
      text: '{"ok":true}',
      ownTools: "present",
      warm: true,
      model: "gpt-5.5",
      usage: { inputTokens: 40, outputTokens: 7 },
    });
    expect(c.sent("thread/start")[0]).toMatchObject({
      ephemeral: true,
      baseInstructions: SYSTEM,
      sandbox: "read-only",
      config: { web_search: "disabled" },
    });
    expect(c.sent("turn/start")).toHaveLength(1);
    expect(c.sent("turn/start")[0]).toMatchObject({ outputSchema: SCHEMA, effort: "low" });
  });

  it("drops the answer of a turn that ran a command", async () => {
    const c = codex((notify) => {
      const item = {
        type: "commandExecution",
        id: "c1",
        command: "ls",
        cwd: "/",
        commandActions: [],
        status: "inProgress",
      };
      notify("item/started", { turnId: "turn_1", item });
      notify("item/completed", message('{"ok":true}'));
      notify("turn/completed", completed);
    });
    const asker = await open(agent, {}, c.seams);
    expect(await codeOf(asker.ask("is it?"))).toBe("used-a-tool");
  });

  const key = { account: { type: "apiKey" }, requiresOpenaiAuth: true, userId: "u" };
  const elsewhere = { account: { type: "amazonBedrock" }, requiresOpenaiAuth: false, userId: "u" };

  it.each([
    ["an API key", key],
    ["something it cannot name", elsewhere],
  ])("sends a plan-only question to no replacement session on %s", async (_, account) => {
    const answers: Record<string, unknown> = {};
    const c = codex((notify) => {
      notify("item/completed", message('{"ok":true}'));
      notify("turn/completed", completed);
    }, answers);
    const asker = await open(agent, { account: "plan" }, c.seams);
    await asker.ready();
    // The person signs in differently, and the waiting session ends after it was found ready.
    answers["account/read"] = account;
    c.ends[0]!();
    await vi.waitFor(async () => expect(await codeOf(asker.ready())).toBe("not-on-a-plan"));
    expect(await codeOf(asker.ask("is it?"))).toBe("not-on-a-plan");
    expect(c.ends.length).toBeGreaterThan(1);
    expect(c.sent("turn/start")).toEqual([]);
  });

  it("sends a plan-only question to no session started after the sign-in changed", async () => {
    const answers: Record<string, unknown> = {};
    const c = codex((notify) => {
      notify("item/completed", message('{"ok":true}'));
      notify("turn/completed", completed);
    }, answers);
    const asker = await open(agent, { account: "plan" }, c.seams);
    answers["account/read"] = key;
    // Asked of the session that was already on the plan; the one started behind it is not.
    expect(await asker.ask("is it?")).toMatchObject({ warm: true });
    expect(await codeOf(asker.ask("and this?"))).toBe("not-on-a-plan");
    expect(c.sent("turn/start")).toHaveLength(1);
  });

  it("says when the plan's limit is reached, and when nobody is signed in", async () => {
    const limited = codex((notify) =>
      notify("turn/completed", {
        turn: { id: "turn_1", status: "failed", error: { message: "limit", codexErrorInfo: "usageLimitExceeded" } },
      }),
    );
    const asker = await open(agent, {}, limited.seams);
    expect(await codeOf(asker.ask("is it?"))).toBe("usage-limit");
    const signedOut = codex(() => undefined, { "account/read": { account: null, requiresOpenaiAuth: true } });
    expect(await codeOf(open(agent, {}, signedOut.seams))).toBe("not-signed-in");
  });
});
