/**
 * Hard turn and budget caps on the Claude Agent SDK route (#1138): the agent's `claudeCode`
 * caps reach Claude Code as `maxTurns` and `maxBudgetUsd`, Claude Code enforces them, and a
 * cap hit fails the turn with `AGENT_CAP_REACHED`, the cap and the usage so far, never CLI text.
 *
 * `claude` here is the SDK stand-in (a scripted model), so no account and no model are involved.
 */
import { chmod, mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { realpathSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import type { OrreryError } from "@orrery/core";
import { openClaudeSdkSession, type AgentSession } from "../src/index.js";

const STAND_IN = fileURLToPath(new URL("./fixtures/claude-sdk-stand-in.mjs", import.meta.url));
const CLI_TEXT = "SENTINEL-1138-cap-cli-text";

let dir: string;
let claude: string;
let logFile: string;
const sessions: AgentSession[] = [];
beforeEach(async () => {
  dir = realpathSync(await mkdtemp(join(tmpdir(), "orrery-claude-sdk-caps-")));
  claude = join(dir, "claude");
  logFile = join(dir, "stand-in.log");
  await writeFile(claude, `#!/bin/sh\nexec "${process.execPath}" "${STAND_IN}" "$@"\n`);
  await chmod(claude, 0o755);
});
afterEach(async () => {
  await Promise.all(sessions.splice(0).map((s) => s.close()));
  await rm(dir, { recursive: true, force: true });
});

async function open(claudeCode?: { maxTurns?: number; maxBudgetUsd?: number }) {
  const session = await openClaudeSdkSession({
    agent: { id: "claude-sdk", cancelGraceMs: 2_000, ...(claudeCode ? { claudeCode } : {}) },
    hostId: "local",
    cwd: dir,
    preflight: { executable: claude, env: { PATH: process.env.PATH ?? "", STAND_IN_LOG: logFile } },
    startupTimeoutMs: 10_000,
    exitGraceMs: 2_000,
  });
  sessions.push(session);
  return session;
}

async function argv(): Promise<string[]> {
  const lines = (await readFile(logFile, "utf8"))
    .split("\n")
    .filter(Boolean)
    .map((l) => JSON.parse(l) as { argv?: string[] });
  return lines.find((l) => l.argv)!.argv!;
}

const failure = (p: Promise<unknown>) =>
  p.then(
    () => undefined,
    (e: unknown) => e as OrreryError,
  );

describe("turn and budget caps on the Claude Agent SDK route (#1138)", () => {
  it("stops a prompt after maxTurns: 2 with the turn cap and the usage so far", async () => {
    const session = await open({ maxTurns: 2 });
    const error = await failure(session.prompt("loop 5"));
    expect(await argv()).toEqual(expect.arrayContaining(["--max-turns=2"]));
    expect(error?.code).toBe("AGENT_CAP_REACHED");
    expect(error?.details).toEqual({ agentId: "claude-sdk", reason: "turn-cap", maxTurns: 2, turns: 2, costUsd: 0.02 });
    expect(error?.message).toBe(
      "agent claude-sdk: Claude reached the turn cap (2 turns), so the step ended; estimated spend so far $0.0200.",
    );
    expect(JSON.stringify(error?.details)).not.toContain(CLI_TEXT);
    expect(error?.message).not.toContain(CLI_TEXT);
    // The session goes on: the cap ended a turn, not the session.
    expect((await session.prompt("loop 1")).stopReason).toBe("end_turn");
  });

  it("reports a budget cap hit with the spend", async () => {
    const session = await open({ maxBudgetUsd: 0.025 });
    const error = await failure(session.prompt("loop 5"));
    expect(await argv()).toEqual(expect.arrayContaining(["--max-budget-usd=0.025"]));
    expect(error?.code).toBe("AGENT_CAP_REACHED");
    expect(error?.details).toEqual({
      agentId: "claude-sdk",
      reason: "budget-cap",
      maxBudgetUsd: 0.025,
      turns: 3,
      costUsd: 0.03,
    });
    expect(error?.message).toBe(
      "agent claude-sdk: Claude reached the budget cap ($0.0250), so the step ended; estimated spend $0.0300.",
    );
  });

  it("counts the budget across the session's prompts, as Claude Code does", async () => {
    const session = await open({ maxBudgetUsd: 1.5 });
    expect((await session.prompt("loop 2 0.5")).stopReason).toBe("end_turn");
    const error = await failure(session.prompt("loop 2 0.5"));
    expect(error?.details).toMatchObject({ reason: "budget-cap", maxBudgetUsd: 1.5, turns: 2, costUsd: 2 });
    expect(error?.message).toContain("budget cap ($1.50)");
  });

  it("passes no caps when none are set, and a prompt runs to its end", async () => {
    const session = await open();
    expect((await session.prompt("loop 4")).stopReason).toBe("end_turn");
    const args = await argv();
    expect(args.some((a) => a.startsWith("--max-turns"))).toBe(false);
    expect(args.some((a) => a.startsWith("--max-budget-usd"))).toBe(false);
    // A turn limit Orrery did not set is not reported as a cap (#1120's behaviour stands).
    expect((await session.prompt("maxturns")).stopReason).toBe("max_turn_requests");
  });
});
