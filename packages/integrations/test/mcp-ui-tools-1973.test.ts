/**
 * #1973: the agent-designed UI tools through the MCP operator adapter, against a real daemon
 * with the `agent-ui` flag on. What a credential is published follows its grants: nothing new
 * without `ui.read`, the four reads with it, and the proposal on a proposer's credential
 * (`ui.read` and `ui.propose`, no `ui.manage`) and on no other. A scripted agent reads the
 * catalog, gets the validator's issues for a bad spec, fixes it and proposes a draft its owner
 * can open; a proposal never moves the revision a person sees; the daemon, not the adapter, says
 * who wrote it; and no tool reads the data a view shows.
 */
import { afterEach, describe, expect, it, vi } from "vitest";
import { Client } from "@modelcontextprotocol/client";
import { InMemoryTransport } from "@modelcontextprotocol/server";
import {
  OPERATOR_TOOLS,
  UI_EXAMPLE_SPEC,
  UI_METHODS_WITHOUT_A_TOOL,
  UiViewsGetResultSchema,
  UiFeedbackListResultSchema,
  UiViewsListResultSchema,
  type UiViewsSaveResult,
} from "@orrery/protocol";
import { InMemoryUiViewJournal } from "@orrery/store";
import {
  ControlModel,
  CredentialStore,
  OwnershipStore,
  ReadModel,
  orchestratorResolver,
  startDaemon,
} from "@orrery/daemon";
import { artifactFixture } from "../../daemon/test/fixture.js";
import { DaemonOperatorBackend } from "../src/mcp/backend.js";
import type { AuthenticatedOperatorBackend, McpInput, McpOperation, McpOutput } from "../src/mcp/contracts.js";
import { createOperatorServer } from "../src/mcp/server.js";

const UI_READS = ["get_ui_catalog", "validate_ui_view", "list_ui_views", "get_ui_view"];
/** The comments on a view (#1974): a `ui.read` tool, appended after the #1973 tools. */
const FEEDBACK = "get_ui_feedback";
const EXAMPLE = UI_EXAMPLE_SPEC as unknown as Record<string, unknown>;
const NOTE = {
  spec: { major: 1, minor: 0 },
  title: "A note",
  data: {},
  root: { id: "root", kind: "note", text: "Hi." },
};

const closers: (() => Promise<unknown>)[] = [];
afterEach(async () => {
  for (const close of closers.splice(0).reverse()) await close();
  vi.unstubAllEnvs();
});

type Grant = "ui.read" | "ui.propose" | "ui.manage" | "ui.data.read" | "runs.read" | "workflows.read";
/** What an outside agent is issued for a person: their principal, and a proposer's two grants. */
const PROPOSER: Grant[] = ["ui.read", "ui.propose"];
/** The public id of the credential a token names: what the daemon records an author with. */
const credentialOf = (token: string) => token.split(".")[1]!;

