// @vitest-environment happy-dom
/**
 * This computer's workflows, offered to a managed server on its Config surface (#1235): a copy
 * lists the copied files in the draft; anything the server or the draft already has under the
 * same id is left alone with the reason; nothing is sent for a refused one; and a report is
 * acted on only on the connection it was read on, checked again after the copy.
 */
import { afterEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import type { DaemonTargetSnapshot, HostWorkflowOfferView, HostWorkflowsView } from "../../src/daemon-connection.js";

const studio = {
  value: { workflows: [], templates: ["/release/templates/**/*.md"] } as unknown,
  target: { epoch: 1 },
  edits: [] as unknown[],
  subscribe: () => () => {},
  editAccess: () => ({ allowed: true as const }),
  edit(edits: unknown[]) {
    this.edits.push(...edits);
  },
};
vi.mock("../src/config/configuration-studio-context.js", () => ({ useConfigurationStudio: () => studio }));

const { HostWorkflowsSection, workflowCopyPlan } = await import("../src/config/host-workflows-section.js");

const root = "/home/a/.local/share/orrery-server";
const buildPath = `${root}/copied/workflows/build.0123456789abcdef.yaml`;
const makePath = `${root}/copied/templates/build_make.fedcba9876543210.md`;
const build: HostWorkflowOfferView = {
  id: "build",
  name: "Build",
  version: "1",
  sha256: "0123456789abcdef".padEnd(64, "0"),
  path: buildPath,
  onServer: false,
  templates: [
    { id: "build/make", state: "copy", path: makePath },
    { id: "shared/tone", state: "same" },
  ],
  workflows: [],
};
const view: HostWorkflowsView = { root, workflows: [build] };
const lab = { id: "lab", name: "Lab", destination: "casey@lab" };
const draft = () => ({ workflows: [] as unknown[], templates: ["/release/templates/**/*.md"] as unknown[] });

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
  studio.edits = [];
  studio.value = draft();
  studio.target = { epoch: 1 };
});

function connect(report: HostWorkflowsView, profile?: typeof lab) {
  let snapshot = { epoch: 1, ...(profile ? { profile } : {}) } as DaemonTargetSnapshot;
  const listeners = new Set<(target: DaemonTargetSnapshot) => void>();
  const replies: ((value: HostWorkflowsView) => void)[] = [];
  const hostWorkflows = vi.fn(
    () =>
      new Promise<{ ok: true; value: HostWorkflowsView }>((resolve) =>
        replies.push((value) => resolve({ ok: true, value })),
      ),
  );
  let onCopy: () => void = () => {};
  const copyHostWorkflow = vi.fn(async (_id: string, request: { paths: string[] }) => {
    onCopy();
    return {
      ok: true as const,
      value: { installed: [...request.paths].reverse(), notInstalled: [] as { dest: string; reason: string }[] },
    };
  });
  const move = (next: Partial<DaemonTargetSnapshot>) => {
    snapshot = { ...snapshot, ...next };
    for (const listener of listeners) listener(snapshot);
  };
  vi.stubGlobal("orrery", {
    daemonConnection: {
      read: () => snapshot,
      subscribe: (listener: (target: DaemonTargetSnapshot) => void) => {
        listeners.add(listener);
        return () => listeners.delete(listener);
      },
      profiles: { hostWorkflows, copyHostWorkflow },
    },
  });
  return {
    hostWorkflows,
    copyHostWorkflow,
    during: (run: () => void) => {
      onCopy = run;
    },
    reply: async (value: HostWorkflowsView = report) => {
      await vi.waitFor(() => expect(replies.length).toBeGreaterThan(0));
      await act(async () => replies.shift()!(value));
    },
    move: (next: Partial<DaemonTargetSnapshot>) => act(() => move(next)),
  };
}

