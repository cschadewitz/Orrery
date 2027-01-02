/**
 * A run keeps the pictures and audio its agents returned (#2536): stored before the event that names
 * them, within the limits, and never encoded in the log. With `remote-files` off the log holds only
 * the note it has where each was.
 */
import type * as acp from "@agentclientprotocol/sdk";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { AgentRegistry, sessionUpdateEvent, type AgentSession, type SessionUpdateEvent } from "@orrery/agents";
import {
  AGENT_MEDIA_ITEM_MAX_BYTES,
  AGENT_MEDIA_PER_UPDATE,
  AGENT_MEDIA_RUN_MAX_BYTES,
  FakeClock,
  parseOrreryConfig,
  parseWorkflow,
  sha256,
  silentLogger,
  TemplateRegistry,
  WorkflowRegistry,
  type AgentUpdateSummary,
} from "@orrery/core";
import { LocalWorkspaceProvider, Orchestrator, RunContext } from "@orrery/engine";
import { InMemoryMediaStore, memoryStores, type Stores } from "@orrery/store";
import { runMediaKeeper } from "../src/run-media.js";

const PNG = Buffer.from("\x89PNG\r\n\x1a\n the rest of a picture \x00\xff\xfe", "latin1");
const OTHER = Buffer.from("\x89PNG\r\n\x1a\n another picture \x00\xff\xfe", "latin1");
const MP3 = Buffer.from("ID3\x04 a recording \xff\xfb", "latin1");
const image = (bytes: Buffer) => ({ type: "image" as const, data: bytes.toString("base64"), mimeType: "image/png" });
const said = (content: acp.ContentBlock): acp.SessionUpdate => ({ sessionUpdate: "agent_message_chunk", content });
const text = (t: string) => ({ type: "text" as const, text: t });
const returned = (...content: acp.ContentBlock[]): acp.SessionUpdate => ({
  sessionUpdate: "tool_call_update",
  toolCallId: "t1",
  status: "completed",
  content: content.map((c) => ({ type: "content", content: c })),
});

const workflow = parseWorkflow(`
id: pictures
name: Pictures
start: s
inputSchema:
  fields:
    token: { type: string, sensitive: true }
nodes:
  s: { type: start }
  look: { type: agent, agent: { role: coder }, prompt: "look" }
  e: { type: end }
edges: [{ from: s, to: look }, { from: look, to: e }]
`);

/** One run whose agent sends `updates` in its only turn, and what the run's log says of them. */
async function run(updates: acp.SessionUpdate[], over: { stores?: Stores; vars?: Record<string, unknown> } = {}) {
  const stores = over.stores ?? memoryStores();
  const workflows = new WorkflowRegistry();
  workflows.register(workflow);
  const clock = new FakeClock(Date.parse("2026-12-24T05:00:00.000Z"));
  const closed = new Promise<void>(() => {});
  const orchestrator = new Orchestrator({
    stores,
    agents: AgentRegistry.fromConfig(parseOrreryConfig({ agents: [{ id: "a", command: "unused", roles: ["coder"] }] })),
    workflows,
    templates: new TemplateRegistry(),
    workspaceProvider: new LocalWorkspaceProvider(process.cwd()),
    clock,
    sessionFactory: async (o) => {
      const listeners = new Set<(e: SessionUpdateEvent) => void>();
      const session: AgentSession = {
        id: "sess_1",
        agentId: o.agent.id,
        hostId: o.host.id,
        cwd: o.cwd,
        acpSessionId: "acp",
        closed,
        terminated: closed,
        configOptions: [],
        setConfigOption: async () => [],
        prompt: async () => {
          for (const u of updates) for (const l of listeners) l(sessionUpdateEvent("acp", u, clock.now()));
          return { stopReason: "end_turn", durationMs: 1 };
        },
        onUpdate: (l) => {
          listeners.add(l);
          return () => listeners.delete(l);
        },
        cancel: async () => {},
        close: async () => {},
      };
      return session;
    },
  });
  const state = await orchestrator.startAndRun({ workflowId: "pictures", vars: over.vars ?? {} });
  expect(state.run.status, JSON.stringify(state.run.error)).toBe("completed");
  const events = await stores.events.read(state.run.id);
  const logged = events.flatMap((e) => (e.type === "agent.update" ? [e.payload.update] : []));
  return { stores, runId: state.run.id, events, logged, log: JSON.stringify(events) };
}
const mediaOf = (logged: AgentUpdateSummary[]) => logged.flatMap((u) => u.media ?? []);

