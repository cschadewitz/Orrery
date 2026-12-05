// @vitest-environment happy-dom
/**
 * Renaming and deleting a workflow in the app (#1378): what the sheet says, and that each act
 * names only the review main holds for it. Main's binding to the reviewed target and its fenced
 * retained-launch check are `packages/app/test/workflow-manage-main.test.ts`; the daemon half is
 * `packages/daemon/test/workflow-delete-1378.test.ts` and `workflow-rename-1378.test.ts`.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, screen, waitFor, within } from "@testing-library/react";
import type { WorkflowDeleteResult, WorkflowRenameResult } from "@orrery/protocol";
import type { OrreryBridge } from "../../src/bridge.js";
import type { WorkflowManageRequest } from "../../src/workflow-manage-contract.js";
import type { RetainedLaunch } from "../../src/configuration-launch-contract.js";
import type { WorkflowDraftBridge } from "../../src/workflow-draft-bridge.js";
import { blockers } from "../src/workflow/workflow-manage-sheet.js";
import { referenceLabel } from "../src/workflow/workflow-manage.js";
import { harness, installBridge, renderChrome, stubMatchMedia } from "./harness.js";
import { draftBridge } from "./fixtures-workflow-drafts.js";

const teardown: (() => void)[] = [];
beforeEach(() => stubMatchMedia(1440));
afterEach(() => {
  cleanup();
  while (teardown.length) teardown.pop()?.();
});

const here = { workspaceId: "ws-here", instanceId: "i", epoch: 1 };
const launch = (workflowId: string, target: RetainedLaunch["target"] = here): RetainedLaunch => ({
  intentId: `intent-${workflowId}-${target.workspaceId}`,
  mode: "direct",
  workflowId,
  target,
});

describe("what holds a rename or delete back", () => {
  it("says what holds an act back, in words", () => {
    const daemon: WorkflowDeleteResult = {
      deleted: false,
      path: "workflows/ai-sdlc.yaml",
      sourceRevision: "a".repeat(64),
      usedBy: ["setting:program.itemWorkflow", "workflow:program:items"],
      unchecked: ["workflow:fan:each", "workflows/broken.yaml"],
      drafts: 1,
    };
    expect(
      blockers("delete", {
        daemon,
        pending: { ok: true, launches: [launch("ai-sdlc")], runIntents: [{ id: "run-intent", workflowId: "ai-sdlc" }] },
      }),
    ).toEqual([
      "The program.itemWorkflow setting uses it. Point it at another workflow first.",
      "Step items of program uses it. Point it at another workflow first.",
      "Step each of fan picks its workflow when it runs, so it cannot be checked.",
      "workflows/broken.yaml does not parse, so it cannot be checked.",
      "Somebody has an unpublished draft of it. Publish or discard it first.",
      "A launch of it is waiting on this computer. Recover or abandon it in Launch work first.",
      "A run of it started from the command palette is waiting on this computer. Recover it with Start or recover a run, or abandon it with Abandon retained run intent, first.",
    ]);
    // A rename rewrites its uses rather than being held back by them.
    expect(
      blockers("rename", {
        daemon: { ...daemon, usedBy: undefined, unchecked: [], drafts: 0 } as unknown as WorkflowRenameResult,
        pending: { ok: true, launches: [], runIntents: [] },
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
  /** Leave main's seam out, as an app that cannot bind a review would. */
  seam?: boolean;
}) {
  const fake = installBridge({ deepLink: "orrery://workflows" });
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
  // draftBridge adds every workflowDrafts method to the connection, Rename's and Delete's
  // included, so a daemon that does not serve them is the list above, connected again (#1729).
  if (options.methods === false) fake.connect({ ...fake.connection, methods: base });
  const inner = fake.bridge.workflowDrafts!.call.bind(fake.bridge.workflowDrafts);
  fake.bridge.workflowDrafts = {
    call: vi.fn(async (method: string, params: unknown) =>
      method === "workflowDrafts.listNew"
        ? { ok: true, result: { target: { folder: "workflows", covered: true }, drafts: [] } }
        : inner(method as never, params as never),
    ),
    starters: vi.fn(async () => []),
  } as unknown as WorkflowDraftBridge;
  // Main's seam, as the renderer sees it: a review id, then an act naming only that id.
  const daemonFor = (request: WorkflowManageRequest, done: boolean) =>
    request.mode === "delete"
      ? ({
          deleted: done,
          path: "workflows/ai-sdlc.yaml",
          sourceRevision: REVISION,
          usedBy: [],
          unchecked: [],
          drafts: 0,
          ...options.remove,
        } satisfies WorkflowDeleteResult)
      : ({
          renamed: done,
          path: "workflows/ai-sdlc.yaml",
          newPath: `workflows/${request.newId}.yaml`,
          updates: ["setting:program.itemWorkflow"],
          unchecked: [],
          drafts: 0,
          reviewToken: TOKEN,
          ...options.rename,
        } satisfies WorkflowRenameResult);
  const requests = new Map<string, WorkflowManageRequest>();
  let next = 0;
  const review = vi.fn(async (request: WorkflowManageRequest) => {
    const reviewId = `review-${++next}`;
    requests.set(reviewId, request);
    return {
      ok: true as const,
      result: {
        reviewId,
        target: here,
        daemon: daemonFor(request, false),
        pending: { ok: true as const, launches: options.retained ?? [], runIntents: [] },
      },
    };
  });
  const actOn = vi.fn<NonNullable<OrreryBridge["workflowManage"]>["act"]>(async (reviewId) => ({
    ok: true,
    result: { done: true, result: daemonFor(requests.get(reviewId)!, true) },
  }));
  if (options.seam !== false) fake.bridge.workflowManage = { review, act: actOn };
  const h = harness();
  teardown.push(h.dispose);
  renderChrome(h);
  return { fake, review, actOn };
}

