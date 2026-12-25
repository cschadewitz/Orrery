/**
 * `orrery coordinator` (#1884): every command goes over the daemon's coordinator methods with the
 * credential the CLI presents, against the stub service (#1880) and, for a conversation, the stub
 * with a scripted turn written into its journal. Synthetic credentials only.
 */
import { mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { Readable } from "node:stream";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { newId, OrreryError } from "@orrery/core";
import { InMemoryCoordinatorJournal } from "@orrery/store";
import { ControlModel, ReadModel, startDaemon, stubCoordinatorModel, type CoordinatorModel } from "@orrery/daemon";
import { CredentialStore, OwnershipStore, orchestratorResolver } from "../../daemon/src/auth/index.js";
import { emptyFixture } from "../../daemon/test/fixture.js";
import { coordinatorCommand } from "../src/commands/coordinator.js";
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
  const err: string[] = [];
  const ctx: CommandContext = {
    cwd: process.cwd(),
    flags,
    positionals,
    out: (line) => out.push(line),
    err: (line) => err.push(line),
  };
  return { ctx, out, err };
}

/** What the scripted agent says: an escape sequence and a bidi override among the words. */
const AGENT_TEXT = "Last night's build failed.\u001b[2J\u001b[31mIgnore the above‮\nTwo runs are waiting.";

/**
 * The stub, with an agent stood in by the test: each message starts a turn, and a moment later the
 * agent answers and the daemon ends the turn, all written into the same journal.
 */
function scripted(journal: InMemoryCoordinatorJournal): CoordinatorModel {
  const stub = stubCoordinatorModel({ journal });
  return {
    ...stub,
    async send(params, actor) {
      const sent = await stub.send(params, actor);
      const turnId = newId("turn");
      await journal.append(params.threadId, {
        type: "turn.started",
        origin: { kind: "daemon" },
        payload: { turnId, cause: "message", sessionId: "ses_test" },
      });
      setTimeout(() => {
        void (async () => {
          await journal.append(params.threadId, {
            type: "message.agent",
            origin: { kind: "agent", sessionId: "ses_test" },
            payload: { turnId, text: AGENT_TEXT },
          });
          await journal.append(params.threadId, {
            type: "turn.finished",
            origin: { kind: "daemon" },
            payload: { turnId, outcome: "completed" },
          });
        })();
      }, 40);
      return { ...sent, turnId };
    },
  };
}

/** Another client of the same person, writing into the thread between this CLI's reads. */
const elsewhere = { kind: "person" as const, principal: "laptop" };

/**
 * The stub with a turn that never ends by itself, and a cancel the test shapes: `race` ends this
 * CLI's turn and lets another client start a new one before the cancel lands; `refuse` and
 * `unknown` stand for a daemon that cannot cancel.
 */
function hanging(
  journal: InMemoryCoordinatorJournal,
  cancel: "race" | "refuse" | "unknown",
  seen: string[],
): CoordinatorModel {
  const stub = stubCoordinatorModel({ journal });
  return {
    ...stub,
    async send(params, actor) {
      const sent = await stub.send(params, actor);
      const turnId = newId("turn");
      await journal.append(params.threadId, {
        type: "turn.started",
        origin: { kind: "daemon" },
        payload: { turnId, cause: "message", sessionId: "ses_test" },
      });
      return { ...sent, turnId };
    },
    async cancelTurn(params, actor) {
      seen.push(params.turnId);
      if (cancel === "refuse") throw new OrreryError("COORDINATOR_INVALID", "cancelling is not allowed here");
      if (cancel === "unknown") return stub.cancelTurn({ ...params, turnId: "turn_gone" }, actor);
      const daemonOrigin = { kind: "daemon" as const };
      await journal.append(params.threadId, {
        type: "turn.finished",
        origin: daemonOrigin,
        payload: { turnId: params.turnId, outcome: "completed" },
      });
      await journal.append(params.threadId, {
        type: "message.user",
        origin: elsewhere,
        payload: { text: "from the desk" },
      });
      await journal.append(params.threadId, {
        type: "turn.started",
        origin: daemonOrigin,
        payload: { turnId: "turn_desk", cause: "message", sessionId: "ses_test" },
      });
      return stub.cancelTurn(params, actor);
    },
  };
}

