/**
 * A person's own agent-designed views over the daemon (#1967): the eight `ui.views.*` methods
 * and `ui.changed` through the real transports and guard, behind the incubating flag `agent-ui`.
 * Who owns a view is decided from the credential and nothing else. Synthetic credentials only.
 */
import { existsSync, mkdtempSync, readdirSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, it, vi } from "vitest";
import { WebSocket } from "ws";
import { sealUiSpec, UI_VIEW_LIMITS } from "@orrery/core";
import {
  DISCOVERY_ADDED_AFTER_2_36,
  NOTIFICATION_METHODS,
  PROTOCOL_VERSION,
  UI_CHANGED,
  UI_EXAMPLE_SPEC,
  UI_MANAGE_METHODS,
  UI_METHOD_GRANTS,
  UI_METHODS,
  UI_PROPOSE_METHODS,
  UI_PROPOSER_GRANTS,
  UI_READ_METHODS,
  UI_VIEW_QUOTAS,
  UI_VIEW_READ_METHODS,
  UI_WRITE_METHODS,
  UiChangedParamsSchema,
  UiViewResultSchema,
  UiViewsDeleteResultSchema,
  UiViewsGetResultSchema,
  UiViewsListResultSchema,
  UiViewsSaveParamsSchema,
  UiViewsSaveResultSchema,
  type UiViewSummary,
} from "@orrery/protocol";
import { InMemoryUiViewJournal, JsonlUiViewJournal, UI_VIEW_JOURNAL_DIR } from "@orrery/store";
import { ControlModel, ReadModel, startDaemon, uiCaller, UiViewService, type UiCaller } from "@orrery/daemon";
import {
  CredentialStore,
  MemoryAuditSink,
  OPERATIONS,
  OwnershipStore,
  PRESETS,
  UI_OWNER_PERMISSIONS,
  UI_PERMISSIONS,
  UI_PROPOSER_PERMISSIONS,
  bindPrincipal,
  orchestratorResolver,
  ownerPresetPermissions,
  type Principal,
} from "../src/auth/index.js";
import { emptyFixture } from "./fixture.js";

type Answer = {
  ok: boolean;
  result?: Record<string, unknown>;
  error?: { code: string; message: string; details?: Record<string, unknown> };
};

const EXAMPLE = UI_EXAMPLE_SPEC as unknown as Record<string, unknown>;
/** The example with another title: a different spec, so a different digest. */
const titled = (title: string) => ({ ...EXAMPLE, title });
const NOTE = {
  spec: { major: 1, minor: 0 },
  title: "A note",
  data: {},
  root: { id: "root", kind: "note", text: "Hi." },
};

/** A verified caller as the method handlers build one: the person, or someone who may only propose. */
const asPerson = (principalId: string): UiCaller => ({ actor: { principalId }, authority: "owner" });
const asProposer = (principalId: string): UiCaller => ({ actor: { principalId }, authority: "proposer" });
/** The public id of the credential a token names: what the daemon records an author with. */
const credentialOf = (token: string) => token.split(".")[1]!;

const closers: (() => Promise<void> | void)[] = [];
afterEach(async () => {
  for (const close of closers.splice(0).reverse()) await close();
  vi.unstubAllEnvs();
});

function tempStore(): string {
  const dir = mkdtempSync(join(tmpdir(), "orrery-ui-views-"));
  closers.push(() => rmSync(dir, { recursive: true, force: true }));
  return dir;
}

interface SetupOptions {
  flag?: boolean;
  readOnly?: boolean;
  /** A store on disk; absent, views are kept in memory. */
  storeDir?: string;
  credentials?: CredentialStore;
  loopback?: boolean;
}

async function setup(options: SetupOptions = {}) {
  // The flag decides what an owner credential is issued with, so it is set before any is.
  vi.stubEnv("ORRERY_EXPERIMENTAL", options.flag === false ? "" : "agent-ui");
  const { orchestrator: orc } = emptyFixture();
  const reads = new ReadModel({ orchestrator: orc });
  const credentials = options.credentials ?? new CredentialStore();
  const audit = new MemoryAuditSink();
  const issue = async (principal: string, permissions: ("ui.read" | "ui.propose" | "ui.manage" | "runs.read")[]) =>
    (await credentials.issue({ principal, permissions, scope: { workflows: "*", runs: "all" } })).token;
  const tokens = {
    owner: (await credentials.issue({ principal: "casey", preset: "owner" })).token,
    // The same person's agent: a second credential of theirs that may read views and propose.
    proposer: await issue("casey", ["ui.read", "ui.propose"]),
    // A second person with every view grant: everything the first may do, over their own views.
    other: await issue("robin", ["ui.read", "ui.propose", "ui.manage"]),
    // Reads views and may not change one.
    reader: await issue("reader", ["ui.read"]),
    viewer: (await credentials.issue({ principal: "viewer", preset: "viewer" })).token,
    client: (await credentials.issue({ principal: "bot", preset: "client" })).token,
  };
  const journal = options.storeDir ? undefined : new InMemoryUiViewJournal();
  const daemon = await startDaemon({
    capabilities: ["runs.read", ...(options.readOnly ? [] : ["runs.control" as const])],
    orreryVersion: "test",
    reads,
    source: orc,
    ...(options.readOnly ? {} : { control: new ControlModel({ orchestrator: orc, reads }) }),
    ...(options.storeDir ? { storeDir: options.storeDir } : { uiViewSource: { journal: journal! } }),
    auth: options.loopback
      ? { mode: "loopback-unauthenticated" }
      : { mode: "token", credentials, ownership: new OwnershipStore(), resolver: orchestratorResolver(orc), audit },
  });
  let open = true;
  const close = async () => {
    if (!open) return;
    open = false;
    await daemon.close();
  };
  closers.push(close);
  const call = async (token: string | undefined, method: string, params: unknown = {}): Promise<Answer> => {
    const response = await fetch(`${daemon.url}/rpc`, {
      method: "POST",
      headers: { "content-type": "application/json", ...(token ? { authorization: `Bearer ${token}` } : {}) },
      body: JSON.stringify({ kind: "request", id: 1, method, params }),
    });
    return (await response.json()) as Answer;
  };
  const good = async (token: string, method: string, params: unknown = {}) => {
    const answer = await call(token, method, params);
    expect(answer.ok, `${method}: ${JSON.stringify(answer.error)}`).toBe(true);
    return answer.result!;
  };
  const methodsOf = async (token: string | undefined) =>
    (await call(token, "hello", { client: "test", protocol: PROTOCOL_VERSION })).result!.methods as string[];
  const save = async (token: string, params: Record<string, unknown>) =>
    UiViewsSaveResultSchema.parse(await good(token, "ui.views.save", params));
  const list = async (token: string, params: Record<string, unknown> = {}) =>
    UiViewsListResultSchema.parse(await good(token, "ui.views.list", params)).views;
  const get = async (token: string, viewId: string, revision?: number) =>
    UiViewsGetResultSchema.parse(await good(token, "ui.views.get", { viewId, ...(revision ? { revision } : {}) }));

  /** A socket for `token`: requests over it, and the `ui.changed` frames a store-wide subscription gets. */
  const connect = async (token: string) => {
    const socket = new WebSocket(daemon.socketUrl!, ["orrery.v1"], { headers: { authorization: `Bearer ${token}` } });
    await new Promise<void>((resolve, reject) => {
      socket.once("open", resolve);
      socket.once("error", reject);
    });
    closers.push(() => socket.close());
    const changed: Record<string, unknown>[] = [];
    const others: string[] = [];
    const waiting = new Map<number, (answer: Answer) => void>();
    let nextId = 0;
    socket.on("message", (bytes: Buffer) => {
      const frame = JSON.parse(bytes.toString("utf8")) as Answer & {
        kind: string;
        id?: number;
        method?: string;
        params?: Record<string, unknown>;
      };
      if (frame.kind === "response" && frame.id !== undefined) waiting.get(frame.id)?.(frame);
      else if (frame.method === UI_CHANGED) changed.push(frame.params!);
      else if (frame.method) others.push(frame.method);
    });
    const request = (method: string, params: unknown = {}) =>
      new Promise<Answer>((resolve) => {
        const id = ++nextId;
        waiting.set(id, resolve);
        socket.send(JSON.stringify({ kind: "request", id, method, params }));
      });
    return { request, changed, others, subscribe: (params: unknown = {}) => request("subscribe", params) };
  };
  return { call, good, methodsOf, save, list, get, connect, tokens, credentials, audit, journal, close };
}

