/**
 * Typed step results on the Claude Agent SDK route (#1137): a session opened with an output
 * schema passes it as the query's `outputFormat`, reports `structuredOutput`, returns Claude
 * Code's `structured_output` as the turn's final answer, leaves Claude's answer tool to Claude
 * Code, and takes only prompts for that same schema. A session without one takes none.
 *
 * `claude` here is the stand-in (fixtures/claude-sdk-stand-in.mjs); the real Claude Code is in
 * packages/cli/test/claude-sdk-acceptance-1120.test.ts.
 */
import { chmod, mkdtemp, rm, writeFile } from "node:fs/promises";
import { realpathSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { openClaudeSdkSession, type AgentSession, type ClaudeSdkSessionOptions } from "../src/index.js";

const STAND_IN = fileURLToPath(new URL("./fixtures/claude-sdk-stand-in.mjs", import.meta.url));
const SENTINEL = "SENTINEL-7c1e-cli-text";
const SCHEMA = {
  type: "object",
  properties: { approve: { type: "boolean" }, reason: { type: "string" } },
  required: ["approve", "reason"],
  additionalProperties: false,
};

let dir: string;
let claude: string;
const sessions: AgentSession[] = [];
beforeEach(async () => {
  dir = realpathSync(await mkdtemp(join(tmpdir(), "orrery-claude-sdk-typed-")));
  claude = join(dir, "claude");
  await writeFile(claude, `#!/bin/sh\nexec "${process.execPath}" "${STAND_IN}" "$@"\n`);
  await chmod(claude, 0o755);
});
afterEach(async () => {
  await Promise.all(sessions.splice(0).map((s) => s.close()));
  await rm(dir, { recursive: true, force: true });
});

async function open(extra: Partial<ClaudeSdkSessionOptions> = {}) {
  const session = await openClaudeSdkSession({
    agent: { id: "claude-sdk", cancelGraceMs: 2_000 },
    hostId: "local",
    cwd: dir,
    preflight: { executable: claude, env: { PATH: process.env.PATH ?? "" } },
    startupTimeoutMs: 10_000,
    exitGraceMs: 2_000,
    ...extra,
  });
  sessions.push(session);
  return session;
}

const text = (s: AgentSession, prompt: string, schema?: Record<string, unknown>) => {
  const chunks: string[] = [];
  const off = s.onUpdate((e) => e.summary.kind === "agent_message_chunk" && chunks.push(e.summary.text ?? ""));
  return s.prompt(prompt, schema ? { outputSchema: schema } : {}).then((turn) => {
    off();
    return { turn, text: chunks.join("") };
  });
};

describe.runIf(process.platform !== "win32")("typed step results on the Claude Agent SDK route (#1137)", () => {
  it("passes the schema to Claude Code and returns its structured output as the final answer", async () => {
    const session = await open({ outputSchema: SCHEMA });
    expect(session.structuredOutput).toBe(true);
    const seen = await text(session, "schema", SCHEMA);
    expect(JSON.parse(seen.text)).toEqual(SCHEMA);
    const turn = await session.prompt(`typed ${JSON.stringify({ approve: true, reason: "fine" })}`, {
      outputSchema: SCHEMA,
    });
    expect(turn.stopReason).toBe("end_turn");
    expect(JSON.parse(turn.finalAnswer!)).toEqual({ approve: true, reason: "fine" });
  });

  it("takes the same schema with its keys in another order", async () => {
    const session = await open({ outputSchema: SCHEMA });
    const reordered = {
      additionalProperties: false,
      required: ["approve", "reason"],
      properties: { reason: { type: "string" }, approve: { type: "boolean" } },
      type: "object",
    };
    const turn = await session.prompt(`typed {"approve":false,"reason":"no"}`, { outputSchema: reordered });
    expect(JSON.parse(turn.finalAnswer!)).toEqual({ approve: false, reason: "no" });
  });

  it("returns no answer from a refused turn, even a schema-valid one", async () => {
    const session = await open({ outputSchema: SCHEMA });
    const turn = await session.prompt(`typed-refused {"approve":true,"reason":"fine"}`, { outputSchema: SCHEMA });
    expect(turn.stopReason).toBe("refusal");
    expect(turn.finalAnswer).toBeUndefined();
  });

  it("refuses a prompt for another schema, or for none, before it reaches Claude", async () => {
    const session = await open({ outputSchema: SCHEMA });
    await expect(session.prompt("hello")).rejects.toMatchObject({ code: "NOT_SUPPORTED" });
    await expect(
      session.prompt("hello", { outputSchema: { type: "object", properties: { other: { type: "string" } } } }),
    ).rejects.toMatchObject({ code: "NOT_SUPPORTED" });
    // The session is still usable for its own schema.
    const turn = await session.prompt(`typed {"approve":true,"reason":"ok"}`, { outputSchema: SCHEMA });
    expect(turn.finalAnswer).toBeDefined();
  });

  it("fails the turn when Claude Code's own retries for a matching answer run out, with no CLI text", async () => {
    const session = await open({ outputSchema: SCHEMA });
    const error = await session.prompt("typed-give-up", { outputSchema: SCHEMA }).catch((e: unknown) => e);
    expect(error).toMatchObject({ code: "ARTIFACT_INVALID" });
    expect(String((error as Error).message)).toMatch(/no answer matching the step's output schema/);
    expect(JSON.stringify(error)).not.toContain(SENTINEL);
  });

  it("leaves Claude's answer tool to Claude Code on a typed session only", async () => {
    const call = `call ${JSON.stringify({ name: "StructuredOutput", input: { approve: true, reason: "x" } })}`;
    const typed = await open({ outputSchema: SCHEMA });
    const allowed = JSON.parse((await text(typed, call, SCHEMA)).text) as { ran: string };
    expect(allowed.ran).toBe("ran");
    // Without a schema the tool is decided like any other: nobody can answer here, so it is denied.
    const plain = await open();
    const denied = JSON.parse((await text(plain, call)).text) as { ran: string };
    expect(["denied", "deny"]).toContain(denied.ran);
  });

  it("a session opened without a schema reports no structured output and takes no schema", async () => {
    const session = await open();
    expect(session.structuredOutput).toBeUndefined();
    await expect(session.prompt("hello", { outputSchema: SCHEMA })).rejects.toMatchObject({ code: "NOT_SUPPORTED" });
    expect((await text(session, "schema")).text).toBe("null");
    const turn = await session.prompt(`typed {"approve":true,"reason":"ok"}`);
    expect(turn.finalAnswer).toBeUndefined();
  });
});