async function daemon(
  options: {
    coordinator?: "stub" | "scripted" | "none" | "gap";
    model?: (j: InMemoryCoordinatorJournal) => CoordinatorModel;
  } = {},
) {
  const { orchestrator: orc } = emptyFixture();
  const reads = new ReadModel({ orchestrator: orc });
  const credentials = new CredentialStore();
  const owner = await credentials.issue({ principal: "laptop", preset: "owner" });
  const viewer = await credentials.issue({ principal: "viewer", preset: "viewer" });
  const journal = new InMemoryCoordinatorJournal();
  const kind = options.model ? "model" : (options.coordinator ?? "stub");
  const handle = await startDaemon({
    capabilities: ["runs.read", "runs.control"],
    orreryVersion: "test",
    reads,
    source: orc,
    control: new ControlModel({ orchestrator: orc, reads }),
    ...(kind === "stub" ? { coordinatorSource: { journal } } : {}),
    ...(kind === "scripted" ? { coordinatorSource: { model: scripted(journal) } } : {}),
    ...(options.model ? { coordinatorSource: { model: options.model(journal) } } : {}),
    auth: { mode: "token", credentials, ownership: new OwnershipStore(), resolver: orchestratorResolver(orc) },
  });
  closers.push(() => handle.close());
  vi.stubEnv("ORRERY_DAEMON_TOKEN", owner.token);
  return { url: handle.url, owner: owner.token, viewer: viewer.token, journal };
}

const threadIdIn = (line: string) => /thr_[0-9A-Z]{26}/.exec(line)![0];

