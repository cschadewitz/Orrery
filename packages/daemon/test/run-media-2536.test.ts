/**
 * Reading back a picture or recording an agent returned (#2536): each of the three routes, from what
 * the agent sends to `readRunMedia`, over a store on disk opened again; and who gets nothing.
 */
import { mkdtemp, readdir, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  AgentRegistry,
  codexItemUpdate,
  sessionUpdateEvent,
  sessionUpdates,
  type AgentSession,
  type SessionUpdateEvent,
} from "@orrery/agents";
import { newId, parseOrreryConfig, parseWorkflow, sha256, TemplateRegistry, WorkflowRegistry } from "@orrery/core";
import { LocalWorkspaceProvider, Orchestrator, type SessionFactory } from "@orrery/engine";
import { fileStores, memoryStores, sqliteStores, type Stores } from "@orrery/store";
import { readRunMedia } from "../src/run-media.js";
import { relayedUpdate } from "../src/delegation/daemon-session.js";

const PNG = Buffer.from("\x89PNG\r\n\x1a\n the rest of a picture \x00\xff\xfe\r\n", "latin1");
const data = PNG.toString("base64");
const picture = { type: "image", data, mimeType: "image/png" };

let dir: string;
beforeEach(async () => {
  vi.stubEnv("ORRERY_INCUBATING", "remote-files");
  dir = await mkdtemp(join(tmpdir(), "orrery-run-media-"));
});
afterEach(async () => {
  vi.unstubAllEnvs();
  await rm(dir, { recursive: true, force: true });
});

const workflow = parseWorkflow(`
id: pictures
name: Pictures
start: s
nodes:
  s: { type: start }
  look: { type: agent, agent: { role: coder }, prompt: "look" }
  e: { type: end }
edges: [{ from: s, to: look }, { from: look, to: e }]
`);

/** An ACP agent in its own process that answers a prompt with one tool call returning `content`. */
const ACP_AGENT = `
const send = (m) => process.stdout.write(JSON.stringify({ jsonrpc: "2.0", ...m }) + "\\n");
const update = (u) => send({ method: "session/update", params: { sessionId: "s1", update: u } });
require("node:readline").createInterface({ input: process.stdin }).on("line", (line) => {
  const { id, method, params } = JSON.parse(line);
  if (method === "initialize") send({ id, result: { protocolVersion: params.protocolVersion, agentCapabilities: {} } });
  else if (method === "session/new") send({ id, result: { sessionId: "s1" } });
  else if (method === "session/prompt") {
    update({ sessionUpdate: "tool_call", toolCallId: "t1", title: "Screenshot", status: "in_progress" });
    update({ sessionUpdate: "tool_call_update", toolCallId: "t1", status: "completed", content: JSON.parse(process.env.CONTENT) });
    send({ id, result: { stopReason: "end_turn" } });
  }
});
`;

