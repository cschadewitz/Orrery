/**
 * A person's comments on their own views over the daemon (#1972, protocol 2.143): the three
 * `ui.feedback.*` methods through the real transports and guard, behind the incubating flag
 * `agent-ui`, with what a revision says it addresses. Synthetic credentials only.
 */
import { existsSync, mkdtempSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, it, vi } from "vitest";
import { WebSocket } from "ws";
import { UI_VIEW_LIMITS } from "@orrery/core";
import {
  DISCOVERY_ADDED_AFTER_2_36,
  PROTOCOL_VERSION,
  UI_CHANGED,
  UI_EXAMPLE_SPEC,
  UI_FEEDBACK_READ_METHODS,
  UI_FEEDBACK_REFUSALS,
  UI_FEEDBACK_WRITE_METHODS,
  UI_METHOD_GRANTS,
  UI_PROPOSER_GRANTS,
  UI_VIEW_QUOTAS,
  UiFeedbackListResultSchema,
  UiFeedbackResultSchema,
  UiViewsGetResultSchema,
  UiViewsListResultSchema,
  UiViewsSaveResultSchema,
  type UiViewFeedbackItem,
} from "@orrery/protocol";
import { InMemoryUiViewJournal, UI_VIEW_JOURNAL_DIR } from "@orrery/store";
import { ControlModel, ReadModel, startDaemon, UiViewService, uiSpecNodeIds } from "@orrery/daemon";
import {
  CredentialStore,
  MemoryAuditSink,
  OPERATIONS,
  OwnershipStore,
  UI_PROPOSER_PERMISSIONS,
  orchestratorResolver,
  type Permission,
} from "../src/auth/index.js";
import type { UiCaller } from "../src/ui/index.js";
import { emptyFixture } from "./fixture.js";

type Answer = {
  ok: boolean;
  result?: Record<string, unknown>;
  error?: { code: string; message: string; details?: Record<string, unknown> };
};

const FEEDBACK_METHODS = [...UI_FEEDBACK_READ_METHODS, ...UI_FEEDBACK_WRITE_METHODS];
const EXAMPLE = UI_EXAMPLE_SPEC as unknown as Record<string, unknown>;
/** The example with another title: a different spec with the same components. */
const titled = (title: string) => ({ ...EXAMPLE, title });
/** A spec with one component, `root`, and none of the example's. */
const NOTE = {
  spec: { major: 1, minor: 0 },
  title: "A note",
  data: {},
  root: { id: "root", kind: "note", text: "Hi." },
};
const NEVER_VIEW = "view_01HZZZZZZZZZZZZZZZZZZZZZZZ";
const NEVER_FEEDBACK = "vev_01HZZZZZZZZZZZZZZZZZZZZZZZ";
/** The public id of the credential a token names: what the daemon records an author with. */
const credentialOf = (token: string) => token.split(".")[1]!;

const closers: (() => Promise<void> | void)[] = [];
afterEach(async () => {
  for (const close of closers.splice(0).reverse()) await close();
  vi.unstubAllEnvs();
});

function tempStore(): string {
  const dir = mkdtempSync(join(tmpdir(), "orrery-ui-feedback-"));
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
  const issue = async (principal: string, permissions: Permission[]) =>
    (await credentials.issue({ principal, permissions, scope: { workflows: "*", runs: "all" } })).token;
  const tokens = {
    owner: (await credentials.issue({ principal: "casey", preset: "owner" })).token,
    // The first person's agent: their own principal, and a proposer's two grants and no more.
    proposer: await issue("casey", [...UI_PROPOSER_PERMISSIONS]),
    // A second person with every view grant: everything the first may do, over their own views.
    other: await issue("robin", ["ui.read", "ui.propose", "ui.manage"]),
    // Reads views and may not change one.
    reader: await issue("reader", ["ui.read"]),
    viewer: (await credentials.issue({ principal: "viewer", preset: "viewer" })).token,
    client: (await credentials.issue({ principal: "bot", preset: "client" })).token,
  };
  const daemon = await startDaemon({
    capabilities: ["runs.read", ...(options.readOnly ? [] : ["runs.control" as const])],
    orreryVersion: "test",
    reads,
    source: orc,
    ...(options.readOnly ? {} : { control: new ControlModel({ orchestrator: orc, reads }) }),
    ...(options.storeDir ? { storeDir: options.storeDir } : { uiViewSource: { journal: new InMemoryUiViewJournal() } }),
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
  const views = async (token: string) => UiViewsListResultSchema.parse(await good(token, "ui.views.list")).views;
  const get = async (token: string, viewId: string, revision?: number) =>
    UiViewsGetResultSchema.parse(await good(token, "ui.views.get", { viewId, ...(revision ? { revision } : {}) }));
  const add = async (token: string, params: Record<string, unknown>) =>
    UiFeedbackResultSchema.parse(await good(token, "ui.feedback.add", params));
  const resolve = async (token: string, viewId: string, feedbackId: string) =>
    UiFeedbackResultSchema.parse(await good(token, "ui.feedback.resolve", { viewId, feedbackId }));
  const list = async (token: string, viewId: string, open?: boolean) =>
    UiFeedbackListResultSchema.parse(
      await good(token, "ui.feedback.list", { viewId, ...(open === undefined ? {} : { open }) }),
    );

  /** A socket for `token`, and the `ui.changed` frames its store-wide subscription gets. */
  const connect = async (token: string) => {
    const socket = new WebSocket(daemon.socketUrl!, ["orrery.v1"], { headers: { authorization: `Bearer ${token}` } });
    await new Promise<void>((done, reject) => {
      socket.once("open", done);
      socket.once("error", reject);
    });
    closers.push(() => socket.close());
    const changed: Record<string, unknown>[] = [];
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
    });
    const subscribe = () =>
      new Promise<Answer>((done) => {
        const id = ++nextId;
        waiting.set(id, done);
        socket.send(JSON.stringify({ kind: "request", id, method: "subscribe", params: {} }));
      });
    return { changed, subscribe };
  };
  return { call, good, methodsOf, save, views, get, add, resolve, list, connect, tokens, credentials, audit, close };
}