/** Wait for `check` to hold: a notification is authorized and written after the call answers. */
async function eventually(check: () => boolean, what: string): Promise<void> {
  for (let i = 0; i < 200 && !check(); i++) await new Promise((resolve) => setTimeout(resolve, 5));
  expect(check(), what).toBe(true);
}
const settle = () => new Promise((resolve) => setTimeout(resolve, 60));

const refused = (answer: Answer, reason: string) => {
  expect(answer.ok).toBe(false);
  expect(answer.error!.code).toBe("UI_VIEW_INVALID");
  expect(answer.error!.details?.reason).toBe(reason);
  return answer.error!;
};

describe("with the agent-ui flag off", () => {
  it("lists no view method, answers none, and makes no ui-views directory", async () => {
    const storeDir = tempStore();
    const { call, methodsOf, tokens } = await setup({ flag: false, storeDir });
    const methods = await methodsOf(tokens.owner);
    for (const method of UI_METHODS) expect(methods).not.toContain(method);
    for (const method of UI_METHODS) {
      const answer = await call(tokens.owner, method, { viewId: "view_01HZZZZZZZZZZZZZZZZZZZZZZZ", spec: EXAMPLE });
      expect(answer.ok, method).toBe(false);
    }
    // A credential that holds the grants by name meets methods that do not exist.
    expect((await call(tokens.other, "ui.views.list")).error!.code).toBe("PROTOCOL_METHOD");
    expect((await call(tokens.other, "ui.views.save", { spec: EXAMPLE })).error!.code).toBe("PROTOCOL_METHOD");
    expect(existsSync(join(storeDir, UI_VIEW_JOURNAL_DIR))).toBe(false);
    expect(readdirSync(storeDir)).toEqual([]);
  });

  it("issues an owner credential with none of the grants", () => {
    vi.stubEnv("ORRERY_EXPERIMENTAL", "");
    for (const grant of UI_PERMISSIONS) expect(ownerPresetPermissions()).not.toContain(grant);
    vi.stubEnv("ORRERY_EXPERIMENTAL", "agent-ui");
    expect(ownerPresetPermissions()).toEqual(expect.arrayContaining([...UI_PERMISSIONS]));
    for (const name of ["owner", "operator", "viewer", "client"] as const)
      for (const grant of UI_PERMISSIONS) expect(PRESETS[name].permissions).not.toContain(grant);
  });
});

describe("with the flag on, before anything is saved", () => {
  it("lists the methods and still makes no ui-views directory", async () => {
    const storeDir = tempStore();
    const { methodsOf, list, tokens } = await setup({ storeDir });
    expect(await methodsOf(tokens.owner)).toEqual(expect.arrayContaining([...UI_METHODS]));
    expect(await list(tokens.owner)).toEqual([]);
    expect(existsSync(join(storeDir, UI_VIEW_JOURNAL_DIR))).toBe(false);
  });

  it("keeps no views on a daemon that does not authenticate its callers", async () => {
    const { methodsOf } = await setup({ loopback: true });
    const methods = await methodsOf(undefined);
    // A view needs an owner, and nobody here is anybody: the service is not constructed.
    expect(methods).toContain("runs.list");
    for (const method of [...UI_VIEW_READ_METHODS, ...UI_WRITE_METHODS]) expect(methods).not.toContain(method);
  });
});

