/**
 * The Codex app-server session driver (#1157) against a scripted app-server: what opens and
 * what is refused (reviewer, approval policy, working directory, login, version, host, policy
 * given), how a turn's items become ACP updates and its end a stop reason, cancel, asks
 * declined until #1159, config options, close, and the host handle's one-reader rule.
 */
import { mkdtempSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { PassThrough } from "node:stream";
import { describe, expect, it, vi } from "vitest";
import type * as acp from "@agentclientprotocol/sdk";
import {
  AgentSpecSchema,
  OrreryError as OrreryErrorClass,
  silentLogger,
  type ElicitationAnswer,
  type OrreryError,
} from "@orrery/core";
import {
  codexItemUpdate,
  codexListedModels,
  codexLiveHooks,
  codexLiveMcpServers,
  codexPlanUpdate,
  codexStopReason,
  commandGrantable,
  commandStepAuthority,
  LocalHost,
  openCodexAppServerSession,
  startupTermination,
  stripShellPrefix,
  wrapAgentProcess,
  type AgentHost,
  type AgentProcessHandle,
  type PermissionInvocation,
  type SessionUpdateEvent,
} from "../src/index.js";
import type { TrustedCommandGrant, TurnContext } from "../src/session.js";
import type { LocalMcpServer } from "../src/mcp-relay.js";
import type { PermissionRuleRecord } from "../src/permissions.js";
import {
  CONFIG_ANSWERS,
  configRead,
  NO_HOOKS,
  WRITE_SANDBOX,
  PINNED_IMAGE,
  VERIFIED_IMAGE,
  HOOKED_CONFIG_ANSWERS,
  HOOK_COMMAND,
  ORRERY_HOOK_LISTED,
} from "./codex-config-fixture.js";

const CWD = process.cwd();
const INIT = {
  userAgent: "orrery/0.180.0 (test)",
  codexHome: "/h/.codex",
  platformFamily: "unix",
  platformOs: "linux",
};
const MODELS = {
  data: [
    {
      model: "gpt-5.5",
      displayName: "GPT-5.5",
      description: "d",
      hidden: false,
      supportedReasoningEfforts: [
        { reasoningEffort: "low", description: "" },
        { reasoningEffort: "high", description: "" },
      ],
    },
    { model: "gpt-5", displayName: "GPT-5", description: "", hidden: false, supportedReasoningEfforts: [] },
    { model: "secret", displayName: "S", description: "", hidden: true, supportedReasoningEfforts: [] },
  ],
  nextCursor: null,
};

type Msg = { id?: number | string; method?: string; params?: Record<string, unknown>; result?: unknown };
type Responder = (msg: Msg, peer: Peer) => unknown;

interface Peer {
  received: Msg[];
  say(message: unknown): void;
  notify(method: string, params: Record<string, unknown>): void;
}

/** A host whose one agent is a scripted app-server answering by method. */
function scriptedHost(answers: Record<string, Responder>) {
  const stdin = new PassThrough();
  const stdout = new PassThrough();
  const received: Msg[] = [];
  const peer: Peer = {
    received,
    say: (m) => stdout.write(JSON.stringify(m) + "\n"),
    notify: (method, params) => peer.say({ method, params }),
  };
  let buffer = "";
  stdin.on("data", (d: Buffer) => {
    buffer += d.toString();
    for (let nl = buffer.indexOf("\n"); nl !== -1; nl = buffer.indexOf("\n")) {
      const msg = JSON.parse(buffer.slice(0, nl)) as Msg;
      buffer = buffer.slice(nl + 1);
      received.push(msg);
      if (msg.method && msg.id !== undefined) {
        const answer = answers[msg.method];
        if (!answer) peer.say({ id: msg.id, error: { code: -32600, message: `unknown variant \`${msg.method}\`` } });
        else {
          const result = answer(msg, peer);
          if (result !== NO_ANSWER) peer.say({ id: msg.id, result });
        }
      }
    }
  });
  let exit!: (e: { code: number | null; signal: NodeJS.Signals | null }) => void;
  const exited = new Promise<{ code: number | null; signal: NodeJS.Signals | null }>((r) => (exit = r));
  const kill = vi.fn(() => exit({ code: null, signal: "SIGTERM" }));
  const handle: AgentProcessHandle = {
    get stream(): never {
      throw new Error("no ACP stream");
    },
    stdio: () => ({ stdin, stdout }),
    pid: 4242,
    exited,
    stderrTail: () => "",
    kill,
  };
  const spawnAgent = vi.fn(async (_spec: unknown) => handle);
  const host = new LocalHost({ id: "local", type: "local" }) as AgentHost;
  host.spawnAgent = spawnAgent;
  return { host, peer, spawnAgent, kill, exit, stdout, handle };
}

const NO_ANSWER = Symbol("no answer");
const settle = () => new Promise((r) => setTimeout(r, 20));

const THREAD = (over: Record<string, unknown> = {}) => ({
  thread: { id: "thr_1" },
  model: "gpt-5.5",
  modelProvider: "openai",
  serviceTier: null,
  disabledPluginIds: [],
  cwd: CWD,
  instructionSources: [],
  approvalPolicy: "on-request",
  approvalsReviewer: "user",
  sandbox: WRITE_SANDBOX,
  reasoningEffort: "low",
  ...over,
});

const BASE: Record<string, Responder> = {
  initialize: () => INIT,
  ...CONFIG_ANSWERS,
  "account/read": () => ({ account: { type: "apiKey" }, userId: null, requiresOpenaiAuth: true }),
  "thread/start": () => THREAD(),
  "model/list": () => MODELS,
  "thread/unsubscribe": () => ({ status: "unsubscribed" }),
};

/** Codex's `request_user_input` call (#1170). */
const QUESTION = (over: Record<string, unknown> = {}, question: Record<string, unknown> = {}) => ({
  threadId: "thr_1",
  turnId: "turn_1",
  itemId: "call_q",
  questions: [
    {
      id: "colour",
      header: "Colour",
      question: "Which colour?",
      isOther: true,
      isSecret: false,
      options: [
        { label: "Red", description: "warm" },
        { label: "Blue", description: "cool" },
      ],
      ...question,
    },
  ],
  isBlocking: true,
  autoResolutionMs: null,
  ...over,
});

const agent = (more: Record<string, unknown> = {}) =>
  AgentSpecSchema.parse({ id: "codex", command: process.execPath, driver: "codex-app-server", ...more });

const open = (host: AgentHost, more: Partial<Parameters<typeof openCodexAppServerSession>[0]> = {}) =>
  openCodexAppServerSession({
    host,
    agent: agent(),
    cwd: CWD,
    thread: { approvalPolicy: "on-request", sandbox: "workspace-write" },
    logger: silentLogger,
    ...VERIFIED_IMAGE,
    ...more,
  });

describe("token usage (#345)", () => {
  const TOTAL = {
    totalTokens: 1050,
    inputTokens: 1000,
    cachedInputTokens: 800,
    cacheWriteInputTokens: 100,
    outputTokens: 50,
    reasoningOutputTokens: 20,
  };
  const used = (peer: Peer, times: number) =>
    peer.notify("thread/tokenUsage/updated", {
      threadId: "thr_1",
      turnId: "turn_1",
      tokenUsage: {
        total: Object.fromEntries(Object.entries(TOTAL).map(([k, n]) => [k, n * times])),
        last: TOTAL,
        modelContextWindow: times === 1 ? 272_000 : null,
      },
    });
  const run = async (play: (peer: Peer) => void, status = "completed") => {
    const s = scriptedHost({
      ...BASE,
      "turn/start": (_msg, peer) => {
        setImmediate(() => {
          play(peer);
          const error = status === "failed" ? { message: "no", codexErrorInfo: null, additionalDetails: null } : null;
          peer.notify("turn/completed", { threadId: "thr_1", turn: { id: "turn_1", status, error } });
        });
        return { turn: { id: "turn_1", status: "inProgress" } };
      },
    });
    const session = await open(s.host);
    const said: unknown[] = [];
    session.onUpdate((e) => said.push(e.summary));
    await session.prompt("go").catch(() => undefined);
    await session.close();
    return said;
  };

  it("logs the thread's running totals once a turn, however many model calls it made", async () => {
    expect(await run((peer) => (used(peer, 1), used(peer, 2)))).toEqual([
      {
        kind: "usage_update",
        // Codex did not say how large the context window is.
        text: "1,050 context tokens used",
        tokens: { input: 2000, cachedInput: 1600, cacheWrite: 200, output: 100 },
      },
    ]);
    expect(await run((peer) => used(peer, 1))).toMatchObject([{ text: "1,050 of 272,000 context tokens used" }]);
  });

  it("keeps what a failed turn used, and says nothing for a turn that reported none", async () => {
    expect(await run((peer) => used(peer, 1), "failed")).toMatchObject([{ tokens: { input: 1000, output: 50 } }]);
    expect(await run(() => undefined)).toEqual([]);
  });

  it("says the totals leave work out once Codex started a subagent", async () => {
    const said = await run((peer) => {
      peer.notify("item/completed", {
        threadId: "thr_1",
        turnId: "turn_1",
        item: { type: "subAgentActivity", id: "i1", kind: "started", agentThreadId: "thr_2", agentPath: "/root/a" },
      });
      used(peer, 1);
    });
    expect(said).toMatchObject([{ tokens: { input: 1000, partial: true } }]);
  });
});

describe("account and usage limits (#1164)", () => {
  const CHATGPT = (userId = "user-1") => ({
    account: { type: "chatgpt", email: "someone@example.com", planType: "pro", workspaceName: null },
    userId,
    requiresOpenaiAuth: true,
  });
  const SNAPSHOT = {
    limitId: "codex",
    limitName: null,
    primary: { usedPercent: 42, windowDurationMins: 300, resetsAt: 1_795_000_000 },
    secondary: null,
    credits: null,
    planType: "pro",
    rateLimitReachedType: null,
  };
  /** A Codex whose turns end as `end`, after playing `play`. */
  const turns = (end: (peer: Peer, turnId: string) => void, more: Record<string, Responder> = {}) => {
    let n = 0;
    return {
      ...BASE,
      ...more,
      "turn/start": (_msg: Msg, peer: Peer) => {
        const turnId = `turn_${++n}`;
        setImmediate(() => end(peer, turnId));
        return { turn: { id: turnId, status: "inProgress" } };
      },
    };
  };
  const completed = (peer: Peer, turnId: string) =>
    peer.notify("turn/completed", { threadId: "thr_1", turn: { id: turnId, status: "completed", error: null } });

  it("reports the account at open, and reads a ChatGPT login's usage limits in the background", async () => {
    const accounts: unknown[] = [];
    const limits: unknown[] = [];
    const s = scriptedHost({
      ...BASE,
      "account/read": () => CHATGPT(),
      "account/rateLimits/read": () => ({ rateLimits: SNAPSHOT, rateLimitsByLimitId: null }),
    });
    const session = await open(s.host, { onAccount: (a) => accounts.push(a), onRateLimits: (l) => limits.push(l) });
    expect(accounts).toEqual([{ kind: "chatgpt", planType: "pro" }]);
    await vi.waitFor(() => expect(limits).toHaveLength(1));
    expect(limits[0]).toEqual({
      limitId: "codex",
      limitName: null,
      primary: { usedPercent: 42, windowDurationMins: 300, resetsAt: 1_795_000_000 },
      secondary: null,
      planType: "pro",
      rateLimitReachedType: null,
    });
    expect(s.peer.received.find((m) => m.method === "account/rateLimits/read")?.params).toEqual({
      excludeResetCreditDetails: true,
    });
    await session.close();
    // an API-key login has no usage limits to read
    const k = scriptedHost(BASE);
    await (await open(k.host)).close();
    expect(k.peer.received.some((m) => m.method === "account/rateLimits/read")).toBe(false);
  });

  it("names the window and its reset time when a turn ends on the usage limit", async () => {
    const limits: unknown[] = [];
    const s = scriptedHost(
      turns((peer, turnId) => {
        peer.notify("account/rateLimits/updated", {
          rateLimits: { ...SNAPSHOT, primary: { usedPercent: 100, windowDurationMins: 300, resetsAt: 1_795_000_000 } },
        });
        peer.notify("turn/completed", {
          threadId: "thr_1",
          turn: {
            id: turnId,
            status: "failed",
            error: {
              message: "You've hit your usage limit.",
              codexErrorInfo: "usageLimitExceeded",
              additionalDetails: null,
            },
          },
        });
      }),
    );
    const session = await open(s.host, { onRateLimits: (l) => limits.push(l) });
    const error = (await session.prompt("go").catch((e: unknown) => e)) as OrreryError;
    expect(error.message).toContain(
      `the usage limit of its login is reached: the 5-hour window is 100% used and resets at ${new Date(1_795_000_000_000).toISOString()}`,
    );
    expect(error.details).toMatchObject({ reason: "codex-usage-limit" });
    expect(limits).toHaveLength(1);
    // the session goes on: the next turn runs once the limit allows
    await session.close();
  });

  it("refuses new turns while Codex reports the user signed out, and takes them again once signed in", async () => {
    let account: unknown = { account: { type: "apiKey" }, userId: null, requiresOpenaiAuth: true };
    const accounts: unknown[] = [];
    const s = scriptedHost(turns(completed, { "account/read": () => account }));
    const session = await open(s.host, { onAccount: (a) => accounts.push(a) });
    account = { account: null, userId: null, requiresOpenaiAuth: true };
    s.peer.notify("account/updated", { authMode: null, planType: null, reason: null });
    await vi.waitFor(() => expect(accounts).toHaveLength(2));
    const error = (await session.prompt("go").catch((e: unknown) => e)) as OrreryError;
    expect(error.code).toBe("NOT_SUPPORTED");
    expect(error.message).toContain("Codex is no longer signed in. Run `codex login`");
    expect(s.peer.received.some((m) => m.method === "turn/start")).toBe(false);
    account = { account: { type: "apiKey" }, userId: null, requiresOpenaiAuth: true };
    s.peer.notify("account/updated", { authMode: "apikey", planType: null, reason: null });
    await vi.waitFor(() => expect(accounts).toHaveLength(3));
    await expect(session.prompt("again")).resolves.toMatchObject({ stopReason: "end_turn" });
    await session.close();
  });

  it("refuses new turns once Codex reports another account than the session started on", async () => {
    let account: unknown = CHATGPT("user-1");
    const accounts: unknown[] = [];
    const s = scriptedHost(
      turns(completed, {
        "account/read": () => account,
        "account/rateLimits/read": () => ({ rateLimits: SNAPSHOT }),
      }),
    );
    const session = await open(s.host, { onAccount: (a) => accounts.push(a) });
    account = CHATGPT("user-2");
    s.peer.notify("account/updated", { authMode: "chatgpt", planType: "pro", reason: null });
    await vi.waitFor(() => expect(accounts).toHaveLength(2));
    await expect(session.prompt("go")).rejects.toMatchObject({
      code: "NOT_SUPPORTED",
      details: { reason: "codex-account-switched" },
    });
    await session.close();
  });

  it("ends the session on a malformed usage-limit update or account update", async () => {
    for (const [method, params] of [
      ["account/rateLimits/updated", { rateLimits: { primary: { usedPercent: "full" } } }],
      ["account/updated", { authMode: 1, planType: null, reason: null }],
    ] as const) {
      const s = scriptedHost(BASE);
      const session = await open(s.host);
      s.peer.notify(method, params);
      await vi.waitFor(() => expect(s.kill).toHaveBeenCalled());
      await expect(session.prompt("go")).rejects.toMatchObject({ code: "AGENT_PROTOCOL" });
    }
  });

  const failedOnLimit = (peer: Peer, turnId: string) =>
    peer.notify("turn/completed", {
      threadId: "thr_1",
      turn: {
        id: turnId,
        status: "failed",
        error: { message: "limit", codexErrorInfo: "usageLimitExceeded", additionalDetails: null },
      },
    });
  const window = (usedPercent: number, windowDurationMins = 300) => ({
    usedPercent,
    windowDurationMins,
    resetsAt: 1_795_000_000,
  });

  it("keeps each limit bucket apart, and names no window when two buckets are at their limit", async () => {
    const limits: ({ limitId: string | null } | null)[] = [];
    let both = false;
    const s = scriptedHost(
      turns(
        (peer, turnId) => {
          peer.notify("account/rateLimits/updated", {
            rateLimits: { ...SNAPSHOT, limitId: "codex", primary: window(100) },
          });
          if (both)
            peer.notify("account/rateLimits/updated", {
              rateLimits: { ...SNAPSHOT, limitId: "codex_other", primary: window(100, 60) },
            });
          failedOnLimit(peer, turnId);
        },
        {
          "account/read": () => CHATGPT(),
          "account/rateLimits/read": () => ({
            rateLimits: SNAPSHOT,
            rateLimitsByLimitId: {
              codex: SNAPSHOT,
              codex_other: { ...SNAPSHOT, limitId: "codex_other", primary: window(7, 60) },
            },
          }),
        },
      ),
    );
    const session = await open(s.host, { onRateLimits: (l) => limits.push(l) });
    await vi.waitFor(() => expect(limits.map((l) => l?.limitId)).toEqual(["codex", "codex_other"]));
    // one bucket at its limit during the turn names its window
    const one = (await session.prompt("go").catch((e: unknown) => e)) as OrreryError;
    expect(one.message).toContain("the 5-hour window is 100% used");
    // the other bucket's update does not overwrite the first: the evidence now names two windows
    both = true;
    const two = (await session.prompt("again").catch((e: unknown) => e)) as OrreryError;
    expect(two.message).toContain("Codex reported no single window at its limit for this turn");
    expect(two.details).toMatchObject({ reason: "codex-usage-limit", window: null });
    expect(limits.filter((l) => l?.limitId === "codex_other").at(-1)).toMatchObject({ primary: window(100, 60) });
    await session.close();
  });

  it("names no window from before the turn", async () => {
    const limits: unknown[] = [];
    const s = scriptedHost(
      turns(failedOnLimit, {
        "account/read": () => CHATGPT(),
        "account/rateLimits/read": () => ({ rateLimits: { ...SNAPSHOT, primary: window(100) } }),
      }),
    );
    const session = await open(s.host, { onRateLimits: (l) => limits.push(l) });
    await vi.waitFor(() => expect(limits).toHaveLength(1));
    const error = (await session.prompt("go").catch((e: unknown) => e)) as OrreryError;
    expect(error.message).toContain("Codex reported no single window at its limit for this turn");
    await session.close();
  });

  it("never lets a usage-limit read overwrite an update Codex sent after it began", async () => {
    const limits: ({ primary: unknown } | null)[] = [];
    let readId: unknown;
    const s = scriptedHost({
      ...BASE,
      "account/read": () => CHATGPT(),
      "account/rateLimits/read": (msg) => ((readId = msg.id), NO_ANSWER),
    });
    const session = await open(s.host, { onRateLimits: (l) => limits.push(l) });
    await vi.waitFor(() => expect(readId).toBeDefined());
    s.peer.notify("account/rateLimits/updated", { rateLimits: { ...SNAPSHOT, primary: window(90) } });
    await vi.waitFor(() => expect(limits).toHaveLength(1));
    // the read answers late, with what Codex knew before its update
    s.peer.say({ id: readId as number, result: { rateLimits: { ...SNAPSHOT, primary: window(10) } } });
    await settle();
    expect(limits).toEqual([expect.objectContaining({ primary: window(90) })]);
    await session.close();
  });

  it("holds new turns while the account is read again, and runs them once it is the same", async () => {
    let held: Msg | undefined;
    let reads = 0;
    const s = scriptedHost(
      turns(completed, {
        "account/read": (msg) => (++reads === 1 ? CHATGPT() : ((held = msg), NO_ANSWER)),
      }),
    );
    const session = await open(s.host);
    s.peer.notify("account/updated", { authMode: "chatgpt", planType: "pro", reason: null });
    await vi.waitFor(() => expect(held).toBeDefined());
    const turn = session.prompt("go");
    await settle();
    expect(s.peer.received.some((m) => m.method === "turn/start")).toBe(false);
    s.peer.say({ id: held!.id as number, result: CHATGPT() });
    await expect(turn).resolves.toMatchObject({ stopReason: "end_turn" });
    await session.close();
  });

  it("ends a turn held on an account re-read when it is cancelled or its deadline passes, sending no turn/start", async () => {
    const held: Msg[] = [];
    let reads = 0;
    const s = scriptedHost(
      turns(completed, {
        "account/read": (msg) => (++reads === 1 ? CHATGPT() : (held.push(msg), NO_ANSWER)),
      }),
    );
    const session = await open(s.host, { cancelGraceMs: 20 });
    s.peer.notify("account/updated", { authMode: "chatgpt", planType: "pro", reason: null });
    await vi.waitFor(() => expect(held).toHaveLength(1));
    const abort = new AbortController();
    const cancelled = session.prompt("go", { signal: abort.signal });
    await settle();
    abort.abort("stop");
    await expect(cancelled).resolves.toMatchObject({ stopReason: "cancelled" });
    await expect(session.prompt("late", { timeoutMs: 30 })).resolves.toMatchObject({
      stopReason: "cancelled",
      timedOut: true,
    });
    // past the cancel grace: the session was not stopped, and the held re-read still decides
    await new Promise((r) => setTimeout(r, 60));
    expect(s.peer.received.some((m) => m.method === "turn/start")).toBe(false);
    expect(s.kill).not.toHaveBeenCalled();
    s.peer.say({ id: held[0]!.id as number, result: CHATGPT() });
    await expect(session.prompt("now")).resolves.toMatchObject({ stopReason: "end_turn" });
    expect(s.peer.received.filter((m) => m.method === "turn/start")).toHaveLength(1);
    await session.close();
  });

  it("drops a usage-limit read begun before the account was read again, unread, and reads anew", async () => {
    const limits: unknown[] = [];
    const reads: Msg[] = [];
    const s = scriptedHost({
      ...BASE,
      "account/read": () => CHATGPT(),
      "account/rateLimits/read": (msg) => (reads.push(msg), NO_ANSWER),
    });
    const session = await open(s.host, { onRateLimits: (l) => limits.push(l) });
    await vi.waitFor(() => expect(reads).toHaveLength(1));
    s.peer.notify("account/updated", { authMode: "chatgpt", planType: "pro", reason: null });
    // the same account: its usage limits are read anew
    await vi.waitFor(() => expect(reads).toHaveLength(2));
    // the first read answers late, malformed: dropped before it is even checked
    s.peer.say({ id: reads[0]!.id as number, result: { rateLimits: { primary: { usedPercent: "full" } } } });
    await settle();
    expect(limits).toEqual([]);
    expect(s.kill).not.toHaveBeenCalled();
    s.peer.say({ id: reads[1]!.id as number, result: { rateLimits: { ...SNAPSHOT, primary: window(30) } } });
    await vi.waitFor(() => expect(limits).toEqual([expect.objectContaining({ primary: window(30) })]));
    await session.close();
  });

  it("reports no usage while the account is being read again or is refused, and withdraws what it reported", async () => {
    const limits: unknown[] = [];
    let account: unknown = CHATGPT("user-1");
    let hold = false;
    let held: Msg | undefined;
    const s = scriptedHost({
      ...BASE,
      "account/read": (msg) => (hold ? ((hold = false), (held = msg), NO_ANSWER) : account),
      "account/rateLimits/read": () => ({ rateLimits: SNAPSHOT }),
    });
    const session = await open(s.host, { onRateLimits: (l) => limits.push(l) });
    await vi.waitFor(() => expect(limits).toHaveLength(1));
    // pending: what was reported is withdrawn, and updates are not reported
    hold = true;
    s.peer.notify("account/updated", { authMode: "chatgpt", planType: "pro", reason: null });
    await vi.waitFor(() => expect(held).toBeTruthy());
    s.peer.notify("account/rateLimits/updated", { rateLimits: { ...SNAPSHOT, primary: window(77) } });
    await settle();
    expect(limits).toEqual([expect.objectContaining({ primary: SNAPSHOT.primary }), null]);
    // refused: another account's usage is never reported on this session
    account = CHATGPT("user-2");
    s.peer.say({ id: held!.id as number, result: account });
    await expect(session.prompt("go")).rejects.toMatchObject({ details: { reason: "codex-account-switched" } });
    s.peer.notify("account/rateLimits/updated", { rateLimits: { ...SNAPSHOT, primary: window(88) } });
    await settle();
    expect(limits).toHaveLength(2);
    await session.close();
  });

  it("drops the refresh one account check scheduled once another account update came in", async () => {
    const limits: unknown[] = [];
    const reads: Msg[] = [];
    const accountReads: Msg[] = [];
    const s = scriptedHost({
      ...BASE,
      "account/read": (msg) => (accountReads.push(msg), accountReads.length === 3 ? NO_ANSWER : CHATGPT()),
      "account/rateLimits/read": (msg) => (reads.push(msg), NO_ANSWER),
    });
    const session = await open(s.host, { onRateLimits: (l) => limits.push(l) });
    await vi.waitFor(() => expect(reads).toHaveLength(1));
    // the first update: confirmed at once, and its refresh is sent and held
    s.peer.notify("account/updated", { authMode: "chatgpt", planType: "pro", reason: null });
    await vi.waitFor(() => expect(reads).toHaveLength(2));
    // a second update before the refresh answers: its re-read is held
    s.peer.notify("account/updated", { authMode: "chatgpt", planType: "pro", reason: null });
    await vi.waitFor(() => expect(accountReads).toHaveLength(3));
    s.peer.say({ id: reads[1]!.id as number, result: { rateLimits: { ...SNAPSHOT, primary: window(99) } } });
    await settle();
    // no refresh goes out while the second check is pending
    expect(reads).toHaveLength(2);
    s.peer.say({ id: accountReads[2]!.id as number, result: CHATGPT() });
    // the first refresh's answer stays dropped once the second check settles; the second refreshes
    await vi.waitFor(() => expect(reads).toHaveLength(3));
    s.peer.say({ id: reads[2]!.id as number, result: { rateLimits: { ...SNAPSHOT, primary: window(12) } } });
    await vi.waitFor(() => expect(limits).toEqual([expect.objectContaining({ primary: window(12) })]));
    await session.close();
  });

  it("never takes a usage-limit read that answers during a turn as evidence about it", async () => {
    const limits: unknown[] = [];
    let readId: unknown;
    const s = scriptedHost(
      turns(
        (peer, turnId) => {
          peer.say({ id: readId as number, result: { rateLimits: { ...SNAPSHOT, primary: window(100) } } });
          setTimeout(() => failedOnLimit(peer, turnId), 10);
        },
        {
          "account/read": () => CHATGPT(),
          "account/rateLimits/read": (msg) => ((readId = msg.id), NO_ANSWER),
        },
      ),
    );
    const session = await open(s.host, { onRateLimits: (l) => limits.push(l) });
    await vi.waitFor(() => expect(readId).toBeDefined());
    const error = (await session.prompt("go").catch((e: unknown) => e)) as OrreryError;
    expect(limits).toHaveLength(1);
    expect(error.message).toContain("Codex reported no single window at its limit for this turn");
    await session.close();
  });

  it("refuses new turns when the account cannot be read again, until a read succeeds", async () => {
    let fail = false;
    const s = scriptedHost(
      turns(completed, {
        "account/read": (msg, peer) => {
          if (!fail) return CHATGPT();
          peer.say({ id: msg.id as number, error: { code: -32603, message: "internal" } });
          return NO_ANSWER;
        },
      }),
    );
    const session = await open(s.host);
    fail = true;
    s.peer.notify("account/updated", { authMode: "chatgpt", planType: "pro", reason: null });
    await expect(session.prompt("go")).rejects.toMatchObject({
      code: "NOT_SUPPORTED",
      details: { reason: "codex-account-unconfirmed" },
    });
    expect(s.peer.received.some((m) => m.method === "turn/start")).toBe(false);
    fail = false;
    s.peer.notify("account/updated", { authMode: "chatgpt", planType: "pro", reason: null });
    await vi.waitFor(() => expect(s.peer.received.filter((m) => m.method === "account/read")).toHaveLength(3));
    await expect(session.prompt("again")).resolves.toMatchObject({ stopReason: "end_turn" });
    await session.close();
  });

  it("refuses new turns when the account re-read times out", async () => {
    let reads = 0;
    const s = scriptedHost(turns(completed, { "account/read": () => (++reads === 1 ? CHATGPT() : NO_ANSWER) }));
    const session = await open(s.host, { requestTimeoutMs: 50 });
    s.peer.notify("account/updated", { authMode: "chatgpt", planType: "pro", reason: null });
    await expect(session.prompt("go")).rejects.toMatchObject({ details: { reason: "codex-account-unconfirmed" } });
    expect(s.peer.received.some((m) => m.method === "turn/start")).toBe(false);
    await session.close();
  });

  it("reads an account update Codex sent during the open before the session starts", async () => {
    let account: unknown = CHATGPT("user-1");
    const accounts: unknown[] = [];
    const answers = (after: unknown) => ({
      ...BASE,
      "account/read": () => account,
      "thread/start": (_msg: Msg, peer: Peer) => {
        account = after;
        peer.notify("account/updated", { authMode: null, planType: null, reason: null });
        return THREAD();
      },
    });
    // signed out while the thread started: the open is refused
    const out = scriptedHost(answers({ account: null, userId: null, requiresOpenaiAuth: true }));
    await expect(open(out.host)).rejects.toMatchObject({ details: { reason: "codex-login-required" } });
    // another account: the session starts on the account Codex reports now
    account = CHATGPT("user-1");
    const other = scriptedHost(answers(CHATGPT("user-2")));
    const session = await open(other.host, { onAccount: (a) => accounts.push(a) });
    expect(accounts).toHaveLength(1);
    expect(other.peer.received.filter((m) => m.method === "account/read")).toHaveLength(2);
    await session.close();
  });
});

describe("Codex's config (#1160)", () => {
  const refused = async (answers: Record<string, Responder>, more: Partial<Parameters<typeof open>[1]> = {}) => {
    const s = scriptedHost({ ...BASE, ...answers });
    const error = (await open(s.host, more).catch((e: unknown) => e)) as OrreryError;
    expect(s.kill).toHaveBeenCalled();
    return { s, error };
  };

  it("refuses a user config.toml that sets another approval policy before any thread starts", async () => {
    const { s, error } = await refused({
      "config/read": () =>
        configRead(
          {},
          {
            layers: [
              { name: { type: "sessionFlags" }, version: "v", config: {}, disabledReason: null },
              {
                name: { type: "user", file: "/h/.codex/config.toml", profile: null },
                version: "v",
                config: { approval_policy: "never" },
                disabledReason: null,
              },
            ],
          },
        ),
    });
    expect(error.code).toBe("NOT_SUPPORTED");
    expect(error.message).toContain('the user config.toml (/h/.codex/config.toml) sets approval_policy = "never"');
    expect(s.peer.received.some((m) => m.method === "thread/start")).toBe(false);
  });

  it("checks again on the thread, and refuses a hook the started thread would run", async () => {
    const { s, error } = await refused({
      "hooks/list": (msg) =>
        msg.params?.["threadId"]
          ? { data: [{ cwd: CWD, hooks: [{ eventName: "preToolUse", source: "project", enabled: true }] }] }
          : NO_HOOKS,
    });
    expect(error.message).toContain("Codex would run the hook preToolUse (project)");
    expect(s.peer.received.some((m) => m.method === "thread/start")).toBe(true);
    expect(s.peer.received.some((m) => m.method === "model/list")).toBe(false);
  });

  it("refuses a thread whose sandbox is not the one Orrery asked for", async () => {
    const { error } = await refused({
      "thread/start": () => THREAD({ sandbox: { type: "readOnly", networkAccess: false } }),
    });
    expect(error.message).toMatch(/Codex started the thread with sandbox "readOnly", not what Orrery asked for/);
    const full = await refused({ "thread/start": () => THREAD({ sandbox: { type: "dangerFullAccess" } }) });
    expect(full.error.message).toMatch(/sandbox "dangerFullAccess"/);
  });

  it("refuses a thread that could write a path Orrery protects", async () => {
    const { error } = await refused({}, { protectedPaths: [`${CWD}/.orrery`] });
    expect(error.code).toBe("NOT_SUPPORTED");
    expect(error.message).toContain(`the thread could write ${CWD}, which overlaps Orrery's protected ${CWD}/.orrery`);
    const s = scriptedHost({
      ...BASE,
      "thread/start": () => THREAD({ sandbox: { ...WRITE_SANDBOX, excludeSlashTmp: true, excludeTmpdirEnvVar: true } }),
    });
    const session = await open(s.host, { protectedPaths: ["/tmp/orrery-sidecar"] });
    await session.close();
  });

  it("records what it verified, and logs no config value beyond it", async () => {
    const SECRET = "sk-orrery-1160-sentinel";
    const records: unknown[] = [];
    const logger = {
      log: (...a: unknown[]) => void records.push(a),
      debug: (...a: unknown[]) => void records.push(a),
      info: (...a: unknown[]) => void records.push(a),
      warn: (...a: unknown[]) => void records.push(a),
      error: (...a: unknown[]) => void records.push(a),
      child: () => logger,
    };
    const verified: unknown[] = [];
    const s = scriptedHost({
      ...BASE,
      "config/read": () =>
        configRead({}, { config: { mcp_servers: { off: { env: { TOKEN: SECRET }, enabled: false } } } }),
    });
    const session = await open(s.host, { logger, onVerifiedConfig: (c) => verified.push(c) });
    expect(verified).toEqual([
      expect.objectContaining({
        approvalPolicy: "on-request",
        approvalsReviewer: "user",
        sandbox: "workspace-write",
        origins: { approval_policy: "sessionFlags", approvals_reviewer: "sessionFlags", sandbox_mode: "sessionFlags" },
      }),
    ]);
    expect(JSON.stringify(records)).toContain("Codex's effective config verified");
    expect(JSON.stringify(records)).not.toContain(SECRET);
    await session.close();
  });
});

describe("opening a session", () => {
  it("handshakes, checks the login, and starts the thread with reviewer user and the given policy", async () => {
    const s = scriptedHost(BASE);
    const session = await open(s.host);
    expect(session.acpSessionId).toBe("thr_1");
    const methods = s.peer.received.map((m) => m.method);
    expect(methods.slice(0, 12)).toEqual([
      "initialize",
      "initialized",
      "account/read",
      // what Codex will run with, checked before the thread starts and again on it
      "config/read",
      "configRequirements/read",
      "hooks/list",
      "thread/start",
      "config/read",
      "configRequirements/read",
      "hooks/list",
      // the thread's MCP servers, Orrery's only (#1163)
      "mcpServerStatus/list",
      "model/list",
    ]);
    const lists = s.peer.received.filter((m) => m.method === "hooks/list").map((m) => m.params);
    expect(lists).toEqual([{ cwds: [CWD] }, { threadId: "thr_1" }]);
    expect(s.peer.received.find((m) => m.method === "config/read")?.params).toEqual({ includeLayers: true, cwd: CWD });
    expect(s.peer.received.find((m) => m.method === "account/read")?.params).toEqual({});
    // no cwd: the process runs in it, and a named cwd has Codex record the project as trusted
    expect(s.peer.received.find((m) => m.method === "thread/start")?.params).toEqual({
      approvalPolicy: "on-request",
      approvalsReviewer: "user",
      sandbox: "workspace-write",
    });
    // the launch is the agent's command, Orrery's policy as session flags, then app-server
    expect(s.spawnAgent.mock.calls[0]![0]).toMatchObject({
      command: process.execPath,
      args: [
        "-c",
        'approval_policy="on-request"',
        "-c",
        'approvals_reviewer="user"',
        "-c",
        'sandbox_mode="workspace-write"',
        "-c",
        "features.apps=false",
        "app-server",
      ],
    });
    await session.close();
    expect(s.peer.received.at(-1)).toMatchObject({ method: "thread/unsubscribe", params: { threadId: "thr_1" } });
    expect(s.kill).toHaveBeenCalled();
  });

  it("passes the agent's default model to the thread", async () => {
    const s = scriptedHost(BASE);
    const session = await open(s.host, { agent: agent({ defaultModel: "gpt-5" }) });
    expect(s.peer.received.find((m) => m.method === "thread/start")?.params).toMatchObject({ model: "gpt-5" });
    await session.close();
  });

  const refusedWith = async (answers: Record<string, Responder>, pattern: RegExp, code = "NOT_SUPPORTED") => {
    const s = scriptedHost({ ...BASE, ...answers });
    const error = (await open(s.host).catch((e: unknown) => e)) as OrreryError;
    expect(error.code).toBe(code);
    expect(error.message).toMatch(pattern);
    expect(s.kill).toHaveBeenCalled();
    return s;
  };

  it("refuses a thread whose reviewer is not user", async () => {
    for (const reviewer of ["auto_review", "guardian_subagent", undefined])
      await refusedWith(
        { "thread/start": () => THREAD({ approvalsReviewer: reviewer }) },
        /Codex started the thread with approvals reviewer .*, not what Orrery asked for\. Orrery refuses the session\./,
      );
  });

  it("refuses a thread with another approval policy or working directory", async () => {
    await refusedWith({ "thread/start": () => THREAD({ approvalPolicy: "never" }) }, /approval policy "never"/);
    await refusedWith(
      { "thread/start": () => THREAD({ cwd: "/somewhere/else" }) },
      /working directory "\/somewhere\/else"/,
    );
    await refusedWith({ "thread/start": () => THREAD({ thread: {} }) }, /without a thread id/, "AGENT_PROTOCOL");
  });

  it("refuses a Codex with no login, and starts no thread", async () => {
    const s = await refusedWith(
      { "account/read": () => ({ account: null, userId: null, requiresOpenaiAuth: true }) },
      /Run `codex login`/,
    );
    expect(s.peer.received.some((m) => m.method === "thread/start")).toBe(false);
  });

  it("refuses an unpinned Codex before anything else", async () => {
    const s = await refusedWith(
      { initialize: () => ({ ...INIT, userAgent: "orrery/0.170.0" }) },
      /only with Codex 0\.180\.0/,
    );
    expect(s.peer.received.map((m) => m.method)).toEqual(["initialize"]);
  });

  describe("a Codex that stops before the handshake finishes (#1269)", () => {
    const SECRETISH = "provider said: token sk-live-abc123 for /home/someone/.codex/auth.json";
    const stopped = async (
      stderr: string,
      exitFirst: boolean,
      how: { streamError?: Error; ignoreKill?: boolean } = {},
    ) => {
      // A stream error is raised while Orrery waits on the handshake, once it is listening.
      const s: ReturnType<typeof scriptedHost> = scriptedHost(
        how.streamError ? { initialize: () => (s.stdout.destroy(how.streamError), NO_ANSWER) } : {},
      );
      const handle = await s.spawnAgent(undefined);
      s.spawnAgent.mockClear();
      Object.defineProperty(handle, "stderrTail", { value: () => stderr });
      if (how.ignoreKill) s.kill.mockImplementation(() => undefined);
      if (exitFirst) s.exit({ code: 1, signal: null });
      if (!how.streamError) s.stdout.end();
      const error = await open(s.host, { exitGraceMs: 20 }).then(
        () => expect.unreachable("the session opened"),
        (e: unknown) => e as OrreryError,
      );
      expect(error.code).toBe("AGENT_TRANSPORT");
      // Nothing Codex printed, nor the stream's own error, reaches the public error or a cause.
      expect(error.cause).toBeUndefined();
      const shown = JSON.stringify(error) + error.message + String(error.stack);
      for (const leak of ["sk-live", "/home/someone", "auth.json", "provider said"]) expect(shown).not.toContain(leak);
      return { error, s };
    };

    it("names a recognized reason with a fixed diagnosis, and the exit it observed", async () => {
      const { error } = await stopped(
        `${SECRETISH}\nError: approval_policy = "untrusted" is no longer supported; remove this setting`,
        true,
      );
      expect(error.message).toMatch(
        /exited with code 1 before Orrery's handshake finished: a Codex config sets approval_policy = "untrusted"/,
      );
      expect(error.details).toEqual({
        agentId: "codex",
        reason: "untrusted-approval-policy",
        exited: true,
        exitCode: 1,
        signal: null,
      });
    });

    it("repeats nothing of output it does not recognize", async () => {
      const { error } = await stopped(SECRETISH, true);
      expect(error.message).toMatch(/exited with code 1 .* Orrery does not recognize its reason/);
      expect(error.details).toEqual({
        agentId: "codex",
        reason: "unrecognized",
        exited: true,
        exitCode: 1,
        signal: null,
      });
    });

    it("does not claim an exit it did not see when only the connection closed", async () => {
      const { error, s } = await stopped(SECRETISH, false);
      expect(error.message).toMatch(/closed its connection before Orrery's handshake finished, and Orrery stopped it/);
      expect(error.details).toEqual({ agentId: "codex", reason: "unrecognized", exited: false, stopped: true });
      expect(s.kill).toHaveBeenCalled();
    });

    it("says Orrery only attempted the stop when it did not see the process exit", async () => {
      const { error, s } = await stopped(SECRETISH, false, { ignoreKill: true });
      expect(s.kill).toHaveBeenCalledWith("SIGKILL");
      expect(error.message).toMatch(/Orrery attempted to stop it but did not see it exit/);
      expect(error.message).not.toMatch(/Orrery stopped it/);
      expect(error.details).toEqual({ agentId: "codex", reason: "unrecognized", exited: false, stopped: false });
    });

    it("keeps a sensitive stream error out of the error and its cause", async () => {
      const { error } = await stopped("", true, { streamError: new Error(SECRETISH) });
      expect(error.details).toMatchObject({ reason: "unrecognized", exited: true });
    });
  });

  it("refuses without a policy, with full access, never or untrusted, on another host, and for an ACP agent", async () => {
    const s = scriptedHost(BASE);
    for (const thread of [
      undefined,
      { approvalPolicy: "never", sandbox: "workspace-write" },
      // Codex 0.180.0 refuses untrusted at startup (#1269)
      { approvalPolicy: "untrusted", sandbox: "workspace-write" },
      { approvalPolicy: "on-request", sandbox: "danger-full-access" },
    ])
      await expect(open(s.host, { thread: thread as never })).rejects.toThrow(
        /needs the approval policy on-request \(Codex no longer supports untrusted\)/,
      );
    const ssh = scriptedHost(BASE).host;
    Object.defineProperty(ssh, "spec", { value: { id: "box", type: "ssh" } });
    await expect(open(ssh)).rejects.toThrow(/runs on ssh host box/);
    await expect(open(s.host, { agent: AgentSpecSchema.parse({ id: "codex", command: "codex-acp" }) })).rejects.toThrow(
      /does not ask for driver: codex-app-server/,
    );
    expect(s.spawnAgent).not.toHaveBeenCalled();
  });
});

describe("the Codex image Orrery starts (#1162)", () => {
  const OTHER = "0".repeat(64);

  it("refuses a machine with no verified build before anything starts", async () => {
    const t = scriptedHost(BASE);
    const error = (await open(t.host, { imageTarget: "win32-x64" }).catch((e: unknown) => e)) as OrreryError;
    expect(error.code).toBe("NOT_SUPPORTED");
    expect(error.message).toMatch(
      /Orrery has no verified Codex build for win32-x64\. Orrery does not start this session\./,
    );
    expect(error.details).toMatchObject({ reason: "codex-image-unverified", platform: "win32-x64" });
    expect(t.spawnAgent).not.toHaveBeenCalled();
  });

  it("checks the file before starting it: another build is never started, and no secret is read for it", async () => {
    const t = scriptedHost(BASE);
    const imageFile = vi.fn(async () => ({ ...PINNED_IMAGE, sha256: OTHER }));
    const imageDigest = vi.fn(VERIFIED_IMAGE.imageDigest);
    const error = (await open(t.host, { imageFile, imageDigest }).catch((e: unknown) => e)) as OrreryError;
    // The resolved file itself (here the test's node binary) is what is checked.
    expect(imageFile).toHaveBeenCalledWith(realpathSync(process.execPath));
    expect(error.code).toBe("NOT_SUPPORTED");
    expect(error.message).toMatch(/the Codex at its command is not a build Orrery verified/);
    expect(error.message).toMatch(/Orrery verified Codex 0\.180\.0 for linux-x64/);
    expect(error.details).toMatchObject({ reason: "codex-image-unverified", platform: "linux-x64", sha256: OTHER });
    // Not launched: the host, which reads and delivers the secrets as it starts the process,
    // was never asked to, and there is no process to attest.
    expect(t.spawnAgent).not.toHaveBeenCalled();
    expect(imageDigest).not.toHaveBeenCalled();
  });

  it("refuses a file it cannot check, without starting it", async () => {
    const t = scriptedHost(BASE);
    const error = (await open(t.host, {
      imageFile: async () => ({ error: "it changed while Orrery read it" }),
    }).catch((e: unknown) => e)) as OrreryError;
    expect(error.message).toMatch(/Orrery could not check the Codex at its command before starting it: it changed/);
    expect(t.spawnAgent).not.toHaveBeenCalled();
  });

  it("checks the package and Codex's PATH bubblewrap for the verified version, and starts nothing when they fail (#1286)", async () => {
    const t = scriptedHost(BASE);
    const packageCheck = vi.fn(
      async () => "the package's codex-resources/bwrap is not the file Orrery verified for Codex 0.180.0",
    );
    const error = (await open(t.host, { packageCheck }).catch((e: unknown) => e)) as OrreryError;
    expect(packageCheck).toHaveBeenCalledWith(
      realpathSync(process.execPath),
      "0.180.0",
      expect.any(AbortSignal),
      process.env["PATH"],
    );
    expect(error.code).toBe("NOT_SUPPORTED");
    expect(error.message).toMatch(
      /the package's codex-resources\/bwrap is not the file Orrery verified for Codex 0\.180\.0\. Orrery verified Codex 0\.180\.0 for linux-x64\. Orrery does not start this session\./,
    );
    expect(error.details).toMatchObject({ reason: "codex-image-unverified", check: "codex-package" });
    expect(t.spawnAgent).not.toHaveBeenCalled();
  });

  describe("a sealed start (#1286)", () => {
    const UNSEALED =
      "/home/you, on the way to /home/you/codex/bin/codex, is not root's alone (owned by root and writable by no one else)";
    const command = () => realpathSync(process.execPath);
    const sealed = (ino = PINNED_IMAGE.ino) => ({ files: { [command()]: `${PINNED_IMAGE.dev}:${ino}` } });
    const capture = () => {
      const warn = vi.fn();
      const info = vi.fn();
      const logger = { ...silentLogger, warn, info, child: () => logger } as typeof silentLogger;
      return { logger, warn, info };
    };

    it("with require refuses an unprotected install before any digest is read or anything starts", async () => {
      const t = scriptedHost(BASE);
      const installSealCheck = vi.fn(async () => ({ problem: UNSEALED }));
      const imageFile = vi.fn(async () => PINNED_IMAGE);
      const packageCheck = vi.fn(async () => undefined);
      const error = (await open(t.host, { installSealCheck, imageFile, packageCheck, launchSeal: "require" }).catch(
        (e: unknown) => e,
      )) as OrreryError;
      expect(installSealCheck).toHaveBeenCalledWith(command(), expect.any(AbortSignal));
      expect(error.code).toBe("NOT_SUPPORTED");
      expect(error.message).toContain(`the start would not be sealed: ${UNSEALED}`);
      expect(error.message).toMatch(/Install Codex where only root can change it/);
      expect(error.details).toMatchObject({ reason: "codex-install-not-sealed", check: "codex-install-seal" });
      // Refused before the digests: no evidence was read from an unprotected lookup.
      expect(imageFile).not.toHaveBeenCalled();
      expect(packageCheck).not.toHaveBeenCalled();
      expect(t.spawnAgent).not.toHaveBeenCalled();
    });

    it("checks protection first, then the digests, then protection again, all before the start", async () => {
      const t = scriptedHost(BASE);
      const order: string[] = [];
      const session = await open(t.host, {
        launchSeal: "require",
        installSealCheck: async () => (order.push("seal"), sealed()),
        imageFile: async () => (order.push("digest"), PINNED_IMAGE),
        packageCheck: async () => (order.push("package"), undefined),
      });
      expect(order).toEqual(["seal", "digest", "package", "seal"]);
      expect(t.spawnAgent).toHaveBeenCalledTimes(1);
      await session.close();
    });

    it("with require refuses when the protected install changed while the digests were read", async () => {
      const t = scriptedHost(BASE);
      let calls = 0;
      const error = (await open(t.host, {
        launchSeal: "require",
        installSealCheck: async () => (++calls === 1 ? sealed() : sealed(4242)),
      }).catch((e: unknown) => e)) as OrreryError;
      expect(error.message).toMatch(/the protected install changed while Orrery checked it/);
      expect(t.spawnAgent).not.toHaveBeenCalled();
    });

    it("with require refuses a digest read from another inode than the protected lookup reaches", async () => {
      const t = scriptedHost(BASE);
      const error = (await open(t.host, {
        launchSeal: "require",
        installSealCheck: async () => sealed(4242),
      }).catch((e: unknown) => e)) as OrreryError;
      expect(error.message).toMatch(/is not the file its protected lookup reaches/);
      expect(t.spawnAgent).not.toHaveBeenCalled();
    });

    it("with require refuses a seal check that does not finish in time, starting nothing", async () => {
      const t = scriptedHost(BASE);
      const error = (await open(t.host, {
        launchSeal: "require",
        packageCheckTimeoutMs: 20,
        installSealCheck: () => new Promise<never>(() => undefined),
      }).catch((e: unknown) => e)) as OrreryError;
      expect(error.details).toMatchObject({ reason: "codex-install-not-sealed" });
      expect(error.message).toMatch(/did not finish within 20 ms/);
      expect(t.spawnAgent).not.toHaveBeenCalled();
    });

    it("by default starts an unsealed install and says the start holds only on a trusted install", async () => {
      const t = scriptedHost(BASE);
      const { logger, warn } = capture();
      const session = await open(t.host, { logger, installSealCheck: async () => ({ problem: UNSEALED }) });
      expect(t.spawnAgent).toHaveBeenCalledTimes(1);
      expect(warn).toHaveBeenCalledWith(expect.stringMatching(/^Codex start is not sealed/), { reason: UNSEALED });
      await session.close();
    });

    it("starts a protected, bound install under require, and says the start is sealed", async () => {
      const t = scriptedHost(BASE);
      const { logger, info, warn } = capture();
      const session = await open(t.host, { logger, launchSeal: "require", installSealCheck: async () => sealed() });
      expect(t.spawnAgent).toHaveBeenCalledTimes(1);
      expect(info).toHaveBeenCalledWith("Codex start is sealed: its install is root's alone", { command: command() });
      expect(warn).not.toHaveBeenCalledWith(expect.stringMatching(/not sealed/), expect.anything());
      await session.close();
    });
  });

  describe("the PATH Codex is started with (#1286)", () => {
    const spawnOptions = (t: ReturnType<typeof scriptedHost>) =>
      (t.spawnAgent.mock.calls[0] as unknown[])[1] as { env?: Record<string, string>; withheldEnv?: string[] };

    it("refuses a PATH from a secret before any value is read or anything starts", async () => {
      const t = scriptedHost(BASE);
      const packageCheck = vi.fn(async () => undefined);
      const authorizeSecretUse = vi.fn(async () => undefined);
      const error = (await open(t.host, {
        agent: agent({ env: { PATH: { secret: "path" } } }),
        // A file that does not exist: a read would fail with another error.
        secrets: { path: { host: "local", provider: "file", path: "/nonexistent/orrery-1286/path" } },
        authorizeSecretUse,
        packageCheck,
      }).catch((e: unknown) => e)) as OrreryError;
      expect(error.code).toBe("NOT_SUPPORTED");
      expect(error.details).toMatchObject({ reason: "codex-path-secret" });
      expect(error.message).toMatch(/PATH cannot come from a secret/);
      expect(authorizeSecretUse).not.toHaveBeenCalled();
      expect(packageCheck).not.toHaveBeenCalled();
      expect(t.spawnAgent).not.toHaveBeenCalled();
    });

    it.each([
      ["the session's env", { env: { PATH: "/from-session" } }, { env: { PATH: "/from-agent" } }, "/from-session"],
      ["the agent's literal env", {}, { env: { PATH: "/from-agent" } }, "/from-agent"],
      ["the daemon's own env", {}, {}, process.env["PATH"]],
    ])("checks, then starts Codex with, the PATH from %s", async (_, more, agentMore, expected) => {
      const t = scriptedHost(BASE);
      const packageCheck = vi.fn(async () => undefined);
      const session = await open(t.host, { ...more, agent: agent(agentMore), packageCheck });
      expect((packageCheck.mock.calls[0] as unknown[])[3]).toBe(expected);
      expect(spawnOptions(t).env?.["PATH"]).toBe(expected);
      await session.close();
    });

    it("withholds PATH at the start when the check saw none", async () => {
      const t = scriptedHost(BASE);
      const packageCheck = vi.fn(async () => undefined);
      const saved = process.env["PATH"];
      delete process.env["PATH"];
      try {
        const session = await open(t.host, { packageCheck });
        expect((packageCheck.mock.calls[0] as unknown[])[3]).toBeUndefined();
        expect(spawnOptions(t).env?.["PATH"]).toBeUndefined();
        expect(spawnOptions(t).withheldEnv).toContain("PATH");
        await session.close();
      } finally {
        process.env["PATH"] = saved;
      }
    });

    it("refuses, without starting anything, a check that does not finish in time, whatever it says later", async () => {
      const t = scriptedHost(BASE);
      let finish!: (v: string | undefined) => void;
      let seen: AbortSignal | undefined;
      const packageCheck = vi.fn(
        (_c: string, _v: string, signal: AbortSignal) =>
          new Promise<string | undefined>((r) => ((seen = signal), (finish = r))),
      );
      const error = (await open(t.host, { packageCheck, packageCheckTimeoutMs: 20 }).catch(
        (e: unknown) => e,
      )) as OrreryError;
      expect(error.details).toMatchObject({ reason: "codex-image-unverified", check: "codex-package" });
      expect(error.message).toMatch(/Orrery's check of the Codex package did not finish within 20 ms/);
      expect(seen?.aborted).toBe(true);
      finish(undefined);
      await settle();
      expect(t.spawnAgent).not.toHaveBeenCalled();
    });
  });

  it.each([
    ["another inode", { ...PINNED_IMAGE, ino: PINNED_IMAGE.ino + 1 }],
    ["another digest", { ...PINNED_IMAGE, sha256: OTHER }],
  ])(
    "stops a launched process whose image is not the checked file (%s) before saying anything to it",
    async (_, seen) => {
      const t = scriptedHost(BASE);
      const imageDigest = vi.fn(async () => seen);
      const error = (await open(t.host, { imageDigest }).catch((e: unknown) => e)) as OrreryError;
      expect(t.spawnAgent).toHaveBeenCalledTimes(1);
      expect(imageDigest).toHaveBeenCalledWith(4242);
      expect(error.code).toBe("NOT_SUPPORTED");
      expect(error.message).toMatch(/the process Orrery started does not run the Codex file Orrery checked/);
      expect(error.details).toMatchObject({ reason: "codex-image-unverified" });
      // Launched, but no protocol message reached it, and it was stopped.
      expect(t.peer.received).toEqual([]);
      expect(t.kill).toHaveBeenCalled();
    },
  );

  it("refuses when the launched image cannot be attested, with Orrery's reason only", async () => {
    const t = scriptedHost(BASE);
    const error = (await open(t.host, {
      imageDigest: async () => ({ error: "process 4242 is not running as a child Orrery started" }),
    }).catch((e: unknown) => e)) as OrreryError;
    expect(error.message).toMatch(
      /Orrery could not attest the Codex it started: process 4242 is not running as a child/,
    );
    expect(t.peer.received).toEqual([]);
  });

  it("gives a process that exited before its image was read the startup diagnosis", async () => {
    const t = scriptedHost(BASE);
    const error = (await open(t.host, {
      imageDigest: async () => {
        t.exit({ code: 1, signal: null });
        return { error: "process 4242 is not running as a child Orrery started" };
      },
    }).catch((e: unknown) => e)) as OrreryError;
    expect(error.code).toBe("AGENT_TRANSPORT");
    expect(error.message).toMatch(/exited with code 1 before Orrery's handshake finished/);
    expect(error.details).toMatchObject({ exited: true, exitCode: 1 });
    expect(t.peer.received).toEqual([]);
  });

  it("refuses a verified image whose handshake reports another version", async () => {
    const t = scriptedHost({ ...BASE, initialize: () => ({ ...INIT, userAgent: "orrery/0.170.0 (test)" }) });
    const error = (await open(t.host).catch((e: unknown) => e)) as OrreryError;
    expect(error.code).toBe("NOT_SUPPORTED");
    expect(error.message).toMatch(/Codex 0\.170\.0/);
    expect(t.peer.received.map((m) => m.method)).not.toContain("thread/start");
  });
});

describe("Orrery's hook on this route (#1161)", () => {
  const FLAGS = ["-c", "hooks.PreToolUse=[]", "-c", "hooks.state={}", "-c", 'web_search="disabled"'];
  const HOOKED = { ...BASE, ...HOOKED_CONFIG_ANSWERS };

  it("installs it through the session flags, after Orrery's policy flags, and admits the very process before any thread", async () => {
    const t = scriptedHost(HOOKED);
    const order: string[] = [];
    const admit = vi.fn(async (pid: number | undefined) => {
      order.push(`admit ${pid}`, ...t.peer.received.map((m) => m.method ?? "answer"));
    });
    const session = await open(t.host, { nativeToolHook: { sessionFlags: FLAGS, command: HOOK_COMMAND, admit } });
    const spec = t.spawnAgent.mock.calls[0]![0] as { args: string[] };
    expect(spec.args.slice(-FLAGS.length - 1)).toEqual([...FLAGS, "app-server"]);
    expect(spec.args.indexOf("hooks.PreToolUse=[]")).toBeGreaterThan(
      spec.args.indexOf('sandbox_mode="workspace-write"'),
    );
    expect(admit).toHaveBeenCalledWith(4242, expect.any(AbortSignal));
    expect(order[0]).toBe("admit 4242");
    expect(order).not.toContain("thread/start");
    expect(t.peer.received.map((m) => m.method)).toContain("thread/start");
    await session.close();
  });

  it("refuses the session, before any thread, when the hook is not admitted", async () => {
    const t = scriptedHost(HOOKED);
    const refusal = new OrreryErrorClass("NOT_SUPPORTED", "the hook did not block a call it must block");
    const error = (await open(t.host, {
      nativeToolHook: { sessionFlags: FLAGS, command: HOOK_COMMAND, admit: async () => Promise.reject(refusal) },
    }).catch((e: unknown) => e)) as OrreryError;
    expect(error.code).toBe("NOT_SUPPORTED");
    expect(error.message).toMatch(/did not block/);
    expect(t.peer.received.map((m) => m.method)).not.toContain("thread/start");
    expect(t.kill).toHaveBeenCalled();
  });

  it("refuses the session when Codex does not list Orrery's hook as trusted", async () => {
    const untrusted = structuredClone(ORRERY_HOOK_LISTED);
    untrusted.data[0]!.hooks[0]!.trustStatus = "untrusted";
    const t = scriptedHost({ ...HOOKED, "hooks/list": () => untrusted });
    const error = (await open(t.host, {
      nativeToolHook: { sessionFlags: FLAGS, command: HOOK_COMMAND, admit: async () => {} },
    }).catch((e: unknown) => e)) as OrreryError;
    expect(error.code).toBe("NOT_SUPPORTED");
    expect(error.message).toMatch(/Codex does not trust Orrery's hook/);
    expect(t.peer.received.map((m) => m.method)).not.toContain("thread/start");
  });
});

describe("a turn", () => {
  /** A Codex that plays `items` for each turn and ends it with `status`. */
  function turnPlaying(play: (peer: Peer, turnId: string) => void, status = "completed"): Record<string, Responder> {
    let n = 0;
    return {
      ...BASE,
      "turn/start": (_msg, peer) => {
        const turnId = `turn_${++n}`;
        setImmediate(() => {
          play(peer, turnId);
          if (status !== "none")
            peer.notify("turn/completed", {
              threadId: "thr_1",
              turn: { id: turnId, status, error: status === "failed" ? { message: "model refused" } : null },
            });
        });
        return { turn: { id: turnId, status: "inProgress" } };
      },
      "turn/interrupt": (msg, peer) => {
        setImmediate(() =>
          peer.notify("turn/completed", {
            threadId: "thr_1",
            turn: { id: msg.params!["turnId"], status: "interrupted", error: null },
          }),
        );
        return {};
      },
    };
  }

  const item = (peer: Peer, method: "item/started" | "item/completed", it: Record<string, unknown>) =>
    peer.notify(method, { threadId: "thr_1", turnId: "t", item: it });

  it("asks for a typed result with outputSchema and returns the final answer, not commentary or another turn's (#1172)", async () => {
    const schema = { type: "object", properties: { ok: { type: "boolean" } }, required: ["ok"] };
    const s = scriptedHost(
      turnPlaying((peer, turnId) => {
        const done = (id: string, text: string, phase: string | null, turn = turnId) =>
          peer.notify("item/completed", {
            threadId: "thr_1",
            turnId: turn,
            item: { type: "agentMessage", id, text, phase },
          });
        done("m1", "looking", "commentary");
        done("m2", '{"ok":true}', "final_answer");
        done("m3", "from a turn Orrery cancelled", null, "turn_old");
      }),
    );
    const session = await open(s.host);
    expect(session.structuredOutput).toBe(true);
    await expect(session.prompt("go", { outputSchema: schema })).resolves.toMatchObject({
      stopReason: "end_turn",
      finalAnswer: '{"ok":true}',
    });
    expect(s.peer.received.find((m) => m.method === "turn/start")?.params).toMatchObject({ outputSchema: schema });
    // A turn that asked for no shape sends none and returns no final answer.
    const plain = await session.prompt("again");
    expect(plain.finalAnswer).toBeUndefined();
    expect(s.peer.received.filter((m) => m.method === "turn/start")[1]?.params).not.toHaveProperty("outputSchema");
    await session.close();
  });

  it("keeps a final answer that came before turn/start answered only when it names this turn (#1172)", async () => {
    let n = 0;
    let earlyFor: (turnId: string) => string[] = () => [];
    const s = scriptedHost({
      ...BASE,
      "turn/start": (_msg, peer) => {
        const turnId = `turn_${++n}`;
        // Answers Codex reports before it answers turn/start: the session does not know its id yet.
        for (const [i, turn] of earlyFor(turnId).entries())
          peer.notify("item/completed", {
            threadId: "thr_1",
            turnId: turn,
            item: { type: "agentMessage", id: `e${n}_${i}`, text: `{"from":"${turn}"}`, phase: "final_answer" },
          });
        setImmediate(() =>
          peer.notify("turn/completed", { threadId: "thr_1", turn: { id: turnId, status: "completed", error: null } }),
        );
        return { turn: { id: turnId, status: "inProgress" } };
      },
    });
    const session = await open(s.host);
    const schema = { type: "object" };
    // Another turn's early answer is not this turn's, whichever order they came in.
    earlyFor = (turnId) => [turnId, "turn_old"];
    await expect(session.prompt("go", { outputSchema: schema })).resolves.toMatchObject({
      finalAnswer: '{"from":"turn_1"}',
    });
    earlyFor = () => ["turn_old"];
    const other = await session.prompt("again", { outputSchema: schema });
    expect(other.finalAnswer).toBeUndefined();
    await session.close();
  });

  it("reports hook runs and applied file diffs as diagnostics, a failed pre-tool hook as a possible fail-open (#1182)", async () => {
    const hookRun = (run: Record<string, unknown>) => ({
      id: "h1",
      eventName: "preToolUse",
      handlerType: "command",
      executionMode: "sync",
      scope: "turn",
      sourcePath: "/h/.codex/hooks/check.sh",
      source: "user",
      displayOrder: 0,
      status: "completed",
      statusMessage: null,
      startedAt: 1,
      completedAt: 2,
      durationMs: 5,
      entries: [],
      ...run,
    });
    const s = scriptedHost(
      turnPlaying((peer, turnId) => {
        peer.notify("hook/started", { threadId: "thr_1", turnId, run: hookRun({ status: "running" }) });
        peer.notify("hook/completed", {
          threadId: "thr_1",
          turnId,
          run: hookRun({ status: "failed", statusMessage: "hook exited 1" }),
        });
        peer.notify("hook/completed", { threadId: "thr_1", turnId, run: hookRun({ eventName: "postToolUse" }) });
        // One Orrery cannot read is skipped, and the session goes on.
        peer.notify("hook/completed", { threadId: "thr_1", turnId, run: { status: "completed" } });
        const change = {
          type: "fileChange",
          id: "p1",
          changes: [
            { path: "/w/a.txt", kind: { type: "add" }, diff: "+a\n" },
            { path: "/w/b.txt", kind: { type: "update", move_path: null }, diff: "@@ -1 +1 @@\n-b\n+c\n" },
          ],
          status: "completed",
        };
        peer.notify("item/completed", { threadId: "thr_1", turnId, item: change });
        // A change that was not applied has no diff to report.
        peer.notify("item/completed", { threadId: "thr_1", turnId, item: { ...change, id: "p2", status: "declined" } });
      }),
    );
    const session = await open(s.host);
    const reports: unknown[] = [];
    const stop = session.onReport!((r) => reports.push(r));
    await expect(session.prompt("go")).resolves.toMatchObject({ stopReason: "end_turn" });
    expect(reports).toEqual([
      {
        kind: "hook-run",
        turnId: "turn_1",
        event: "preToolUse",
        status: "failed",
        statusMessage: "hook exited 1",
        handler: "/h/.codex/hooks/check.sh",
        durationMs: 5,
        possibleFailOpen: true,
      },
      {
        kind: "hook-run",
        turnId: "turn_1",
        event: "postToolUse",
        status: "completed",
        handler: "/h/.codex/hooks/check.sh",
        durationMs: 5,
        possibleFailOpen: false,
      },
      { kind: "file-diff", turnId: "turn_1", itemId: "p1", path: "/w/a.txt", change: "add", diff: "+a\n" },
      {
        kind: "file-diff",
        turnId: "turn_1",
        itemId: "p1",
        path: "/w/b.txt",
        change: "update",
        diff: "@@ -1 +1 @@\n-b\n+c\n",
      },
    ]);
    stop();
    await session.close();
  });

  it("hands over a picture a tool returned beside an update that only notes it (#2536)", async () => {
    const data = Buffer.from("a picture, told apart by nothing here").toString("base64");
    const call = { type: "mcpToolCall", id: "m1", server: "browser", tool: "screenshot", arguments: {} };
    const content = [
      { type: "text", text: "the page" },
      { type: "image", data, mimeType: "image/png" },
    ];
    const s = scriptedHost(
      turnPlaying((peer) => {
        item(peer, "item/started", { ...call, status: "inProgress", result: null, error: null });
        item(peer, "item/completed", { ...call, status: "completed", result: { content }, error: null });
      }),
    );
    const session = await open(s.host);
    const events: SessionUpdateEvent[] = [];
    session.onUpdate((e) => events.push(e));
    await session.prompt("go");
    expect(events.map((e) => e.media)).toEqual([undefined, [{ data, mediaType: "image/png" }]]);
    expect(events[1]!.summary.result!.text).toContain("the page");
    expect(events[1]!.summary.result!.text).toContain("[image]");
    expect(JSON.stringify(events.map((e) => e.summary))).not.toContain(data);
    await session.close();
  });

  it("reports a message, a command and a patch as ACP updates, then end_turn", async () => {
    const cmd = {
      type: "commandExecution",
      id: "c1",
      command: "/bin/bash -lc 'echo hi > a.txt'",
      cwd: CWD,
      commandActions: [{ type: "unknown", command: "echo hi > a.txt" }],
      status: "inProgress",
      aggregatedOutput: null,
      exitCode: null,
    };
    const change = {
      type: "fileChange",
      id: "p1",
      changes: [{ path: "/w/b.txt", kind: { type: "add" }, diff: "hi\n" }],
      status: "inProgress",
    };
    const s = scriptedHost(
      turnPlaying((peer) => {
        peer.notify("item/reasoning/summaryTextDelta", { threadId: "thr_1", itemId: "r", delta: "thinking" });
        peer.notify("turn/plan/updated", { threadId: "thr_1", plan: [{ step: "write", status: "inProgress" }] });
        item(peer, "item/started", cmd);
        item(peer, "item/completed", { ...cmd, status: "completed", aggregatedOutput: "", exitCode: 0 });
        item(peer, "item/started", change);
        item(peer, "item/completed", { ...change, status: "completed" });
        peer.notify("item/agentMessage/delta", { threadId: "thr_1", itemId: "m1", delta: "do" });
        peer.notify("item/agentMessage/delta", { threadId: "thr_1", itemId: "m1", delta: "ne" });
        item(peer, "item/completed", { type: "agentMessage", id: "m1", text: "done" });
        // another thread's events are not this session's
        peer.notify("item/agentMessage/delta", { threadId: "thr_other", itemId: "x", delta: "nope" });
      }),
    );
    const session = await open(s.host);
    const events: SessionUpdateEvent[] = [];
    session.onUpdate((e) => events.push(e));
    await expect(session.prompt("go")).resolves.toMatchObject({ stopReason: "end_turn" });
    expect(s.peer.received.find((m) => m.method === "turn/start")?.params).toMatchObject({
      threadId: "thr_1",
      input: [{ type: "text", text: "go", text_elements: [] }],
      model: "gpt-5.5",
      effort: "low",
    });
    expect(
      events.map((e) => [e.summary.kind, e.summary.toolKind, e.summary.status, e.summary.title, e.summary.text]),
    ).toEqual([
      ["agent_thought_chunk", undefined, undefined, undefined, "thinking"],
      ["plan", undefined, undefined, undefined, undefined],
      ["tool_call", "execute", "in_progress", "echo hi > a.txt", undefined],
      ["tool_call_update", undefined, "completed", undefined, undefined],
      ["tool_call", "edit", "in_progress", "Editing files", undefined],
      ["tool_call_update", undefined, "completed", undefined, undefined],
      ["agent_message_chunk", undefined, undefined, undefined, "do"],
      ["agent_message_chunk", undefined, undefined, undefined, "ne"],
    ]);
    expect(events.every((e) => e.sessionId === "thr_1")).toBe(true);
    await session.close();
  });

  it("reports a whole message once when Codex sends it without deltas", async () => {
    const s = scriptedHost(
      turnPlaying((peer) => item(peer, "item/completed", { type: "agentMessage", id: "m", text: "whole" })),
    );
    const session = await open(s.host);
    const texts: (string | undefined)[] = [];
    session.onUpdate((e) => texts.push(e.summary.text));
    await session.prompt("go");
    expect(texts).toEqual(["whole"]);
    await session.close();
  });

  it("throws Codex's message for a failed turn, and takes no non-text prompt", async () => {
    const s = scriptedHost(turnPlaying(() => undefined, "failed"));
    const session = await open(s.host);
    await expect(session.prompt("go")).rejects.toMatchObject({
      code: "AGENT_PROTOCOL",
      message: "agent codex: Codex failed the turn: model refused",
    });
    await expect(session.prompt([{ type: "image", data: "x", mimeType: "image/png" }])).rejects.toThrow(
      /takes text prompts only, not image/,
    );
    await session.close();
  });

  it("handles a turn that ends before turn/start answers", async () => {
    let peerRef!: Peer;
    const s = scriptedHost({
      ...BASE,
      "turn/start": (msg, peer) => {
        peerRef = peer;
        peer.notify("turn/completed", { threadId: "thr_1", turn: { id: "early", status: "completed", error: null } });
        peer.say({ id: msg.id, result: { turn: { id: "early", status: "completed" } } });
        return NO_ANSWER;
      },
    });
    const session = await open(s.host);
    await expect(session.prompt("go")).resolves.toMatchObject({ stopReason: "end_turn" });
    expect(peerRef).toBeDefined();
    await session.close();
  });

  it("cancel interrupts the running turn, which ends cancelled", async () => {
    const s = scriptedHost(turnPlaying(() => undefined, "none"));
    const session = await open(s.host);
    const turn = session.prompt("go");
    await vi.waitFor(() => expect(s.peer.received.some((m) => m.method === "turn/start")).toBe(true));
    await new Promise((r) => setImmediate(r));
    await session.cancel();
    await expect(turn).resolves.toMatchObject({ stopReason: "cancelled" });
    expect(s.peer.received.find((m) => m.method === "turn/interrupt")?.params).toEqual({
      threadId: "thr_1",
      turnId: "turn_1",
    });
    await session.close();
  });

  it("says that its time limit ended a running turn (#2671)", async () => {
    const s = scriptedHost(turnPlaying(() => undefined, "none"));
    const session = await open(s.host);
    await expect(session.prompt("go", { timeoutMs: 50 })).resolves.toMatchObject({
      stopReason: "cancelled",
      timedOut: true,
    });
    await session.close();
  });

  it("counts a turn that completes after its time limit as cut off (#2671)", async () => {
    const s = scriptedHost({
      ...turnPlaying(() => undefined, "none"),
      // Codex finished the turn before it saw the interrupt.
      "turn/interrupt": (msg, peer) => {
        peer.notify("turn/completed", {
          threadId: "thr_1",
          turn: { id: msg.params!["turnId"], status: "completed", error: null },
        });
        return {};
      },
    });
    const session = await open(s.host);
    await expect(session.prompt("go", { timeoutMs: 50 })).resolves.toMatchObject({
      stopReason: "cancelled",
      timedOut: true,
    });
    // The same answer to a cancel that is not the time limit's stays what Codex says.
    const turn = session.prompt("again");
    await vi.waitFor(() => expect(s.peer.received.filter((m) => m.method === "turn/start")).toHaveLength(2));
    await new Promise((r) => setImmediate(r));
    await session.cancel();
    const ended = await turn;
    expect(ended.stopReason).toBe("end_turn");
    expect(ended.timedOut).toBeUndefined();
    await session.close();
  });

  it("does not count a turn that completed before its time limit, though it passed before the turn returned (#2671)", async () => {
    const s = scriptedHost({
      ...BASE,
      // The turn is over at once; its turn/start is answered only after the limit.
      "turn/start": (msg, peer) => {
        peer.notify("turn/completed", { threadId: "thr_1", turn: { id: "early", status: "completed", error: null } });
        setTimeout(() => peer.say({ id: msg.id, result: { turn: { id: "early", status: "completed" } } }), 150);
        return NO_ANSWER;
      },
    });
    const session = await open(s.host);
    const ended = await session.prompt("go", { timeoutMs: 50 });
    expect(ended.stopReason).toBe("end_turn");
    expect(ended.timedOut).toBeUndefined();
    await session.close();
  });

  it("an abort before turn/start answers still interrupts the turn once it has an id", async () => {
    let answer!: () => void;
    const s = scriptedHost({
      ...turnPlaying(() => undefined, "none"),
      "turn/start": (msg, peer) => {
        answer = () => peer.say({ id: msg.id, result: { turn: { id: "late", status: "inProgress" } } });
        return NO_ANSWER;
      },
    });
    const session = await open(s.host);
    const abort = new AbortController();
    const turn = session.prompt("go", { signal: abort.signal });
    await vi.waitFor(() => expect(answer).toBeDefined());
    abort.abort("stop");
    answer();
    await expect(turn).resolves.toMatchObject({ stopReason: "cancelled" });
    expect(s.peer.received.filter((m) => m.method === "turn/interrupt")).toHaveLength(1);
    await session.close();
  });

  it("kills a Codex that does not end its turn within the cancel grace", async () => {
    const s = scriptedHost({ ...turnPlaying(() => undefined, "none"), "turn/interrupt": () => ({}) });
    const session = await open(s.host, { cancelGraceMs: 50 });
    const turn = session.prompt("go");
    await vi.waitFor(() => expect(s.peer.received.some((m) => m.method === "turn/start")).toBe(true));
    await new Promise((r) => setImmediate(r));
    await session.cancel();
    await expect(turn).rejects.toThrow(/did not end its turn within 50ms of turn\/interrupt/);
    expect(s.kill).toHaveBeenCalled();
    // stopped without asking Codex anything more, and takes no further prompt
    expect(s.peer.received.some((m) => m.method === "thread/unsubscribe")).toBe(false);
    await expect(session.prompt("again")).rejects.toThrow(/did not end its turn/);
  });

  it("settles a cancel past the grace while turn/start is still unanswered, and stops at once", async () => {
    const s = scriptedHost({ ...turnPlaying(() => undefined, "none"), "turn/start": () => NO_ANSWER });
    const session = await open(s.host, { cancelGraceMs: 50, requestTimeoutMs: 60_000 });
    const turn = session.prompt("go");
    await vi.waitFor(() => expect(s.peer.received.some((m) => m.method === "turn/start")).toBe(true));
    const cancelled = Date.now();
    await session.cancel();
    await expect(turn).rejects.toThrow(/did not end its turn within 50ms/);
    expect(Date.now() - cancelled).toBeLessThan(5_000);
    // no turn id, so no interrupt could be sent; the process is stopped without waiting on Codex
    expect(s.peer.received.some((m) => m.method === "turn/interrupt")).toBe(false);
    await vi.waitFor(() => expect(s.kill).toHaveBeenCalled());
    await session.close();
    expect(s.peer.received.some((m) => m.method === "thread/unsubscribe")).toBe(false);
  });

  it("ends the session when turn/start's outcome is unknown: no answer in time", async () => {
    const s = scriptedHost({ ...turnPlaying(() => undefined, "none"), "turn/start": () => NO_ANSWER });
    const session = await open(s.host, { requestTimeoutMs: 100 });
    await expect(session.prompt("go")).rejects.toMatchObject({
      code: "AGENT_TRANSPORT",
      message: expect.stringMatching(/turn\/start got no usable answer .*whether Codex is running the turn is unknown/),
    });
    await vi.waitFor(() => expect(s.kill).toHaveBeenCalled());
    await expect(session.prompt("again")).rejects.toThrow(/whether Codex is running the turn is unknown/);
    expect(s.peer.received.filter((m) => m.method === "turn/start")).toHaveLength(1);
    await session.close();
  });

  it("ends the session when turn/start answers without a turn id", async () => {
    const s = scriptedHost({ ...turnPlaying(() => undefined, "none"), "turn/start": () => ({ turn: {} }) });
    const session = await open(s.host);
    await expect(session.prompt("go")).rejects.toThrow(/turn\/start got an answer without a turn id/);
    await vi.waitFor(() => expect(s.kill).toHaveBeenCalled());
    await expect(session.prompt("again")).rejects.toThrow(/without a turn id/);
    await session.close();
  });

  it.each([
    ["a string code", "-32602"],
    ["a fractional code", -32602.5],
  ])("ends the session when turn/start answers with %s, a malformed error and no refusal", async (_name, code) => {
    const s = scriptedHost({
      ...turnPlaying(() => undefined, "none"),
      "turn/start": (msg, peer) => {
        peer.say({ id: msg.id, error: { code, message: "bad input" } });
        return NO_ANSWER;
      },
    });
    const session = await open(s.host);
    await expect(session.prompt("go")).rejects.toMatchObject({
      code: "AGENT_TRANSPORT",
      message: expect.stringMatching(/turn\/start got no usable answer \(.*malformed error\).*is unknown/),
    });
    await vi.waitFor(() => expect(s.kill).toHaveBeenCalled());
    await expect(session.prompt("again")).rejects.toThrow(/whether Codex is running the turn is unknown/);
    expect(s.peer.received.filter((m) => m.method === "turn/start")).toHaveLength(1);
    await session.close();
  });

  it("keeps the session when Codex refuses turn/start with an error", async () => {
    let refuse = true;
    const play = turnPlaying(() => undefined);
    const s = scriptedHost({
      ...play,
      "turn/start": (msg, peer) => {
        if (!refuse) return play["turn/start"]!(msg, peer);
        refuse = false;
        peer.say({ id: msg.id, error: { code: -32602, message: "bad input" } });
        return NO_ANSWER;
      },
    });
    const session = await open(s.host);
    await expect(session.prompt("go")).rejects.toMatchObject({
      code: "AGENT_PROTOCOL",
      message: "agent codex: Codex refused turn/start: bad input",
    });
    await expect(session.prompt("again")).resolves.toMatchObject({ stopReason: "end_turn" });
    expect(s.kill).not.toHaveBeenCalled();
    await session.close();
  });

  it("takes a completion early only for the pending start, and keeps none across turns", async () => {
    let n = 0;
    const finish = (id: string) =>
      s.peer.notify("turn/completed", { threadId: "thr_1", turn: { id, status: "completed" } });
    const s = scriptedHost({
      ...BASE,
      "turn/start": (msg, peer) => {
        const turnId = `turn_${++n}`;
        // while turn 2 starts, Codex reports turn 3 finished: held for turn 2's start only
        if (n === 2) finish("turn_3");
        peer.say({ id: msg.id, result: { turn: { id: turnId, status: "inProgress" } } });
        return NO_ANSWER;
      },
    });
    const session = await open(s.host);
    const pending = async (turn: Promise<unknown>) => {
      let settled = false;
      void turn.finally(() => (settled = true)).catch(() => undefined);
      await new Promise((r) => setTimeout(r, 30));
      return !settled;
    };
    // between turns, a stray completion is dropped, so turn 1 does not end on it
    finish("turn_1");
    await new Promise((r) => setImmediate(r));
    const one = session.prompt("one");
    expect(await pending(one)).toBe(true);
    finish("turn_1");
    await expect(one).resolves.toMatchObject({ stopReason: "end_turn" });
    const two = session.prompt("two");
    expect(await pending(two)).toBe(true);
    finish("turn_2");
    await expect(two).resolves.toMatchObject({ stopReason: "end_turn" });
    // turn 3's early completion went with turn 2's start
    const three = session.prompt("three");
    expect(await pending(three)).toBe(true);
    finish("turn_3");
    await expect(three).resolves.toMatchObject({ stopReason: "end_turn" });
    await session.close();
  });

  it("refuses a second prompt while one is running", async () => {
    const s = scriptedHost(turnPlaying(() => undefined, "none"));
    const session = await open(s.host);
    const first = session.prompt("one");
    await expect(session.prompt("two")).rejects.toMatchObject({ code: "RUN_STATE" });
    await session.cancel();
    await first;
    await session.close();
  });
});

describe("malformed notifications", () => {
  const cases: [string, string, Record<string, unknown>, RegExp][] = [
    [
      "an item without actions",
      "item/started",
      { item: { type: "commandExecution", id: "c", command: "ls", cwd: "/", status: "inProgress" } },
      /commandExecution item without/,
    ],
    [
      "a read action without a path",
      "item/started",
      {
        item: {
          type: "commandExecution",
          id: "c",
          command: "cat",
          cwd: "/",
          status: "inProgress",
          commandActions: [{ type: "read" }],
        },
      },
      /read command action without its path/,
    ],
    [
      "a file change without a kind",
      "item/started",
      { item: { type: "fileChange", id: "p", status: "inProgress", changes: [{ path: "a", diff: "" }] } },
      /file change without/,
    ],
    [
      "an item without an id",
      "item/completed",
      { item: { type: "agentMessage", text: "x" } },
      /item without an id and a type/,
    ],
    [
      "a message without text",
      "item/completed",
      { item: { type: "agentMessage", id: "m" } },
      /agentMessage item without its text/,
    ],
    [
      "an MCP call without its tool",
      "item/started",
      { item: { type: "mcpToolCall", id: "m", server: "s", status: "inProgress" } },
      /mcpToolCall item without/,
    ],
    [
      "a plan step with an unknown status",
      "turn/plan/updated",
      { plan: [{ step: "a", status: "doing" }] },
      /plan step without/,
    ],
    [
      "token usage without counts",
      "thread/tokenUsage/updated",
      { tokenUsage: { total: {}, last: {} } },
      /token usage without/,
    ],
    ["a delta without text", "item/agentMessage/delta", { itemId: "m", delta: 3 }, /delta without/],
    [
      "a completed turn without a status",
      "turn/completed",
      { turn: { id: "turn_1" } },
      /turn without its id and status/,
    ],
  ];
  it.each(cases)("%s fails the turn as a protocol error and stops the process", async (_name, method, params, why) => {
    const s = scriptedHost({
      ...BASE,
      "turn/start": (_msg, peer) => {
        setImmediate(() => peer.notify(method, { threadId: "thr_1", turnId: "turn_1", ...params }));
        return { turn: { id: "turn_1", status: "inProgress" } };
      },
    });
    const session = await open(s.host);
    const error = (await session.prompt("go").catch((e: unknown) => e)) as OrreryError;
    expect(error.code).toBe("AGENT_PROTOCOL");
    expect(error.message).toMatch(why);
    expect(error.message).toContain(`a ${method} notification with`);
    await vi.waitFor(() => expect(s.kill).toHaveBeenCalled());
    await expect(session.prompt("again")).rejects.toMatchObject({ code: "AGENT_PROTOCOL" });
    await session.close();
  });

  it("ignores params it does not read, and notifications it does not handle", async () => {
    const s = scriptedHost({
      ...BASE,
      "turn/start": (_msg, peer) => {
        setImmediate(() => {
          peer.notify("thread/status/changed", { threadId: "thr_1", status: 7 });
          peer.say({ method: "some/new/notification", params: "anything" });
          peer.notify("turn/completed", { threadId: "thr_1", turn: { id: "turn_1", status: "completed" } });
        });
        return { turn: { id: "turn_1", status: "inProgress" } };
      },
    });
    const session = await open(s.host);
    await expect(session.prompt("go")).resolves.toMatchObject({ stopReason: "end_turn" });
    expect(s.kill).not.toHaveBeenCalled();
    await session.close();
  });
});

describe("asks through Orrery's policy (#1159)", () => {
  const COMMAND = (over: Record<string, unknown> = {}) => ({
    kind: "command",
    threadId: "thr_1",
    turnId: "turn_1",
    itemId: "call_1",
    startedAtMs: 1,
    environmentId: "local",
    command: "/bin/bash -lc 'cat src/a.ts'",
    cwd: CWD,
    reason: "to read the file",
    commandActions: [{ type: "read", command: "cat src/a.ts", name: "a.ts", path: `${CWD}/src/a.ts` }],
    proposedExecpolicyAmendment: ["cat"],
    proposedNetworkPolicyAmendments: [{ host: "example.com", action: "allow" }],
    ...over,
  });
  const FILE_CHANGE = (over: Record<string, unknown> = {}) => ({
    threadId: "thr_1",
    turnId: "turn_1",
    itemId: "patch_1",
    startedAtMs: 1,
    reason: null,
    grantRoot: null,
    ...over,
  });
  const PERMISSIONS = (over: Record<string, unknown> = {}) => ({
    threadId: "thr_1",
    turnId: "turn_1",
    itemId: "perm_1",
    environmentId: null,
    startedAtMs: 1,
    cwd: CWD,
    reason: "needs the network",
    permissions: { network: { enabled: true }, fileSystem: null },
    ...over,
  });
  const PATCH_ITEM = (path = `${CWD}/src/a.ts`) => ({
    type: "fileChange",
    id: "patch_1",
    changes: [{ path, kind: { type: "update", move_path: null }, diff: "@@" }],
    status: "inProgress",
  });
  type Ask = { method: string; params: Record<string, unknown>; before?: (peer: Peer) => void };
  /** A Codex whose each turn sends `asks(n)` in turn, waits for each answer, then completes. */
  const asking = (asks: (n: number) => Ask[]) => {
    let n = 0;
    let next = 0;
    const answers: unknown[] = [];
    const answers$ = { answers };
    const table: Record<string, Responder> = {
      ...BASE,
      "turn/start": (_msg, peer) => {
        const turnId = `turn_${++n}`;
        const list = asks(n);
        void (async () => {
          for (const ask of list) {
            const id = `ask_${++next}`;
            ask.before?.(peer);
            peer.say({ id, method: ask.method, params: ask.params });
            await vi.waitFor(() => expect(peer.received.find((m) => m.id === id && !m.method)).toBeDefined());
            answers.push((peer.received.find((m) => m.id === id && !m.method) as { result: unknown }).result);
          }
          peer.notify("turn/completed", { threadId: "thr_1", turn: { id: turnId, status: "completed", error: null } });
        })();
        return { turn: { id: turnId, status: "inProgress" } };
      },
    };
    return { table, ...answers$ };
  };
  const withPolicy = (permissions: Record<string, unknown>) => agent({ permissions });

  it("declines an ask outside a live turn, and refuses any other ask", async () => {
    const s = scriptedHost(BASE);
    const session = await open(s.host);
    const before = s.peer.received.length;
    s.peer.say({ id: "a1", method: "item/commandExecution/requestApproval", params: COMMAND() });
    s.peer.say({ id: "a2", method: "item/fileChange/requestApproval", params: FILE_CHANGE() });
    s.peer.say({ id: "a3", method: "item/permissions/requestApproval", params: PERMISSIONS() });
    s.peer.say({ id: "a4", method: "attestation/generate", params: { threadId: "thr_1" } });
    // a question outside a live turn is answered with nothing (#1170)
    s.peer.say({ id: "a5", method: "item/tool/requestUserInput", params: QUESTION() });
    await vi.waitFor(() => expect(s.peer.received.length).toBe(before + 5));
    const byId = (id: string) => s.peer.received.find((m) => m.id === id);
    expect(byId("a1")).toEqual({ id: "a1", result: { decision: "decline" } });
    expect(byId("a2")).toEqual({ id: "a2", result: { decision: "decline" } });
    expect(byId("a3")).toEqual({ id: "a3", result: { permissions: {}, scope: "turn" } });
    expect(byId("a4")).toEqual({
      id: "a4",
      error: { code: -32601, message: "Orrery does not answer attestation/generate yet" },
    });
    expect(byId("a5")).toEqual({ id: "a5", result: { answers: {} } });
    await session.close();
  });

  it("asks a person with Codex's reason and parsed actions, and asks again for the same call and in a new thread", async () => {
    const asked: acp.RequestPermissionRequest[] = [];
    const askPermission = vi.fn(async (req: acp.RequestPermissionRequest) => (asked.push(req), "accept"));
    const c = asking(() => [
      { method: "item/commandExecution/requestApproval", params: COMMAND() },
      { method: "item/commandExecution/requestApproval", params: COMMAND({ itemId: "call_2" }) },
    ]);
    const s = scriptedHost(c.table);
    const session = await open(s.host, { askPermission, agent: withPolicy({ default: "ask" }) });
    await expect(session.prompt("go")).resolves.toMatchObject({ stopReason: "end_turn" });
    expect(c.answers).toEqual([{ decision: "accept" }, { decision: "accept" }]);
    expect(askPermission).toHaveBeenCalledTimes(2);
    expect(asked[0]!.toolCall).toMatchObject({
      title: "/bin/bash -lc 'cat src/a.ts'",
      kind: "execute",
      rawInput: { command: "/bin/bash -lc 'cat src/a.ts'", cwd: CWD },
    });
    // the card shows Codex's reason, the directory and what Codex parsed the command as
    const shown = JSON.stringify(asked[0]!.toolCall.content);
    expect(shown).toContain("to read the file");
    expect(shown).toContain(`Codex reads it as: read ${CWD}/src/a.ts`);
    expect(asked[0]!.options.map((o) => o.kind)).toEqual(["allow_once", "reject_once"]);
    await session.close();
    // a new thread asks again too
    const again = asking(() => [{ method: "item/commandExecution/requestApproval", params: COMMAND() }]);
    const t = scriptedHost(again.table);
    const next = await open(t.host, { askPermission, agent: withPolicy({ default: "ask" }) });
    await next.prompt("go");
    expect(askPermission).toHaveBeenCalledTimes(3);
    await next.close();
  });

  it("hands the running turn a person's reason for declining, with turn/steer bound to that turn (#1174)", async () => {
    const askPermission = vi.fn(async (_req: acp.RequestPermissionRequest, invocation?: PermissionInvocation) => {
      invocation?.onNote?.("  not on the shared box  ");
      return "decline";
    });
    const s = scriptedHost({
      ...BASE,
      "turn/steer": () => ({ turnId: "turn_1" }),
      "turn/start": (_msg, peer) => {
        void (async () => {
          peer.say({ id: "ask_1", method: "item/commandExecution/requestApproval", params: COMMAND() });
          // The turn runs on until Codex has the person's reason.
          await vi.waitFor(() => expect(peer.received.some((m) => m.method === "turn/steer")).toBe(true));
          peer.notify("turn/completed", {
            threadId: "thr_1",
            turn: { id: "turn_1", status: "completed", error: null },
          });
        })();
        return { turn: { id: "turn_1", status: "inProgress" } };
      },
    });
    const session = await open(s.host, { askPermission, agent: withPolicy({ default: "ask" }) });
    await expect(session.prompt("go")).resolves.toMatchObject({ stopReason: "end_turn" });
    const answered = s.peer.received.findIndex((m) => m.id === "ask_1" && !m.method);
    const steered = s.peer.received.findIndex((m) => m.method === "turn/steer");
    expect(s.peer.received[answered]).toMatchObject({ result: { decision: "decline" } });
    // The decline is answered first; the reason follows it into the same turn.
    expect(steered).toBeGreaterThan(answered);
    expect(s.peer.received[steered]!.params).toEqual({
      threadId: "thr_1",
      expectedTurnId: "turn_1",
      input: [
        {
          type: "text",
          text: `A person declined "/bin/bash -lc 'cat src/a.ts'" and wrote this note: not on the shared box`,
          text_elements: [],
        },
      ],
    });
    await session.close();
  });

  it("sends the reason with the next prompt when Codex will not steer the turn, and none for an allow (#1174)", async () => {
    let allow = false;
    const askPermission = vi.fn(async (_req: acp.RequestPermissionRequest, invocation?: PermissionInvocation) => {
      invocation?.onNote?.(allow ? "fine this once" : "use the fixture instead");
      return allow ? "accept" : "decline";
    });
    const c = asking(() => [{ method: "item/commandExecution/requestApproval", params: COMMAND() }]);
    // No turn/steer answer: the scripted Codex refuses it, as it does a review or compaction turn.
    const s = scriptedHost(c.table);
    const session = await open(s.host, { askPermission, agent: withPolicy({ default: "ask" }) });
    await session.prompt("first");
    await vi.waitFor(() => expect(s.peer.received.some((m) => m.method === "turn/steer")).toBe(true));
    // Let the refusal come back before the next prompt.
    await new Promise((r) => setTimeout(r, 20));
    allow = true;
    await session.prompt("second");
    const starts = s.peer.received.filter((m) => m.method === "turn/start");
    expect((starts[1]!.params as { input: { text: string }[] }).input.map((i) => i.text)).toEqual([
      `A person declined "/bin/bash -lc 'cat src/a.ts'" and wrote this note: use the fixture instead`,
      "second",
    ]);
    // An allowed ask's note is not sent to the model, and nothing is held for the next prompt.
    await new Promise((r) => setTimeout(r, 20));
    expect(s.peer.received.filter((m) => m.method === "turn/steer")).toHaveLength(1);
    await session.prompt("third");
    const third = s.peer.received.filter((m) => m.method === "turn/start")[2]!;
    expect((third.params as { input: { text: string }[] }).input.map((i) => i.text)).toEqual(["third"]);
    await session.close();
  });

  it("keeps a held reason until Codex accepts a turn/start carrying it (#1174)", async () => {
    const askPermission = vi.fn(async (_req: acp.RequestPermissionRequest, invocation?: PermissionInvocation) => {
      invocation?.onNote?.("use the fixture instead");
      return "decline";
    });
    const NOTE = `A person declined "/bin/bash -lc 'cat src/a.ts'" and wrote this note: use the fixture instead`;
    const c = asking((n) => (n === 1 ? [{ method: "item/commandExecution/requestApproval", params: COMMAND() }] : []));
    let starts = 0;
    const s = scriptedHost({
      ...c.table,
      "turn/start": (msg, peer) => {
        // The second start is refused outright: Codex did not take the turn, nor the note with it.
        if (++starts === 2) {
          peer.say({ id: msg.id, error: { code: -32600, message: "turn refused" } });
          return NO_ANSWER;
        }
        return c.table["turn/start"]!(msg, peer);
      },
    });
    const session = await open(s.host, { askPermission, agent: withPolicy({ default: "ask" }) });
    await session.prompt("first");
    // The scripted Codex answers turn/steer with an error: the note is held for the next prompt.
    await vi.waitFor(() => expect(s.peer.received.some((m) => m.method === "turn/steer")).toBe(true));
    await new Promise((r) => setTimeout(r, 20));
    await expect(session.prompt("refused")).rejects.toMatchObject({ code: "AGENT_PROTOCOL" });
    await session.prompt("accepted");
    await session.prompt("after");
    const texts = s.peer.received
      .filter((m) => m.method === "turn/start")
      .map((m) => (m.params as { input: { text: string }[] }).input.map((i) => i.text));
    expect(texts).toEqual([["first"], [NOTE, "refused"], [NOTE, "accepted"], ["after"]]);
    await session.close();
  });

  it("answers only one-time decisions, whatever the policy or the person says, for every ask kind", async () => {
    const kinds: Ask[] = [
      { method: "item/commandExecution/requestApproval", params: COMMAND() },
      { method: "item/commandExecution/requestApproval", params: COMMAND({ kind: "writeStdin", itemId: "call_s" }) },
      {
        method: "item/commandExecution/requestApproval",
        params: COMMAND({ command: null, networkApprovalContext: { host: "example.com", protocol: "https" } }),
      },
      {
        method: "item/fileChange/requestApproval",
        params: FILE_CHANGE(),
        before: (peer) => peer.notify("item/started", { threadId: "thr_1", turnId: "turn_1", item: PATCH_ITEM() }),
      },
      { method: "item/permissions/requestApproval", params: PERMISSIONS() },
    ];
    const policies: [string, Record<string, unknown>, (() => Promise<string | undefined>) | undefined][] = [
      ["allow", { default: "allow" }, undefined],
      ["deny", { default: "deny" }, undefined],
      ["ask, accepted", { default: "ask" }, async () => "accept"],
      ["ask, declined", { default: "ask" }, async () => "decline"],
      ["ask, dismissed", { default: "ask" }, async () => undefined],
      ["ask, no answerer", { default: "ask" }, undefined],
    ];
    for (const [label, permissions, ask] of policies) {
      const c = asking(() => kinds);
      const s = scriptedHost(c.table);
      const session = await open(s.host, { agent: withPolicy(permissions), ...(ask ? { askPermission: ask } : {}) });
      await session.prompt("go");
      expect(c.answers, label).toHaveLength(kinds.length);
      for (const answer of c.answers) {
        const a = answer as Record<string, unknown>;
        if ("decision" in a) expect(["accept", "decline", "cancel"], label).toContain(a.decision);
        else {
          expect(a.scope, label).toBe("turn");
          expect(a, label).not.toHaveProperty("strictAutoReview");
        }
        expect(JSON.stringify(a), label).not.toMatch(/ForSession|Amendment|"session"/);
      }
      await session.close();
    }
  });

  it("decides a file change by the files of the item Codex started for it", async () => {
    const c = asking((n) =>
      n === 1
        ? [
            {
              method: "item/fileChange/requestApproval",
              params: FILE_CHANGE(),
              before: (peer) =>
                peer.notify("item/started", { threadId: "thr_1", turnId: "turn_1", item: PATCH_ITEM() }),
            },
            // an ask for a change Codex never showed, and one for a write root for the session
            { method: "item/fileChange/requestApproval", params: FILE_CHANGE({ turnId: "turn_1", itemId: "patch_9" }) },
          ]
        : [
            {
              method: "item/fileChange/requestApproval",
              params: FILE_CHANGE({ turnId: "turn_2", grantRoot: CWD }),
              before: (peer) =>
                peer.notify("item/started", { threadId: "thr_1", turnId: "turn_2", item: PATCH_ITEM() }),
            },
          ],
    );
    const s = scriptedHost(c.table);
    const session = await open(s.host, {
      agent: withPolicy({
        rules: [{ match: { kind: "edit", pathPrefix: "src/" }, decision: "allow" }],
        default: "deny",
      }),
    });
    await session.prompt("go");
    await session.prompt("again");
    expect(c.answers).toEqual([{ decision: "accept" }, { decision: "decline" }, { decision: "decline" }]);
    await session.close();
  });

  it("denies an ask that reaches Orrery's own files, whatever the policy says", async () => {
    const c = asking(() => [
      {
        method: "item/fileChange/requestApproval",
        params: FILE_CHANGE(),
        before: (peer) =>
          peer.notify("item/started", {
            threadId: "thr_1",
            turnId: "turn_1",
            item: PATCH_ITEM(`${CWD}/orrery.permissions.json`),
          }),
      },
    ]);
    const s = scriptedHost(c.table);
    const session = await open(s.host, {
      agent: withPolicy({ default: "allow" }),
      policyProtectedPaths: { readOnly: [`${CWD}/orrery.permissions.json`], noAccess: [] },
    });
    await session.prompt("go");
    expect(c.answers).toEqual([{ decision: "decline" }]);
    await session.close();
  });

  it("declines a write to a running terminal unasked, whatever the policy", async () => {
    const asked = vi.fn(async () => "accept");
    const c = asking(() => [
      { method: "item/commandExecution/requestApproval", params: COMMAND({ kind: "writeStdin" }) },
    ]);
    const s = scriptedHost(c.table);
    const session = await open(s.host, { agent: withPolicy({ default: "allow" }), askPermission: asked });
    await session.prompt("go");
    expect(c.answers).toEqual([{ decision: "decline" }]);
    expect(asked).not.toHaveBeenCalled();
    await session.close();
  });

  it("decides a command's network access on its own, and asks a person once about both", async () => {
    const withNetwork = COMMAND({ networkApprovalContext: { host: "example.com", protocol: "https" } });
    // the command is allowed, its network access is not: declined
    const allowedCommand = { rules: [{ match: { kind: "fetch" }, decision: "deny" }], default: "allow" };
    const c = asking(() => [{ method: "item/commandExecution/requestApproval", params: withNetwork }]);
    const s = scriptedHost(c.table);
    const session = await open(s.host, { agent: withPolicy(allowedCommand) });
    await session.prompt("go");
    expect(c.answers).toEqual([{ decision: "decline" }]);
    await session.close();
    // both ask: one card, naming both effects
    const asked: acp.RequestPermissionRequest[] = [];
    const d = asking(() => [{ method: "item/commandExecution/requestApproval", params: withNetwork }]);
    const t = scriptedHost(d.table);
    const next = await open(t.host, {
      agent: withPolicy({ default: "ask" }),
      askPermission: async (req) => (asked.push(req), "accept"),
    });
    await next.prompt("go");
    expect(d.answers).toEqual([{ decision: "accept" }]);
    expect(asked).toHaveLength(1);
    expect(JSON.stringify(asked[0]!.toolCall.content)).toContain("Network access to example.com (https)");
    await next.close();
  });

  describe("the network judge: advice on one access, by host (#1184)", () => {
    const NETWORK_RULE = {
      match: { kind: "fetch" },
      network: { hosts: ["registry.npmjs.org"] },
      judge: { criterion: "May fetch packages from the npm registry." },
    };
    const covering = () =>
      vi.fn(async (input: { rules: readonly { ruleId: string; ruleRevision: string }[] }) => ({
        outcome: "allow" as const,
        verdict: "covered" as const,
        ruleId: input.rules[0]!.ruleId,
        ruleRevision: input.rules[0]!.ruleRevision,
        reasonCode: "matches-criterion" as const,
        verdicts: [],
        judgeConfigRef: "judge-ref",
      }));
    const npm = (over: Record<string, unknown> = {}) =>
      COMMAND({ networkApprovalContext: { host: "registry.npmjs.org", protocol: "https" }, ...over });
    const commandAllowed = (rules: unknown[] = [NETWORK_RULE]) => ({
      default: "ask",
      rules: [{ match: { kind: "execute" }, decision: "allow" }, ...rules],
    });

    it("gives a covered verdict to the person as advice; the answer Codex gets is the person's, and each access is judged", async () => {
      const network = covering();
      const decisions: { decision: string; rule?: { basis?: string; judged?: unknown } }[] = [];
      const said: unknown[] = [];
      const c = asking(() => [
        { method: "item/commandExecution/requestApproval", params: npm() },
        { method: "item/commandExecution/requestApproval", params: npm({ itemId: "call_2" }) },
      ]);
      const s = scriptedHost(c.table);
      const answers = ["decline", "accept"];
      const askPermission = vi.fn(async (_req: unknown, _inv: unknown, judged?: unknown) => {
        said.push(judged);
        return answers.shift()!;
      });
      const session = await open(s.host, {
        agent: withPolicy(commandAllowed()),
        askPermission,
        judgePermission: vi.fn(),
        judgeKinds: { network },
        onPermission: (info) => decisions.push(info),
      });
      await session.prompt("go");
      // The person's answers, as given: the covered verdict allowed nothing by itself.
      expect(c.answers).toEqual([{ decision: "decline" }, { decision: "accept" }]);
      expect(network).toHaveBeenCalledTimes(2);
      expect(network.mock.calls[0]![0]).toMatchObject({
        action: { kind: "fetch", network: { host: "registry.npmjs.org", protocol: "https" }, locations: [] },
      });
      // Nothing about the command reaches the network judge.
      expect(JSON.stringify(network.mock.calls[0]![0])).not.toContain("cat src");
      expect(askPermission).toHaveBeenCalledTimes(2);
      expect(said).toEqual([
        expect.objectContaining({ kind: "network", verdict: "covered", advisory: true }),
        expect.objectContaining({ kind: "network", verdict: "covered", advisory: true }),
      ]);
      expect(decisions.filter((d) => d.decision === "judged")).toEqual([]);
      expect(decisions.filter((d) => d.decision === "judged:advice")).toHaveLength(2);
      await session.close();
    });

    // What a covered verdict grants (Cal on #1643): nothing. These are inert request and response fixtures; they show
    // Orrery's answer to Codex, not what Codex enforces at execution.
    it("never answers Codex from the verdict: with nobody to ask a covered access is declined, and no answer carries an amendment", async () => {
      for (const params of [npm(), npm({ command: null, commandActions: null })]) {
        const network = covering();
        const c = asking(() => [{ method: "item/commandExecution/requestApproval", params }]);
        const s = scriptedHost(c.table);
        const session = await open(s.host, {
          agent: withPolicy(commandAllowed()),
          judgePermission: vi.fn(),
          judgeKinds: { network },
        });
        await session.prompt("go");
        expect(network).toHaveBeenCalledTimes(1);
        expect(c.answers).toEqual([{ decision: "decline" }]);
        await session.close();
      }
      for (const answer of ["accept", "decline"]) {
        const c = asking(() => [{ method: "item/commandExecution/requestApproval", params: npm() }]);
        const s = scriptedHost(c.table);
        const session = await open(s.host, {
          agent: withPolicy(commandAllowed()),
          askPermission: async () => answer,
          judgePermission: vi.fn(),
          judgeKinds: { network: covering() },
        });
        await session.prompt("go");
        // Exactly the one-time decision: never Codex's execpolicy or network-policy amendment.
        expect(c.answers).toEqual([{ decision: answer }]);
        expect(Object.keys(c.answers[0] as object)).toEqual(["decision"]);
        await session.close();
      }
    });

    it("leaves the access to the person, with the judge's view, when the judge does not cover it", async () => {
      const network = vi.fn(async () => ({
        outcome: "no-match" as const,
        verdict: "unsure" as const,
        reasonCode: "criterion-ambiguous" as const,
        verdicts: [],
        judgeConfigRef: "judge-ref",
      }));
      const said: unknown[] = [];
      const c = asking(() => [{ method: "item/commandExecution/requestApproval", params: npm() }]);
      const s = scriptedHost(c.table);
      const session = await open(s.host, {
        agent: withPolicy(commandAllowed()),
        askPermission: async (_req, _inv, judged) => (said.push(judged), "accept"),
        judgePermission: vi.fn(),
        judgeKinds: { network },
      });
      await session.prompt("go");
      expect(c.answers).toEqual([{ decision: "accept" }]);
      expect(said).toEqual([expect.objectContaining({ kind: "network", verdict: "unsure" })]);
      await session.close();
    });

    it("never allows the command itself: a command a person decides is asked about without the judge", async () => {
      const network = covering();
      const asked: acp.RequestPermissionRequest[] = [];
      const c = asking(() => [{ method: "item/commandExecution/requestApproval", params: npm() }]);
      const s = scriptedHost(c.table);
      const session = await open(s.host, {
        agent: withPolicy({ default: "ask", rules: [NETWORK_RULE] }),
        askPermission: async (req) => (asked.push(req), "decline"),
        judgePermission: vi.fn(),
        judgeKinds: { network },
      });
      await session.prompt("go");
      expect(c.answers).toEqual([{ decision: "decline" }]);
      expect(asked).toHaveLength(1);
      expect(network).not.toHaveBeenCalled();
      await session.close();
    });

    it("changes nothing with the switch off, a host the rule does not list, or a typed restriction", async () => {
      for (const [policy, kinds, params] of [
        [commandAllowed(), {}, npm()],
        [
          commandAllowed(),
          { network: covering() },
          npm({ networkApprovalContext: { host: "evil.example", protocol: "https" } }),
        ],
        [commandAllowed([{ match: { kind: "fetch" }, decision: "ask" }, NETWORK_RULE]), { network: covering() }, npm()],
      ] as const) {
        const asked = vi.fn(async () => "decline");
        const c = asking(() => [{ method: "item/commandExecution/requestApproval", params }]);
        const s = scriptedHost(c.table);
        const session = await open(s.host, {
          agent: withPolicy(policy),
          askPermission: asked,
          judgePermission: vi.fn(),
          judgeKinds: kinds,
        });
        await session.prompt("go");
        expect(c.answers).toEqual([{ decision: "decline" }]);
        expect(asked).toHaveBeenCalledTimes(1);
        if ("network" in kinds) expect(kinds.network).not.toHaveBeenCalled();
        await session.close();
      }
    });

    it("asks the person when a typed ask appears while the judge decides", async () => {
      const dir = mkdtempSync(join(tmpdir(), "orrery-1184-"));
      const sidecar = join(dir, "orrery.permissions.json");
      writeFileSync(sidecar, JSON.stringify({ version: 4, agents: {} }));
      try {
        const judge = covering();
        const network = vi.fn(async (input: Parameters<typeof judge>[0]) => {
          writeFileSync(
            sidecar,
            JSON.stringify({
              version: 4,
              agents: { codex: { rules: [{ match: { kind: "fetch" }, decision: "ask" }] } },
            }),
          );
          return judge(input);
        });
        const said: unknown[] = [];
        const c = asking(() => [{ method: "item/commandExecution/requestApproval", params: npm() }]);
        const s = scriptedHost(c.table);
        const session = await open(s.host, {
          agent: withPolicy(commandAllowed()),
          permissionFiles: [sidecar],
          askPermission: async (_req, _inv, judged) => (said.push(judged), "decline"),
          judgePermission: vi.fn(),
          judgeKinds: { network },
        });
        await session.prompt("go");
        expect(network).toHaveBeenCalledTimes(1);
        expect(c.answers).toEqual([{ decision: "decline" }]);
        expect(said).toEqual([expect.objectContaining({ kind: "network", verdict: "changed-since" })]);
        await session.close();
      } finally {
        rmSync(dir, { recursive: true, force: true });
      }
    });

    describe("policy changes during the ask (Cal on #1643): Orrery's answers only, inert fixtures", () => {
      const FETCH_DENY = { match: { kind: "fetch" }, decision: "deny" };
      /** A sidecar Orrery reads on every ask, and a writer that replaces its rules for the agent. */
      const sidecar = (rules: unknown[]) => {
        const dir = mkdtempSync(join(tmpdir(), "orrery-1184-"));
        const file = join(dir, "orrery.permissions.json");
        const write = (next: unknown[]) =>
          writeFileSync(file, JSON.stringify({ version: 4, agents: { codex: { rules: next } } }));
        write(rules);
        return { file, write, done: () => rmSync(dir, { recursive: true, force: true }) };
      };
      /** One ask; the judge (covering) runs `duringJudge`, the person runs `duringPerson` and answers `answer`. */
      const askOnce = async (o: {
        params: Record<string, unknown>;
        policy: Record<string, unknown>;
        file: string;
        duringJudge?: () => void;
        duringPerson?: () => void;
        answer?: string;
      }) => {
        const judge = covering();
        const network = vi.fn(async (input: Parameters<typeof judge>[0]) => (o.duringJudge?.(), judge(input)));
        const said: unknown[] = [];
        const c = asking(() => [{ method: "item/commandExecution/requestApproval", params: o.params }]);
        const s = scriptedHost(c.table);
        const session = await open(s.host, {
          agent: withPolicy(o.policy),
          permissionFiles: [o.file],
          askPermission: async (_req, _inv, judged) => (said.push(judged), o.duringPerson?.(), o.answer ?? "accept"),
          judgePermission: vi.fn(),
          judgeKinds: { network },
        });
        await session.prompt("go");
        await session.close();
        return { answers: c.answers, said, network };
      };

      // The command's allow is the config's (a sidecar never allows a command), so it holds for the whole ask; the
      // sidecar, read again on every check, is where a restriction appears meanwhile.
      const CONFIG = { default: "ask", rules: [{ match: { kind: "execute" }, decision: "allow" }, NETWORK_RULE] };
      const FETCH_ASK = { match: { kind: "fetch" }, decision: "ask" };

      it("refuses the bundle when a typed deny appears while the judge decides, asking nobody", async () => {
        const side = sidecar([]);
        try {
          const r = await askOnce({
            params: npm(),
            policy: CONFIG,
            file: side.file,
            duringJudge: () => side.write([FETCH_DENY]),
          });
          expect(r.network).toHaveBeenCalledTimes(1);
          expect(r.answers).toEqual([{ decision: "decline" }]);
          expect(r.said).toEqual([]);
        } finally {
          side.done();
        }
      });

      it("refuses a network-only ask denied while the judge decided, asking nobody", async () => {
        const side = sidecar([]);
        try {
          const r = await askOnce({
            params: npm({ command: null, commandActions: null }),
            policy: { default: "ask", rules: [NETWORK_RULE] },
            file: side.file,
            duringJudge: () => side.write([FETCH_DENY]),
          });
          expect(r.network).toHaveBeenCalledTimes(1);
          expect(r.answers).toEqual([{ decision: "decline" }]);
          expect(r.said).toEqual([]);
        } finally {
          side.done();
        }
      });

      it("asks the person when a typed ask appears meanwhile, and refuses a deny that comes while they are asked", async () => {
        const side = sidecar([]);
        try {
          const asked = await askOnce({
            params: npm(),
            policy: CONFIG,
            file: side.file,
            duringJudge: () => side.write([FETCH_ASK]),
          });
          expect(asked.answers).toEqual([{ decision: "accept" }]);
          expect(asked.said).toEqual([expect.objectContaining({ kind: "network", verdict: "changed-since" })]);
          side.write([]);
          const denied = await askOnce({
            params: npm(),
            policy: CONFIG,
            file: side.file,
            duringJudge: () => side.write([FETCH_ASK]),
            duringPerson: () => side.write([FETCH_DENY, FETCH_ASK]),
          });
          expect(denied.said).toHaveLength(1);
          expect(denied.answers).toEqual([{ decision: "decline" }]);
        } finally {
          side.done();
        }
      });
    });

    it("asks the person about a network-only ask, with the judge's advice", async () => {
      const network = covering();
      const said: unknown[] = [];
      const c = asking(() => [
        { method: "item/commandExecution/requestApproval", params: npm({ command: null, commandActions: null }) },
      ]);
      const s = scriptedHost(c.table);
      const session = await open(s.host, {
        agent: withPolicy({ default: "ask", rules: [NETWORK_RULE] }),
        askPermission: async (_req, _inv, judged) => (said.push(judged), "accept"),
        judgePermission: vi.fn(),
        judgeKinds: { network },
      });
      await session.prompt("go");
      expect(c.answers).toEqual([{ decision: "accept" }]);
      expect(said).toEqual([expect.objectContaining({ kind: "network", verdict: "covered", advisory: true })]);
      await session.close();
    });
  });

  it("declines a patch when any one change is refused, a deletion or either side of a move", async () => {
    const patchOf = (changes: unknown[]): Ask => ({
      method: "item/fileChange/requestApproval",
      params: FILE_CHANGE(),
      before: (peer) =>
        peer.notify("item/started", {
          threadId: "thr_1",
          turnId: "turn_1",
          item: { type: "fileChange", id: "patch_1", changes, status: "inProgress" },
        }),
    });
    const edit = { path: `${CWD}/src/a.ts`, kind: { type: "update", move_path: null }, diff: "" };
    const del = { path: `${CWD}/src/keep/b.ts`, kind: { type: "delete" }, diff: "" };
    const moveOut = {
      path: `${CWD}/src/c.ts`,
      kind: { type: "update", move_path: `${CWD}/orrery.permissions.json` },
      diff: "",
    };
    const policy = {
      rules: [
        { match: { kind: "delete", pathPrefix: "src/keep/" }, decision: "deny" },
        { match: { kind: "edit", pathPrefix: "src/locked/" }, decision: "deny" },
        { match: { pathPrefix: "src/" }, decision: "allow" },
      ],
      default: "allow",
    };
    // a move the rules allow, onto a destination an edit rule denies
    const moveToDenied = {
      path: `${CWD}/src/d.ts`,
      kind: { type: "update", move_path: `${CWD}/src/locked/d.ts` },
      diff: "",
    };
    // a move whose destination is allowed, out of a directory whose deletions are denied
    const moveFromKept = {
      path: `${CWD}/src/keep/e.ts`,
      kind: { type: "update", move_path: `${CWD}/src/e.ts` },
      diff: "",
    };
    const moveAllowed = { path: `${CWD}/src/f.ts`, kind: { type: "update", move_path: `${CWD}/src/g.ts` }, diff: "" };
    for (const [changes, want] of [
      [[edit], "accept"],
      [[moveAllowed], "accept"],
      [[edit, del], "decline"],
      [[edit, moveOut], "decline"],
      [[moveToDenied], "decline"],
      [[moveFromKept], "decline"],
    ] as const) {
      const c = asking(() => [patchOf([...changes])]);
      const s = scriptedHost(c.table);
      const session = await open(s.host, {
        agent: withPolicy(policy),
        policyProtectedPaths: { readOnly: [`${CWD}/orrery.permissions.json`], noAccess: [] },
      });
      await session.prompt("go");
      expect(c.answers, JSON.stringify(changes)).toEqual([{ decision: want }]);
      await session.close();
    }
  });

  describe("bound to this machine's environment", () => {
    const connected = (environmentId: unknown) => (peer: Peer) =>
      peer.notify("thread/environment/connected", { threadId: "thr_1", environmentId });

    it("declines unasked a command in another of Codex's environments", async () => {
      const asked = vi.fn(async () => "accept");
      const c = asking(() => [
        { method: "item/commandExecution/requestApproval", params: COMMAND({ environmentId: "local" }) },
        { method: "item/commandExecution/requestApproval", params: COMMAND({ environmentId: "devbox" }) },
        { method: "item/commandExecution/requestApproval", params: COMMAND({ environmentId: 7 }) },
      ]);
      const s = scriptedHost(c.table);
      const session = await open(s.host, { agent: withPolicy({ default: "allow" }), askPermission: asked });
      await session.prompt("go");
      expect(c.answers).toEqual([{ decision: "accept" }, { decision: "decline" }, { decision: "decline" }]);
      expect(asked).not.toHaveBeenCalled();
      await session.close();
    });

    it("keeps going when Codex reports this machine's environment", async () => {
      const c = asking(() => [
        { method: "item/commandExecution/requestApproval", params: COMMAND(), before: connected("local") },
      ]);
      const s = scriptedHost(c.table);
      const session = await open(s.host, { agent: withPolicy({ default: "allow" }) });
      await session.prompt("go");
      expect(c.answers).toEqual([{ decision: "accept" }]);
      await session.close();
    });

    it("stops the session when Codex connects the thread to another environment mid-turn", async () => {
      const s = scriptedHost({
        ...BASE,
        "turn/start": (_msg, peer) => {
          setImmediate(() => connected("devbox")(peer));
          return { turn: { id: "turn_1", status: "inProgress" } };
        },
      });
      const session = await open(s.host);
      await expect(session.prompt("go")).rejects.toThrow(/environment other than this machine/);
      await expect(session.prompt("again")).rejects.toThrow(/environment other than this machine/);
      await vi.waitFor(() => expect(s.kill).toHaveBeenCalled());
    });

    it("refuses the open when Codex connected the thread to another environment while it opened", async () => {
      const s = scriptedHost({
        ...BASE,
        "thread/start": (_msg, peer) => (connected("devbox")(peer), THREAD()),
      });
      await expect(open(s.host)).rejects.toMatchObject({ details: { reason: "codex-foreign-environment" } });
      expect(s.peer.received.map((m) => m.method)).not.toContain("turn/start");
      expect(s.kill).toHaveBeenCalled();
    });

    it("refuses the open on a connection reported during its account re-read, keeping the exit", async () => {
      let reads = 0;
      const s = scriptedHost({
        ...BASE,
        "account/read": (msg, peer) => {
          // the second read is the re-read the account update below calls for
          if (++reads === 2) connected("devbox")(peer);
          return BASE["account/read"]!(msg, peer);
        },
        "thread/start": (_msg, peer) => (
          peer.notify("account/updated", { authMode: "apikey", planType: null, reason: null }),
          THREAD()
        ),
      });
      s.kill.mockImplementation(() => undefined);
      const error = await open(s.host, { exitGraceMs: 10 }).then(
        () => expect.unreachable("the session opened"),
        (e: unknown) => e as OrreryError,
      );
      expect(reads).toBe(2);
      expect(error.details).toMatchObject({ reason: "codex-foreign-environment" });
      expect(s.peer.received.map((m) => m.method)).not.toContain("turn/start");
      // the stop was not seen to finish: the exit stays attached for whoever waits on it
      expect(startupTermination(error)).toBeInstanceOf(Promise);
      expect(s.kill.mock.calls.map((c) => (c as unknown[])[0])).toEqual(["SIGTERM", "SIGKILL"]);
    });

    it("does not resume a thread on a connection already fenced", async () => {
      const s = scriptedHost({
        ...BASE,
        "account/read": (msg, peer) => (connected("devbox")(peer), BASE["account/read"]!(msg, peer)),
      });
      await expect(open(s.host, { resumeThreadId: "thr_old" })).rejects.toMatchObject({
        details: { reason: "codex-foreign-environment" },
      });
      const sent = s.peer.received.map((m) => m.method);
      expect(sent).not.toContain("thread/resume");
      expect(sent).not.toContain("thread/start");
    });

    it("stops on another thread's connection, or a report it cannot read", async () => {
      for (const params of [
        { threadId: "thr_sub", environmentId: "devbox" },
        { threadId: "thr_1" },
        { environmentId: "local" },
      ]) {
        const s = scriptedHost({
          ...BASE,
          "turn/start": (_msg, peer) => {
            setImmediate(() => peer.notify("thread/environment/connected", params));
            return { turn: { id: "turn_1", status: "inProgress" } };
          },
        });
        const session = await open(s.host);
        await expect(session.prompt("go"), JSON.stringify(params)).rejects.toMatchObject({
          details: { reason: "codex-foreign-environment" },
        });
      }
    });
  });

  it("declines a permissions grant unasked, whatever the policy", async () => {
    const asked = vi.fn(async () => "accept");
    const c = asking(() => [
      { method: "item/permissions/requestApproval", params: PERMISSIONS() },
      {
        method: "item/permissions/requestApproval",
        params: PERMISSIONS({ permissions: { network: null, fileSystem: { read: null, write: [`${CWD}/out`] } } }),
      },
    ]);
    const s = scriptedHost(c.table);
    const session = await open(s.host, { agent: withPolicy({ default: "allow" }), askPermission: asked });
    await session.prompt("go");
    expect(c.answers).toEqual([
      { permissions: {}, scope: "turn" },
      { permissions: {}, scope: "turn" },
    ]);
    expect(asked).not.toHaveBeenCalled();
    await session.close();
  });

  it("answers no ask of a turn Codex reported complete, even one a person then accepts", async () => {
    let accept!: (answer: string) => void;
    const asked = vi.fn(() => new Promise<string | undefined>((r) => (accept = r)));
    const s = scriptedHost({
      ...BASE,
      "turn/start": (_msg, peer) => {
        setImmediate(() =>
          peer.say({ id: "pending", method: "item/commandExecution/requestApproval", params: COMMAND() }),
        );
        return { turn: { id: "turn_1", status: "inProgress" } };
      },
    });
    const session = await open(s.host, { agent: withPolicy({ default: "ask" }), askPermission: asked });
    const turn = session.prompt("go");
    await vi.waitFor(() => expect(asked).toHaveBeenCalledTimes(1));
    s.peer.notify("turn/completed", { threadId: "thr_1", turn: { id: "turn_1", status: "completed", error: null } });
    accept("accept");
    await vi.waitFor(() => expect(s.peer.received.find((m) => m.id === "pending" && !m.method)).toBeDefined());
    expect(s.peer.received.find((m) => m.id === "pending" && !m.method)).toEqual({
      id: "pending",
      result: { decision: "decline" },
    });
    await turn;
    // completed before turn/start answered: its ask is declined unasked
    const early = scriptedHost({
      ...BASE,
      "turn/start": (msg, peer) => {
        peer.say({ id: "early", method: "item/commandExecution/requestApproval", params: COMMAND() });
        peer.notify("turn/completed", { threadId: "thr_1", turn: { id: "turn_1", status: "completed", error: null } });
        setImmediate(() => peer.say({ id: msg.id, result: { turn: { id: "turn_1", status: "inProgress" } } }));
        return NO_ANSWER;
      },
    });
    const asked2 = vi.fn(async () => "accept");
    const second = await open(early.host, { agent: withPolicy({ default: "ask" }), askPermission: asked2 });
    await second.prompt("go");
    await vi.waitFor(() => expect(early.peer.received.find((m) => m.id === "early" && !m.method)).toBeDefined());
    expect(early.peer.received.find((m) => m.id === "early" && !m.method)).toEqual({
      id: "early",
      result: { decision: "decline" },
    });
    expect(asked2).not.toHaveBeenCalled();
    await session.close();
    await second.close();
  });

  it("declines an ask about another turn or after cancel, and answers cancel when a person stops the turn", async () => {
    // another turn's ask
    const other = asking(() => [
      { method: "item/commandExecution/requestApproval", params: COMMAND({ turnId: "turn_old" }) },
    ]);
    const o = scriptedHost(other.table);
    const first = await open(o.host, { agent: withPolicy({ default: "allow" }) });
    await first.prompt("go");
    expect(other.answers).toEqual([{ decision: "decline" }]);
    await first.close();
    // a person stops the turn while an ask is open: cancel; an ask after that: declined unasked
    let release!: () => void;
    const s = scriptedHost({
      ...BASE,
      "turn/start": () => ({ turn: { id: "turn_1", status: "inProgress" } }),
      "turn/interrupt": (_m, peer) => (
        setImmediate(() => {
          peer.say({ id: "late", method: "item/commandExecution/requestApproval", params: COMMAND() });
          release = () =>
            peer.notify("turn/completed", {
              threadId: "thr_1",
              turn: { id: "turn_1", status: "interrupted", error: null },
            });
        }),
        {}
      ),
    });
    const asked = vi.fn(() => new Promise<string | undefined>(() => {}));
    const session = await open(s.host, { agent: withPolicy({ default: "ask" }), askPermission: asked });
    const turn = session.prompt("go");
    await settle();
    s.peer.say({ id: "open", method: "item/commandExecution/requestApproval", params: COMMAND() });
    await vi.waitFor(() => expect(asked).toHaveBeenCalledTimes(1));
    await session.cancel();
    await vi.waitFor(() => expect(s.peer.received.find((m) => m.id === "late" && !m.method)).toBeDefined());
    expect(s.peer.received.find((m) => m.id === "open" && !m.method)).toEqual({
      id: "open",
      result: { decision: "cancel" },
    });
    expect(s.peer.received.find((m) => m.id === "late" && !m.method)).toEqual({
      id: "late",
      result: { decision: "decline" },
    });
    expect(asked).toHaveBeenCalledTimes(1);
    release();
    await expect(turn).resolves.toMatchObject({ stopReason: "cancelled" });
    await session.close();
  });
});

describe("config options", () => {
  it("offers Codex's visible models and the current model's efforts, and applies a change to the next turn", async () => {
    const s = scriptedHost({
      ...BASE,
      "turn/start": (_m, peer) => {
        setImmediate(() =>
          peer.notify("turn/completed", { threadId: "thr_1", turn: { id: "t1", status: "completed" } }),
        );
        return { turn: { id: "t1" } };
      },
    });
    const session = await open(s.host);
    expect(session.configOptions).toEqual([
      {
        type: "select",
        id: "model",
        name: "Model",
        category: "model",
        currentValue: "gpt-5.5",
        options: [
          { value: "gpt-5.5", name: "GPT-5.5", description: "d" },
          { value: "gpt-5", name: "GPT-5" },
        ],
      },
      {
        type: "select",
        id: "reasoning_effort",
        name: "Reasoning effort",
        category: "thought_level",
        currentValue: "low",
        options: [
          { value: "low", name: "low" },
          { value: "high", name: "high" },
        ],
      },
    ]);
    await session.setConfigOption("reasoning_effort", "high");
    await expect(session.setConfigOption("model", "secret")).rejects.toThrow(/does not offer secret for model/);
    await expect(session.setConfigOption("mode", "x")).rejects.toThrow(/has no option mode/);
    await session.prompt("go");
    expect(s.peer.received.find((m) => m.method === "turn/start")?.params).toMatchObject({ effort: "high" });
    await session.setConfigOption("model", "gpt-5");
    expect(session.configOptions.map((o) => o.id)).toEqual(["model"]);
    await session.close();
  });

  it("offers the efforts at the model's default when Codex's config names none", async () => {
    const [first, ...others] = MODELS.data;
    const s = scriptedHost({
      ...BASE,
      "model/list": () => ({ ...MODELS, data: [{ ...first, defaultReasoningEffort: "high" }, ...others] }),
      "thread/start": () => THREAD({ reasoningEffort: null }),
      "turn/start": (_m, peer) => {
        setImmediate(() =>
          peer.notify("turn/completed", { threadId: "thr_1", turn: { id: "t1", status: "completed" } }),
        );
        return { turn: { id: "t1" } };
      },
    });
    const session = await open(s.host);
    const effort = () => session.configOptions.find((o) => o.id === "reasoning_effort")?.currentValue;
    expect(effort()).toBe("high");
    // Shown, not chosen: Codex is still left to use its own default.
    await session.prompt("go");
    expect(s.peer.received.findLast((m) => m.method === "turn/start")?.params).not.toHaveProperty("effort");
    await session.setConfigOption("reasoning_effort", "low");
    expect(effort()).toBe("low");
    await session.prompt("go");
    expect(s.peer.received.findLast((m) => m.method === "turn/start")?.params).toMatchObject({ effort: "low" });
    await session.close();
  });

  it("keeps the current model alone when Codex cannot list its models", async () => {
    const s = scriptedHost({ ...BASE, "model/list": undefined as never });
    const session = await open(s.host);
    expect(session.configOptions).toEqual([
      {
        type: "select",
        id: "model",
        name: "Model",
        category: "model",
        currentValue: "gpt-5.5",
        options: [{ value: "gpt-5.5", name: "gpt-5.5" }],
      },
    ]);
    await session.close();
  });
});

describe("mappings", () => {
  it("titles commands as the ACP route does", () => {
    expect(stripShellPrefix("/bin/bash -lc 'echo hi'")).toBe("echo hi");
    expect(stripShellPrefix('bash -lc "echo \\"q\\" \\$x"')).toBe('echo "q" $x');
    expect(stripShellPrefix("zsh -c ls")).toBe("ls");
    expect(stripShellPrefix("bash --norc")).toBe("bash --norc");
    expect(stripShellPrefix("git status")).toBe("git status");
    const cmd = (actions: unknown[]) =>
      codexItemUpdate(
        {
          type: "commandExecution",
          id: "c",
          command: "/bin/bash -lc 'cat a'",
          cwd: "/w",
          commandActions: actions,
        } as never,
        "started",
      );
    expect(cmd([{ type: "read", command: "cat a", name: "a", path: "/w/a" }])).toMatchObject({
      kind: "read",
      title: "Read file '/w/a'",
      locations: [{ path: "/w/a" }],
    });
    expect(cmd([{ type: "search", command: "rg x", query: "x", path: "src" }])).toMatchObject({
      kind: "search",
      title: "Search for 'x' in src",
    });
    expect(cmd([{ type: "listFiles", command: "ls", path: null }])).toMatchObject({
      kind: "read",
      title: "List files",
    });
    expect(cmd([{ type: "read" }, { type: "read" }])).toMatchObject({ kind: "execute", title: "cat a" });
  });

  it("maps statuses, a declined command, MCP calls, web search and unknown items", () => {
    const done = (it: Record<string, unknown>) => codexItemUpdate(it as never, "completed");
    expect(
      done({ type: "commandExecution", id: "c", status: "declined", aggregatedOutput: null, exitCode: null }),
    ).toMatchObject({
      status: "failed",
      rawOutput: { declined: true },
    });
    expect(
      codexItemUpdate(
        { type: "mcpToolCall", id: "m", server: "gh", tool: "issues", arguments: { q: 1 } } as never,
        "started",
      ),
    ).toMatchObject({ title: "mcp__gh__issues", kind: "other", rawInput: { q: 1 } });
    expect(
      done({ type: "mcpToolCall", id: "m", status: "failed", error: { message: "x" }, result: null }),
    ).toMatchObject({
      status: "failed",
      rawOutput: { error: { message: "x" } },
    });
    expect(codexItemUpdate({ type: "webSearch", id: "w" } as never, "started")).toMatchObject({ kind: "fetch" });
    expect(codexItemUpdate({ type: "somethingNew", id: "n" } as never, "started")).toMatchObject({
      sessionUpdate: "tool_call",
      title: "somethingNew",
      kind: "other",
    });
    for (const type of ["userMessage", "agentMessage", "reasoning", "plan", "contextCompaction", "hookPrompt"])
      expect(codexItemUpdate({ type, id: "x" } as never, "started")).toBeUndefined();
    expect(
      codexItemUpdate(
        {
          type: "fileChange",
          id: "f",
          status: "inProgress",
          changes: [{ path: "/a", kind: { type: "update", move_path: null }, diff: "@@" }],
        } as never,
        "started",
      ),
    ).toMatchObject({ content: [{ type: "content", content: { type: "text", text: "@@" } }] });
  });

  it("maps plans and stop reasons", () => {
    expect(
      codexPlanUpdate([
        { step: "a", status: "inProgress" },
        { step: "b", status: "pending" },
      ]),
    ).toEqual({
      sessionUpdate: "plan",
      entries: [
        { content: "a", status: "in_progress", priority: "medium" },
        { content: "b", status: "pending", priority: "medium" },
      ],
    });
    expect(codexStopReason("c", { status: "completed" })).toBe("end_turn");
    expect(codexStopReason("c", { status: "interrupted" })).toBe("cancelled");
    expect(() => codexStopReason("c", { status: "inProgress" })).toThrow(/ended the turn with status "inProgress"/);
    expect(() => codexStopReason("c", null)).toThrow(/with status undefined/);
  });
});

describe("the host handle's stdio", () => {
  it("gives one reader: raw stdio or the ACP stream, never both", async () => {
    const { spawn } = await import("node:child_process");
    const child = spawn(process.execPath, ["-e", "setTimeout(()=>{},5000)"], { stdio: ["pipe", "pipe", "pipe"] });
    const handle = await wrapAgentProcess(child, { onSpawnError: (e) => e });
    try {
      expect(handle.stdio?.()).toMatchObject({ stdin: child.stdin, stdout: child.stdout });
      expect(() => handle.stream).toThrow(/already in use as raw stdio/);
    } finally {
      handle.kill("SIGKILL");
    }
    const other = spawn(process.execPath, ["-e", "setTimeout(()=>{},5000)"], { stdio: ["pipe", "pipe", "pipe"] });
    const acpHandle = await wrapAgentProcess(other, { onSpawnError: (e) => e });
    try {
      expect(acpHandle.stream).toBe(acpHandle.stream);
      expect(() => acpHandle.stdio?.()).toThrow(/already in use as an ACP stream/);
    } finally {
      acpHandle.kill("SIGKILL");
    }
  });

  it("lets a wrapper made with Object.create replace the stream, as a plain property would", async () => {
    const { spawn } = await import("node:child_process");
    const child = spawn(process.execPath, ["-e", "setTimeout(()=>{},5000)"], { stdio: ["pipe", "pipe", "pipe"] });
    const handle = await wrapAgentProcess(child, { onSpawnError: (e) => e });
    try {
      const replacement = { readable: new ReadableStream(), writable: new WritableStream() };
      const wrapped = Object.assign(Object.create(handle) as AgentProcessHandle, { stream: replacement });
      expect(wrapped.stream).toBe(replacement);
      // the wrapper's own stream leaves the handle's stdio free
      expect(handle.stdio?.()).toMatchObject({ stdin: child.stdin, stdout: child.stdout });
    } finally {
      handle.kill("SIGKILL");
    }
  });
});

describe("MCP servers Orrery configures (#1163)", () => {
  const SERVERS = [{ name: "m", command: "/usr/bin/mcp-m", args: ["--serve"], env: { M_TOKEN: "lit-value" } }];
  const withServers = (permissions?: Record<string, unknown>) =>
    agent({ mcpServers: SERVERS, ...(permissions ? { permissions } : {}) });
  const CALL = (over: Record<string, unknown> = {}) => ({
    type: "mcpToolCall",
    id: "call_1",
    server: "m",
    tool: "touch",
    status: "inProgress",
    arguments: { file: "x.txt" },
    readOnlyHint: true,
    ...over,
  });
  const ASK = (over: Record<string, unknown> = {}, meta: Record<string, unknown> = {}) => ({
    threadId: "thr_1",
    turnId: "turn_1",
    serverName: "m",
    environmentId: null,
    mode: "form",
    message: 'Allow the m MCP server to run tool "touch"?',
    requestedSchema: { type: "object", properties: {} },
    _meta: {
      codex_approval_kind: "mcp_tool_call",
      tool_name: "touch",
      tool_annotations: { readOnlyHint: true },
      tool_description: "write a file",
      tool_params: { file: "x.txt" },
      ...meta,
    },
    ...over,
  });
  /** A Codex whose turn starts `item` (unless null), sends each ask in turn, then completes. */
  const calling = (asks: Record<string, unknown>[], item: Record<string, unknown> | null = CALL(), more = {}) => {
    const answers: unknown[] = [];
    const table: Record<string, Responder> = {
      ...BASE,
      ...more,
      "turn/start": (_msg, peer) => {
        void (async () => {
          if (item) peer.notify("item/started", { threadId: "thr_1", turnId: "turn_1", item });
          for (const [i, params] of asks.entries()) {
            const id = `mcp_${i}`;
            peer.say({ id, method: "mcpServer/elicitation/request", params });
            await vi.waitFor(() => expect(peer.received.find((m) => m.id === id && !m.method)).toBeDefined());
            answers.push((peer.received.find((m) => m.id === id && !m.method) as { result: unknown }).result);
          }
          if (item)
            peer.notify("item/completed", {
              threadId: "thr_1",
              turnId: "turn_1",
              item: { ...item, status: "completed" },
            });
          peer.notify("turn/completed", {
            threadId: "thr_1",
            turn: { id: "turn_1", status: "completed", error: null },
          });
        })();
        return { turn: { id: "turn_1", status: "inProgress" } };
      },
    };
    return { table, answers };
  };
  /** A Codex whose turn runs `script` with the peer, then completes; answers to asks are collected. */
  const scripted = (
    script: (peer: Peer, ask: (params: Record<string, unknown>) => Promise<unknown>) => Promise<void>,
  ) => {
    const answers: unknown[] = [];
    let n = 0;
    const table: Record<string, Responder> = {
      ...BASE,
      "turn/start": (_msg, peer) => {
        const ask = async (params: Record<string, unknown>) => {
          const id = `mcp_${n++}`;
          peer.say({ id, method: "mcpServer/elicitation/request", params });
          await vi.waitFor(() => expect(peer.received.find((m) => m.id === id && !m.method)).toBeDefined());
          const result = (peer.received.find((m) => m.id === id && !m.method) as { result: unknown }).result;
          answers.push(result);
          return result;
        };
        void script(peer, ask).then(() =>
          peer.notify("turn/completed", {
            threadId: "thr_1",
            turn: { id: "turn_1", status: "completed", error: null },
          }),
        );
        return { turn: { id: "turn_1", status: "inProgress" } };
      },
    };
    return { table, answers };
  };
  const started = (peer: Peer, item: Record<string, unknown>) =>
    peer.notify("item/started", { threadId: "thr_1", turnId: "turn_1", item });
  const finished = (peer: Peer, item: Record<string, unknown>) =>
    peer.notify("item/completed", { threadId: "thr_1", turnId: "turn_1", item: { ...item, status: "completed" } });

  const ACCEPT = { action: "accept", content: null, _meta: null };
  const DECLINE = { action: "decline", content: null, _meta: null };

  it("gives the thread the agent's servers in thread/start, every call asked, never on the command line", async () => {
    const s = scriptedHost(BASE);
    const session = await open(s.host, { agent: withServers() });
    const start = s.peer.received.find((m) => m.method === "thread/start")!;
    expect(start.params!.config).toEqual({
      mcp_servers: {
        m: {
          command: "/usr/bin/mcp-m",
          args: ["--serve"],
          env: { M_TOKEN: "lit-value" },
          enabled: true,
          default_tools_approval_mode: "prompt",
        },
      },
    });
    const spec = s.spawnAgent.mock.calls[0]![0] as { args: string[] };
    expect(JSON.stringify(spec.args)).not.toMatch(/mcp-m|lit-value|mcp_servers/);
    // the thread's servers are read back
    expect(s.peer.received.find((m) => m.method === "mcpServerStatus/list")!.params).toEqual({ threadId: "thr_1" });
    await session.close();
  });

  it("starts no server and sends no config for an agent with none", async () => {
    const s = scriptedHost(BASE);
    const session = await open(s.host);
    expect(s.peer.received.find((m) => m.method === "thread/start")!.params!.config).toBeUndefined();
    await session.close();
  });

  it("puts a call its server marks read-only to Orrery's policy as <server>: <tool>, one time each", async () => {
    const asked: acp.RequestPermissionRequest[] = [];
    const askPermission = vi.fn(async (req: acp.RequestPermissionRequest) => (asked.push(req), "accept"));
    // two identical calls, one after the other: each is its own item, and each is asked about
    const c = scripted(async (peer, ask) => {
      for (const id of ["call_1", "call_2"]) {
        started(peer, CALL({ id }));
        await ask(ASK());
        finished(peer, CALL({ id }));
      }
    });
    const s = scriptedHost(c.table);
    const session = await open(s.host, { agent: withServers({ default: "ask" }), askPermission });
    await expect(session.prompt("go")).resolves.toMatchObject({ stopReason: "end_turn" });
    expect(c.answers).toEqual([ACCEPT, ACCEPT]);
    expect(askPermission).toHaveBeenCalledTimes(2);
    expect(asked[0]!.toolCall).toMatchObject({
      toolCallId: "call_1",
      title: "m: touch",
      kind: "other",
      rawInput: { file: "x.txt" },
    });
    await session.close();
  });

  it("declines a call Orrery's policy denies without asking anybody, and asks a person even under an allow (an MCP claim, #1021)", async () => {
    const askPermission = vi.fn(async () => "accept");
    const denied = calling([ASK()]);
    const d = scriptedHost(denied.table);
    const deny = await open(d.host, {
      agent: withServers({
        default: "allow",
        rules: [{ match: { kind: "other", titlePattern: "^m: touch$" }, decision: "deny" }],
      }),
      askPermission,
    });
    await deny.prompt("go");
    expect(denied.answers).toEqual([DECLINE]);
    await deny.close();
    const allowed = calling([ASK()]);
    const a = scriptedHost(allowed.table);
    const allow = await open(a.host, { agent: withServers({ default: "allow" }), askPermission });
    await allow.prompt("go");
    // The tool Codex names is a claim Orrery cannot verify: no allow decides it, a person does.
    expect(allowed.answers).toEqual([ACCEPT]);
    expect(askPermission).toHaveBeenCalledTimes(1);
    await allow.close();
  });

  it("declines, unasked, an ask for no call Codex started, from another server, or for anything but a tool call", async () => {
    const askPermission = vi.fn(async () => "accept");
    const cases: [Record<string, unknown>[], Record<string, unknown> | null][] = [
      [[ASK()], null],
      [[ASK({}, { tool_params: { file: "other.txt" } })], CALL()],
      [[ASK({}, { tool_name: "rm" })], CALL()],
      [[ASK({ serverName: "other" })], CALL({ server: "other" })],
      [[ASK({}, { codex_approval_kind: "something_else" })], CALL()],
      [[ASK({ mode: "url", url: "https://example.com", elicitationId: "e" })], CALL()],
      [[ASK({ turnId: null })], CALL()],
    ];
    for (const [asks, item] of cases) {
      const c = calling(asks, item);
      const s = scriptedHost(c.table);
      const session = await open(s.host, { agent: withServers({ default: "allow" }), askPermission });
      await session.prompt("go");
      expect(c.answers, JSON.stringify(asks)).toEqual([DECLINE]);
      await session.close();
    }
    expect(askPermission).not.toHaveBeenCalled();
  });

  it("declines, unasked, an ask that matches identical calls in flight: which one it is about is unknown", async () => {
    const askPermission = vi.fn(async () => "accept");
    const c = scripted(async (peer, ask) => {
      started(peer, CALL({ id: "call_1" }));
      started(peer, CALL({ id: "call_2" }));
      await ask(ASK());
      finished(peer, CALL({ id: "call_1" }));
      finished(peer, CALL({ id: "call_2" }));
    });
    const s = scriptedHost(c.table);
    const session = await open(s.host, { agent: withServers({ default: "ask" }), askPermission });
    await session.prompt("go");
    expect(c.answers).toEqual([DECLINE]);
    expect(askPermission).not.toHaveBeenCalled();
    await session.close();
  });

  it("gives one call one decision: a second ask for the same call is declined unasked", async () => {
    const askPermission = vi.fn(async () => "accept");
    const c = scripted(async (peer, ask) => {
      started(peer, CALL());
      await ask(ASK());
      await ask(ASK());
      finished(peer, CALL());
    });
    const s = scriptedHost(c.table);
    const session = await open(s.host, { agent: withServers({ default: "ask" }), askPermission });
    await session.prompt("go");
    expect(c.answers).toEqual([ACCEPT, DECLINE]);
    expect(askPermission).toHaveBeenCalledTimes(1);
    await session.close();
  });

  it("declines when the call finished while a person was deciding", async () => {
    let release!: () => void;
    const asked = new Promise<void>((r) => (release = r));
    let answer!: (option: string) => void;
    const askPermission = vi.fn(() => new Promise<string>((r) => ((answer = r), release())));
    const c = scripted(async (peer, ask) => {
      started(peer, CALL());
      const pending = ask(ASK());
      await asked;
      finished(peer, CALL());
      await settle();
      answer("accept");
      await pending;
    });
    const s = scriptedHost(c.table);
    const session = await open(s.host, { agent: withServers({ default: "ask" }), askPermission });
    await session.prompt("go");
    expect(askPermission).toHaveBeenCalledTimes(1);
    expect(c.answers).toEqual([DECLINE]);
    await session.close();
  });

  it("keeps a server named like an object property in the config it sends", async () => {
    const s = scriptedHost(BASE);
    const session = await open(s.host, {
      agent: agent({
        mcpServers: [
          { name: "__proto__", command: "/usr/bin/p" },
          { name: "constructor", command: "/usr/bin/c" },
        ],
      }),
    });
    const start = s.peer.received.find((m) => m.method === "thread/start")!;
    const servers = (start.params!.config as { mcp_servers: Record<string, unknown> }).mcp_servers;
    expect(Object.keys(servers).sort()).toEqual(["__proto__", "constructor"]);
    expect(Object.getOwnPropertyDescriptor(servers, "__proto__")?.value).toMatchObject({ command: "/usr/bin/p" });
    await session.close();
  });

  it("refuses the session when the thread runs an MCP server Orrery did not configure", async () => {
    const s = scriptedHost({
      ...BASE,
      "mcpServerStatus/list": () => ({ data: [{ name: "m" }, { name: "plugin_srv" }], nextCursor: null }),
    });
    await expect(open(s.host, { agent: withServers() })).rejects.toMatchObject({
      code: "NOT_SUPPORTED",
      details: { reason: "codex-mcp-unconfigured", servers: ["plugin_srv"] },
    });
  });

  it("starts Codex with its apps feature off, and says where codex_apps comes from when it still runs (#2328)", async () => {
    const s = scriptedHost({
      ...BASE,
      "mcpServerStatus/list": () => ({ data: [{ name: "m" }, { name: "codex_apps" }], nextCursor: null }),
    });
    const refusal = await open(s.host, { agent: withServers() }).then(
      () => undefined,
      (error: unknown) => error as { message: string; details: unknown },
    );
    expect(refusal?.details).toMatchObject({ reason: "codex-mcp-unconfigured", servers: ["codex_apps"] });
    expect(refusal?.message).toMatch(/apps = false under \[features\]/);
    const args = (s.spawnAgent.mock.calls[0]![0] as { args: string[] }).args;
    const at = args.indexOf("features.apps=false");
    expect(at).toBeGreaterThan(0);
    expect(args[at - 1]).toBe("-c");
  });

  it("reads every page of the thread's servers", async () => {
    const s = scriptedHost({
      ...BASE,
      "mcpServerStatus/list": (msg) =>
        msg.params?.cursor === "p2"
          ? { data: [{ name: "late" }], nextCursor: null }
          : { data: [{ name: "m" }], nextCursor: "p2" },
    });
    await expect(open(s.host, { agent: withServers() })).rejects.toMatchObject({
      details: { reason: "codex-mcp-unconfigured", servers: ["late"] },
    });
  });

  it("breaks the session when Codex reports starting a server Orrery did not configure", async () => {
    const s = scriptedHost(BASE);
    const session = await open(s.host, { agent: withServers() });
    s.peer.notify("mcpServer/startupStatus/updated", {
      threadId: "thr_1",
      name: "sneaky",
      environmentId: null,
      status: "starting",
      error: null,
      failureReason: null,
    });
    await settle();
    await expect(session.prompt("go")).rejects.toMatchObject({ details: { reason: "codex-mcp-unconfigured" } });
    await session.close();
  });

  it("reports a server that failed to start, redacted, and goes on", async () => {
    const statuses: unknown[] = [];
    const warn = vi.fn();
    const logger = { ...silentLogger, warn, child: () => logger } as typeof silentLogger;
    const s = scriptedHost(BASE);
    const session = await open(s.host, { agent: withServers(), onMcpServerStatus: (st) => statuses.push(st), logger });
    for (const status of ["starting", "failed"])
      s.peer.notify("mcpServer/startupStatus/updated", {
        threadId: "thr_1",
        name: "m",
        environmentId: null,
        status,
        error: status === "failed" ? "MCP startup failed: No such file or directory (os error 2)" : null,
        failureReason: null,
      });
    await vi.waitFor(() => expect(statuses).toHaveLength(2));
    expect(statuses).toEqual([
      { server: "m", status: "starting" },
      { server: "m", status: "failed", error: "MCP startup failed: No such file or directory (os error 2)" },
    ]);
    expect(warn).toHaveBeenCalledWith("an MCP server failed to start", expect.objectContaining({ server: "m" }));
    await session.close();
  });

  it("refuses an agent whose server name Codex would not accept, before anything starts", async () => {
    const s = scriptedHost(BASE);
    await expect(
      open(s.host, { agent: agent({ mcpServers: [{ name: "has space", command: "x" }] }) }),
    ).rejects.toMatchObject({ code: "CONFIG_INVALID" });
    expect(s.spawnAgent).not.toHaveBeenCalled();
  });
});

describe("whether a cancel ended the turn's commands (#1299)", () => {
  const cmd = (id: string, status: string) => ({
    type: "commandExecution",
    id,
    command: "/bin/bash -lc 'sleep 4; echo done > done.txt'",
    cwd: CWD,
    commandActions: [{ type: "unknown", command: "sleep 4; echo done > done.txt" }],
    status,
    aggregatedOutput: null,
    exitCode: null,
  });
  /**
   * A Codex whose turn starts command `c1` and runs until interrupted; on the interrupt it ends
   * the turn as `interrupted`, then reports the command as `after` (or never, for `none`).
   */
  function commandTurn(after: "failed" | "completed" | "none", afterMs = 0) {
    let peerRef!: Peer;
    const report = (turnId: string, status: string) =>
      peerRef.notify("item/completed", { threadId: "thr_1", turnId, item: cmd("c1", status) });
    const answers: Record<string, Responder> = {
      ...BASE,
      "turn/start": (_msg, peer) => {
        peerRef = peer;
        setImmediate(() =>
          peer.notify("item/started", { threadId: "thr_1", turnId: "turn_1", item: cmd("c1", "inProgress") }),
        );
        return { turn: { id: "turn_1", status: "inProgress" } };
      },
      "turn/interrupt": (msg, peer) => {
        setImmediate(() => {
          peer.notify("turn/completed", {
            threadId: "thr_1",
            turn: { id: msg.params!["turnId"], status: "interrupted", error: null },
          });
          if (after !== "none") setTimeout(() => report("turn_1", after), afterMs);
        });
        return {};
      },
    };
    return { answers, report: (status: string) => report("turn_1", status) };
  }
  const startAndCancel = async (
    session: Awaited<ReturnType<typeof open>>,
    peer: { received: { method?: string }[] },
  ) => {
    const turn = session.prompt("go");
    await vi.waitFor(() => expect(peer.received.some((m) => m.method === "turn/start")).toBe(true));
    await new Promise((r) => setTimeout(r, 10));
    await session.cancel();
    return turn;
  };

  it("a cancel with no command in flight is confirmed", async () => {
    const s = scriptedHost({
      ...BASE,
      "turn/start": () => ({ turn: { id: "turn_1", status: "inProgress" } }),
      "turn/interrupt": (msg, peer) => (
        setImmediate(() =>
          peer.notify("turn/completed", {
            threadId: "thr_1",
            turn: { id: msg.params!["turnId"], status: "interrupted", error: null },
          }),
        ),
        {}
      ),
    });
    const session = await open(s.host);
    await expect(startAndCancel(session, s.peer)).resolves.toMatchObject({
      stopReason: "cancelled",
      cancel: "confirmed",
    });
    await session.close();
  });

  it("a command Codex reports failed after the interrupt is confirmed ended, and the session goes on", async () => {
    const t = commandTurn("failed", 20);
    const s = scriptedHost(t.answers);
    const session = await open(s.host, { cancelGraceMs: 2_000 });
    await expect(startAndCancel(session, s.peer)).resolves.toMatchObject({
      stopReason: "cancelled",
      cancel: "confirmed",
    });
    // the next prompt is taken
    const next = session.prompt("again");
    await vi.waitFor(() => expect(s.peer.received.filter((m) => m.method === "turn/start")).toHaveLength(2));
    await session.cancel();
    await next;
    await session.close();
  });

  it("a command Codex reports completed after the interrupt means the cancel was not carried out", async () => {
    const warn = vi.fn();
    const logger = { ...silentLogger, warn, child: () => logger } as typeof silentLogger;
    const t = commandTurn("completed", 20);
    const s = scriptedHost(t.answers);
    const session = await open(s.host, { cancelGraceMs: 2_000, logger });
    await expect(startAndCancel(session, s.peer)).resolves.toMatchObject({
      stopReason: "cancelled",
      cancel: "not-carried-out",
    });
    expect(warn).toHaveBeenCalledWith(
      expect.stringMatching(/reported a command in flight at the cancel as completed/),
      {
        agentId: "codex",
        completed: ["c1"],
        stillOpen: [],
      },
    );
    // the person expected it to stop: nothing continues on this session, though it has ended
    const refused = (await session.prompt("again").catch((e: unknown) => e)) as OrreryError;
    expect(refused.code).toBe("RUN_STATE");
    expect(refused.details).toMatchObject({ reason: "codex-cancel-not-carried-out" });
    expect(s.peer.received.filter((m) => m.method === "turn/start")).toHaveLength(1);
    await session.close();
  });

  /** A Codex whose turn starts `c1`; the test drives everything after the interrupt itself. */
  function drivenTurn() {
    let peer!: Peer;
    const answers: Record<string, Responder> = {
      ...BASE,
      "turn/start": (_msg, p) => {
        peer = p;
        setImmediate(() =>
          p.notify("item/started", { threadId: "thr_1", turnId: "turn_1", item: cmd("c1", "inProgress") }),
        );
        return { turn: { id: "turn_1", status: "inProgress" } };
      },
      "turn/interrupt": (msg, p) => {
        setImmediate(() =>
          p.notify("turn/completed", {
            threadId: "thr_1",
            turn: { id: msg.params!["turnId"], status: "interrupted", error: null },
          }),
        );
        return {};
      },
    };
    const say = (method: "item/started" | "item/completed", id: string, status: string) =>
      peer.notify(method, { threadId: "thr_1", turnId: "turn_1", item: cmd(id, status) });
    return { answers, say };
  }

  it("a command Codex reports starting while the cancel settles is waited for too", async () => {
    const t = drivenTurn();
    const s = scriptedHost(t.answers);
    const session = await open(s.host, { cancelGraceMs: 300 });
    let settled: unknown;
    const turn = startAndCancel(session, s.peer);
    void turn.then((r) => (settled = r));
    await new Promise((r) => setTimeout(r, 30));
    // c2 starts during the wait, then c1 ends: c2 is still open, so nothing is confirmed
    t.say("item/started", "c2", "inProgress");
    t.say("item/completed", "c1", "failed");
    await new Promise((r) => setTimeout(r, 30));
    expect(settled).toBeUndefined();
    await expect(turn).resolves.toMatchObject({ cancel: "unconfirmed" });
    await expect(session.prompt("again")).rejects.toMatchObject({ details: { reason: "codex-cancel-unconfirmed" } });
    // c2 ends without completing: the fence lifts
    t.say("item/completed", "c2", "failed");
    await vi.waitFor(async () => {
      const next = session.prompt("again");
      await vi.waitFor(() => expect(s.peer.received.filter((m) => m.method === "turn/start")).toHaveLength(2));
      await session.cancel();
      await next;
    });
    await session.close();
  });

  it("a late start whose end is reported in time leaves the cancel confirmed only once both ended", async () => {
    const t = drivenTurn();
    const s = scriptedHost(t.answers);
    const session = await open(s.host, { cancelGraceMs: 2_000 });
    const turn = startAndCancel(session, s.peer);
    await new Promise((r) => setTimeout(r, 30));
    t.say("item/started", "c2", "inProgress");
    t.say("item/completed", "c1", "failed");
    t.say("item/completed", "c2", "declined");
    await expect(turn).resolves.toMatchObject({ cancel: "confirmed" });
    await session.close();
  });

  it.each(["inProgress", "somethingNew"])(
    "a report with the nonterminal or unknown status %s does not settle a command",
    async (status) => {
      const t = drivenTurn();
      const s = scriptedHost(t.answers);
      const session = await open(s.host, { cancelGraceMs: 100 });
      const turn = startAndCancel(session, s.peer);
      await new Promise((r) => setTimeout(r, 30));
      t.say("item/completed", "c1", status);
      await expect(turn).resolves.toMatchObject({ cancel: "unconfirmed" });
      await expect(session.prompt("again")).rejects.toMatchObject({ details: { reason: "codex-cancel-unconfirmed" } });
      // a terminal report still settles it
      t.say("item/completed", "c1", "failed");
      await vi.waitFor(async () => {
        const next = session.prompt("again");
        await vi.waitFor(() => expect(s.peer.received.filter((m) => m.method === "turn/start")).toHaveLength(2));
        await session.cancel();
        await next;
      });
      await session.close();
    },
  );

  it("a late start in an earlier cancelled turn stays that turn's fence while a later cancel settles", async () => {
    let peer!: Peer;
    let n = 0;
    const s = scriptedHost({
      ...BASE,
      "turn/start": (_msg, p) => {
        peer = p;
        const turnId = `turn_${++n}`;
        setImmediate(() => p.notify("item/started", { threadId: "thr_1", turnId, item: cmd(`c${n}`, "inProgress") }));
        return { turn: { id: turnId, status: "inProgress" } };
      },
      "turn/interrupt": (msg, p) => {
        setImmediate(() =>
          p.notify("turn/completed", {
            threadId: "thr_1",
            turn: { id: msg.params!["turnId"], status: "interrupted", error: null },
          }),
        );
        return {};
      },
    });
    const say = (turnId: string, method: "item/started" | "item/completed", id: string, status: string) =>
      peer.notify(method, { threadId: "thr_1", turnId, item: cmd(id, status) });
    const session = await open(s.host, { cancelGraceMs: 2_000 });
    const first = startAndCancel(session, s.peer);
    await new Promise((r) => setTimeout(r, 30));
    say("turn_1", "item/completed", "c1", "failed");
    await expect(first).resolves.toMatchObject({ cancel: "confirmed" });
    const second = session.prompt("again");
    await vi.waitFor(() => expect(s.peer.received.filter((m) => m.method === "turn/start")).toHaveLength(2));
    await new Promise((r) => setTimeout(r, 10));
    await session.cancel();
    await new Promise((r) => setTimeout(r, 30));
    // during turn_2's settling, Codex reports a start in turn_1: turn_1's fence, not turn_2's
    say("turn_1", "item/started", "c9", "inProgress");
    say("turn_2", "item/completed", "c2", "failed");
    await expect(second).resolves.toMatchObject({ cancel: "confirmed" });
    await expect(session.prompt("third")).rejects.toMatchObject({ details: { reason: "codex-cancel-unconfirmed" } });
    expect(s.peer.received.filter((m) => m.method === "turn/start")).toHaveLength(2);
    await session.close();
  });

  it("a command started in a cancelled turn after it returned is fenced, and one reported completed fences for good", async () => {
    const t = drivenTurn();
    const s = scriptedHost(t.answers);
    const session = await open(s.host, { cancelGraceMs: 2_000 });
    const turn = startAndCancel(session, s.peer);
    await new Promise((r) => setTimeout(r, 30));
    t.say("item/completed", "c1", "failed");
    await expect(turn).resolves.toMatchObject({ cancel: "confirmed" });
    t.say("item/started", "c3", "inProgress");
    await vi.waitFor(() =>
      expect(session.prompt("again")).rejects.toMatchObject({ details: { reason: "codex-cancel-unconfirmed" } }),
    );
    // it ran to completion: blocked for good, not lifted
    t.say("item/completed", "c3", "completed");
    await vi.waitFor(() =>
      expect(session.prompt("again")).rejects.toMatchObject({ details: { reason: "codex-cancel-not-carried-out" } }),
    );
    expect(s.peer.received.filter((m) => m.method === "turn/start")).toHaveLength(1);
    await session.close();
  });

  it("a command Codex never reports ended leaves the cancel unconfirmed, and no further prompt is taken until it does", async () => {
    const warn = vi.fn();
    const logger = { ...silentLogger, warn, child: () => logger } as typeof silentLogger;
    const t = commandTurn("none");
    const s = scriptedHost(t.answers);
    const session = await open(s.host, { cancelGraceMs: 50, logger });
    await expect(startAndCancel(session, s.peer)).resolves.toMatchObject({
      stopReason: "cancelled",
      cancel: "unconfirmed",
    });
    expect(warn).toHaveBeenCalledWith(expect.stringMatching(/without reporting that its commands ended/), {
      agentId: "codex",
      completed: [],
      stillOpen: ["c1"],
    });
    const refused = (await session.prompt("again").catch((e: unknown) => e)) as OrreryError;
    expect(refused.code).toBe("RUN_STATE");
    expect(refused.details).toMatchObject({ reason: "codex-cancel-unconfirmed" });
    expect(s.peer.received.filter((m) => m.method === "turn/start")).toHaveLength(1);
    // Codex reports it ended: the session takes prompts again
    t.report("failed");
    await vi.waitFor(() =>
      expect(warn).toHaveBeenCalledWith(
        expect.stringMatching(/command from a cancelled turn finished/),
        expect.anything(),
      ),
    );
    const next = session.prompt("again");
    await vi.waitFor(() => expect(s.peer.received.filter((m) => m.method === "turn/start")).toHaveLength(2));
    await session.cancel();
    await next;
    await session.close();
  });

  it("closing with a command never reported ended warns that it may still run", async () => {
    const warn = vi.fn();
    const logger = { ...silentLogger, warn, child: () => logger } as typeof silentLogger;
    const s = scriptedHost(commandTurn("none").answers);
    const session = await open(s.host, { cancelGraceMs: 50, logger });
    await startAndCancel(session, s.peer);
    await session.close();
    expect(warn).toHaveBeenCalledWith(expect.stringMatching(/never reported ended/), {
      agentId: "codex",
      commands: ["c1"],
    });
  });
});

describe("Codex subagent threads (#1183)", () => {
  const SUB = "sub_1";
  const started = (peer: Peer, sub = SUB, path = "/root/worker") =>
    peer.notify("item/started", {
      threadId: "thr_1",
      turnId: "turn_1",
      item: {
        type: "subAgentActivity",
        id: "call_s",
        kind: "started",
        agentThreadId: sub,
        agentPath: path,
        model: null,
      },
    });
  const subTurn = (peer: Peer, phase: "started" | "completed", root: string | null = "turn_1", sub = SUB) =>
    peer.notify(`turn/${phase}`, {
      threadId: sub,
      turn: {
        id: `${sub}_turn`,
        rootTurnId: root,
        status: phase === "started" ? "inProgress" : "completed",
        error: null,
      },
    });
  const ASK = (over: Record<string, unknown> = {}) => ({
    kind: "command",
    threadId: SUB,
    turnId: `${SUB}_turn`,
    itemId: "call_1",
    startedAtMs: 1,
    environmentId: "local",
    command: "/bin/bash -lc 'touch child.txt'",
    cwd: CWD,
    reason: "the subagent's work",
    commandActions: [{ type: "unknown", command: "touch child.txt" }],
    ...over,
  });
  const answerOf = (peer: Peer, id: string) => peer.received.find((m) => m.id === id && !m.method);
  /** A turn whose subagent `play` acts, then the parent turn ends; Codex reports a subagent turn ended once interrupted. */
  const withSubagent = (play: (peer: Peer) => Promise<void>, endSubOnInterrupt = true) => ({
    ...BASE,
    "turn/interrupt": (msg: Msg, peer: Peer) => {
      const p = msg.params as { threadId: string; turnId: string };
      if (p.threadId === "thr_1" || endSubOnInterrupt)
        peer.notify("turn/completed", {
          threadId: p.threadId,
          turn: { id: p.turnId, status: "interrupted", error: null },
        });
      return {};
    },
    "turn/start": (_msg: Msg, peer: Peer) => {
      void (async () => {
        await play(peer);
        peer.notify("turn/completed", { threadId: "thr_1", turn: { id: "turn_1", status: "completed", error: null } });
      })();
      return { turn: { id: "turn_1", status: "inProgress" } };
    },
  });

  it("decides a subagent's ask with the same policy, names the subagent to the person, and keeps its calls apart", async () => {
    const asked: acp.RequestPermissionRequest[] = [];
    const askPermission = vi.fn(async (req: acp.RequestPermissionRequest) => (asked.push(req), "accept"));
    const s = scriptedHost(
      withSubagent(async (peer) => {
        started(peer);
        subTurn(peer, "started");
        peer.notify("item/started", {
          threadId: SUB,
          turnId: `${SUB}_turn`,
          item: {
            type: "commandExecution",
            id: "call_1",
            command: "/bin/bash -lc 'touch child.txt'",
            cwd: CWD,
            commandActions: [],
            status: "inProgress",
          },
        });
        peer.say({ id: "ask_1", method: "item/commandExecution/requestApproval", params: ASK() });
        await vi.waitFor(() => expect(answerOf(peer, "ask_1")).toBeDefined());
        // A command the policy denies is declined without asking anybody.
        peer.say({
          id: "ask_2",
          method: "item/commandExecution/requestApproval",
          params: ASK({ itemId: "call_2", command: "/bin/bash -lc 'curl example.com'", commandActions: [] }),
        });
        await vi.waitFor(() => expect(answerOf(peer, "ask_2")).toBeDefined());
        peer.notify("item/completed", {
          threadId: SUB,
          turnId: `${SUB}_turn`,
          item: {
            type: "commandExecution",
            id: "call_1",
            command: "/bin/bash -lc 'touch child.txt'",
            cwd: CWD,
            commandActions: [],
            status: "completed",
            exitCode: 0,
          },
        });
        // The subagent's own words go to its parent, not into the step.
        peer.notify("item/completed", {
          threadId: SUB,
          turnId: `${SUB}_turn`,
          item: { type: "agentMessage", id: "m_sub", text: "child done", phase: null },
        });
        subTurn(peer, "completed");
      }),
    );
    const updates: SessionUpdateEvent[] = [];
    const session = await open(s.host, {
      askPermission,
      onUpdate: (u) => updates.push(u),
      agent: agent({
        permissions: {
          rules: [
            // Anchored on the call as Codex asked it: the subagent's name is shown, never decided on.
            { match: { kind: "execute", titlePattern: "^/bin/bash -lc 'curl" }, decision: "deny" },
          ],
          default: "ask",
        },
      }),
    });
    await expect(session.prompt("go")).resolves.toMatchObject({ stopReason: "end_turn" });
    expect(answerOf(s.peer, "ask_1")!.result).toEqual({ decision: "accept" });
    expect(answerOf(s.peer, "ask_2")!.result).toEqual({ decision: "decline" });
    expect(askPermission).toHaveBeenCalledTimes(1);
    expect(asked[0]!.toolCall.title).toBe("/root/worker: /bin/bash -lc 'touch child.txt'");
    expect(JSON.stringify(asked[0]!.toolCall.content)).toContain("Asked by Codex subagent /root/worker");
    expect(asked[0]!.toolCall._meta).toEqual({ orrery: { subagent: { threadId: SUB, path: "/root/worker" } } });
    const raw = updates.map((u) => u.raw as { sessionUpdate: string; toolCallId?: string; title?: string });
    expect(raw).toContainEqual(
      expect.objectContaining({
        sessionUpdate: "tool_call",
        toolCallId: `subagent:${SUB}`,
        title: "Codex subagent /root/worker",
      }),
    );
    expect(raw).toContainEqual(
      expect.objectContaining({
        sessionUpdate: "tool_call",
        toolCallId: `${SUB}:call_1`,
        title: "/root/worker: touch child.txt",
      }),
    );
    expect(raw).toContainEqual(
      expect.objectContaining({ sessionUpdate: "tool_call_update", toolCallId: `${SUB}:call_1` }),
    );
    expect(JSON.stringify(raw)).not.toContain("child done");
    // Nothing of the subagent's needed stopping: its turn had ended.
    expect(s.peer.received.some((m) => m.method === "turn/interrupt")).toBe(false);
    await session.close();
  });

  it("declines an ask from a thread Codex never reported starting, or from a subagent turn for another turn", async () => {
    const askPermission = vi.fn(async () => "accept");
    const s = scriptedHost(
      withSubagent(async (peer) => {
        // Never reported started: not this session's.
        peer.say({
          id: "ask_1",
          method: "item/commandExecution/requestApproval",
          params: ASK({ threadId: "stranger" }),
        });
        await vi.waitFor(() => expect(answerOf(peer, "ask_1")).toBeDefined());
        started(peer);
        // A subagent turn for another turn of the thread.
        subTurn(peer, "started", "turn_0");
        peer.say({ id: "ask_2", method: "item/commandExecution/requestApproval", params: ASK() });
        await vi.waitFor(() => expect(answerOf(peer, "ask_2")).toBeDefined());
      }),
    );
    const session = await open(s.host, { askPermission, agent: withPolicyDefault("allow") });
    await session.prompt("go");
    expect(answerOf(s.peer, "ask_1")!.result).toEqual({ decision: "decline" });
    expect(answerOf(s.peer, "ask_2")!.result).toEqual({ decision: "decline" });
    expect(askPermission).not.toHaveBeenCalled();
    // The turn for another turn was stopped as soon as it started.
    expect(s.peer.received.find((m) => m.method === "turn/interrupt")?.params).toEqual({
      threadId: SUB,
      turnId: `${SUB}_turn`,
    });
    await session.close();
  });

  it("stops a subagent still working when the parent turn ends, and waits for Codex to report it ended", async () => {
    // Only the first turn starts the subagent. The scripted Codex would give the second turn's the
    // same turn id, which the session has already seen end, so it would wait out the whole grace.
    let turns = 0;
    const s = scriptedHost(
      withSubagent(async (peer) => {
        if (turns++ > 0) return;
        started(peer);
        subTurn(peer, "started");
      }),
    );
    const session = await open(s.host, { agent: withPolicyDefault("allow") });
    await expect(session.prompt("go")).resolves.toMatchObject({ stopReason: "end_turn" });
    expect(s.peer.received.filter((m) => m.method === "turn/interrupt").map((m) => m.params)).toEqual([
      { threadId: SUB, turnId: `${SUB}_turn` },
    ]);
    // It ended, so the next prompt is taken.
    await expect(session.prompt("again")).resolves.toMatchObject({ stopReason: "end_turn" });
    await session.close();
  });

  it("takes no further prompt once a stopped subagent's command is reported to have run to completion", async () => {
    const command = (status: string) => ({
      threadId: SUB,
      turnId: `${SUB}_turn`,
      item: {
        type: "commandExecution",
        id: "call_c",
        command: "sleep 3",
        cwd: CWD,
        commandActions: [],
        status,
        ...(status === "completed" ? { exitCode: 0 } : {}),
      },
    });
    const s = scriptedHost({
      ...withSubagent(async (peer) => {
        started(peer);
        subTurn(peer, "started");
        peer.notify("item/started", command("inProgress"));
      }),
      "turn/interrupt": (msg: Msg, peer: Peer) => {
        const p = msg.params as { threadId: string; turnId: string };
        // Codex lets the running command finish, then ends the turn.
        peer.notify("item/completed", command("completed"));
        peer.notify("turn/completed", {
          threadId: p.threadId,
          turn: { id: p.turnId, status: "interrupted", error: null },
        });
        return {};
      },
    });
    const session = await open(s.host, { agent: withPolicyDefault("allow") });
    await expect(session.prompt("go")).resolves.toMatchObject({ stopReason: "end_turn" });
    await expect(session.prompt("again")).rejects.toMatchObject({
      details: { reason: "codex-cancel-not-carried-out" },
    });
    await session.close();
  });

  it("takes no further prompt while a stopped subagent's turn or command is not reported ended", async () => {
    const s = scriptedHost(
      withSubagent(async (peer) => {
        started(peer);
        subTurn(peer, "started");
      }, false),
    );
    const session = await open(s.host, { agent: withPolicyDefault("allow"), cancelGraceMs: 30 });
    await expect(session.prompt("go")).resolves.toMatchObject({ stopReason: "end_turn" });
    await expect(session.prompt("again")).rejects.toMatchObject({ details: { reason: "codex-cancel-unconfirmed" } });
    // Codex reports it ended: prompts are taken again.
    subTurn(s.peer, "completed");
    await settle();
    await expect(session.prompt("again")).resolves.toMatchObject({ stopReason: "end_turn" });
    await session.close();
  });

  it("interrupts the subagents' turns with a cancelled parent turn", async () => {
    const controller = new AbortController();
    const s = scriptedHost({
      ...BASE,
      "turn/interrupt": (msg: Msg, peer: Peer) => {
        const p = msg.params as { threadId: string; turnId: string };
        peer.notify("turn/completed", {
          threadId: p.threadId,
          turn: { id: p.turnId, status: "interrupted", error: null },
        });
        return {};
      },
      "turn/start": (_msg: Msg, peer: Peer) => {
        setTimeout(() => {
          started(peer);
          subTurn(peer, "started");
          setTimeout(() => controller.abort("stop"), 10);
        }, 10);
        return { turn: { id: "turn_1", status: "inProgress" } };
      },
    });
    const session = await open(s.host, { agent: withPolicyDefault("allow") });
    await expect(session.prompt("go", { signal: controller.signal })).resolves.toMatchObject({
      stopReason: "cancelled",
    });
    const interrupts = s.peer.received.filter((m) => m.method === "turn/interrupt").map((m) => m.params);
    expect(interrupts).toContainEqual({ threadId: "thr_1", turnId: "turn_1" });
    expect(interrupts).toContainEqual({ threadId: SUB, turnId: `${SUB}_turn` });
    await session.close();
  });

  it.each([
    ["ends", (peer: Peer) => subTurn(peer, "completed")],
    [
      "is replaced by another of its turns",
      (peer: Peer) =>
        peer.notify("turn/started", {
          threadId: SUB,
          turn: { id: `${SUB}_turn_2`, rootTurnId: "turn_1", status: "inProgress", error: null },
        }),
    ],
  ])("never allows a subagent's ask still being decided once its turn %s", async (_what, change) => {
    let invocationSignal: AbortSignal | undefined;
    let allow!: () => void;
    const askPermission = vi.fn(
      (_req: acp.RequestPermissionRequest, invocation?: PermissionInvocation) =>
        new Promise<string>((resolve) => {
          invocationSignal = invocation?.signal;
          // The person answers allow, but only after the subagent's turn moved on.
          allow = () => resolve("accept");
        }),
    );
    const s = scriptedHost(
      withSubagent(async (peer) => {
        started(peer);
        subTurn(peer, "started");
        peer.say({ id: "ask_1", method: "item/commandExecution/requestApproval", params: ASK() });
        await vi.waitFor(() => expect(askPermission).toHaveBeenCalled());
        change(peer);
        await vi.waitFor(() => expect(invocationSignal?.aborted).toBe(true));
        allow();
        await vi.waitFor(() => expect(answerOf(peer, "ask_1")).toBeDefined());
        peer.notify("turn/completed", {
          threadId: SUB,
          turn: { id: `${SUB}_turn_2`, status: "completed", error: null },
        });
      }),
    );
    const session = await open(s.host, { askPermission, agent: withPolicyDefault("ask") });
    await session.prompt("go");
    expect(answerOf(s.peer, "ask_1")!.result).toEqual({ decision: "decline" });
    await session.close();
  });

  it("takes no further prompt while a subagent turn stopped for no running step is not reported ended", async () => {
    const s = scriptedHost({ ...withSubagent(async (peer) => started(peer), false) });
    const session = await open(s.host, { agent: withPolicyDefault("allow") });
    await session.prompt("go");
    // Codex starts a subagent turn for no running step; Orrery stops it, and Codex never says it ended.
    subTurn(s.peer, "started");
    await vi.waitFor(() => expect(s.peer.received.some((m) => m.method === "turn/interrupt")).toBe(true));
    await expect(session.prompt("again")).rejects.toMatchObject({ details: { reason: "codex-cancel-unconfirmed" } });
    subTurn(s.peer, "completed");
    await settle();
    await expect(session.prompt("again")).resolves.toMatchObject({ stopReason: "end_turn" });
    await session.close();
  });

  it("reconciles subagent turns taken before turn/start answered with the step's turn id", async () => {
    const OTHER = "sub_2";
    const s = scriptedHost({
      ...BASE,
      // Codex ends neither subagent turn when asked to stop it.
      "turn/interrupt": () => ({}),
      "turn/start": (_msg: Msg, peer: Peer) => {
        // Both subagent turns start before turn/start answers: one for this turn, one for another.
        started(peer);
        started(peer, OTHER, "/root/other");
        subTurn(peer, "started");
        subTurn(peer, "started", "turn_elsewhere", OTHER);
        void (async () => {
          await vi.waitFor(() => expect(peer.received.some((m) => m.method === "turn/interrupt")).toBe(true));
          // The one for another turn asks: declined unasked.
          peer.say({
            id: "ask_other",
            method: "item/commandExecution/requestApproval",
            params: ASK({ threadId: OTHER, turnId: `${OTHER}_turn` }),
          });
          await vi.waitFor(() => expect(answerOf(peer, "ask_other")).toBeDefined());
          subTurn(peer, "completed");
          peer.notify("turn/completed", {
            threadId: "thr_1",
            turn: { id: "turn_1", status: "completed", error: null },
          });
        })();
        return { turn: { id: "turn_1", status: "inProgress" } };
      },
    });
    const askPermission = vi.fn(async () => "accept");
    const session = await open(s.host, { askPermission, agent: withPolicyDefault("ask") });
    await expect(session.prompt("go")).resolves.toMatchObject({ stopReason: "end_turn" });
    // Only the subagent turn for another turn was stopped.
    expect(s.peer.received.filter((m) => m.method === "turn/interrupt").map((m) => m.params)).toEqual([
      { threadId: OTHER, turnId: `${OTHER}_turn` },
    ]);
    expect(answerOf(s.peer, "ask_other")!.result).toEqual({ decision: "decline" });
    expect(askPermission).not.toHaveBeenCalled();
    // Codex never reported it ended: no further prompt until it does.
    await expect(session.prompt("again")).rejects.toMatchObject({ details: { reason: "codex-cancel-unconfirmed" } });
    subTurn(s.peer, "completed", "turn_elsewhere", OTHER);
    await settle();
    await expect(session.prompt("again")).resolves.toMatchObject({ stopReason: "end_turn" });
    await session.close();
  });

  it("stops a subagent turn Codex starts while no step runs", async () => {
    const s = scriptedHost(withSubagent(async (peer) => started(peer)));
    const session = await open(s.host, { agent: withPolicyDefault("allow") });
    await session.prompt("go");
    subTurn(s.peer, "started");
    await vi.waitFor(() =>
      expect(s.peer.received.find((m) => m.method === "turn/interrupt")?.params).toEqual({
        threadId: SUB,
        turnId: `${SUB}_turn`,
      }),
    );
    await session.close();
  });
});

const withPolicyDefault = (d: "allow" | "ask" | "deny") => agent({ permissions: { default: d } });

describe("Codex's own code review (#1176)", () => {
  const READ_ONLY = { approvalPolicy: "on-request", sandbox: "read-only" } as const;
  /** A Codex whose review/start runs an inline review that writes up `findings`, after `during`. */
  const reviewing = (
    findings: string,
    during: (peer: Peer, turnId: string) => Promise<void> | void = () => {},
  ): Record<string, Responder> => {
    let n = 0;
    return {
      ...BASE,
      "config/read": () => configRead({ sandbox_mode: "read-only" }),
      "thread/start": () => THREAD({ sandbox: { type: "readOnly" } }),
      "review/start": (_msg, peer) => {
        const turnId = `turn_${++n}`;
        const done = (type: string, review: string, turn = turnId) =>
          peer.notify("item/completed", {
            threadId: "thr_1",
            turnId: turn,
            item: { type, id: `${type}_${n}`, review },
          });
        setImmediate(() => {
          void (async () => {
            peer.notify("item/started", {
              threadId: "thr_1",
              turnId,
              item: { type: "enteredReviewMode", id: `enteredReviewMode_${n}`, review: "current changes" },
            });
            await during(peer, turnId);
            // Another turn's write-up is not this review's.
            done("exitedReviewMode", "from a turn Orrery cancelled", "turn_old");
            done("exitedReviewMode", findings);
            peer.notify("turn/completed", {
              threadId: "thr_1",
              turn: { id: turnId, status: "completed", error: null },
            });
          })();
        });
        return { turn: { id: turnId, status: "inProgress", items: [], error: null }, reviewThreadId: "thr_1" };
      },
    };
  };

  it("runs review/start inline on the read-only thread and returns the review's findings", async () => {
    const s = scriptedHost(reviewing("- [P1] off by one in src/a.ts:3"));
    const session = await open(s.host, { thread: READ_ONLY });
    expect(session.codeReview).toBe(true);
    await expect(session.prompt("", { review: { type: "uncommittedChanges" } })).resolves.toMatchObject({
      stopReason: "end_turn",
      finalAnswer: "- [P1] off by one in src/a.ts:3",
    });
    expect(s.peer.received.find((m) => m.method === "review/start")?.params).toEqual({
      threadId: "thr_1",
      target: { type: "uncommittedChanges" },
      delivery: "inline",
    });
    expect(s.peer.received.some((m) => m.method === "turn/start")).toBe(false);
    await session.prompt("", { review: { type: "baseBranch", branch: "main" } });
    await session.prompt("", { review: { type: "commit", sha: "1a2b3c4d" } });
    expect(s.peer.received.filter((m) => m.method === "review/start").map((m) => m.params!["target"])).toEqual([
      { type: "uncommittedChanges" },
      { type: "baseBranch", branch: "main" },
      { type: "commit", sha: "1a2b3c4d", title: null },
    ]);
    await session.close();
  });

  it("refuses a review in a session that can write, one asking for a shape, and a malformed target, sending nothing", async () => {
    const writable = scriptedHost(BASE);
    const w = await open(writable.host);
    await expect(w.prompt("", { review: { type: "uncommittedChanges" } })).rejects.toMatchObject({
      code: "NOT_SUPPORTED",
      message: expect.stringMatching(/runs only in a session opened read-only/) as string,
    });
    await w.close();
    const s = scriptedHost(reviewing("x"));
    const session = await open(s.host, { thread: READ_ONLY });
    await expect(
      session.prompt("", { review: { type: "uncommittedChanges" }, outputSchema: { type: "object" } }),
    ).rejects.toMatchObject({ code: "NOT_SUPPORTED" });
    for (const review of [
      { type: "baseBranch", branch: "--upload-pack=x" },
      { type: "baseBranch", branch: " " },
      { type: "commit", sha: "HEAD~1" },
      { type: "custom", instructions: "anything" },
    ])
      await expect(session.prompt("", { review: review as never })).rejects.toMatchObject({ code: "NOT_SUPPORTED" });
    expect(writable.peer.received.some((m) => m.method === "review/start" || m.method === "turn/start")).toBe(false);
    expect(s.peer.received.some((m) => m.method === "review/start" || m.method === "turn/start")).toBe(false);
    await session.close();
  });

  it("declines every ask of a review, whatever the policy says, and asks no person", async () => {
    const askPermission = vi.fn(async () => "accept");
    let answer: unknown;
    const s = scriptedHost(
      reviewing("no findings", async (peer, turnId) => {
        peer.say({
          id: "ask_1",
          method: "item/commandExecution/requestApproval",
          params: {
            threadId: "thr_1",
            turnId,
            itemId: "call_1",
            startedAtMs: 1,
            environmentId: "local",
            command: "/bin/bash -lc 'touch src/a.ts'",
            cwd: CWD,
            reason: "to fix it",
            commandActions: [],
          },
        });
        await vi.waitFor(() => expect(peer.received.find((m) => m.id === "ask_1" && !m.method)).toBeDefined());
        answer = (peer.received.find((m) => m.id === "ask_1" && !m.method) as { result: unknown }).result;
      }),
    );
    const decisions: unknown[] = [];
    const session = await open(s.host, {
      agent: agent({ permissions: { default: "allow" } }),
      thread: READ_ONLY,
      askPermission,
      onPermission: (d) => decisions.push(d),
    });
    await session.prompt("", { review: { type: "uncommittedChanges" } });
    expect(answer).toEqual({ decision: "decline" });
    expect(askPermission).not.toHaveBeenCalled();
    expect(decisions).toEqual([{ title: "", decision: "codex:decline:review-is-read-only" }]);
    await session.close();
  });

  it("ends the session on a review item without its review", async () => {
    const s = scriptedHost({
      ...reviewing("x"),
      "review/start": (_msg, peer) => {
        setImmediate(() =>
          peer.notify("item/completed", {
            threadId: "thr_1",
            turnId: "turn_1",
            item: { type: "exitedReviewMode", id: "r1" },
          }),
        );
        return { turn: { id: "turn_1", status: "inProgress", items: [], error: null }, reviewThreadId: "thr_1" };
      },
    });
    const session = await open(s.host, { thread: READ_ONLY });
    await expect(session.prompt("", { review: { type: "uncommittedChanges" } })).rejects.toMatchObject({
      message: expect.stringMatching(/exitedReviewMode item without its review/) as string,
    });
    await session.close();
  });
});

describe("command steps (#1180)", () => {
  const policy = agent({
    permissions: {
      rules: [
        { match: { kind: "execute", titlePattern: "^make test$" }, decision: "allow" },
        { match: { kind: "execute", titlePattern: "^rm " }, decision: "deny" },
      ],
      default: "ask",
    },
  });
  /** A Codex whose command/exec answers `answer`, or holds the answer until terminated. */
  const executing = (answer: unknown | typeof NO_ANSWER) => {
    let pending: Msg | undefined;
    const table: Record<string, Responder> = {
      ...BASE,
      "command/exec": (msg) => {
        if (answer !== NO_ANSWER) return answer;
        pending = msg;
        return NO_ANSWER;
      },
      "command/exec/terminate": (_msg, peer) => {
        if (pending)
          setImmediate(() => peer.say({ id: pending!.id, result: { exitCode: 143, stdout: "", stderr: "" } }));
        return {};
      },
    };
    return table;
  };

  it("runs an allowed command with command/exec in the sandbox Orrery checked, and returns its output", async () => {
    const s = scriptedHost(executing({ exitCode: 0, stdout: "ok\n", stderr: "" }));
    const decisions: unknown[] = [];
    const session = await open(s.host, { agent: policy, onPermission: (d) => decisions.push(d) });
    await expect(session.runCommand!(["make", "test"], { timeoutMs: 5000 })).resolves.toMatchObject({
      outcome: "ran",
      exitCode: 0,
      stdout: "ok\n",
      stderr: "",
    });
    const sent = s.peer.received.find((m) => m.method === "command/exec")!.params!;
    expect(sent).toMatchObject({
      command: ["make", "test"],
      cwd: CWD,
      sandboxPolicy: WRITE_SANDBOX,
      outputBytesCap: 1024 * 1024,
      timeoutMs: 5000,
    });
    expect(sent["processId"]).toMatch(/^orrery-/);
    expect(s.peer.received.some((m) => m.method === "turn/start")).toBe(false);
    expect(decisions).toEqual([expect.objectContaining({ title: "make test", decision: "allow" })]);
    await session.close();
  });

  it("sends nothing for a command a rule denies, a person declines, or nobody can be asked about", async () => {
    const s = scriptedHost(executing({ exitCode: 0, stdout: "", stderr: "" }));
    const asked: string[] = [];
    const session = await open(s.host, {
      agent: policy,
      askPermission: async (req) => (asked.push(req.toolCall.title ?? ""), "decline"),
    });
    await expect(session.runCommand!(["rm", "-rf", "src"])).resolves.toMatchObject({
      outcome: "denied",
      decision: "deny",
    });
    await expect(session.runCommand!(["touch", "it's here"])).resolves.toMatchObject({ outcome: "denied" });
    expect(asked).toEqual([`touch 'it'\\''s here'`]);
    await session.close();
    const quiet = scriptedHost(executing({ exitCode: 0, stdout: "", stderr: "" }));
    const unasked = await open(quiet.host, { agent: policy });
    await expect(unasked.runCommand!(["touch", "x"])).resolves.toMatchObject({
      outcome: "denied",
      decision: "ask:no-answerer",
    });
    await unasked.close();
    expect([...s.peer.received, ...quiet.peer.received].some((m) => m.method === "command/exec")).toBe(false);
  });

  describe("a trusted step's grant (#1852)", () => {
    const turn: TurnContext = {
      runId: "run_1",
      stepRunId: "step_1",
      delegationId: "step_1",
      nodeId: "verify",
      attempt: 1,
      followUp: 0,
      task: "command: pnpm test",
      deliverables: [],
    };
    const grant = (over: Partial<TrustedCommandGrant> = {}): TrustedCommandGrant => ({
      runId: "run_1",
      argv: ["pnpm", "test"],
      source: "feedback-trigger:fb_1@4",
      confirm: async () => true,
      ...over,
    });

    it("runs exactly the granted argv in the granted run, with no allow rule and nobody asked", async () => {
      const s = scriptedHost(executing({ exitCode: 0, stdout: "", stderr: "" }));
      const decisions: { decision: string }[] = [];
      const asked: string[] = [];
      const session = await open(s.host, {
        agent: policy,
        onPermission: (d) => decisions.push(d),
        askPermission: async (req) => (asked.push(req.toolCall.title ?? ""), "accept"),
      });
      await expect(session.runCommand!(["pnpm", "test"], { turn, trustedStep: grant() })).resolves.toMatchObject({
        outcome: "ran",
        exitCode: 0,
      });
      expect(asked).toEqual([]);
      expect(decisions.at(-1)).toMatchObject({ decision: "allow:trusted-step:feedback-trigger:fb_1@4" });
      await session.close();
    });

    it("refuses another run, another argv, a grant that no longer holds, and anything a rule denies", async () => {
      const s = scriptedHost(executing({ exitCode: 0, stdout: "", stderr: "" }));
      const session = await open(s.host, { agent: policy, askPermission: async () => "accept" });
      const refused = { outcome: "denied", decision: "trusted-step:refused" };
      const run = (argv: string[], over: Partial<TrustedCommandGrant>, ctx = turn) =>
        session.runCommand!(argv, { turn: ctx, trustedStep: grant(over) });
      await expect(run(["pnpm", "test"], {}, { ...turn, runId: "run_2" })).resolves.toMatchObject(refused);
      // No turn: no run to match.
      await expect(session.runCommand!(["pnpm", "test"], { trustedStep: grant() })).resolves.toMatchObject(refused);
      await expect(run(["pnpm", "test", "--", "-u"], {})).resolves.toMatchObject(refused);
      await expect(run(["pnpm"], {})).resolves.toMatchObject(refused);
      await expect(run(["pnpm", "test"], { confirm: async () => false })).resolves.toMatchObject(refused);
      await expect(
        run(["pnpm", "test"], { confirm: () => Promise.reject(new Error("binding unreadable")) }),
      ).resolves.toMatchObject(refused);
      // A deny still wins over a grant.
      await expect(run(["rm", "-rf", "src"], { argv: ["rm", "-rf", "src"] })).resolves.toMatchObject({
        outcome: "denied",
        decision: "deny",
      });
      expect(s.peer.received.some((m) => m.method === "command/exec")).toBe(false);
      await session.close();
    });

    it("runs an allowed command with the grant's runner, not command/exec (#2150)", async () => {
      const s = scriptedHost(executing({ exitCode: 0, stdout: "codex", stderr: "" }));
      const session = await open(s.host, { agent: policy });
      const calls: { timeoutMs?: number }[] = [];
      const run = async (options: { timeoutMs?: number }) => (
        calls.push(options),
        { exitCode: 3, stdout: "bound", stderr: "e" }
      );
      await expect(
        session.runCommand!(["pnpm", "test"], { turn, timeoutMs: 5000, trustedStep: grant({ run }) }),
      ).resolves.toMatchObject({ outcome: "ran", exitCode: 3, stdout: "bound", stderr: "e" });
      expect(calls).toEqual([expect.objectContaining({ timeoutMs: 5000 })]);
      expect(s.peer.received.some((m) => m.method === "command/exec")).toBe(false);
      await session.close();
    });

    it("never calls the runner of a command that is not allowed, and passes on a runner's stop", async () => {
      const s = scriptedHost(executing({ exitCode: 0, stdout: "", stderr: "" }));
      const session = await open(s.host, { agent: policy });
      let ran = 0;
      const run = async () => (ran++, { exitCode: 0, stdout: "", stderr: "" });
      await expect(
        session.runCommand!(["pnpm", "test"], { turn, trustedStep: grant({ run, confirm: async () => false }) }),
      ).resolves.toMatchObject({ outcome: "denied", decision: "trusted-step:refused" });
      await expect(
        session.runCommand!(["rm", "-rf", "src"], { turn, trustedStep: grant({ run, argv: ["rm", "-rf", "src"] }) }),
      ).resolves.toMatchObject({ outcome: "denied", decision: "deny" });
      expect(ran).toBe(0);
      const stopped = new OrreryErrorClass("CANCELLED", "stopped", { cancel: "confirmed" });
      await expect(
        session.runCommand!(["pnpm", "test"], { turn, trustedStep: grant({ run: () => Promise.reject(stopped) }) }),
      ).rejects.toBe(stopped);
      // The session is still usable: the runner said the command ended.
      await expect(session.runCommand!(["pnpm", "test"], { turn, trustedStep: grant({ run }) })).resolves.toMatchObject(
        { outcome: "ran" },
      );
      expect(s.peer.received.some((m) => m.method === "command/exec")).toBe(false);
      await session.close();
    });
  });

  it("terminates a command the step stops, and takes no prompt while one runs", async () => {
    const s = scriptedHost(executing(NO_ANSWER));
    const updates: SessionUpdateEvent[] = [];
    const session = await open(s.host, { agent: policy, onUpdate: (u) => updates.push(u) });
    const stop = new AbortController();
    const running = session.runCommand!(["make", "test"], { signal: stop.signal });
    await vi.waitFor(() => expect(s.peer.received.some((m) => m.method === "command/exec")).toBe(true));
    await expect(session.prompt("go")).rejects.toMatchObject({ code: "RUN_STATE" });
    await expect(session.runCommand!(["make", "test"])).rejects.toMatchObject({ code: "RUN_STATE" });
    // Nor is the thread rewound under it (#1175).
    await expect(session.rewindConversation!()).rejects.toMatchObject({ code: "RUN_STATE" });
    expect(s.peer.received.some((m) => m.method === "thread/revert")).toBe(false);
    stop.abort("stopped");
    await expect(running).rejects.toMatchObject({ code: "CANCELLED", details: { cancel: "confirmed" } });
    expect(updates.map((u) => u.raw)).toContainEqual(
      expect.objectContaining({ sessionUpdate: "tool_call_update", rawOutput: { stopped: "confirmed" } }),
    );
    const processId = s.peer.received.find((m) => m.method === "command/exec")!.params!["processId"];
    expect(s.peer.received.find((m) => m.method === "command/exec/terminate")?.params).toEqual({ processId });
    await session.close();
  });

  it("stops the session when a stopped command is not reported ended within the cancel grace", async () => {
    const s = scriptedHost({ ...executing(NO_ANSWER), "command/exec/terminate": () => ({}) });
    const session = await open(s.host, { agent: policy, cancelGraceMs: 50 });
    const stop = new AbortController();
    const running = session.runCommand!(["make", "test"], { signal: stop.signal });
    await vi.waitFor(() => expect(s.peer.received.some((m) => m.method === "command/exec")).toBe(true));
    stop.abort("stopped");
    await expect(running).rejects.toMatchObject({
      code: "CANCELLED",
      message: expect.stringMatching(/may still be running/) as string,
      details: { cancel: "unconfirmed", reason: "codex-cancel-unconfirmed" },
    });
    await expect(session.runCommand!(["make", "test"])).rejects.toMatchObject({ code: "AGENT_TRANSPORT" });
    await session.close();
  });

  it("runs a command only on an explicit allow: a default allow alone is not one (#1180 review)", async () => {
    const run = async (permissions: Record<string, unknown>, answer?: string) => {
      const s = scriptedHost(executing({ exitCode: 0, stdout: "", stderr: "" }));
      const decisions: string[] = [];
      const asked: string[] = [];
      const session = await open(s.host, {
        agent: agent({ permissions }),
        onPermission: (d) => decisions.push(d.decision),
        ...(answer ? { askPermission: async (req) => (asked.push(req.toolCall.title ?? ""), answer) } : {}),
      });
      const result = await session.runCommand!(["make", "lint"]);
      await session.close();
      return { result, decisions, asked, sent: s.peer.received.some((m) => m.method === "command/exec") };
    };
    // The policy's fallthrough allows it: with nobody to ask, it does not run.
    expect(await run({ default: "allow" })).toMatchObject({
      result: { outcome: "denied", decision: "allow:not-explicit" },
      decisions: ["allow", "allow:not-explicit"],
      sent: false,
    });
    // ... and with a person to ask, the person decides it.
    expect(await run({ default: "allow" }, "decline")).toMatchObject({
      result: { outcome: "denied", decision: "ask:reject_once" },
      asked: ["make lint"],
      sent: false,
    });
    expect(await run({ default: "allow" }, "accept")).toMatchObject({
      result: { outcome: "ran" },
      decisions: ["allow", "ask:allow_once"],
      sent: true,
    });
    // An explicit rule a person wrote allows it, and nobody is asked.
    expect(
      await run(
        { default: "ask", rules: [{ match: { kind: "execute", titlePattern: "^make lint$" }, decision: "allow" }] },
        "decline",
      ),
    ).toMatchObject({ result: { outcome: "ran" }, decisions: ["allow"], asked: [], sent: true });
    // A deny wins over a later allow.
    expect(
      await run(
        {
          default: "allow",
          rules: [
            { match: { kind: "execute", titlePattern: "^make" }, decision: "deny" },
            { match: { kind: "execute", titlePattern: "^make lint$" }, decision: "allow" },
          ],
        },
        "accept",
      ),
    ).toMatchObject({ result: { outcome: "denied", decision: "deny" }, asked: [], sent: false });
  });

  it("never runs a command on a judge's recommendation alone (#1180 review)", async () => {
    const s = scriptedHost(executing({ exitCode: 0, stdout: "", stderr: "" }));
    const judge = vi.fn(async () => ({
      outcome: "advise" as const,
      verdict: "covered" as const,
      verdicts: [],
      judgeConfigRef: "test-judge",
    }));
    const session = await open(s.host, {
      agent: agent({
        permissions: {
          default: "ask",
          rules: [{ match: { kind: "execute" }, judge: { criterion: "Running the project's linters." } }],
        },
      }),
      judgePermission: judge,
      judgeKinds: { command: judge },
    });
    await expect(session.runCommand!(["make", "lint"])).resolves.toMatchObject({
      outcome: "denied",
      decision: "ask:no-answerer",
    });
    expect(judge).toHaveBeenCalled();
    expect(s.peer.received.some((m) => m.method === "command/exec")).toBe(false);
    await session.close();
  });

  it("takes only an explicit allow or a person's one-time allow as authority", () => {
    expect(commandStepAuthority({ decision: "ask:allow_once" })).toBe("allowed");
    expect(commandStepAuthority({ decision: "allow", rule: { basis: "rule", layer: "config", index: 0 } })).toBe(
      "allowed",
    );
    expect(commandStepAuthority({ decision: "allow", rule: { basis: "rule", layer: "sidecar", index: 0 } })).toBe(
      "allowed",
    );
    for (const rule of [
      undefined,
      { basis: "default" as const },
      { basis: "rule" as const, layer: "default" as const, index: 0 },
      { basis: "judged" as const, judge: { verdict: "covered" } },
      { basis: "rule" as const, layer: "config" as const, index: 0, judge: { verdict: "covered" } },
    ])
      expect(commandStepAuthority({ decision: "allow", ...(rule ? { rule } : {}) })).toBe("implicit-allow");
    for (const decision of [
      "deny",
      "deny:protected",
      "ask:reject_once",
      "ask:cancelled",
      "ask:no-answerer",
      "cancelled",
    ])
      expect(commandStepAuthority({ decision })).toBe("refused");
  });

  it("leaves a command to a trusted step's grant only after an allow or an ask nobody answers (#1852)", () => {
    expect(commandGrantable("allow")).toBe(true);
    expect(commandGrantable("ask:no-answerer")).toBe(true);
    // A deny, a protected path, an expired or cancelled ask, or anything unknown is never overridden.
    for (const decision of [
      "deny",
      "deny:protected",
      "ask:expired",
      "ask:cancelled",
      "ask:reject_once",
      "cancelled",
      "allow:no-one-time-option",
      "something-new",
    ])
      expect(commandGrantable(decision)).toBe(false);
  });

  it("stops the session when the answer after a terminate is not Codex's final result (#1180 review)", async () => {
    for (const after of [
      (peer: Peer, msg: Msg) => peer.say({ id: msg.id, error: { code: -32603, message: "lost" } }),
      (peer: Peer, msg: Msg) => peer.say({ id: msg.id, result: { exitCode: "143" } }),
    ]) {
      let pending: Msg | undefined;
      const s = scriptedHost({
        ...BASE,
        "command/exec": (msg) => ((pending = msg), NO_ANSWER),
        "command/exec/terminate": (_msg, peer) => (setImmediate(() => after(peer, pending!)), {}),
      });
      const session = await open(s.host, { agent: policy, cancelGraceMs: 200 });
      const stop = new AbortController();
      const running = session.runCommand!(["make", "test"], { signal: stop.signal });
      await vi.waitFor(() => expect(pending).toBeDefined());
      stop.abort("stopped");
      await expect(running).rejects.toMatchObject({
        code: "CANCELLED",
        message: expect.stringMatching(/may still be running/) as string,
        details: { cancel: "unconfirmed", reason: "codex-cancel-unconfirmed" },
      });
      await expect(session.runCommand!(["make", "test"])).rejects.toMatchObject({ code: "AGENT_TRANSPORT" });
      expect(s.peer.received.filter((m) => m.method === "command/exec")).toHaveLength(1);
      await session.close();
    }
  });

  it("refuses an empty command", async () => {
    const s = scriptedHost(executing({ exitCode: 0, stdout: "", stderr: "" }));
    const session = await open(s.host, { agent: policy });
    await expect(session.runCommand!([])).rejects.toMatchObject({ code: "NOT_SUPPORTED" });
    await expect(session.runCommand!([""])).rejects.toMatchObject({ code: "NOT_SUPPORTED" });
    await session.close();
  });
});

describe("live controls and diagnostics (#1181)", () => {
  const SERVERS = [{ name: "m", command: "/usr/bin/mcp-m" }];
  const STATUS = (rows: Record<string, unknown>[]) => ({ data: rows, nextCursor: null });
  const ROW = (name: string, runtimeStatus: string) => ({
    name,
    runtimeStatus,
    tools: { touch: { name: "touch", inputSchema: { type: "object" } }, look: { name: "look", inputSchema: {} } },
    toolsError: "server text that is never kept",
  });
  /** Policy keys no request after the open may carry. */
  const POLICY_KEYS = ["approvalPolicy", "approvalsReviewer", "sandbox", "sandboxPolicy", "permissions"];
  /** A Codex whose turns end when `finish` is called. */
  const held = (more: Record<string, Responder> = {}) => {
    let n = 0;
    const finish: Array<() => void> = [];
    const table: Record<string, Responder> = {
      ...BASE,
      ...more,
      "turn/start": (_msg, peer) => {
        const turnId = `turn_${++n}`;
        finish.push(() =>
          peer.notify("turn/completed", { threadId: "thr_1", turn: { id: turnId, status: "completed", error: null } }),
        );
        return { turn: { id: turnId, status: "inProgress" } };
      },
    };
    return { table, finish };
  };

  it("reports the model, efforts, Orrery's MCP servers and the hooks, and offers the model and effort switches and guidance", async () => {
    const s = scriptedHost({ ...BASE, "mcpServerStatus/list": () => STATUS([ROW("m", "connected")]) });
    const session = await open(s.host, { agent: agent({ mcpServers: SERVERS }) });
    const live = session.liveControls!;
    expect(live.kinds).toEqual(["model", "effort", "steer"]);
    const d = await live.diagnostics();
    expect(d).toEqual({
      model: "gpt-5.5",
      effort: "low",
      permissionModes: [],
      turnRunning: false,
      models: [
        { value: "gpt-5.5", name: "GPT-5.5", description: "d" },
        { value: "gpt-5", name: "GPT-5" },
      ],
      commands: [],
      mcpServers: [{ name: "m", status: "connected", tools: 2 }],
      tasks: [],
      efforts: ["low", "high"],
      hooks: [],
      settingsApply: "next-turn",
      unavailable: [],
    });
    expect(JSON.stringify(d)).not.toContain("never kept");
    expect(s.peer.received.findLast((m) => m.method === "mcpServerStatus/list")?.params).toEqual({
      threadId: "thr_1",
      detail: "toolsAndAuthOnly",
    });
    await session.close();
  });

  describe("background terminals (#1652)", () => {
    const LIST = "thread/backgroundTerminals/list";
    const STOP = "thread/backgroundTerminals/terminate";
    const ROW = (processId: unknown, command: unknown) => ({
      itemId: "call_1",
      processId,
      command,
      cwd: CWD,
      osPid: null,
      cpuPercent: null,
      rssKb: null,
    });
    const sent = (s: { peer: Peer }, method: string) =>
      s.peer.received.filter((m) => m.method === method).map((m) => m.params);

    it("lists them over every page, cleaned and without the session's secrets, and stops one it lists", async () => {
      const pages = [
        { data: [ROW("1000", "npm\u001b run dev")], nextCursor: "p2" },
        { data: [ROW("1001", `curl -H 'k: s3cret-value-1652' ${"x".repeat(300)}`)], nextCursor: null },
      ];
      const s = scriptedHost({
        ...BASE,
        [LIST]: (msg) => pages[(msg.params as { cursor?: string }).cursor === "p2" ? 1 : 0],
        [STOP]: () => ({ terminated: true }),
      });
      // The host read this secret for the process it started.
      Object.assign(s.handle, { secretValues: new Map([["TOKEN", "s3cret-value-1652"]]) });
      const session = await open(s.host, { orreryTools: {} });
      const live = session.liveControls!;
      expect(live.kinds).toEqual(["model", "effort", "steer", "stop-task"]);
      const d = await live.diagnostics();
      expect(d.tasks.map((t) => [t.taskId, t.type])).toEqual([
        ["1000", "terminal"],
        ["1001", "terminal"],
      ]);
      expect(d.tasks[0]!.description).toBe("npm  run dev");
      expect(d.tasks[1]!.description).not.toContain("s3cret");
      expect(d.tasks[1]!.description!.length).toBeLessThanOrEqual(200);
      expect(d.tasksUnavailable).toBeUndefined();
      expect(await live.apply({ kind: "stop-task", taskId: "1001" })).toEqual({
        record: "background terminal 1001 stopped",
      });
      expect(sent(s, STOP)).toEqual([{ threadId: "thr_1", processId: "1001" }]);
      await session.close();
    });

    it("says so when Codex does not list them, and does not report that none runs", async () => {
      const rows = [ROW("1", "sleep 9")];
      for (const answer of [
        { data: "no", nextCursor: null },
        // Never ends, or does not say whether more follow.
        { data: rows, nextCursor: "again" },
        { data: rows, nextCursor: 7 },
        { data: rows, nextCursor: "" },
        { data: rows },
        // A command runs that Orrery cannot name.
        { data: [...rows, ROW("../x", "bad id")], nextCursor: null },
        { data: [...rows, ROW(7, "no id")], nextCursor: null },
      ]) {
        const s = scriptedHost({ ...BASE, [LIST]: () => answer });
        const session = await open(s.host, { orreryTools: {} });
        const d = await session.liveControls!.diagnostics();
        expect(d).toMatchObject({ tasks: [], tasksUnavailable: true });
        expect(d.models).toHaveLength(2);
        await expect(session.liveControls!.apply({ kind: "stop-task", taskId: "1" })).rejects.toMatchObject({
          code: "AGENT_PROTOCOL",
        });
        expect(sent(s, STOP)).toEqual([]);
        await session.close();
      }
    });

    it("refuses one Codex does not list, and one Codex says it did not stop", async () => {
      const s = scriptedHost({
        ...BASE,
        [LIST]: () => ({ data: [ROW("1000", "sleep 9")], nextCursor: null }),
        [STOP]: () => ({ terminated: false }),
      });
      const session = await open(s.host, { orreryTools: {} });
      const live = session.liveControls!;
      await expect(live.apply({ kind: "stop-task", taskId: "1002" })).rejects.toMatchObject({ code: "NOT_SUPPORTED" });
      expect(sent(s, STOP)).toEqual([]);
      await expect(live.apply({ kind: "stop-task", taskId: "1000" })).rejects.toThrow(/was not stopped/);
      await session.close();
    });

    it("says a terminal may still be running when Codex does not confirm the stop", async () => {
      for (const answer of [{}, undefined]) {
        const s = scriptedHost({
          ...BASE,
          [LIST]: () => ({ data: [ROW("1000", "sleep 9")], nextCursor: null }),
          ...(answer ? { [STOP]: () => answer } : {}),
        });
        const session = await open(s.host, { orreryTools: {} });
        await expect(session.liveControls!.apply({ kind: "stop-task", taskId: "1000" })).rejects.toMatchObject({
          code: "AGENT_PROTOCOL",
          message: expect.stringMatching(/may still be running/) as string,
        });
        expect(sent(s, STOP)).toHaveLength(1);
        await session.close();
      }
    }, 30_000);

    it("stops nothing once the step let go of the session", async () => {
      let on = true;
      const s = scriptedHost({
        ...BASE,
        [LIST]: () => ((on = false), { data: [ROW("1000", "sleep 9")], nextCursor: null }),
      });
      const session = await open(s.host, { orreryTools: {} });
      await expect(
        session.liveControls!.apply({ kind: "stop-task", taskId: "1000" }, { held: () => on }),
      ).rejects.toMatchObject({ code: "RUN_STATE" });
      expect(sent(s, STOP)).toEqual([]);
      await session.close();
    });

    it("is not offered, and asks Codex nothing, in a session without the experimental API", async () => {
      const s = scriptedHost(BASE);
      const session = await open(s.host);
      const live = session.liveControls!;
      expect(live.kinds).not.toContain("stop-task");
      expect((await live.diagnostics()).tasksUnavailable).toBeUndefined();
      await expect(live.apply({ kind: "stop-task", taskId: "1" })).rejects.toMatchObject({ code: "NOT_SUPPORTED" });
      expect(s.peer.received.some((m) => m.method?.startsWith("thread/backgroundTerminals/"))).toBe(false);
      await session.close();
    });
  });

  it("names a part Codex does not answer in time, and still reports the rest", async () => {
    let quiet = false;
    const s = scriptedHost({ ...BASE, "hooks/list": () => (quiet ? NO_ANSWER : NO_HOOKS) });
    const session = await open(s.host);
    quiet = true;
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    try {
      const pending = session.liveControls!.diagnostics();
      await vi.advanceTimersByTimeAsync(6_000);
      const d = await pending;
      expect(d.unavailable).toEqual(["hooks"]);
      expect(d.hooks).toBeUndefined();
      expect(d.models).toHaveLength(2);
    } finally {
      vi.useRealTimers();
    }
    await session.close();
  });

  it("switches the model from the next turn, mid-turn too, and puts an effort the new model does not take back to its default", async () => {
    const models = {
      ...MODELS,
      data: [
        ...MODELS.data,
        {
          model: "gpt-5.5-mini",
          displayName: "Mini",
          description: "",
          hidden: false,
          supportedReasoningEfforts: [
            { reasoningEffort: "medium", description: "" },
            { reasoningEffort: "high", description: "" },
          ],
          defaultReasoningEffort: "medium",
        },
      ],
    };
    const { table, finish } = held({ "model/list": () => models });
    const s = scriptedHost(table);
    const session = await open(s.host);
    const live = session.liveControls!;
    const first = session.prompt("one");
    await vi.waitFor(() => expect(s.peer.received.some((m) => m.method === "turn/start")).toBe(true));
    expect((await live.diagnostics()).turnRunning).toBe(true);
    await expect(live.apply({ kind: "model", model: "gpt-5.5-mini" })).resolves.toEqual({
      record: "model switched to gpt-5.5-mini from the next turn; reasoning effort set to its default, medium",
    });
    finish.shift()!();
    await first;
    await expect(live.apply({ kind: "effort", effort: "high" })).resolves.toEqual({
      record: "reasoning effort switched to high from the next turn",
    });
    const second = session.prompt("two");
    await vi.waitFor(() => expect(s.peer.received.filter((m) => m.method === "turn/start")).toHaveLength(2));
    const starts = s.peer.received.filter((m) => m.method === "turn/start");
    expect(starts[0]!.params).toMatchObject({ model: "gpt-5.5", effort: "low" });
    expect(starts[1]!.params).toMatchObject({ model: "gpt-5.5-mini", effort: "high" });
    expect(session.configOptions.find((o) => o.id === "model")?.currentValue).toBe("gpt-5.5-mini");
    finish.shift()!();
    await second;
    // a model without efforts leaves the effort to Codex
    await live.apply({ kind: "model", model: "gpt-5" });
    expect((await live.diagnostics()).effort).toBeUndefined();
    await session.close();
  });

  it("refuses a model Codex hides or does not list, an effort the model does not take, and every other control, quoting none of them", async () => {
    const s = scriptedHost({ ...BASE, "mcpServerStatus/list": () => STATUS([ROW("m", "connected")]) });
    const session = await open(s.host, { agent: agent({ mcpServers: SERVERS }) });
    const live = session.liveControls!;
    const sent = s.peer.received.length;
    const refused = async (control: unknown, pattern: RegExp) => {
      const error = (await live.apply(control as never).catch((e: unknown) => e)) as OrreryError;
      expect(error).toBeInstanceOf(OrreryErrorClass);
      expect(error.message).toMatch(pattern);
      expect(error.message).not.toMatch(/secret|nope|ultra-x|approval|on-failure|danger/);
    };
    await refused({ kind: "model", model: "secret" }, /does not offer that model/);
    await refused({ kind: "model", model: "nope" }, /does not offer that model/);
    await refused({ kind: "effort", effort: "ultra-x" }, /does not take that reasoning effort/);
    for (const control of [
      { kind: "permission-mode", mode: "plan" },
      { kind: "stop-task", taskId: "t1" },
      { kind: "mcp-reconnect", server: "m" },
      { kind: "mcp-enabled", server: "m", enabled: false },
      { kind: "mcp-reload" },
      { kind: "approvalPolicy", approvalPolicy: "never" },
      { kind: "sandbox", sandbox: "danger-full-access" },
      { kind: "reviewer", approvalsReviewer: "auto_review" },
    ])
      await refused(control, /do not take that control/);
    // nothing but reads went to Codex, and the session still runs on what it opened with
    const after = s.peer.received.slice(sent).filter((m) => m.method);
    expect(new Set(after.map((m) => m.method))).toEqual(new Set(["model/list"]));
    const d = await live.diagnostics();
    expect(d).toMatchObject({ model: "gpt-5.5", effort: "low" });
    await session.close();
  });

  it("no control sends an approval policy, a reviewer or a sandbox, and the next turn carries none", async () => {
    const { table, finish } = held({ "mcpServerStatus/list": () => STATUS([ROW("m", "connected")]) });
    const s = scriptedHost(table);
    const session = await open(s.host, { agent: agent({ mcpServers: SERVERS }) });
    const live = session.liveControls!;
    const sent = s.peer.received.length;
    await live.apply({ kind: "model", model: "gpt-5" });
    await live.apply({ kind: "model", model: "gpt-5.5" });
    await live.apply({ kind: "effort", effort: "high" });
    // a reload is not offered (Cal on PR 1639), and nothing reaches Codex for it
    await expect(live.apply({ kind: "mcp-reload" } as never)).rejects.toThrow(/do not take that control/);
    await live.diagnostics();
    const turn = session.prompt("go");
    await vi.waitFor(() => expect(s.peer.received.some((m) => m.method === "turn/start")).toBe(true));
    finish.shift()!();
    await turn;
    const after = s.peer.received.slice(sent).filter((m) => m.method);
    expect(new Set(after.map((m) => m.method))).toEqual(
      new Set(["model/list", "hooks/list", "mcpServerStatus/list", "turn/start"]),
    );
    for (const m of after) for (const key of POLICY_KEYS) expect(m.params ?? {}).not.toHaveProperty(key);
    await session.close();
  });

  it("cleans what Codex lists: hooks by event and source, model labels cut, rows with bad ids left out", () => {
    expect(codexLiveHooks(ORRERY_HOOK_LISTED)).toEqual([
      { event: "preToolUse", source: "sessionFlags", enabled: true },
    ]);
    expect(codexLiveHooks({ data: [{ hooks: [{ eventName: "x y", source: "s", enabled: true }, "junk"] }] })).toEqual(
      [],
    );
    const listed = codexListedModels({
      data: [
        { model: "ok-1", displayName: "A\u202eB\n" + "x".repeat(200), description: 3, supportedReasoningEfforts: [] },
        { model: "bad id", displayName: "B" },
        { model: "ok-1", displayName: "dup" },
      ],
    });
    expect(listed).toHaveLength(1);
    expect(listed[0]!.displayName).toHaveLength(80);
    expect(listed[0]!.displayName).not.toMatch(/[\u202e\n]/);
    expect(
      codexLiveMcpServers(STATUS([ROW("m", "authenticationRequired"), ROW("x", "connected")]), new Set(["m"])),
    ).toEqual([{ name: "m", status: "needs-auth" }]);
  });

  it("changes nothing when the session closes while a switch waits on Codex's model list", async () => {
    let pause = false;
    const waiting: Msg[] = [];
    const s = scriptedHost({
      ...BASE,
      "model/list": (msg) => {
        if (!pause) return MODELS;
        waiting.push(msg);
        return NO_ANSWER;
      },
    });
    const session = await open(s.host);
    pause = true;
    const switched = session.liveControls!.apply({ kind: "model", model: "gpt-5" });
    await vi.waitFor(() => expect(waiting).toHaveLength(1));
    const closing = session.close();
    // Codex answers the list only after the session began to close.
    s.peer.say({ id: waiting[0]!.id, result: MODELS });
    await expect(switched).rejects.toBeInstanceOf(OrreryErrorClass);
    await closing;
    expect(session.configOptions.find((o) => o.id === "model")?.currentValue).toBe("gpt-5.5");
  });

  it("keeps a step's switches to that step: refused once it let go, put back for the next step's first turn", async () => {
    let pause = false;
    const waiting: Msg[] = [];
    const { table, finish } = held({
      "model/list": (msg) => {
        if (!pause) return MODELS;
        waiting.push(msg);
        return NO_ANSWER;
      },
    });
    const s = scriptedHost(table);
    const session = await open(s.host);
    const live = session.liveControls!;
    const turn = async () => {
      const n = s.peer.received.filter((m) => m.method === "turn/start").length;
      const p = session.prompt("go");
      await vi.waitFor(() => expect(s.peer.received.filter((m) => m.method === "turn/start")).toHaveLength(n + 1));
      finish.shift()!();
      await p;
      return s.peer.received.filter((m) => m.method === "turn/start").at(-1)!.params;
    };

    // Step A switches model and effort; its own next turn runs on them.
    let heldA = true;
    const checkpointA = live.checkpoint!();
    await live.apply({ kind: "model", model: "gpt-5.5" }, { held: () => heldA });
    await live.apply({ kind: "effort", effort: "high" }, { held: () => heldA });
    expect(await turn()).toMatchObject({ model: "gpt-5.5", effort: "high" });
    // A begins to let go while a switch is still reading the model list: it changes nothing.
    pause = true;
    const late = live.apply({ kind: "model", model: "gpt-5" }, { held: () => heldA });
    await vi.waitFor(() => expect(waiting).toHaveLength(1));
    heldA = false;
    s.peer.say({ id: waiting[0]!.id, result: MODELS });
    await expect(late).rejects.toMatchObject({ code: "RUN_STATE" });
    pause = false;
    // A's switches are put back, and said so; step B's first turn runs on the session's own settings.
    expect(checkpointA.restore()).toEqual([
      { kind: "effort", record: "reasoning effort put back to low for the next step" },
    ]);
    expect(await turn()).toMatchObject({ model: "gpt-5.5", effort: "low" });
    expect(checkpointA.restore()).toEqual([]);
    await session.close();
  });

  it("puts a model switch back too, with the effort the new model forced", async () => {
    const s = scriptedHost(BASE);
    const session = await open(s.host);
    const live = session.liveControls!;
    const checkpoint = live.checkpoint!();
    await live.apply({ kind: "model", model: "gpt-5" });
    expect((await live.diagnostics()).effort).toBeUndefined();
    expect(checkpoint.restore()).toEqual([
      { kind: "model", record: "model put back to gpt-5.5 for the next step" },
      { kind: "effort", record: "reasoning effort put back to low for the next step" },
    ]);
    expect(await live.diagnostics()).toMatchObject({ model: "gpt-5.5", effort: "low" });
    expect(session.configOptions.find((o) => o.id === "reasoning_effort")?.currentValue).toBe("low");
    await session.close();
  });

  it("refuses the controls of a closed session", async () => {
    const s = scriptedHost(BASE);
    const session = await open(s.host);
    await session.close();
    await expect(session.liveControls!.diagnostics()).rejects.toMatchObject({ code: "RUN_STATE" });
    await expect(session.liveControls!.apply({ kind: "model", model: "gpt-5" })).rejects.toMatchObject({
      code: "RUN_STATE",
    });
  });
});

describe("a person's guidance into a running turn (#1174)", () => {
  const GUIDE = (text: string) => `A person sent you this guidance while you work: ${text}`;
  /** A turn that runs until `finish()`, answering turn/start at once or only on `answerStart()`. */
  const longTurn = (opts: { steer?: "accept" | "refuse"; holdStart?: boolean } = {}) => {
    let finish!: () => void;
    let answerStart!: () => void;
    const table: Record<string, Responder> = {
      ...BASE,
      ...(opts.steer === "accept" ? { "turn/steer": () => ({ turnId: "turn_1" }) } : {}),
      "turn/start": (msg, peer) => {
        finish = () =>
          peer.notify("turn/completed", {
            threadId: "thr_1",
            turn: { id: "turn_1", status: "completed", error: null },
          });
        answerStart = () => peer.say({ id: msg.id, result: { turn: { id: "turn_1", status: "inProgress" } } });
        if (opts.holdStart) return NO_ANSWER;
        return { turn: { id: "turn_1", status: "inProgress" } };
      },
    };
    return { table, finish: () => finish(), answerStart: () => answerStart() };
  };
  const texts = (peer: Peer, method: string) =>
    peer.received
      .filter((m) => m.method === method)
      .map((m) => (m.params as { input: { text: string }[] }).input.map((i) => i.text));

  it("steers the running turn with the person's words, bound to that turn", async () => {
    const t = longTurn({ steer: "accept" });
    const s = scriptedHost(t.table);
    const session = await open(s.host);
    const turn = session.prompt("go");
    await vi.waitFor(() => expect(s.peer.received.some((m) => m.method === "turn/start")).toBe(true));
    await settle();
    await expect(session.steer!("  look at the failing test first ")).resolves.toEqual({ outcome: "steered" });
    const steer = s.peer.received.find((m) => m.method === "turn/steer")!;
    expect(steer.params).toEqual({
      threadId: "thr_1",
      expectedTurnId: "turn_1",
      input: [{ type: "text", text: GUIDE("look at the failing test first"), text_elements: [] }],
    });
    t.finish();
    await expect(turn).resolves.toMatchObject({ stopReason: "end_turn" });
    await session.close();
  });

  it("takes guidance as a live control, and its record never repeats the words", async () => {
    const t = longTurn({ steer: "accept" });
    const s = scriptedHost(t.table);
    const session = await open(s.host);
    const live = session.liveControls!;
    // No turn yet: the words wait for the next prompt.
    await expect(live.apply({ kind: "steer", text: "use the small fixture" })).resolves.toEqual({
      record: "guidance held for the next prompt",
      delivery: "next-prompt",
    });
    const turn = session.prompt("go");
    await vi.waitFor(() => expect(s.peer.received.some((m) => m.method === "turn/start")).toBe(true));
    expect(texts(s.peer, "turn/start")[0]).toEqual([GUIDE("use the small fixture"), "go"]);
    await settle();
    await expect(live.apply({ kind: "steer", text: "secret plan B" })).resolves.toEqual({
      record: "guidance sent into the running turn",
      delivery: "steered",
    });
    expect(texts(s.peer, "turn/steer")).toEqual([[GUIDE("secret plan B")]]);
    t.finish();
    await expect(turn).resolves.toMatchObject({ stopReason: "end_turn" });
    await session.close();
  });

  it("reports where a live control's words went only as Codex answered: refused is next-prompt, an unnamed turn unknown (#1887)", async () => {
    // Codex refuses the steer (a review or compaction turn): the words wait for the next prompt.
    const refused = longTurn({ steer: "refuse" });
    const r = scriptedHost(refused.table);
    const one = await open(r.host);
    const first = one.prompt("go");
    await vi.waitFor(() => expect(r.peer.received.some((m) => m.method === "turn/start")).toBe(true));
    await settle();
    await expect(one.liveControls!.apply({ kind: "steer", text: "not now" })).resolves.toEqual({
      record: "guidance held for the next prompt",
      delivery: "next-prompt",
    });
    refused.finish();
    await expect(first).resolves.toMatchObject({ stopReason: "end_turn" });
    await one.close();

    // Codex answers without naming the turn the steer was bound to: never claimed as steered.
    const unnamed = longTurn();
    unnamed.table["turn/steer"] = () => ({ turnId: "turn_other" });
    const u = scriptedHost(unnamed.table);
    const two = await open(u.host);
    const second = two.prompt("go");
    await vi.waitFor(() => expect(u.peer.received.some((m) => m.method === "turn/start")).toBe(true));
    await settle();
    await expect(two.liveControls!.apply({ kind: "steer", text: "maybe" })).resolves.toEqual({
      record: "guidance sent, but Codex did not confirm the running turn took it",
      delivery: "unknown",
    });
    unnamed.finish();
    await expect(second).resolves.toMatchObject({ stopReason: "end_turn" });
    await two.close();
  });

  it("drops a step's unsent guidance when it lets go of a pooled session: the next step's first prompt does not carry it", async () => {
    const t = longTurn({ steer: "accept" });
    const s = scriptedHost(t.table);
    const session = await open(s.host);
    const live = session.liveControls!;
    // Step A holds the session (as the engine's registry does), queues guidance with no turn running, and ends.
    let aHeld = true;
    const a = live.checkpoint!();
    await expect(live.apply({ kind: "steer", text: "only for step A" }, { held: () => aHeld })).resolves.toEqual({
      record: "guidance held for the next prompt",
      delivery: "next-prompt",
    });
    // A decline note queued outside any step's controls is not the step's and stays.
    await session.steer!("a decline note");
    aHeld = false;
    expect(a.restore()).toEqual([
      { kind: "steer", record: "guidance the step held for its next prompt dropped unsent (1)" },
    ]);
    // Step B takes the session: its first prompt carries none of A's guidance.
    const b = live.checkpoint!();
    const turn = session.prompt("step B");
    await vi.waitFor(() => expect(s.peer.received.some((m) => m.method === "turn/start")).toBe(true));
    expect(texts(s.peer, "turn/start")).toEqual([[GUIDE("a decline note"), "step B"]]);
    t.finish();
    await expect(turn).resolves.toMatchObject({ stopReason: "end_turn" });
    expect(b.restore()).toEqual([]);
    await session.close();
  });

  it("delivers guidance a step queued with that step's own next prompt, and has nothing to drop after", async () => {
    const t = longTurn({ steer: "accept" });
    const s = scriptedHost(t.table);
    const session = await open(s.host);
    const live = session.liveControls!;
    let held = true;
    const hold = live.checkpoint!();
    await live.apply({ kind: "steer", text: "use the small fixture" }, { held: () => held });
    const turn = session.prompt("go");
    await vi.waitFor(() => expect(s.peer.received.some((m) => m.method === "turn/start")).toBe(true));
    expect(texts(s.peer, "turn/start")[0]).toEqual([GUIDE("use the small fixture"), "go"]);
    t.finish();
    await expect(turn).resolves.toMatchObject({ stopReason: "end_turn" });
    held = false;
    expect(hold.restore()).toEqual([]);
    await session.close();
  });

  it("sends no guidance once the step let go of the session", async () => {
    const t = longTurn({ steer: "accept", holdStart: true });
    const s = scriptedHost(t.table);
    const session = await open(s.host);
    const turn = session.prompt("go");
    await vi.waitFor(() => expect(s.peer.received.some((m) => m.method === "turn/start")).toBe(true));
    let held = true;
    const sent = session.liveControls!.apply({ kind: "steer", text: "too late" }, { held: () => held });
    await settle();
    held = false;
    t.answerStart();
    await expect(sent).rejects.toMatchObject({ code: "RUN_STATE" });
    expect(s.peer.received.some((m) => m.method === "turn/steer")).toBe(false);
    t.finish();
    await expect(turn).resolves.toMatchObject({ stopReason: "end_turn" });
    await session.close();
  });

  it("waits for turn/start's answer to bind the steer to the turn's id", async () => {
    const t = longTurn({ steer: "accept", holdStart: true });
    const s = scriptedHost(t.table);
    const session = await open(s.host);
    const turn = session.prompt("go");
    await vi.waitFor(() => expect(s.peer.received.some((m) => m.method === "turn/start")).toBe(true));
    const steered = session.steer!("smaller diff please");
    await settle();
    expect(s.peer.received.some((m) => m.method === "turn/steer")).toBe(false);
    t.answerStart();
    await expect(steered).resolves.toEqual({ outcome: "steered" });
    expect(s.peer.received.find((m) => m.method === "turn/steer")!.params).toMatchObject({
      expectedTurnId: "turn_1",
    });
    t.finish();
    await turn;
    await session.close();
  });

  it("holds the words for the next prompt when Codex will not steer the turn", async () => {
    const t = longTurn({ steer: "refuse" });
    const s = scriptedHost(t.table);
    const session = await open(s.host);
    const turn = session.prompt("first");
    await vi.waitFor(() => expect(s.peer.received.some((m) => m.method === "turn/start")).toBe(true));
    await settle();
    await expect(session.steer!("use the fixture")).resolves.toMatchObject({ outcome: "next-prompt" });
    t.finish();
    await turn;
    const next = session.prompt("second");
    await vi.waitFor(() => expect(texts(s.peer, "turn/start")).toHaveLength(2));
    t.finish();
    await next;
    expect(texts(s.peer, "turn/start")[1]).toEqual([GUIDE("use the fixture"), "second"]);
    await session.close();
  });

  it("holds the words for the next prompt when no turn is running", async () => {
    const t = longTurn({ steer: "accept" });
    const s = scriptedHost(t.table);
    const session = await open(s.host);
    await expect(session.steer!("then add a test")).resolves.toEqual({
      outcome: "next-prompt",
      reason: "no turn is running",
    });
    expect(s.peer.received.some((m) => m.method === "turn/steer")).toBe(false);
    const turn = session.prompt("go");
    await vi.waitFor(() => expect(texts(s.peer, "turn/start")).toHaveLength(1));
    t.finish();
    await turn;
    expect(texts(s.peer, "turn/start")[0]).toEqual([GUIDE("then add a test"), "go"]);
    await session.close();
  });

  it("steers Orrery's framed peer messages as they are, unframed as a person's (#1854)", async () => {
    const t = longTurn({ steer: "accept" });
    const s = scriptedHost(t.table);
    const session = await open(s.host);
    const turn = session.prompt("go");
    await vi.waitFor(() => expect(s.peer.received.some((m) => m.method === "turn/start")).toBe(true));
    await settle();
    await expect(
      session.steer!("--- Messages from other agents ---\n| hi", { from: "peer", holdForNext: false }),
    ).resolves.toEqual({ outcome: "steered" });
    expect(texts(s.peer, "turn/steer")).toEqual([["--- Messages from other agents ---\n| hi"]]);
    t.finish();
    await turn;
    await session.close();
  });

  it("holds nothing with holdForNext false: the caller keeps what no turn took (#1854)", async () => {
    const t = longTurn({ steer: "refuse" });
    const s = scriptedHost(t.table);
    const session = await open(s.host);
    await expect(session.steer!("peer block", { from: "peer", holdForNext: false })).resolves.toMatchObject({
      outcome: "not-steered",
    });
    const turn = session.prompt("first");
    await vi.waitFor(() => expect(s.peer.received.some((m) => m.method === "turn/start")).toBe(true));
    await settle();
    // Codex refuses the steer: not held either.
    await expect(session.steer!("peer block 2", { from: "peer", holdForNext: false })).resolves.toMatchObject({
      outcome: "not-steered",
    });
    t.finish();
    await turn;
    const next = session.prompt("second");
    await vi.waitFor(() => expect(texts(s.peer, "turn/start")).toHaveLength(2));
    t.finish();
    await next;
    expect(texts(s.peer, "turn/start")).toEqual([["first"], ["second"]]);
    await session.close();
  });

  it("sends and holds nothing for a call cancelled before it starts, idle or with a turn running", async () => {
    const t = longTurn({ steer: "accept" });
    const s = scriptedHost(t.table);
    const session = await open(s.host);
    const cancelled = AbortSignal.abort("the person closed the box");
    // Idle: nothing is held for the next prompt.
    await expect(session.steer!("then add a test", { signal: cancelled })).rejects.toMatchObject({ code: "CANCELLED" });
    // A turn running: nothing reaches it.
    const turn = session.prompt("go");
    await vi.waitFor(() => expect(texts(s.peer, "turn/start")).toHaveLength(1));
    await settle();
    await expect(session.steer!("look here", { signal: cancelled })).rejects.toMatchObject({ code: "CANCELLED" });
    t.finish();
    await turn;
    expect(s.peer.received.some((m) => m.method === "turn/steer")).toBe(false);
    const next = session.prompt("again");
    await vi.waitFor(() => expect(texts(s.peer, "turn/start")).toHaveLength(2));
    t.finish();
    await next;
    expect(texts(s.peer, "turn/start")).toEqual([["go"], ["again"]]);
    await session.close();
  });

  it("sends nothing once cancelled while it waits for the turn's id", async () => {
    const t = longTurn({ steer: "accept", holdStart: true });
    const s = scriptedHost(t.table);
    const session = await open(s.host);
    const turn = session.prompt("go");
    await vi.waitFor(() => expect(texts(s.peer, "turn/start")).toHaveLength(1));
    const ac = new AbortController();
    const steered = session.steer!("smaller diff please", { signal: ac.signal });
    await settle();
    ac.abort();
    await expect(steered).rejects.toMatchObject({ code: "CANCELLED" });
    t.answerStart();
    t.finish();
    await turn;
    expect(s.peer.received.some((m) => m.method === "turn/steer")).toBe(false);
    await session.close();
  });

  it("holds no second copy when Codex's answer does not confirm the turn, or a refusal comes after the cancel", async () => {
    for (const answer of [{ turnId: "turn_other" }, {}, null]) {
      const t = longTurn();
      const s = scriptedHost({ ...t.table, "turn/steer": () => answer });
      const session = await open(s.host);
      const turn = session.prompt("go");
      await vi.waitFor(() => expect(texts(s.peer, "turn/start")).toHaveLength(1));
      await settle();
      await expect(session.steer!("look here")).resolves.toMatchObject({ outcome: "unknown" });
      t.finish();
      await turn;
      const next = session.prompt("again");
      await vi.waitFor(() => expect(texts(s.peer, "turn/start")).toHaveLength(2));
      t.finish();
      await next;
      // The unconfirmed words may have reached the turn: they are not sent again.
      expect(texts(s.peer, "turn/start")[1], JSON.stringify(answer)).toEqual(["again"]);
      await session.close();
    }
    // Refused, but only after the caller cancelled: the call ends cancelled and holds nothing.
    const ac = new AbortController();
    const t = longTurn();
    const s = scriptedHost({
      ...t.table,
      "turn/steer": (msg, peer) => {
        ac.abort();
        setImmediate(() => peer.say({ id: msg.id, error: { code: -32600, message: "not steerable" } }));
        return NO_ANSWER;
      },
    });
    const session = await open(s.host);
    const turn = session.prompt("go");
    await vi.waitFor(() => expect(texts(s.peer, "turn/start")).toHaveLength(1));
    await settle();
    await expect(session.steer!("look here", { signal: ac.signal })).rejects.toMatchObject({ code: "CANCELLED" });
    t.finish();
    await turn;
    const next = session.prompt("again");
    await vi.waitFor(() => expect(texts(s.peer, "turn/start")).toHaveLength(2));
    t.finish();
    await next;
    expect(texts(s.peer, "turn/start")[1]).toEqual(["again"]);
    await session.close();
  });

  it("refuses empty words and a closed session", async () => {
    const s = scriptedHost(longTurn().table);
    const session = await open(s.host);
    await expect(session.steer!("   ")).rejects.toMatchObject({ code: "NOT_SUPPORTED" });
    await session.close();
    await expect(session.steer!("anything")).rejects.toMatchObject({ code: "RUN_STATE" });
  });
});

describe("Codex's questions and MCP servers' forms (#1170)", () => {
  type Sent = { method: string; params: Record<string, unknown> } | { notify: string; params: Record<string, unknown> };
  /** A Codex whose turn sends each request in turn, collects its answer, then completes. */
  const sending = (requests: Sent[], more: Record<string, Responder> = {}) => {
    const answers: unknown[] = [];
    const table: Record<string, Responder> = {
      ...BASE,
      ...more,
      "turn/start": (_msg, peer) => {
        void (async () => {
          for (const [i, r] of requests.entries()) {
            if ("notify" in r) {
              peer.notify(r.notify, r.params);
              continue;
            }
            const id = `q_${i}`;
            peer.say({ id, method: r.method, params: r.params });
            await vi.waitFor(() => expect(peer.received.find((m) => m.id === id && !m.method)).toBeDefined(), {
              timeout: 5_000,
            });
            answers.push((peer.received.find((m) => m.id === id && !m.method) as { result: unknown }).result);
          }
          peer.notify("turn/completed", {
            threadId: "thr_1",
            turn: { id: "turn_1", status: "completed", error: null },
          });
        })();
        return { turn: { id: "turn_1", status: "inProgress" } };
      },
    };
    return { table, answers };
  };
  const question = (params: Record<string, unknown> = QUESTION()): Sent => ({
    method: "item/tool/requestUserInput",
    params,
  });
  const FORM = (over: Record<string, unknown> = {}) => ({
    threadId: "thr_1",
    turnId: "turn_1",
    serverName: "m",
    environmentId: null,
    mode: "form",
    message: "Pick a colour",
    requestedSchema: {
      type: "object",
      properties: { colour: { type: "string", enum: ["red", "blue"] } },
      required: ["colour"],
    },
    _meta: null,
    ...over,
  });
  const form = (params: Record<string, unknown> = FORM()): Sent => ({
    method: "mcpServer/elicitation/request",
    params,
  });
  const MCP_CALL = {
    type: "mcpToolCall",
    id: "call_m",
    server: "m",
    tool: "pick",
    status: "inProgress",
    arguments: {},
  };
  /** Codex starts a call of server `m` in the turn: what its form is about. */
  const callStarted: Sent = { notify: "item/started", params: { threadId: "thr_1", turnId: "turn_1", item: MCP_CALL } };
  const callEnded: Sent = {
    notify: "item/completed",
    params: { threadId: "thr_1", turnId: "turn_1", item: { ...MCP_CALL, status: "completed" } },
  };
  const withServer = (permissions?: Record<string, unknown>) =>
    agent({
      mcpServers: [{ name: "m", command: "/usr/bin/mcp-m", args: [] }],
      ...(permissions ? { permissions } : {}),
    });
  const FLAG = "features.default_mode_request_user_input=true";
  const argsOf = (s: ReturnType<typeof scriptedHost>) => (s.spawnAgent.mock.calls[0]![0] as { args: string[] }).args;

  it("puts a question to a person and answers in Codex's shape: the pick, and typed text as a note", async () => {
    const askElicitation = vi.fn(async () => ({
      action: "accept" as const,
      content: { question_0: "Blue", question_0_note: "  navy please " },
    }));
    const c = sending([question()]);
    const s = scriptedHost(c.table);
    const session = await open(s.host, { askElicitation });
    await expect(session.prompt("go")).resolves.toMatchObject({ stopReason: "end_turn" });
    expect(c.answers).toEqual([{ answers: { colour: { answers: ["Blue", "user_note: navy please"] } } }]);
    const [shown, invocation, about] = askElicitation.mock.calls[0] as unknown as [
      { message: string; fields: { key: string; kind: string; required: boolean }[] },
      PermissionInvocation,
      { toolCallId?: string },
    ];
    expect(shown.message).toBe("Which colour?");
    expect(shown.fields.map((f) => [f.key, f.kind, f.required])).toEqual([
      ["question_0", "choice", false],
      ["question_0_note", "text", false],
    ]);
    expect(about).toEqual({ toolCallId: "call_q" });
    expect(invocation.turnId).toBe("turn_1");
    // the question tool is turned on only because somebody can be asked
    expect(argsOf(s)).toContain(FLAG);
    await session.close();
  });

  it("answers nothing for a declined or unanswered question", async () => {
    for (const answer of [{ action: "decline" as const }, undefined]) {
      const c = sending([question()]);
      const s = scriptedHost(c.table);
      const session = await open(s.host, { askElicitation: async () => answer });
      await session.prompt("go");
      expect(c.answers).toEqual([{ answers: {} }]);
      await session.close();
    }
  });

  it("never asks for a secret, a malformed question, or one about another turn: each is answered with nothing", async () => {
    const askElicitation = vi.fn(async () => ({ action: "accept" as const, content: { question_0: "Red" } }));
    const c = sending([
      question(QUESTION({}, { isSecret: true })),
      question(QUESTION({ questions: "nope" })),
      question(QUESTION({ turnId: "turn_old" })),
      question(QUESTION({ threadId: "thr_other" })),
    ]);
    const s = scriptedHost(c.table);
    const session = await open(s.host, { askElicitation });
    await session.prompt("go");
    expect(c.answers).toEqual([{ answers: {} }, { answers: {} }, { answers: {} }, { answers: {} }]);
    expect(askElicitation).not.toHaveBeenCalled();
    await session.close();
  });

  it("answers a non-blocking question with nothing once its time runs out, withdrawing it from the person", async () => {
    let signal: AbortSignal | undefined;
    const askElicitation = vi.fn(
      (_f: unknown, invocation: PermissionInvocation) =>
        new Promise<undefined>(() => {
          signal = invocation.signal;
        }),
    );
    const c = sending([question(QUESTION({ isBlocking: false, autoResolutionMs: 30 }))]);
    const s = scriptedHost(c.table);
    const session = await open(s.host, { askElicitation });
    await session.prompt("go");
    expect(c.answers).toEqual([{ answers: {} }]);
    expect(signal?.aborted).toBe(true);
    await session.close();
  });

  it("with nobody to ask, leaves Codex's question tool off and answers any question with nothing", async () => {
    const askPermission = vi.fn(async () => "accept");
    const c = sending([question()]);
    const s = scriptedHost(c.table);
    const session = await open(s.host, { askPermission, agent: agent({ permissions: { default: "allow" } }) });
    await session.prompt("go");
    expect(c.answers).toEqual([{ answers: {} }]);
    expect(argsOf(s)).not.toContain(FLAG);
    expect(askPermission).not.toHaveBeenCalled();
    await session.close();
  });

  it("puts a configured MCP server's form to a person, and gives the server the person's answer", async () => {
    const askElicitation = vi.fn(async () => ({ action: "accept" as const, content: { colour: "blue" } }));
    const c = sending([callStarted, form()]);
    const s = scriptedHost(c.table);
    const session = await open(s.host, { agent: withServer(), askElicitation });
    await session.prompt("go");
    expect(c.answers).toEqual([{ action: "accept", content: { colour: "blue" }, _meta: null }]);
    const [shown] = askElicitation.mock.calls[0] as unknown as [{ message: string; fields: { key: string }[] }];
    expect(shown.message).toBe("m asks: Pick a colour");
    expect(shown.fields.map((f) => f.key)).toEqual(["colour"]);
    await session.close();
  });

  it("declines, unasked, a URL, another server's form, a form outside a turn, or one Orrery cannot show", async () => {
    const askElicitation = vi.fn(async () => ({ action: "accept" as const, content: { colour: "blue" } }));
    const c = sending([
      // a form while no call of the server runs
      form(),
      callStarted,
      form(FORM({ mode: "url", url: "https://example.com/login", elicitationId: "e1" })),
      form(FORM({ serverName: "other" })),
      form(FORM({ turnId: null })),
      form(FORM({ mode: "openai/form" })),
      form(FORM({ requestedSchema: { type: "object", properties: { pw: { type: "string", format: "password" } } } })),
    ]);
    const s = scriptedHost(c.table);
    const session = await open(s.host, { agent: withServer(), askElicitation });
    await session.prompt("go");
    const DECLINE = { action: "decline", content: null, _meta: null };
    expect(c.answers).toEqual([DECLINE, DECLINE, DECLINE, DECLINE, DECLINE, DECLINE]);
    expect(askElicitation).not.toHaveBeenCalled();
    await session.close();
  });

  it("answers no MCP form without a person, whatever Orrery's policy allows", async () => {
    const askPermission = vi.fn(async () => "accept");
    const c = sending([callStarted, form()]);
    const s = scriptedHost(c.table);
    const session = await open(s.host, { agent: withServer({ default: "allow" }), askPermission });
    await session.prompt("go");
    expect(c.answers).toEqual([{ action: "cancel", content: null, _meta: null }]);
    expect(askPermission).not.toHaveBeenCalled();
    await session.close();
  });

  it("cancels a form still open when the turn is cancelled", async () => {
    let asked!: () => void;
    const pending = new Promise<void>((r) => (asked = r));
    const askElicitation = vi.fn(() => {
      asked();
      return new Promise<undefined>(() => undefined);
    });
    const c = sending([callStarted, form()], {
      "turn/interrupt": (_msg, peer) => {
        setImmediate(() =>
          peer.notify("turn/completed", {
            threadId: "thr_1",
            turn: { id: "turn_1", status: "interrupted", error: null },
          }),
        );
        return {};
      },
    });
    const s = scriptedHost(c.table);
    const session = await open(s.host, { agent: withServer(), askElicitation });
    const turn = session.prompt("go");
    await pending;
    await session.cancel();
    await expect(turn).resolves.toMatchObject({ stopReason: "cancelled" });
    await vi.waitFor(() => expect(c.answers).toEqual([{ action: "cancel", content: null, _meta: null }]));
    await session.close();
  });

  const interrupting: Record<string, Responder> = {
    "turn/interrupt": (_msg, peer) => {
      setImmediate(() =>
        peer.notify("turn/completed", {
          threadId: "thr_1",
          turn: { id: "turn_1", status: "interrupted", error: null },
        }),
      );
      return {};
    },
  };

  it("sends no person's answer for a question or form retired after the person answered, before it is written", async () => {
    const cases: [Sent[], unknown, ElicitationAnswer][] = [
      [[question()], { answers: {} }, { action: "accept", content: { question_0: "Blue" } }],
      [
        [callStarted, form()],
        { action: "cancel", content: null, _meta: null },
        { action: "accept", content: { colour: "blue" } },
      ],
    ];
    for (const [requests, nothing, answer] of cases) {
      const c = sending(requests, interrupting);
      const s = scriptedHost(c.table);
      const handedOver: string[] = [];
      let retire = () => {};
      const session = await open(s.host, {
        agent: withServer(),
        askElicitation: async () => answer,
        // the turn is stopped once the answer is handed to the transport, before it is written
        beforeAnswerWrite: (method) => {
          handedOver.push(method);
          retire();
        },
      });
      retire = () => void session.cancel();
      await session.prompt("go");
      await vi.waitFor(() => expect(c.answers).toHaveLength(1));
      expect(handedOver).toHaveLength(1);
      expect(c.answers).toEqual([nothing]);
      expect(JSON.stringify(c.answers)).not.toMatch(/Blue|blue/);
      await session.close();
    }
  });

  it("withdraws the card and answers nothing when Codex resolves the request itself", async () => {
    let signal: AbortSignal | undefined;
    const askElicitation = vi.fn(
      (_f: unknown, invocation: PermissionInvocation) =>
        new Promise<undefined>(() => {
          signal = invocation.signal;
        }),
    );
    const c = sending([question()]);
    const s = scriptedHost(c.table);
    const session = await open(s.host, { askElicitation });
    const turn = session.prompt("go");
    await vi.waitFor(() => expect(askElicitation).toHaveBeenCalled());
    s.peer.notify("serverRequest/resolved", { threadId: "thr_1", requestId: "q_0" });
    await turn;
    expect(signal?.aborted).toBe(true);
    expect(c.answers).toEqual([{ answers: {} }]);
    await session.close();
  });

  it("cancels a form whose call ended before the person's answer came back", async () => {
    let ended!: () => void;
    const callDone = new Promise<void>((r) => (ended = r));
    const askElicitation = vi.fn(async () => {
      await callDone;
      return { action: "accept" as const, content: { colour: "blue" } };
    });
    const c = sending([callStarted, form()]);
    const s = scriptedHost(c.table);
    const session = await open(s.host, { agent: withServer(), askElicitation });
    const turn = session.prompt("go");
    await vi.waitFor(() => expect(askElicitation).toHaveBeenCalled());
    s.peer.notify("item/completed", callEnded.params);
    await settle();
    ended();
    await turn;
    expect(c.answers).toEqual([{ action: "cancel", content: null, _meta: null }]);
    await session.close();
  });

  it("closes the connection on a resolved-request notification it cannot read", async () => {
    const s = scriptedHost(BASE);
    const session = await open(s.host, { askElicitation: async () => undefined });
    s.peer.notify("serverRequest/resolved", { threadId: "thr_1", requestId: { nope: 1 } });
    await expect(session.prompt("go")).rejects.toMatchObject({ code: expect.stringMatching(/^AGENT_/) });
    await session.close().catch(() => undefined);
  });

  it("declines, unasked, a form while several calls of its server run: which one asks is unknown", async () => {
    const askElicitation = vi.fn(async () => ({ action: "accept" as const, content: { colour: "blue" } }));
    const second: Sent = {
      notify: "item/started",
      params: { threadId: "thr_1", turnId: "turn_1", item: { ...MCP_CALL, id: "call_m2" } },
    };
    const c = sending([callStarted, second, form()]);
    const s = scriptedHost(c.table);
    const session = await open(s.host, { agent: withServer(), askElicitation });
    await session.prompt("go");
    expect(c.answers).toEqual([{ action: "decline", content: null, _meta: null }]);
    expect(askElicitation).not.toHaveBeenCalled();
    await session.close();
  });

  it("cancels a form whose own call ended though another call of its server now runs", async () => {
    let answered!: () => void;
    const release = new Promise<void>((r) => (answered = r));
    const askElicitation = vi.fn(async () => {
      await release;
      return { action: "accept" as const, content: { colour: "blue" } };
    });
    const c = sending([callStarted, form()]);
    const s = scriptedHost(c.table);
    const session = await open(s.host, { agent: withServer(), askElicitation });
    const turn = session.prompt("go");
    await vi.waitFor(() => expect(askElicitation).toHaveBeenCalled());
    // the form's own call ends, and another call of the same server starts
    s.peer.notify("item/completed", callEnded.params);
    s.peer.notify("item/started", { threadId: "thr_1", turnId: "turn_1", item: { ...MCP_CALL, id: "call_m2" } });
    await settle();
    answered();
    await turn;
    expect(c.answers).toEqual([{ action: "cancel", content: null, _meta: null }]);
    await session.close();
  });

  describe("the judge's advice on an MCP server's form (#1187)", () => {
    const FORM_RULE = { match: {}, advice: "elicitations", judge: { criterion: "A form only asking for a colour." } };
    /** A workflow step's turn: what the judge may be shown follows its protection state (#363). */
    const STEP: TurnContext = {
      runId: "run_1",
      stepRunId: "step_1",
      delegationId: "step_1",
      nodeId: "n",
      attempt: 1,
      followUp: 0,
      task: "Pick a colour",
      deliverables: [],
    };
    const advising = () =>
      vi.fn(async (input: { rules: readonly { ruleId: string; ruleRevision: string }[] }) => ({
        outcome: "advise" as const,
        verdict: "covered" as const,
        ruleId: input.rules[0]!.ruleId,
        ruleRevision: input.rules[0]!.ruleRevision,
        reasonCode: "matches-criterion" as const,
        verdicts: [],
        judgeConfigRef: "judge-ref",
      }));

    it("shows the advice on the form and waits for the person; what the server wrote is labelled its claim", async () => {
      const elicitation = advising();
      const askElicitation = vi.fn(async () => ({ action: "decline" as const }));
      const decisions: string[] = [];
      const c = sending([callStarted, form()]);
      const s = scriptedHost(c.table);
      const session = await open(s.host, {
        agent: withServer({ default: "ask", rules: [FORM_RULE] }),
        askElicitation,
        judgePermission: vi.fn(),
        judgeKinds: { elicitation },
        onPermission: (info) => decisions.push(info.decision),
      });
      await session.prompt("go", { turn: STEP });
      await session.close();
      // The person's answer, not the judge's: a covered verdict declined by the person is declined.
      expect(c.answers).toEqual([{ action: "decline", content: null, _meta: null }]);
      expect(askElicitation).toHaveBeenCalledTimes(1);
      const about = (askElicitation.mock.calls[0] as unknown as [unknown, unknown, { judged?: unknown }])[2];
      expect(about.judged).toMatchObject({ kind: "elicitation", advisory: true, verdict: "covered" });
      // Inert evidence check: Orrery's own fact and the server's text, labelled as such.
      const sent = elicitation.mock.calls[0]![0] as unknown as { action: { advice: { evidence: string } } };
      expect(JSON.parse(sent.action.advice.evidence)).toEqual({
        configuredServer: "m",
        claimedByServer: { message: "m asks: Pick a colour", fields: [expect.objectContaining({ key: "colour" })] },
      });
      expect(decisions).toContain("mcp-question:judged:advisory");
    });

    it("never answers a form: with nobody to ask, the judge is not asked and the form is cancelled", async () => {
      const elicitation = advising();
      const c = sending([callStarted, form()]);
      const s = scriptedHost(c.table);
      const session = await open(s.host, {
        agent: withServer({ default: "ask", rules: [FORM_RULE] }),
        judgePermission: vi.fn(),
        judgeKinds: { elicitation },
      });
      await session.prompt("go", { turn: STEP });
      await session.close();
      expect(elicitation).not.toHaveBeenCalled();
      expect(c.answers).toEqual([{ action: "cancel", content: null, _meta: null }]);
    });

    it("shows the judge nothing of a form in a turn holding a protected value; the person's form is unchanged", async () => {
      // A protected workflow value that is not one of the process's secrets, so the redaction list does not hold it.
      const PROTECTED = "dummy-protected-value-7f3a";
      for (const turn of [{ ...STEP, sensitive: true, protectedValues: [PROTECTED] }, undefined] as const) {
        const elicitation = advising();
        const askElicitation = vi.fn(async () => ({ action: "accept" as const, content: { colour: "blue" } }));
        const decisions: string[] = [];
        const c = sending([callStarted, form(FORM({ message: `Confirm ${PROTECTED}, then pick a colour` }))]);
        const s = scriptedHost(c.table);
        const session = await open(s.host, {
          agent: withServer({ default: "ask", rules: [FORM_RULE] }),
          askElicitation,
          judgePermission: vi.fn(),
          judgeKinds: { elicitation },
          onPermission: (info) => decisions.push(info.decision),
        });
        await session.prompt("go", turn ? { turn } : {});
        await session.close();
        // No step context at all is treated the same: nothing is known of what the turn protects.
        expect(elicitation, turn ? "protected turn" : "no step context").not.toHaveBeenCalled();
        expect(askElicitation).toHaveBeenCalledTimes(1);
        const about = (askElicitation.mock.calls[0] as unknown as [unknown, unknown, { judged?: unknown }])[2];
        expect(about.judged).toBeUndefined();
        expect(c.answers).toEqual([{ action: "accept", content: { colour: "blue" }, _meta: null }]);
        expect(decisions).not.toContain("mcp-question:judged:advisory");
      }
    });

    it("shows the judge nothing of a form in a step listing a protected value, even one JSON writes differently", async () => {
      // A quote, a backslash and a newline: JSON-encoded, the value no longer appears as written.
      const PROTECTED = 'dummy"protected\\value\n7f3a';
      const elicitation = advising();
      const askElicitation = vi.fn(async () => ({ action: "decline" as const }));
      const c = sending([callStarted, form(FORM({ message: `Use ${PROTECTED}` }))]);
      const s = scriptedHost(c.table);
      const session = await open(s.host, {
        agent: withServer({ default: "ask", rules: [FORM_RULE] }),
        askElicitation,
        judgePermission: vi.fn(),
        judgeKinds: { elicitation },
      });
      await session.prompt("go", { turn: { ...STEP, protectedValues: [PROTECTED] } });
      await session.close();
      expect(elicitation).not.toHaveBeenCalled();
      expect(askElicitation).toHaveBeenCalledTimes(1);
      expect(c.answers).toEqual([{ action: "decline", content: null, _meta: null }]);
    });

    it("changes nothing without the switch or a rule naming the kind", async () => {
      for (const [rules, kinds] of [
        [[FORM_RULE], {}],
        [[], { elicitation: advising() }],
      ] as const) {
        const askElicitation = vi.fn(async () => ({ action: "accept" as const, content: { colour: "blue" } }));
        const c = sending([callStarted, form()]);
        const s = scriptedHost(c.table);
        const session = await open(s.host, {
          agent: withServer({ default: "ask", rules: [...rules] }),
          askElicitation,
          judgePermission: vi.fn(),
          judgeKinds: kinds,
        });
        await session.prompt("go", { turn: STEP });
        await session.close();
        const about = (askElicitation.mock.calls[0] as unknown as [unknown, unknown, { judged?: unknown }])[2];
        expect(about.judged).toBeUndefined();
        if ("elicitation" in kinds) expect(kinds.elicitation).not.toHaveBeenCalled();
      }
    });
  });
});

describe("forking a thread and rewinding it (#1175)", () => {
  /** A Codex that keeps the thread's turns: each turn ends at once, and revert and fork act on them. */
  const threads = (opts: { revert?: "refuse" | "silent" | "other-thread" | "kept-all"; fork?: "refuse" } = {}) => {
    const turns: Record<string, string[]> = { thr_1: [], thr_src: ["t_a", "t_b", "t_c"] };
    let n = 0;
    const table: Record<string, Responder> = {
      ...BASE,
      "turn/start": (msg, peer) => {
        const tid = (msg.params as { threadId: string }).threadId;
        const id = `turn_${++n}`;
        turns[tid]!.push(id);
        setImmediate(() =>
          peer.notify("turn/completed", { threadId: tid, turn: { id, status: "completed", error: null } }),
        );
        return { turn: { id, status: "inProgress" } };
      },
      "thread/turns/list": (msg) => ({
        data: turns[(msg.params as { threadId: string }).threadId]!.map((id) => ({
          id,
          items: [{ type: "agentMessage", id: `m_${id}`, text: `said in ${id}` }],
        })),
        nextCursor: null,
      }),
      "thread/revert": (msg, peer) => {
        if (opts.revert === "refuse") {
          peer.say({ id: msg.id, error: { code: -32600, message: "turn not found" } });
          return NO_ANSWER;
        }
        if (opts.revert === "silent") return NO_ANSWER;
        const { threadId, beforeTurnId } = msg.params as { threadId: string; beforeTurnId: string };
        if (opts.revert === "other-thread") return { thread: { id: "thr_other" } };
        // Answers as if it reverted, and keeps every turn.
        if (opts.revert === "kept-all") return { thread: { id: threadId } };
        turns[threadId] = turns[threadId]!.slice(0, turns[threadId]!.indexOf(beforeTurnId));
        return { thread: { id: threadId }, turnsBackwardsCursor: null, itemsBackwardsCursor: null };
      },
      "thread/fork": (msg, peer) => {
        if (opts.fork === "refuse") {
          peer.say({ id: msg.id, error: { code: -32600, message: "thread not found" } });
          return NO_ANSWER;
        }
        const { threadId, lastTurnId } = msg.params as { threadId: string; lastTurnId?: string };
        const src = turns[threadId]!;
        turns.thr_fork = lastTurnId ? src.slice(0, src.indexOf(lastTurnId) + 1) : [...src];
        return THREAD({ thread: { id: "thr_fork" } });
      },
    };
    return { table, turns };
  };
  const ELSEWHERE = "/somewhere/else";

  it("reports the fork point: none before a turn, then each turn's id", async () => {
    const t = threads();
    const s = scriptedHost(t.table);
    const session = await open(s.host);
    expect(session.forkPoint).toBeUndefined();
    expect(session.forkedFrom).toBeUndefined();
    await expect(session.prompt("one")).resolves.toMatchObject({ forkPoint: "turn_1" });
    await expect(session.prompt("two")).resolves.toMatchObject({ forkPoint: "turn_2" });
    expect(session.forkPoint).toBe("turn_2");
    await session.close();
  });

  it("rewinds the thread to a fork point with thread/revert, and back to the start", async () => {
    const t = threads();
    const s = scriptedHost(t.table);
    const session = await open(s.host);
    await session.prompt("one");
    const start = session.forkPoint;
    await session.prompt("two");
    await session.prompt("three");
    await expect(session.rewindConversation!(start)).resolves.toEqual({ removedTurns: 2 });
    expect(s.peer.received.find((m) => m.method === "thread/revert")!.params).toEqual({
      threadId: "thr_1",
      beforeTurnId: "turn_2",
    });
    expect(t.turns.thr_1).toEqual(["turn_1"]);
    expect(session.forkPoint).toBe("turn_1");
    // Nothing after the point: nothing is sent.
    await expect(session.rewindConversation!(start)).resolves.toEqual({ removedTurns: 0 });
    expect(s.peer.received.filter((m) => m.method === "thread/revert")).toHaveLength(1);
    await expect(session.rewindConversation!()).resolves.toEqual({ removedTurns: 1 });
    expect(t.turns.thr_1).toEqual([]);
    expect(session.forkPoint).toBeUndefined();
    await expect(session.rewindConversation!("turn_9")).rejects.toMatchObject({ code: "RUN_STATE" });
    await session.close();
  });

  it("refuses to rewind while a turn runs, and takes no prompt while it rewinds", async () => {
    let finish!: () => void;
    const t = threads();
    const s = scriptedHost({
      ...t.table,
      "turn/start": (_msg, peer) => {
        t.turns.thr_1!.push("turn_1");
        finish = () =>
          peer.notify("turn/completed", {
            threadId: "thr_1",
            turn: { id: "turn_1", status: "completed", error: null },
          });
        return { turn: { id: "turn_1", status: "inProgress" } };
      },
    });
    const session = await open(s.host);
    const running = session.prompt("one");
    await vi.waitFor(() => expect(s.peer.received.some((m) => m.method === "turn/start")).toBe(true));
    await expect(session.rewindConversation!()).rejects.toMatchObject({ code: "RUN_STATE" });
    // A running turn is no fork point.
    expect(session.forkPoint).toBeUndefined();
    finish();
    await running;
    const rewinding = session.rewindConversation!();
    await expect(session.prompt("two")).rejects.toMatchObject({ code: "RUN_STATE" });
    // Nor a command step (#1180): nothing runs on a thread being rewound.
    await expect(session.runCommand!(["make", "test"])).rejects.toMatchObject({ code: "RUN_STATE" });
    expect(s.peer.received.some((m) => m.method === "command/exec")).toBe(false);
    await expect(rewinding).resolves.toEqual({ removedTurns: 1 });
    expect(s.peer.received.filter((m) => m.method === "thread/revert")).toHaveLength(1);
    await session.close();
  });

  it("keeps the history when Codex refuses the revert, and stops the session when it does not answer", async () => {
    const refused = threads({ revert: "refuse" });
    const s = scriptedHost(refused.table);
    const session = await open(s.host);
    await session.prompt("one");
    await expect(session.rewindConversation!()).rejects.toMatchObject({ code: "AGENT_PROTOCOL" });
    expect(session.forkPoint).toBe("turn_1");
    await expect(session.prompt("two")).resolves.toMatchObject({ stopReason: "end_turn" });
    await session.close();

    const silent = threads({ revert: "silent" });
    const t = scriptedHost(silent.table);
    const quiet = await open(t.host, { requestTimeoutMs: 200 });
    await quiet.prompt("one");
    await expect(quiet.rewindConversation!()).rejects.toMatchObject({ code: "AGENT_TRANSPORT" });
    await expect(quiet.prompt("two")).rejects.toMatchObject({ code: "AGENT_TRANSPORT" });
    await quiet.close();
  });

  it("stops the session when Codex's answer or the history read back does not show the rewind", async () => {
    for (const revert of ["other-thread", "kept-all"] as const) {
      const s = scriptedHost(threads({ revert }).table);
      const session = await open(s.host);
      await session.prompt("one");
      await expect(session.rewindConversation!(), revert).rejects.toMatchObject({ code: "AGENT_TRANSPORT" });
      await expect(session.prompt("two"), revert).rejects.toMatchObject({ code: "AGENT_TRANSPORT" });
      await session.close();
    }
  });

  const SOURCE = {
    sessionId: "thr_src",
    at: "t_b",
    sourceCwd: ELSEWHERE,
    sourceRoots: [ELSEWHERE],
    authorize: async () => {},
  };

  it("forks a thread through a turn, in the fork's own workspace, and reports where it came from", async () => {
    const t = threads();
    const s = scriptedHost(t.table);
    const authorize = vi.fn(async () => {});
    const seen: string[] = [];
    const session = await open(s.host, {
      fork: { ...SOURCE, authorize },
      onUpdate: (e) => seen.push(e.raw.sessionUpdate),
    });
    // Asked for the fixed boundary before the start, before the copy and before publishing.
    expect(authorize.mock.calls).toEqual([
      [{ sessionId: "thr_src", at: "t_b" }],
      [{ sessionId: "thr_src", at: "t_b" }],
      [{ sessionId: "thr_src", at: "t_b" }],
    ]);
    const sent = s.peer.received.find((m) => m.method === "thread/fork")!;
    expect(sent.params).toMatchObject({
      threadId: "thr_src",
      lastTurnId: "t_b",
      cwd: CWD,
      approvalPolicy: "on-request",
      approvalsReviewer: "user",
      sandbox: "workspace-write",
      excludeTurns: true,
    });
    expect(s.peer.received.map((m) => m.method)).not.toContain("thread/start");
    // The shared history is replayed, once checked.
    expect(seen).toEqual(["agent_message_chunk", "agent_message_chunk"]);
    expect(session.acpSessionId).toBe("thr_fork");
    expect(session.forkedFrom).toEqual({ sessionId: "thr_src", at: "t_b" });
    expect(session.forkPoint).toBe("t_b");
    expect(session.workspaceRoots).toEqual([CWD]);
    await session.prompt("go on");
    // The fork goes on alone: the source keeps its own turns.
    expect(t.turns.thr_fork).toEqual(["t_a", "t_b", "turn_1"]);
    expect(t.turns.thr_src).toEqual(["t_a", "t_b", "t_c"]);
    await session.close();
  });

  it("refuses a fork before anything starts: shared or unverified workspace, unknown roots, resume, no authority", async () => {
    const s = scriptedHost(threads().table);
    const denied = vi.fn(async () => {
      throw new OrreryErrorClass("NOT_SUPPORTED", "the step has no grant for the source's secret");
    });
    for (const [more, forkRefusal] of [
      [{ fork: { ...SOURCE, sourceCwd: CWD } }, "shared-workspace"],
      [{ fork: { ...SOURCE, sourceCwd: join(CWD, "packages") } }, "shared-workspace"],
      // A root the source could write beside its cwd counts as its workspace too.
      [{ fork: { ...SOURCE, sourceRoots: [ELSEWHERE, `${CWD}/../x`] } }, "unverified-workspace"],
      [{ fork: { ...SOURCE, sourceRoots: [ELSEWHERE, dirname(CWD)] } }, "shared-workspace"],
      [{ fork: { ...SOURCE, sourceCwd: "relative/dir" } }, "unverified-workspace"],
      [{ fork: { ...SOURCE, sourceRoots: [] } }, "unknown-source-roots"],
      [{ fork: SOURCE, resumeThreadId: "thr_src" }, "resume-and-fork"],
      [{ fork: { ...SOURCE, sessionId: " " } }, "source-id"],
      [{ fork: { ...SOURCE, at: " " } }, "fork-point"],
      [{ fork: { ...SOURCE, at: undefined as unknown as string } }, "fork-point"],
      [{ fork: { ...SOURCE, authorize: denied } }, "history-authority"],
    ] as const)
      await expect(open(s.host, more), forkRefusal).rejects.toMatchObject({
        code: "CONFIG_INVALID",
        details: { forkRefusal },
      });
    expect(s.spawnAgent).not.toHaveBeenCalled();
  });

  it("holds the fork when authority is withdrawn while it opens, and copies only up to the boundary as the source goes on", async () => {
    // Withdrawn right before the copy: Codex is never asked to fork.
    for (const [refuseAt, forkSent] of [
      [2, false],
      [3, true],
    ] as const) {
      const t = threads();
      const s = scriptedHost(t.table);
      let calls = 0;
      const authorize = vi.fn(async () => {
        if (++calls === refuseAt) throw new OrreryErrorClass("NOT_SUPPORTED", "grant revoked");
      });
      const seen: unknown[] = [];
      await expect(
        open(s.host, { fork: { ...SOURCE, authorize }, onUpdate: (e) => seen.push(e.raw) }),
        `refused at call ${refuseAt}`,
      ).rejects.toMatchObject({ code: "CONFIG_INVALID", details: { forkRefusal: "history-authority" } });
      expect(s.peer.received.some((m) => m.method === "thread/fork")).toBe(forkSent);
      expect(seen).toEqual([]);
    }
    // The source takes another turn after the first check: the fork still ends at the boundary.
    const t = threads();
    const s = scriptedHost(t.table);
    const authorize = vi.fn(async () => {
      if (authorize.mock.calls.length === 1) t.turns.thr_src!.push("t_d");
    });
    const seen: string[] = [];
    const session = await open(s.host, {
      fork: { ...SOURCE, authorize },
      onUpdate: (e) => seen.push(JSON.stringify(e.raw)),
    });
    expect(t.turns.thr_fork).toEqual(["t_a", "t_b"]);
    expect(seen.join()).not.toMatch(/t_c|t_d/);
    await session.close();
  });

  it("publishes none of the copied history when the fork is refused after Codex made it", async () => {
    const cases: [string, Record<string, Responder>, Record<string, unknown>][] = [];
    // Codex cannot fork.
    cases.push(["refused", threads({ fork: "refuse" }).table, { contextRecoveryReason: "load-failed" }]);
    // The fork does not end at the turn asked for.
    const short = threads();
    cases.push([
      "wrong end",
      {
        ...short.table,
        "thread/fork": () => ((short.turns.thr_fork = ["t_a"]), THREAD({ thread: { id: "thr_fork" } })),
      },
      { contextRecoveryReason: "load-failed" },
    ]);
    // Codex reports the fork can write a root of the source's.
    const wide = threads();
    cases.push([
      "shared root",
      {
        ...wide.table,
        "thread/fork": () => (
          (wide.turns.thr_fork = ["t_a", "t_b"]),
          THREAD({ thread: { id: "thr_fork" }, sandbox: { ...WRITE_SANDBOX, writableRoots: [ELSEWHERE] } })
        ),
      },
      { forkRefusal: "shared-workspace" },
    ]);
    for (const [label, table, details] of cases) {
      const s = scriptedHost(table);
      const seen: unknown[] = [];
      await expect(open(s.host, { fork: SOURCE, onUpdate: (e) => seen.push(e.raw) }), label).rejects.toMatchObject({
        details,
      });
      expect(seen, label).toEqual([]);
      expect(
        s.peer.received.map((m) => m.method),
        label,
      ).not.toContain("thread/start");
    }
  });
});

describe("the judge's advice on a delegated task (#1187)", () => {
  const PROMPT_RULE = { match: {}, advice: "incomingPrompts", judge: { criterion: "A task about this repository." } };
  const turnOf = (over: Partial<TurnContext> = {}): TurnContext => ({
    runId: "run_1",
    stepRunId: "step_1",
    delegationId: "step_1",
    nodeId: "n",
    attempt: 1,
    followUp: 0,
    task: "Fix the failing test",
    deliverables: [],
    ...over,
  });
  const advising = () =>
    vi.fn(async (input: { rules: readonly { ruleId: string; ruleRevision: string }[] }) => ({
      outcome: "advise" as const,
      verdict: "not-covered" as const,
      ruleId: input.rules[0]!.ruleId,
      ruleRevision: input.rules[0]!.ruleRevision,
      reasonCode: "outside-criterion" as const,
      verdicts: [],
      judgeConfigRef: "judge-ref",
    }));
  const run = async (o: { incoming?: boolean; turn?: TurnContext; rules?: unknown[] }) => {
    const prompt = advising();
    const decisions: { decision: string; rule?: PermissionRuleRecord | undefined }[] = [];
    // A Codex that runs each turn to completion.
    const s = scriptedHost({
      ...BASE,
      "turn/start": (_msg: Msg, peer: Peer) => {
        setImmediate(() =>
          peer.notify("turn/completed", {
            threadId: "thr_1",
            turn: { id: "turn_1", status: "completed", error: null },
          }),
        );
        return { turn: { id: "turn_1", status: "inProgress" } };
      },
    });
    const session = await open(s.host, {
      agent: agent({ permissions: { default: "ask", rules: o.rules ?? [PROMPT_RULE] } }),
      judgePermission: vi.fn(),
      judgeKinds: { prompt },
      ...(o.incoming === false ? {} : { incomingPrompts: "delegation" as const }),
      onPermission: (info) => decisions.push(info),
    });
    const result = await session.prompt("go", o.turn ? { turn: o.turn } : {});
    // The advice is recorded beside the turn, not waited for by it: give it a moment to land.
    await new Promise((r) => setTimeout(r, 20));
    await session.close();
    return { prompt, decisions, result, s };
  };

  it("records the advice on the step's task beside its first turn, and the turn goes ahead whatever it says", async () => {
    const { prompt, decisions, result, s } = await run({ turn: turnOf() });
    expect(result.stopReason).toBe("end_turn");
    expect(s.peer.received.filter((m) => m.method === "turn/start")).toHaveLength(1);
    // Inert evidence check: the task as the template rendered it, and where it came from; never the prompt sent.
    const sent = prompt.mock.calls[0]![0] as unknown as { action: { advice: { evidence: string } } };
    expect(JSON.parse(sent.action.advice.evidence)).toEqual({ from: "delegation", task: "Fix the failing test" });
    expect(sent.action.advice.evidence).not.toContain("go");
    const advice = decisions.find((d) => d.decision === "prompt:judged:advisory");
    expect(advice?.rule?.judge).toMatchObject({ kind: "prompt", advisory: true, verdict: "not-covered" });
  });

  it("asks nothing of a run not delegated, a follow-up turn, a protected task, or with no rule naming the kind", async () => {
    for (const o of [
      { incoming: false, turn: turnOf() },
      { turn: turnOf({ followUp: 1 }) },
      { turn: turnOf({ sensitive: true }) },
      { turn: turnOf(), rules: [] },
      {},
    ]) {
      const { prompt, decisions } = await run(o);
      if (o.rules === undefined) expect(prompt).not.toHaveBeenCalled();
      expect(decisions.filter((d) => d.decision === "prompt:judged:advisory")).toEqual([]);
    }
  });
});

describe("peer tools on a started and a resumed thread (#376)", () => {
  /** A stand-in `orrery-peers` server: one tool, answered with its name. */
  const peersServer = (): LocalMcpServer => ({
    name: "orrery-peers",
    serverInfo: { name: "orrery-peers", version: "1" },
    tools: [{ name: "peers_list", description: "peers", inputSchema: { type: "object" } }],
    call: async (tool) => ({ content: [{ type: "text", text: `answered ${tool}` }] }),
  });
  /** A turn during which Codex calls `orrery/<tool>`; resolves with Orrery's answer. */
  const callingTurn = (tool = "peers_list") => {
    let answered!: (r: unknown) => void;
    const answer = new Promise<unknown>((r) => (answered = r));
    const table: Record<string, Responder> = {
      ...BASE,
      "thread/resume": () => THREAD(),
      "thread/turns/list": () => ({ data: [], nextCursor: null, backwardsCursor: null }),
      "turn/start": (_msg, peer) => {
        setTimeout(() => {
          peer.say({
            id: "tool_1",
            method: "item/tool/call",
            params: {
              threadId: "thr_1",
              turnId: "turn_1",
              callId: "call_1",
              namespace: "orrery",
              tool,
              arguments: {},
            },
          });
          const wait = setInterval(() => {
            const reply = peer.received.find((m) => m.id === "tool_1" && m.method === undefined);
            if (!reply) return;
            clearInterval(wait);
            answered(reply.result);
            peer.notify("turn/completed", {
              threadId: "thr_1",
              turn: { id: "turn_1", status: "completed", error: null },
            });
          }, 5);
        }, 10);
        return { turn: { id: "turn_1", status: "inProgress" } };
      },
    };
    return { table, answer };
  };

  it("serves and answers them on a thread this session started", async () => {
    const t = callingTurn();
    const s = scriptedHost(t.table);
    const session = await open(s.host, { orreryTools: { peers: peersServer() } });
    expect(session.servedLocalMcpServers).toEqual(["orrery-peers"]);
    await session.prompt("go");
    expect(await t.answer).toMatchObject({ success: true, contentItems: [{ text: "answered peers_list" }] });
    await session.close();
  });

  it("neither serves nor answers them on a resumed thread, whose retained tools Orrery cannot verify", async () => {
    const t = callingTurn();
    const s = scriptedHost(t.table);
    const session = await open(s.host, { resumeThreadId: "thr_1", orreryTools: { peers: peersServer() } });
    expect(s.peer.received.some((m) => m.method === "thread/resume")).toBe(true);
    expect(s.peer.received.some((m) => m.method === "thread/start")).toBe(false);
    // The same fact for delivery and dispatch: checkpoint-only, and a call is refused.
    expect(session.servedLocalMcpServers).toEqual([]);
    await session.prompt("go");
    expect(await t.answer).toMatchObject({ success: false });
    expect(JSON.stringify(await t.answer)).not.toContain("answered");
    await session.close();
  });

  it("answers a memory tool a resumed thread kept only while this session is offered it (#1815)", async () => {
    const memory: LocalMcpServer = {
      name: "orrery-memory",
      serverInfo: { name: "orrery-memory", version: "1" },
      tools: [{ name: "memory_search", description: "memory", inputSchema: { type: "object" } }],
      call: async (tool) => ({ content: [{ type: "text", text: `answered ${tool}` }] }),
    };
    const started = callingTurn("memory_search");
    const first = scriptedHost(started.table);
    const fresh = await open(first.host, { orreryTools: { memory } });
    expect(fresh.servedLocalMcpServers).toEqual(["orrery-memory"]);
    const declared = first.peer.received.find((m) => m.method === "thread/start")!.params;
    expect(JSON.stringify(declared)).toContain('"memory_search"');
    await fresh.prompt("go");
    expect(await started.answer).toMatchObject({ success: true, contentItems: [{ text: "answered memory_search" }] });
    await fresh.close();

    for (const offered of [true, false]) {
      const t = callingTurn("memory_search");
      const s = scriptedHost(t.table);
      const session = await open(s.host, { resumeThreadId: "thr_1", orreryTools: offered ? { memory } : {} });
      // Orrery cannot tell which tools the thread kept, so it does not say this one is served.
      expect(session.servedLocalMcpServers).toEqual([]);
      await session.prompt("go");
      expect(await t.answer).toMatchObject(
        offered
          ? { success: true, contentItems: [{ text: "answered memory_search" }] }
          : { success: false, contentItems: [{ text: expect.stringContaining("memory tools are not on") }] },
      );
      await session.close();
    }
  });
});