/** Wait for `check` to hold: a notification is authorized and written after the call answers. */
async function eventually(check: () => boolean, what: string): Promise<void> {
  for (let i = 0; i < 200 && !check(); i++) await new Promise((done) => setTimeout(done, 5));
  expect(check(), what).toBe(true);
}
const settle = () => new Promise((done) => setTimeout(done, 60));

const refused = (answer: Answer, reason: (typeof UI_FEEDBACK_REFUSALS)[number]) => {
  expect(answer.ok).toBe(false);
  expect(answer.error!.code).toBe("UI_VIEW_INVALID");
  expect(answer.error!.details?.reason).toBe(reason);
  return answer.error!;
};

describe("the feedback methods", () => {
  it("are declared at 2.143: one read under ui.read, two audited writes under ui.manage", () => {
    expect(PROTOCOL_VERSION.major).toBe(2);
    expect(PROTOCOL_VERSION.minor).toBeGreaterThanOrEqual(143);
    expect(OPERATIONS["ui.feedback.list"]).toEqual({ permission: "ui.read", resource: "none" });
    for (const method of UI_FEEDBACK_WRITE_METHODS)
      expect(OPERATIONS[method], method).toEqual({ permission: "ui.manage", resource: "none", audit: "mutation" });
    // A proposer's grants reach the read and neither write.
    expect(UI_METHOD_GRANTS["ui.read"]).toContain("ui.feedback.list");
    for (const method of UI_FEEDBACK_WRITE_METHODS) {
      expect(UI_METHOD_GRANTS["ui.manage"]).toContain(method);
      for (const grant of UI_PROPOSER_GRANTS) expect(UI_METHOD_GRANTS[grant]).not.toContain(method);
    }
    for (const method of FEEDBACK_METHODS) expect(DISCOVERY_ADDED_AFTER_2_36, method).toContain(method);
    expect(UI_VIEW_QUOTAS).toMatchObject({
      feedbackChars: UI_VIEW_LIMITS.feedbackChars,
      feedback: UI_VIEW_LIMITS.feedback,
      addresses: UI_VIEW_LIMITS.addresses,
    });
  });

  it("are not listed or answered with the flag off, and make no ui-views directory", async () => {
    const storeDir = tempStore();
    const { call, methodsOf, tokens } = await setup({ flag: false, storeDir });
    const methods = await methodsOf(tokens.owner);
    for (const method of FEEDBACK_METHODS) {
      expect(methods).not.toContain(method);
      // A credential that holds the grants by name meets a method that does not exist.
      const answer = await call(tokens.other, method, { viewId: NEVER_VIEW, revision: 1, text: "x" });
      expect(answer.error!.code, method).toBe("PROTOCOL_METHOD");
    }
    expect(existsSync(join(storeDir, UI_VIEW_JOURNAL_DIR))).toBe(false);
  });

  it("are listed with the flag on, and absent where nobody is a principal", async () => {
    const authenticated = await setup();
    expect(await authenticated.methodsOf(authenticated.tokens.owner)).toEqual(expect.arrayContaining(FEEDBACK_METHODS));
    const open = await setup({ loopback: true });
    const methods = await open.methodsOf(undefined);
    for (const method of FEEDBACK_METHODS) expect(methods).not.toContain(method);
  });
});

