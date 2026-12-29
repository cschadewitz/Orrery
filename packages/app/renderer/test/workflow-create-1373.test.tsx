// @vitest-environment happy-dom
/**
 * Creating a workflow in the app (#1373): the id arithmetic, the routes, and the Workflows
 * list's New workflow sheet, Duplicate and "Draft, not published" rows over a scripted
 * bridge. The daemon half is `packages/daemon/test/workflow-drafts-create-1373.test.ts`.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, screen, waitFor, within } from "@testing-library/react";
import type { WorkflowDraftListNewResult } from "@orrery/protocol";
import type { BridgeResult } from "../../src/bridge.js";
import type { WorkflowDraftBridge } from "../../src/workflow-draft-bridge.js";
import { uiConnectionBinding } from "../../src/ui-connection-binding.js";
import type { WorkflowStarter } from "../../src/workflow-starters.js";
import { describeApply, deriveWorkflowId, startersSupported, workflowIdProblem } from "../src/workflow/new-workflow.js";
import { launchUrl, resolveRoute, workflowsUrl } from "../src/route-table.js";
import { setReopenRefusal } from "../src/first-run/reopen-binding.js";
import { harness, installBridge, renderChrome, stubMatchMedia } from "./harness.js";
import { WORKFLOWS } from "./fixtures-workflows.js";
import { draftBridge } from "./fixtures-workflow-drafts.js";
import { movableDaemonTarget, type FakeBridge, type MovableDaemonTarget } from "./fake-bridge.js";

const teardown: (() => void)[] = [];
beforeEach(() => stubMatchMedia(1440));
afterEach(() => {
  cleanup();
  setReopenRefusal(undefined);
  while (teardown.length) teardown.pop()?.();
});

describe("the id a name gives", () => {
  it("is lower case with runs of anything else made one hyphen", () => {
    expect(deriveWorkflowId("Review loop")).toBe("review-loop");
    expect(deriveWorkflowId("  Ship it! (v2)  ")).toBe("ship-it-v2");
    expect(deriveWorkflowId("Café déjà vu")).toBe("cafe-deja-vu");
    expect(deriveWorkflowId("x".repeat(200))).toHaveLength(128);
  });

  it("names what is wrong with an id, or nothing", () => {
    const taken = new Set(["ai-sdlc"]);
    expect(workflowIdProblem("", taken)).toBe("Give the workflow an id.");
    expect(workflowIdProblem("-x", taken)).toMatch(/lower-case letters/);
    expect(workflowIdProblem("Upper", taken)).toMatch(/lower-case letters/);
    expect(workflowIdProblem("ai-sdlc", taken)).toBe("A workflow with the id 'ai-sdlc' already exists.");
    expect(workflowIdProblem("fresh", taken)).toBeUndefined();
  });

  it("offers starters only to a daemon on protocol 2.75 or later", () => {
    expect(startersSupported(undefined)).toBe(false);
    expect(startersSupported("2.30")).toBe(false);
    // main's daemons from before the configuration branch landed (#1711) are 2.42-2.74
    expect(startersSupported("2.74")).toBe(false);
    expect(startersSupported("2.75")).toBe(true);
    expect(startersSupported("3.0")).toBe(true);
    expect(startersSupported("garbage")).toBe(false);
  });

  it("says when an applied configuration needs a restart", () => {
    const status = {
      savedRevision: "r",
      activeGeneration: "g",
      activeRevision: "r",
      state: "active" as const,
      restartRequired: [],
    };
    expect(describeApply({ outcome: "applied", status, validation: { errors: [] } })).toMatchObject({
      ok: true,
      restart: false,
    });
    expect(describeApply({ outcome: "restart-required", status, validation: { errors: [] } })).toMatchObject({
      ok: true,
      restart: true,
      message: expect.stringMatching(/Restart the daemon/),
    });
    // Validated is not activated: the folder is saved, and the sheet stops to say Apply is still needed.
    expect(describeApply({ outcome: "validated", status, validation: { errors: [] } })).toMatchObject({
      ok: false,
      message: expect.stringMatching(/saved to the configuration but not applied/),
    });
    expect(
      describeApply({ outcome: "invalid", status, validation: { errors: [{ path: "workflows", message: "bad" }] } }),
    ).toMatchObject({ ok: false, message: expect.stringContaining("bad") });
  });
});

describe("the routes", () => {
  it("opens the sheet from orrery://workflows?new, and Launch work on a chosen workflow", () => {
    expect(resolveRoute(workflowsUrl(true))).toEqual({ kind: "workflows", surface: "workflows", create: true });
    expect(resolveRoute(workflowsUrl())).toEqual({ kind: "workflows", surface: "workflows" });
    expect(resolveRoute(launchUrl("ai-sdlc"))).toEqual({ kind: "launch", surface: "runs", workflowId: "ai-sdlc" });
    expect(resolveRoute(launchUrl())).toEqual({ kind: "launch", surface: "runs" });
  });
});

/** The Workflows list over a bridge that also answers `listNew` and `create`. */
async function openList(
  listNew: WorkflowDraftListNewResult,
  deepLink = "orrery://workflows",
  options: {
    starters?: readonly WorkflowStarter[];
    daemon?: string;
    created?: unknown;
    target?: MovableDaemonTarget;
    /** Set up the daemon before the surface first asks it. */
    before?: (fake: FakeBridge) => void;
  } = {},
) {
  const fake = installBridge({ deepLink });
  if (options.target) fake.bridge.daemonConnection = options.target.bridge;
  options.before?.(fake);
  teardown.push(fake.install());
  if (options.daemon !== undefined)
    fake.connect({ ...fake.bridge.connection.read(), versions: { app: "2.75", daemon: options.daemon } });
  const drafts = draftBridge(fake);
  const inner = fake.bridge.workflowDrafts!.call.bind(fake.bridge.workflowDrafts);
  const call = vi.fn(async (method: string, params: Record<string, unknown>) => {
    if (method === "workflowDrafts.listNew") return { ok: true, result: listNew };
    if (method === "workflowDrafts.create")
      return params.workflowId === "taken-on-daemon"
        ? {
            ok: false,
            error: { code: "CONFIG_INVALID", message: "A file already exists at workflows/taken-on-daemon.yaml." },
          }
        : { ok: true, result: options.created ?? {} };
    return inner(method as never, params as never);
  });
  const starters = vi.fn(async () => options.starters ?? []);
  // `call` is what reaches a daemon: main has let it through.
  fake.bridge.workflowDrafts = {
    call: (method: string, params: Record<string, unknown>, expected?: string) =>
      fake.onExpected(expected, () => call(method, params) as Promise<BridgeResult<unknown>>),
    starters,
  } as unknown as WorkflowDraftBridge;
  const h = harness();
  teardown.push(h.dispose);
  renderChrome(h);
  return { fake, call, drafts };
}

