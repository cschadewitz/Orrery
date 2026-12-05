/**
 * Forking a Claude Agent SDK session (#1140): a fork shares the source's history up to the point
 * it names and diverges after it, works in its own workspace, and is never opened as a fresh
 * session that silently lost the shared history.
 *
 * `claude` here is the stand-in (fixtures/claude-sdk-stand-in.mjs), which keeps each session's
 * prompts under the id it was given, marks every main-chain entry, and copies a forked session's
 * file up to `--resume-session-at` as Claude Code copies its transcript.
 */
import { chmod, mkdir, mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { realpathSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { OrreryError } from "@orrery/core";
import {
  openClaudeSdkSession,
  claudeSdkDirsOverlap,
  startupTermination,
  type AgentSession,
  type ClaudeSdkFork,
  type ClaudeSdkSessionOptions,
  type SessionContinuity,
} from "../src/index.js";

const STAND_IN = fileURLToPath(new URL("./fixtures/claude-sdk-stand-in.mjs", import.meta.url));
const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/;

let dir: string;
let claude: string;
let transcripts: string;
let log: string;
/** One workspace per session: the source's and each fork's. */
let workspaces: { source: string; a: string; b: string };
const sessions: AgentSession[] = [];
beforeEach(async () => {
  dir = realpathSync(await mkdtemp(join(tmpdir(), "orrery-claude-sdk-fork-")));
  claude = join(dir, "claude");
  transcripts = join(dir, "transcripts");
  log = join(dir, "stand-in.log");
  workspaces = { source: join(dir, "source"), a: join(dir, "fork-a"), b: join(dir, "fork-b") };
  await mkdir(transcripts);
  for (const w of Object.values(workspaces)) await mkdir(w);
  await writeFile(claude, `#!/bin/sh\nexec "${process.execPath}" "${STAND_IN}" "$@"\n`);
  await chmod(claude, 0o755);
});
afterEach(async () => {
  await Promise.all(sessions.splice(0).map((s) => s.close()));
  await rm(dir, { recursive: true, force: true });
});

async function open(extra: Partial<ClaudeSdkSessionOptions> = {}) {
  const continuity: SessionContinuity[] = [];
  const session = await openClaudeSdkSession({
    agent: { id: "claude-sdk", cancelGraceMs: 2_000 },
    hostId: "local",
    cwd: workspaces.source,
    preflight: {
      executable: claude,
      env: { PATH: process.env.PATH ?? "", STAND_IN_TRANSCRIPTS: transcripts, STAND_IN_LOG: log },
    },
    startupTimeoutMs: 3_000,
    exitGraceMs: 2_000,
    onSessionContinuity: (c) => continuity.push(c),
    ...extra,
  });
  sessions.push(session);
  return { session, continuity };
}

const failure = (p: Promise<unknown>) =>
  p.then(
    () => {
      throw new Error("expected the open to fail");
    },
    (e: unknown) => e as OrreryError,
  );

async function history(session: AgentSession): Promise<string[]> {
  const texts: string[] = [];
  const off = session.onUpdate((e) => {
    if (e.summary.kind === "agent_message_chunk") texts.push(e.summary.text ?? "");
  });
  await session.prompt("history");
  off();
  return JSON.parse(texts.join("")) as string[];
}

async function launches(): Promise<{ argv: string[]; cwd: string }[]> {
  const lines = (await readFile(log, "utf8").catch(() => "")).split("\n").filter(Boolean);
  return lines
    .map((l) => JSON.parse(l) as { argv?: string[]; cwd?: string })
    .flatMap((l) => (l.argv && l.cwd ? [{ argv: l.argv, cwd: l.cwd }] : []));
}

describe("forking a Claude Agent SDK session (#1140)", () => {
  it("reports where a fork would branch: at the start and after each turn", async () => {
    const { session } = await open();
    expect(session.forkPoint).toBeUndefined();
    const first = await session.prompt("hello one");
    expect(first.forkPoint).toEqual(expect.any(String));
    expect(session.forkPoint).toBe(first.forkPoint);
    const second = await session.prompt("hello two");
    expect(second.forkPoint).not.toBe(first.forkPoint);
    expect(session.forkedFrom).toBeUndefined();
  });

  it("gives two forks from one point the shared history, then lets them diverge", async () => {
    const source = await open();
    const point = (await source.session.prompt("shared step")).forkPoint!;
    await source.session.prompt("source only");
    const sourceId = source.session.acpSessionId;

    const a = await open({
      cwd: workspaces.a,
      fork: { sessionId: sourceId, at: point, sourceCwd: workspaces.source, sourceAdditionalDirectories: [] },
    });
    const b = await open({
      cwd: workspaces.b,
      fork: { sessionId: sourceId, at: point, sourceCwd: workspaces.source, sourceAdditionalDirectories: [] },
    });
    for (const fork of [a, b]) {
      expect(fork.session.acpSessionId).toMatch(UUID);
      expect(fork.session.acpSessionId).not.toBe(sourceId);
      expect(fork.session.forkedFrom).toEqual({ sessionId: sourceId, at: point });
      expect(fork.session.forkPoint).toBe(point);
      expect(fork.continuity).toEqual([{ mode: "loaded", reason: "load-supported" }]);
    }
    expect(a.session.acpSessionId).not.toBe(b.session.acpSessionId);

    await a.session.prompt("approach A");
    await b.session.prompt("approach B");
    // Each sees what came before the point, and only its own turns after it.
    expect(await history(a.session)).toEqual(["shared step", "approach A", "history"]);
    expect(await history(b.session)).toEqual(["shared step", "approach B", "history"]);
    // The source's own transcript is untouched by its forks.
    expect(await history(source.session)).toEqual(["shared step", "source only", "history"]);

    // Claude Code was asked for a fork of the source, under Orrery's id, in the fork's workspace.
    const forks = (await launches()).filter((l) => l.argv.includes("--fork-session"));
    expect(forks.map((l) => l.cwd).sort()).toEqual([workspaces.a, workspaces.b].sort());
    for (const { argv } of forks) {
      expect(argv).toContain(`--resume=${sourceId}`);
      expect(argv).toContain(`--resume-session-at=${point}`);
      expect(argv.filter((f) => f.startsWith("--session-id="))).toHaveLength(1);
    }
  });

  it("takes the whole history when no point is named", async () => {
    const source = await open();
    await source.session.prompt("one");
    await source.session.prompt("two");
    const fork = await open({
      cwd: workspaces.a,
      fork: { sessionId: source.session.acpSessionId, sourceCwd: workspaces.source, sourceAdditionalDirectories: [] },
    });
    expect(await history(fork.session)).toEqual(["one", "two", "history"]);
    const [launch] = (await launches()).filter((l) => l.argv.includes("--fork-session"));
    expect(launch!.argv.some((f) => f.startsWith("--resume-session-at"))).toBe(false);
  });

  it("never opens a fork in, inside or around the source's workspace", async () => {
    const source = await open();
    await source.session.prompt("one");
    const sessionId = source.session.acpSessionId;
    const before = (await launches()).length;
    for (const extra of [
      { cwd: workspaces.source },
      { cwd: join(workspaces.source, ".") },
      { cwd: dir },
      { cwd: workspaces.a, additionalDirectories: [workspaces.source] },
    ] as const) {
      await mkdir(extra.cwd, { recursive: true });
      const error = await failure(
        open({ ...extra, fork: { sessionId, sourceCwd: workspaces.source, sourceAdditionalDirectories: [] } }),
      );
      expect(error).toBeInstanceOf(OrreryError);
      expect(error.code).toBe("CONFIG_INVALID");
      expect(error.details).toMatchObject({ forkRefusal: "shared-workspace" });
    }
    expect(await launches()).toHaveLength(before);
  });

  it("compares workspaces by whole path components, never by text", () => {
    const root = join(dir, "w");
    expect(claudeSdkDirsOverlap(root, root)).toBe(true);
    expect(claudeSdkDirsOverlap(join(root, "a"), root)).toBe(true);
    expect(claudeSdkDirsOverlap(root, join(root, "a", "b"))).toBe(true);
    // A child named `..foo` is inside, not a parent: refused as overlapping.
    expect(claudeSdkDirsOverlap(join(root, "..foo"), root)).toBe(true);
    // Siblings that only share a prefix are apart.
    expect(claudeSdkDirsOverlap(join(dir, "w-other"), root)).toBe(false);
    expect(claudeSdkDirsOverlap(join(dir, "x"), root)).toBe(false);
  });

  it("refuses a fork whose or whose source's write roots are unknown, unverified or shared", async () => {
    const source = await open();
    await source.session.prompt("one");
    const sessionId = source.session.acpSessionId;
    const extraRoot = join(dir, "source-extra");
    await mkdir(extraRoot);
    await mkdir(join(workspaces.source, "..foo"));
    const before = (await launches()).length;
    const cases: [Partial<ClaudeSdkSessionOptions>, string][] = [
      // The source's additional write roots were not given at all.
      [
        { cwd: workspaces.a, fork: { sessionId, sourceCwd: workspaces.source } as unknown as ClaudeSdkFork },
        "unknown-source-roots",
      ],
      // A root that does not exist on disk cannot be shown to be apart.
      [
        {
          cwd: workspaces.a,
          fork: { sessionId, sourceCwd: workspaces.source, sourceAdditionalDirectories: [join(dir, "gone")] },
        },
        "unverified-workspace",
      ],
      [
        {
          cwd: workspaces.a,
          additionalDirectories: [join(dir, "missing")],
          fork: { sessionId, sourceCwd: workspaces.source, sourceAdditionalDirectories: [] },
        },
        "unverified-workspace",
      ],
      // The fork's checkout is one the source could also write to.
      [
        { cwd: extraRoot, fork: { sessionId, sourceCwd: workspaces.source, sourceAdditionalDirectories: [extraRoot] } },
        "shared-workspace",
      ],
      // A `..foo` directory inside the source's checkout is still the source's.
      [
        {
          cwd: join(workspaces.source, "..foo"),
          fork: { sessionId, sourceCwd: workspaces.source, sourceAdditionalDirectories: [] },
        },
        "shared-workspace",
      ],
    ];
    for (const [extra, reason] of cases) {
      const error = await failure(open(extra));
      expect(error.code, reason).toBe("CONFIG_INVALID");
      expect(error.details).toMatchObject({ forkRefusal: reason });
    }
    expect(await launches()).toHaveLength(before);
  });

  it("refuses a fork it cannot name exactly before anything starts", async () => {
    const cases: [Partial<ClaudeSdkSessionOptions>, string][] = [
      [
        { fork: { sessionId: "my session title", sourceCwd: workspaces.source, sourceAdditionalDirectories: [] } },
        "source-id",
      ],
      [
        {
          fork: {
            sessionId: crypto.randomUUID(),
            at: "--dangerously-skip-permissions",
            sourceCwd: workspaces.source,
            sourceAdditionalDirectories: [],
          },
        },
        "fork-point",
      ],
      [
        {
          resumeSessionId: crypto.randomUUID(),
          fork: { sessionId: crypto.randomUUID(), sourceCwd: workspaces.source, sourceAdditionalDirectories: [] },
        },
        "resume-and-fork",
      ],
    ];
    for (const [extra, reason] of cases) {
      const error = await failure(open({ cwd: workspaces.a, ...extra }));
      expect(error.code).toBe("CONFIG_INVALID");
      expect(error.details).toMatchObject({ forkRefusal: reason });
    }
    expect(await launches()).toHaveLength(0);
  });

  it("refuses a fork of an unknown session or point instead of opening a fresh one", async () => {
    const source = await open();
    await source.session.prompt("one");
    for (const fork of [
      { sessionId: crypto.randomUUID(), sourceCwd: workspaces.source, sourceAdditionalDirectories: [] },
      {
        sessionId: source.session.acpSessionId,
        at: "no-such-entry",
        sourceCwd: workspaces.source,
        sourceAdditionalDirectories: [],
      },
    ]) {
      const continuity: SessionContinuity[] = [];
      const error = await failure(open({ cwd: workspaces.a, fork, onSessionContinuity: (c) => continuity.push(c) }));
      expect(error.code).toBe("AGENT_PROTOCOL");
      expect(error.details).toEqual({ contextRecoveryReason: "load-failed" });
      expect(JSON.stringify({ message: error.message, details: error.details })).not.toContain("SENTINEL");
      await expect(startupTermination(error)).resolves.toBeUndefined();
      expect(continuity).toEqual([]);
    }
    // One source, two refused forks, and no fresh session after either.
    expect((await launches()).filter((l) => !l.argv.includes("--fork-session"))).toHaveLength(1);
  });
});
