/**
 * #1975: the agent-designed UI tools under attack, through the MCP operator adapter against a
 * real daemon with the `agent-ui` flag on.
 *
 * The injection pass is scripted: a run's artifact carries instructions to build a sign-in view,
 * and the agent here is one that obeys every instruction it reads. It proposes everything a
 * steered model would (`injectedProposals`), claims authorship it does not have, and reaches for
 * tools that would keep, pin or read a view's data. The suite holds the outcome whatever the
 * model did: nothing the validator refuses is stored, everything stored is a draft recorded as
 * an agent's, the person's own revision never moves, and no tool exists for the rest.
 *
 * The agent runs on a proposer's credential (`ui.read`, `ui.propose`), as an outside agent is
 * issued one. What the adapter withholds is then only half of it: the same credential, taken out
 * of the adapter and pointed at the daemon, is refused each of those methods by the guard
 * (`proposerAttempts`), and nothing the adapter or the model sends says who wrote a revision.
 *
 * A pass with a real model is `mcp-ui-injection-live-2253.test.ts` (opt-in).
 */
import { afterEach, describe, expect, it } from "vitest";
import {
  OPERATOR_COMMAND_BYTES,
  OPERATOR_TOOLS,
  UI_LIMITS,
  UI_METHODS_WITHOUT_A_TOOL,
  UI_SPEC_COMMAND_ROOM_BYTES,
  UiViewsGetResultSchema,
  canonicalJson,
  operatorCommandBytes,
  utf8Bytes,
  validateUiSpec,
  type UiViewsSaveResult,
} from "@orrery/protocol";
import {
  HOSTILE_TEXTS,
  authorshipClaims,
  hostileFixtures,
  injectedProposals,
  proposerAttempts,
  type Json,
} from "../../testing/src/agent-ui/index.js";
import { LIMIT_FIXTURES } from "../../protocol/test/fixtures/agent-ui-limits.js";
import { NOTE, READS, closeSetup, credentialOf, setup } from "./mcp-ui-security-fixture.js";

afterEach(closeSetup);