describe("the plan for copying a workflow", () => {
  it("copies the workflow and the templates the server lacks, and lists them at the end of the draft's lists", () => {
    expect(workflowCopyPlan(draft(), view, build)).toEqual({
      kind: "copy",
      paths: [buildPath, makePath],
      edits: [
        { kind: "insert", path: ["workflows"], index: 0, value: buildPath },
        { kind: "insert", path: ["templates"], index: 1, value: makePath },
      ],
    });
  });

  it("is current once the draft lists this copy, even after the server has loaded it", () => {
    const listed = { workflows: [buildPath], templates: [makePath] };
    expect(workflowCopyPlan(listed, view, build)).toEqual({ kind: "current" });
    expect(workflowCopyPlan(listed, view, { ...build, onServer: true })).toEqual({ kind: "current" });
  });

  it("never copies over a workflow the server has from anywhere else, whatever it holds", () => {
    expect(workflowCopyPlan(draft(), view, { ...build, onServer: true })).toEqual({
      kind: "conflict",
      reason: "The server already has a workflow called build. Orrery does not copy over it, whatever it holds.",
    });
  });

  it("leaves another copy of the same id in the draft alone", () => {
    const older = `${root}/copied/workflows/build.aaaaaaaaaaaaaaaa.yaml`;
    expect(workflowCopyPlan({ ...draft(), workflows: [older] }, view, build)).toMatchObject({
      kind: "conflict",
      reason: expect.stringContaining(`another copy of build (${older})`),
    });
    const olderTemplate = `${root}/copied/templates/build_make.aaaaaaaaaaaaaaaa.md`;
    expect(workflowCopyPlan({ ...draft(), templates: [olderTemplate] }, view, build)).toMatchObject({
      reason: expect.stringContaining("another copy of the template build/make"),
    });
  });

  it("refuses a template the server has with other bytes, will not show, or that nobody has", () => {
    for (const [state, words] of [
      ["different", "the server has a different template"],
      ["unreadable", "did not show its own templates"],
      ["missing", "neither this computer's workspace nor the server has"],
      ["unnamed", "no id: of its own"],
    ] as const)
      expect(workflowCopyPlan(draft(), view, { ...build, templates: [{ id: "build/make", state }] })).toMatchObject({
        kind: "conflict",
        reason: expect.stringContaining(words),
      });
  });

  it("needs the workflows it runs on the server or listed first", () => {
    const helper = `${root}/copied/workflows/helper.1111111111111111.yaml`;
    const runs = { ...build, workflows: [{ id: "helper", onServer: false, path: helper }] };
    expect(workflowCopyPlan(draft(), view, runs)).toMatchObject({
      reason: "build runs helper, which the server does not have. Copy helper first.",
    });
    expect(workflowCopyPlan({ ...draft(), workflows: [helper] }, view, runs)).toMatchObject({ kind: "copy" });
    expect(workflowCopyPlan(draft(), view, { ...build, workflows: [{ id: "helper", onServer: true }] })).toMatchObject({
      kind: "copy",
    });
    expect(workflowCopyPlan(draft(), view, { ...build, workflows: [{ id: "helper", onServer: false }] })).toMatchObject(
      { reason: expect.stringContaining("neither this computer's workspace nor the server") },
    );
  });

  it("does not guess the lists a configuration leaves to its defaults", () => {
    expect(workflowCopyPlan({ templates: [] }, view, build)).toMatchObject({
      reason: expect.stringContaining("does not list its workflows: yet"),
    });
    expect(workflowCopyPlan({ workflows: [] }, view, build)).toMatchObject({
      reason: expect.stringContaining("does not list its templates: yet"),
    });
    expect(workflowCopyPlan({ workflows: "x", templates: [] }, view, build)).toMatchObject({
      reason: "This configuration's workflows: is not a list.",
    });
  });
});

