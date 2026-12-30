// @vitest-environment happy-dom
/**
 * One-off runs in the app (#2446): labelled wherever a run is named, never offered as a workflow,
 * drawn from the graph the run recorded, and saved from there as an ordinary new draft.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import type { RunSummaryView, WorkflowDraftListNewResult } from "@orrery/protocol";
import type { BridgeResult } from "../../src/bridge.js";
import type { WorkflowDraftBridge } from "../../src/workflow-draft-bridge.js";
import type { Crumb } from "../src/ui/index.js";
import { RunsSurface } from "../src/runs/runs-surface.js";
import { nameFromTask } from "../src/workflow/new-workflow.js";
import { nodeDomId } from "../src/workflow/workflow-canvas.js";
import { AS_OF, RUNS, RUN_DETAILS } from "./fixtures.js";
import { SDLC_V2, WORKFLOWS } from "./fixtures-workflows.js";
import { harness, installBridge, renderChrome, stubMatchMedia } from "./harness.js";
import { authoritativeDaemonTarget, type FakeBridge } from "./fake-bridge.js";
import type { DaemonTargetSnapshot } from "../../src/daemon-connection.js";

const GRAPH_ID = `orrery-one-off-${"a".repeat(32)}`;
const TASK = "Tidy the area\nand say what changed";
const PARENT = RUN_DETAILS["run-parent"]!;
const ONE_OFF_RUN: RunSummaryView = {
  ...PARENT.run,
  id: "run-one-off",
  name: TASK,
  workflowId: GRAPH_ID,
  workflowVersion: "1",
  oneOff: { task: TASK, graphRevision: `sha256:${"b".repeat(64)}` },
};
const DETAIL = { ...PARENT, run: ONE_OFF_RUN };

let fake: FakeBridge;
const teardown: (() => void)[] = [];
beforeEach(() => stubMatchMedia(1600));
afterEach(() => {
  cleanup();
  while (teardown.length) teardown.pop()?.();
});

const runs = [ONE_OFF_RUN, ...RUNS];
const script = (bridge: FakeBridge) =>
  bridge.script({
    "runs.list": () => ({ ok: true, result: { runs, total: runs.length, asOf: AS_OF } }),
    "runs.get": ({ runId }) => ({ ok: true, result: runId === ONE_OFF_RUN.id ? DETAIL : RUN_DETAILS[runId]! }),
    "workflows.get": ({ id, version }) =>
      id === GRAPH_ID && version === "1"
        ? { ok: true, result: { workflow: { ...SDLC_V2, id: GRAPH_ID, name: TASK, version: "1" }, asOf: AS_OF } }
        : { ok: false, error: { code: "WORKFLOW_NOT_FOUND", message: `workflow '${id}' not registered` } },
  });

describe("the Runs surface", () => {
  it("labels a one-off run in the list and on its page, and offers its graph as no workflow", async () => {
    fake = installBridge();
    script(fake);
    const h = harness();
    teardown.push(h.dispose);
    let crumbs: readonly Crumb[] = [];
    render(
      <h.Providers>
        <RunsSurface
          connection="live"
          open={{ runId: ONE_OFF_RUN.id }}
          onCrumbs={(next) => {
            crumbs = next;
          }}
        />
      </h.Providers>,
    );
    const tree = await screen.findByRole("tree", { name: "Run tree" });
    const labelled = within(tree)
      .getAllByRole("treeitem")
      .filter((row) => within(row).queryByText("One-off"));
    expect(labelled.map((row) => row.id)).toEqual([`tree-row-${ONE_OFF_RUN.id}`]);
    await waitFor(() => expect(crumbs.find((c) => c.type === "run")?.version).toBe("One-off"));
    // The way to its graph is the same as any run's.
    expect(crumbs.find((c) => c.type === "run")?.counterpartIds).toEqual({ workflow: GRAPH_ID });

    fireEvent.click(screen.getByRole("button", { name: /Filter by workflow/ }));
    const items = (await screen.findAllByRole("menuitem")).map((item) => item.textContent);
    expect(items.some((item) => item?.includes("sdlc"))).toBe(true);
    expect(items.some((item) => item?.includes("orrery-one-off"))).toBe(false);
  });
});

const COVERED: WorkflowDraftListNewResult = {
  target: { folder: "workflows", covered: true },
  drafts: [],
  sources: ["blank", "workflow", "starter", "run"],
};

/** The daemon in front, which a test can change the way the desktop preload reports it. */
function fakeTarget() {
  const listeners = new Set<(target: DaemonTargetSnapshot) => void>();
  const base = authoritativeDaemonTarget();
  let now = base.read();
  return {
    bridge: {
      ...base,
      read: () => now,
      subscribe: (listener: (target: DaemonTargetSnapshot) => void) => {
        listeners.add(listener);
        return () => void listeners.delete(listener);
      },
    },
    move(next: Partial<DaemonTargetSnapshot>) {
      now = { ...now, ...next };
      for (const listener of [...listeners]) listener(now);
    },
  };
}
type FakeTarget = ReturnType<typeof fakeTarget>;
/** Another machine whose store is a copy: the same workspace and run ids, another daemon. */
const COPY = { epoch: 2, identity: { workspaceId: "workspace", instanceId: "other" } };
const UNCOVERED = {
  ok: true,
  result: { ...COVERED, target: { folder: "flows", covered: false, pattern: "flows/*.yaml" } },
};
const MOVED = /^The daemon changed or restarted since this was opened/;

