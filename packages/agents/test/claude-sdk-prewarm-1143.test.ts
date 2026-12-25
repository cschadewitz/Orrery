/**
 * Prewarmed Claude Code processes on the Claude Agent SDK route (#1143): spares kept per agent
 * setup, claimed only by a session with the same setup and only after Orrery's own checks, with
 * every call denied until a session binds its decisions, and a cold start whenever a spare
 * cannot take the session.
 *
 * `claude` here is a stand-in (fixtures/claude-sdk-stand-in.mjs) that parks on `--await-claim`
 * and answers `claim_session`, so no account and no model are involved.
 */
import { chmod, mkdir, mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { realpathSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import type { Options, SpareProcess } from "@anthropic-ai/claude-agent-sdk";
import { AgentSpecSchema, OrreryError } from "@orrery/core";
import {
  CLAUDE_SDK_PREWARM_MAX,
  CLAUDE_SDK_SPARE_FAILURES,
  ClaudeSdkSparePool,
  claudeSdkSpareIneligible,
  claudeSdkSpareKey,
  openClaudeSdkSession,
  type AgentSession,
  type ClaudeSdkHostLevel,
  type ClaudeSdkSessionOptions,
  type LocalMcpServer,
} from "../src/index.js";
import { claudeSdkHostOptions } from "../src/claude-sdk/prewarm.js";
import { alive } from "./process-alive.js";

const STAND_IN = fileURLToPath(new URL("./fixtures/claude-sdk-stand-in.mjs", import.meta.url));
const CLAIMED_ID = "0b7e1f7a-8a4e-4b7c-9d55-2f5d5c1e9a01";

let dir: string;
let workspace: string;
let claude: string;
let logFile: string;
const sessions: AgentSession[] = [];
const pools: ClaudeSdkSparePool[] = [];
beforeEach(async () => {
  dir = realpathSync(await mkdtemp(join(tmpdir(), "orrery-claude-sdk-prewarm-")));
  workspace = join(dir, "ws");
  await mkdir(workspace);
  await mkdir(join(dir, "home"));
  claude = join(dir, "claude");
  logFile = join(dir, "log.jsonl");
  await writeFile(claude, `#!/bin/sh\nexec "${process.execPath}" "${STAND_IN}" "$@"\n`);
  await chmod(claude, 0o755);
});
afterEach(async () => {
  await Promise.all(sessions.splice(0).map((s) => s.close()));
  // Every spare gone before the folder it writes in is removed.
  await Promise.all(pools.splice(0).map((p) => p.close()));
  await rm(dir, { recursive: true, force: true, maxRetries: 5 });
});

function pool(o: ConstructorParameters<typeof ClaudeSdkSparePool>[0] = {}): ClaudeSdkSparePool {
  const p = new ClaudeSdkSparePool(o);
  pools.push(p);
  return p;
}

function env(extra: Record<string, string> = {}): Record<string, string> {
  // HOME is where the SDK parks a spare (`~/.claude/spares/…`).
  return {
    PATH: process.env.PATH ?? "",
    HOME: join(dir, "home"),
    STAND_IN_LOG: logFile,
    STAND_IN_CLAIM_SESSION: CLAIMED_ID,
    ...extra,
  };
}

async function open(spares: ClaudeSdkSessionOptions["spares"], extra: Partial<ClaudeSdkSessionOptions> = {}) {
  const session = await openClaudeSdkSession({
    agent: { id: "claude-sdk", cancelGraceMs: 2_000 },
    hostId: "local",
    cwd: workspace,
    preflight: { executable: claude, env: env() },
    startupTimeoutMs: 10_000,
    exitGraceMs: 2_000,
    spares,
    ...extra,
  });
  sessions.push(session);
  return session;
}

type Line = Record<string, unknown>;
async function lines(): Promise<Line[]> {
  const text = await readFile(logFile, "utf8").catch(() => "");
  return text
    .trim()
    .split("\n")
    .filter(Boolean)
    .map((l) => JSON.parse(l) as Line);
}
const starts = async () => (await lines()).filter((l) => Array.isArray(l.argv));
const parkedStarts = async () => (await starts()).filter((l) => (l.argv as string[]).includes("--await-claim"));
const claims = async () => (await lines()).filter((l) => l.claim);

async function until(check: () => boolean | Promise<boolean>, ms = 8_000): Promise<void> {
  const end = Date.now() + ms;
  while (!(await check())) {
    if (Date.now() > end) throw new Error("condition not reached");
    await new Promise((r) => setTimeout(r, 25));
  }
}

function host(over: Partial<ClaudeSdkHostLevel> = {}): ClaudeSdkHostLevel {
  return {
    agentId: "a",
    hostId: "local",
    executable: "/bin/claude",
    claudeCodeVersion: "2.1.357",
    env: { PATH: "/bin" },
    settingOptions: { settingSources: [] },
    settings: { x: 1 },
    dialogs: false,
    audit: false,
    ...over,
  };
}

describe("start options a spare and a cold start share", () => {
  it("sends Orrery's settings layer as one --settings flag, whatever the SDK's default", () => {
    const callbacks = {
      preToolUse: async () => ({}),
      canUseTool: async () => ({ behavior: "deny" as const, message: "" }),
    };
    const options = claudeSdkHostOptions(host({ settings: { x: 1 } }), callbacks, new AbortController(), () => {
      throw new Error("not started");
    });
    // Pinned: a later SDK defaults to `'initialize'` (over stdin), a change that needs its own review.
    expect(options.settingsDelivery).toBe("argv");
    expect(options.settings).toEqual({ x: 1 });
  });
});

describe("spare keys and eligibility (#1143)", () => {
  it("keys a spare on everything fixed at start, and nothing else", () => {
    const base = claudeSdkSpareKey(host());
    expect(claudeSdkSpareKey(host({ env: { PATH: "/bin" } }))).toBe(base);
    expect(claudeSdkSpareKey(host({ agentId: "b" }))).not.toBe(base);
    expect(claudeSdkSpareKey(host({ env: { PATH: "/bin", ANTHROPIC_MODEL: "x" } }))).not.toBe(base);
    expect(claudeSdkSpareKey(host({ executable: "/other/claude" }))).not.toBe(base);
    expect(claudeSdkSpareKey(host({ claudeCodeVersion: "2.1.333" }))).not.toBe(base);
    expect(claudeSdkSpareKey(host({ settingOptions: { settingSources: ["user"] } }))).not.toBe(base);
    expect(claudeSdkSpareKey(host({ settings: { x: 2 } }))).not.toBe(base);
    expect(claudeSdkSpareKey(host({ dialogs: true }))).not.toBe(base);
    expect(claudeSdkSpareKey(host({ audit: true }))).not.toBe(base);
    // The key is a digest: no value of the environment is kept in it.
    expect(base).toMatch(/^[0-9a-f]{64}$/);
  });

  it("takes 0 to the maximum spares per agent in config, off when left out", () => {
    const agent = (claudeCode: Record<string, unknown>) =>
      AgentSpecSchema.safeParse({ id: "c", type: "acp", command: "claude", driver: "claude-agent-sdk", claudeCode });
    expect(agent({}).success).toBe(true);
    expect(agent({ prewarm: 0 }).success).toBe(true);
    expect(agent({ prewarm: CLAUDE_SDK_PREWARM_MAX }).success).toBe(true);
    expect(agent({ prewarm: CLAUDE_SDK_PREWARM_MAX + 1 }).success).toBe(false);
    expect(agent({ prewarm: -1 }).success).toBe(false);
    expect(agent({ prewarm: 1.5 }).success).toBe(false);
  });

  it("keeps spares from sessions whose setup depends on the session or the folder", () => {
    const ok = {
      resume: false,
      remote: false,
      typedResult: false,
      fileCheckpoints: false,
      caps: false,
      mcpServers: 0,
      secretValues: 0,
      settingSources: ["user"],
    };
    expect(claudeSdkSpareIneligible(ok)).toBeUndefined();
    expect(claudeSdkSpareIneligible({ ...ok, resume: true })).toMatch(/continues/);
    expect(claudeSdkSpareIneligible({ ...ok, remote: true })).toMatch(/another machine/);
    expect(claudeSdkSpareIneligible({ ...ok, typedResult: true })).toMatch(/typed result/);
    expect(claudeSdkSpareIneligible({ ...ok, orreryTools: true })).toMatch(/Orrery's own tools/);
    expect(claudeSdkSpareIneligible({ ...ok, subagents: true })).toMatch(/roles as subagents/);
    expect(claudeSdkSpareIneligible({ ...ok, fileCheckpoints: true })).toMatch(/file checkpoints/);
    expect(claudeSdkSpareIneligible({ ...ok, caps: true })).toMatch(/turn or budget caps/);
    expect(claudeSdkSpareIneligible({ ...ok, mcpServers: 1 })).toMatch(/MCP/);
    expect(claudeSdkSpareIneligible({ ...ok, secretValues: 1 })).toMatch(/secrets/);
    expect(claudeSdkSpareIneligible({ ...ok, settingSources: ["project"] })).toMatch(/workspace/);
    expect(claudeSdkSpareIneligible({ ...ok, settingSources: ["local"] })).toMatch(/workspace/);
  });
});

describe("a spare before it is claimed (#1143)", () => {
  it("denies every call and answers nothing until a session binds its decisions", async () => {
    let options: Options | undefined;
    let closed = 0;
    const fake = {
      claimed: new Promise<never>(() => undefined),
      exited: new Promise<void>(() => undefined),
      claim: () => {
        throw new Error("not in this test");
      },
      close: () => void closed++,
    } as unknown as SpareProcess;
    const p = pool({
      prewarm: async (params) => {
        options = params?.options;
        return fake;
      },
    });
    const h = host({ audit: true, dialogs: true });
    p.fill(h, 1);
    await until(() => p.stats(claudeSdkSpareKey(h)).parked === 1);
    const pre = options!.hooks!.PreToolUse![0]!.hooks[0]!;
    const signal = new AbortController().signal;
    const preInput = {
      hook_event_name: "PreToolUse",
      tool_name: "Bash",
      tool_input: { command: "ls" },
      tool_use_id: "t1",
      session_id: "s",
      transcript_path: "",
      cwd: "/",
    } as never;
    expect(await pre(preInput, "t1", { signal })).toMatchObject({
      hookSpecificOutput: { permissionDecision: "deny" },
    });
    expect(await options!.canUseTool!("Bash", {}, { signal, toolUseID: "t1" } as never)).toMatchObject({
      behavior: "deny",
    });
    expect(await options!.onUserDialog!({ dialogKind: "x" } as never, { signal, requestId: "r" })).toEqual({
      behavior: "cancelled",
    });
    const audited = options!.hooks!.PostToolUse![0]!.hooks[0]!;
    expect(await audited({ hook_event_name: "PostToolUse" } as never, "t1", { signal })).toEqual({});

    // Bound: the session's own callbacks decide, and the audit hooks still answer nothing.
    const spare = p.take(claudeSdkSpareKey(h))!;
    expect(spare).toBeDefined();
    const seen: string[] = [];
    spare.bind({
      preToolUse: async () => (seen.push("pre"), {}),
      canUseTool: async () => (seen.push("can"), { behavior: "allow", updatedInput: {} }),
      auditHooks: { PostToolUse: [{ hooks: [async () => (seen.push("audit"), { continue: false })] }] },
      userDialog: async () => (seen.push("dialog"), { behavior: "completed", result: 1 }),
    });
    expect(await pre(preInput, "t1", { signal })).toEqual({});
    expect(await options!.canUseTool!("Bash", {}, { signal, toolUseID: "t1" } as never)).toMatchObject({
      behavior: "allow",
    });
    expect(await audited({ hook_event_name: "PostToolUse" } as never, "t1", { signal })).toEqual({});
    expect(await options!.onUserDialog!({ dialogKind: "x" } as never, { signal, requestId: "r" })).toEqual({
      behavior: "completed",
      result: 1,
    });
    expect(seen).toEqual(["pre", "can", "audit", "dialog"]);
    expect(() =>
      spare.bind({ preToolUse: async () => ({}), canUseTool: async () => ({ behavior: "deny", message: "" }) }),
    ).toThrow();
    expect(closed).toBe(0);
  });

  it("keeps at most the maximum, stops after failures in a row, and closes on idle", async () => {
    let started = 0;
    let closed = 0;
    const fake = () =>
      ({
        claimed: new Promise<never>(() => undefined),
        exited: new Promise<void>(() => undefined),
        claim: () => undefined,
        close: () => void closed++,
      }) as unknown as SpareProcess;
    const p = pool({
      idleMs: 200,
      prewarm: async () => {
        started++;
        return fake();
      },
    });
    const h = host();
    p.fill(h, 99);
    await until(() => p.stats(claudeSdkSpareKey(h)).parked === CLAUDE_SDK_PREWARM_MAX);
    expect(started).toBe(CLAUDE_SDK_PREWARM_MAX);
    // No session for the idle time: all closed.
    await until(() => closed === CLAUDE_SDK_PREWARM_MAX, 2_000);
    expect(p.stats(claudeSdkSpareKey(h)).parked).toBe(0);

    let failing = 0;
    const broken = pool({
      prewarm: async () => {
        failing++;
        throw new Error("too old");
      },
    });
    for (let i = 0; i < CLAUDE_SDK_SPARE_FAILURES + 2; i++) {
      broken.fill(h, 1);
      await until(() => broken.stats(claudeSdkSpareKey(h)).starting === 0);
    }
    expect(failing).toBe(CLAUDE_SDK_SPARE_FAILURES);
  });
});

describe.runIf(process.platform !== "win32")("a session on a prewarmed Claude Code (#1143)", () => {
  it("starts cold first, then claims a parked spare in its own folder and tops the pool up", async () => {
    const p = pool();
    const spares = { pool: p, count: 1 };
    const first = await open(spares);
    expect(first.acpSessionId).not.toBe(CLAIMED_ID);
    await until(async () => (await parkedStarts()).length === 1);
    const key = claudeSdkSpareKey({
      agentId: "claude-sdk",
      hostId: "local",
      executable: claude,
      claudeCodeVersion: undefined,
      env: env(),
      settingOptions: { settingSources: [] },
      settings: (await import("../src/index.js")).CLAUDE_REFUSAL_SETTINGS,
      dialogs: false,
      audit: true,
    });
    await until(() => p.stats(key).parked === 1);

    const decisions: string[] = [];
    const second = await open(spares, { onPermission: (i) => decisions.push(i.decision) });
    // The claim answered with Claude Code's own session id, and in the session's folder.
    expect(second.acpSessionId).toBe(CLAIMED_ID);
    const claimed = await claims();
    expect(claimed).toHaveLength(1);
    expect(claimed[0]!.parked).toBe(true);
    expect(claimed[0]!.claim).toMatchObject({ subtype: "claim_session", cwd: workspace, permission_mode: "default" });
    // The spare was started with the same fixed setup as a cold session.
    const argv = (await parkedStarts())[0]!.argv as string[];
    expect(argv).toEqual(
      expect.arrayContaining(["--setting-sources=", "--permission-mode=default", "--strict-mcp-config"]),
    );

    // Turns run, and Orrery's own policy decides its tool calls.
    const turn = await second.prompt("hello spare");
    expect(turn.stopReason).toBe("end_turn");
    const texts: string[] = [];
    second.onUpdate((e) => e.summary.kind === "agent_message_chunk" && texts.push(e.summary.text ?? ""));
    await second.prompt(`call ${JSON.stringify({ name: "Bash", input: { command: "curl example.com" }, asks: true })}`);
    expect(JSON.parse(texts.at(-1)!)).toMatchObject({ ran: "deny" });
    expect(decisions.length).toBeGreaterThan(0);

    // A new spare is parked for the next session.
    await until(async () => (await parkedStarts()).length === 2);
  });

  it("does not claim a spare of another setup, and discards the agent's old spares", async () => {
    const p = pool();
    const spares = { pool: p, count: 1 };
    await open(spares);
    await until(async () => (await parkedStarts()).length === 1);
    const old = (await parkedStarts())[0]!.pid as number;
    await until(() => alive(old));
    // Another environment: not the same setup.
    const other = await open(spares, { preflight: { executable: claude, env: env({ ANTHROPIC_MODEL: "x" }) } });
    expect(other.acpSessionId).not.toBe(CLAIMED_ID);
    expect(await claims()).toHaveLength(0);
    // The old spare is gone, and one for the new setup is parked.
    await until(() => !alive(old));
    await until(async () => (await parkedStarts()).length === 2);
  });

  it("starts cold, with nothing run in the spare, when the claim is refused or lands elsewhere", async () => {
    for (const [i, refusal] of [{ STAND_IN_REFUSE_CLAIM: "cwd_not_found" }, { STAND_IN_CLAIM_CWD: "/" }].entries()) {
      // A log of its own per case: the first case's pool may still start its replacement spare.
      logFile = join(dir, `log-${i}.jsonl`);
      const p = pool();
      const spares = { pool: p, count: 1 };
      const preflight = { executable: claude, env: env(refusal) };
      await open(spares, { preflight });
      await until(async () => (await parkedStarts()).length === 1);
      await new Promise((r) => setTimeout(r, 200));
      const session = await open(spares, { preflight });
      expect(await claims()).toHaveLength(1);
      // The session runs on a process of its own, started cold after the spare was let go.
      expect(session.acpSessionId).not.toBe(CLAIMED_ID);
      const turn = await session.prompt("hello cold");
      expect(turn.stopReason).toBe("end_turn");
      const prompted = (await lines()).filter((l) => (l.in as { type?: string } | undefined)?.type === "user");
      expect(prompted).toHaveLength(1);
      await p.close();
    }
  });

  it("refuses the launch, and starts nothing cold, when a refused spare cannot be confirmed stopped", async () => {
    // A spare whose process Orrery can never see exit: its claim is refused.
    let claimSent = 0;
    let rejectClaim: (e: Error) => void = () => undefined;
    const claimed = new Promise<never>((_, reject) => (rejectClaim = reject));
    claimed.catch(() => undefined);
    const fake = {
      claimed,
      exited: new Promise<void>(() => undefined),
      claim: () => {
        claimSent++;
        rejectClaim(new Error("cwd_not_found: SENTINEL-claim-cli-text"));
        return { close: () => undefined };
      },
      close: () => undefined,
    } as unknown as SpareProcess;
    const p = pool({ prewarm: async () => fake });
    const spares = { pool: p, count: 1 };
    // The first session starts cold and has the pool park the (fake) spare for its setup.
    await open(spares);
    const coldStarts = (await starts()).length;
    expect(coldStarts).toBe(1);
    await new Promise((r) => setTimeout(r, 100));
    const refused = await open(spares).catch((e: unknown) => e);
    expect(claimSent).toBe(1);
    expect(refused).toBeInstanceOf(OrreryError);
    expect((refused as OrreryError).code).toBe("AGENT_TRANSPORT");
    expect((refused as OrreryError).details).toMatchObject({
      reason: "spare-cleanup-unconfirmed",
      claim: "cwd_not_found",
    });
    // Nothing of the CLI's text, and no cold Claude Code started beside the spare.
    expect(JSON.stringify((refused as OrreryError).details)).not.toContain("SENTINEL");
    expect((refused as Error).message).not.toContain("SENTINEL");
    await new Promise((r) => setTimeout(r, 300));
    expect((await starts()).length).toBe(coldStarts);
  });

  it("attests the spare's own process before the claim, and refuses an unverified one", async () => {
    const p = pool();
    const spares = { pool: p, count: 1 };
    const attested: number[] = [];
    /** How many claims had been sent when each attestation ran. */
    const claimsWhenAttested: number[] = [];
    let verified = true;
    const runtimeAttestation = {
      required: true,
      attest: async (o: { pid: number | undefined }) => {
        attested.push(o.pid ?? -1);
        claimsWhenAttested.push((await claims()).length);
        return verified
          ? ({ verified: true, claudeCode: "x", sha256: "y" } as const)
          : ({ verified: false, reason: "not pinned" } as const);
      },
    };
    await open(spares, { runtimeAttestation });
    await until(async () => (await parkedStarts()).length === 1);
    await new Promise((r) => setTimeout(r, 200));
    const sparePid = (await parkedStarts())[0]!.pid as number;
    await open(spares, { runtimeAttestation });
    expect(attested.at(-1)).toBe(sparePid);
    // Attested while nothing was claimed yet, then claimed.
    expect(claimsWhenAttested.at(-1)).toBe(0);
    expect(await claims()).toHaveLength(1);

    // Unverified: refused before any claim, and the spare is let go.
    await until(async () => (await parkedStarts()).length === 2);
    await new Promise((r) => setTimeout(r, 200));
    const next = (await parkedStarts())[1]!.pid as number;
    verified = false;
    const refused = await open(spares, { runtimeAttestation }).catch((e: unknown) => e);
    expect(refused).toBeInstanceOf(OrreryError);
    expect((refused as OrreryError).code).toBe("NOT_SUPPORTED");
    expect(await claims()).toHaveLength(1);
    await until(() => !alive(next));
  });

  it("opens a typed step (#1137) cold with its output format, beside a matching parked spare", async () => {
    const p = pool();
    const spares = { pool: p, count: 1 };
    await open(spares);
    await until(async () => (await parkedStarts()).length === 1);
    await new Promise((r) => setTimeout(r, 200));
    const schema = {
      type: "object",
      properties: { approve: { type: "boolean" } },
      required: ["approve"],
    };
    const typed = await open(spares, { outputSchema: schema });
    // Not claimed: a process of its own, started with the schema.
    expect(await claims()).toHaveLength(0);
    expect(typed.acpSessionId).not.toBe(CLAIMED_ID);
    const coldStarts = (await starts()).filter((l) => !(l.argv as string[]).includes("--await-claim"));
    expect(coldStarts).toHaveLength(2);
    const init = (await lines())
      .map((l) => l.in as { type?: string; request?: { subtype?: string; jsonSchema?: unknown } } | undefined)
      .filter((m) => m?.type === "control_request" && m.request?.subtype === "initialize");
    expect(init.some((m) => JSON.stringify(m!.request!.jsonSchema) === JSON.stringify(schema))).toBe(true);
    const turn = await typed.prompt(`typed {"approve":true}`, { outputSchema: schema });
    expect(turn.finalAnswer).toBe(JSON.stringify({ approve: true }));
    // The spare was one this agent's untyped sessions take: the next one claims it.
    const untyped = await open(spares);
    expect(untyped.acpSessionId).toBe(CLAIMED_ID);
    expect(await claims()).toHaveLength(1);
  });

  it("opens a session with file checkpoints (#1139) cold, beside a matching parked spare", async () => {
    const p = pool();
    const spares = { pool: p, count: 1 };
    await open(spares);
    await until(async () => (await parkedStarts()).length === 1);
    await new Promise((r) => setTimeout(r, 200));
    const checkpointed = await open(spares, { fileCheckpoints: true });
    // Not claimed: a process of its own, started with checkpointing on.
    expect(await claims()).toHaveLength(0);
    expect(checkpointed.acpSessionId).not.toBe(CLAIMED_ID);
    expect(checkpointed.fileCheckpoints).toBeDefined();
    const cold = (await starts()).filter((l) => !(l.argv as string[]).includes("--await-claim"));
    expect(cold).toHaveLength(2);
    expect((cold[1]!.env as Record<string, string>)["CLAUDE_CODE_ENABLE_SDK_FILE_CHECKPOINTING"]).toBe("true");
    // The spare never had checkpointing, and the agent's next plain session takes it.
    const parked = (await parkedStarts())[0]!.env as Record<string, string>;
    expect(parked["CLAUDE_CODE_ENABLE_SDK_FILE_CHECKPOINTING"]).toBeUndefined();
    const plain = await open(spares);
    expect(plain.acpSessionId).toBe(CLAIMED_ID);
  });

  it("opens a capped session (#1138) cold with its caps, beside a matching parked spare", async () => {
    const p = pool();
    const spares = { pool: p, count: 1 };
    await open(spares);
    await until(async () => (await parkedStarts()).length === 1);
    await new Promise((r) => setTimeout(r, 200));
    const capped = await open(spares, {
      agent: { id: "claude-sdk", cancelGraceMs: 2_000, claudeCode: { maxTurns: 2, maxBudgetUsd: 0.5 } },
    });
    // Not claimed: a process of its own, started with the caps.
    expect(await claims()).toHaveLength(0);
    expect(capped.acpSessionId).not.toBe(CLAIMED_ID);
    const cold = (await starts()).filter((l) => !(l.argv as string[]).includes("--await-claim"));
    expect(cold).toHaveLength(2);
    expect(cold[1]!.argv).toEqual(expect.arrayContaining(["--max-turns=2", "--max-budget-usd=0.5"]));
    // The spare has no caps, and the agent's next plain session takes it.
    expect((await parkedStarts())[0]!.argv).not.toEqual(expect.arrayContaining(["--max-turns=2"]));
    const plain = await open(spares);
    expect(plain.acpSessionId).toBe(CLAIMED_ID);
  });

  it("opens cold without spares when the session may not use one", async () => {
    const p = pool();
    const spares = { pool: p, count: 2 };
    await open(spares, { secretValues: ["s3cret-value"] });
    await new Promise((r) => setTimeout(r, 300));
    expect(await parkedStarts()).toHaveLength(0);
    await open({ pool: p, count: 0 });
    await new Promise((r) => setTimeout(r, 300));
    expect(await parkedStarts()).toHaveLength(0);
  });

  it("ends a spare no session took with everything in its group, and leaves a taken one's to its session (#1951)", async () => {
    const p = pool();
    const spares = { pool: p, count: 1 };
    const preflight = { executable: claude, env: env({ STAND_IN_DESCENDANT: "1" }) };
    const descendantOf = async (pid: number) =>
      (await lines()).find((l) => l.of === pid)?.descendant as number | undefined;
    const key = claudeSdkSpareKey({
      agentId: "claude-sdk",
      hostId: "local",
      executable: claude,
      claudeCodeVersion: undefined,
      env: preflight.env,
      settingOptions: { settingSources: [] },
      settings: (await import("../src/index.js")).CLAUDE_REFUSAL_SETTINGS,
      dialogs: false,
      audit: true,
    });
    await open(spares, { preflight });
    await until(() => p.stats(key).parked === 1);
    const taken = (await parkedStarts())[0]!.pid as number;
    await until(async () => (await descendantOf(taken)) !== undefined);
    const takenChild = (await descendantOf(taken))!;
    try {
      // A session takes the spare and closes normally: its process ends, what it started does not.
      const session = await open(spares, { preflight });
      expect(session.acpSessionId).toBe(CLAIMED_ID);
      await until(() => p.stats(key).parked === 1);
      await session.close();
      await session.terminated;
      expect(alive(taken)).toBe(false);
      expect(alive(takenChild)).toBe(true);

      // The spare parked for the next session is never taken: closing the pool ends its group.
      const parked = (await parkedStarts())[1]!.pid as number;
      await until(async () => (await descendantOf(parked)) !== undefined);
      const parkedChild = (await descendantOf(parked))!;
      expect(alive(parkedChild)).toBe(true);
      await p.close();
      await until(() => !alive(parked) && !alive(parkedChild));
    } finally {
      // Cleanup must not throw: it would replace the failure it runs after.
      try {
        process.kill(takenChild, "SIGKILL");
      } catch {
        // Already gone.
      }
    }
  });

  it("starts a session with project memory's tools cold and serves them; with role subagents, not (#1815)", async () => {
    const memoryTools: LocalMcpServer = {
      name: "orrery-memory",
      serverInfo: { name: "orrery-memory", version: "1" },
      tools: [{ name: "memory_search", description: "memory", inputSchema: { type: "object" } }],
      call: async () => ({ content: [] }),
    };
    const spares = { pool: pool(), count: 1 };
    await open(spares);
    await until(async () => (await parkedStarts()).length === 1);
    const session = await open(spares, { memoryTools });
    expect(session.acpSessionId).not.toBe(CLAIMED_ID);
    expect(await claims()).toHaveLength(0);
    expect(session.servedLocalMcpServers).toEqual(["orrery-memory"]);
    const permissions = { default: "ask" as const, rules: [] };
    const role = { role: "reviewer", agentId: "r", permissions, description: "Reviews", prompt: "Review." };
    const withRoles = await open(undefined, { memoryTools, subagents: [role] });
    expect(withRoles.servedLocalMcpServers).toEqual([]);
  });

  it("closes every spare when the pool closes", async () => {
    const p = pool();
    await open({ pool: p, count: 2 });
    await until(async () => (await parkedStarts()).length === 2);
    const pids = (await parkedStarts()).map((l) => l.pid as number);
    await until(() => pids.every(alive));
    await p.close();
    await until(() => pids.every((pid) => !alive(pid)));
  });
});