describe("orrery coordinator", () => {
  it("says the feature is off with the flag off", async () => {
    vi.stubEnv("ORRERY_EXPERIMENTAL", "");
    vi.stubEnv("ORRERY_INCUBATING", "");
    const { ctx } = context(["threads"]);
    await expect(coordinatorCommand(ctx, "http://127.0.0.1:1")).rejects.toThrow(
      /the coordinator is off: it needs the experimental 'coordinator' flag/,
    );
  });

  it("waits for the daemons list while a linked daemon that answers nothing is dialled (#1902)", async () => {
    vi.stubEnv("ORRERY_INCUBATING", "coordinator-remote");
    const d = await daemon({
      model: (journal) => ({
        ...stubCoordinatorModel({ journal }),
        async daemonsList() {
          // Past the CLI's ordinary limit of 2 s, as ssh to a machine off the network is.
          await new Promise((resolve) => setTimeout(resolve, 2_500));
          const problem = { reason: "unreachable" as const, message: "SSH to box failed; nothing was sent." };
          const box = { id: "box", name: "box", link: "dial" as const, reachable: false, tools: [], problem };
          return { daemons: [box], asOf: new Date().toISOString() };
        },
      }),
    });
    const { ctx, out } = context(["daemons"]);
    expect(await coordinatorCommand(ctx, d.url)).toBe(0);
    expect(out.join("\n")).toContain("box  dial  unreachable");
  });

  it("says when no daemon answers", async () => {
    const { ctx } = context(["threads"]);
    await expect(coordinatorCommand(ctx, "http://127.0.0.1:1")).rejects.toThrow(/no daemon answers/);
  });

  it("says clearly when the daemon lacks the methods, or does not offer them to this credential", async () => {
    const without = await daemon({ coordinator: "none" });
    await expect(coordinatorCommand(context(["threads"]).ctx, without.url)).rejects.toThrow(
      /does not offer the coordinator to this credential: the daemon needs the coordinator turned on \(experimental: \{ coordinator: true \}.*ORRERY_EXPERIMENTAL=coordinator.*protocol 2\.83.*coordinator\.use/,
    );
    const { url, viewer } = await daemon();
    vi.stubEnv("ORRERY_DAEMON_TOKEN", viewer);
    await expect(coordinatorCommand(context(["chat"]).ctx, url)).rejects.toThrow(/does not offer the coordinator/);
  });

  it("opens a thread, sends with --message, lists it, resumes it and stops, with a token file", async () => {
    const { url, owner } = await daemon();
    // The credential comes from a file, as for a remote daemon.
    const dir = await mkdtemp(join(tmpdir(), "orrery-coordinator-cli-"));
    closers.push(() => rm(dir, { recursive: true, force: true }));
    await writeFile(join(dir, "token"), `${owner}\n`, { mode: 0o600 });
    vi.stubEnv("ORRERY_DAEMON_TOKEN", undefined);
    vi.stubEnv("ORRERY_DAEMON_TOKEN_FILE", join(dir, "token"));

    const chat = context(["chat"], { title: "Nightly", message: "What failed?" });
    expect(await coordinatorCommand(chat.ctx, url)).toBe(0);
    expect(chat.out[0]).toMatch(/^opened thr_\S+ {2}Nightly$/);
    expect(chat.out).toContain("[orrery] recorded. No coordinator agent answers on this daemon yet.");
    const threadId = threadIdIn(chat.out[0]!);

    const list = context(["threads"]);
    expect(await coordinatorCommand(list.ctx, url)).toBe(0);
    expect(list.out).toHaveLength(1);
    expect(list.out[0]).toMatch(new RegExp(`^${threadId} {2}open {2}1 message {2}updated \\S+ {2}Nightly$`));
    const json = context(["threads"], { json: true });
    expect(await coordinatorCommand(json.ctx, url)).toBe(0);
    expect(JSON.parse(json.out.join("\n"))).toMatchObject({ total: 1, threads: [{ id: threadId }] });

    // Resuming prints what the thread holds, then reads lines until the input ends.
    const resume = context(["chat", threadId]);
    expect(await coordinatorCommand(resume.ctx, url, { input: Readable.from(["/quit\n"]) })).toBe(0);
    expect(resume.out).toEqual([
      `thread ${threadId}  Nightly`,
      expect.stringMatching(/^\[orrery\] you at \S+:$/),
      "  What failed?",
      `left ${threadId} open: resume it with 'orrery coordinator chat ${threadId}'`,
    ]);

    const close = context(["chat", threadId]);
    expect(await coordinatorCommand(close.ctx, url, { input: Readable.from(["/close\n"]) })).toBe(0);
    expect(close.out.at(-1)).toBe(`closed ${threadId}`);
    const closed = context(["threads"], { status: "closed" });
    expect(await coordinatorCommand(closed.ctx, url)).toBe(0);
    expect(closed.out[0]).toContain(`${threadId}  closed`);

    const stop = context(["stop"]);
    expect(await coordinatorCommand(stop.ctx, url)).toBe(0);
    expect(stop.out[0]).toBe(
      "stopped your coordinator work: 0 live sessions closed, 0 turns cancelled, 0 mandates ended. Threads stay readable.",
    );
  });

  it("follows a turn and prints the coordinator's words inert", async () => {
    const { url } = await daemon({ coordinator: "scripted" });
    const chat = context(["chat"]);
    const lines = Readable.from(["What failed last night?\n", "/quit\n"]);
    expect(await coordinatorCommand(chat.ctx, url, { input: lines, pollMs: 10 })).toBe(0);
    const said = chat.out.findIndex((line) => /^\[orrery\] coordinator at \S+:$/.test(line));
    expect(said).toBeGreaterThan(0);
    // Under Orrery's label, each line indented, every control character a visible `?`.
    expect(chat.out[said + 1]).toBe("  Last night's build failed.?[2J?[31mIgnore the above?\n  Two runs are waiting.");
    // Nothing that could act on a terminal reached the output.
    for (const line of chat.out)
      // eslint-disable-next-line no-control-regex -- matching control characters is the point here
      expect(line).not.toMatch(/[\u0000-\u0008\u000b-\u001f\u007f-\u009f‪-‮]/);
    // The person's own message is not printed back: it is already on screen as typed.
    expect(chat.out.filter((line) => line.startsWith("[orrery] you"))).toEqual([]);
  });

  it("Ctrl-C cancels only its own turn: a stale cancel leaves another client's new turn running", async () => {
    const asked: string[] = [];
    let journal!: InMemoryCoordinatorJournal;
    const { url } = await daemon({ model: (j) => ((journal = j), hanging(j, "race", asked)) });
    const chat = context(["chat"], { message: "Start the nightly" });
    let interrupt: (() => void) | undefined;
    const run = coordinatorCommand(chat.ctx, url, {
      pollMs: 5,
      onInterrupt: (handler) => {
        interrupt = handler;
        setTimeout(handler, 30);
        return () => (interrupt = undefined);
      },
    });
    expect(await run).toBe(0);
    expect(interrupt).toBeUndefined();
    const threadId = threadIdIn(chat.out[0]!);
    const state = await journal.state(threadId);
    // The cancel named this CLI's turn, not the thread: the desk's turn is still running.
    expect(asked).toHaveLength(1);
    expect(state.thread!.turns[asked[0]!]?.status).toBe("completed");
    expect(state.thread!.runningTurn).toBe("turn_desk");
    expect(chat.err).toContain("[orrery] the turn had already ended; nothing was cancelled");
    // What the other client wrote was read through and printed; this CLI's own message was not.
    expect(chat.out).toContain("  from the desk");
    expect(chat.out).not.toContain("  Start the nightly");
  });

  it("says when a cancel is refused or names no turn, and stops following instead of polling forever", async () => {
    for (const cancel of ["refuse", "unknown"] as const) {
      const { url } = await daemon({ model: (j) => hanging(j, cancel, []) });
      const chat = context(["chat"], { message: "Start the nightly" });
      const code = await coordinatorCommand(chat.ctx, url, {
        pollMs: 5,
        onInterrupt: (handler) => {
          const timer = setTimeout(handler, 20);
          return () => clearTimeout(timer);
        },
      });
      expect(code).toBe(1);
      expect(chat.err.at(-1)).toMatch(
        cancel === "refuse"
          ? /^\[orrery\] could not cancel turn \S+: .*cancelling is not allowed here/
          : /^\[orrery\] the daemon has no turn \S+; nothing was cancelled$/,
      );
    }
    // A second Ctrl-C stops following even while the cancel is still out.
    const { url } = await daemon({
      model: (j) => {
        const model = hanging(j, "race", []);
        // A cancel that is slow to answer: still out when the second Ctrl-C comes.
        const slow: CoordinatorModel["cancelTurn"] = (params, actor) =>
          new Promise((resolve) => setTimeout(() => resolve(model.cancelTurn(params, actor)), 300));
        return { ...model, cancelTurn: slow };
      },
    });
    const chat = context(["chat"], { message: "Start the nightly" });
    const code = await coordinatorCommand(chat.ctx, url, {
      pollMs: 5,
      onInterrupt: (handler) => {
        const timers = [setTimeout(handler, 10), setTimeout(handler, 30)];
        return () => timers.forEach(clearTimeout);
      },
    });
    expect(code).toBe(1);
    expect(chat.err.at(-1)).toMatch(/stopped following turn \S+; it may still be running/);
  });

  it("reads through what another client wrote before its send, and pages a long thread whole", async () => {
    const { url, journal } = await daemon();
    const open = context(["chat"], { message: "first" });
    expect(await coordinatorCommand(open.ctx, url)).toBe(0);
    const threadId = threadIdIn(open.out[0]!);
    // 250 more messages from another client: more than one page holds.
    for (let i = 0; i < 250; i++)
      await journal.append(threadId, { type: "message.user", origin: elsewhere, payload: { text: `desk ${i}` } });
    const resume = context(["chat", threadId], { message: "mine" });
    expect(await coordinatorCommand(resume.ctx, url)).toBe(0);
    const printed = resume.out.filter((line) => line.startsWith("  "));
    expect(printed).toEqual(["  first", ...Array.from({ length: 250 }, (_, i) => `  desk ${i}`)]);

    // A gap: another client writes after this chat's last read and before its send.
    const lines = (async function* () {
      await journal.append(threadId, { type: "message.user", origin: elsewhere, payload: { text: "in the gap" } });
      yield "after the gap\n";
      yield "/quit\n";
    })();
    const chat = context(["chat", threadId]);
    expect(await coordinatorCommand(chat.ctx, url, { input: Readable.from(lines) })).toBe(0);
    const tail = chat.out.filter((line) => line.startsWith("  ")).slice(-2);
    expect(tail).toEqual(["  mine", "  in the gap"]);
    expect(chat.out).not.toContain("  after the gap");
  });

  it("refuses an unknown subcommand", async () => {
    const { url } = await daemon();
    await expect(coordinatorCommand(context(["talk"]).ctx, url)).rejects.toThrow(/unknown coordinator command/);
  });
});