afterEach(() => vi.unstubAllEnvs());

describe("with remote-files on", () => {
  beforeEach(() => vi.stubEnv("ORRERY_INCUBATING", "remote-files"));

  it("keeps the pictures and audio of a mixed update, and the log names them where they came", async () => {
    const { stores, logged, log } = await run([
      said(text("look: ")),
      said(image(OTHER)),
      said(text("done")),
      returned(text("the page"), image(PNG), { type: "audio", data: MP3.toString("base64"), mimeType: "audio/mpeg" }),
    ]);
    expect(logged.map((u) => [u.kind, u.text ?? u.result?.text, u.media?.length])).toEqual([
      ["agent_message_chunk", "look: ", undefined],
      ["agent_message_chunk", "[image]", 1],
      ["agent_message_chunk", "done", undefined],
      ["tool_call_update", expect.stringMatching(/the page.*\[image\].*\[audio\]/), 2],
    ]);
    const media = mediaOf(logged);
    expect(media.map(({ mediaType, size, contentHash }) => ({ mediaType, size, contentHash }))).toEqual(
      [
        { mediaType: "image/png", bytes: OTHER },
        { mediaType: "image/png", bytes: PNG },
        { mediaType: "audio/mpeg", bytes: MP3 },
      ].map(({ mediaType, bytes }) => ({ mediaType, size: bytes.length, contentHash: sha256(bytes) })),
    );
    expect(new Set(media.map((m) => m.id)).size).toBe(3);
    for (const bytes of [PNG, OTHER, MP3]) {
      expect(Buffer.from((await stores.media!.read(sha256(bytes)))!)).toEqual(bytes);
      expect(log).not.toContain(bytes.toString("base64").slice(0, 20));
    }
  });

  it("stores the same picture once, however often it is returned", async () => {
    const { stores, logged } = await run([returned(image(PNG)), returned(image(PNG))]);
    expect(mediaOf(logged)).toHaveLength(2);
    expect(await stores.media!.list()).toEqual([sha256(PNG)]);
  });

  it("appends an event only once the bytes it names are stored", async () => {
    const stores = memoryStores();
    const append = stores.events.append.bind(stores.events);
    const there: boolean[] = [];
    stores.events.append = async (input) => {
      if (input.type === "agent.update")
        for (const m of input.payload.update.media ?? [])
          there.push((await stores.media!.read(m.contentHash)) !== undefined);
      return append(input);
    };
    await run([returned(image(PNG)), said(image(OTHER))], { stores });
    expect(there).toEqual([true, true]);
  });

  it("goes on with the step when an item is malformed or the store fails, and says what is missing", async () => {
    const stores = memoryStores();
    const put = stores.media!.put.bind(stores.media);
    stores.media!.put = async (bytes) => {
      if (sha256(bytes) === sha256(OTHER)) throw new Error("ENOSPC: /private/place");
      return put(bytes);
    };
    const { logged, log } = await run(
      [returned(text("three"), { ...image(PNG), data: "%% not base64 %%" }, image(OTHER), image(PNG))],
      { stores },
    );
    expect(logged[0]!.mediaOmitted).toEqual([
      { reason: "malformed", detail: "A picture was left out: it was not valid base64." },
      { reason: "notStored", detail: "A picture was left out: it could not be stored." },
    ]);
    expect(mediaOf(logged).map((m) => m.contentHash)).toEqual([sha256(PNG)]);
    expect(log).not.toContain("not base64 %%");
    expect(log).not.toContain("ENOSPC");
  });

  it("leaves out a picture whose bytes hold a value the run protects, without quoting it", async () => {
    const token = "tok-5f1c-sentinel";
    const holds = Buffer.concat([PNG, Buffer.from(`tEXt${token}`)]);
    const { stores, logged, log } = await run([returned(image(holds), image(PNG))], { vars: { token } });
    expect(logged[0]!.mediaOmitted).toEqual([
      { reason: "protected", detail: "A picture was left out: it holds a value this run protects." },
    ]);
    expect(await stores.media!.list()).toEqual([sha256(PNG)]);
    expect(log).not.toContain(token);
  });

  it("leaves out a picture that holds a value with half of a surrogate pair, as the bytes it is written with", async () => {
    // Node's own search for such a string ends the process.
    const token = "tok-\ud83d-sentinel";
    const holds = Buffer.concat([PNG, Buffer.from(`tEXt${token}`)]);
    const { logged } = await run([returned(image(holds), image(PNG))], { vars: { token } });
    expect(logged[0]!.mediaOmitted).toMatchObject([{ reason: "protected" }]);
    expect(mediaOf(logged).map((m) => m.contentHash)).toEqual([sha256(PNG)]);
  });

  it("does not take a short protected value for one found by chance", async () => {
    const { logged } = await run([returned(image(PNG))], { vars: { token: "PNG" } });
    expect(mediaOf(logged)).toHaveLength(1);
  });

  it("counts what the run's log already names after a restart", async () => {
    const { stores, runId } = await run([returned(image(PNG), image(OTHER)), returned(image(PNG))]);
    const deps = { stores, clock: new FakeClock(), logger: silentLogger, loadState: () => Promise.reject(new Error()) };
    const resumed = await RunContext.load(runId, workflow, deps);
    expect(Object.fromEntries(resumed.media)).toEqual({ [sha256(PNG)]: PNG.length, [sha256(OTHER)]: OTHER.length });
  });
});

