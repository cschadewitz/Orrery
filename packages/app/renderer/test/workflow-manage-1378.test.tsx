// @vitest-environment happy-dom
/**
 * Renaming and deleting a workflow in the app (#1378): which retained launches hold it back,
 * what the sheet says, and that each act names exactly the review it showed. The daemon half is
 * `packages/daemon/test/workflow-delete-1378.test.ts` and `workflow-rename-1378.test.ts`.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, screen, waitFor, within } from "@testing-library/react";
import type { WorkflowDeleteResult, WorkflowRenameResult } from "@orca/protocol";
import type { OrcaBridge } from "../../src/bridge.js";
import type { RetainedLaunch } from "../../src/configuration-launch-contract.js";
import type { WorkflowDraftBridge } from "../../src/workflow-draft-bridge.js";
import { blockers } from "../src/workflow/workflow-manage-sheet.js";
import { pendingLaunches, readPendingLaunches, referenceLabel } from "../src/workflow/workflow-manage.js";
import { harness, installBridge, renderChrome, stubMatchMedia } from "./harness.js";
import { draftBridge } from "./fixtures-workflow-drafts.js";

const teardown: (() => void)[] = [];
beforeEach(() => stubMatchMedia(1440));
afterEach(() => {
  cleanup();
  while (teardown.length) teardown.pop()?.();
});

const here = { workspaceId: "ws-here", instanceId: "i", epoch: 1 };
const elsewhere = { workspaceId: "ws-other", instanceId: "i", epoch: 1 };
const launch = (workflowId: string, target = here): RetainedLaunch => ({
  intentId: `intent-${workflowId}-${target.workspaceId}`,
  mode: "direct",
  workflowId,
  target,
});

describe("retained launches that hold a rename or delete back", () => {
  it("counts only this workspace's launches of this workflow", () => {
    const all = [launch("ai-sdlc"), launch("ai-sdlc", elsewhere), launch("other")];
    expect(pendingLaunches(all, "ws-here", "ai-sdlc")).toEqual([launch("ai-sdlc")]);
    // Another workspace with the same workflow id does not hold this one back.
    expect(pendingLaunches([launch("ai-sdlc", elsewhere)], "ws-here", "ai-sdlc")).toEqual([]);
  });

  it("fails closed when the launches or the workspace cannot be read", async () => {
    const fake = installBridge();
    teardown.push(fake.install());
    const snapshot = vi.fn(async () => ({ ok: true, result: { target: here } }));
    const retained = vi.fn(async () => ({ ok: true, result: [launch("ai-sdlc", elsewhere)] }));
    fake.bridge.guidedLaunch = { snapshot, retained } as unknown as NonNullable<OrcaBridge["guidedLaunch"]>;
    expect(await readPendingLaunches("ai-sdlc")).toEqual({ ok: true, pending: [] });

    retained.mockResolvedValueOnce({
      ok: false,
      error: { code: "PROTECTED_STORAGE", message: "Keyring locked" },
    } as never);
    expect(await readPendingLaunches("ai-sdlc")).toMatchObject({
      ok: false,
      message: expect.stringMatching(/Keyring locked/),
    });

    // No workspace to compare with: a launch naming the workflow may be this workspace's.
    snapshot.mockResolvedValue({ ok: false, error: { code: "UNAVAILABLE", message: "x" } } as never);
    expect(await readPendingLaunches("ai-sdlc")).toMatchObject({ ok: false });
    expect(await readPendingLaunches("unnamed")).toEqual({ ok: true, pending: [] });

    // An app without protected launches keeps none to strand.
    delete fake.bridge.guidedLaunch;
    expect(await readPendingLaunches("ai-sdlc")).toEqual({ ok: true, pending: [] });
  });

  it("says what holds an act back, in words", () => {
    const daemon: WorkflowDeleteResult = {
      deleted: false,
      path: "workflows/ai-sdlc.yaml",
      sourceRevision: "a".repeat(64),
      usedBy: ["setting:program.itemWorkflow", "workflow:program:items"],
      unchecked: ["workflow:fan:each", "workflows/broken.yaml"],
      drafts: 1,
    };
    expect(blockers("delete", { daemon, pending: { ok: true, launches: [launch("ai-sdlc")] } })).toEqual([
      "The program.itemWorkflow setting uses it. Point it at another workflow first.",
      "Step items of program uses it. Point it at another workflow first.",
      "Step each of fan picks its workflow when it runs, so it cannot be checked.",
      "workflows/broken.yaml does not parse, so it cannot be checked.",
      "Somebody has an unpublished draft of it. Publish or discard it first.",
      "A launch of it is waiting on this computer. Recover or abandon it in Launch work first.",
    ]);
    // A rename rewrites its uses rather than being held back by them.
    expect(
      blockers("rename", {
        daemon: { ...daemon, usedBy: undefined, unchecked: [], drafts: 0 } as unknown as WorkflowRenameResult,
        pending: { ok: true, launches: [] },
      }),
    ).toEqual([]);
    expect(referenceLabel("workflow:program:items::inner")).toBe("Step items::inner of program");
  });
});

const REVISION = "b".repeat(64);
const TOKEN = "c".repeat(64);

/** The Workflows list over a bridge that answers the two new methods as scripted. */
async function openList(options: {
  remove?: Partial<WorkflowDeleteResult>;
  rename?: Partial<WorkflowRenameResult>;
  retained?: RetainedLaunch[];
  methods?: boolean;
}) {
  const fake = installBridge({ deepLink: "orca://workflows" });
  teardown.push(fake.install());
  const current = fake.bridge.connection.read();
  // An explicit list: an empty one counts every write as served.
  const base = [
    "workflows.list",
    "workflowDrafts.get",
    "workflowDrafts.open",
    "workflowDrafts.create",
    "workflowDrafts.listNew",
  ];
  fake.connect({
    ...current,
    methods:
      options.methods === false ? base : [...base, "workflowDrafts.deleteWorkflow", "workflowDrafts.renameWorkflow"],
  });
  draftBridge(fake);
  const inner = fake.bridge.workflowDrafts!.call.bind(fake.bridge.workflowDrafts);
  const call = vi.fn(async (method: string, params: Record<string, unknown>) => {
    if (method === "workflowDrafts.listNew")
      return { ok: true, result: { target: { folder: "workflows", covered: true }, drafts: [] } };
    if (method === "workflowDrafts.deleteWorkflow") {
      const result: WorkflowDeleteResult = {
        deleted: params.validateOnly !== true,
        path: "workflows/ai-sdlc.yaml",
        sourceRevision: REVISION,
        usedBy: [],
        unchecked: [],
        drafts: 0,
        ...options.remove,
      };
      return { ok: true, result };
    }
    if (method === "workflowDrafts.renameWorkflow") {
      const result: WorkflowRenameResult = {
        renamed: params.validateOnly !== true,
        path: "workflows/ai-sdlc.yaml",
        newPath: `workflows/${String(params.newId)}.yaml`,
        updates: ["setting:program.itemWorkflow"],
        unchecked: [],
        drafts: 0,
        reviewToken: TOKEN,
        ...options.rename,
      };
      return { ok: true, result };
    }
    return inner(method as never, params as never);
  });
  fake.bridge.workflowDrafts = { call, starters: vi.fn(async () => []) } as unknown as WorkflowDraftBridge;
  const retained = vi.fn(async () => ({ ok: true, result: options.retained ?? [] }));
  fake.bridge.guidedLaunch = {
    snapshot: vi.fn(async () => ({ ok: true, result: { target: here } })),
    retained,
  } as unknown as NonNullable<OrcaBridge["guidedLaunch"]>;
  const h = harness();
  teardown.push(h.dispose);
  renderChrome(h);
  return { fake, call, retained };
}

