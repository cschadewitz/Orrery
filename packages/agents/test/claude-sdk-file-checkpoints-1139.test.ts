/**
 * Claude Code's file checkpoints on the Claude Agent SDK route (#1139): with
 * `fileCheckpoints`, the session asks Claude Code to keep a copy of each file before its edit
 * tools change it, sends each turn's message under the id its caller chose, tells its observers
 * a digest of each file an edit tool is about to change and has changed, and on request says
 * which files winding back to a message would put back, or winds them back. Files a shell
 * command wrote are not put back. Without it, nothing is asked of Claude Code and nothing is
 * offered.
 *
 * `claude` here is the stand-in (fixtures/claude-sdk-stand-in.mjs), which keeps copies the way
 * Claude Code does when the SDK switches checkpointing on.
 */
import { randomUUID } from "node:crypto";
import { chmod, mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { realpathSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import type { ConfiguredPermissionPolicy } from "@orrery/core";
import {
  fileDigest,
  openClaudeSdkSession,
  type AgentSession,
  type ClaudeSdkSessionOptions,
  type FileEditObservation,
} from "../src/index.js";

const STAND_IN = fileURLToPath(new URL("./fixtures/claude-sdk-stand-in.mjs", import.meta.url));
const permissions: ConfiguredPermissionPolicy = { default: "allow", rules: [] };
// Not text: a rewind that went through a string would not give these bytes back.
const ORIGINAL = Buffer.from([0x6f, 0x72, 0x63, 0x61, 0x00, 0xff, 0xfe, 0x0a, 0xc3, 0x28, 0x0d, 0x0a]);

let dir: string;
let claude: string;
let log: string;
const sessions: AgentSession[] = [];
beforeEach(async () => {
  dir = realpathSync(await mkdtemp(join(tmpdir(), "orrery-claude-sdk-checkpoints-")));
  claude = join(dir, "claude");
  log = join(dir, "stand-in.log");
  await writeFile(claude, `#!/bin/sh\nexec "${process.execPath}" "${STAND_IN}" "$@"\n`);
  await chmod(claude, 0o755);
});
afterEach(async () => {
  await Promise.all(sessions.splice(0).map((s) => s.close()));
  await rm(dir, { recursive: true, force: true });
});

async function open(extra: Partial<ClaudeSdkSessionOptions> = {}) {
  const session = await openClaudeSdkSession({
    agent: { id: "claude-sdk", cancelGraceMs: 2_000, permissions },
    hostId: "local",
    cwd: dir,
    preflight: { executable: claude, env: { PATH: process.env.PATH ?? "", STAND_IN_LOG: log } },
    startupTimeoutMs: 3_000,
    exitGraceMs: 2_000,
    ...extra,
  });
  sessions.push(session);
  return session;
}

/** What the stand-in logged: its environment at start, the messages it read, the rewinds it was asked. */
async function standIn() {
  const lines = (await readFile(log, "utf8"))
    .split("\n")
    .filter(Boolean)
    .map((l) => JSON.parse(l) as Record<string, unknown>);
  return {
    env: lines.find((l) => l["env"])?.["env"] as Record<string, string>,
    users: lines.flatMap((l) => {
      const m = l["in"] as { type?: string; uuid?: string } | undefined;
      return m?.type === "user" ? [m] : [];
    }),
    rewinds: lines.flatMap((l) => (l["rewind"] ? [l["rewind"] as { user_message_id: string; dry_run?: boolean }] : [])),
  };
}

const edit = (path: string, content: string) => `edit ${JSON.stringify({ path, content })}`;
const shell = (path: string, content: string) => `shell ${JSON.stringify({ path, content })}`;

describe("Claude Code's file checkpoints on the SDK route (#1139)", () => {
  it("winds the files Claude's edit tools changed back byte for byte, and leaves a shell command's", async () => {
    const edited = join(dir, "edited.bin");
    const created = join(dir, "created.txt");
    const shelled = join(dir, "shelled.txt");
    await writeFile(edited, ORIGINAL);
    await writeFile(shelled, "before\n");
    const session = await open({ fileCheckpoints: true });
    expect(session.fileCheckpoints?.sessionId).toBe(session.acpSessionId);

    const step = randomUUID();
    await session.prompt(edit(edited, "changed by Claude\n"), { fileCheckpoint: step });
    await session.prompt(edit(created, "new file\n"), { fileCheckpoint: randomUUID() });
    await session.prompt(shell(shelled, "changed by a command\n"), { fileCheckpoint: randomUUID() });
    expect(await readFile(edited, "utf8")).toBe("changed by Claude\n");

    // Asked which files it would put back; nothing changes.
    expect(await session.fileCheckpoints!.preview(step)).toEqual({
      canRewind: true,
      files: [edited, created],
      insertions: 2,
      deletions: 2,
    });
    expect(await readFile(edited, "utf8")).toBe("changed by Claude\n");

    expect(await session.fileCheckpoints!.rewind(step)).toEqual({ canRewind: true, skippedLinks: 0 });
    expect((await readFile(edited)).equals(ORIGINAL)).toBe(true);
    await expect(readFile(created)).rejects.toThrow(/ENOENT/);
    // A shell command's change is no checkpoint's: it stays.
    expect(await readFile(shelled, "utf8")).toBe("changed by a command\n");

    const seen = await standIn();
    expect(seen.env["CLAUDE_CODE_ENABLE_SDK_FILE_CHECKPOINTING"]).toBe("true");
    expect(seen.users[0]?.uuid).toBe(step);
    expect(seen.rewinds).toEqual([
      { subtype: "rewind_files", user_message_id: step, dry_run: true },
      { subtype: "rewind_files", user_message_id: step },
    ]);
  });

  it("tells its observers each edited file's digest before and after the edit, and nothing of a command", async () => {
    const edited = join(dir, "edited.bin");
    const shelled = join(dir, "shelled.txt");
    await writeFile(edited, ORIGINAL);
    const session = await open({ fileCheckpoints: true });
    const seen: FileEditObservation[] = [];
    const contentAtObservation: string[] = [];
    const stop = session.fileCheckpoints!.observe(async (o) => {
      seen.push(o);
      contentAtObservation.push(await fileDigest(o.path));
    });
    const before = await fileDigest(edited);
    await session.prompt(edit(edited, "changed by Claude\n"), { fileCheckpoint: randomUUID() });
    await session.prompt(shell(shelled, "x\n"), { fileCheckpoint: randomUUID() });
    expect(seen).toEqual([
      { toolUseId: expect.any(String), phase: "before", path: edited, digest: before },
      { toolUseId: seen[0]!.toolUseId, phase: "after", path: edited, digest: await fileDigest(edited) },
    ]);
    expect(before).toMatch(/^sha256:[0-9a-f]{64}$/);
    expect(seen[1]!.digest).not.toBe(before);
    // Each was taken while the file held what it says: the edit waited for the first.
    expect(contentAtObservation).toEqual([seen[0]!.digest, seen[1]!.digest]);

    stop();
    await session.prompt(edit(edited, "again\n"), { fileCheckpoint: randomUUID() });
    expect(seen).toHaveLength(2);
  });

  it("a file the edit creates is seen absent first", async () => {
    const created = join(dir, "created.txt");
    const session = await open({ fileCheckpoints: true });
    const seen: FileEditObservation[] = [];
    session.fileCheckpoints!.observe((o) => void seen.push(o));
    await session.prompt(edit(created, "new\n"), { fileCheckpoint: randomUUID() });
    expect(seen.map((o) => [o.phase, o.digest])).toEqual([
      ["before", "absent"],
      ["after", await fileDigest(created)],
    ]);
  });

  it("says when Claude Code has no checkpoint for the message", async () => {
    const session = await open({ fileCheckpoints: true });
    await session.prompt("hello", { fileCheckpoint: randomUUID() });
    const unknown = randomUUID();
    expect(await session.fileCheckpoints!.preview(unknown)).toEqual({
      canRewind: false,
      error: "No file checkpoint found for this message.",
      files: [],
    });
    expect(await session.fileCheckpoints!.rewind(unknown)).toEqual({
      canRewind: false,
      error: "No file checkpoint found for this message.",
    });
  });

  it("refuses a checkpoint that is not a message id, and a rewind during a turn", async () => {
    const session = await open({ fileCheckpoints: true });
    await expect(session.fileCheckpoints!.preview("../etc")).rejects.toThrow(/a file checkpoint is a message UUID/);
    await expect(session.fileCheckpoints!.rewind("../etc")).rejects.toThrow(/a file checkpoint is a message UUID/);
    const turn = session.prompt("slow", { fileCheckpoint: randomUUID() });
    await expect(session.fileCheckpoints!.rewind(randomUUID())).rejects.toThrow(/a turn is running/);
    await session.cancel();
    await turn.catch(() => undefined);
  });

  it("without fileCheckpoints, keeps no copies, offers no rewind and sends no caller id", async () => {
    const session = await open();
    expect(session.fileCheckpoints).toBeUndefined();
    await session.prompt("hello", { fileCheckpoint: randomUUID() });
    const seen = await standIn();
    expect(seen.env["CLAUDE_CODE_ENABLE_SDK_FILE_CHECKPOINTING"]).toBeUndefined();
    expect(seen.users[0]?.uuid).toBeUndefined();
  });

  it("takes a secret value out of the files a preview names", async () => {
    const secret = "orrery-secret-1139";
    const edited = join(dir, `${secret}.txt`);
    await writeFile(edited, "a\n");
    const session = await open({ fileCheckpoints: true, secretValues: [secret] });
    const step = randomUUID();
    await session.prompt(edit(edited, "b\n"), { fileCheckpoint: step });
    const preview = await session.fileCheckpoints!.preview(step);
    expect(preview.files).toHaveLength(1);
    expect(preview.files[0]).not.toContain(secret);
    await session.fileCheckpoints!.rewind(step);
    expect(await readFile(edited, "utf8")).toBe("a\n");
  });
});