/** A session that sends `updates` in its turn, each as its route's own mapping made it. */
const playing =
  (updates: (SessionUpdateEvent["raw"] | undefined)[]): SessionFactory =>
  async (o) => {
    const listeners = new Set<(e: SessionUpdateEvent) => void>();
    const closed = new Promise<void>(() => {});
    const session: AgentSession = {
      id: "sess_1",
      agentId: o.agent.id,
      hostId: o.host.id,
      cwd: o.cwd,
      acpSessionId: "s1",
      closed,
      terminated: closed,
      configOptions: [],
      setConfigOption: async () => [],
      prompt: async () => {
        for (const u of updates) for (const l of listeners) if (u) l(sessionUpdateEvent("s1", u, 1));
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
  };

async function run(stores: Stores, sessionFactory?: SessionFactory): Promise<string> {
  const content = [
    { type: "content", content: { type: "text", text: "the page" } },
    { type: "content", content: picture },
  ];
  const agent = {
    id: "a",
    command: process.execPath,
    args: ["-e", ACP_AGENT],
    env: { CONTENT: JSON.stringify(content) },
    roles: ["coder"],
  };
  const orchestrator = new Orchestrator({
    stores,
    agents: AgentRegistry.fromConfig(parseOrreryConfig({ agents: [agent] })),
    workflows: new WorkflowRegistry().register(workflow),
    templates: new TemplateRegistry(),
    workspaceProvider: new LocalWorkspaceProvider(dir),
    ...(sessionFactory ? { sessionFactory } : {}),
  });
  const state = await orchestrator.startAndRun({ workflowId: "pictures" });
  expect(state.run.status, JSON.stringify(state.run.error)).toBe("completed");
  return state.run.id;
}
async function namedIn(stores: Stores, runId: string) {
  const events = await stores.events.readTypes(runId, ["agent.update"]);
  return events.flatMap((e) => (e.type === "agent.update" ? (e.payload.update.media ?? []) : []));
}

const claude = () => {
  const source = { type: "base64", media_type: "image/png", data };
  const message = (role: string, block: unknown) =>
    ({ type: role, parent_tool_use_id: null, session_id: "s", message: { role, content: [block] } }) as never;
  const tools = new Map<string, string>();
  return [
    message("assistant", { type: "tool_use", id: "t1", name: "Read", input: { file_path: "a.png" } }),
    message("user", { type: "tool_result", tool_use_id: "t1", content: [{ type: "image", source }] }),
  ].flatMap((m) => sessionUpdates(m, tools));
};
const codex = () => {
  const call = { type: "mcpToolCall", id: "m1", server: "browser", tool: "screenshot", arguments: {} };
  return [
    codexItemUpdate({ ...call, status: "inProgress" } as never, "started"),
    codexItemUpdate({ ...call, status: "completed", result: { content: [picture] } } as never, "completed"),
  ];
};

describe("a picture a tool returned", () => {
  it.each([
    ["an ACP agent", undefined],
    ["the Claude Agent SDK", () => playing(claude())],
    ["the Codex app-server", () => playing(codex())],
  ] as const)("from %s is read back byte for byte, and is encoded nowhere in the store", async (_route, make) => {
    const runId = await run(fileStores(dir), make?.());
    const stores = fileStores(dir);
    const [media, ...more] = await namedIn(stores, runId);
    expect(more).toEqual([]);
    const { bytes, stored: _stored, ...facts } = (await readRunMedia(stores, runId, media!.id))!;
    expect(Buffer.from(bytes!)).toEqual(PNG);
    expect(facts).toEqual({ name: "image.png", mediaType: "image/png", size: PNG.length, contentHash: sha256(PNG) });
    for (const entry of await readdir(dir, { recursive: true, withFileTypes: true }))
      if (entry.isFile())
        expect((await readFile(join(entry.parentPath, entry.name))).includes(data.slice(0, 24)), entry.name).toBe(
          false,
        );
  });
});

describe.each([
  ["memory", () => memoryStores()],
  ["files", () => fileStores(dir)],
  ["SQLite", () => sqliteStores(dir)],
] as const)("looking media up in %s", (_name, make) => {
  let stores: Stores;
  beforeEach(() => (stores = make()));
  afterEach(() => stores.close?.());

  const append = async (runId: string, update: Record<string, unknown>) => {
    const payload = { stepRunId: "s1", sessionId: "a1", update: { kind: "tool_call_update", ...update } };
    await stores.events.append({ type: "agent.update", runId, payload });
  };
  const keep = async (runId: string, over: { name?: string; mediaType?: string } = {}) => {
    const contentHash = await stores.media!.put(PNG);
    const media = { id: newId("med"), mediaType: "image/png", size: PNG.length, contentHash, ...over };
    await append(runId, { text: "before" });
    await append(runId, { media: [media] });
    return media;
  };

  it("answers only for the run whose event names it, and the same for every other case", async () => {
    const mine = await keep("run_a");
    const theirs = await keep("run_b");
    expect(await readRunMedia(stores, "run_a", mine.id)).toMatchObject({ contentHash: mine.contentHash });
    // The same bytes under another run's id, an id only mentioned in text, and what is not there.
    await append("run_a", { text: `see ${theirs.id}` });
    for (const [runId, mediaId] of [
      ["run_a", theirs.id],
      ["run_b", mine.id],
      ["run_a", newId("med")],
      ["run_none", mine.id],
      ["run_a", mine.contentHash],
      ["run_a", ""],
      ["../runs/run_a", mine.id],
      ["", mine.id],
    ] as const)
      expect(await readRunMedia(stores, runId, mediaId), `${runId} ${mediaId}`).toBeUndefined();
  });

  it("uses the agent's name for it, else one after its type", async () => {
    const named = await keep("run_a", { name: "plot.png" });
    const opaque = await keep("run_a", { mediaType: "application/octet-stream" });
    expect((await readRunMedia(stores, "run_a", named.id))!.name).toBe("plot.png");
    expect((await readRunMedia(stores, "run_a", opaque.id))!.name).toBe("file");
  });

  it("describes media whose bytes are gone, without bytes", async () => {
    const media = await keep("run_a");
    expect(await stores.media!.remove(media.contentHash, Number.MAX_SAFE_INTEGER)).toBe(true);
    const { id: _id, ...facts } = media;
    expect(await readRunMedia(stores, "run_a", media.id)).toEqual({
      name: "image.png",
      ...facts,
      bytes: undefined,
      stored: undefined,
    });
  });
});

it("never answers damaged bytes, and finds nothing in a log written before media existed", async () => {
  const stores = fileStores(dir);
  const runId = await run(stores, playing(codex()));
  const [media] = await namedIn(stores, runId);
  await writeFile(join(dir, "media", media!.contentHash), "not the picture");
  expect(await readRunMedia(stores, runId, media!.id)).toMatchObject({ size: PNG.length, bytes: undefined });

  // The same log as an earlier Orrery wrote it.
  const file = join(dir, "runs", `${runId}.jsonl`);
  const lines = (await readFile(file, "utf8")).trimEnd().split("\n");
  const old = lines.map((line) => {
    const event = JSON.parse(line) as { type: string; payload: { update?: { media?: unknown } } };
    if (event.type === "agent.update") delete event.payload.update!.media;
    return JSON.stringify(event);
  });
  await writeFile(file, `${old.join("\n")}\n`);
  const reopened = fileStores(dir);
  expect(await reopened.events.read(runId)).toHaveLength(lines.length);
  expect(await readRunMedia(reopened, runId, media!.id)).toBeUndefined();
});

it("does not name a remote run's media in the run that delegated to it", () => {
  const update = { kind: "tool_call_update", toolCallId: "t1", result: { text: "[image]", length: 7 } };
  const media = [{ id: newId("med"), mediaType: "image/png", size: 1, contentHash: sha256(PNG) }];
  const mediaOmitted = [{ reason: "tooLarge", detail: "Left out." }];
  expect(relayedUpdate({ ...update, media, mediaOmitted })).toEqual(update);
});