const COVERED: WorkflowDraftListNewResult = { target: { folder: "workflows", covered: true }, drafts: [] };

describe("the Workflows list", () => {
  it("lists a never-published draft as its own row, with the editor as its action", async () => {
    await openList({
      ...COVERED,
      drafts: [
        {
          workflowId: "fresh",
          name: "Fresh",
          path: "workflows/fresh.yaml",
          covered: true,
          owner: { principalId: "local", you: true },
          updatedAt: "2026-12-01T00:00:00.000Z",
        },
      ],
    });
    const row = (await screen.findByText("Draft, not published")).closest("tr")!;
    expect(row.textContent).toContain("Fresh");
    expect(row.textContent).toContain("Publishing creates workflows/fresh.yaml.");
    expect(within(row).getByRole("button", { name: "Continue editing" })).toBeTruthy();
  });

  it("creates a blank draft from the New workflow sheet and refuses a taken id first", async () => {
    const { call } = await openList(COVERED);
    fireEvent.click(await screen.findByRole("button", { name: "New workflow" }));
    const dialog = await screen.findByRole("dialog", { name: "New workflow" });
    const name = within(dialog).getByRole("textbox", { name: /Name/ });
    fireEvent.change(name, { target: { value: "AI SDLC" } });
    expect(within(dialog).getByRole<HTMLInputElement>("textbox", { name: /Id/ }).value).toBe("ai-sdlc");
    expect(dialog.textContent).toContain("workflows/ai-sdlc.yaml");
    fireEvent.click(within(dialog).getByRole("button", { name: "Create draft" }));
    expect(await within(dialog).findByText("A workflow with the id 'ai-sdlc' already exists.")).toBeTruthy();
    expect(call.mock.calls.some(([method]) => method === "workflowDrafts.create")).toBe(false);

    fireEvent.change(name, { target: { value: "Review loop" } });
    fireEvent.click(within(dialog).getByRole("button", { name: "Create draft" }));
    await waitFor(() =>
      expect(call).toHaveBeenCalledWith("workflowDrafts.create", {
        workflowId: "review-loop",
        name: "Review loop",
        from: { kind: "blank" },
      }),
    );
    await waitFor(() => expect(screen.queryByRole("dialog", { name: "New workflow" })).toBeNull());
  });

  it("cannot be dismissed while the draft is being created, then opens it", async () => {
    const { call } = await openList(COVERED);
    let finish: (value: unknown) => void = () => {};
    const inner = call.getMockImplementation()!;
    call.mockImplementation(async (method: string, params: Record<string, unknown>) =>
      method === "workflowDrafts.create"
        ? new Promise<never>((resolve) => (finish = resolve as (value: unknown) => void))
        : inner(method, params),
    );
    fireEvent.click(await screen.findByRole("button", { name: "New workflow" }));
    const dialog = await screen.findByRole("dialog", { name: "New workflow" });
    fireEvent.change(within(dialog).getByRole("textbox", { name: /Name/ }), { target: { value: "Slow one" } });
    fireEvent.click(within(dialog).getByRole("button", { name: "Create draft" }));
    await waitFor(() => expect(call.mock.calls.some(([method]) => method === "workflowDrafts.create")).toBe(true));
    const cancel = within(dialog).getByRole("button", { name: "Cancel" });
    expect(cancel.getAttribute("aria-disabled")).toBe("true");
    fireEvent.click(cancel);
    fireEvent.keyDown(document.activeElement ?? window, { key: "Escape", code: "Escape" });
    expect(screen.getByRole("dialog", { name: "New workflow" })).toBe(dialog);
    finish({ ok: true, result: {} });
    await waitFor(() => expect(screen.queryByRole("dialog", { name: "New workflow" })).toBeNull());
  });

  it("cannot be dismissed while the folder is being added to the configuration", async () => {
    const { fake } = await openList(
      { target: { folder: "workflows", covered: false, pattern: "workflows/*.yaml" }, drafts: [] },
      "orrery://workflows?new",
    );
    let read: (value: unknown) => void = () => {};
    Object.assign(fake.bridge.config, { get: vi.fn(() => new Promise((resolve) => (read = resolve))) });
    const dialog = await screen.findByRole("dialog", { name: "New workflow" });
    fireEvent.change(within(dialog).getByRole("textbox", { name: /Name/ }), { target: { value: "Fresh" } });
    fireEvent.click(within(dialog).getByRole("button", { name: "Create draft" }));
    await waitFor(() => expect(fake.bridge.config.get).toHaveBeenCalled());
    fireEvent.keyDown(document.activeElement ?? window, { key: "Escape", code: "Escape" });
    fireEvent.click(within(dialog).getByRole("button", { name: "Cancel" }));
    expect(screen.getByRole("dialog", { name: "New workflow" })).toBe(dialog);
    read({ ok: false, error: { code: "UNAVAILABLE", message: "the daemon went away" } });
    expect((await within(dialog).findByRole("alert")).textContent).toContain("the daemon went away");
    expect(within(dialog).getByRole("button", { name: "Cancel" }).getAttribute("aria-disabled")).toBeNull();
  });

  it("says the daemon's refusal in the sheet and keeps it open", async () => {
    await openList(COVERED);
    fireEvent.click(await screen.findByRole("button", { name: "New workflow" }));
    const dialog = await screen.findByRole("dialog", { name: "New workflow" });
    fireEvent.change(within(dialog).getByRole("textbox", { name: /Name/ }), { target: { value: "Taken on daemon" } });
    fireEvent.click(within(dialog).getByRole("button", { name: "Create draft" }));
    expect((await within(dialog).findByRole("alert")).textContent).toContain(
      "A file already exists at workflows/taken-on-daemon.yaml.",
    );
  });

  it("starts Duplicate from a copy of the row's workflow", async () => {
    const { call } = await openList(COVERED);
    const duplicates = await screen.findAllByRole("button", { name: "Duplicate" });
    fireEvent.click(duplicates[0]!);
    const dialog = await screen.findByRole("dialog", { name: "New workflow" });
    const from = within(dialog).getByRole<HTMLSelectElement>("combobox", { name: /Start from/ });
    expect(from.value).not.toBe("");
    fireEvent.click(within(dialog).getByRole("button", { name: "Create draft" }));
    await waitFor(() =>
      expect(call).toHaveBeenCalledWith(
        "workflowDrafts.create",
        expect.objectContaining({ from: { kind: "workflow", workflowId: from.value.replace(/^workflow:/, "") } }),
      ),
    );
  });

  it("adds the folder to the configuration first when nothing covers it", async () => {
    const { fake, call } = await openList(
      { target: { folder: "workflows", covered: false, pattern: "workflows/*.yaml" }, drafts: [] },
      "orrery://workflows?new",
    );
    const order: string[] = [];
    const get = vi.fn(async () => {
      order.push("config.get");
      return {
        ok: true as const,
        result: {
          config: { revision: "rev-1", parsed: { workflows: ["first-run/workflow.yaml"] } },
          generation: { activeGeneration: "gen-1" },
        },
      };
    });
    const set = vi.fn(async () => {
      order.push("config.set");
      return {
        ok: true as const,
        result: { document: { revision: "rev-2" }, generation: { activeGeneration: "gen-1" } },
      };
    });
    const apply = vi.fn(async () => {
      order.push("config.apply");
      return {
        ok: true as const,
        result: {
          outcome: "applied",
          status: {
            savedRevision: "rev-2",
            activeGeneration: "gen-2",
            activeRevision: "rev-2",
            state: "active",
            restartRequired: [],
          },
          validation: { errors: [] },
        },
      };
    });
    Object.assign(fake.bridge.config, { get, set, apply });
    call.mockImplementationOnce(async () => ({ ok: true, result: {} }));
    const dialog = await screen.findByRole("dialog", { name: "New workflow" });
    expect(dialog.textContent).toContain("workflows/*.yaml");
    expect(within(dialog).getByRole<HTMLInputElement>("checkbox").checked).toBe(true);
    fireEvent.change(within(dialog).getByRole("textbox", { name: /Name/ }), { target: { value: "Fresh" } });
    fireEvent.click(within(dialog).getByRole("button", { name: "Create draft" }));
    await waitFor(() => expect(apply).toHaveBeenCalled());
    // Every step names the connection the sheet was opened on.
    const opened = uiConnectionBinding(0, 1);
    expect(get).toHaveBeenCalledWith({}, opened);
    expect(set).toHaveBeenCalledWith(
      {
        document: "config",
        expectedRevision: "rev-1",
        edits: [{ kind: "insert", path: ["workflows"], index: 1, value: "workflows/*.yaml" }],
      },
      opened,
    );
    expect(apply).toHaveBeenCalledWith({ expectedRevision: "rev-2", expectedGeneration: "gen-1" }, opened);
    expect(order).toEqual(["config.get", "config.set", "config.apply"]);
  });

  it("keeps a first-run workspace reopenable with the folder it added (#2197)", async () => {
    const { order, bindConfiguration } = await registerWithFirstRun("rev-2");
    expect(bindConfiguration).toHaveBeenCalledWith("review-1");
    expect(order).toEqual(["config.set", "review", "bind", "config.apply"]);
    expect(screen.queryByText(/not bound for reopening/)).toBeNull();
  });

  it("applies, and keeps a refused bind on screen with what to do, until dismissed (#2197)", async () => {
    const { order, bindConfiguration } = await registerWithFirstRun("rev-elsewhere");
    expect(bindConfiguration).not.toHaveBeenCalled();
    // Applied all the same: one write, no second one to recover.
    expect(order).toEqual(["config.set", "review", "config.apply"]);
    const notice = await screen.findByText(/^Saved, but not bound for reopening: The configuration file changed again/);
    expect(notice.textContent).toContain("choose Review saved configuration for reopening, then bind it.");
    // The chrome's notice, not the sheet's: it outlasts the sheet and the screen.
    await waitFor(() => expect(screen.queryByRole("dialog", { name: "New workflow" })).toBeNull());
    expect(screen.getByText(/^Saved, but not bound for reopening/)).toBeTruthy();
    const banner = notice.closest("[data-reopen-binding]") as HTMLElement;
    fireEvent.click(within(banner).getByRole("button", { name: "Dismiss" }));
    expect(screen.queryByText(/not bound for reopening/)).toBeNull();
  });

  it("offers nothing to create on a managed release", async () => {
    await openList({ reason: "Workflows from a managed release are read-only here.", drafts: [] });
    await screen.findAllByRole("button", { name: "Open" });
    expect(screen.queryByRole("button", { name: "New workflow" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Duplicate" })).toBeNull();
  });

  it("starts from a standard workflow, sending its templates and naming its roles (#1377)", async () => {
    const { call } = await openList(COVERED, "orrery://workflows?new", {
      daemon: "2.75",
      starters: [STARTER],
      created: {
        created: {
          path: "workflows/my-sdlc.yaml",
          covered: true,
          templates: [
            { id: "sdlc/plan", path: "templates/sdlc/plan.md", kept: true, covered: true },
            { id: "sdlc/build", path: "templates/sdlc/build.md", kept: false, covered: true },
          ],
        },
      },
    });
    const dialog = await screen.findByRole("dialog", { name: "New workflow" });
    const from = within(dialog).getByRole<HTMLSelectElement>("combobox", { name: /Start from/ });
    await within(dialog).findByRole("option", { name: "Starter: AI SDLC (ai-sdlc)" });
    fireEvent.change(from, { target: { value: "starter:ai-sdlc" } });
    expect(dialog.textContent).toContain("planner, builder");
    expect(dialog.textContent).toContain("It brings 2 prompt templates.");
    fireEvent.change(within(dialog).getByRole("textbox", { name: /Name/ }), { target: { value: "My SDLC" } });
    fireEvent.click(within(dialog).getByRole("button", { name: "Create draft" }));
    await waitFor(() =>
      expect(call).toHaveBeenCalledWith("workflowDrafts.create", {
        workflowId: "my-sdlc",
        name: "My SDLC",
        from: { kind: "starter", starterId: "ai-sdlc", text: STARTER.text, templates: STARTER.templates },
      }),
    );
    const kept = await screen.findByRole("dialog", { name: "New workflow" });
    expect(await within(kept).findByText("sdlc/plan")).toBeTruthy();
    expect(within(kept).queryByText("sdlc/build")).toBeNull();
    expect(within(kept).getByRole("button", { name: "Open the editor" })).toBeTruthy();
  });

  it("offers no starters to an older daemon", async () => {
    await openList(COVERED, "orrery://workflows?new", { daemon: "2.74", starters: [STARTER] });
    const dialog = await screen.findByRole("dialog", { name: "New workflow" });
    expect(within(dialog).queryByRole("option", { name: /Starter:/ })).toBeNull();
  });
});

describe("an open New workflow sheet and the daemon it was opened on", () => {
  /** Another machine whose store is a copy: the same workspace, another daemon. */
  const COPY = { epoch: 2, identity: { workspaceId: "workspace", instanceId: "other" } };
  const UNCOVERED = { target: { folder: "flows", covered: false, pattern: "flows/*.yaml" }, drafts: [] };

  async function typed(listNew: WorkflowDraftListNewResult = UNCOVERED, open = "New workflow") {
    const target = movableDaemonTarget();
    const { fake, call } = await openList(listNew, "orrery://workflows", { target });
    fireEvent.click((await screen.findAllByRole("button", { name: open }))[0]!);
    const dialog = await screen.findByRole("dialog", { name: "New workflow" });
    const name = within(dialog).getByRole<HTMLInputElement>("textbox", { name: /Name/ });
    fireEvent.change(name, { target: { value: "Mine" } });
    const create = within(dialog).getByRole("button", { name: "Create draft" });
    const count = (method: string) => call.mock.calls.filter(([m]) => m === method).length;
    const saved = () => fake.calls.filter(({ method }) => method === "config.set").length;
    return { fake, call, target, dialog, name, create, count, saved };
  }

  it.each(["New workflow", "Duplicate"])(
    "creates nothing on another daemon, and says to choose %s again",
    async (open) => {
      const { target, dialog, name, create, count, saved } = await typed(UNCOVERED, open);
      await act(async () => target.move(COPY));
      expect(
        await within(dialog).findByText(
          `The daemon changed or restarted since this was opened, so it cannot be saved from here. Close this, then choose ${open} again.`,
        ),
      ).toBeTruthy();
      // The new daemon's own offer does not make the old sheet good for it.
      await waitFor(() => expect(count("workflowDrafts.listNew")).toBe(2));
      expect(create.getAttribute("aria-disabled")).toBe("true");
      expect(name.value).toBe("Mine");
      fireEvent.submit(dialog);
      await act(async () => {});
      expect([count("workflowDrafts.create"), saved()]).toEqual([0, 0]);
    },
  );

  /** The list as a daemon has it: the same id on each, under that daemon's own name. */
  const named = (name: string) => ({
    ok: true as const,
    result: { workflows: [{ ...WORKFLOWS[0]!, id: "same", name }], asOf: "2026-12-29T00:00:00.000Z" },
  });
  async function onDaemonA() {
    const target = movableDaemonTarget();
    const before = (fake: FakeBridge) => fake.script({ "workflows.list": () => named("From A") });
    const opened = await openList(COVERED, "orrery://workflows", { target, before });
    await screen.findByText("From A");
    return { ...opened, target };
  }

  it("offers another daemon's workflow for Duplicate only once that daemon has listed it", async () => {
    const { fake, call, target } = await onDaemonA();
    fake.script({ "workflows.list": () => named("From B") });
    const release = fake.hold("workflows.list");
    const offers = () => call.mock.calls.filter(([method]) => method === "workflowDrafts.listNew").length;
    const before = offers();
    await act(async () => target.move(COPY));
    // B has said where a new workflow goes, and A's row of the same id is gone all the same.
    await waitFor(() => expect(offers()).toBeGreaterThan(before));
    expect(screen.queryByText("From A")).toBeNull();
    expect(screen.queryByRole("button", { name: "Duplicate" })).toBeNull();
    release();
    await screen.findByText("From B");
    fireEvent.click(await screen.findByRole("button", { name: "Duplicate" }));
    const dialog = await screen.findByRole("dialog", { name: "New workflow" });
    const from = within(dialog).getByRole<HTMLSelectElement>("combobox", { name: /Start from/ });
    expect([...from.options].map((option) => option.text)).toContain("A copy of From B (same)");
    expect(dialog.textContent).not.toContain("From A");
    expect(within(dialog).getByRole<HTMLInputElement>("textbox", { name: /Name/ }).value).toBe("From B copy");
    fireEvent.click(within(dialog).getByRole("button", { name: "Create draft" }));
    await waitFor(() =>
      expect(call).toHaveBeenCalledWith(
        "workflowDrafts.create",
        expect.objectContaining({ from: { kind: "workflow", workflowId: "same" } }),
      ),
    );
  });

  it("drops the first daemon's list when it answers after the switch", async () => {
    const target = movableDaemonTarget();
    let release = (): void => {};
    let asked = 0;
    const { fake } = await openList(COVERED, "orrery://workflows", {
      target,
      before: (bridge) => {
        release = bridge.hold("workflows.list");
        bridge.script({ "workflows.list": () => named(asked++ === 0 ? "Late from A" : "From B") });
      },
    });
    await act(async () => target.move(COPY));
    await waitFor(() => expect(fake.calls.filter(({ method }) => method === "workflows.list").length).toBe(2));
    release();
    await screen.findByText("From B");
    expect(asked).toBe(2);
    expect(screen.queryByText("Late from A")).toBeNull();
  });

  it("keeps an open Duplicate sheet and its source when another daemon comes to the front", async () => {
    const { fake, target } = await onDaemonA();
    fireEvent.click(await screen.findByRole("button", { name: "Duplicate" }));
    const dialog = await screen.findByRole("dialog", { name: "New workflow" });
    fake.script({ "workflows.list": () => named("From B") });
    await act(async () => target.move(COPY));
    await screen.findByText("From B");
    expect(screen.getByRole("dialog", { name: "New workflow" })).toBe(dialog);
    const from = within(dialog).getByRole<HTMLSelectElement>("combobox", { name: /Start from/ });
    expect([...from.options].map((option) => option.text)).toContain("A copy of From A (same)");
    expect(within(dialog).getByRole("button", { name: "Create draft" }).getAttribute("aria-disabled")).toBe("true");
  });

  it("sends nothing when the main process is on another daemon before this window is told", async () => {
    const { fake, dialog, create, count, saved } = await typed();
    fake.mainActionsConnection({ ...COPY, grant: 1 });
    fireEvent.click(create);
    expect((await within(dialog).findByRole("alert")).textContent).toContain("so this was not sent");
    expect([count("workflowDrafts.create"), saved()]).toEqual([0, 0]);
  });

  it("creates no draft when the daemon changes after the folder was added", async () => {
    const { fake, dialog, create, count } = await typed();
    const generation = { activeGeneration: "gen-1" };
    Object.assign(fake.bridge.config, {
      get: async () => ({ ok: true, result: { config: { revision: "r1", parsed: { workflows: [] } }, generation } }),
      set: async () => ({ ok: true, result: { document: { revision: "r2" }, generation } }),
      apply: async () => {
        fake.mainActionsConnection({ ...COPY, grant: 1 });
        return { ok: true, result: { outcome: "applied" } };
      },
    });
    fireEvent.click(create);
    expect((await within(dialog).findByRole("alert")).textContent).toMatch(
      /^The folder was added to the configuration, but no draft was created: The daemon or your access/,
    );
    expect(count("workflowDrafts.create")).toBe(0);
  });

  it("asks again when the same daemon grants access again, and creates there with what was typed", async () => {
    const { fake, call, dialog, name, create, count } = await typed(COVERED);
    const live = fake.bridge.connection.read();
    const { authority: _lost, ...refused } = live;
    await act(async () => fake.connect({ ...refused, state: "reconnecting" }));
    expect(within(dialog).getByText("Not connected to the daemon.")).toBeTruthy();
    expect(create.getAttribute("aria-disabled")).toBe("true");
    await act(async () => fake.connect({ ...live, authority: 2 }));
    await waitFor(() => expect(create.getAttribute("aria-disabled")).toBeNull());
    expect(count("workflowDrafts.listNew")).toBe(2);
    expect(name.value).toBe("Mine");
    fireEvent.click(create);
    await waitFor(() =>
      expect(call).toHaveBeenCalledWith("workflowDrafts.create", {
        workflowId: "mine",
        name: "Mine",
        from: { kind: "blank" },
      }),
    );
  });

  it("holds Create back with the daemon's reason when it no longer takes new workflows", async () => {
    const { fake, call, dialog, create } = await typed(COVERED);
    const reason = "Workflows from a managed release are read-only here.";
    call.mockImplementation(async () => ({ ok: true, result: { reason, drafts: [] } }));
    await act(async () => fake.connect({ ...fake.bridge.connection.read(), authority: 2 }));
    expect(await within(dialog).findByText(reason)).toBeTruthy();
    expect(create.getAttribute("aria-disabled")).toBe("true");
  });
});

const STARTER: WorkflowStarter = {
  id: "ai-sdlc",
  name: "AI SDLC",
  roles: ["planner", "builder"],
  text: "id: ai-sdlc\nname: AI SDLC\n",
  templates: [
    { id: "sdlc/plan", text: "Plan it." },
    { id: "sdlc/build", text: "Build it." },
  ],
};

async function registerWithFirstRun(reviewed: string) {
  const { fake, call } = await openList(
    { target: { folder: "workflows", covered: false, pattern: "workflows/*.yaml" }, drafts: [] },
    "orrery://workflows?new",
  );
  const order: string[] = [];
  Object.assign(fake.bridge.config, {
    get: vi.fn(async () => ({
      ok: true as const,
      result: {
        config: { revision: "rev-1", parsed: { workflows: ["first-run/workflow.yaml"] } },
        generation: { activeGeneration: "gen-1" },
      },
    })),
    set: vi.fn(async () => {
      order.push("config.set");
      return {
        ok: true as const,
        result: {
          document: { revision: "rev-2", path: "/work/app/orrery.config.yaml" },
          generation: { activeGeneration: "gen-1" },
        },
      };
    }),
    apply: vi.fn(async () => {
      order.push("config.apply");
      return {
        ok: true as const,
        result: {
          outcome: "applied",
          status: {
            savedRevision: "rev-2",
            activeGeneration: "gen-2",
            activeRevision: "rev-2",
            state: "active",
            restartRequired: [],
          },
          validation: { errors: [] },
        },
      };
    }),
  });
  const bindConfiguration = vi.fn(async () => {
    order.push("bind");
    return {
      ok: true as const,
      result: { state: "prepared" as const, project: "/work/project", workspace: "/work/app", sample: "x" },
    };
  });
  Object.assign(fake.bridge, {
    firstRun: {
      status: vi.fn(async () => ({
        ok: true as const,
        result: {
          state: "selection-required" as const,
          reason: "unbound",
          changedConfiguration: { workspace: "/work/app" },
        },
      })),
      choose: vi.fn(),
      prepare: vi.fn(),
      connect: vi.fn(),
      reviewConfiguration: vi.fn(async () => {
        order.push("review");
        return {
          ok: true as const,
          result: {
            state: "configuration-review" as const,
            review: { id: "review-1", revision: reviewed, agentCount: 0, checks: [] },
          },
        };
      }),
      bindConfiguration,
    },
  });
  call.mockImplementationOnce(async () => ({ ok: true, result: {} }));
  const dialog = await screen.findByRole("dialog", { name: "New workflow" });
  fireEvent.change(within(dialog).getByRole("textbox", { name: /Name/ }), { target: { value: "Fresh" } });
  fireEvent.click(within(dialog).getByRole("button", { name: "Create draft" }));
  await waitFor(() => expect(order).toContain("config.apply"));
  return { order, bindConfiguration };
}
