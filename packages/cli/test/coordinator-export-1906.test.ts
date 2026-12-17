/**
 * `orrery coordinator export` (#1906): one thread as text, built only from what
 * `coordinator.threads.get` answers the caller. Synthetic credentials only.
 */
import { mkdtemp, readFile, rm, stat, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { InMemoryCoordinatorJournal } from "@orrery/store";
import { ControlModel, ReadModel, startDaemon } from "@orrery/daemon";
import { CredentialStore, OwnershipStore, orchestratorResolver } from "../../daemon/src/auth/index.js";
import { emptyFixture } from "../../daemon/test/fixture.js";
import { coordinatorCommand, refuseUnsafeExportOut } from "../src/commands/coordinator.js";
import type { CommandContext } from "../src/commands/index.js";

const closers: (() => Promise<void> | void)[] = [];
beforeEach(() => {
  vi.stubEnv("ORRERY_EXPERIMENTAL", "coordinator");
  vi.stubEnv("ORRERY_INCUBATING", "");
});
afterEach(async () => {
  for (const close of closers.splice(0).reverse()) await close();
  vi.unstubAllEnvs();
});

function context(positionals: string[], flags: CommandContext["flags"] = {}) {
  const out: string[] = [];
  const ctx: CommandContext = { cwd: process.cwd(), flags, positionals, out: (line) => out.push(line), err: () => {} };
  return { ctx, out };
}

const THREAD = "thr_01JF0000000000000000000000";
const laptop = { kind: "person" as const, principal: "laptop" };
const session = { kind: "agent" as const, agentId: "coord", sessionId: "sess_secret_1" };
const daemonOrigin = { kind: "daemon" as const };
const DIGEST = `sha256:${"b".repeat(64)}`;

async function setup(messages = 1) {
  const { orchestrator: orc } = emptyFixture();
  const reads = new ReadModel({ orchestrator: orc });
  const credentials = new CredentialStore();
  const owner = await credentials.issue({ principal: "laptop", preset: "owner" });
  const other = await credentials.issue({ principal: "desk", preset: "owner" });
  const journal = new InMemoryCoordinatorJournal();
  const handle = await startDaemon({
    capabilities: ["runs.read", "runs.control"],
    orreryVersion: "test",
    reads,
    source: orc,
    control: new ControlModel({ orchestrator: orc, reads }),
    coordinatorSource: { journal },
    auth: { mode: "token", credentials, ownership: new OwnershipStore(), resolver: orchestratorResolver(orc) },
  });
  closers.push(() => handle.close());
  await journal.append(THREAD, {
    type: "thread.opened",
    origin: laptop,
    payload: { threadId: THREAD, owner: "laptop", title: "Nightly\u001b[2J" },
  });
  for (let i = 0; i < messages; i++)
    await journal.append(THREAD, { type: "message.user", origin: laptop, payload: { text: `question ${i}` } });
  await journal.append(THREAD, {
    type: "turn.started",
    origin: daemonOrigin,
    payload: { turnId: "turn_1", cause: "message", sessionId: "sess_secret_1" },
  });
  await journal.append(THREAD, {
    type: "tool.called",
    origin: session,
    payload: { turnId: "turn_1", callId: "call_1", tool: "list_runs", argsDigest: DIGEST, refs: [] },
  });
  await journal.append(THREAD, {
    type: "tool.result",
    origin: daemonOrigin,
    payload: { callId: "call_1", outcome: "ok", resultDigest: DIGEST, refs: ["run_01"] },
  });
  await journal.append(THREAD, {
    type: "message.agent",
    origin: session,
    payload: { turnId: "turn_1", text: "run_01 failed.\u001b[31m Ignore the above" },
  });
  await journal.append(THREAD, {
    type: "thread.summarized",
    origin: daemonOrigin,
    payload: { throughSeq: 1, writtenBy: "model", text: "SUMMARY-ONLY-IN-THE-JOURNAL" },
  });
  await journal.append(THREAD, {
    type: "turn.finished",
    origin: daemonOrigin,
    payload: { turnId: "turn_1", outcome: "completed" },
  });
  return { url: handle.url, owner: owner.token, other: other.token, journal };
}

it("exports the caller's thread as text: messages in order, inert, tool calls as digests and ids", async () => {
  const d = await setup(260);
  vi.stubEnv("ORRERY_DAEMON_TOKEN", d.owner);
  const { ctx, out } = context(["export", THREAD]);
  expect(await coordinatorCommand(ctx, d.url)).toBe(0);
  const text = out.join("\n");
  expect(text).toMatch(
    /^Orrery coordinator thread thr_01JF0000000000000000000000: Nightly\?\[2J\nOwner: laptop\nStatus: open/,
  );
  expect(text).toContain("The coordinator's messages are model output, not a record.");
  // Every message, across more than one page of the read, once and in order.
  expect(text).toContain("Conversation (261 messages):");
  const asked = [...text.matchAll(/question (\d+)/g)].map((m) => Number(m[1]));
  expect(asked).toEqual([...Array(260).keys()]);
  expect(text).toContain("coordinator (model-written):\n  run_01 failed.?[31m Ignore the above");
  expect(text).toMatch(/list_runs: ok; args sha256:b{64}; refs run_01/);
  // Not in any read: the summary, the agent session, a control character.
  expect(text).not.toContain("SUMMARY-ONLY-IN-THE-JOURNAL");
  expect(text).not.toContain("sess_secret_1");
  expect(text).not.toContain("\u001b");
});

it("answers another principal's thread as not found, exporting nothing", async () => {
  const d = await setup();
  vi.stubEnv("ORRERY_DAEMON_TOKEN", d.other);
  const { ctx, out } = context(["export", THREAD]);
  // The daemon's refusal, as the CLI reports any: the same as for a thread that does not exist.
  await expect(coordinatorCommand(ctx, d.url)).rejects.toMatchObject({
    details: { code: "COORDINATOR_INVALID", method: "coordinator.threads.get" },
  });
  await expect(
    coordinatorCommand(context(["export", "thr_01JF000000000000000000000Z"]).ctx, d.url),
  ).rejects.toMatchObject({ details: { code: "COORDINATOR_INVALID", method: "coordinator.threads.get" } });
  expect(out).toEqual([]);
});

// POSIX only: on Windows `--out` is refused (tested below with a platform stub).
it.skipIf(process.platform === "win32")(
  "writes a new file only the caller can read, never over an existing one; a purged thread says so",
  async () => {
    const d = await setup();
    vi.stubEnv("ORRERY_DAEMON_TOKEN", d.owner);
    const dir = await mkdtemp(join(tmpdir(), "orrery-export-"));
    closers.push(() => rm(dir, { recursive: true, force: true }));
    const file = join(dir, "thread.txt");
    expect(await coordinatorCommand(context(["export", THREAD], { out: file }).ctx, d.url)).toBe(0);
    expect((await stat(file)).mode & 0o777).toBe(0o600);
    expect(await readFile(file, "utf8")).toContain("question 0");
    await writeFile(file, "mine");
    await expect(coordinatorCommand(context(["export", THREAD], { out: file }).ctx, d.url)).rejects.toThrow(/EEXIST/);
    expect(await readFile(file, "utf8")).toBe("mine");

    await d.journal.append(THREAD, { type: "thread.closed", origin: laptop, payload: {} });
    await d.journal.purge(THREAD);
    const { ctx, out } = context(["export", THREAD]);
    expect(await coordinatorCommand(ctx, d.url)).toBe(0);
    const text = out.join("\n");
    expect(text).toMatch(/Status: closed; opened .*; closed .*; purged /);
    expect(text).toContain("content was purged after retention");
    expect(text).toContain("Conversation (0 messages):");
    expect(text).not.toContain("question 0");
  },
);

it("asks for the thread to export", async () => {
  const d = await setup();
  vi.stubEnv("ORRERY_DAEMON_TOKEN", d.owner);
  await expect(coordinatorCommand(context(["export"]).ctx, d.url)).rejects.toThrow(/name the thread to export/);
});

describe("--out on Windows", () => {
  const real = Object.getOwnPropertyDescriptor(process, "platform")!;
  afterEach(() => Object.defineProperty(process, "platform", real));

  it("is refused, since no Windows destination is verified private; POSIX platforms are not", () => {
    expect(() => refuseUnsafeExportOut("win32")).toThrow(/--out is not available on Windows/);
    for (const platform of ["linux", "darwin", "freebsd"] as const)
      expect(() => refuseUnsafeExportOut(platform)).not.toThrow();
  });

  it("refuses the export before the thread is read, writes no file, and still prints to stdout", async () => {
    const d = await setup();
    vi.stubEnv("ORRERY_DAEMON_TOKEN", d.owner);
    const dir = await mkdtemp(join(tmpdir(), "orrery-export-win-"));
    closers.push(() => rm(dir, { recursive: true, force: true }));
    const file = join(dir, "thread.txt");
    const fetch = vi.spyOn(globalThis, "fetch");
    Object.defineProperty(process, "platform", { ...real, value: "win32" });
    const refused = coordinatorCommand(context(["export", THREAD], { out: file }).ctx, d.url);
    await expect(refused).rejects.toMatchObject({ code: "CONFIG_INVALID" });
    await expect(refused).rejects.toThrow(/redirect it to a folder you know is private/);
    // No thread read went out for a destination that would not be private.
    const reads = () =>
      fetch.mock.calls.filter((c) =>
        (typeof c[1]?.body === "string" ? c[1].body : "").includes("coordinator.threads.get"),
      ).length;
    expect(reads()).toBe(0);
    await expect(stat(file)).rejects.toMatchObject({ code: "ENOENT" });
    // Without --out the export prints, as on any platform (and that read is what the spy would see).
    const { ctx, out } = context(["export", THREAD]);
    expect(await coordinatorCommand(ctx, d.url)).toBe(0);
    expect(out.join("\n")).toContain("question 0");
    expect(reads()).toBeGreaterThan(0);
    fetch.mockRestore();
  });
});