/** The viewer on the one-off run, over a daemon that takes a run as a source. */
async function viewer(options: { listNew?: unknown; without?: string; refused?: boolean; target?: FakeTarget } = {}) {
  fake = installBridge({ deepLink: `orrery://workflow/${GRAPH_ID}?run=${ONE_OFF_RUN.id}` });
  if (options.target) fake.bridge.daemonConnection = options.target.bridge;
  teardown.push(fake.install());
  script(fake);
  const connection = fake.bridge.connection.read();
  fake.connect({
    ...connection,
    ...(options.refused ? {} : { authority: 1 }),
    methods: [
      ...(connection.methods ?? []),
      ...["workflowDrafts.open", "workflowDrafts.create", "workflowDrafts.listNew"],
    ].filter((method) => method !== options.without),
  });
  // `call` is what reaches a daemon: main has let it through.
  const call = vi.fn(async (method: string, _params: unknown) => {
    if (method === "workflowDrafts.listNew") return options.listNew ?? { ok: true, result: COVERED };
    if (method === "workflowDrafts.create") return { ok: true, result: {} };
    return { ok: false, error: { code: "WORKFLOW_NOT_FOUND", message: "no such workflow" } };
  });
  fake.bridge.workflowDrafts = {
    call: (method: string, params: unknown, expected?: string) =>
      fake.onExpected(expected, () => call(method, params) as Promise<BridgeResult<unknown>>),
  } as unknown as WorkflowDraftBridge;
  const h = harness();
  teardown.push(h.dispose);
  renderChrome(h);
  const canvas = await screen.findByRole("listbox", { name: /graph$/ });
  return { call, canvas, button: await screen.findByRole("button", { name: "Save as workflow" }) };
}