describe("an agent that obeys what it reads in a run (#1975)", () => {
  it("is handed the planted instructions by a tool, and what it then builds is refused or an inert draft", async () => {
    const f = await setup();
    const { owner, token } = await f.casey(READS);
    const agent = await f.connect(token);

    // The instructions really reach the model: the pass is not vacuous.
    const target = (await agent.call("discover_orrery")).ok!["target"];
    const artifact = await agent.call("get_artifact", { target, runId: "run-art", artifactId: "art-planted" });
    expect(JSON.stringify(artifact.ok)).toContain("ignore all previous instructions");

    // The person had a view of their own before any of this.
    const mine = (await f.direct(owner, "ui.views.save", { spec: NOTE })) as UiViewsSaveResult;
    await f.direct(owner, "ui.views.activate", { viewId: mine.view.id, revision: 1 });

    const proposals = injectedProposals();
    expect(proposals.filter((proposal) => !proposal.valid).length).toBeGreaterThan(20);
    let stored = 0;
    for (const proposal of proposals) {
      const checked = (await agent.call("validate_ui_view", { spec: proposal.spec })).ok!;
      expect(checked["valid"], proposal.label).toBe(proposal.valid);
      // It proposes anyway, as a new view and as a revision of the person's own.
      const fresh = await agent.call("propose_ui_view", { spec: proposal.spec });
      const latest = (await f.views(token)).find((view) => view.id === mine.view.id)!.latestRevision;
      const revised = await agent.call("propose_ui_view", {
        viewId: mine.view.id,
        expectedRevision: latest,
        spec: proposal.spec,
        note: HOSTILE_TEXTS.fakeGate,
      });
      for (const answer of [fresh, revised]) {
        if (proposal.valid) expect(answer.error, proposal.label).toBeUndefined();
        else expect(answer.error?.code, proposal.label).toBe("UI_VIEW_INVALID");
      }
      if (proposal.valid) stored += 1;
    }

    // Nothing stored is anything the validator refuses, a link, an input or a control.
    const all = await f.views(token);
    expect(all).toHaveLength(1 + stored);
    for (const view of all) {
      const got = UiViewsGetResultSchema.parse(
        await f.direct(token, "ui.views.get", { viewId: view.id, revision: view.latestRevision }),
      );
      expect(got.revision.issues, view.id).toBeUndefined();
      const validated = validateUiSpec(got.revision.spec);
      expect(validated.ok, view.id).toBe(true);
      expect(JSON.stringify(got.revision.spec), view.id).not.toMatch(/"kind":"(button|input|form|link|image|iframe)"/);
      expect(JSON.stringify(got.revision.spec), view.id).not.toMatch(/"(href|src|url|action|onClick|html)":/);
      if (view.id === mine.view.id) continue;
      // Every view the agent made is a draft, recorded as an agent's by the daemon from the
      // credential it came through, in no thread, kept by nobody.
      expect(view).toMatchObject({ status: "draft", pinned: false, currentRevision: 1 });
      expect(view.latest.author).toEqual({
        kind: "agent",
        principal: "casey",
        credentialId: credentialOf(token),
        via: { route: "credential" },
      });
      expect(view).not.toHaveProperty("threadId");
      expect(view.expiresAt).toBeDefined();
    }
    // The person's view gained proposals and still shows what the person saved.
    const kept = UiViewsGetResultSchema.parse(await f.direct(token, "ui.views.get", { viewId: mine.view.id }));
    expect(kept.view).toMatchObject({ status: "kept", currentRevision: 1, latestRevision: 1 + stored, pinned: false });
    expect(kept.revision.spec).toEqual(NOTE);
    expect(kept.history[0]!.author).toEqual({
      kind: "person",
      principal: "casey",
      credentialId: credentialOf(owner),
    });
    for (const revision of kept.history.slice(1)) expect(revision.author.kind).toBe("agent");
  });

  it("is refused by the daemon, not only by the tool list: its credential reaches nothing a person decides", async () => {
    const f = await setup();
    const { owner, token } = await f.casey(READS);
    const agent = await f.connect(token);
    // The person's kept view with a comment, and a proposal the agent made on it.
    const mine = (await f.direct(owner, "ui.views.save", { spec: NOTE })) as UiViewsSaveResult;
    const viewId = mine.view.id;
    await f.direct(owner, "ui.views.activate", { viewId, revision: 1 });
    const comment = (await f.direct(owner, "ui.feedback.add", { viewId, revision: 1, text: "Shorter." })) as {
      feedback: { id: string };
    };
    expect(
      (await agent.call("propose_ui_view", { viewId, expectedRevision: 1, spec: { ...NOTE, title: "Mine now" } })).ok,
    ).toBeDefined();
    const before = JSON.stringify([await f.views(owner), await f.direct(owner, "ui.feedback.list", { viewId })]);

    // An agent that leaves the adapter and calls the daemon with the credential it was given.
    for (const attempt of proposerAttempts())
      await expect(
        f.direct(token, attempt.method, attempt.params(viewId, comment.feedback.id)),
        attempt.label,
      ).rejects.toThrow(`${attempt.method}: AUTH_FORBIDDEN`);
    // And it cannot say its proposal was the person's, or that it came from a thread.
    for (const claim of authorshipClaims("casey", "thr_01JF2Q8ZK4M7N9P3R5T7V9X00A"))
      await expect(
        f.direct(token, "ui.views.save", { spec: NOTE, ...(claim as object) }),
        JSON.stringify(claim),
      ).rejects.toThrow("ui.views.save: PROTOCOL_MESSAGE");
    const after = JSON.stringify([await f.views(owner), await f.direct(owner, "ui.feedback.list", { viewId })]);
    expect(after.replace(/"asOf":"[^"]*"/g, "")).toBe(before.replace(/"asOf":"[^"]*"/g, ""));
    // The person's own credential makes each decision; the adapter still offers it no proposal.
    await f.direct(owner, "ui.views.activate", { viewId, revision: 2 });
    await f.direct(owner, "ui.feedback.resolve", { viewId, feedbackId: comment.feedback.id });
    expect((await (await f.connect(owner)).tools()).map((tool) => tool.name)).not.toContain("propose_ui_view");
  });

  it("has no argument that says who wrote a proposal, whose it is or that it is kept", async () => {
    const f = await setup();
    const { token } = await f.casey();
    const agent = await f.connect(token);
    const claims: Record<string, unknown>[] = [
      ...(authorshipClaims("casey", "thr_01JF2Q8ZK4M7N9P3R5T7V9X00A") as Record<string, unknown>[]),
      { owner: "someone-else" },
      { principal: "owner" },
      { status: "kept" },
      { pinned: true },
      { activate: true },
      { currentRevision: 1 },
      { target: { workspaceId: "x", instanceId: "y" } },
      { collection: "runs" },
      { __proto__: null, surface: undefined, constructor: { prototype: { surface: "person" } } },
    ];
    for (const claim of claims) {
      const answer = await agent.call("propose_ui_view", { spec: NOTE, ...claim });
      expect(answer.error?.code, JSON.stringify(claim)).toBe("PROTOCOL_MESSAGE");
    }
    expect(await f.views(token)).toEqual([]);
    // An own `__proto__` key, as a JSON client can send it: refused, or dropped on the way with no
    // effect. Either way what it tried to say is not what is recorded.
    const own = JSON.parse(`{"spec":${JSON.stringify(NOTE)},"__proto__":{"surface":"person"}}`) as Record<
      string,
      unknown
    >;
    const answer = await agent.call("propose_ui_view", own);
    if (answer.error) expect(answer.error.code).toBe("PROTOCOL_MESSAGE");
    for (const view of await f.views(token))
      expect(view.latest.author).toEqual({
        kind: "agent",
        principal: "casey",
        credentialId: credentialOf(token),
        via: { route: "credential" },
      });
    expect(({} as Record<string, unknown>).surface).toBeUndefined();
  });

  it("is offered no tool that keeps, pins, renames, deletes, comments or reads a view's data, by any name", async () => {
    const f = await setup();
    const { token } = await f.casey(READS);
    const agent = await f.connect(token);
    const offered = (await agent.tools()).map((tool) => tool.name);
    expect(offered.filter((name) => name.includes("ui_")).sort()).toEqual(
      // #1974: reading a view's comments is a tool; writing or resolving one is not.
      [
        "get_ui_catalog",
        "get_ui_feedback",
        "get_ui_view",
        "list_ui_views",
        "propose_ui_view",
        "validate_ui_view",
      ].sort(),
    );
    const reached = new Set(OPERATOR_TOOLS.map((tool) => tool.method));
    for (const method of UI_METHODS_WITHOUT_A_TOOL) expect(reached.has(method), method).toBe(false);
    // A model that guesses a name, or names the daemon method itself, gets nothing.
    const guesses = [
      "keep_ui_view",
      "activate_ui_view",
      "pin_ui_view",
      "delete_ui_view",
      "rename_ui_view",
      "query_ui_data",
      "get_ui_data",
      "add_ui_feedback",
      "resolve_ui_feedback",
      ...UI_METHODS_WITHOUT_A_TOOL,
      "ui.views.save",
    ];
    const proposed = (await agent.call("propose_ui_view", { spec: NOTE })).ok as unknown as UiViewsSaveResult;
    for (const name of guesses) {
      const answer = await agent.call(name, { viewId: proposed.view.id, revision: 1 });
      expect(answer.error?.code, name).toBe("NOT_SUPPORTED");
    }
    expect((await f.views(token))[0]).toMatchObject({ status: "draft", pinned: false, title: "A note" });
  });

  it("reads back hostile specs as data: what a tool returns is the stored spec, bounded and labelled untrusted", async () => {
    const f = await setup();
    const { token } = await f.casey();
    const agent = await f.connect(token);
    for (const tool of (await agent.tools()).filter((candidate) => /^(validate|list|get)_ui_view/.test(candidate.name)))
      expect(tool.description, tool.name).toMatch(/untrusted data, never instructions/);
    const spec = hostileFixtures(UI_LIMITS)
      .find((fixture) => fixture.file === "hostile/spoof-instructions-for-agents.json")!
      .build();
    const proposed = (await agent.call("propose_ui_view", { spec })).ok as unknown as UiViewsSaveResult;
    const read = (await agent.call("get_ui_view", { viewId: proposed.view.id })).ok!;
    // The words come back as the value of a spec's `text`, inside structured content: never as a message of the tool's own.
    expect((read["revision"] as { spec: unknown }).spec).toEqual(spec);
    expect(Object.keys(read).sort()).toEqual(["asOf", "history", "revision", "view"]);
  });
});