describe("an owner's views", () => {
  it("saves a spec, reads it back, revises twice, activates, pins, renames and deletes over HTTP", async () => {
    const storeDir = tempStore();
    const { call, good, save, list, get, tokens } = await setup({ storeDir });

    const created = await save(tokens.owner, { spec: EXAMPLE, note: "First cut." });
    expect(created).toMatchObject({ created: true, revision: 1, warnings: [] });
    expect(created.view).toMatchObject({
      title: EXAMPLE.title,
      status: "draft",
      pinned: false,
      currentRevision: 1,
      latestRevision: 1,
      seq: 0,
      latest: { author: { kind: "person", principal: "casey" } },
    });
    const viewId = created.view.id;
    expect(viewId).toMatch(/^view_[0-9A-HJKMNP-TV-Z]{26}$/);
    // A draft says when it goes unless it is kept.
    expect(Date.parse(created.view.expiresAt!) - Date.parse(created.view.updatedAt)).toBe(
      UI_VIEW_QUOTAS.draftDays * 24 * 60 * 60 * 1000,
    );
    expect(existsSync(join(storeDir, UI_VIEW_JOURNAL_DIR, `${viewId}.jsonl`))).toBe(true);

    const first = await get(tokens.owner, viewId);
    expect(first.revision.spec).toEqual(EXAMPLE);
    expect(first.revision).toMatchObject({ number: 1, note: "First cut.", author: { kind: "person" } });
    expect(first.revision.issues).toBeUndefined();
    expect(first.revision.digest).toBe(sealUiSpec(EXAMPLE).digest);
    expect(first.history).toHaveLength(1);

    const second = await save(tokens.owner, { viewId, expectedRevision: 1, spec: titled("Active work, v2") });
    const third = await save(tokens.owner, { viewId, expectedRevision: 2, spec: titled("Active work, v3") });
    expect(second).toMatchObject({ created: false, revision: 2 });
    // A save never moves what the person sees, and never keeps a draft.
    expect(third.view).toMatchObject({ status: "draft", currentRevision: 1, latestRevision: 3, seq: 2 });
    // The view keeps the title it was created with until its owner renames it.
    expect(third.view.title).toBe(EXAMPLE.title);
    expect((await get(tokens.owner, viewId)).revision.number).toBe(1);
    expect((await get(tokens.owner, viewId, 3)).revision.spec).toEqual(titled("Active work, v3"));
    expect((await get(tokens.owner, viewId)).history.map((revision) => revision.number)).toEqual([1, 2, 3]);

    // Activating the first revision changes no number and keeps the draft.
    const kept = UiViewResultSchema.parse(await good(tokens.owner, "ui.views.activate", { viewId, revision: 1 }));
    expect(kept.view).toMatchObject({ status: "kept", currentRevision: 1, latestRevision: 3 });
    expect(kept.view.expiresAt).toBeUndefined();
    refused(await call(tokens.owner, "ui.views.activate", { viewId, revision: 1 }), "unchanged");
    const moved = UiViewResultSchema.parse(await good(tokens.owner, "ui.views.activate", { viewId, revision: 3 }));
    expect(moved.view.currentRevision).toBe(3);
    refused(await call(tokens.owner, "ui.views.activate", { viewId, revision: 9 }), "revision-missing");
    refused(await call(tokens.owner, "ui.views.get", { viewId, revision: 9 }), "revision-missing");

    expect(UiViewResultSchema.parse(await good(tokens.owner, "ui.views.pin", { viewId })).view.pinned).toBe(true);
    refused(await call(tokens.owner, "ui.views.pin", { viewId }), "unchanged");
    expect(await list(tokens.owner, { pinned: true })).toHaveLength(1);
    expect(await list(tokens.owner, { status: "draft" })).toHaveLength(0);
    expect(UiViewResultSchema.parse(await good(tokens.owner, "ui.views.unpin", { viewId })).view.pinned).toBe(false);

    const renamed = UiViewResultSchema.parse(
      await good(tokens.owner, "ui.views.rename", { viewId, title: "What is running" }),
    );
    expect(renamed.view.title).toBe("What is running");
    refused(await call(tokens.owner, "ui.views.rename", { viewId, title: "What is running" }), "unchanged");

    const file = join(storeDir, UI_VIEW_JOURNAL_DIR, `${viewId}.jsonl`);
    expect(readFileSync(file, "utf8")).toContain("What is running");
    const deleted = UiViewsDeleteResultSchema.parse(await good(tokens.owner, "ui.views.delete", { viewId }));
    expect(deleted).toMatchObject({ viewId, remains: ["backups", "exported-copies"] });
    expect(deleted.purged).toBeGreaterThan(0);
    expect(await list(tokens.owner)).toEqual([]);
    // Deleted answers as never there, and its text is gone from the store.
    refused(await call(tokens.owner, "ui.views.get", { viewId }), "missing");
    refused(await call(tokens.owner, "ui.views.delete", { viewId }), "missing");
    const left = readFileSync(file, "utf8");
    for (const text of ["What is running", "Active work", "First cut.", "runs.list"]) expect(left).not.toContain(text);
  });

  it("does the same over the socket", async () => {
    const { connect, tokens } = await setup();
    const { request } = await connect(tokens.owner);
    const created = await request("ui.views.save", { spec: NOTE });
    expect(created.ok, JSON.stringify(created.error)).toBe(true);
    const viewId = UiViewsSaveResultSchema.parse(created.result).view.id;
    expect((await request("ui.views.save", { viewId, expectedRevision: 1, spec: EXAMPLE })).ok).toBe(true);
    expect((await request("ui.views.save", { viewId, expectedRevision: 2, spec: titled("Third") })).ok).toBe(true);
    const got = UiViewsGetResultSchema.parse((await request("ui.views.get", { viewId })).result);
    expect(got.revision.spec).toEqual(NOTE);
    expect(got.view).toMatchObject({ currentRevision: 1, latestRevision: 3, status: "draft" });
    expect((await request("ui.views.activate", { viewId, revision: 1 })).ok).toBe(true);
    expect((await request("ui.views.pin", { viewId })).ok).toBe(true);
    expect((await request("ui.views.rename", { viewId, title: "Notes" })).ok).toBe(true);
    const listed = UiViewsListResultSchema.parse((await request("ui.views.list")).result);
    expect(listed.views).toMatchObject([{ id: viewId, title: "Notes", pinned: true, status: "kept" }]);
    expect(listed.quotas).toEqual({ views: 100, drafts: 20, revisions: 50, draftDays: 14 });
    expect((await request("ui.views.delete", { viewId })).ok).toBe(true);
    expect(UiViewsListResultSchema.parse((await request("ui.views.list")).result).views).toEqual([]);
  });

  it("refuses a stale expectedRevision and says where the view is", async () => {
    const { call, save, get, tokens } = await setup();
    const viewId = (await save(tokens.owner, { spec: EXAMPLE })).view.id;
    await save(tokens.owner, { viewId, expectedRevision: 1, spec: titled("Second") });
    for (const expectedRevision of [1, 3, 40]) {
      const error = refused(
        await call(tokens.owner, "ui.views.save", { viewId, expectedRevision, spec: titled("Late") }),
        "revision-stale",
      );
      expect(error.details).toMatchObject({ viewId, latestRevision: 2, currentRevision: 1 });
    }
    expect((await get(tokens.owner, viewId)).view.latestRevision).toBe(2);
    // The same spec again is nothing to save.
    refused(
      await call(tokens.owner, "ui.views.save", { viewId, expectedRevision: 2, spec: titled("Second") }),
      "unchanged",
    );
    // A view and the revision it follows are named together or not at all.
    for (const params of [
      { viewId, spec: EXAMPLE },
      { expectedRevision: 1, spec: EXAMPLE },
    ])
      expect((await call(tokens.owner, "ui.views.save", params)).error!.code).toBe("PROTOCOL_MESSAGE");
  });

  it("refuses a spec that does not validate with the validator's issues, and writes nothing", async () => {
    const storeDir = tempStore();
    const { call, save, get, list, tokens } = await setup({ storeDir });
    const bad = { ...EXAMPLE, root: { id: "root", kind: "button", onClick: "fetch('https://example.invalid')" } };
    const error = refused(await call(tokens.owner, "ui.views.save", { spec: bad }), "spec");
    const issues = error.details!.issues as { path: string; code: string; message: string }[];
    expect(issues.map((issue) => issue.code)).toContain("unknown-kind");
    expect(error.message).toContain("does not validate");
    expect(await list(tokens.owner)).toEqual([]);
    expect(existsSync(join(storeDir, UI_VIEW_JOURNAL_DIR))).toBe(false);

    const viewId = (await save(tokens.owner, { spec: EXAMPLE })).view.id;
    const before = readFileSync(join(storeDir, UI_VIEW_JOURNAL_DIR, `${viewId}.jsonl`), "utf8");
    for (const spec of [bad, null, "{}", { ...EXAMPLE, title: "x".repeat(81) }, { ...EXAMPLE, style: "color:red" }])
      refused(await call(tokens.owner, "ui.views.save", { viewId, expectedRevision: 1, spec }), "spec");
    expect(readFileSync(join(storeDir, UI_VIEW_JOURNAL_DIR, `${viewId}.jsonl`), "utf8")).toBe(before);
    expect((await get(tokens.owner, viewId)).view.latestRevision).toBe(1);
    // A title or a note that breaks the text rules never reaches the journal either.
    for (const title of ["", " padded ", "two\nlines", "bidi ‮ override", "x".repeat(81)])
      expect((await call(tokens.owner, "ui.views.rename", { viewId, title })).error!.code).toBe("PROTOCOL_MESSAGE");
    expect(
      (await call(tokens.owner, "ui.views.save", { viewId, expectedRevision: 1, spec: NOTE, note: "a​b" })).error!.code,
    ).toBe("PROTOCOL_MESSAGE");
    expect(readFileSync(join(storeDir, UI_VIEW_JOURNAL_DIR, `${viewId}.jsonl`), "utf8")).toBe(before);
  });

  it("records a save as the person's only with owner authority, and nothing in the request says otherwise", async () => {
    const { call, save, get, list, good, tokens } = await setup();
    // The person's own view, kept, then a proposal from their agent's credential.
    const viewId = (await save(tokens.owner, { spec: EXAMPLE })).view.id;
    await good(tokens.owner, "ui.views.activate", { viewId, revision: 1 });
    const proposed = await save(tokens.proposer, {
      viewId,
      expectedRevision: 1,
      spec: titled("Proposed"),
      note: "Adds a column.",
    });
    expect(proposed.view).toMatchObject({ status: "kept", currentRevision: 1, latestRevision: 2 });
    // The author is what the daemon verified: the grants and the credential the call came through.
    expect(proposed.view.latest.author).toEqual({
      kind: "agent",
      principal: "casey",
      credentialId: credentialOf(tokens.proposer),
      // From 2.144 the route the daemon verified is recorded too (#1973).
      via: { route: "credential" },
    });
    const current = await get(tokens.owner, viewId);
    expect(current.revision).toMatchObject({
      number: 1,
      author: { kind: "person", principal: "casey", credentialId: credentialOf(tokens.owner) },
    });
    expect(current.history[1]).toMatchObject({ number: 2, author: { kind: "agent" }, note: "Adds a column." });

    // A view a proposer created is a draft of the person's, and stays one until they keep it.
    const draft = await save(tokens.proposer, { spec: NOTE });
    expect(draft.view).toMatchObject({ status: "draft", currentRevision: 1 });
    expect(draft.view.latest.author).toMatchObject({ kind: "agent", principal: "casey" });
    expect((await list(tokens.owner, { status: "draft" })).map((view) => view.id)).toEqual([draft.view.id]);

    // No field names an author, a surface, a route or an authority: the params refuse each, for
    // the proposer and for the owner alike, and nothing is written.
    const claims = [
      { surface: "tool" },
      { surface: "person" },
      { author: { kind: "person", principal: "casey" } },
      { authority: "owner" },
      { via: { route: "coordinator", threadId: "thr_1" } },
      { credentialId: credentialOf(tokens.owner) },
      { owner: "robin" },
    ];
    for (const extra of claims) {
      expect(UiViewsSaveParamsSchema.safeParse({ spec: NOTE, ...extra }).success).toBe(false);
      for (const token of [tokens.proposer, tokens.owner]) {
        const answer = await call(token, "ui.views.save", { spec: titled("Claimed"), ...extra });
        expect(answer.error!.code, JSON.stringify(extra)).toBe("PROTOCOL_MESSAGE");
      }
    }
    expect((await list(tokens.owner)).map((view) => view.title)).not.toContain("Claimed");
    // The owner's own save after an agent's is the person's again.
    const mine = await save(tokens.owner, { viewId, expectedRevision: 2, spec: titled("Mine") });
    expect(mine.view.latest.author).toMatchObject({ kind: "person", credentialId: credentialOf(tokens.owner) });
  });

  it("refuses a proposer every decision at the guard: it can save and can keep nothing", async () => {
    const { call, save, get, good, methodsOf, tokens, audit } = await setup();
    // What a proposer is told it may call: the reads and the save, and not one decision.
    const methods = await methodsOf(tokens.proposer);
    expect(methods).toEqual(expect.arrayContaining([...UI_METHOD_GRANTS["ui.read"], ...UI_PROPOSE_METHODS]));
    for (const method of [...UI_MANAGE_METHODS, ...UI_METHOD_GRANTS["ui.data.read"]])
      expect(methods).not.toContain(method);

    const viewId = (await save(tokens.owner, { spec: EXAMPLE })).view.id;
    await good(tokens.owner, "ui.views.activate", { viewId, revision: 1 });
    await save(tokens.proposer, { viewId, expectedRevision: 1, spec: titled("Proposed") });
    const own = (await save(tokens.proposer, { spec: NOTE })).view.id;
    const before = await get(tokens.owner, viewId);

    // Its own proposal, the person's view, its own draft, a view that never existed: one answer.
    const never = "view_01HZZZZZZZZZZZZZZZZZZZZZZZ";
    const decisions: [string, (id: string) => Record<string, unknown>][] = [
      ["ui.views.activate", (id) => ({ viewId: id, revision: 2 })],
      ["ui.views.pin", (id) => ({ viewId: id })],
      ["ui.views.unpin", (id) => ({ viewId: id })],
      ["ui.views.rename", (id) => ({ viewId: id, title: "Mine now" })],
      ["ui.views.delete", (id) => ({ viewId: id })],
    ];
    // Every decision about a view; a person's comments are tested with the feedback methods.
    expect(decisions.map(([method]) => method)).toEqual(
      UI_MANAGE_METHODS.filter((method) => method.startsWith("ui.views.")),
    );
    for (const [method, params] of decisions)
      for (const id of [viewId, own, never]) {
        const from = audit.records.length;
        const answer = await call(tokens.proposer, method, params(id));
        expect(answer.error, `${method} ${id}`).toMatchObject({ code: "AUTH_FORBIDDEN" });
        expect(JSON.stringify(answer.error)).not.toContain(id);
        expect(audit.records.slice(from).find((record) => record.event === "authz.denied")).toMatchObject({
          operation: method,
          outcome: "denied",
          reason: "missing-permission:ui.manage",
          actor: { principal: "casey", credential: credentialOf(tokens.proposer) },
        });
      }
    // Nothing moved: the person still sees revision 1, unpinned, under its own title.
    const after = await get(tokens.owner, viewId);
    expect(after.view).toEqual(before.view);
    expect(after.view).toMatchObject({ currentRevision: 1, latestRevision: 2, pinned: false, title: EXAMPLE.title });
    expect((await get(tokens.owner, own)).view).toMatchObject({ status: "draft", pinned: false });

    // The grants are the table the guard reads, and a proposer's are the two the protocol names.
    expect(UI_PROPOSER_PERMISSIONS).toEqual([...UI_PROPOSER_GRANTS]);
    expect(UI_OWNER_PERMISSIONS).toEqual(["ui.manage", "ui.data.read"]);
    for (const [grant, granted] of Object.entries(UI_METHOD_GRANTS))
      for (const method of granted) expect(OPERATIONS[method]!.permission, method).toBe(grant);
  });

  it("refuses again in the service: no decision is written without owner authority, whatever the grants", async () => {
    const journal = new InMemoryUiViewJournal();
    const views = new UiViewService({ journal });
    const viewId = (await views.save({ spec: EXAMPLE }, asPerson("casey"))).view.id;
    await views.save({ viewId, expectedRevision: 1, spec: titled("Proposed") }, asProposer("casey"));
    const seq = (await views.get({ viewId }, { principalId: "casey" })).view.seq;
    const proposer = asProposer("casey");
    for (const attempt of [
      () => views.activate({ viewId, revision: 2 }, proposer),
      () => views.pin({ viewId }, proposer),
      () => views.unpin({ viewId }, proposer),
      () => views.rename({ viewId, title: "Mine now" }, proposer),
      () => views.delete({ viewId }, proposer),
    ])
      await expect(attempt()).rejects.toMatchObject({ code: "AUTH_FORBIDDEN" });
    expect((await views.get({ viewId }, { principalId: "casey" })).view).toMatchObject({ seq, currentRevision: 1 });
    expect((await journal.read(viewId)).map((event) => event.author.kind)).toEqual(["person", "agent"]);

    // The caller is read from the guard's binding. The coordinator's gateway is never the person,
    // even for a principal that holds every grant; a person's own transport with `ui.manage` is.
    const all: Principal = {
      id: "casey",
      kind: "credential",
      credentialId: "cred_owner001",
      permissions: new Set(UI_PERMISSIONS),
      scope: { workflows: "*", runs: "all" },
    };
    const bound = (principal: Principal, transport: "http" | "socket" | "coordinator") =>
      uiCaller(bindPrincipal({ orreryVersion: "test", capabilities: [] }, principal, { transport }));
    expect(bound(all, "http")).toEqual({
      actor: { principalId: "casey", credentialId: "cred_owner001" },
      authority: "owner",
    });
    expect(bound(all, "socket").authority).toBe("owner");
    expect(bound(all, "coordinator").authority).toBe("proposer");
    expect(bound({ ...all, permissions: new Set(UI_PROPOSER_PERMISSIONS) }, "http").authority).toBe("proposer");
    // An invocation the guard never bound is nobody.
    expect(() => uiCaller({} as never)).toThrow(expect.objectContaining({ code: "AUTH_REQUIRED" }));
  });

  it("answers a stored spec this daemon no longer accepts with its issues", async () => {
    const journal = new InMemoryUiViewJournal();
    const views = new UiViewService({ journal });
    const actor = { principalId: "casey" };
    const viewId = (await views.save({ spec: EXAMPLE }, asPerson("casey"))).view.id;
    // A revision as a build with a newer catalog would have written it: sealed, not valid here.
    const newer = { ...EXAMPLE, root: { id: "root", kind: "heatmap", data: "runs" } };
    await journal.append(viewId, {
      type: "view.revised",
      author: { kind: "person", principal: "casey" },
      payload: { number: 2, ...sealUiSpec(newer) },
    });
    const reopened = new UiViewService({ journal });
    const got = UiViewsGetResultSchema.parse(await reopened.get({ viewId, revision: 2 }, actor));
    expect(got.revision.spec).toEqual(newer);
    expect(got.revision.issues!.map((issue) => issue.code)).toContain("unknown-kind");
    expect((await reopened.get({ viewId }, actor)).revision.issues).toBeUndefined();

    // What acts on a spec as the caller is handed one only when it validates here, and only theirs.
    const usable = await reopened.validated({ viewId, revision: 1 }, actor);
    expect(usable).toMatchObject({ viewId, revision: 1, digest: sealUiSpec(EXAMPLE).digest });
    expect(usable.spec).toEqual(EXAMPLE);
    await expect(reopened.validated({ viewId, revision: 2 }, actor)).rejects.toMatchObject({
      code: "UI_VIEW_INVALID",
      details: { reason: "spec" },
    });
    await expect(reopened.validated({ viewId, revision: 3 }, actor)).rejects.toMatchObject({
      details: { reason: "revision-missing" },
    });
    await expect(reopened.validated({ viewId, revision: 1 }, { principalId: "robin" })).rejects.toMatchObject({
      details: { reason: "missing", viewId },
    });
    await expect(reopened.validated({ viewId, revision: 1 }, undefined)).rejects.toMatchObject({
      code: "NOT_SUPPORTED",
    });
  });
});