const row = async (id: string) => (await screen.findByText(id, { selector: ".orca-id" })).closest("tr")!;

describe("the Workflows list's Rename and Delete", () => {
  it("are absent where the daemon does not serve them", async () => {
    await openList({ methods: false });
    const r = await row("ai-sdlc");
    expect(within(r).queryByRole("button", { name: "Delete" })).toBeNull();
    expect(within(r).queryByRole("button", { name: "Rename" })).toBeNull();
  });

  it("deletes against the reviewed revision", async () => {
    const { call } = await openList({});
    fireEvent.click(await within(await row("ai-sdlc")).findByRole("button", { name: "Delete" }));
    const dialog = await screen.findByRole("dialog");
    await within(dialog).findByText(/Deletes workflows\/ai-sdlc.yaml/);
    fireEvent.click(within(dialog).getByRole("button", { name: "Delete workflow" }));
    await waitFor(() =>
      expect(call).toHaveBeenCalledWith("workflowDrafts.deleteWorkflow", {
        workflowId: "ai-sdlc",
        expectedSourceRevision: REVISION,
      }),
    );
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  });

  it("holds a delete back while something uses the workflow, naming it", async () => {
    const { call } = await openList({ remove: { usedBy: ["setting:program.itemWorkflow"] } });
    fireEvent.click(await within(await row("ai-sdlc")).findByRole("button", { name: "Delete" }));
    const dialog = await screen.findByRole("dialog");
    await within(dialog).findByText(/program.itemWorkflow setting uses it/);
    const button = within(dialog).getByRole("button", { name: "Delete workflow" });
    expect(button.getAttribute("aria-disabled") === "true" || (button as HTMLButtonElement).disabled).toBe(true);
    fireEvent.click(button);
    expect(call.mock.calls.filter(([m, p]) => m === "workflowDrafts.deleteWorkflow" && !p.validateOnly)).toEqual([]);
  });

  it("holds an act back while a launch for this workspace is retained, and offers Launch work", async () => {
    const { call } = await openList({ retained: [launch("ai-sdlc")] });
    fireEvent.click(await within(await row("ai-sdlc")).findByRole("button", { name: "Delete" }));
    const dialog = await screen.findByRole("dialog");
    await within(dialog).findByText(/A launch of it is waiting on this computer/);
    expect(within(dialog).getByRole("button", { name: "Open Launch work" })).toBeTruthy();
    fireEvent.click(within(dialog).getByRole("button", { name: "Delete workflow" }));
    expect(call.mock.calls.filter(([m, p]) => m === "workflowDrafts.deleteWorkflow" && !p.validateOnly)).toEqual([]);
  });

  it("reads retained launches again just before deleting, and stops on one that appeared", async () => {
    const { call, retained } = await openList({});
    fireEvent.click(await within(await row("ai-sdlc")).findByRole("button", { name: "Delete" }));
    const dialog = await screen.findByRole("dialog");
    await within(dialog).findByText(/Deletes workflows\/ai-sdlc.yaml/);
    retained.mockResolvedValue({ ok: true, result: [launch("ai-sdlc")] });
    fireEvent.click(within(dialog).getByRole("button", { name: "Delete workflow" }));
    await within(dialog).findByText(/A launch of it is waiting on this computer/);
    expect(call.mock.calls.filter(([m, p]) => m === "workflowDrafts.deleteWorkflow" && !p.validateOnly)).toEqual([]);
  });

  it("renames after a review, naming its token, and lists what it updates", async () => {
    const { call } = await openList({ retained: [launch("ai-sdlc", elsewhere)] });
    fireEvent.click(await within(await row("ai-sdlc")).findByRole("button", { name: "Rename" }));
    const dialog = await screen.findByRole("dialog");
    fireEvent.change(within(dialog).getByLabelText(/^New id/), { target: { value: "pipeline" } });
    fireEvent.click(within(dialog).getByRole("button", { name: "Review" }));
    await waitFor(() =>
      expect(dialog.textContent).toContain("Moves workflows/ai-sdlc.yaml to workflows/pipeline.yaml"),
    );
    expect(within(dialog).getByText("The program.itemWorkflow setting")).toBeTruthy();
    // A changed id needs a new review before it can be sent.
    fireEvent.change(within(dialog).getByLabelText(/^New id/), { target: { value: "pipeline-two" } });
    expect(within(dialog).queryByRole("button", { name: "Rename" })).toBeNull();
    fireEvent.change(within(dialog).getByLabelText(/^New id/), { target: { value: "pipeline" } });
    await act(async () => fireEvent.click(within(dialog).getByRole("button", { name: "Rename" })));
    await waitFor(() =>
      expect(call).toHaveBeenCalledWith("workflowDrafts.renameWorkflow", {
        workflowId: "ai-sdlc",
        newId: "pipeline",
        reviewToken: TOKEN,
      }),
    );
  });
});