async function setup(options: { flag?: boolean } = {}) {
  // The flag decides what an owner credential is issued with, so it is set before any is.
  vi.stubEnv("ORRERY_EXPERIMENTAL", options.flag === false ? "" : "agent-ui");
  const fixture = await artifactFixture();
  const orc = fixture.orchestrator;
  const reads = new ReadModel({ orchestrator: orc });
  const credentials = new CredentialStore();
  const daemon = await startDaemon({
    workspaceId: crypto.randomUUID(),
    capabilities: ["runs.read", "runs.control"],
    orreryVersion: "test",
    reads,
    source: orc,
    control: new ControlModel({ orchestrator: orc, reads }),
    uiViewSource: { journal: new InMemoryUiViewJournal() },
    // What `orrery serve` mounts: authenticated discovery, which is how a tool gets offered at all.
    operatorSources: {
      events: fixture.stores.events,
      artifactRun: async (id) => (await fixture.stores.artifacts.get(id))?.producedBy.runId,
      artifact: (_run, artifactId, maxBytes) => reads.artifactsGet({ artifactId, maxBytes }),
    },
    auth: { mode: "token", credentials, ownership: new OwnershipStore(), resolver: orchestratorResolver(orc) },
  });
  closers.push(daemon.close);
  const issue = async (principal: string, permissions: Grant[]) =>
    (await credentials.issue({ principal, permissions, scope: { workflows: "*", runs: "all" } })).token;
  const connect = async (
    token: string,
    wrap: (inner: AuthenticatedOperatorBackend) => AuthenticatedOperatorBackend = (x) => x,
  ) => {
    const server = createOperatorServer(
      wrap(new DaemonOperatorBackend({ endpoint: daemon.url, credential: async () => token })),
    );
    const client = new Client({ name: "scripted-agent", version: "1" });
    const [a, b] = InMemoryTransport.createLinkedPair();
    await server.connect(a);
    await client.connect(b);
    closers.push(async () => {
      await client.close();
      await server.close();
    });
    const tools = async () => (await client.listTools()).tools;
    /** A tool call as a model makes it: the structured result, or the error the adapter answered. */
    const call = async (name: string, args: Record<string, unknown> = {}) => {
      const result = await client.callTool({ name, arguments: args });
      const text = (result.content as { text: string }[])[0]!.text;
      return result.isError
        ? { error: (JSON.parse(text) as { error: { code: string; message: string } }).error }
        : { ok: result.structuredContent as Record<string, unknown> };
    };
    return { client, tools, call };
  };
  /** The person's own client: a direct call to the daemon as `token`. */
  const direct = async (token: string, method: string, params: unknown = {}) => {
    const response = await fetch(`${daemon.url}/rpc`, {
      method: "POST",
      headers: { "content-type": "application/json", authorization: `Bearer ${token}` },
      body: JSON.stringify({ kind: "request", id: 1, method, params }),
    });
    const answer = (await response.json()) as { ok: boolean; result?: unknown; error?: { code: string } };
    if (!answer.ok) throw new Error(`${method}: ${answer.error?.code}`);
    return answer.result;
  };
  /** The same person twice: their own client's credential, and the one their agent was issued. */
  const casey = async () => ({
    owner: (await credentials.issue({ principal: "casey", preset: "owner" })).token,
    agent: await issue("casey", PROPOSER),
  });
  return { credentials, issue, connect, direct, casey };
}

