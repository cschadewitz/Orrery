// @vitest-environment happy-dom
/**
 * "Save as prompt template…" (#1379) in the inspector, while Apply is still running: the step is switched
 * only if, when Apply finishes, the inspector is still on the same step and that step still holds
 * the prompt that was saved, and the switch is announced only when the draft accepted it. The
 * studio's own steps are covered in `save-as-template-1379.test.ts`; here they are a paused stand-in.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import type { DraftOperation } from "@orrery/protocol";
import { editorGraph, type EditorGraph } from "../src/workflow/editor/draft-model.js";
import { EditorInspector } from "../src/workflow/editor/editor-inspector.js";
import { fakeBridge } from "./fake-bridge.js";
import { harness } from "./harness.js";

/* The studio is a stand-in that can create templates under a covered folder, with nothing unsaved. */
vi.mock("../src/template-authoring/context.js", () => {
  const studio = {
    controller: {
      ports: { create: async () => undefined },
      getSnapshot: () => ({ base: { createTarget: { folder: "templates", covered: true }, assets: [] }, edits: [] }),
    },
  };
  return { useTemplateStudio: () => ({ studio }) };
});

/* saveAsTemplate pauses where Apply runs, so the test can move the editor on before it finishes. */
let finishApply: () => void = () => {};
vi.mock("../src/template-authoring/save-as-template.js", () => ({
  saveAsTemplate: async (
    _studio: unknown,
    id: string,
    _name: string,
    _prompt: string,
    switchStep: () => Promise<true | string>,
  ) => {
    await new Promise<void>((resolve) => {
      finishApply = resolve;
    });
    const switched = await switchStep();
    return switched === true
      ? { ok: true }
      : { ok: false, message: `${id} was saved and applied, but this step was not switched to it: ${switched}` };
  },
}));

const teardown: (() => void)[] = [];
beforeEach(() => {
  const fake = fakeBridge();
  fake.connect({ ...fake.connection, methods: ["templates.create", "templates.publish"] });
  teardown.push(fake.install());
});
afterEach(() => {
  cleanup();
  while (teardown.length) teardown.pop()?.();
});

const workflow = (prompt: string) => ({
  id: "flow",
  name: "Flow",
  start: "start",
  nodes: {
    start: { type: "start" },
    plan: { type: "agent", agent: { role: "planner" }, prompt },
    other: { type: "agent", agent: { role: "planner" }, prompt: "Something else." },
    done: { type: "end", outcome: "success" },
  },
  edges: [
    { from: "start", to: "plan" },
    { from: "plan", to: "done" },
  ],
});
const graphOf = (prompt: string): EditorGraph => editorGraph(workflow(prompt), workflow(prompt), [])!;

function mount(apply: boolean) {
  const onApply = vi.fn(async (_ops: DraftOperation[]) => apply);
  const h = harness();
  teardown.push(h.dispose);
  const said: string[] = [];
  teardown.push(h.announcements.subscribe((sentence) => said.push(sentence)));
  const view = (graph: EditorGraph, id: string) => (
    <h.Providers>
      <EditorInspector
        graph={graph}
        path={[]}
        yamlPrefix=""
        selection={{ kind: "node", id }}
        issues={{ byNode: new Map(), byEdge: new Map() }}
        readOnly={false}
        workflow={{ name: "Flow" }}
        workflows={[]}
        onApply={onApply}
        onSelect={vi.fn()}
        onOpenNested={vi.fn()}
        onDelete={vi.fn()}
      />
    </h.Providers>
  );
  const rendered = render(view(graphOf("Plan the work."), "plan"));
  fireEvent.click(screen.getByRole("button", { name: "Save as prompt template…" }));
  fireEvent.click(screen.getByRole("button", { name: "Save as prompt template" }));
  return {
    onApply,
    said,
    unmount: rendered.unmount,
    rerender: (graph: EditorGraph, id = "plan") => rendered.rerender(view(graph, id)),
  };
}

const switchOps = (onApply: ReturnType<typeof vi.fn>) =>
  onApply.mock.calls.filter(([ops]) => (ops as DraftOperation[]).some((op) => op.op === "updateNode"));

describe("Save as template while Apply runs (#1379)", () => {
  it("switches the step once Apply finishes when it is still the same step and prompt", async () => {
    const { onApply, said } = mount(true);
    await act(async () => finishApply());
    await waitFor(() => expect(switchOps(onApply)).toHaveLength(1));
    expect(switchOps(onApply)[0]![0]).toEqual([
      { op: "updateNode", id: "plan", set: { template: "plan" }, unset: ["prompt"] },
    ]);
    await waitFor(() => expect(said).toContain("Saved the prompt as plan; the step now uses it."));
  });

  it("does not switch a step whose prompt changed while Apply ran", async () => {
    const { onApply, said, rerender } = mount(true);
    rerender(graphOf("Plan the work, then check it."));
    await act(async () => finishApply());
    await waitFor(() =>
      expect(screen.getByRole("alert").textContent).toMatch(/the step changed before Apply finished/),
    );
    expect(switchOps(onApply)).toHaveLength(0);
    expect(said).not.toContain("Saved the prompt as plan; the step now uses it.");
  });

  it("does not switch anything once another step is selected, and still says so", async () => {
    const { onApply, said, rerender } = mount(true);
    rerender(graphOf("Plan the work."), "other");
    await act(async () => finishApply());
    await waitFor(() => expect(said.at(-1)).toMatch(/was not switched to it: the step changed before Apply finished/));
    expect(switchOps(onApply)).toHaveLength(0);
    expect(screen.queryByRole("dialog")).toBeNull();
  });

  it("does not switch anything once the inspector is gone", async () => {
    const { onApply, said, unmount } = mount(true);
    unmount();
    await act(async () => finishApply());
    await waitFor(() =>
      expect(said.at(-1)).toMatch(/was not switched to it: the editor moved on before Apply finished/),
    );
    expect(switchOps(onApply)).toHaveLength(0);
  });

  it("reports the switch only when the draft accepts it", async () => {
    const { onApply, said } = mount(false);
    await act(async () => finishApply());
    await waitFor(() => expect(screen.getByRole("alert").textContent).toMatch(/the draft refused the change/));
    expect(switchOps(onApply)).toHaveLength(1);
    expect(said).not.toContain("Saved the prompt as plan; the step now uses it.");
  });
});