describe("with remote-files off", () => {
  beforeEach(() => vi.stubEnv("ORRERY_INCUBATING", ""));

  it("stores nothing, and the log holds a short note in place of the encoded data", async () => {
    const { stores, logged, log } = await run([
      said(text("look: ")),
      said(image(PNG)),
      said(text(" done")),
      returned(text("the page"), image(OTHER)),
    ]);
    // A message stays one event, as before.
    expect(logged[0]).toEqual({ kind: "agent_message_chunk", text: "look: [image] done" });
    expect(logged[1]!.result!.text).toMatch(/the page.*\[image\]/);
    expect(await stores.media!.list()).toEqual([]);
    expect(log).not.toMatch(/"media/);
    for (const bytes of [PNG, OTHER]) expect(log).not.toContain(bytes.toString("base64").slice(0, 20));
  });
});

describe("the limits of what a run keeps", () => {
  const keeper = (media = new Map<string, number>()) => {
    const store = new InMemoryMediaStore();
    const context = {
      id: "run_a",
      media,
      mediaWrites: new Map(),
      logger: silentLogger,
      holdsProtectedBytes: () => false,
    };
    return { store, media, keep: runMediaKeeper(context as unknown as RunContext, store, new FakeClock()) };
  };
  const item = (bytes: Buffer, mediaType = "image/png") => ({ data: bytes.toString("base64"), mediaType });

  it("keeps an item at the size limit and leaves out one past it", async () => {
    const { store, keep } = keeper();
    const most = Buffer.alloc(AGENT_MEDIA_ITEM_MAX_BYTES);
    const kept = await keep([item(most), item(Buffer.alloc(AGENT_MEDIA_ITEM_MAX_BYTES + 1), "audio/wav")]);
    expect(kept.media).toMatchObject([{ size: AGENT_MEDIA_ITEM_MAX_BYTES, mediaType: "application/octet-stream" }]);
    expect(kept.mediaOmitted).toEqual([
      { reason: "tooLarge", detail: "A recording was left out: it is larger than 20 MiB." },
    ]);
    expect(await store.list()).toEqual([sha256(most)]);
  });

  it("stops at the run's limit, also for steps side by side, and counts the same bytes once", async () => {
    const { store, keep, media } = keeper(new Map([["earlier", AGENT_MEDIA_RUN_MAX_BYTES - PNG.length]]));
    const [one, two] = await Promise.all([keep([item(PNG)]), keep([item(OTHER)])]);
    expect(one.media).toHaveLength(1);
    expect(two).toEqual({
      mediaOmitted: [
        {
          reason: "runLimit",
          detail: "A picture was left out: a run keeps at most 200 MiB of pictures and audio.",
        },
      ],
    });
    expect((await keep([item(PNG)])).media).toHaveLength(1);
    expect(await store.list()).toEqual([sha256(PNG)]);
    expect([...media.keys()]).toEqual(["earlier", sha256(PNG)]);
  });

  it("fetches items that are on another daemon one at a time, under the same limits, and says which did not come (#2543)", async () => {
    const { store, keep, media } = keeper(new Map([["earlier", AGENT_MEDIA_RUN_MAX_BYTES - PNG.length]]));
    const order: string[] = [];
    const remote = (name: string, answer: Uint8Array | { reason: string; detail: string }) => ({
      mediaType: "image/png",
      name,
      fetch: async () => {
        order.push(`${name} asked`);
        await new Promise((resolve) => setTimeout(resolve, 5));
        order.push(`${name} came`);
        return answer;
      },
    });
    const notCopied = { reason: "notCopied", detail: "A picture was left out: it did not come." };
    const kept = await keep([remote("a", PNG), remote("b", notCopied), remote("c", OTHER)]);
    expect(kept.media).toMatchObject([{ name: "a", contentHash: sha256(PNG), mediaType: "image/png" }]);
    expect(kept.mediaOmitted).toEqual([notCopied, expect.objectContaining({ reason: "runLimit" })]);
    expect(order).toEqual(["a asked", "a came", "b asked", "b came", "c asked", "c came"]);
    expect(await store.list()).toEqual([sha256(PNG)]);
    expect([...media.keys()]).toEqual(["earlier", sha256(PNG)]);
  });

  it("does not count an item it could not store", async () => {
    const { store, keep, media } = keeper();
    store.put = () => Promise.reject(new Error("full"));
    expect((await keep([item(PNG)])).mediaOmitted).toMatchObject([{ reason: "notStored" }]);
    expect(media.size).toBe(0);
  });

  it("keeps its space for bytes two steps return at once until neither can still store them", async () => {
    const { store, keep, media } = keeper(new Map([["earlier", AGENT_MEDIA_RUN_MAX_BYTES - PNG.length]]));
    const writes: { store: () => void; fail: () => void }[] = [];
    const put = store.put.bind(store);
    store.put = (bytes) =>
      new Promise((resolve, reject) => {
        writes.push({ store: () => resolve(put(bytes)), fail: () => reject(new Error("full")) });
      });
    const steps = [keep([item(PNG)]), keep([item(PNG)])];
    await vi.waitFor(() => expect(writes.length).toBeGreaterThan(0));
    writes[0]!.fail();
    const first = await Promise.race(steps);
    expect(first.mediaOmitted).toMatchObject([{ reason: "notStored" }]);
    // The space that was given back is taken by another step.
    const other = keep([item(OTHER.subarray(0, PNG.length))]);
    await vi.waitFor(() => expect(writes.length).toBeGreaterThan(1));
    for (const write of writes.slice(1)) write.store();
    const all = await Promise.all([...steps, other]);
    expect(all.flatMap((kept) => kept.media ?? [])).toHaveLength(1);
    expect([...media.values()].reduce((sum, size) => sum + size)).toBeLessThanOrEqual(AGENT_MEDIA_RUN_MAX_BYTES);
    expect((await store.list()).length).toBe(1);
  });

  it("names only so many items of one update, and says how many more there were", async () => {
    const { keep } = keeper();
    const kept = await keep(Array.from({ length: AGENT_MEDIA_PER_UPDATE + 3 }, (_, i) => item(Buffer.from(`p${i}`))));
    expect(kept.media).toHaveLength(AGENT_MEDIA_PER_UPDATE);
    expect(kept.mediaOmitted).toMatchObject([{ reason: "tooMany", detail: expect.stringMatching(/^3 more/) }]);
  });

  it.each(["", "=", "A", "AAA", "AA==AA==", "AA=", "AAAA\n", "-_-_", "AB==", "é"])(
    "leaves out %j, which is not the base64 of any bytes",
    async (data) => {
      const { store, keep } = keeper();
      expect(await keep([{ data, mediaType: "image/png" }])).toMatchObject({ mediaOmitted: [{ reason: "malformed" }] });
      expect(await store.list()).toEqual([]);
    },
  );
});