const row = async (id: string) => (await screen.findByText(id, { selector: ".orrery-id" })).closest("tr")!;

describe("the Workflows list's Rename and Delete", () => {
  it("are absent where the daemon does not serve them, or main cannot bind a review", async () => {
    await openList({ methods: false });
    let r = await row("ai-sdlc");
    // Edit shows once the daemon's facts for the row have arrived: before then neither act
    // would show even where it is served, so absence only means something after it (#1729).
    await within(r).findByRole("button", { name: "Edit" });
    expect(within(r).queryByRole("button", { name: "Delete" })).toBeNull();
    expect(within(r).queryByRole("button", { name: "Rename" })).toBeNull();
    cleanup();
    await openList({ seam: false });
    r = await row("ai-sdlc");
    await within(r).findByRole("button", { name: "Edit" });
    expect(within(r).queryByRole("button", { name: "Delete" })).toBeNull();
    expect(within(r).queryByRole("button", { name: "Rename" })).toBeNull();
  });

  it("deletes by naming only the review main holds", async () => {
    const { review, actOn } = await openList({});
    fireEvent.click(await within(await row("ai-sdlc")).findByRole("button", { name: "Delete" }));
    const dialog = await screen.findByRole("dialog");
    await within(dialog).findByText(/Deletes workflows\/ai-sdlc.yaml/);
    expect(review).toHaveBeenCalledWith({ mode: "delete", workflowId: "ai-sdlc" });
    fireEvent.click(within(dialog).getByRole("button", { name: "Delete workflow" }));
    await waitFor(() => expect(actOn).toHaveBeenCalledWith("review-1"));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  });

  it("holds a delete back while something uses the workflow, naming it", async () => {
    const { actOn } = await openList({ remove: { usedBy: ["setting:program.itemWorkflow"] } });
    fireEvent.click(await within(await row("ai-sdlc")).findByRole("button", { name: "Delete" }));
    const dialog = await screen.findByRole("dialog");
    await within(dialog).findByText(/program.itemWorkflow setting uses it/);
    const button = within(dialog).getByRole("button", { name: "Delete workflow" });
    expect(button.getAttribute("aria-disabled") === "true" || (button as HTMLButtonElement).disabled).toBe(true);
    fireEvent.click(button);
    expect(actOn).not.toHaveBeenCalled();
  });

  it("holds an act back while a launch for this workspace is retained, and offers Launch work", async () => {
    const { actOn } = await openList({ retained: [launch("ai-sdlc")] });
    fireEvent.click(await within(await row("ai-sdlc")).findByRole("button", { name: "Delete" }));
    const dialog = await screen.findByRole("dialog");
    await within(dialog).findByText(/A launch of it is waiting on this computer/);
    expect(within(dialog).getByRole("button", { name: "Open Launch work" })).toBeTruthy();
    fireEvent.click(within(dialog).getByRole("button", { name: "Delete workflow" }));
    expect(actOn).not.toHaveBeenCalled();
  });

  it("shows a launch main found at the final check, and needs a new review", async () => {
    const { actOn } = await openList({});
    fireEvent.click(await within(await row("ai-sdlc")).findByRole("button", { name: "Delete" }));
    const dialog = await screen.findByRole("dialog");
    await within(dialog).findByText(/Deletes workflows\/ai-sdlc.yaml/);
    actOn.mockResolvedValueOnce({
      ok: true,
      result: { done: false, pending: { ok: true, launches: [launch("ai-sdlc")], runIntents: [] } },
    });
    fireEvent.click(within(dialog).getByRole("button", { name: "Delete workflow" }));
    await within(dialog).findByText(/A launch of it is waiting on this computer/);
    expect(within(dialog).getByRole("button", { name: "Review again" })).toBeTruthy();
  });

  it("says to review again when main refuses a changed target, and does not act twice on one review", async () => {
    const { actOn } = await openList({});
    fireEvent.click(await within(await row("ai-sdlc")).findByRole("button", { name: "Delete" }));
    const dialog = await screen.findByRole("dialog");
    await within(dialog).findByText(/Deletes workflows\/ai-sdlc.yaml/);
    actOn.mockResolvedValueOnce({
      ok: false,
      error: {
        code: "AGENT_TRANSPORT",
        message: "The connected daemon or workspace changed since this review. Review again.",
      },
    });
    fireEvent.click(within(dialog).getByRole("button", { name: "Delete workflow" }));
    await within(dialog).findByText(/changed since this review/);
    const button = within(dialog).getByRole("button", { name: "Delete workflow" });
    fireEvent.click(button);
    expect(actOn).toHaveBeenCalledTimes(1);
    fireEvent.click(within(dialog).getByRole("button", { name: "Review again" }));
    await waitFor(() => expect(within(dialog).queryByText(/changed since this review/)).toBeNull());
    fireEvent.click(await within(dialog).findByRole("button", { name: "Delete workflow" }));
    await waitFor(() => expect(actOn).toHaveBeenLastCalledWith("review-2"));
  });

  it("renames after a review, naming that review, and lists what it updates", async () => {
    const { review, actOn } = await openList({});
    fireEvent.click(await within(await row("ai-sdlc")).findByRole("button", { name: "Rename" }));
    const dialog = await screen.findByRole("dialog");
    fireEvent.change(within(dialog).getByLabelText(/^New id/), { target: { value: "pipeline" } });
    fireEvent.click(within(dialog).getByRole("button", { name: "Review" }));
    await waitFor(() =>
      expect(dialog.textContent).toContain("Moves workflows/ai-sdlc.yaml to workflows/pipeline.yaml"),
    );
    expect(review).toHaveBeenCalledWith({ mode: "rename", workflowId: "ai-sdlc", newId: "pipeline" });
    expect(within(dialog).getByText("The program.itemWorkflow setting")).toBeTruthy();
    // A changed id needs a new review before it can be sent.
    fireEvent.change(within(dialog).getByLabelText(/^New id/), { target: { value: "pipeline-two" } });
    expect(within(dialog).queryByRole("button", { name: "Rename" })).toBeNull();
    fireEvent.change(within(dialog).getByLabelText(/^New id/), { target: { value: "pipeline" } });
    await act(async () => fireEvent.click(within(dialog).getByRole("button", { name: "Rename" })));
    await waitFor(() => expect(actOn).toHaveBeenCalledWith("review-1"));
  });
});
