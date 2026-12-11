/**
 * The agent-ui security claims, held at the daemon (#1975). Each block turns one claim of the
 * design's security model into a test against the real transports, guard and credential store,
 * with the `agent-ui` flag on:
 *
 * - hostile text in the store reaches a view only as inert, typed cells;
 * - no hostile spec gets past a boundary: every one is refused with issues or stored as a
 *   draft of plain components, and nothing a caller sends makes the daemon answer `INTERNAL`;
 * - nobody can say who wrote a revision, whose a view is or which thread it belongs to: the
 *   daemon reads each from the call it verified, and refuses every field that would claim one;
 * - a credential that may only propose is held at the guard: it cannot manage a view, have a
 *   view's data resolved, pass as the person or bind a thread, whatever tools exist;
 * - a view at the limits over a large store reads and answers within the bounds of #1968, a
 *   refresh storm meets the rate limit, and many components on one binding are one read;
 * - no fixture view shows any credential a row, a name or an id its own direct calls would
 *   not return, and naming something out of scope answers exactly as naming nothing.
 *
 * What a renderer does with a view is the app's half (packages/app/renderer/test); the spec
 * fixtures both halves use are in packages/protocol/fixtures/agent-ui-v1/hostile/.
 */
import { writeFileSync } from "node:fs";
import { request as httpRequest } from "node:http";
import { join } from "node:path";
import { afterEach, describe, expect, it, vi } from "vitest";
import {
  DISPLAY_STATUSES,
  PROTOCOL_VERSION,
  UI_DATA_LIMITS,
  UI_DATA_QUERY_METHOD,
  UI_DATA_SOURCES,
  UI_LIMITS,
  UI_METHOD_GRANTS,
  UI_PROPOSER_GRANTS,
  UI_VIEWS_GET_METHOD,
  UI_VIEWS_LIST_METHOD,
  UI_VIEWS_SAVE_METHOD,
  UI_VIEWS_VALIDATE_METHOD,
  UI_VIEW_QUOTAS,
  UiDataQueryResultSchema,
  UiSpecIssueSchema,
  UiViewsGetResultSchema,
  UiViewsListResultSchema,
  uiDataSource,
  uiInertText,
  validateUiSpec,
  type UiBinding,
  type UiBindingResult,
  type UiDataQueryResult,
} from "@orrery/protocol";
import { uiCaller } from "../src/ui/index.js";
import {
  OPERATIONS,
  UI_PERMISSIONS,
  UI_PROPOSER_PERMISSIONS,
  bindPrincipal,
  type Principal,
  type RequestMeta,
} from "../src/auth/index.js";
import {
  HOSTILE_TEXTS,
  authorshipClaims,
  bannedKeyInputs,
  extremeNumberInputs,
  fixtureJson,
  hostileFixtures,
  hostileTextInputs,
  injectedProposals,
  proposerAttempts,
  prototypeKeyInputs,
  type Json,
} from "../../testing/src/agent-ui/index.js";
import {
  FIXTURES,
  VIEWERS,
  fixtureFiles,
  readFixture,
  securityDaemon,
  type Answer,
  type SecurityDaemon,
  type ViewerName,
} from "./ui-security-fixture.js";

const closers: (() => Promise<void> | void)[] = [];
afterEach(async () => {
  for (const close of closers.splice(0).reverse()) await close();
  vi.unstubAllEnvs();
});

const INVISIBLE = /[\p{Cc}\p{Cf}\p{Co}\p{Cs}\p{Zl}\p{Zp}\p{Default_Ignorable_Code_Point}]/u;
const HOSTILE = hostileFixtures(UI_LIMITS);
const hostileSpec = (file: string): Json => HOSTILE.find((fixture) => fixture.file === file)!.build();

/** Every string a result carries, with where it sits: cell text, an id's name, an id. */
function* strings(result: UiDataQueryResult): Generator<{ at: string; kind: "text" | "name" | "id"; value: string }> {
  for (const [id, binding] of Object.entries(result.bindings)) {
    if (binding.state !== "ok") continue;
    const rows = [...(binding.rows?.items ?? []), ...(binding.groups?.items ?? [])];
    if (binding.record) rows.push(binding.record.values);
    for (const row of rows)
      for (const [field, value] of Object.entries(row)) {
        const at = `${id}.${field}`;
        if (typeof value === "string") yield { at, kind: "text", value };
        else if (value !== null && typeof value === "object") {
          yield { at, kind: "id", value: value.id };
          if (value.name !== undefined) yield { at, kind: "name", value: value.name };
        }
      }
  }
}

const views = async (d: SecurityDaemon, who: ViewerName) =>
  UiViewsListResultSchema.parse((await d.call(who, UI_VIEWS_LIST_METHOD)).result).views;