describe("a comment", () => {
  it("on revision 2's table is open, survives a restart, shows on revision 3 and is addressed when 3 names it", async () => {
    const storeDir = tempStore();
    const credentials = new CredentialStore();
    const first = await setup({ storeDir, credentials });
    const owner = first.tokens.owner;
    const viewId = (await first.save(owner, { spec: EXAMPLE })).view.id;
    await first.save(owner, { viewId, expectedRevision: 1, spec: titled("Second") });

    const added = await first.add(owner, {
      viewId,
      revision: 2,
      nodeId: "active-table",
      text: "Too wide.\nDrop the workflow column.",
    });
    expect(added.feedback).toEqual({
      id: expect.stringMatching(/^vev_[0-9A-HJKMNP-TV-Z]{26}$/),
      revision: 2,
      nodeId: "active-table",
      text: "Too wide.\nDrop the workflow column.",
      // Recorded from the credential the call came through: the person, never an agent.
      author: { kind: "person", principal: "casey", credentialId: credentialOf(owner) },
      at: expect.any(String),
    });
    expect(added.view).toMatchObject({ id: viewId, openFeedback: 1, latestRevision: 2, currentRevision: 1 });
    const feedbackId = added.feedback.id;
    // A comment does not keep a draft or move what the person sees.
    expect(added.view.status).toBe("draft");
    expect((await first.list(owner, viewId, true)).feedback).toEqual([added.feedback]);
    expect((await first.views(owner))[0]).toMatchObject({ id: viewId, openFeedback: 1 });
    await first.close();

    // After a restart it is still there, still open.
    const second = await setup({ storeDir, credentials });
    expect((await second.list(owner, viewId)).feedback).toEqual([added.feedback]);
    expect((await second.views(owner))[0]).toMatchObject({ openFeedback: 1 });

    // Revision 3 keeps the node id and does not name the comment: the anchor still holds.
    await second.save(owner, { viewId, expectedRevision: 2, spec: titled("Third") });
    const onThree = await second.list(owner, viewId, true);
    expect(onThree.view).toMatchObject({ latestRevision: 3, openFeedback: 1 });
    expect(onThree.feedback).toEqual([added.feedback]);
    expect(uiSpecNodeIds(JSON.stringify((await second.get(owner, viewId, 3)).revision.spec))).toContain(
      onThree.feedback[0]!.nodeId,
    );

    // Revision 4, saved by the person's agent on a proposer credential, names it: addressed, and
    // still open. The agent read the comment first: `ui.read` is enough for that.
    const proposer = second.tokens.proposer;
    expect((await second.list(proposer, viewId, true)).feedback).toEqual([added.feedback]);
    const fourth = await second.save(proposer, {
      viewId,
      expectedRevision: 3,
      spec: titled("Fourth"),
      note: "Drops the workflow column.",
      addresses: [feedbackId],
    });
    expect(fourth.view).toMatchObject({ latestRevision: 4, currentRevision: 1, openFeedback: 1 });
    const addressed = await second.list(owner, viewId, true);
    expect(addressed.feedback).toEqual([{ ...added.feedback, addressedIn: 4 }]);
    const history = (await second.get(owner, viewId)).history;
    expect(history.map((revision) => revision.addresses)).toEqual([undefined, undefined, undefined, [feedbackId]]);
    expect(history[3]!.author).toEqual({
      kind: "agent",
      principal: "casey",
      credentialId: credentialOf(proposer),
      via: { route: "credential" },
    });
    // Naming a comment is all the agent can do about it: it cannot resolve what it says it fixed.
    expect((await second.call(proposer, "ui.feedback.resolve", { viewId, feedbackId })).error!.code).toBe(
      "AUTH_FORBIDDEN",
    );
    expect((await second.list(owner, viewId, true)).feedback).toEqual([{ ...added.feedback, addressedIn: 4 }]);

    // The person resolves it: no longer open, and the count drops.
    const resolved = await second.resolve(owner, viewId, feedbackId);
    expect(resolved.feedback).toEqual({ ...added.feedback, addressedIn: 4, resolvedAt: expect.any(String) });
    expect(resolved.view.openFeedback).toBe(0);
    expect((await second.list(owner, viewId, true)).feedback).toEqual([]);
    expect((await second.list(owner, viewId, false)).feedback).toEqual([resolved.feedback]);
    expect((await second.list(owner, viewId)).feedback).toEqual([resolved.feedback]);
    await second.close();

    const third = await setup({ storeDir, credentials });
    expect((await third.list(owner, viewId)).feedback).toEqual([resolved.feedback]);
    expect((await third.views(owner))[0]).toMatchObject({ openFeedback: 0 });
  });

  it("is anchored to the view, or to a node of the revision it names, and to nothing else", async () => {
    const { call, save, add, list, get, tokens } = await setup();
    const viewId = (await save(tokens.owner, { spec: EXAMPLE })).view.id;
    await save(tokens.owner, { viewId, expectedRevision: 1, spec: NOTE });

    // No node: the whole view.
    const whole = await add(tokens.owner, { viewId, revision: 1, text: "Nothing here says who is on call." });
    expect(whole.feedback).not.toHaveProperty("nodeId");
    // Every node of a revision is a target, the root included.
    const root = await add(tokens.owner, { viewId, revision: 2, nodeId: "root", text: "Say more." });
    expect(root.feedback).toMatchObject({ revision: 2, nodeId: "root" });
    const nested = await add(tokens.owner, { viewId, revision: 1, nodeId: "workflow-bars", text: "Sort these." });
    expect(nested.feedback).toMatchObject({ revision: 1, nodeId: "workflow-bars" });

    // A node the named revision does not hold, though another revision does.
    const error = refused(
      await call(tokens.owner, "ui.feedback.add", { viewId, revision: 2, nodeId: "active-table", text: "x" }),
      "node-missing",
    );
    expect(error.details).toEqual({ reason: "node-missing", viewId, revision: 2, nodeId: "active-table" });
    // A binding id, a field name and a kind are not node ids.
    for (const nodeId of ["active", "durationMs", "table", "Root"])
      refused(await call(tokens.owner, "ui.feedback.add", { viewId, revision: 1, nodeId, text: "x" }), "node-missing");
    // A revision the view does not hold.
    expect(
      refused(await call(tokens.owner, "ui.feedback.add", { viewId, revision: 3, text: "x" }), "revision-missing")
        .details,
    ).toEqual({ reason: "revision-missing", viewId, revision: 3 });

    // Nothing refused was written.
    const all = await list(tokens.owner, viewId);
    expect(all.feedback.map((item) => item.id)).toEqual([whole.feedback.id, root.feedback.id, nested.feedback.id]);
    expect(all.view).toMatchObject({ openFeedback: 3, seq: 4 });
    expect((await get(tokens.owner, viewId)).view.openFeedback).toBe(3);
  });

  it("is plain visible text of at most a thousand characters, checked before anything is written", async () => {
    const { call, save, add, list, tokens } = await setup();
    const viewId = (await save(tokens.owner, { spec: EXAMPLE })).view.id;
    for (const text of [
      "",
      "x".repeat(UI_VIEW_LIMITS.feedbackChars + 1),
      " padded",
      "tab\there",
      "hidden​text",
      "‮gnp.exe",
      "tagged\u{e0049}\u{e0067}",
      "é",
      Array(9).fill("line").join("\n"),
      7,
      null,
      ["a"],
    ]) {
      const answer = await call(tokens.owner, "ui.feedback.add", { viewId, revision: 1, text });
      expect(answer.error!.code, JSON.stringify(text)).toBe("PROTOCOL_MESSAGE");
    }
    // Nobody says who wrote a comment, where it stands, or that a tool did.
    for (const extra of [
      { author: { kind: "agent", principal: "casey" } },
      { surface: "tool" },
      { owner: "robin" },
      { principal: "robin" },
      { resolvedAt: "2026-12-10T00:00:00.000Z" },
      { addressedIn: 1 },
    ]) {
      const answer = await call(tokens.owner, "ui.feedback.add", { viewId, revision: 1, text: "Fine.", ...extra });
      expect(answer.error!.code, JSON.stringify(extra)).toBe("PROTOCOL_MESSAGE");
    }
    expect((await list(tokens.owner, viewId)).feedback).toEqual([]);
    const longest = await add(tokens.owner, { viewId, revision: 1, text: "é".repeat(UI_VIEW_LIMITS.feedbackChars) });
    expect(longest.feedback.text).toHaveLength(UI_VIEW_LIMITS.feedbackChars);
  });

  it("is resolved once, by its id, and a resolved or unknown one cannot be addressed", async () => {
    const { call, save, add, resolve, list, get, tokens } = await setup();
    const viewId = (await save(tokens.owner, { spec: EXAMPLE })).view.id;
    const one = (await add(tokens.owner, { viewId, revision: 1, text: "One." })).feedback.id;
    const two = (await add(tokens.owner, { viewId, revision: 1, nodeId: "top", text: "Two." })).feedback.id;

    expect(
      refused(
        await call(tokens.owner, "ui.feedback.resolve", { viewId, feedbackId: NEVER_FEEDBACK }),
        "feedback-missing",
      ).details,
    ).toEqual({ reason: "feedback-missing", viewId, feedbackId: NEVER_FEEDBACK });
    await resolve(tokens.owner, viewId, one);
    refused(await call(tokens.owner, "ui.feedback.resolve", { viewId, feedbackId: one }), "unchanged");

    // A revision that names a resolved comment, or one the view never held, is refused whole.
    for (const addresses of [[one], [two, one], [NEVER_FEEDBACK]]) {
      const answer = await call(tokens.owner, "ui.views.save", {
        viewId,
        expectedRevision: 1,
        spec: titled("Second"),
        addresses,
      });
      const error = refused(answer, "feedback-missing");
      expect(error.details).toMatchObject({ viewId, feedbackId: addresses.at(-1) });
    }
    expect((await get(tokens.owner, viewId)).view.latestRevision).toBe(1);
    expect((await list(tokens.owner, viewId, true)).feedback).toEqual([
      expect.objectContaining({ id: two, nodeId: "top" }),
    ]);

    // Each later revision that names an open comment moves its mark; it stays open throughout.
    await save(tokens.owner, { viewId, expectedRevision: 1, spec: titled("Second"), addresses: [two] });
    await save(tokens.owner, { viewId, expectedRevision: 2, spec: titled("Third") });
    await save(tokens.owner, { viewId, expectedRevision: 3, spec: titled("Fourth"), addresses: [two] });
    const open = await list(tokens.owner, viewId, true);
    expect(open.feedback).toEqual([expect.objectContaining({ id: two, addressedIn: 4 })]);
    expect(open.feedback[0]).not.toHaveProperty("resolvedAt");
    expect(open.view.openFeedback).toBe(1);
  });

  it("goes with its view: a delete empties the journal of its text", async () => {
    const storeDir = tempStore();
    const { save, add, good, call, tokens } = await setup({ storeDir });
    const viewId = (await save(tokens.owner, { spec: EXAMPLE })).view.id;
    const text = "The on-call name is missing from the header.";
    const feedbackId = (await add(tokens.owner, { viewId, revision: 1, nodeId: "top", text })).feedback.id;
    const file = join(storeDir, UI_VIEW_JOURNAL_DIR, `${viewId}.jsonl`);
    expect(readFileSync(file, "utf8")).toContain(text);
    await good(tokens.owner, "ui.views.delete", { viewId });
    const purged = readFileSync(file, "utf8");
    expect(purged).not.toContain(text);
    expect(purged).not.toContain('"nodeId"');
    for (const [method, params] of [
      ["ui.feedback.list", { viewId }],
      ["ui.feedback.add", { viewId, revision: 1, text: "Again." }],
      ["ui.feedback.resolve", { viewId, feedbackId }],
    ] as const)
      refused(await call(tokens.owner, method, params), "missing");
  });
});

