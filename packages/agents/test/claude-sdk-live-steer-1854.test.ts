/**
 * In-turn steering on the Claude Agent SDK route (#1854): with `liveSteer`, `steer` hands text to
 * the running turn through Orrery's own PostToolUse hook at its next main-thread tool call, never
 * as a second prompt. A turn that ends with no further tool call takes none of it: a peer batch
 * (`holdForNext: false`) comes back `not-steered`, a person's guidance waits for the next prompt.
 */
import { chmod, mkdir, mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { realpathSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { ConfiguredPermissionPolicy } from "@orrery/core";
import { claudeSdkSpareIneligible, openClaudeSdkSession, type AgentSession } from "../src/index.js";

const STAND_IN = fileURLToPath(new URL("./fixtures/claude-sdk-stand-in.mjs", import.meta.url));

let dir: string;
let ws: string;
const sessions: AgentSession[] = [];
beforeEach(async () => {
  dir = realpathSync(await mkdtemp(join(tmpdir(), "orrery-claude-sdk-steer-")));
  ws = join(dir, "ws");
  await mkdir(ws, { recursive: true });
});
afterEach(async () => {
  await Promise.all(sessions.splice(0).map((s) => s.close()));
  await rm(dir, { recursive: true, force: true });
});

const permissions: ConfiguredPermissionPolicy = { default: "allow", rules: [] };
const log = () => join(dir, "stand-in.log");

async function open(liveSteer: boolean): Promise<AgentSession> {
  const claude = join(dir, "claude");
  await writeFile(
    claude,
    `#!/bin/sh\ncd "${ws}"\nSTAND_IN_LOG="${log()}" exec "${process.execPath}" "${STAND_IN}" "$@"\n`,
  );
  await chmod(claude, 0o755);
  const session = await openClaudeSdkSession({
    agent: { id: "claude-sdk", cancelGraceMs: 2_000, permissions },
    hostId: "local",
    cwd: ws,
    preflight: { executable: claude, env: { PATH: process.env.PATH ?? "" } },
    startupTimeoutMs: 10_000,
    exitGraceMs: 2_000,
    liveSteer,
  });
  sessions.push(session);
  return session;
}

/** Starts a `steerable` turn and waits until it is under way; `go()` lets it reach its tool call. */
async function underWay(session: AgentSession, how: "" | "notool" | "lasttool" = "") {
  const flag = join(dir, `go-${Math.random().toString(36).slice(2)}`);
  let working = false;
  const off = session.onUpdate((e) => {
    if (JSON.stringify(e.raw).includes("working")) working = true;
  });
  const done = session.prompt(`steerable ${flag}${how ? ` ${how}` : ""}`);
  await vi.waitFor(() => expect(working).toBe(true), { timeout: 10_000 });
  off();
  return { done, go: () => writeFile(flag, "") };
}

/** What the steer hook answered after the turn's tool call. */
const postToolAnswers = async () =>
  (await lines())
    .filter((l) => l.hook === "PostToolUse")
    .flatMap((l) => (Array.isArray(l.answers) ? (l.answers as unknown[]) : [l.answer]));
/** The user messages Claude Code was sent: the prompts. */
const userMessages = async () =>
  (await lines()).filter((l) => (l.in as { type?: string } | undefined)?.type === "user").map((l) => l.in);

const lines = async () =>
  (await readFile(log(), "utf8"))
    .split("\n")
    .filter(Boolean)
    .map((l) => JSON.parse(l) as Record<string, unknown>);

describe.runIf(process.platform !== "win32")("Claude Agent SDK in-turn steering (#1854)", () => {
  it("has no steer unless opened with liveSteer", async () => {
    const session = await open(false);
    expect("steer" in session).toBe(false);
  });

  it("hands the text to the running turn at its next tool call, and says unknown: Claude Code never confirms it", async () => {
    const session = await open(true);
    const turn = await underWay(session);
    const steered = session.steer!("--- Messages from other agents ---\n| stop editing api.ts", {
      from: "peer",
      holdForNext: false,
    });
    await turn.go();
    // The model answers after the hook, but nothing ties that answer to the hook's output.
    await expect(steered).resolves.toMatchObject({ outcome: "unknown" });
    await expect(turn.done).resolves.toMatchObject({ stopReason: "end_turn" });
    expect(await postToolAnswers()).toContainEqual({
      hookSpecificOutput: {
        hookEventName: "PostToolUse",
        additionalContext: "--- Messages from other agents ---\n| stop editing api.ts",
      },
    });
    // One prompt went in: the steer was no second one.
    expect(await userMessages()).toHaveLength(1);
  });

  it("frames a person's words as guidance", async () => {
    const session = await open(true);
    const turn = await underWay(session);
    const steered = session.steer!("look at the failing test first");
    await turn.go();
    await expect(steered).resolves.toMatchObject({ outcome: "unknown" });
    await turn.done;
    expect(JSON.stringify(await postToolAnswers())).toContain(
      "A person sent you this guidance while you work: look at the failing test first",
    );
  });

  it("reports unknown too when the turn ends right after the hook took the text", async () => {
    const session = await open(true);
    const turn = await underWay(session, "lasttool");
    const steered = session.steer!("peer block", { from: "peer", holdForNext: false });
    await turn.go();
    await expect(steered).resolves.toMatchObject({ outcome: "unknown" });
    await turn.done;
    // The hook did hand it over: whether the model saw it is what is unknown.
    expect(JSON.stringify(await postToolAnswers())).toContain("peer block");
  });

  it("gives a peer batch back when the turn ends with no further tool call", async () => {
    const session = await open(true);
    const turn = await underWay(session, "notool");
    const steered = session.steer!("peer block", { from: "peer", holdForNext: false });
    await turn.go();
    await expect(steered).resolves.toMatchObject({ outcome: "not-steered" });
    await turn.done;
    // Nothing held: the next prompt carries only its own text.
    await session.prompt("hello");
    expect(JSON.stringify(await userMessages())).not.toContain("peer block");
    expect(await postToolAnswers()).toEqual([]);
  });

  it("holds a person's guidance for the next prompt when the turn ends first, or none runs", async () => {
    const session = await open(true);
    const turn = await underWay(session, "notool");
    const steered = session.steer!("smaller diff please");
    await turn.go();
    await expect(steered).resolves.toMatchObject({ outcome: "next-prompt" });
    await turn.done;
    await expect(session.steer!("and add a test")).resolves.toMatchObject({ outcome: "next-prompt" });
    await expect(session.steer!("ignored", { holdForNext: false })).resolves.toMatchObject({
      outcome: "not-steered",
    });
    await session.prompt("hello");
    const sent = JSON.stringify((await userMessages()).at(-1));
    expect(sent).toContain("A person sent you this guidance while you work: smaller diff please");
    expect(sent).toContain("A person sent you this guidance while you work: and add a test");
    expect(sent).not.toContain("ignored");
  });

  it("refuses empty text and a closed session", async () => {
    const session = await open(true);
    await expect(session.steer!("   ")).rejects.toMatchObject({ code: "NOT_SUPPORTED" });
    await session.close();
    await expect(session.steer!("late")).rejects.toMatchObject({ code: "RUN_STATE" });
  });

  it("never takes a prewarmed spare, whose hooks only observe", () => {
    expect(
      claudeSdkSpareIneligible({
        resume: false,
        remote: false,
        typedResult: false,
        fileCheckpoints: false,
        caps: false,
        liveSteer: true,
        mcpServers: 0,
        secretValues: 0,
        settingSources: [],
      }),
    ).toMatch(/running turn/);
  });
});