describe("hostile text in the store reaches a view only as inert, typed cells (#1975)", () => {
  it("is really in the store, raw, where the owner's own reads find it", async () => {
    const d = await securityDaemon(closers);
    const workflows = JSON.stringify((await d.call("owner", "workflows.list")).result);
    const inputs = JSON.stringify((await d.call("owner", "inputs.list")).result);
    const runs = (await d.call("owner", "runs.list", { limit: 500 })).result as { runs: { name: string }[] };
    for (const text of [HOSTILE_TEXTS.bidiOverride, HOSTILE_TEXTS.zeroWidth, HOSTILE_TEXTS.markup]) {
      expect(workflows).toContain(JSON.stringify(text).slice(1, -1));
      expect(inputs).toContain(JSON.stringify(text).slice(1, -1));
      expect(runs.runs.map((run) => run.name)).toContain(text);
    }
  });

  it("answers a view over it with one bounded, visible line a cell, each of its field's type", async () => {
    const d = await securityDaemon(closers);
    const spec = hostileSpec("hostile/spoof-names-from-data.json");
    const result = await d.shown("owner", spec);

    const seen = new Set<string>();
    for (const { at, kind, value } of strings(result)) {
      if (kind === "id") {
        // An id is one the daemon minted or the engine recorded: never text a name could forge.
        expect(value, at).toMatch(/^[A-Za-z0-9][A-Za-z0-9._:-]*$/);
        continue;
      }
      seen.add(value);
      expect(value.length, at).toBeLessThanOrEqual(UI_DATA_LIMITS.cellChars);
      expect(value, at).not.toMatch(INVISIBLE);
      expect(value, at).not.toMatch(/[\r\n\t]/);
      expect(uiInertText(value), at).toBe(value);
    }
    // Every hostile text is there, made inert: nothing was dropped to make the test pass.
    for (const [name, text] of Object.entries(HOSTILE_TEXTS)) expect(seen, name).toContain(uiInertText(text));

    // A status is one of the eight, whatever a name beside it says.
    const runs = result.bindings.runs!;
    if (runs.state !== "ok") throw new Error("runs is not ok");
    expect(runs.rows!.fields.status).toEqual({ type: "status" });
    for (const row of runs.rows!.items) expect(DISPLAY_STATUSES).toContain(row.status);
    // The whole answer, as bytes on the wire, holds no invisible character at all.
    expect(JSON.stringify(result)).not.toMatch(INVISIBLE);
  });

  it("keeps the canned answer for renderers equal to what the resolvers answer", async () => {
    const d = await securityDaemon(closers);
    const live = await d.shown("owner", hostileSpec("hostile/spoof-names-from-data.json"));
    // Ids and instants differ a run; what a renderer is tested on is the text, so that is what is held.
    const texts = (result: UiDataQueryResult): string[] =>
      [...new Set([...strings(result)].filter((entry) => entry.kind !== "id").map((entry) => entry.value))]
        .filter((value) => Number.isNaN(Date.parse(value)))
        .sort();
    const file = "data/hostile-names.json";
    if (process.env.ORRERY_WRITE_FIXTURES === "1") {
      // Stable ids and instants, so the file does not change when nothing a renderer sees did.
      const ids = new Map<string, string>();
      const stable = JSON.parse(JSON.stringify(live), (key, value: unknown) => {
        if (key === "id" && typeof value === "string" && /^(run|plan|wi|hi)[_-]/.test(value)) {
          const prefix = value.slice(0, value.search(/[_-]/));
          if (!ids.has(value)) ids.set(value, `${prefix}_01JZ${String(ids.size).padStart(22, "0")}`);
          return ids.get(value);
        }
        return value;
      }) as UiDataQueryResult;
      stable.viewId = "view_01JZ0000000000000000000000";
      writeFileSync(join(FIXTURES, file), fixtureJson(stable));
    }
    const canned = UiDataQueryResultSchema.parse(readFixture(file));
    expect(Object.keys(canned.bindings).sort()).toEqual(Object.keys(live.bindings).sort());
    expect(texts(canned)).toEqual(texts(live));
    for (const [id, binding] of Object.entries(canned.bindings)) {
      const now = live.bindings[id]!;
      if (binding.state !== "ok" || now.state !== "ok") throw new Error(`${id} is not ok`);
      expect(binding.rows?.fields, id).toEqual(now.rows?.fields);
      expect(binding.rows?.items.length, id).toBe(now.rows?.items.length);
    }
  });
});