describe("ownership and grants", () => {
  it("another principal cannot add to, list, resolve or address feedback on a view they do not own", async () => {
    const { call, save, add, list, tokens } = await setup();
    const viewId = (await save(tokens.owner, { spec: EXAMPLE })).view.id;
    const feedbackId = (await add(tokens.owner, { viewId, revision: 1, nodeId: "top", text: "Mine." })).feedback.id;

    const attempts: [string, (id: string) => Record<string, unknown>][] = [
      ["ui.feedback.list", (id) => ({ viewId: id })],
      ["ui.feedback.list", (id) => ({ viewId: id, open: true })],
      ["ui.feedback.add", (id) => ({ viewId: id, revision: 1, text: "Theirs." })],
      ["ui.feedback.add", (id) => ({ viewId: id, revision: 1, nodeId: "top", text: "Theirs." })],
      // Neither a node nor a revision that is not there is told apart from one that is.
      ["ui.feedback.add", (id) => ({ viewId: id, revision: 1, nodeId: "nothing", text: "Theirs." })],
      ["ui.feedback.add", (id) => ({ viewId: id, revision: 9, text: "Theirs." })],
      ["ui.feedback.resolve", (id) => ({ viewId: id, feedbackId })],
      ["ui.feedback.resolve", (id) => ({ viewId: id, feedbackId: NEVER_FEEDBACK })],
    ];
    for (const [method, params] of attempts) {
      const theirs = await call(tokens.other, method, params(viewId));
      const nobodys = await call(tokens.other, method, params(NEVER_VIEW));
      refused(theirs, "missing");
      // The same answer as for a view that never existed, apart from the id the caller sent.
      expect(JSON.stringify(theirs.error).replaceAll(viewId, NEVER_VIEW), method).toBe(JSON.stringify(nobodys.error));
      expect(theirs.error!.details).toEqual({ reason: "missing", viewId });
    }
    // A comment's id opens nothing on the second person's own view either.
    const theirView = (await save(tokens.other, { spec: NOTE })).view.id;
    refused(await call(tokens.other, "ui.feedback.resolve", { viewId: theirView, feedbackId }), "feedback-missing");
    refused(
      await call(tokens.other, "ui.views.save", {
        viewId: theirView,
        expectedRevision: 1,
        spec: titled("Second"),
        addresses: [feedbackId],
      }),
      "feedback-missing",
    );
    expect((await list(tokens.other, theirView)).feedback).toEqual([]);

    // Nothing the second person tried changed the first person's view.
    const mine = await list(tokens.owner, viewId);
    expect(mine.feedback).toEqual([expect.objectContaining({ id: feedbackId, text: "Mine." })]);
    expect(mine.feedback[0]).not.toHaveProperty("resolvedAt");
    expect(mine.view).toMatchObject({ openFeedback: 1, seq: 1 });
  });

  it("refuses the writes without ui.manage and every method to a bounded preset, auditing each denial", async () => {
    const { call, save, add, methodsOf, tokens, audit } = await setup();
    const viewId = (await save(tokens.owner, { spec: EXAMPLE })).view.id;
    const feedbackId = (await add(tokens.owner, { viewId, revision: 1, text: "Mine." })).feedback.id;
    const methods = await methodsOf(tokens.reader);
    expect(methods).toContain("ui.feedback.list");
    for (const method of UI_FEEDBACK_WRITE_METHODS) expect(methods).not.toContain(method);
    for (const method of UI_FEEDBACK_WRITE_METHODS) {
      const before = audit.records.length;
      const answer = await call(tokens.reader, method, { viewId, revision: 1, text: "x", feedbackId });
      expect(answer.error!.code, method).toBe("AUTH_FORBIDDEN");
      expect(audit.records.slice(before).find((record) => record.event === "authz.denied")).toMatchObject({
        operation: method,
        outcome: "denied",
        reason: "missing-permission:ui.manage",
        actor: { principal: "reader" },
      });
    }
    // Holding ui.read reads their own comments, of which there are none, and nobody else's.
    refused(await call(tokens.reader, "ui.feedback.list", { viewId }), "missing");
    for (const token of [tokens.viewer, tokens.client])
      for (const method of FEEDBACK_METHODS)
        expect((await call(token, method, { viewId, feedbackId })).error!.code, method).toBe("AUTH_FORBIDDEN");
    expect((await call(undefined, "ui.feedback.list", { viewId })).ok).toBe(false);
  });

  it("lets a proposer read the comments and nominate, and refuses it every word and every resolution", async () => {
    const { call, save, add, list, get, methodsOf, tokens, audit } = await setup();
    const { owner, proposer } = tokens;
    const viewId = (await save(owner, { spec: EXAMPLE })).view.id;
    const feedbackId = (await add(owner, { viewId, revision: 1, nodeId: "active-table", text: "Too wide." })).feedback
      .id;

    // What it is told it may call: the read, and neither write.
    const methods = await methodsOf(proposer);
    expect(methods).toEqual(expect.arrayContaining(["ui.feedback.list", "ui.views.save"]));
    for (const method of UI_FEEDBACK_WRITE_METHODS) expect(methods).not.toContain(method);

    // It reads the person's comments on the person's view: the same principal's.
    expect((await list(proposer, viewId)).feedback).toEqual([
      expect.objectContaining({
        id: feedbackId,
        text: "Too wide.",
        author: expect.objectContaining({ kind: "person" }),
      }),
    ]);

    // It may not write one or resolve one, on that view, its own draft, or a view that never
    // existed: the same refusal, before the view is looked for, and each is audited.
    const draft = (await save(proposer, { spec: titled("Proposed") })).view.id;
    const before = await list(owner, viewId);
    const attempts: [string, (id: string) => Record<string, unknown>][] = [
      ["ui.feedback.add", (id) => ({ viewId: id, revision: 1, text: "Looks done to me." })],
      ["ui.feedback.add", (id) => ({ viewId: id, revision: 1, nodeId: "active-table", text: "Resolved." })],
      ["ui.feedback.resolve", (id) => ({ viewId: id, feedbackId })],
      ["ui.feedback.resolve", (id) => ({ viewId: id, feedbackId: NEVER_FEEDBACK })],
    ];
    for (const [method, params] of attempts)
      for (const id of [viewId, draft, NEVER_VIEW]) {
        const from = audit.records.length;
        const answer = await call(proposer, method, params(id));
        expect(answer.error, `${method} ${id}`).toMatchObject({ code: "AUTH_FORBIDDEN" });
        expect(JSON.stringify(answer.error)).not.toContain(id);
        expect(audit.records.slice(from)).toEqual([
          expect.objectContaining({
            event: "authz.denied",
            operation: method,
            reason: "missing-permission:ui.manage",
            actor: expect.objectContaining({ principal: "casey", credential: credentialOf(proposer) }),
          }),
        ]);
      }
    // No request field makes its call the person's.
    for (const extra of [{ author: { kind: "person", principal: "casey" } }, { surface: "app" }, { via: "person" }])
      expect(
        (await call(proposer, "ui.feedback.add", { viewId, revision: 1, text: "Mine.", ...extra })).error!.code,
      ).toMatch(/^(AUTH_FORBIDDEN|PROTOCOL_MESSAGE)$/);
    expect(await list(owner, viewId)).toEqual({ ...before, asOf: expect.any(String) });
    expect((await list(owner, draft)).feedback).toEqual([]);

    // It nominates: the revision it saves names the comment, which is marked and stays open.
    const saved = await save(proposer, {
      viewId,
      expectedRevision: 1,
      spec: titled("Narrower"),
      addresses: [feedbackId],
    });
    expect(saved.view).toMatchObject({ latestRevision: 2, currentRevision: 1, openFeedback: 1 });
    expect((await get(owner, viewId, 2)).revision).toMatchObject({
      author: { kind: "agent", principal: "casey", credentialId: credentialOf(proposer) },
      addresses: [feedbackId],
    });
    const open = (await list(owner, viewId, true)).feedback;
    expect(open).toEqual([expect.objectContaining({ id: feedbackId, addressedIn: 2 })]);
    expect(open[0]).not.toHaveProperty("resolvedAt");
    // Only the person's own call resolves it.
    expect((await call(owner, "ui.feedback.resolve", { viewId, feedbackId })).ok).toBe(true);
  });

  it("refuses again in the service: no comment is written or resolved without owner authority", async () => {
    const journal = new InMemoryUiViewJournal();
    const views = new UiViewService({ journal });
    const person: UiCaller = { actor: { principalId: "casey" }, authority: "owner" };
    const proposer: UiCaller = { actor: { principalId: "casey", credentialId: "cred_agent" }, authority: "proposer" };
    const viewId = (await views.save({ spec: EXAMPLE }, person)).view.id;
    const feedbackId = (await views.feedbackAdd({ viewId, revision: 1, text: "Mine." }, person)).feedback.id;
    const seq = (await views.get({ viewId }, person.actor)).view.seq;
    for (const attempt of [
      () => views.feedbackAdd({ viewId, revision: 1, text: "An agent's." }, proposer),
      () => views.feedbackAdd({ viewId: NEVER_VIEW, revision: 1, text: "An agent's." }, proposer),
      () => views.feedbackResolve({ viewId, feedbackId }, proposer),
      () => views.feedbackResolve({ viewId: NEVER_VIEW, feedbackId }, proposer),
    ])
      await expect(attempt()).rejects.toMatchObject({ code: "AUTH_FORBIDDEN" });
    // Nothing was appended, and every comment the journal holds is a person's.
    expect((await views.get({ viewId }, person.actor)).view.seq).toBe(seq);
    const listed = await views.feedbackList({ viewId }, proposer.actor);
    expect(listed.feedback).toEqual([
      expect.objectContaining({ id: feedbackId, author: { kind: "person", principal: "casey" } }),
    ]);
    expect(listed.feedback[0]).not.toHaveProperty("resolvedAt");
  });

  it("audits add and resolve as mutations, naming the view and the comment and never the words", async () => {
    const { save, add, resolve, list, tokens, audit } = await setup();
    const viewId = (await save(tokens.owner, { spec: EXAMPLE })).view.id;
    const text = "A private remark about the failed table.";
    const feedbackId = (await add(tokens.owner, { viewId, revision: 1, nodeId: "failed-table", text })).feedback.id;
    await list(tokens.owner, viewId);
    await resolve(tokens.owner, viewId, feedbackId);
    const operations = audit.records.filter((record) => record.event === "operation");
    // The read is not a mutation and leaves no operation record.
    expect(operations.map((record) => record.operation)).toEqual([
      "ui.views.save",
      "ui.feedback.add",
      "ui.feedback.resolve",
    ]);
    expect(operations[1]).toMatchObject({ outcome: "succeeded", actor: { principal: "casey" }, target: { viewId } });
    expect(operations[2]!.target).toEqual({ viewId, feedbackId });
    const log = JSON.stringify(audit.records);
    for (const words of [text, "private remark", "failed-table"]) expect(log).not.toContain(words);
  });
});