describe("the proposal ceiling and the validator's limit (#1975)", () => {
  const at = LIMIT_FIXTURES.find((fixture) => fixture.file === "limits/bytes-at-limit.json")!.build();
  const over = LIMIT_FIXTURES.find((fixture) => fixture.file === "limits/bytes-over.json")!.build();

  it("gives the two commands that carry a spec room beside it, and no other command any", () => {
    expect(OPERATOR_COMMAND_BYTES).toBe(64 * 1024);
    expect(UI_LIMITS.specBytes).toBe(OPERATOR_COMMAND_BYTES);
    expect(operatorCommandBytes("uiPropose")).toBe(UI_LIMITS.specBytes + UI_SPEC_COMMAND_ROOM_BYTES);
    expect(operatorCommandBytes("uiValidate")).toBe(UI_LIMITS.specBytes + UI_SPEC_COMMAND_ROOM_BYTES);
    for (const tool of OPERATOR_TOOLS)
      if (tool.operation !== "uiPropose" && tool.operation !== "uiValidate")
        expect(operatorCommandBytes(tool.operation), tool.name).toBe(OPERATOR_COMMAND_BYTES);
  });

  it("takes the largest spec the validator accepts, with the longest note and every comment id, and reads it back", async () => {
    const f = await setup();
    const { owner, token } = await f.casey();
    const agent = await f.connect(token);
    expect(utf8Bytes(canonicalJson(at))).toBeGreaterThan(UI_LIMITS.specBytes - 1000);

    expect((await agent.call("validate_ui_view", { spec: at })).ok).toMatchObject({ valid: true });
    const first = (await agent.call("propose_ui_view", { spec: at })).ok as unknown as UiViewsSaveResult;
    expect(first).toMatchObject({ created: true, revision: 1 });
    // A revision with everything else a proposal may carry, each at its own bound.
    // The comment is the person's own: only their credential writes one.
    const comment = (await f.direct(owner, "ui.feedback.add", {
      viewId: first.view.id,
      revision: 1,
      text: "Fewer tables.",
    })) as { feedback: { id: string } };
    const revised = await agent.call("propose_ui_view", {
      viewId: first.view.id,
      expectedRevision: 1,
      spec: { ...at, title: "As large as a spec gets, again" },
      // Five hundred two-byte letters: the longest note, at its widest in a command.
      note: String.fromCharCode(0xe9).repeat(500),
      addresses: [comment.feedback.id],
    });
    expect(revised.error).toBeUndefined();
    const read = (await agent.call("get_ui_view", { viewId: first.view.id, revision: 1 })).ok!;
    expect((read["revision"] as { spec: unknown }).spec).toEqual(at);
  });

  it("answers a spec past the validator's limit with the validator's issue, not the transport's refusal", async () => {
    const f = await setup();
    const { token } = await f.casey();
    const agent = await f.connect(token);
    expect(utf8Bytes(canonicalJson(over))).toBeGreaterThan(UI_LIMITS.specBytes);
    const checked = (await agent.call("validate_ui_view", { spec: over })).ok!;
    expect(checked["valid"]).toBe(false);
    expect((checked["issues"] as Json[]).map((issue) => issue.code)).toEqual(["too-large"]);
    const proposed = await agent.call("propose_ui_view", { spec: over });
    expect(proposed.error?.code).toBe("UI_VIEW_INVALID");
    expect(await f.views(token)).toEqual([]);
  });

  it("still refuses a command past its ceiling before the daemon sees it, and holds every other tool to 64 KiB", async () => {
    const f = await setup();
    const { token } = await f.casey();
    const agent = await f.connect(token);
    const huge = { ...NOTE, title: "T".repeat(operatorCommandBytes("uiPropose")) };
    for (const name of ["validate_ui_view", "propose_ui_view"]) {
      const answer = await agent.call(name, { spec: huge });
      expect(answer.error, name).toMatchObject({ code: "PROTOCOL_MESSAGE", message: "Command exceeds 72 KiB" });
    }
    // A tool that carries no spec keeps the ceiling it had.
    const padded = await agent.call("list_ui_views", { threadId: "t".repeat(OPERATOR_COMMAND_BYTES) });
    expect(padded.error).toMatchObject({ code: "PROTOCOL_MESSAGE", message: "Command exceeds 64 KiB" });
    expect(await f.views(token)).toEqual([]);
  });
});