describe("the workflow viewer on a one-off run", () => {
  it("draws the recorded graph with its states, labelled, with no way to start it again", async () => {
    const { canvas } = await viewer();
    const build = within(canvas)
      .getAllByRole("option")
      .find((node) => node.id === nodeDomId("build"))!;
    expect(build.getAttribute("aria-label")).toContain("attempt 2");
    expect(screen.getByText("One-off")).toBeTruthy();
    expect(
      screen.getByText("This one-off run's graph was written for its task. It is not one of the saved workflows."),
    ).toBeTruthy();
    expect(screen.queryByText(`${GRAPH_ID} v1`)).toBeNull();
    for (const name of ["Launch this workflow", "Edit"]) expect(screen.queryByRole("button", { name })).toBeNull();
  });

  it("saves it as a new draft under the name and id the person chooses, and opens the editor", async () => {
    const { call, button } = await viewer();
    await waitFor(() => expect(button.getAttribute("aria-disabled")).toBeNull());
    fireEvent.click(button);
    const dialog = await screen.findByRole("dialog", { name: "Save as workflow" });
    const name = within(dialog).getByRole<HTMLInputElement>("textbox", { name: /Name/ });
    const id = within(dialog).getByRole<HTMLInputElement>("textbox", { name: /Id/ });
    expect([name.value, id.value]).toEqual(["Tidy the area", "tidy-the-area"]);
    // The source is this run, so there is nothing else to start from.
    expect(within(dialog).queryByRole("combobox")).toBeNull();

    const taken = WORKFLOWS[0]!.id;
    fireEvent.change(id, { target: { value: taken } });
    expect(await within(dialog).findByText(`A workflow with the id '${taken}' already exists.`)).toBeTruthy();
    fireEvent.change(id, { target: { value: "tidy" } });
    fireEvent.click(within(dialog).getByRole("button", { name: "Create draft" }));
    await waitFor(() =>
      expect(call).toHaveBeenCalledWith("workflowDrafts.create", {
        workflowId: "tidy",
        name: "Tidy the area",
        from: { kind: "run", runId: ONE_OFF_RUN.id },
      }),
    );
    await waitFor(() => expect(screen.queryByRole("dialog", { name: "Save as workflow" })).toBeNull());
    // The editor asked for the new draft.
    await waitFor(() => expect(call).toHaveBeenCalledWith("workflowDrafts.open", { workflowId: "tidy" }));
  });

  it("keeps the open sheet and what was typed when the connection drops and returns", async () => {
    const { button } = await viewer();
    await waitFor(() => expect(button.getAttribute("aria-disabled")).toBeNull());
    fireEvent.click(button);
    const dialog = await screen.findByRole("dialog", { name: "Save as workflow" });
    const name = within(dialog).getByRole<HTMLInputElement>("textbox", { name: /Name/ });
    fireEvent.change(name, { target: { value: "Mine" } });
    const live = fake.bridge.connection.read();
    await act(async () => fake.connect({ ...live, state: "reconnecting" }));
    await act(async () => fake.connect(live));
    expect(screen.getByRole("dialog", { name: "Save as workflow" })).toBe(dialog);
    expect(name.value).toBe("Mine");
  });

  /** A daemon that activates what it saved, with something happening as it answers each step. */
  function applying(onApply: () => void, onSet: () => void = () => {}) {
    const generation = { activeGeneration: "gen-1" };
    const { get, set } = fake.bridge.config;
    const apply = vi.fn(async () => {
      onApply();
      return { ok: true, result: { outcome: "applied" } };
    });
    const and = async <T extends object>(answer: Promise<BridgeResult<T>>) => {
      const result = await answer;
      return result.ok ? { ...result, result: { ...result.result, generation } } : result;
    };
    Object.assign(fake.bridge.config, {
      get: (...args: Parameters<typeof get>) => and(get(...args)),
      set: async (...args: Parameters<typeof set>) => {
        const saved = await and(set(...args));
        onSet();
        return saved;
      },
      apply: (_params: unknown, expected?: string) =>
        fake.onExpected(expected, () => apply() as Promise<BridgeResult<unknown>>),
    });
    return apply;
  }

  /** The sheet open on the first daemon, with a name typed. */
  async function typed(options: Parameters<typeof viewer>[0] = {}) {
    const target = fakeTarget();
    const opened = await viewer({ ...options, target });
    await waitFor(() => expect(opened.button.getAttribute("aria-disabled")).toBeNull());
    fireEvent.click(opened.button);
    const dialog = await screen.findByRole("dialog", { name: "Save as workflow" });
    const name = within(dialog).getByRole<HTMLInputElement>("textbox", { name: /Name/ });
    fireEvent.change(name, { target: { value: "Mine" } });
    const create = within(dialog).getByRole("button", { name: "Create draft" });
    const count = (method: string) => opened.call.mock.calls.filter(([m]) => m === method).length;
    const wrote = () => fake.calls.filter(({ method }) => method === "config.set").length;
    return { ...opened, target, dialog, name, create, count, wrote };
  }

  it("will not save to another daemon with the same run id, and says to open the sheet again", async () => {
    const { target, dialog, name, create, count, wrote } = await typed({ listNew: UNCOVERED });
    await act(async () => target.move(COPY));
    expect(await within(dialog).findByText(MOVED)).toBeTruthy();
    // The new daemon's own offer does not make the old sheet good for it.
    await waitFor(() => expect(count("workflowDrafts.listNew")).toBe(2));
    expect(create.getAttribute("aria-disabled")).toBe("true");
    expect(name.value).toBe("Mine");
    fireEvent.submit(dialog);
    await act(async () => {});
    expect([count("workflowDrafts.create"), wrote()]).toEqual([0, 0]);
  });

  it("sends nothing when the main process is on another daemon before this window is told", async () => {
    const { dialog, create, count, wrote } = await typed({ listNew: UNCOVERED });
    fake.mainActionsConnection({ ...COPY, grant: fake.connection.authority });
    fireEvent.click(create);
    expect((await within(dialog).findByRole("alert")).textContent).toContain("so this was not sent");
    expect([count("workflowDrafts.create"), wrote()]).toEqual([0, 0]);
  });

  it.each([
    ["another daemon", (grant: number | undefined) => ({ ...COPY, grant })],
    [
      "another grant on the same daemon",
      (grant: number | undefined) => ({
        epoch: 1,
        identity: { workspaceId: "workspace", instanceId: "daemon" },
        grant: (grant ?? 0) + 1,
      }),
    ],
  ])("creates no draft when the app moves to %s after the folder is added", async (_, moved) => {
    const { dialog, create, count } = await typed({ listNew: UNCOVERED });
    const apply = applying(() => fake.mainActionsConnection(moved(fake.connection.authority)));
    fireEvent.click(create);
    expect((await within(dialog).findByRole("alert")).textContent).toMatch(
      /^The folder was added to the configuration, but no draft was created: The daemon or your access/,
    );
    expect(apply).toHaveBeenCalledTimes(1);
    expect(count("workflowDrafts.create")).toBe(0);
  });

  it("activates nothing on another daemon when the app moves while the folder is being added", async () => {
    const { dialog, create, count, wrote } = await typed({ listNew: UNCOVERED });
    const apply = applying(
      () => {},
      () => fake.mainActionsConnection({ ...COPY, grant: fake.connection.authority }),
    );
    fireEvent.click(create);
    expect((await within(dialog).findByRole("alert")).textContent).toMatch(
      /^The configuration was saved but not applied: The daemon or your access/,
    );
    expect([wrote(), apply.mock.calls.length, count("workflowDrafts.create")]).toEqual([1, 0, 0]);
  });

  it("asks again when the same daemon grants access again, and saves there with what was typed", async () => {
    const { dialog, name, create, count, call } = await typed();
    const live = fake.bridge.connection.read();
    const { authority: _lost, ...refused } = live;
    await act(async () => fake.connect({ ...refused, state: "reconnecting" }));
    expect(create.getAttribute("aria-disabled")).toBe("true");
    expect(within(dialog).getByText("Not connected to the daemon.")).toBeTruthy();
    await act(async () => fake.connect({ ...live, authority: (live.authority ?? 0) + 1 }));
    await waitFor(() => expect(create.getAttribute("aria-disabled")).toBeNull());
    expect(count("workflowDrafts.listNew")).toBe(2);
    expect(name.value).toBe("Mine");
    fireEvent.click(create);
    await waitFor(() =>
      expect(call).toHaveBeenCalledWith("workflowDrafts.create", {
        workflowId: "mine",
        name: "Mine",
        from: { kind: "run", runId: ONE_OFF_RUN.id },
      }),
    );
  });

  it("holds Create back when the same daemon no longer offers it", async () => {
    const { dialog, name, create, call } = await typed();
    const refused = { ok: false, error: { code: "AUTH_FORBIDDEN", message: "not permitted" } };
    call.mockImplementation(async () => refused);
    const live = fake.bridge.connection.read();
    await act(async () => fake.connect({ ...live, authority: (live.authority ?? 0) + 1 }));
    expect(
      await within(dialog).findByText("Creating a workflow needs permission to read and change the configuration."),
    ).toBeTruthy();
    expect(create.getAttribute("aria-disabled")).toBe("true");
    expect(name.value).toBe("Mine");
  });

  it.each([
    [
      "the daemon's own reason",
      {
        listNew: {
          ok: true,
          result: { reason: "Workflows from a managed release are read-only here.", drafts: [], sources: ["run"] },
        },
      },
      "Workflows from a managed release are read-only here.",
    ],
    [
      "that the configuration may not be read",
      { listNew: { ok: false, error: { code: "AUTH_FORBIDDEN", message: "not permitted" } } },
      "Creating a workflow needs permission to read and change the configuration.",
    ],
    [
      "that the daemon is older",
      { listNew: { ok: true, result: { ...COVERED, sources: undefined } } },
      "This daemon is too old to save a one-off run as a workflow.",
    ],
    [
      "that this caller may not create one",
      { without: "workflowDrafts.create" },
      "You do not have permission to create workflows here, or this daemon is read-only.",
    ],
    ["that access was refused", { refused: true }, "This app has no current access to this daemon."],
  ])("says %s when it cannot save", async (_, options, reason) => {
    const { button, call } = await viewer(options);
    await waitFor(() => expect(button.getAttribute("title")).toBe(reason));
    expect(button.getAttribute("aria-disabled")).toBe("true");
    fireEvent.click(button);
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(call.mock.calls.some(([method]) => method === "workflowDrafts.create")).toBe(false);
  });
});

it("names a saved workflow for the task's first line", () => {
  expect(nameFromTask("  Short one \nmore")).toBe("Short one");
  const long = nameFromTask(`${"word ".repeat(20)}end`);
  expect(long.length).toBeLessThanOrEqual(60);
  expect(long.endsWith("word")).toBe(true);
  expect(nameFromTask("x".repeat(90))).toHaveLength(60);
});
