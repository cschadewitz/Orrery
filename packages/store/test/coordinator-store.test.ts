// The coordinator thread journal on disk (incubating flag `coordinator`, ADR 0014).
import { appendFile, copyFile, mkdtemp, readdir, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import {
  CoordinatorEventSchema,
  OrreryError,
  reduceCoordinatorThread,
  type CoordinatorEvent,
  type CoordinatorEventInput,
  type FeatureContext,
} from "@orrery/core";
import {
  COORDINATOR_JOURNAL_DIR,
  coordinatorActionKey,
  InMemoryCoordinatorJournal,
  JsonlCoordinatorJournal,
  type CoordinatorActionEventInput,
  type CoordinatorJournal,
} from "@orrery/store";

const ON: FeatureContext = { env: { ORRERY_EXPERIMENTAL: "coordinator" } };
const OFF: FeatureContext = { env: {} };
const THREAD = "thr_01JF0000000000000000000000";
const OTHER = "thr_01JF0000000000000000000001";
const DIGEST = `sha256:${"b".repeat(64)}`;

const opened = (threadId = THREAD): CoordinatorEventInput => ({
  type: "thread.opened",
  origin: { kind: "person", principal: "casey" },
  payload: { threadId, owner: "casey", title: "Nightly" },
});
const said = (text: string): CoordinatorEventInput => ({
  type: "message.user",
  origin: { kind: "person", principal: "casey" },
  payload: { text },
});
const started = (turnId: string): CoordinatorEventInput => ({
  type: "turn.started",
  origin: { kind: "daemon" },
  payload: { turnId, cause: "message", sessionId: "ses_1" },
});
const finished = (turnId: string): CoordinatorEventInput => ({
  type: "turn.finished",
  origin: { kind: "daemon" },
  payload: { turnId, outcome: "completed" },
});
const closed: CoordinatorEventInput = {
  type: "thread.closed",
  origin: { kind: "person", principal: "casey" },
  payload: {},
};

async function converse(journal: CoordinatorJournal, threadId = THREAD): Promise<void> {
  await journal.append(threadId, opened(threadId));
  await journal.append(threadId, said("What failed overnight?"));
  await journal.append(threadId, started("turn_1"));
  await journal.append(threadId, {
    type: "tool.called",
    origin: { kind: "agent", sessionId: "ses_1" },
    payload: { turnId: "turn_1", callId: "call_1", tool: "list_runs", argsDigest: DIGEST },
  });
  await journal.append(threadId, {
    type: "tool.result",
    origin: { kind: "daemon" },
    payload: { callId: "call_1", outcome: "ok", resultDigest: DIGEST, refs: ["run_7"] },
  });
  await journal.append(threadId, {
    type: "message.agent",
    origin: { kind: "agent", sessionId: "ses_1" },
    payload: { turnId: "turn_1", text: "run_7 failed at the build step." },
  });
  await journal.append(threadId, finished("turn_1"));
}

/** A second writer gets in between this journal's check and its write, as another process would. */
class Interleaved extends JsonlCoordinatorJournal {
  interloper: (() => Promise<unknown>) | undefined;
  always = false;
  protected override async write(
    threadId: string,
    build: (seq: number) => CoordinatorEvent,
  ): Promise<CoordinatorEvent> {
    const interloper = this.interloper;
    if (!this.always) this.interloper = undefined;
    if (interloper) await interloper();
    return super.write(threadId, build);
  }
}

const code = async (promise: Promise<unknown>): Promise<string> => {
  try {
    await promise;
  } catch (error) {
    expect(error).toBeInstanceOf(OrreryError);
    return (error as OrreryError).code;
  }
  throw new Error("expected a refusal");
};

let dir: string;
beforeEach(async () => {
  dir = await mkdtemp(join(tmpdir(), "orrery-coordinator-"));
});
afterEach(async () => rm(dir, { recursive: true, force: true }));

describe.each([
  ["on disk", () => new JsonlCoordinatorJournal(dir, { features: ON })],
  ["in memory", () => new InMemoryCoordinatorJournal({ features: ON })],
] as const)("the coordinator journal %s", (_, make) => {
  it("checks every append against the thread, and writes nothing it refuses", async () => {
    const journal = make();
    await converse(journal);
    expect(await code(journal.append(THREAD, finished("turn_1")))).toBe("COORDINATOR_INVALID");
    expect(await code(journal.append(THREAD, { ...said("x"), origin: { kind: "person", principal: "tyler" } }))).toBe(
      "COORDINATOR_INVALID",
    );
    expect(await code(journal.append(THREAD, opened(OTHER)))).toBe("COORDINATOR_INVALID");
    expect(await code(journal.append(OTHER, said("no thread yet")))).toBe("COORDINATOR_INVALID");
    expect(await code(journal.append("../thr_x", opened()))).toBe("COORDINATOR_INVALID");
    // A record only a purge writes is never appended, whatever the type system was told.
    const redacted = {
      type: "thread.redacted",
      origin: { kind: "daemon" },
      payload: { was: "message.user", purgedAt: "2026-12-10T00:00:00.000Z" },
    } as unknown as CoordinatorEventInput;
    expect(await code(journal.append(THREAD, redacted))).toBe("COORDINATOR_INVALID");
    const events = await journal.read(THREAD);
    expect(events.map((e) => e.seq)).toEqual([0, 1, 2, 3, 4, 5, 6]);
    expect(await journal.list()).toEqual([THREAD]);
  });

  it("replays to the state it had", async () => {
    const journal = make();
    await converse(journal);
    const state = await journal.state(THREAD);
    expect(state.thread?.messages.map((m) => m.text)).toEqual([
      "What failed overnight?",
      "run_7 failed at the build step.",
    ]);
    expect(reduceCoordinatorThread(await journal.read(THREAD))).toEqual(state);
  });

  it("purges a closed thread to its id and owner, and leaves an open one alone", async () => {
    const journal = make();
    await converse(journal);
    expect(await code(journal.purge(THREAD))).toBe("COORDINATOR_INVALID");
    expect(await code(journal.purge(OTHER))).toBe("COORDINATOR_INVALID");
    await journal.append(THREAD, closed);
    const before = await journal.read(THREAD);
    expect(await journal.purge(THREAD)).toBe(before.length);
    const after = await journal.read(THREAD);
    expect(after.map((e) => [e.id, e.seq, e.at])).toEqual(before.map((e) => [e.id, e.seq, e.at]));
    expect(JSON.stringify(after)).not.toMatch(/overnight|run_7|list_runs|Nightly|sha256/);
    const state = await journal.state(THREAD);
    expect(state.thread).toMatchObject({ id: THREAD, owner: "casey", status: "closed", messages: [] });
    expect(state.thread?.purgedAt).toBeDefined();
    expect(await journal.purge(THREAD)).toBe(0);
    expect(await code(journal.append(THREAD, said("again")))).toBe("COORDINATOR_INVALID");
  });
});

/** A call that waits on an action, ready for the action's records. */
async function gated(journal: CoordinatorJournal): Promise<void> {
  await journal.append(THREAD, opened());
  await journal.append(THREAD, said("cancel run_7"));
  await journal.append(THREAD, started("turn_1"));
  await journal.append(THREAD, {
    type: "tool.called",
    origin: { kind: "agent", sessionId: "ses_1" },
    payload: { turnId: "turn_1", callId: "call_1", tool: "cancel_run", argsDigest: DIGEST },
  });
}
const FAR = "2099-01-01T00:00:00.000Z";
const proposal: CoordinatorActionEventInput = {
  type: "action.proposed",
  origin: { kind: "daemon" },
  payload: {
    actionId: "act_1",
    callId: "call_1",
    tool: "cancel_run",
    effect: "mutate",
    argsDigest: DIGEST,
    args: { runId: "run_7" },
    expiresAt: FAR,
  },
};
const approval: CoordinatorActionEventInput = {
  type: "action.decided",
  origin: { kind: "person", principal: "casey" },
  payload: { actionId: "act_1", decision: "approved", executeBy: FAR, argsDigest: DIGEST },
};

describe.each([
  ["on disk", () => new JsonlCoordinatorJournal(dir, { features: ON })],
  ["in memory", () => new InMemoryCoordinatorJournal({ features: ON })],
] as const)("the coordinator journal's durable action append %s (#1885)", (_, make) => {
  it("writes an action record once per key, and answers a repeat with the record already there", async () => {
    const journal = make();
    await gated(journal);
    const first = await journal.appendDurable(THREAD, proposal);
    expect(first.fresh).toBe(true);
    const again = await journal.appendDurable(THREAD, proposal);
    expect(again).toEqual({ event: first.event, fresh: false });
    const decided = await journal.appendDurable(THREAD, approval);
    expect(decided.fresh).toBe(true);
    const start: CoordinatorActionEventInput = {
      type: "action.started",
      origin: { kind: "daemon" },
      payload: { actionId: "act_1", idempotencyKey: "coordinator-act_1" },
    };
    expect((await journal.appendDurable(THREAD, start)).fresh).toBe(true);
    // A second starter learns the call was already started, and must not make it.
    expect((await journal.appendDurable(THREAD, start)).fresh).toBe(false);
    const events = await journal.read(THREAD);
    expect(events.filter((e) => e.type === "action.started")).toHaveLength(1);
    expect(coordinatorActionKey(events.at(-1)!)).toBe("act_1/action.started");
    expect((await journal.state(THREAD)).thread?.actions.act_1).toMatchObject({
      status: "approved",
      args: { runId: "run_7" },
      idempotencyKey: "coordinator-act_1",
    });
  });

  it("checks a durable record like any append, and takes only action records", async () => {
    const journal = make();
    await gated(journal);
    // No action yet: an approval does not apply, and nothing is written.
    expect(await code(journal.appendDurable(THREAD, approval))).toBe("COORDINATOR_INVALID");
    expect(await code(journal.appendDurable(THREAD, said("x") as unknown as CoordinatorActionEventInput))).toBe(
      "COORDINATOR_INVALID",
    );
    expect((await journal.read(THREAD)).map((e) => e.type).at(-1)).toBe("tool.called");
  });
});

describe("the durable keys of mandate records (#1894)", () => {
  it("keys a grant and an end by the mandate, a use by the mandate and its action, and nothing else", () => {
    const mandateId = "mnd_1";
    expect(coordinatorActionKey({ type: "mandate.granted", payload: { mandateId } })).toBe("mnd_1/mandate.granted");
    expect(coordinatorActionKey({ type: "mandate.ended", payload: { mandateId, reason: "revoked" } })).toBe(
      "mnd_1/mandate.ended",
    );
    expect(coordinatorActionKey({ type: "mandate.used", payload: { mandateId, actionId: "act_2" } })).toBe(
      "mnd_1/mandate.used/act_2",
    );
    // A record without the ids it is keyed by has no key, so it is never taken as a repeat.
    expect(coordinatorActionKey({ type: "mandate.used", payload: { mandateId } })).toBeUndefined();
    expect(coordinatorActionKey({ type: "mandate.granted", payload: {} })).toBeUndefined();
  });
});

describe("the durable action append's files (#1885)", () => {
  it("is on disk for a fresh reader the moment it returns, and keys survive a new process", async () => {
    const first = new JsonlCoordinatorJournal(dir, { features: ON });
    await gated(first);
    await first.appendDurable(THREAD, proposal);
    const fresh = new JsonlCoordinatorJournal(dir, { features: ON });
    expect((await fresh.appendDurable(THREAD, proposal)).fresh).toBe(false);
    expect((await fresh.read(THREAD)).filter((e) => e.type === "action.proposed")).toHaveLength(1);
  });
});

describe("the coordinator journal's files", () => {
  it("keeps one JSON event per line under coordinator/, readable by a fresh process", async () => {
    await converse(new JsonlCoordinatorJournal(dir, { features: ON }));
    expect(await readdir(join(dir, COORDINATOR_JOURNAL_DIR))).toContain(`${THREAD}.jsonl`);
    const lines = (await readFile(join(dir, COORDINATOR_JOURNAL_DIR, `${THREAD}.jsonl`), "utf8")).trimEnd().split("\n");
    const events = lines.map((line) => CoordinatorEventSchema.parse(JSON.parse(line)));
    const fresh = new JsonlCoordinatorJournal(dir, { features: ON });
    expect(await fresh.state(THREAD)).toEqual(reduceCoordinatorThread(events));
  });

  it("re-checks an append whose sequence another writer took, and lands it after that writer", async () => {
    const mine = new Interleaved(dir, { features: ON });
    const theirs = new JsonlCoordinatorJournal(dir, { features: ON });
    await mine.append(THREAD, opened());
    mine.interloper = () => theirs.append(THREAD, said("from the other process"));
    const event = await mine.append(THREAD, said("from this one"));
    expect(event.seq).toBe(2);
    const state = await theirs.state(THREAD);
    expect(state.thread?.messages.map((m) => m.text)).toEqual(["from the other process", "from this one"]);
  });

  it("refuses an append the other writer's event made invalid, instead of landing it unchecked", async () => {
    const mine = new Interleaved(dir, { features: ON });
    const theirs = new JsonlCoordinatorJournal(dir, { features: ON });
    await mine.append(THREAD, opened());
    await mine.append(THREAD, said("go"));
    mine.interloper = () => theirs.append(THREAD, started("turn_theirs"));
    expect(await code(mine.append(THREAD, started("turn_mine")))).toBe("COORDINATOR_INVALID");
    const state = await mine.state(THREAD);
    expect(state.thread?.runningTurn).toBe("turn_theirs");
    expect(state.nextSeq).toBe(3);
  });

  it("gives up with RETRY_CONFLICT when the journal keeps moving", async () => {
    const mine = new Interleaved(dir, { features: ON });
    const theirs = new JsonlCoordinatorJournal(dir, { features: ON });
    await mine.append(THREAD, opened());
    mine.always = true;
    mine.interloper = () => theirs.append(THREAD, said("again"));
    expect(await code(mine.append(THREAD, said("mine")))).toBe("RETRY_CONFLICT");
    const state = await theirs.state(THREAD);
    expect(state.thread?.messages.every((m) => m.text === "again")).toBe(true);
  });

  it("lands concurrent appends from two writers, gap-free", async () => {
    const a = new JsonlCoordinatorJournal(dir, { features: ON });
    const b = new JsonlCoordinatorJournal(dir, { features: ON });
    await a.append(THREAD, opened());
    await Promise.all(Array.from({ length: 10 }, (_, i) => (i % 2 ? a : b).append(THREAD, said(`message ${i}`))));
    const events = await a.read(THREAD);
    expect(events.map((e) => e.seq)).toEqual(Array.from({ length: 11 }, (_, i) => i));
    expect((await b.state(THREAD)).thread?.messages).toHaveLength(10);
  });
});

describe("reading the coordinator journal's files", () => {
  const file = (threadId = THREAD) => join(dir, COORDINATOR_JOURNAL_DIR, `${threadId}.jsonl`);

  it("never creates the directory on a read, a list or a refused purge", async () => {
    const journal = new JsonlCoordinatorJournal(dir, { features: ON });
    expect(await journal.read(THREAD)).toEqual([]);
    expect((await journal.state(THREAD)).thread).toBeUndefined();
    expect(await journal.list()).toEqual([]);
    expect(await code(journal.purge(THREAD))).toBe("COORDINATOR_INVALID");
    expect(await readdir(dir)).toEqual([]);
  });

  it("does not show an uncommitted final line, which the next append replaces", async () => {
    const journal = new JsonlCoordinatorJournal(dir, { features: ON });
    await journal.append(THREAD, opened());
    // A complete event whose append never returned: no newline after it.
    const torn = { ...(await journal.read(THREAD))[0]!, seq: 1, type: "thread.closed", payload: {} };
    await appendFile(file(), JSON.stringify(torn));
    const state = await journal.state(THREAD);
    expect(state.nextSeq).toBe(1);
    expect(state.thread?.status).toBe("open");
    const event = await journal.append(THREAD, said("still open"));
    expect(event.seq).toBe(1);
    expect((await journal.read(THREAD)).map((e) => e.type)).toEqual(["thread.opened", "message.user"]);
  });

  it("refuses a journal that opens another thread, so a copied file lends no owner", async () => {
    const journal = new JsonlCoordinatorJournal(dir, { features: ON });
    await journal.append(THREAD, opened());
    await journal.append(THREAD, closed);
    await copyFile(file(THREAD), file(OTHER));
    expect(await code(journal.state(OTHER))).toBe("COORDINATOR_INVALID");
    expect(await code(journal.append(OTHER, said("hi")))).toBe("COORDINATOR_INVALID");
    expect(await code(journal.purge(OTHER))).toBe("COORDINATOR_INVALID");
  });

  it("refuses a line that is not an event as COORDINATOR_INVALID", async () => {
    const journal = new JsonlCoordinatorJournal(dir, { features: ON });
    await journal.append(THREAD, opened());
    await writeFile(file(), `${JSON.stringify({ seq: 1, bogus: true })}\n`, { flag: "a" });
    expect(await code(journal.state(THREAD))).toBe("COORDINATOR_INVALID");
  });
});

describe("with the coordinator flag off", () => {
  it("refuses every call and creates nothing on disk", async () => {
    const journal = new JsonlCoordinatorJournal(dir, { features: OFF });
    for (const call of [
      () => journal.append(THREAD, opened()),
      () => journal.read(THREAD),
      () => journal.state(THREAD),
      () => journal.list(),
      () => journal.purge(THREAD),
    ])
      expect(await code(call())).toBe("NOT_SUPPORTED");
    expect(await readdir(dir)).toEqual([]);
  });

  it("reads the process's environment by default", async () => {
    const previous = process.env.ORRERY_INCUBATING;
    delete process.env.ORRERY_INCUBATING;
    try {
      expect(await code(new JsonlCoordinatorJournal(dir).list())).toBe("NOT_SUPPORTED");
      expect(await readdir(dir)).toEqual([]);
    } finally {
      if (previous !== undefined) process.env.ORRERY_INCUBATING = previous;
    }
  });
});
