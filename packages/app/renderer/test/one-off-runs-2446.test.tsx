// @vitest-environment happy-dom
/**
 * One-off runs in the app (#2446): labelled wherever a run is named, never offered as a workflow,
 * drawn from the graph the run recorded, and saved from there as an ordinary new draft.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import type { RunSummaryView, WorkflowDraftListNewResult } from "@orrery/protocol";
import type { WorkflowDraftBridge } from "../../src/workflow-draft-bridge.js";
import type { Crumb } from "../src/ui/index.js";
import { RunsSurface } from "../src/runs/runs-surface.js";
import { nameFromTask } from "../src/workflow/new-workflow.js";
import { nodeDomId } from "../src/workflow/workflow-canvas.js";
import { AS_OF, RUNS, RUN_DETAILS } from "./fixtures.js";
import { SDLC_V2, WORKFLOWS } from "./fixtures-workflows.js";
import { harness, installBridge, renderChrome, stubMatchMedia } from "./harness.js";
import type { FakeBridge } from "./fake-bridge.js";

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

/** The viewer on the one-off run, over a daemon that takes a run as a source. */
async function viewer(options: { listNew?: unknown; without?: string } = {}) {
  fake = installBridge({ deepLink: `orrery://workflow/${GRAPH_ID}?run=${ONE_OFF_RUN.id}` });
  teardown.push(fake.install());
  script(fake);
  const connection = fake.bridge.connection.read();
  fake.connect({
    ...connection,
    methods: [
      ...(connection.methods ?? []),
      ...["workflowDrafts.open", "workflowDrafts.create", "workflowDrafts.listNew"],
    ].filter((method) => method !== options.without),
  });
  const call = vi.fn(async (method: string, _params: unknown) => {
    if (method === "workflowDrafts.listNew") return options.listNew ?? { ok: true, result: COVERED };
    if (method === "workflowDrafts.create") return { ok: true, result: {} };
    return { ok: false, error: { code: "WORKFLOW_NOT_FOUND", message: "no such workflow" } };
  });
  fake.bridge.workflowDrafts = { call } as unknown as WorkflowDraftBridge;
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