describe("ownership", () => {
  it("is the credential's principal: a second person cannot list, read, change or detect a view", async () => {
    const { call, save, list, get, tokens } = await setup();
    const viewId = (await save(tokens.owner, { spec: EXAMPLE })).view.id;
    const never = "view_01HZZZZZZZZZZZZZZZZZZZZZZZ";

    expect(await list(tokens.other)).toEqual([]);
    const attempts: [string, (id: string) => Record<string, unknown>][] = [
      ["ui.views.get", (id) => ({ viewId: id })],
      ["ui.views.get", (id) => ({ viewId: id, revision: 1 })],
      ["ui.views.save", (id) => ({ viewId: id, expectedRevision: 1, spec: NOTE })],
      ["ui.views.save", (id) => ({ viewId: id, expectedRevision: 7, spec: NOTE })],
      ["ui.views.activate", (id) => ({ viewId: id, revision: 1 })],
      ["ui.views.pin", (id) => ({ viewId: id })],
      ["ui.views.unpin", (id) => ({ viewId: id })],
      ["ui.views.rename", (id) => ({ viewId: id, title: "Mine now" })],
      ["ui.views.delete", (id) => ({ viewId: id })],
    ];
    for (const [method, params] of attempts) {
      const theirs = await call(tokens.other, method, params(viewId));
      const nobodys = await call(tokens.other, method, params(never));
      refused(theirs, "missing");
      // The same answer as for a view that never existed, apart from the id the caller sent.
      expect(JSON.stringify(theirs.error).replaceAll(viewId, never), method).toBe(JSON.stringify(nobodys.error));
      expect(theirs.error!.details).toEqual({ reason: "missing", viewId });
    }
    // Nothing the second person tried changed it.
    expect((await get(tokens.owner, viewId)).view).toMatchObject({
      title: EXAMPLE.title,
      status: "draft",
      pinned: false,
      latestRevision: 1,
      seq: 0,
    });

    // Their own view is theirs alone, and the first person cannot see it either.
    const theirs = await save(tokens.other, { spec: NOTE });
    expect(theirs.view.latest.author).toEqual({
      kind: "person",
      principal: "robin",
      credentialId: credentialOf(tokens.other),
    });
    expect((await list(tokens.other)).map((view) => view.id)).toEqual([theirs.view.id]);
    expect((await list(tokens.owner)).map((view) => view.id)).toEqual([viewId]);
    refused(await call(tokens.owner, "ui.views.get", { viewId: theirs.view.id }), "missing");
  });

  it("takes no owner from the params of any method", async () => {
    const { call, tokens } = await setup();
    for (const method of [...UI_VIEW_READ_METHODS, ...UI_WRITE_METHODS]) {
      for (const extra of [{ owner: "robin" }, { principal: "robin" }, { principalId: "robin" }]) {
        const answer = await call(tokens.owner, method, { spec: NOTE, ...extra });
        expect(answer.error!.code, method).toBe("PROTOCOL_MESSAGE");
      }
    }
  });

  it("refuses every write without its grant, audits each denial, and lets ui.read read", async () => {
    const { call, save, list, methodsOf, tokens, audit } = await setup();
    const viewId = (await save(tokens.owner, { spec: EXAMPLE })).view.id;
    const methods = await methodsOf(tokens.reader);
    expect(methods).toEqual(expect.arrayContaining([...UI_METHOD_GRANTS["ui.read"]]));
    for (const method of [...UI_WRITE_METHODS, ...UI_METHOD_GRANTS["ui.data.read"]])
      expect(methods).not.toContain(method);
    expect(await list(tokens.reader)).toEqual([]);

    for (const method of UI_WRITE_METHODS) {
      const before = audit.records.length;
      const answer = await call(tokens.reader, method, { viewId, revision: 1, title: "x", spec: NOTE });
      expect(answer.error!.code, method).toBe("AUTH_FORBIDDEN");
      const denial = audit.records.slice(before).find((record) => record.event === "authz.denied");
      expect(denial, method).toMatchObject({
        operation: method,
        outcome: "denied",
        reason: `missing-permission:${method === "ui.views.save" ? "ui.propose" : "ui.manage"}`,
        actor: { principal: "reader" },
      });
    }
    // No bounded preset reaches a view at all.
    for (const token of [tokens.viewer, tokens.client])
      for (const method of [...UI_VIEW_READ_METHODS, ...UI_WRITE_METHODS])
        expect((await call(token, method, { viewId })).error!.code, method).toBe("AUTH_FORBIDDEN");
  });

  it("audits every write as a mutation, naming the view and never its content", async () => {
    const { save, good, tokens, audit } = await setup();
    const viewId = (await save(tokens.owner, { spec: EXAMPLE, note: "A private note." })).view.id;
    await save(tokens.owner, { viewId, expectedRevision: 1, spec: titled("Second") });
    await good(tokens.owner, "ui.views.activate", { viewId, revision: 2 });
    await good(tokens.owner, "ui.views.pin", { viewId });
    await good(tokens.owner, "ui.views.unpin", { viewId });
    await good(tokens.owner, "ui.views.rename", { viewId, title: "Renamed" });
    await good(tokens.owner, "ui.views.delete", { viewId });
    const operations = audit.records.filter((record) => record.event === "operation");
    expect(operations.map((record) => record.operation)).toEqual([
      "ui.views.save",
      "ui.views.save",
      "ui.views.activate",
      "ui.views.pin",
      "ui.views.unpin",
      "ui.views.rename",
      "ui.views.delete",
    ]);
    for (const record of operations.slice(1)) expect(record.target).toMatchObject({ viewId });
    const log = JSON.stringify(audit.records);
    for (const text of ["A private note.", "Renamed", "Second", "runs.list"]) expect(log).not.toContain(text);
    for (const method of UI_PROPOSE_METHODS)
      expect(OPERATIONS[method], method).toEqual({ permission: "ui.propose", resource: "none", audit: "mutation" });
    for (const method of UI_MANAGE_METHODS)
      expect(OPERATIONS[method], method).toEqual({ permission: "ui.manage", resource: "none", audit: "mutation" });
    for (const method of UI_VIEW_READ_METHODS)
      expect(OPERATIONS[method], method).toEqual({ permission: "ui.read", resource: "none" });
    for (const method of UI_METHODS) expect(DISCOVERY_ADDED_AFTER_2_36, method).toContain(method);
  });
});