describe("a read-only daemon", () => {
  it("lists the comments and takes none", async () => {
    const storeDir = tempStore();
    const credentials = new CredentialStore();
    const writer = await setup({ storeDir, credentials });
    const owner = writer.tokens.owner;
    const viewId = (await writer.save(owner, { spec: EXAMPLE })).view.id;
    const added = await writer.add(owner, { viewId, revision: 1, nodeId: "top", text: "Kept." });
    const reader = await setup({ storeDir, credentials, readOnly: true });
    const methods = await reader.methodsOf(owner);
    expect(methods).toContain("ui.feedback.list");
    for (const method of UI_FEEDBACK_WRITE_METHODS) expect(methods).not.toContain(method);
    expect((await reader.list(owner, viewId)).feedback).toEqual([added.feedback]);
    expect((await reader.views(owner))[0]).toMatchObject({ openFeedback: 1 });
    const file = join(storeDir, UI_VIEW_JOURNAL_DIR, `${viewId}.jsonl`);
    const before = readFileSync(file, "utf8");
    for (const method of UI_FEEDBACK_WRITE_METHODS) {
      const answer = await reader.call(owner, method, {
        viewId,
        revision: 1,
        text: "x",
        feedbackId: added.feedback.id,
      });
      expect(answer.error!.code, method).toBe("PROTOCOL_METHOD");
    }
    expect(readFileSync(file, "utf8")).toBe(before);
  });
});