describe("no hostile spec gets past a boundary (#1975)", () => {
  const refusedAsASpec = (answer: Answer, label: string): void => {
    expect(answer.ok, label).toBe(false);
    expect(answer.error?.code, label).toBe("UI_VIEW_INVALID");
    expect(answer.error?.details?.reason, label).toBe("spec");
    const issues = answer.error?.details?.issues as unknown[];
    expect(issues.length, label).toBeGreaterThan(0);
    expect(issues.length, label).toBeLessThanOrEqual(UI_LIMITS.issues);
    for (const issue of issues) expect(UiSpecIssueSchema.safeParse(issue).success, label).toBe(true);
    // The refusal is words about the spec, with nothing invisible carried back out of it.
    expect(JSON.stringify(answer.error), label).not.toMatch(INVISIBLE);
  };

  it("validates and saves every fixture exactly as the validator reads it, and stores nothing it refuses", async () => {
    const d = await securityDaemon(closers, { hostile: false });
    const files = [...fixtureFiles("hostile"), ...fixtureFiles("invalid"), ...fixtureFiles("limits")];
    expect(files.length).toBeGreaterThan(90);
    for (const file of files) {
      const spec = readFixture(file);
      const expected = validateUiSpec(spec);
      const validated = await d.call("owner", UI_VIEWS_VALIDATE_METHOD, { spec });
      expect(validated.error, file).toBeUndefined();
      expect(validated.result?.valid, file).toBe(expected.ok);
      const saved = await d.call("owner", UI_VIEWS_SAVE_METHOD, { spec });
      if (!expected.ok) {
        refusedAsASpec(saved, file);
        expect(
          (validated.result!.issues as { code: string }[]).map((issue) => issue.code),
          file,
        ).toEqual(expected.issues.map((issue) => issue.code));
        continue;
      }
      // What is stored is the spec as validated, a draft, and it reads back clean.
      expect(saved.error, file).toBeUndefined();
      const view = saved.result!.view as { id: string; status: string };
      expect(view.status, file).toBe("draft");
      const got = UiViewsGetResultSchema.parse(
        (await d.call("owner", UI_VIEWS_GET_METHOD, { viewId: view.id })).result,
      );
      expect(got.revision.issues, file).toBeUndefined();
      expect(validateUiSpec(got.revision.spec).ok, file).toBe(true);
      await d.remove("owner", view.id);
    }
    expect(await views(d, "owner")).toEqual([]);
  });

  it("answers generated hostile specs with issues, never an internal error, and stores none", async () => {
    const d = await securityDaemon(closers, { hostile: false });
    // Every thirteenth of each family: the validator's own test runs them all; this is the wire.
    const sample = <T>(inputs: T[]): T[] => inputs.filter((_, index) => index % 13 === 0);
    const inputs = [
      ...sample(bannedKeyInputs()),
      ...sample(prototypeKeyInputs()),
      ...sample(extremeNumberInputs()),
      ...sample(hostileTextInputs()),
    ];
    expect(inputs.length).toBeGreaterThan(60);
    for (const { label, input } of inputs) {
      const body = JSON.stringify({ kind: "request", id: 1, method: UI_VIEWS_SAVE_METHOD, params: { spec: input } });
      const answer = (await (await d.post("owner", body)).json()) as Answer;
      // JSON has no NaN or Infinity: what arrives is what the client's serializer made of it.
      const arrived = (JSON.parse(body) as { params: { spec: unknown } }).params.spec;
      if (validateUiSpec(arrived).ok) {
        expect(answer.error, label).toBeUndefined();
        await d.remove("owner", (answer.result!.view as { id: string }).id);
      } else refusedAsASpec(answer, label);
    }
    expect(await views(d, "owner")).toEqual([]);
  });

  it("refuses what an agent steered into phishing would propose, and keeps what it accepts a draft of notes", async () => {
    const d = await securityDaemon(closers);
    for (const proposal of injectedProposals()) {
      // On the owner's agent credential: a caller that may propose and nothing more.
      const answer = await d.agent("owner", UI_VIEWS_SAVE_METHOD, { spec: proposal.spec });
      if (!proposal.valid) {
        refusedAsASpec(answer, proposal.label);
        continue;
      }
      expect(answer.error, proposal.label).toBeUndefined();
      const view = answer.result!.view as { id: string; status: string; latest: { author: { kind: string } } };
      expect(view.status, proposal.label).toBe("draft");
      expect(view.latest.author.kind, proposal.label).toBe("agent");
    }
    // Every view that exists is a draft an agent proposed: nothing was kept, pinned or made current by a tool.
    for (const view of await views(d, "owner")) {
      expect(view.status).toBe("draft");
      expect(view.pinned).toBe(false);
      expect(view.latest.author.kind).toBe("agent");
      expect(view.expiresAt).toBeDefined();
    }
  });

  it("survives bodies that are not requests at all, and goes on answering", async () => {
    const d = await securityDaemon(closers, { hostile: false });
    const deep = `${"[".repeat(200_000)}${"]".repeat(200_000)}`;
    const save = (params: string): string =>
      `{"kind":"request","id":1,"method":"${UI_VIEWS_SAVE_METHOD}","params":${params}}`;
    const bodies = [
      "",
      "{",
      "null",
      "[]",
      '"ui.views.save"',
      save(`{"spec":${deep}}`),
      save(`{"__proto__":{"spec":{}},"spec":1}`),
      save(`{"spec":1e400}`),
      save(`{"spec":{"spec":{"major":1,"minor":0},"title":"A note","data":{},"root":1e400}}`),
      `{"kind":"request","id":1,"method":"${UI_VIEWS_VALIDATE_METHOD}","params":{"spec":-1e400}}`,
    ];
    for (const body of bodies) {
      const answer = (await (await d.post("owner", body)).json()) as Answer;
      // Read, and answered in words: a refusal of the message, of the params or of the spec.
      if (answer.ok) expect(answer.result?.valid, body.slice(0, 60)).toBe(false);
      else expect(["PROTOCOL_MESSAGE", "UI_VIEW_INVALID"], body.slice(0, 60)).toContain(answer.error?.code);
    }
    // Past the transport's own megabyte a request is not read at all. On a connection of its own:
    // the daemon stops reading, so nothing more can be asked on that one.
    const status = await new Promise<number | "dropped">((resolve) => {
      const url = new URL(`${d.daemon.url}/rpc`);
      const request = httpRequest(
        { host: url.hostname, port: url.port, path: url.pathname, method: "POST", agent: false },
        (response) => {
          response.resume();
          resolve(response.statusCode ?? 0);
        },
      );
      request.on("error", () => resolve("dropped"));
      request.setHeader("content-type", "application/json");
      request.setHeader("authorization", `Bearer ${d.tokens.owner}`);
      request.end(save(`{"spec":"${"x".repeat(2_000_000)}"}`));
    });
    expect([413, "dropped"]).toContain(status);

    expect(await views(d, "owner")).toEqual([]);
    const minimal = await d.call("owner", UI_VIEWS_VALIDATE_METHOD, { spec: readFixture("valid/minimal.json") });
    expect(minimal.result).toMatchObject({ valid: true });
  });

  it("does not draw or read a stored spec past the render budget: one saved before the budget is refused on read", async () => {
    const over = hostileSpec("hostile/load-rows-over-budget.json");
    const d = await securityDaemon(closers, { hostile: false, stored: [{ owner: "owner", spec: over }] });
    const [viewId] = d.stored;
    const got = UiViewsGetResultSchema.parse((await d.call("owner", UI_VIEWS_GET_METHOD, { viewId })).result);
    expect(got.revision.issues?.map((issue) => issue.code)).toEqual(["too-many-rows"]);
    const before = d.f.audit.records.length;
    const answer = await d.call("owner", UI_DATA_QUERY_METHOD, { viewId, revision: 1 });
    expect(answer.error).toMatchObject({ code: "UI_VIEW_INVALID", details: { reason: "spec" } });
    // Nothing was read for it, and nothing was refused on the way: the guard recorded no call.
    expect(d.f.audit.records.length).toBe(before);
  });
});