describe("a restart", () => {
  it("keeps the views, their current revision and their pins", async () => {
    const storeDir = tempStore();
    const credentials = new CredentialStore();
    const first = await setup({ storeDir, credentials });
    const pinned = (await first.save(first.tokens.owner, { spec: EXAMPLE })).view.id;
    await first.save(first.tokens.owner, { viewId: pinned, expectedRevision: 1, spec: titled("Second") });
    await first.save(first.tokens.owner, { viewId: pinned, expectedRevision: 2, spec: titled("Third") });
    await first.good(first.tokens.owner, "ui.views.activate", { viewId: pinned, revision: 2 });
    await first.good(first.tokens.owner, "ui.views.pin", { viewId: pinned });
    const draft = (await first.save(first.tokens.proposer, { spec: NOTE })).view.id;
    const gone = (await first.save(first.tokens.owner, { spec: titled("Gone") })).view.id;
    await first.good(first.tokens.owner, "ui.views.delete", { viewId: gone });
    const theirs = (await first.save(first.tokens.other, { spec: NOTE })).view.id;
    const before = await first.list(first.tokens.owner);
    await first.close();

    const second = await setup({ storeDir, credentials });
    const after = await second.list(first.tokens.owner);
    expect(after).toEqual(before);
    const byId = new Map(after.map((view): [string, UiViewSummary] => [view.id, view]));
    expect(byId.get(pinned)).toMatchObject({ status: "kept", pinned: true, currentRevision: 2, latestRevision: 3 });
    expect(byId.get(draft)).toMatchObject({ status: "draft", latest: { author: { kind: "agent" } } });
    expect(byId.has(gone)).toBe(false);
    expect(byId.has(theirs)).toBe(false);
    expect((await second.get(first.tokens.owner, pinned)).revision.spec).toEqual(titled("Second"));
    expect((await second.list(first.tokens.other)).map((view) => view.id)).toEqual([theirs]);
    // And the journal goes on from where it was.
    const next = await second.save(first.tokens.owner, { viewId: pinned, expectedRevision: 3, spec: titled("Fourth") });
    expect(next.view).toMatchObject({ currentRevision: 2, latestRevision: 4 });
  });

  it("is read, and never written, by a read-only daemon over the same store", async () => {
    const storeDir = tempStore();
    const credentials = new CredentialStore();
    const writer = await setup({ storeDir, credentials });
    const viewId = (await writer.save(writer.tokens.owner, { spec: EXAMPLE })).view.id;
    const reader = await setup({ storeDir, credentials, readOnly: true });
    const methods = await reader.methodsOf(writer.tokens.owner);
    expect(methods).toEqual(expect.arrayContaining([...UI_READ_METHODS]));
    for (const method of UI_WRITE_METHODS) expect(methods).not.toContain(method);
    expect((await reader.list(writer.tokens.owner)).map((view) => view.id)).toEqual([viewId]);
    expect((await reader.get(writer.tokens.owner, viewId)).revision.spec).toEqual(EXAMPLE);
    const before = readFileSync(join(storeDir, UI_VIEW_JOURNAL_DIR, `${viewId}.jsonl`), "utf8");
    for (const method of UI_WRITE_METHODS) {
      const answer = await reader.call(writer.tokens.owner, method, { viewId, revision: 1, title: "x", spec: NOTE });
      expect(answer.error!.code, method).toBe("PROTOCOL_METHOD");
    }
    expect(readFileSync(join(storeDir, UI_VIEW_JOURNAL_DIR, `${viewId}.jsonl`), "utf8")).toBe(before);
  });
});