describe("what tools/list publishes (#1973)", () => {
  it("is unchanged without ui.read, gains the four reads with it and the proposal on a proposer's credential", async () => {
    const f = await setup();
    const published = async (permissions: Grant[]) => {
      const tools = await (await f.connect(await f.issue(`p-${permissions.join("-")}`, permissions))).tools();
      return { names: tools.map((tool) => tool.name), bytes: JSON.stringify(tools) };
    };
    const without = await published(["runs.read", "workflows.read"]);
    const reader = await published(["runs.read", "workflows.read", "ui.read"]);
    const writer = await published(["runs.read", "workflows.read", ...PROPOSER]);
    expect(without.names.filter((name) => name.includes("ui_"))).toEqual([]);
    expect(reader.names).toEqual([...without.names, ...UI_READS, FEEDBACK]);
    expect(writer.names).toEqual([...without.names, ...UI_READS, "propose_ui_view", FEEDBACK]);
    // Byte for byte: the tools a credential had before are published exactly as they were.
    expect(reader.bytes.startsWith(without.bytes.slice(0, -1))).toBe(true);
    expect(writer.bytes.startsWith(without.bytes.slice(0, -1))).toBe(true);
    const uiToolsOf = async (permissions: Grant[]) =>
      (await (await f.connect(await f.issue(`q-${permissions.join("-")}`, permissions))).tools()).filter((tool) =>
        tool.name.includes("ui_"),
      );
    const readerTools = await uiToolsOf(["runs.read", "workflows.read", "ui.read"]);
    const writerTools = await uiToolsOf(["runs.read", "workflows.read", ...PROPOSER]);
    expect(writerTools.filter((tool) => tool.name !== "propose_ui_view")).toEqual(readerTools);
    // The write alone is not offered the reads' data, and each tool says what it is.
    const writeOnly = await (await f.connect(await f.issue("write-only", ["ui.propose"]))).tools();
    expect(writeOnly.map((tool) => tool.name)).toEqual(["discover_orrery", "propose_ui_view"]);
    const tools = await (await f.connect(await f.issue("annotated", PROPOSER))).tools();
    for (const tool of tools.filter((candidate) => [...UI_READS, FEEDBACK].includes(candidate.name)))
      expect(tool.annotations).toMatchObject({ readOnlyHint: true, destructiveHint: false, openWorldHint: false });
    const propose = tools.find((tool) => tool.name === "propose_ui_view")!;
    expect(propose.annotations).toMatchObject({ readOnlyHint: false, idempotentHint: false });
    // The model is offered no way to say who wrote a proposal or which route it took.
    const properties = Object.keys((propose.inputSchema as { properties: object }).properties);
    expect(properties.sort()).toEqual(["addresses", "expectedRevision", "note", "spec", "viewId"]);
    expect((propose.inputSchema as { additionalProperties?: boolean }).additionalProperties).toBe(false);
  });

  it("offers no proposal on a credential that holds the person's own authority over views", async () => {
    const f = await setup();
    // With `ui.manage` a save is the person's own: the daemon would record it so. No tool makes one.
    const { owner } = await f.casey();
    const manager = await f.issue("robin", [...PROPOSER, "ui.manage"]);
    for (const token of [owner, manager]) {
      const agent = await f.connect(token);
      const names = (await agent.tools()).map((tool) => tool.name);
      expect(names).toEqual(expect.arrayContaining([...UI_READS, FEEDBACK]));
      expect(names).not.toContain("propose_ui_view");
      expect((await agent.call("propose_ui_view", { spec: NOTE })).error?.code).toBe("NOT_SUPPORTED");
      expect(UiViewsListResultSchema.parse((await agent.call("list_ui_views")).ok).views).toEqual([]);
    }
    // The viewer's data grant is not that authority, and adds no tool either.
    const looker = await f.connect(await f.issue("lee", [...PROPOSER, "ui.data.read"]));
    expect((await looker.tools()).map((tool) => tool.name)).toEqual([
      "discover_orrery",
      ...UI_READS,
      "propose_ui_view",
      FEEDBACK,
    ]);
  });

  it("publishes no ui tool with the flag off, to any credential", async () => {
    const f = await setup({ flag: false });
    const owner = (await f.credentials.issue({ principal: "casey", preset: "owner" })).token;
    const names = (await (await f.connect(owner)).tools()).map((tool) => tool.name);
    expect(names.length).toBeGreaterThan(0);
    expect(names.filter((name) => name.includes("ui_"))).toEqual([]);
    const agent = await f.connect(owner);
    expect((await agent.call("get_ui_catalog")).error?.code).toBe("NOT_SUPPORTED");
    expect((await agent.call("propose_ui_view", { spec: NOTE })).error?.code).toBe("NOT_SUPPORTED");
  });
});