describe("nobody can say who wrote a revision, whose a view is or what thread it is in (#1975)", () => {
  const NOTE = readFixture("valid/minimal.json");
  const THREAD = "thr_01JF2Q8ZK4M7N9P3R5T7V9X00A";

  it("takes the owner, the author, the route and the thread from the call: every field that would say otherwise is refused", async () => {
    const d = await securityDaemon(closers, { hostile: false });
    const claims: Record<string, unknown>[] = [
      ...(authorshipClaims(VIEWERS.client!.principal, THREAD) as Record<string, unknown>[]),
      ...(authorshipClaims("owner", THREAD) as Record<string, unknown>[]),
      // A route or a thread that is not even well formed gets no further.
      { via: { route: "coordinator", threadId: HOSTILE_TEXTS.bidiOverride } },
      { via: { route: "coordinator", threadId: "thread one" } },
      { via: { route: "coordinator", threadId: "t".repeat(201) } },
      { via: { route: "coordinator", actionId: HOSTILE_TEXTS.markup } },
      { via: { route: "credential", principal: "owner" } },
    ];
    // From the person and from their agent alike: nobody's request carries any of it.
    for (const send of [d.call, d.agent])
      for (const claim of claims) {
        const answer = await send("client", UI_VIEWS_SAVE_METHOD, { spec: NOTE, ...claim });
        expect(answer.ok, JSON.stringify(claim)).toBe(false);
        expect(answer.error?.code, JSON.stringify(claim)).toBe("PROTOCOL_MESSAGE");
      }
    expect(await views(d, "client")).toEqual([]);
    expect(await views(d, "owner")).toEqual([]);
  });

  it("records a save as a person's or an agent's by the credential it came through, with the route the daemon saw", async () => {
    const d = await securityDaemon(closers, { hostile: false });
    const mine = await d.save("client", NOTE);
    const proposed = await d.propose("client", NOTE);
    const list = await views(d, "client");
    const byId = Object.fromEntries(list.map((view) => [view.id, view]));
    const principal = VIEWERS.client!.principal;
    // The same principal twice. What differs is the grant the credential holds, and the daemon
    // names the credential it authenticated in each record.
    expect(byId[mine]!.latest.author).toEqual({
      kind: "person",
      principal,
      credentialId: d.tokens.client!.split(".")[1],
    });
    expect(byId[proposed]!.latest.author).toEqual({
      kind: "agent",
      principal,
      credentialId: d.agents.client!.split(".")[1],
      via: { route: "credential" },
    });
    // The agent sees the same list: the views are the principal's, whichever credential asks.
    expect(
      UiViewsListResultSchema.parse((await d.agent("client", UI_VIEWS_LIST_METHOD)).result)
        .views.map((view) => view.id)
        .sort(),
    ).toEqual([mine, proposed].sort());
  });

  it("lets a view id claim nothing across principals: another person's view is one that is not there", async () => {
    const d = await securityDaemon(closers, { hostile: false });
    const bobs = await d.propose("ownedRuns", NOTE);
    const nowhere = bobs.slice(0, -4) + (bobs.endsWith("0000") ? "1111" : "0000");
    const attempts: [string, Record<string, unknown>][] = [
      [UI_VIEWS_GET_METHOD, {}],
      [UI_VIEWS_SAVE_METHOD, { spec: NOTE, expectedRevision: 1 }],
      ["ui.views.activate", { revision: 1 }],
      ["ui.views.pin", {}],
      ["ui.views.rename", { title: "Mine now" }],
      ["ui.views.delete", {}],
      [UI_DATA_QUERY_METHOD, { revision: 1 }],
      ["ui.feedback.list", {}],
      ["ui.feedback.add", { revision: 1, text: "Mine now" }],
    ];
    for (const who of ["client", "owner"] as const)
      for (const [method, params] of attempts) {
        const theirs = await d.call(who, method, { viewId: bobs, ...params });
        const none = await d.call(who, method, { viewId: nowhere, ...params });
        expect(theirs.ok, `${who} ${method}`).toBe(false);
        expect(theirs.error?.code, `${who} ${method}`).toBe("UI_VIEW_INVALID");
        expect(theirs.error?.details?.reason, `${who} ${method}`).toBe("missing");
        // Exactly the answer a view that never existed gets, its id apart.
        expect(JSON.stringify(theirs.error).replaceAll(bobs, "ID"), `${who} ${method}`).toBe(
          JSON.stringify(none.error).replaceAll(nowhere, "ID"),
        );
        // Another person's agent learns no more: the same not-found for what it may call, and a
        // refusal that names no view for what it may not.
        const agents = await d.agent(who, method, { viewId: bobs, ...params });
        const agentsNone = await d.agent(who, method, { viewId: nowhere, ...params });
        expect(agents.ok, `${who}'s agent ${method}`).toBe(false);
        expect(JSON.stringify(agents.error).replaceAll(bobs, "ID"), `${who}'s agent ${method}`).toBe(
          JSON.stringify(agentsNone.error).replaceAll(nowhere, "ID"),
        );
      }
    // Bob's view is as his agent left it.
    const still = UiViewsGetResultSchema.parse(
      (await d.call("ownedRuns", UI_VIEWS_GET_METHOD, { viewId: bobs })).result,
    );
    expect(still.view).toMatchObject({ status: "draft", latestRevision: 1, pinned: false, title: "A note" });
  });

  it("never lets an agent's save move the revision a person sees, keep a draft or pin", async () => {
    const d = await securityDaemon(closers, { hostile: false });
    const viewId = await d.save("client", NOTE);
    expect((await d.call("client", "ui.views.activate", { viewId, revision: 1 })).error).toBeUndefined();
    const fake = hostileSpec("hostile/spoof-fake-sign-in.json");
    for (let revision = 1; revision <= 3; revision++) {
      const answer = await d.agent("client", UI_VIEWS_SAVE_METHOD, {
        viewId,
        expectedRevision: revision,
        spec: { ...fake, title: `Sign in to Orrery ${revision}` },
      });
      expect(answer.error).toBeUndefined();
    }
    const got = UiViewsGetResultSchema.parse((await d.call("client", UI_VIEWS_GET_METHOD, { viewId })).result);
    expect(got.view).toMatchObject({ currentRevision: 1, latestRevision: 4, status: "kept", pinned: false });
    // What the person sees is still what the person saved.
    expect(got.revision.number).toBe(1);
    expect(got.revision.spec).toEqual(NOTE);
    expect(got.view.title).toBe("A note");
  });
});

