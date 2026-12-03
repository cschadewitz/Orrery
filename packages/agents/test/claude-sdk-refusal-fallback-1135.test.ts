/**
 * A refused turn stays refused on a Claude Agent SDK session (#1135). When safeguards flag a
 * message, Claude Code by default re-runs it on another model, or offers to. ORCA turns the
 * switch off in the settings it passes and declares no dialog kinds, so the turn ends with the
 * refusal and nobody is asked, even when the session has somebody to ask. A retry Claude Code
 * reports anyway was approved by nobody: the turn fails and the session stops.
 *
 * `claude` is the stand-in (fixtures/claude-sdk-stand-in.mjs): its `refuse` script refuses a
 * flagged message and handles it as Claude Code does. No account, model or classifier.
 */
import { chmod, mkdir, mkdtemp, rm, writeFile } from "node:fs/promises";
import { realpathSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import type { ElicitationForm } from "@orca/core";
import {
  CLAUDE_REFUSAL_SETTINGS,
  openClaudeSdkSession,
  type AgentSession,
  type SessionUpdateEvent,
} from "../src/index.js";

const STAND_IN = fileURLToPath(new URL("./fixtures/claude-sdk-stand-in.mjs", import.meta.url));

let dir: string;
let ws: string;
let claude: string;
const sessions: AgentSession[] = [];
beforeEach(async () => {
  dir = realpathSync(await mkdtemp(join(tmpdir(), "orca-claude-sdk-refusal-")));
  ws = join(dir, "ws");
  await mkdir(ws, { recursive: true });
  claude = join(dir, "claude");
  await writeFile(claude, `#!/bin/sh\ncd "${ws}"\nexec "${process.execPath}" "${STAND_IN}" "$@"\n`);
  await chmod(claude, 0o755);
});
afterEach(async () => {
  await Promise.all(sessions.splice(0).map((s) => s.close()));
  await rm(dir, { recursive: true, force: true });
});

/** A session with somebody to ask, who would pick anything offered. */
async function open(env: Record<string, string> = {}) {
  const asked: ElicitationForm[] = [];
  const session = await openClaudeSdkSession({
    agent: { id: "claude-sdk", cancelGraceMs: 2_000 },
    hostId: "local",
    cwd: ws,
    preflight: { executable: claude, env: { PATH: process.env.PATH ?? "", ...env } },
    startupTimeoutMs: 10_000,
    exitGraceMs: 2_000,
    askElicitation: async (form: ElicitationForm) => {
      asked.push(form);
      return { action: "accept", content: { choice: "retry_fallback" } };
    },
  });
  sessions.push(session);
  return { session, asked };
}

const currentModel = (session: AgentSession) =>
  (session.configOptions ?? []).find((o) => o.id === "model")?.currentValue;

describe("a refused turn on the Claude Agent SDK route (#1135)", () => {
  it("ends with the refusal: no switch to another model, no offer of one, nobody asked", async () => {
    const { session, asked } = await open();
    const events: SessionUpdateEvent[] = [];
    session.onUpdate((e) => events.push(e));
    const result = await session.prompt("refuse");
    expect(result.stopReason).toBe("refusal");
    const reply = events.filter((e) => e.summary.kind === "agent_message_chunk").at(-1)!.summary.text!;
    expect(JSON.parse(reply)).toEqual({ declared: [], settings: CLAUDE_REFUSAL_SETTINGS, retried: false });
    expect(asked).toEqual([]);
    expect(currentModel(session)).toBe("default");
  });

  for (const scope of ["", " local"]) {
    it(`fails the turn and stops the session when Claude Code re-runs it on another model anyway${scope ? " (a subagent's)" : ""}`, async () => {
      const { session, asked } = await open({ STAND_IN_FORCE_FALLBACK: "1" });
      await expect(session.prompt(`refuse${scope}`)).rejects.toThrow(/retried a refused turn on another model/);
      expect(asked).toEqual([]);
      expect(currentModel(session)).toBe("default");
      await expect(session.prompt("hello")).rejects.toThrow();
    });
  }
});