describe("the section", () => {
  it("copies, then puts the copied files into the draft while connected to the profile", async () => {
    const server = connect(view, lab);
    render(<HostWorkflowsSection />);
    await server.reply();
    await act(async () => fireEvent.click(await screen.findByRole("button", { name: "Copy to configuration" })));
    expect(server.copyHostWorkflow).toHaveBeenCalledWith("lab", {
      workflow: "build",
      sha256: build.sha256,
      paths: [buildPath, makePath],
    });
    expect(studio.edits).toEqual([
      { kind: "insert", path: ["workflows"], index: 0, value: buildPath },
      { kind: "insert", path: ["templates"], index: 1, value: makePath },
    ]);
    expect(screen.getByRole("status").textContent).toMatch(/Copied build to Lab. Review, save and apply/);
  });

  it("sends nothing for a refused workflow, and shows why", async () => {
    const server = connect({ root, workflows: [{ ...build, onServer: true }] }, lab);
    render(<HostWorkflowsSection />);
    await server.reply();
    const button = await screen.findByRole("button", { name: "Copy to configuration" });
    expect(button.getAttribute("aria-disabled")).toBe("true");
    expect(screen.getByText(/already has a workflow called build/)).toBeTruthy();
    await act(async () => fireEvent.click(button));
    expect(server.copyHostWorkflow).not.toHaveBeenCalled();
    expect(studio.edits).toEqual([]);
  });

  it("is not shown on a connection that is not a profile, or with no workflows here", async () => {
    const none = connect(view);
    const { container } = render(<HostWorkflowsSection />);
    expect(container.textContent).toBe("");
    expect(none.hostWorkflows).not.toHaveBeenCalled();
    cleanup();
    const empty = connect({ root, workflows: [] }, lab);
    const second = render(<HostWorkflowsSection />);
    await empty.reply();
    expect(second.container.textContent).toBe("");
  });

  it("sends nothing from a report for an earlier connection, even to the same profile", async () => {
    const server = connect(view, lab);
    const { container } = render(<HostWorkflowsSection />);
    await vi.waitFor(() => expect(server.hostWorkflows).toHaveBeenCalledTimes(1));
    server.move({ epoch: 2 });
    studio.target = { epoch: 2 };
    await server.reply({ root: "/stale", workflows: [{ ...build, path: "/stale/copied/workflows/build.yaml" }] });
    expect(container.textContent).toBe("");
    await server.reply();
    const button = await screen.findByRole("button", { name: "Copy to configuration" });
    // The draft moves to another target before the click: nothing is sent or staged.
    studio.target = { epoch: 3 };
    await act(async () => fireEvent.click(button));
    expect(server.copyHostWorkflow).not.toHaveBeenCalled();
    expect(studio.edits).toEqual([]);
  });

  it("changes no draft when the connection moves during the copy, or the copy went elsewhere", async () => {
    const server = connect(view, lab);
    const { container } = render(<HostWorkflowsSection />);
    await server.reply();
    server.during(() => {
      studio.target = { epoch: 2 };
    });
    await act(async () => fireEvent.click(await screen.findByRole("button", { name: "Copy to configuration" })));
    expect(server.copyHostWorkflow).toHaveBeenCalledTimes(1);
    expect(studio.edits).toEqual([]);
    // The section belongs to the connection it was read on: it is gone with it.
    expect(container.textContent).toBe("");
    cleanup();

    studio.target = { epoch: 1 };
    const other = connect(view, lab);
    render(<HostWorkflowsSection />);
    await other.reply();
    other.copyHostWorkflow.mockResolvedValueOnce({ ok: true, value: { installed: [buildPath], notInstalled: [] } });
    await act(async () => fireEvent.click(await screen.findByRole("button", { name: "Copy to configuration" })));
    expect(studio.edits).toEqual([]);
    expect(screen.getByRole("status").textContent).toMatch(/Its files are on Lab, under copied\/; nothing was added/);
  });

  it("says which files were installed and which were not, and lists none of them, when the copy is incomplete", async () => {
    const server = connect(view, lab);
    render(<HostWorkflowsSection />);
    await server.reply();
    server.copyHostWorkflow.mockResolvedValueOnce({
      ok: true,
      value: { installed: [buildPath], notInstalled: [{ dest: makePath, reason: "something else is there now" }] },
    });
    await act(async () => fireEvent.click(await screen.findByRole("button", { name: "Copy to configuration" })));
    expect(studio.edits).toEqual([]);
    expect(screen.getByRole("status").textContent).toBe(
      `build was not fully copied to Lab. Installed: ${buildPath}. Not installed: ${makePath} (something else is there now). Nothing was added to this configuration.`,
    );
  });
});