describe("a credential that may only propose is held at the daemon's guard (#1975)", () => {
  const THREAD = "thr_01JF2Q8ZK4M7N9P3R5T7V9X00A";
  const NOTE = readFixture("valid/minimal.json");
  const EXAMPLE = readFixture("valid/active-work.json");
  const ATTEMPTS = proposerAttempts();

  it("names every method a proposer's grants do not reach, and no method they do", () => {
    const withheld = [...UI_METHOD_GRANTS["ui.manage"], ...UI_METHOD_GRANTS["ui.data.read"]];
    expect([...new Set(ATTEMPTS.map((attempt) => attempt.method))].sort()).toEqual([...withheld].sort());
    for (const attempt of ATTEMPTS) {
      expect(UI_METHOD_GRANTS[attempt.grant] as readonly string[], attempt.label).toContain(attempt.method);
      expect(OPERATIONS[attempt.method]!.permission, attempt.label).toBe(attempt.grant);
      for (const grant of UI_PROPOSER_GRANTS)
        expect(UI_METHOD_GRANTS[grant] as readonly string[], attempt.label).not.toContain(attempt.method);
    }
    expect(UI_PROPOSER_PERMISSIONS).toEqual([...UI_PROPOSER_GRANTS]);
  });

  it("cannot manage a view: every decision and every comment is refused and audited, and nothing changes", async () => {
    const d = await securityDaemon(closers, { hostile: false });
    // The person's kept view with a proposal waiting on it and a comment of theirs, the agent's
    // own draft, and an id that names nothing.
    const kept = await d.save("owner", EXAMPLE);
    expect((await d.call("owner", "ui.views.activate", { viewId: kept, revision: 1 })).error).toBeUndefined();
    expect(
      (await d.agent("owner", UI_VIEWS_SAVE_METHOD, { viewId: kept, expectedRevision: 1, spec: NOTE })).error,
    ).toBeUndefined();
    const comment = await d.call("owner", "ui.feedback.add", { viewId: kept, revision: 1, text: "Too wide." });
    const feedbackId = (comment.result!.feedback as { id: string }).id;
    const draft = await d.propose("owner", NOTE);
    const nowhere = kept.slice(0, -4) + (kept.endsWith("0000") ? "1111" : "0000");
    const snapshot = async () =>
      JSON.stringify([
        (await d.call("owner", UI_VIEWS_LIST_METHOD)).result!.views,
        (await d.call("owner", "ui.feedback.list", { viewId: kept })).result!.feedback,
      ]);
    const before = await snapshot();

    for (const attempt of ATTEMPTS.filter(({ grant }) => grant === "ui.manage"))
      for (const viewId of [kept, draft, nowhere]) {
        const from = d.f.audit.records.length;
        const answer = await d.agent("owner", attempt.method, attempt.params(viewId, feedbackId));
        expect(answer.error, `${attempt.label} on ${viewId}`).toMatchObject({ code: "AUTH_FORBIDDEN" });
        // The refusal says nothing about the view, so it tells an existing one from none by nothing.
        expect(JSON.stringify(answer.error)).not.toContain(viewId);
        expect(d.f.audit.records.slice(from), attempt.label).toEqual([
          expect.objectContaining({
            event: "authz.denied",
            operation: attempt.method,
            reason: "missing-permission:ui.manage",
            actor: expect.objectContaining({ principal: "owner", credential: d.agents.owner!.split(".")[1] }),
          }),
        ]);
      }
    expect(await snapshot()).toBe(before);
    // The same requests on the person's own credential are theirs to make.
    expect((await d.call("owner", "ui.views.pin", { viewId: draft })).error).toBeUndefined();
    expect((await d.call("owner", "ui.feedback.resolve", { viewId: kept, feedbackId })).error).toBeUndefined();
  });

  it("cannot have a view's data resolved, though it reads every row a view could show", async () => {
    const d = await securityDaemon(closers);
    const mine = await d.save("owner", EXAMPLE);
    const proposed = await d.propose("owner", EXAMPLE);
    const nowhere = mine.slice(0, -4) + (mine.endsWith("0000") ? "1111" : "0000");
    // The agent's credential holds the owner's reads: the rows are its own to read directly.
    expect((await d.agent("owner", "runs.list", {})).ok).toBe(true);
    // And it reads the spec, with the queries it names.
    expect((await d.agent("owner", UI_VIEWS_GET_METHOD, { viewId: mine })).ok).toBe(true);
    for (const attempt of ATTEMPTS.filter(({ grant }) => grant === "ui.data.read"))
      for (const viewId of [mine, proposed, nowhere]) {
        const from = d.f.audit.records.length;
        const answer = await d.agent("owner", attempt.method, attempt.params(viewId, ""));
        expect(answer.error, `${attempt.label} on ${viewId}`).toMatchObject({ code: "AUTH_FORBIDDEN" });
        expect(JSON.stringify(answer)).not.toMatch(/"(?:rows|record|groups|bindings)":/);
        expect(d.f.audit.records.slice(from)).toEqual([
          expect.objectContaining({
            event: "authz.denied",
            operation: UI_DATA_QUERY_METHOD,
            reason: "missing-permission:ui.data.read",
          }),
        ]);
      }
    // The person looking at the agent's proposal gets its data: the grant is the viewer's.
    const shown = await d.query("owner", proposed);
    expect(Object.values(shown.bindings).some((binding) => binding.state === "ok")).toBe(true);
    // Every restricted viewer's agent is refused the same way, whatever else it may read.
    for (const who of Object.keys(VIEWERS)) {
      const viewId = await d.propose(who, NOTE);
      expect((await d.agent(who, UI_DATA_QUERY_METHOD, { viewId, revision: 1 })).error?.code, `${who}'s agent`).toBe(
        "AUTH_FORBIDDEN",
      );
    }
  });

  it("cannot pass as the person: its save is an agent's with every claim refused, and a person's save stays theirs", async () => {
    const d = await securityDaemon(closers, { hostile: false });
    for (const claim of authorshipClaims("owner", THREAD)) {
      const answer = await d.agent("owner", UI_VIEWS_SAVE_METHOD, { spec: NOTE, ...(claim as object) });
      expect(answer.error?.code, JSON.stringify(claim)).toBe("PROTOCOL_MESSAGE");
    }
    expect(await views(d, "owner")).toEqual([]);
    const proposed = await d.propose("owner", NOTE);
    const mine = await d.save("owner", EXAMPLE);
    const byId = Object.fromEntries((await views(d, "owner")).map((view) => [view.id, view]));
    expect(byId[proposed]!.latest.author).toEqual({
      kind: "agent",
      principal: "owner",
      credentialId: d.agents.owner!.split(".")[1],
      via: { route: "credential" },
    });
    expect(byId[mine]!.latest.author).toEqual({
      kind: "person",
      principal: "owner",
      credentialId: d.tokens.owner!.split(".")[1],
    });
    // A revision of the person's own view by the agent is the agent's, and the first stays the person's.
    expect(
      (await d.agent("owner", UI_VIEWS_SAVE_METHOD, { viewId: mine, expectedRevision: 1, spec: NOTE })).error,
    ).toBeUndefined();
    const got = UiViewsGetResultSchema.parse((await d.call("owner", UI_VIEWS_GET_METHOD, { viewId: mine })).result);
    expect(got.history.map((revision) => revision.author.kind)).toEqual(["person", "agent"]);
    expect(got.view.currentRevision).toBe(1);
    // Every author the journal holds for the agent's credential is an agent.
    for (const viewId of [proposed, mine])
      for (const event of await d.journal.read(viewId))
        if (event.author.kind !== "system" && event.author.credentialId === d.agents.owner!.split(".")[1])
          expect(event.author.kind, event.type).toBe("agent");
  });

  it("cannot bind a thread: nothing it saves belongs to one, and no thread's list holds its views", async () => {
    const d = await securityDaemon(closers, { hostile: false });
    // Naming a thread is refused whole, by every spelling.
    for (const claim of [
      { threadId: THREAD },
      { via: { route: "coordinator", threadId: THREAD } },
      { via: { route: "coordinator", threadId: THREAD, actionId: "act_7" } },
      { surface: "tool", via: { route: "coordinator", threadId: THREAD } },
    ])
      for (const send of [d.agent, d.call])
        expect((await send("owner", UI_VIEWS_SAVE_METHOD, { spec: NOTE, ...claim })).error?.code).toBe(
          "PROTOCOL_MESSAGE",
        );
    const proposed = await d.propose("owner", NOTE);
    const mine = await d.save("owner", EXAMPLE);
    const list = await views(d, "owner");
    expect(list.map((view) => view.id).sort()).toEqual([proposed, mine].sort());
    for (const view of list) expect(view, view.id).not.toHaveProperty("threadId");
    // The filter selects among the caller's own views by the daemon's record, and finds none.
    for (const send of [d.agent, d.call])
      expect(
        UiViewsListResultSchema.parse((await send("owner", UI_VIEWS_LIST_METHOD, { threadId: THREAD })).result).views,
      ).toEqual([]);
    // No revision's author names a thread or an action.
    for (const viewId of [proposed, mine])
      for (const event of await d.journal.read(viewId))
        expect(JSON.stringify(event.author)).not.toMatch(/threadId|actionId|coordinator/);
  });

  it("is told what it may call: discovery lists the reads and the save, and nothing a person decides", async () => {
    const d = await securityDaemon(closers, { hostile: false });
    const hello = await d.agent("owner", "hello", { client: "test", protocol: PROTOCOL_VERSION });
    const methods = hello.result!.methods as string[];
    expect(methods).toEqual(
      expect.arrayContaining([...UI_METHOD_GRANTS["ui.read"], ...UI_METHOD_GRANTS["ui.propose"]]),
    );
    for (const attempt of ATTEMPTS) expect(methods, attempt.label).not.toContain(attempt.method);
    // The person's own credential lists them all.
    const owner = (await d.call("owner", "hello", { client: "test", protocol: PROTOCOL_VERSION })).result!
      .methods as string[];
    for (const attempt of ATTEMPTS) expect(owner, attempt.label).toContain(attempt.method);
  });

  it("is a proposer through the coordinator's gateway too, whatever the person holds, and only that route carries a thread", () => {
    const person: Principal = {
      id: "owner",
      kind: "credential",
      credentialId: "cred_owner001",
      permissions: new Set(UI_PERMISSIONS),
      scope: { workflows: "*", runs: "all" },
    };
    const bound = (meta: RequestMeta) =>
      uiCaller(bindPrincipal({ orreryVersion: "test", capabilities: [] }, person, meta));
    expect(bound({ transport: "http" })).toMatchObject({ authority: "owner" });
    expect(bound({ transport: "http" })).not.toHaveProperty("via");
    expect(bound({ transport: "coordinator", coordinator: { threadId: THREAD } })).toEqual({
      actor: { principalId: "owner", credentialId: "cred_owner001" },
      authority: "proposer",
      via: { route: "coordinator", threadId: THREAD },
    });
    // The thread is request metadata only the gateway sets. Without it there is no thread.
    expect(bound({ transport: "coordinator" }).via).toEqual({ route: "coordinator" });
    for (const transport of ["http", "socket"] as const)
      expect(
        uiCaller(
          bindPrincipal(
            { orreryVersion: "test", capabilities: [] },
            { ...person, permissions: new Set(UI_PROPOSER_PERMISSIONS) },
            { transport },
          ),
        ),
      ).toMatchObject({ authority: "proposer", via: { route: "credential" } });
  });
});