describe("ui.changed", () => {
  it("tells the owner, and nobody else, that a comment was added or resolved", async () => {
    const { connect, save, add, resolve, tokens } = await setup();
    const owner = await connect(tokens.owner);
    const other = await connect(tokens.other);
    const reader = await connect(tokens.reader);
    for (const socket of [owner, other, reader]) expect((await socket.subscribe()).ok).toBe(true);
    const viewId = (await save(tokens.owner, { spec: EXAMPLE })).view.id;
    const added = await add(tokens.owner, { viewId, revision: 1, text: "Private words." });
    const resolved = await resolve(tokens.owner, viewId, added.feedback.id);
    await eventually(() => owner.changed.length === 3, "one ui.changed for the save, the comment and the resolve");
    expect(owner.changed.map((params) => params.seq)).toEqual([0, 1, 2]);
    expect(added.view.seq).toBe(1);
    expect(resolved.view.seq).toBe(2);
    // The view and where its journal is: never the comment, its anchor or its text.
    for (const params of owner.changed)
      expect(Object.keys(params).sort()).toEqual(["at", "seq", "subscriptionId", "viewId"]);
    await settle();
    expect(other.changed).toEqual([]);
    expect(reader.changed).toEqual([]);
  });
});

describe("bounds", () => {
  const actor: UiCaller = { actor: { principalId: "casey" }, authority: "owner" };
  const proposer: UiCaller = { actor: { principalId: "casey" }, authority: "proposer" };
  const reader = { principalId: "casey" };

  it("holds a view to two hundred comments: the oldest resolved one makes room, and all open refuses", async () => {
    const views = new UiViewService({ journal: new InMemoryUiViewJournal() });
    const viewId = (await views.save({ spec: EXAMPLE }, actor)).view.id;
    const ids: string[] = [];
    for (let n = 0; n < UI_VIEW_LIMITS.feedback; n++)
      ids.push((await views.feedbackAdd({ viewId, revision: 1, text: `Comment ${n}.` }, actor)).feedback.id);
    await expect(views.feedbackAdd({ viewId, revision: 1, text: "One too many." }, actor)).rejects.toMatchObject({
      code: "UI_VIEW_INVALID",
      details: { reason: "quota", quota: "feedback", limit: UI_VIEW_LIMITS.feedback, viewId },
    });
    expect((await views.feedbackList({ viewId }, reader)).feedback).toHaveLength(UI_VIEW_LIMITS.feedback);

    // Resolving one makes room: the next comment takes the place of the resolved one.
    await views.feedbackResolve({ viewId, feedbackId: ids[7]! }, actor);
    const next = await views.feedbackAdd({ viewId, revision: 1, text: "Now it fits." }, actor);
    expect(next.view.openFeedback).toBe(UI_VIEW_LIMITS.feedback);
    const all = (await views.feedbackList({ viewId }, reader)).feedback;
    expect(all).toHaveLength(UI_VIEW_LIMITS.feedback);
    expect(all.map((item: UiViewFeedbackItem) => item.id)).not.toContain(ids[7]);
    expect(all.at(-1)).toEqual(next.feedback);
    // The dropped comment is gone for good: it can be neither resolved again nor addressed.
    await expect(views.feedbackResolve({ viewId, feedbackId: ids[7]! }, actor)).rejects.toMatchObject({
      details: { reason: "feedback-missing", feedbackId: ids[7] },
    });
  }, 60_000);

  it("lets a revision address at most fifty comments, each an open one of this view", async () => {
    const views = new UiViewService({ journal: new InMemoryUiViewJournal() });
    const viewId = (await views.save({ spec: EXAMPLE }, actor)).view.id;
    const ids: string[] = [];
    for (let n = 0; n < UI_VIEW_LIMITS.addresses; n++)
      ids.push((await views.feedbackAdd({ viewId, revision: 1, text: `Comment ${n}.` }, actor)).feedback.id);
    const saved = await views.save({ viewId, expectedRevision: 1, spec: titled("Second"), addresses: ids }, proposer);
    expect(saved.view).toMatchObject({ latestRevision: 2, currentRevision: 1, openFeedback: UI_VIEW_LIMITS.addresses });
    const open = (await views.feedbackList({ viewId, open: true }, reader)).feedback;
    expect(open.every((item: UiViewFeedbackItem) => item.addressedIn === 2)).toBe(true);
    expect((await views.get({ viewId, revision: 2 }, reader)).revision.addresses).toEqual(ids);
  });

  it("needs an authenticated caller, as every view method does", async () => {
    const views = new UiViewService({ journal: new InMemoryUiViewJournal() });
    const viewId = (await views.save({ spec: EXAMPLE }, actor)).view.id;
    await expect(views.feedbackList({ viewId }, undefined)).rejects.toMatchObject({ code: "NOT_SUPPORTED" });
    await expect(views.feedbackAdd({ viewId, revision: 1, text: "x" }, undefined)).rejects.toMatchObject({
      code: "NOT_SUPPORTED",
    });
    await expect(views.feedbackResolve({ viewId, feedbackId: NEVER_FEEDBACK }, undefined)).rejects.toMatchObject({
      code: "NOT_SUPPORTED",
    });
  });
});

describe("uiSpecNodeIds", () => {
  it("answers every node id of a stored spec and nothing else, whatever the text is", () => {
    const ids = uiSpecNodeIds(JSON.stringify(EXAMPLE));
    expect([...ids].sort()).toEqual(
      [
        "root",
        "top",
        "waiting-stat",
        "slots-stat",
        "week-status",
        "in-flight",
        "active-table",
        "split",
        "by-workflow",
        "workflow-bars",
        "agents-section",
        "agent-list",
        "failed-section",
        "failed-note",
        "failed-table",
      ].sort(),
    );
    expect([...uiSpecNodeIds(JSON.stringify(NOTE))]).toEqual(["root"]);
    for (const text of ["", "not json", "null", "[]", "7", '{"root":[]}', '{"root":{"id":7,"children":"x"}}'])
      expect(uiSpecNodeIds(text).size, text).toBe(0);
    // A string id under `children` is a node; one anywhere else is not.
    expect([...uiSpecNodeIds('{"root":{"id":"a","columns":[{"id":"col"}],"children":[{"id":"b"},null,3]}}')]).toEqual([
      "a",
      "b",
    ]);
  });
});