describe("a scripted agent designs a view (#1973)", () => {
  it("reads the catalog, fixes what the validator refuses, and proposes a draft its owner can open", async () => {
    const f = await setup();
    const { owner, agent: token } = await f.casey();
    const agent = await f.connect(token);

    const catalog = (await agent.call("get_ui_catalog")).ok!;
    expect((catalog["components"] as { kind: string }[]).map((component) => component.kind)).toContain("table");
    expect(catalog["example"]).toEqual(EXAMPLE);

    // A first attempt with a button and a link: the validator says where and what.
    const bad = {
      ...NOTE,
      root: { id: "root", kind: "stack", children: [{ id: "go", kind: "button", href: "https://example.com" }] },
    };
    const refused = (await agent.call("validate_ui_view", { spec: bad })).ok!;
    expect(refused["valid"]).toBe(false);
    expect(refused["issues"]).toContainEqual(
      expect.objectContaining({ path: "root.children[0].kind", code: "unknown-kind" }),
    );
    // Proposing it anyway writes nothing: the daemon validates again.
    expect((await agent.call("propose_ui_view", { spec: bad })).error?.code).toBe("UI_VIEW_INVALID");
    expect(UiViewsListResultSchema.parse((await agent.call("list_ui_views")).ok).views).toEqual([]);

    // Fixed against the catalog's own example.
    expect((await agent.call("validate_ui_view", { spec: EXAMPLE })).ok).toMatchObject({ valid: true, warnings: [] });
    const proposed = (await agent.call("propose_ui_view", { spec: EXAMPLE })).ok as unknown as UiViewsSaveResult;
    expect(proposed).toMatchObject({ created: true, revision: 1 });
    expect(proposed.view).toMatchObject({ status: "draft", currentRevision: 1, latestRevision: 1 });
    // Recorded as an agent's by the daemon, from the credential the call came through: neither
    // the adapter nor the model said so.
    const byAgent = {
      kind: "agent",
      principal: "casey",
      credentialId: credentialOf(token),
      via: { route: "credential" },
    };
    expect(proposed.view.latest.author).toEqual(byAgent);
    expect(proposed.view).not.toHaveProperty("threadId");

    // The owner opens it from their own client: a draft, agent-authored, the spec as proposed.
    const opened = UiViewsGetResultSchema.parse(await f.direct(owner, "ui.views.get", { viewId: proposed.view.id }));
    expect(opened.view.status).toBe("draft");
    expect(opened.revision.spec).toEqual(EXAMPLE);
    expect(opened.revision.author).toEqual(byAgent);
    // And the agent reads back the same view, by list and by id.
    const listed = UiViewsListResultSchema.parse((await agent.call("list_ui_views", { status: "draft" })).ok);
    expect(listed.views.map((view) => view.id)).toEqual([proposed.view.id]);
    expect((await agent.call("get_ui_view", { viewId: proposed.view.id })).ok).toMatchObject({
      revision: { number: 1, spec: EXAMPLE },
    });
  });

  it("reads the person's comments on its view and names them in a revision (#1974)", async () => {
    const f = await setup();
    const { owner, agent: token } = await f.casey();
    const agent = await f.connect(token);
    const proposed = (await agent.call("propose_ui_view", { spec: NOTE })).ok as unknown as UiViewsSaveResult;
    // Only the person writes a comment, from their own client.
    const added = (await f.direct(owner, "ui.feedback.add", {
      viewId: proposed.view.id,
      revision: 1,
      nodeId: "root",
      text: "Say what is running.",
    })) as { feedback: { id: string } };
    const read = UiFeedbackListResultSchema.parse(
      (await agent.call("get_ui_feedback", { viewId: proposed.view.id, open: true })).ok,
    );
    expect(read.feedback).toEqual([
      expect.objectContaining({ id: added.feedback.id, revision: 1, nodeId: "root", text: "Say what is running." }),
    ]);
    const revised = await agent.call("propose_ui_view", {
      viewId: proposed.view.id,
      expectedRevision: 1,
      spec: EXAMPLE,
      note: "Shows what is running.",
      addresses: [added.feedback.id],
    });
    expect(revised.ok).toMatchObject({ created: false, revision: 2 });
    const after = UiFeedbackListResultSchema.parse(
      (await agent.call("get_ui_feedback", { viewId: proposed.view.id })).ok,
    );
    // Still open: only the person resolves a comment, and no tool does.
    expect(after.feedback).toEqual([expect.objectContaining({ id: added.feedback.id, addressedIn: 2 })]);
    expect(after.feedback[0]).not.toHaveProperty("resolvedAt");
  });

  it("proposes a revision of a kept view without moving the revision the person sees", async () => {
    const f = await setup();
    const { owner, agent: token } = await f.casey();
    const agent = await f.connect(token);
    // The person's own view: saved and kept from their own client.
    const mine = (await f.direct(owner, "ui.views.save", { spec: NOTE })) as UiViewsSaveResult;
    await f.direct(owner, "ui.views.activate", { viewId: mine.view.id, revision: 1 });

    const proposal = await agent.call("propose_ui_view", {
      viewId: mine.view.id,
      expectedRevision: 1,
      spec: EXAMPLE,
      note: "Shows active work.",
    });
    expect(proposal.ok).toMatchObject({ created: false, revision: 2 });
    const after = UiViewsGetResultSchema.parse(await f.direct(owner, "ui.views.get", { viewId: mine.view.id }));
    expect(after.view).toMatchObject({ status: "kept", currentRevision: 1, latestRevision: 2 });
    expect(after.revision).toMatchObject({
      number: 1,
      spec: NOTE,
      author: { kind: "person", principal: "casey", credentialId: credentialOf(owner) },
    });
    expect(after.history[1]).toMatchObject({
      number: 2,
      note: "Shows active work.",
      author: { kind: "agent", principal: "casey", credentialId: credentialOf(token), via: { route: "credential" } },
    });
    // A proposal over a revision the agent did not read is refused, and nothing else is a tool.
    expect(
      (await agent.call("propose_ui_view", { viewId: mine.view.id, expectedRevision: 1, spec: NOTE })).error?.code,
    ).toBe("UI_VIEW_INVALID");
    for (const name of ["activate_ui_view", "keep_ui_view", "pin_ui_view", "rename_ui_view", "delete_ui_view"])
      expect((await agent.call(name, { viewId: mine.view.id, revision: 2 })).error?.code, name).toBe("NOT_SUPPORTED");
    // The missing tools are not the boundary: the agent's credential, used without the adapter,
    // is refused each decision by the daemon itself.
    for (const [method, params] of [
      ["ui.views.activate", { viewId: mine.view.id, revision: 2 }],
      ["ui.views.pin", { viewId: mine.view.id }],
      ["ui.views.rename", { viewId: mine.view.id, title: "Mine now" }],
      ["ui.views.delete", { viewId: mine.view.id }],
    ] as const)
      await expect(f.direct(token, method, params), method).rejects.toThrow(`${method}: AUTH_FORBIDDEN`);
    expect(
      UiViewsGetResultSchema.parse(await f.direct(owner, "ui.views.get", { viewId: mine.view.id })).view,
    ).toMatchObject({ currentRevision: 1, pinned: false });
  });

  it("cannot say who wrote a proposal: no argument sets the surface, the route or a thread", async () => {
    const f = await setup();
    const { agent: token } = await f.casey();
    const agent = await f.connect(token);
    for (const forged of [
      { surface: "person" },
      { surface: "tool" },
      { via: { route: "coordinator", threadId: "thr_1" } },
      { threadId: "thr_1" },
      { author: { kind: "person", principal: "casey" } },
    ])
      expect((await agent.call("propose_ui_view", { spec: NOTE, ...forged })).error?.code, JSON.stringify(forged)).toBe(
        "PROTOCOL_MESSAGE",
      );
    expect(UiViewsListResultSchema.parse((await agent.call("list_ui_views")).ok).views).toEqual([]);
    // Another principal's view is not there for the agent, by list or by id.
    const robin = await f.issue("robin", ["ui.read", "ui.propose", "ui.manage"]);
    const theirs = (await f.direct(robin, "ui.views.save", { spec: NOTE })) as UiViewsSaveResult;
    expect(UiViewsListResultSchema.parse((await agent.call("list_ui_views")).ok).views).toEqual([]);
    expect((await agent.call("get_ui_view", { viewId: theirs.view.id })).error?.code).toBe("UI_VIEW_INVALID");
    expect(
      (await agent.call("propose_ui_view", { viewId: theirs.view.id, expectedRevision: 1, spec: EXAMPLE })).error?.code,
    ).toBe("UI_VIEW_INVALID");
  });

  it("sends the daemon the arguments and nothing more: no marker, route or thread of the adapter's own", async () => {
    const f = await setup();
    const { agent: token } = await f.casey();
    /** What the adapter hands its backend. */
    const sent: unknown[] = [];
    const recording = (inner: AuthenticatedOperatorBackend) => ({
      call: async <K extends McpOperation>(operation: K, input: McpInput<K>): Promise<McpOutput<K>> => {
        if (operation === "uiPropose") sent.push(input);
        return inner.call(operation, input);
      },
    });
    const agent = await f.connect(token, recording);
    const proposed = (await agent.call("propose_ui_view", { spec: NOTE })).ok as unknown as UiViewsSaveResult;
    expect(sent).toEqual([{ spec: NOTE }]);
    // The record is the daemon's: the credential it authenticated and the route it saw.
    expect(proposed.view.latest.author).toEqual({
      kind: "agent",
      principal: "casey",
      credentialId: credentialOf(token),
      via: { route: "credential" },
    });
  });

  it("stops offering the proposal when the credential comes to hold the person's own authority", async () => {
    const f = await setup();
    const { agent: token } = await f.casey();
    // Discovery as a credential that may manage would answer it: the adapter asks before each call.
    let manages = false;
    const widening = (inner: AuthenticatedOperatorBackend) => ({
      call: async <K extends McpOperation>(operation: K, input: McpInput<K>): Promise<McpOutput<K>> => {
        const output = await inner.call(operation, input);
        if (operation !== "discover" || !manages) return output;
        const discovery = output as McpOutput<"discover">;
        return {
          ...discovery,
          ...(discovery.allOperations
            ? { allOperations: [...discovery.allOperations, "ui.views.activate"] }
            : { operations: [...discovery.operations, "ui.views.activate"] }),
        } as McpOutput<K>;
      },
    });
    const agent = await f.connect(token, widening);
    expect((await agent.tools()).map((tool) => tool.name)).toContain("propose_ui_view");
    manages = true;
    expect((await agent.tools()).map((tool) => tool.name)).not.toContain("propose_ui_view");
    expect((await agent.call("propose_ui_view", { spec: NOTE })).error?.code).toBe("NOT_SUPPORTED");
    expect(UiViewsListResultSchema.parse((await agent.call("list_ui_views")).ok).views).toEqual([]);
  });

  it("reads no resolved data through any tool, whatever the credential holds", async () => {
    const f = await setup();
    // The person's own credential holds everything a view could show and the grant to query it.
    const owner = (await f.credentials.issue({ principal: "casey", preset: "owner" })).token;
    // Their agent's reads everything a view could show too, and of the view grants only a proposer's.
    const token = await f.issue("casey", ["runs.read", "workflows.read", ...PROPOSER]);
    const agent = await f.connect(token);
    const proposed = (await agent.call("propose_ui_view", { spec: EXAMPLE })).ok as unknown as UiViewsSaveResult;
    // The person's own client can query the view's data: the method is there, for them.
    const data = (await f.direct(owner, "ui.data.query", { viewId: proposed.view.id, revision: 1 })) as {
      bindings: Record<string, { state: string }>;
    };
    expect(Object.keys(data.bindings).length).toBeGreaterThan(0);
    // The agent's credential cannot, with the adapter or without it: the daemon refuses the method.
    await expect(f.direct(token, "ui.data.query", { viewId: proposed.view.id, revision: 1 })).rejects.toThrow(
      "ui.data.query: AUTH_FORBIDDEN",
    );
    // No published tool calls it, or any other method a person keeps for themselves, on either
    // credential.
    for (const connected of [agent, await f.connect(owner)]) {
      const published = (await connected.tools()).map((tool) => tool.name);
      const methods = new Set(
        OPERATOR_TOOLS.filter((tool) => published.includes(tool.name)).map((tool) => tool.method),
      );
      for (const method of UI_METHODS_WITHOUT_A_TOOL) expect(methods.has(method), method).toBe(false);
      for (const name of ["query_ui_data", "get_ui_data", "ui.data.query", "add_ui_feedback", "resolve_ui_feedback"])
        expect((await connected.call(name, { viewId: proposed.view.id, revision: 1 })).error?.code, name).toBe(
          "NOT_SUPPORTED",
        );
    }
    // What a ui tool answers holds a spec's bindings as written, never an answer to one.
    const got = JSON.stringify((await agent.call("get_ui_view", { viewId: proposed.view.id })).ok);
    expect(got).not.toMatch(/"(?:rows|record|groups|refreshOn)":/);
    expect(got).not.toContain('"state":"ok"');
  });
});