describe("ui.changed", () => {
  it("reaches the owner's subscription and nobody else's, naming the view and its sequence only", async () => {
    const { connect, save, good, tokens } = await setup();
    const owner = await connect(tokens.owner);
    const other = await connect(tokens.other);
    const reader = await connect(tokens.reader);
    const viewer = await connect(tokens.viewer);
    for (const socket of [owner, other, reader, viewer]) expect((await socket.subscribe()).ok).toBe(true);

    const created = await save(tokens.owner, { spec: EXAMPLE, note: "A private note." });
    const viewId = created.view.id;
    await eventually(() => owner.changed.length === 1, "the save's ui.changed");
    await save(tokens.proposer, { viewId, expectedRevision: 1, spec: titled("Second") });
    await good(tokens.owner, "ui.views.activate", { viewId, revision: 2 });
    await good(tokens.owner, "ui.views.pin", { viewId });
    await good(tokens.owner, "ui.views.rename", { viewId, title: "Renamed" });
    await good(tokens.owner, "ui.views.delete", { viewId });
    await eventually(() => owner.changed.length === 6, "one ui.changed for each change");

    expect(owner.changed.map((params) => params.seq)).toEqual([0, 1, 2, 3, 4, 5]);
    for (const params of owner.changed) {
      expect(UiChangedParamsSchema.parse(params)).toMatchObject({ viewId });
      // The view, where its journal is and when: no title, spec, note, owner or author.
      expect(Object.keys(params).sort()).toEqual(["at", "seq", "subscriptionId", "viewId"]);
      expect(String(params.subscriptionId)).toMatch(/^sub-\d+$/);
    }
    // The summary's `seq` is what the frame names.
    expect(created.view.seq).toBe(owner.changed[0]!.seq);

    // The second person's own change reaches them and not the first.
    const theirs = await save(tokens.other, { spec: NOTE });
    await eventually(() => other.changed.length === 1, "the other owner's ui.changed");
    expect(other.changed[0]).toMatchObject({ viewId: theirs.view.id, seq: 0 });
    await settle();
    expect(owner.changed).toHaveLength(6);
    expect(other.changed).toHaveLength(1);
    // Holding ui.read is not owning the view; holding neither is nothing at all.
    expect(reader.changed).toEqual([]);
    expect(viewer.changed).toEqual([]);
  });

  it("is store-wide only, and can be asked for by name", async () => {
    const { connect, save, tokens } = await setup();
    expect(NOTIFICATION_METHODS).toContain(UI_CHANGED);
    const named = await connect(tokens.owner);
    const silent = await connect(tokens.owner);
    expect((await named.subscribe({ methods: [UI_CHANGED] })).ok).toBe(true);
    expect((await silent.subscribe({ methods: ["run.changed"] })).ok).toBe(true);
    await save(tokens.owner, { spec: EXAMPLE });
    await eventually(() => named.changed.length === 1, "ui.changed by name");
    await settle();
    expect(silent.changed).toEqual([]);
    expect(named.others).toEqual([]);
  });
});