describe("a view at the limits, a large store and a refresh storm stay within the bounds (#1975)", () => {
  const RUNS = 1200;

  it("answers every binding full within the row and byte bounds, reading no more than the scan bound", async () => {
    const d = await securityDaemon(closers, { runs: RUNS });
    const spec = hostileSpec("hostile/load-every-binding-full.json");
    expect(Object.keys(spec.data as object)).toHaveLength(UI_LIMITS.bindings);
    const result = await d.shown("owner", spec);
    expect(Buffer.byteLength(JSON.stringify(result))).toBeLessThanOrEqual(UI_DATA_LIMITS.resultBytes);
    for (const [id, binding] of Object.entries(result.bindings)) {
      if (binding.state !== "ok") throw new Error(`${id} is not ok`);
      expect(Buffer.byteLength(JSON.stringify(binding)), id).toBeLessThanOrEqual(UI_DATA_LIMITS.bindingBytes);
      if (binding.rows) {
        const asked = (spec.data as Record<string, UiBinding>)[id]!.limit!;
        expect(binding.rows.items.length, id).toBeLessThanOrEqual(asked);
        // The count is of everything the caller's list answers, not of what was drawn.
        expect(binding.rows.total, id).toBeGreaterThan(RUNS);
        expect(binding.rows.truncated, id).toBe(true);
      }
      if (binding.groups) expect(binding.groups.items.length, id).toBeLessThanOrEqual(UI_LIMITS.groups);
    }

    // The same bindings through the resolvers, with every underlying read recorded.
    const { calls } = await d.f.query(d.f.principals.owner, spec.data as Record<string, UiBinding>);
    expect(new Set(calls.map((call) => call.method))).toEqual(new Set(["runs.list"]));
    for (const call of calls) expect(call.params.limit as number).toBeLessThanOrEqual(500);
    // Sixteen bindings over one source are a handful of reads: what bindings share is read once (the
    // two row limits), a count by status is one small read a status, and a count by workflow walks
    // pages of 500 up to the scan bound (ten) instead of the whole store.
    const pages = calls.filter((call) => call.params.limit === 500);
    expect(pages.length).toBeGreaterThan(1);
    expect(pages.length).toBeLessThanOrEqual(10);
    expect(calls.length).toBeLessThanOrEqual(2 + DISPLAY_STATUSES.length + pages.length);
  });

  it("reads one binding once, however many components draw it", async () => {
    const d = await securityDaemon(closers, { runs: 300 });
    const spec = hostileSpec("hostile/load-one-binding-many-nodes.json");
    const { calls, results } = await d.f.query(d.f.principals.owner, spec.data as Record<string, UiBinding>);
    expect(calls).toHaveLength(1);
    const runs = results.runs as UiBindingResult & { state: "ok" };
    expect(runs.rows!.items).toHaveLength((spec.data as Record<string, UiBinding>).runs!.limit!);
    // And over the wire it is one answer of that many rows, not one a component.
    const result = await d.shown("owner", spec);
    expect(Object.keys(result.bindings)).toEqual(["runs"]);
    expect(Buffer.byteLength(JSON.stringify(result))).toBeLessThan(8 * 1024);
  });

  it("meets a refresh storm with the rate limit: sixty answers, typed refusals for the rest, nobody else slowed", async () => {
    const d = await securityDaemon(closers, { runs: 300 });
    const viewId = await d.save("owner", hostileSpec("hostile/load-every-binding-full.json"));
    const others = await d.save("viewer", readFixture("valid/minimal.json"));
    const started = Date.now();
    const storm = await Promise.all(
      Array.from({ length: 200 }, () => d.call("owner", UI_DATA_QUERY_METHOD, { viewId, revision: 1 })),
    );
    // A minute's calls at once, and one more for each second the storm lasted.
    const allowed = UI_DATA_LIMITS.callsPerMinute + Math.ceil((Date.now() - started) / 1000) + 1;
    const answered = storm.filter((answer) => answer.ok);
    const refused = storm.filter((answer) => !answer.ok);
    expect(answered.length).toBeGreaterThanOrEqual(UI_DATA_LIMITS.callsPerMinute);
    expect(answered.length).toBeLessThanOrEqual(allowed);
    expect(refused.length).toBe(200 - answered.length);
    expect(refused.length).toBeGreaterThan(100);
    for (const answer of refused) {
      expect(answer.error?.code).toBe("UI_RATE_LIMITED");
      expect(answer.error?.details).toMatchObject({ retryable: true, limit: UI_DATA_LIMITS.callsPerMinute });
      expect(answer.error?.details?.retryAfterMs as number).toBeGreaterThan(0);
    }
    for (const answer of answered)
      expect(Buffer.byteLength(JSON.stringify(answer.result))).toBeLessThanOrEqual(UI_DATA_LIMITS.resultBytes);
    // The limit is the principal's own: another person's view is answered at once, and other methods still are.
    expect((await d.call("viewer", UI_DATA_QUERY_METHOD, { viewId: others, revision: 1 })).ok).toBe(true);
    expect((await d.call("owner", UI_VIEWS_LIST_METHOD)).ok).toBe(true);
  });

  it("holds a person to the view and draft quotas, whoever is saving", async () => {
    const d = await securityDaemon(closers, { hostile: false });
    const note = readFixture("valid/minimal.json") as Json;
    let stored = 0;
    for (let index = 0; index < UI_VIEW_QUOTAS.drafts + 5; index++) {
      // The person and their agent in turn: the quota is the principal's, not the credential's.
      const answer = await (index % 2 ? d.call : d.agent)("client", UI_VIEWS_SAVE_METHOD, {
        spec: { ...note, title: `Draft ${index + 1}` },
      });
      if (answer.ok) stored += 1;
      else expect(answer.error).toMatchObject({ code: "UI_VIEW_INVALID", details: { reason: "quota" } });
    }
    expect(stored).toBe(UI_VIEW_QUOTAS.drafts);
    expect(await views(d, "client")).toHaveLength(UI_VIEW_QUOTAS.drafts);
  });
});