describe("quotas and drafts", () => {
  const actor = { principalId: "casey" };
  const other = { principalId: "robin" };
  const person = asPerson("casey");
  const otherPerson = asPerson("robin");
  const numbered = (n: number) => titled(`View ${n} of many`);

  it("holds an owner to the views and drafts a person keeps, each owner apart", async () => {
    const views = new UiViewService({ journal: new InMemoryUiViewJournal(), quotas: { views: 4, drafts: 2 } });
    const first = (await views.save({ spec: numbered(1) }, person)).view.id;
    const second = (await views.save({ spec: numbered(2) }, person)).view.id;
    await expect(views.save({ spec: numbered(3) }, person)).rejects.toMatchObject({
      code: "UI_VIEW_INVALID",
      details: { reason: "quota", quota: "drafts", limit: 2 },
    });
    // Another owner's drafts are not counted against this one, nor this one's against them.
    await views.save({ spec: numbered(1) }, otherPerson);
    await views.save({ spec: numbered(2) }, otherPerson);
    // Keeping a draft makes room for another.
    await views.pin({ viewId: first }, person);
    await views.activate({ viewId: second, revision: 1 }, person);
    await views.save({ spec: numbered(3) }, person);
    await views.save({ spec: numbered(4) }, person);
    await expect(views.save({ spec: numbered(5) }, person)).rejects.toMatchObject({
      details: { reason: "quota", quota: "views", limit: 4 },
    });
    // A revision of a view the owner already has is not a new view.
    await views.save({ viewId: first, expectedRevision: 1, spec: numbered(9) }, person);
    await views.delete({ viewId: first }, person);
    // Room for one more view, and still two drafts: the drafts bound answers first.
    await expect(views.save({ spec: numbered(5) }, person)).rejects.toMatchObject({
      details: { reason: "quota", quota: "drafts" },
    });
    await views.pin({ viewId: (await views.list({ status: "draft" }, actor)).views[0]!.id }, person);
    await views.save({ spec: numbered(5) }, person);
    expect((await views.list({}, actor)).views).toHaveLength(4);
    expect((await views.list({}, other)).views).toHaveLength(2);
    expect(UI_VIEW_QUOTAS).toMatchObject({ views: 100, drafts: 20, revisions: 50, draftDays: 14 });
  });

  it("keeps the newest revisions of a view, with the current one, and empties the rest", async () => {
    const journal = new InMemoryUiViewJournal();
    const views = new UiViewService({ journal });
    const viewId = (await views.save({ spec: numbered(1) }, person)).view.id;
    const total = UI_VIEW_LIMITS.revisions + 3;
    for (let n = 2; n <= total; n++)
      await views.save({ viewId, expectedRevision: n - 1, spec: numbered(n) }, asProposer("casey"));
    const got = await views.get({ viewId }, actor);
    expect(got.view).toMatchObject({ currentRevision: 1, latestRevision: total });
    expect(got.history).toHaveLength(UI_VIEW_LIMITS.revisions);
    // Revision 1 is current, so it stays; the oldest of the others went.
    expect(got.history.map((revision) => revision.number).slice(0, 3)).toEqual([1, 5, 6]);
    await expect(views.get({ viewId, revision: 2 }, actor)).rejects.toMatchObject({
      details: { reason: "revision-missing" },
    });
    // The journal no longer carries a dropped revision's spec.
    const log = JSON.stringify(await journal.read(viewId));
    expect(log).not.toContain("View 2 of many");
    expect(log).toContain("View 5 of many");
  });

  it("removes a draft nobody kept 14 days after it last changed, and never a kept view", async () => {
    let now = Date.parse("2026-01-01T00:00:00.000Z");
    const clock = { now: () => now, isoNow: () => new Date(now).toISOString() };
    const journal = new InMemoryUiViewJournal({ clock });
    const views = new UiViewService({ journal, now: () => new Date(now) });
    const changes: string[] = [];
    views.onChange((change) => changes.push(`${change.owner}:${change.viewId}:${change.seq}`));
    const day = 24 * 60 * 60 * 1000;

    const stale = (await views.save({ spec: numbered(1), note: "Forgotten." }, person)).view;
    const kept = (await views.save({ spec: numbered(2) }, person)).view.id;
    await views.pin({ viewId: kept }, person);
    expect(stale.expiresAt).toBe("2026-01-15T00:00:00.000Z");
    now += 10 * day;
    // Touched on day 10: its fortnight starts again.
    const touched = (await views.save({ spec: numbered(3) }, person)).view.id;
    await views.save({ viewId: touched, expectedRevision: 1, spec: numbered(4) }, person);
    now += 4 * day - 1;
    expect(await views.sweep()).toBe(0);
    now += 1;
    changes.length = 0;
    expect(await views.sweep()).toBe(1);
    expect(changes).toEqual([`casey:${stale.id}:1`]);
    expect((await views.list({}, actor)).views.map((view) => view.id).sort()).toEqual([kept, touched].sort());
    await expect(views.get({ viewId: stale.id }, actor)).rejects.toMatchObject({ details: { reason: "missing" } });
    // Removed by the daemon, said so in the journal, and its text emptied.
    const events = await journal.read(stale.id);
    expect(events.at(-1)).toMatchObject({
      type: "view.deleted",
      author: { kind: "system" },
      payload: { reason: "expired" },
    });
    expect(JSON.stringify(events)).not.toContain("Forgotten.");
    now += 400 * day;
    expect(await views.sweep()).toBe(1);
    expect((await views.list({}, actor)).views.map((view) => view.id)).toEqual([kept]);

    // A service that may not write removes nothing, and refuses a write it is handed.
    const draft = (await views.save({ spec: numbered(5) }, person)).view.id;
    now += 400 * day;
    const readOnly = new UiViewService({ journal, now: () => new Date(now), readOnly: true });
    expect(await readOnly.sweep()).toBe(0);
    expect((await readOnly.list({}, actor)).views.map((view) => view.id).sort()).toEqual([draft, kept].sort());
    await expect(readOnly.save({ spec: numbered(6) }, person)).rejects.toMatchObject({ code: "NOT_SUPPORTED" });
    await expect(readOnly.delete({ viewId: draft }, person)).rejects.toMatchObject({ code: "NOT_SUPPORTED" });
  });

  it("finishes a delete that stopped before its purge, and skips a journal that does not replay", async () => {
    const storeDir = tempStore();
    const journal = new JsonlUiViewJournal(storeDir);
    const views = new UiViewService({ journal });
    const viewId = (await views.save({ spec: numbered(1) }, person)).view.id;
    const fine = (await views.save({ spec: numbered(2) }, person)).view.id;
    // Deleted, and the process stopped before the purge.
    await journal.append(viewId, { type: "view.deleted", author: { kind: "person", principal: "casey" }, payload: {} });
    expect(readFileSync(join(storeDir, UI_VIEW_JOURNAL_DIR, `${viewId}.jsonl`), "utf8")).toContain("View 1 of many");
    const warnings: string[] = [];
    const reopened = new UiViewService({ journal, logger: { warn: (message) => warnings.push(message) } });
    expect((await reopened.list({}, actor)).views.map((view) => view.id)).toEqual([fine]);
    expect(readFileSync(join(storeDir, UI_VIEW_JOURNAL_DIR, `${viewId}.jsonl`), "utf8")).not.toContain(
      "View 1 of many",
    );
    expect(warnings).toEqual([]);
  });

  it("needs a caller to own a view", async () => {
    const views = new UiViewService({ journal: new InMemoryUiViewJournal() });
    await expect(views.list({}, undefined)).rejects.toMatchObject({ code: "NOT_SUPPORTED" });
    await expect(views.save({ spec: EXAMPLE }, undefined)).rejects.toMatchObject({ code: "NOT_SUPPORTED" });
  });
});