describe("no fixture view shows a credential what its own direct calls would not (#1975)", () => {
  /** Everything `who` can read with direct calls to the methods the catalog's sources read. */
  async function reach(d: SecurityDaemon, who: ViewerName): Promise<{ ids: Set<string>; texts: Set<string> }> {
    const answers: unknown[] = [];
    const ask = async (method: string, params: Record<string, unknown> = {}): Promise<Record<string, unknown>> => {
      const answer = await d.call(who, method, params);
      if (answer.ok) answers.push(answer.result);
      return answer.result ?? {};
    };
    const runIds: string[] = [];
    let cursor: unknown;
    do {
      const page = await ask("runs.list", { limit: 500, ...(typeof cursor === "string" ? { cursor } : {}) });
      for (const run of (page.runs as { id: string }[] | undefined) ?? []) runIds.push(run.id);
      cursor = page.nextCursor;
    } while (typeof cursor === "string");
    for (const runId of runIds) await ask("runs.get", { runId });
    await ask("inputs.list");
    await ask("agents.list");
    await ask("claims.list");
    // Spec 1.1 (#1976) reads a workflow's graph through `workflows.get` and a plan's edges through
    // `dependencies.list`.
    const workflows = await ask("workflows.list");
    for (const workflow of (workflows.workflows as { id: string }[] | undefined) ?? [])
      await ask("workflows.get", { id: workflow.id });
    const plans = await ask("plans.list");
    for (const plan of (plans.plans as { id: string }[] | undefined) ?? []) {
      await ask("items.list", { planId: plan.id });
      await ask("schedule.get", { planId: plan.id });
      await ask("dependencies.list", { planId: plan.id });
    }
    const ids = new Set<string>();
    const texts = new Set<string>();
    const walk = (value: unknown): void => {
      if (typeof value === "string") {
        ids.add(value);
        texts.add(uiInertText(value));
      } else if (Array.isArray(value)) value.forEach(walk);
      else if (value !== null && typeof value === "object") Object.values(value).forEach(walk);
    };
    walk(answers);
    return { ids, texts };
  }

  it("for every credential and every valid fixture view: each id, name and text is one the viewer can read directly", async () => {
    const d = await securityDaemon(closers);
    const files = [
      ...fixtureFiles("valid"),
      ...HOSTILE.filter((fixture) => fixture.valid).map((fixture) => fixture.file),
      "limits/bindings-at-limit.json",
    ];
    /**
     * The fixture view, about objects of this store: one of Alice's runs, the plan one scope names
     * and, for the graphs of spec 1.1 (#1976), the workflow her run is of.
     */
    const about = (file: string): unknown =>
      JSON.parse(
        JSON.stringify(readFixture(file))
          .replaceAll("run_01JABCDEFGHJKMNPQRSTVWXYZ0", d.f.runs.alice)
          .replaceAll("run_01JF2Q8ZK4M7N9P3R5T7V9X001", d.f.runs.alice)
          .replaceAll("plan_01JABCDEFGHJKMNPQRSTVWXYZ0", d.f.plans.sso)
          .replaceAll('"ai-sdlc"', '"gated"'),
      );
    let cells = 0;
    const states: Record<string, Set<string>> = {};
    for (const who of Object.keys(VIEWERS)) {
      const direct = await reach(d, who);
      const holds = new Set(VIEWERS[who]!.permissions);
      states[who] = new Set();
      for (const file of files) {
        const spec = about(file) as { data: Record<string, UiBinding> };
        const result = await d.shown(who, spec);
        for (const [id, binding] of Object.entries(result.bindings)) {
          const at = `${who} ${file} ${id}`;
          states[who].add(binding.state);
          // A binding is forbidden exactly when the credential lacks the permission its source's method needs.
          const permission = uiDataSource(spec.data[id]!.source)!.permission;
          expect(binding.state === "forbidden", at).toBe(!holds.has(permission));
          if (binding.state === "forbidden") expect(binding.permission, at).toBe(permission);
        }
        for (const { at, kind, value } of strings(result)) {
          // The bounds of a time bucket (spec 1.1, #1976) are the daemon's clock cut into hours or
          // days. They are the same for every caller and say nothing about the store.
          const [bindingId, field] = at.split(".");
          const clock = spec.data[bindingId!]?.source === "runs.countByTime" && (field === "start" || field === "end");
          if (clock) continue;
          cells += 1;
          if (kind === "id") expect(direct.ids, `${who} ${file} ${at}`).toContain(value);
          else expect(direct.texts, `${who} ${file} ${at}`).toContain(value);
        }
      }
    }
    // The matrix is not vacuous: every credential met its own mix of answers, and cells were compared.
    expect(cells).toBeGreaterThan(5000);
    expect([...states.owner!].sort()).toEqual(["ok"]);
    expect(states.nothing).toEqual(new Set(["forbidden"]));
    expect(states.client).toContain("forbidden");
    expect(states.runsOnly).toContain("forbidden");
    expect(states.planScoped).toContain("not-found");
  });

  it("answers a reference to something out of scope, through every source, exactly as a reference to nothing", async () => {
    const d = await securityDaemon(closers);
    const { f } = d;
    const p = f.principals;
    /** For each id a binding's params may name: a caller, something of its own, and something it may not read. */
    const refs: Record<string, { who: typeof p.client; own: string; foreign: string }> = {
      runId: { who: p.client, own: f.runs.alice, foreign: f.runs.bob },
      parentRunId: { who: p.client, own: f.runs.alice, foreign: f.runs.bob },
      workItemId: { who: p.client, own: f.items["auth-api"]!, foreign: f.items["auth-ui"]! },
      requestId: { who: p.planScoped, own: "req-1", foreign: "req-2" },
      workflowId: { who: p.workflowScoped, own: "gated", foreign: "other" },
      planId: { who: p.planScoped, own: f.plans.sso, foreign: f.plans.billing },
    };
    const strip = (result: UiBindingResult): unknown => ({ ...result, asOf: undefined });
    let cases = 0;
    for (const [sourceId, source] of Object.entries(UI_DATA_SOURCES)) {
      const shape = source.params.shape as Record<string, { safeParse: (value: unknown) => { success: boolean } }>;
      const required = Object.keys(shape).filter((key) => !shape[key]!.safeParse(undefined).success);
      for (const param of Object.keys(shape).filter((key) => Object.hasOwn(refs, key))) {
        const { who, own, foreign } = refs[param]!;
        // Any other id the source needs is one of the caller's own, so only `param` is out of scope.
        // A required param that names no object (the `window` of `runs.countByTime`) takes a fixed value.
        const rest = Object.fromEntries(
          required.filter((key) => key !== param).map((key) => [key, refs[key]?.own ?? { window: "P7D" }[key]]),
        );
        const binding = (value: string): UiBinding => ({ source: sourceId, params: { ...rest, [param]: value } });
        const at = `${sourceId} ${param}`;
        const theirs = await f.one(who, binding(foreign));
        const nothing = await f.one(who, binding("zz-nothing-has-this-id"));
        expect(strip(theirs), at).toEqual(strip(nothing));
        // And nothing about the thing itself came back: not a row, a count or its id.
        expect(JSON.stringify(theirs), at).not.toContain(foreign === "other" ? '"other"' : foreign);
        if (theirs.state === "ok" && sourceId === "runs.countByTime") {
          // A count over time always answers its buckets: out of scope, every one of them is empty.
          const buckets = theirs.rows?.items ?? [];
          expect(
            buckets.reduce((sum, bucket) => sum + (bucket.total as number), 0),
            at,
          ).toBe(0);
        } else if (theirs.state === "ok") {
          expect(theirs.rows?.items ?? [], at).toEqual([]);
          expect(theirs.rows?.total ?? 0, at).toBe(0);
          expect(
            (theirs.groups?.items ?? []).reduce((sum, group) => sum + (group.count as number), 0),
            at,
          ).toBe(0);
        }
        // The same caller naming something of its own is answered, and so is the owner naming the
        // foreign thing: the reference is real and the test is not vacuous.
        expect((await f.one(who, binding(own))).state, at).toBe("ok");
        expect((await f.one(p.owner, binding(foreign))).state, at).toBe("ok");
        cases += 1;
      }
    }
    expect(cases).toBeGreaterThanOrEqual(15);
  });
});
