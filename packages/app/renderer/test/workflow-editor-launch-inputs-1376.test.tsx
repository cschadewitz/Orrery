// @vitest-environment happy-dom
/**
 * #1376: the workflow's launch inputs and variables in the inspector, custom node types in the
 * palette and the type menu, and a step's YAML boxes showing the finding about their own field.
 * The assertions are the draft operations `onApply` receives.
 */
import { afterEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import type { DraftIssue } from "@orrery/protocol";
import { editorGraph } from "../src/workflow/editor/draft-model.js";
import { EditorInspector } from "../src/workflow/editor/editor-inspector.js";
import { EditorSidebar } from "../src/workflow/editor/editor-panels.js";
import {
  launchInputsSupported,
  parseDefault,
  readLaunchInputs,
  removeInput,
  renameInput,
  setHelp,
  setVars,
  varText,
} from "../src/workflow/editor/launch-inputs.js";
import { harness } from "./harness.js";

const teardown: (() => void)[] = [];
afterEach(() => {
  cleanup();
  while (teardown.length) teardown.pop()?.();
});

const DOC = {
  id: "release",
  name: "Release",
  start: "start",
  nodes: {
    start: { type: "start" },
    build: { type: "agent", agent: { role: "builder" }, prompt: "Build it.", produces: "oops" },
    done: { type: "end" },
  },
  edges: [
    { from: "start", to: "build" },
    { from: "build", to: "done" },
  ],
};
const GRAPH = editorGraph(DOC, DOC, [])!;

const RELEASE = {
  name: "Release",
  inputs: { title: "What is being released", legacy: "Only described" },
  vars: { channel: "beta", rounds: 2 },
  inputSchema: {
    unknown: "warn",
    fields: {
      title: { type: "string", required: true, minLength: 3 },
      count: { type: "integer", default: 1 },
    },
  },
};

function mount(
  options: {
    workflow?: Record<string, unknown>;
    workflowIssues?: DraftIssue[];
    issues?: DraftIssue[];
    readOnly?: boolean;
    launchInputs?: boolean;
    customNodeTypes?: string[];
    selection?: { kind: "node"; id: string };
  } = {},
) {
  const onApply = vi.fn(async () => true);
  const h = harness();
  teardown.push(h.dispose);
  const byNode = new Map<string, DraftIssue[]>();
  for (const issue of options.issues ?? [])
    if (issue.node !== undefined) byNode.set(issue.node, [...(byNode.get(issue.node) ?? []), issue]);
  render(
    <h.Providers>
      <EditorInspector
        graph={GRAPH}
        path={[]}
        yamlPrefix=""
        selection={options.selection}
        issues={{ byNode, byEdge: new Map() }}
        readOnly={options.readOnly ?? false}
        workflow={options.workflow ?? RELEASE}
        workflowIssues={options.workflowIssues ?? []}
        {...(options.launchInputs === undefined ? {} : { launchInputs: options.launchInputs })}
        {...(options.customNodeTypes ? { customNodeTypes: options.customNodeTypes } : {})}
        workflows={[]}
        onApply={onApply}
        onSelect={vi.fn()}
        onOpenNested={vi.fn()}
        onDelete={vi.fn()}
      />
    </h.Providers>,
  );
  return { onApply };
}

const input = (name: string) => screen.getByRole("group", { name: `Launch input ${name}` });
const variable = (name: string) => screen.getByRole("group", { name: `Variable ${name}` });
const box = (group: HTMLElement, label: string) => within(group).getByLabelText(new RegExp(`^${label}`));
function enter(field: HTMLElement, value: string) {
  fireEvent.change(field, { target: { value } });
  fireEvent.keyDown(field, { key: "Enter" });
}
function leave(field: HTMLElement, value: string) {
  fireEvent.change(field, { target: { value } });
  fireEvent.blur(field);
}
function choose(menu: string, item: string | RegExp) {
  fireEvent.click(screen.getByRole("button", { name: menu }));
  fireEvent.click(within(screen.getByRole("menu", { name: menu })).getByRole("menuitem", { name: item }));
}
const schema = (fields: Record<string, unknown>) => ({ op: "setWorkflow", inputSchema: { fields, unknown: "warn" } });
const TITLE = { type: "string", required: true, minLength: 3 };
const COUNT = { type: "integer", default: 1 };

describe("launch inputs (#1376)", () => {
  it("adds a typed input after the ones there are, and keeps every constraint the form does not show", () => {
    const { onApply } = mount();
    fireEvent.click(screen.getByRole("button", { name: "Add launch input" }));
    expect(onApply).toHaveBeenLastCalledWith([schema({ title: TITLE, count: COUNT, "input-1": { type: "string" } })]);
    choose("Type of title", "secret");
    expect(onApply).toHaveBeenLastCalledWith([schema({ title: { ...TITLE, type: "secret" }, count: COUNT })]);
    choose("Whether title is required", "no");
    expect(onApply).toHaveBeenLastCalledWith([schema({ title: { type: "string", minLength: 3 }, count: COUNT })]);
  });

  it("parses a default by its type, and keeps a default that is not one on its field", () => {
    const { onApply } = mount();
    const count = box(input("count"), "Default");
    enter(count, "three");
    expect(onApply).not.toHaveBeenCalled();
    expect(input("count").textContent).toContain("Enter a number.");
    enter(count, "2.5");
    expect(input("count").textContent).toContain("Enter a whole number.");
    enter(count, "4");
    expect(onApply).toHaveBeenLastCalledWith([schema({ title: TITLE, count: { type: "integer", default: 4 } })]);
    enter(count, "");
    expect(onApply).toHaveBeenLastCalledWith([schema({ title: TITLE, count: { type: "integer" } })]);
  });

  it("refuses a duplicate name on its field, and renames the description with the input", () => {
    const { onApply } = mount();
    enter(box(input("count"), "Name"), "title");
    expect(onApply).not.toHaveBeenCalled();
    expect(input("count").textContent).toContain("There is already a launch input named 'title'.");
    enter(box(input("title"), "Name"), "headline");
    expect(onApply).toHaveBeenLastCalledWith([
      {
        ...schema({ headline: TITLE, count: COUNT }),
        inputs: { headline: "What is being released", legacy: "Only described" },
      },
    ]);
  });

  it("writes help as the declaration's description and keeps the older description in step", () => {
    const { onApply } = mount();
    leave(box(input("title"), "Help"), "The release name");
    expect(onApply).toHaveBeenLastCalledWith([
      {
        ...schema({ title: { ...TITLE, description: "The release name" }, count: COUNT }),
        inputs: { title: "The release name", legacy: "Only described" },
      },
    ]);
  });

  it("shows the daemon's finding on the field it names, and the rest under the input", () => {
    mount({
      workflowIssues: [
        {
          severity: "error",
          path: "inputSchema.fields.count.default",
          message: "default: expected integer",
          graph: [],
        },
        { severity: "error", path: "inputSchema.fields.title.minLength", message: "'minLength' is wrong", graph: [] },
      ],
    });
    expect(within(input("count")).getByText("default: expected integer")).toBeTruthy();
    expect(within(input("title")).getByRole("list", { name: "Problems with title" }).textContent).toContain(
      "'minLength' is wrong",
    );
  });

  it("offers a described-only name to Launch work, and removes an input with its description", () => {
    const { onApply } = mount();
    fireEvent.click(screen.getByRole("button", { name: "Ask for it at launch" }));
    expect(onApply).toHaveBeenLastCalledWith([
      schema({ title: TITLE, count: COUNT, legacy: { type: "string", description: "Only described" } }),
    ]);
    fireEvent.click(within(input("title")).getByRole("button", { name: "Remove" }));
    expect(onApply).toHaveBeenLastCalledWith([{ ...schema({ count: COUNT }), inputs: { legacy: "Only described" } }]);
  });

  it("sets what happens to other launch vars", () => {
    const { onApply } = mount();
    choose("Other launch vars", /^Refuse the launch/);
    expect(onApply).toHaveBeenLastCalledWith([
      { op: "setWorkflow", inputSchema: { fields: { title: TITLE, count: COUNT }, unknown: "reject" } },
    ]);
  });

  it("leaves a schema it cannot show to the YAML, says when the daemon is too old, and is read-only on another's draft", () => {
    mount({ workflow: { inputSchema: { fields: ["nope"] } } });
    expect(screen.getByText(/launch inputs use a form this editor cannot show/)).toBeTruthy();
    cleanup();
    mount({ launchInputs: false });
    expect(screen.getByText(/launch inputs and variables here needs a daemon on protocol 2\.75 or newer/)).toBeTruthy();
    expect(screen.queryByRole("button", { name: "Add launch input" })).toBeNull();
    cleanup();
    mount({ readOnly: true });
    expect(screen.queryByRole("button", { name: "Add launch input" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Type of title" })).toBeNull();
    expect((box(input("title"), "Name") as HTMLInputElement).readOnly).toBe(true);
  });
});

describe("variables (#1376)", () => {
  it("sets a value as YAML, renames and removes in place, and adds one", () => {
    const { onApply } = mount();
    enter(box(variable("rounds"), "Value"), "3");
    expect(onApply).toHaveBeenLastCalledWith([{ op: "setWorkflow", vars: { channel: "beta", rounds: 3 } }]);
    enter(box(variable("channel"), "Name"), "track");
    expect(onApply).toHaveBeenLastCalledWith([{ op: "setWorkflow", vars: { track: "beta", rounds: 2 } }]);
    enter(box(variable("channel"), "Name"), "rounds");
    expect(variable("channel").textContent).toContain("There is already a variable named 'rounds'.");
    fireEvent.click(within(variable("rounds")).getByRole("button", { name: "Remove" }));
    expect(onApply).toHaveBeenLastCalledWith([{ op: "setWorkflow", vars: { channel: "beta" } }]);
    fireEvent.click(screen.getByRole("button", { name: "Add variable" }));
    expect(onApply).toHaveBeenLastCalledWith([
      { op: "setWorkflow", vars: { channel: "beta", rounds: 2, "var-1": "" } },
    ]);
  });

  it("keeps YAML that does not parse on its field", () => {
    const { onApply } = mount();
    enter(box(variable("channel"), "Value"), "[unclosed");
    expect(onApply).not.toHaveBeenCalled();
    expect(variable("channel").textContent).toContain("This is not valid YAML");
  });
});

describe("custom node types (#1376)", () => {
  it("offers them in the palette after the built-in ones, and adds one by its type", () => {
    const onAdd = vi.fn();
    render(
      <EditorSidebar
        graph={GRAPH}
        selection={undefined}
        readOnly={false}
        issues={{ byNode: new Map() }}
        onAdd={onAdd}
        onSelect={vi.fn()}
        onMove={vi.fn()}
        customNodeTypes={["custom:deploy"]}
      />,
    );
    const palette = screen.getByRole("list", { name: "" }).parentElement!;
    fireEvent.click(within(palette).getByRole("button", { name: "deploy" }));
    expect(onAdd).toHaveBeenCalledWith("custom:deploy");
    const labels = within(palette)
      .getAllByRole("button")
      .map((button) => button.textContent);
    expect(labels.at(-1)).toBe("deploy");
    expect(labels[0]).toBe("Agent step");
  });

  it("offers them in a node's type menu", () => {
    const { onApply } = mount({ selection: { kind: "node", id: "build" }, customNodeTypes: ["custom:deploy"] });
    choose("Node type", "custom:deploy");
    expect(onApply).toHaveBeenLastCalledWith([{ op: "changeType", id: "build", type: "custom:deploy" }]);
  });
});

describe("a step's YAML box (#1376)", () => {
  it("shows the finding about its own field, by path, including a list item", () => {
    mount({
      selection: { kind: "node", id: "build" },
      issues: [
        {
          severity: "error",
          path: "nodes.build.produces",
          message: "produces: expected array",
          graph: [],
          node: "build",
        },
        {
          severity: "error",
          path: "nodes.build.inputs[0]",
          message: "artifact ref needs kind",
          graph: [],
          node: "build",
        },
      ],
    });
    const produces = screen.getByLabelText(/^Producesnodes\.build\.produces/);
    expect(
      produces.closest(".orrery-field")?.textContent ?? produces.parentElement?.parentElement?.textContent,
    ).toContain("produces: expected array");
    const inputs = screen.getByLabelText(/^Step inputsnodes\.build\.inputs/);
    expect(inputs.closest(".orrery-field")?.textContent ?? inputs.parentElement?.parentElement?.textContent).toContain(
      "artifact ref needs kind",
    );
  });
});

describe("the launch inputs model (#1376)", () => {
  const model = readLaunchInputs(RELEASE)!;
  it("reads inputs, the policy and described-only names", () => {
    expect(model.inputs.map((i) => i.name)).toEqual(["title", "count"]);
    expect(model.unknown).toBe("warn");
    expect(model.describedOnly).toEqual([{ name: "legacy", description: "Only described" }]);
    expect(readLaunchInputs({})).toEqual({ inputs: [], describedOnly: [], descriptions: {} });
    expect(readLaunchInputs({ inputs: { a: 1 } })).toBeUndefined();
  });
  it("removes the whole schema with its last input, and the descriptions with their last name", () => {
    const one = readLaunchInputs({ inputs: { a: "A" }, inputSchema: { fields: { a: { type: "string" } } } })!;
    expect(removeInput(one, "a")).toEqual([{ op: "setWorkflow", inputSchema: null, inputs: null }]);
    expect(renameInput(one, "a", "b")).toEqual([
      { op: "setWorkflow", inputSchema: { fields: { b: { type: "string" } } }, inputs: { b: "A" } },
    ]);
    expect(setHelp(one, "a", "")).toEqual([
      { op: "setWorkflow", inputSchema: { fields: { a: { type: "string" } } }, inputs: {} },
    ]);
  });
  it("parses defaults without coercing past what the box says", () => {
    expect(parseDefault("string", "3")).toEqual({ value: "3" });
    expect(parseDefault("number", "1.5")).toEqual({ value: 1.5 });
    expect(parseDefault("integer", "1.5")).toEqual({ error: "Enter a whole number." });
    expect(parseDefault("array", "[a, b]")).toEqual({ value: ["a", "b"] });
    expect(parseDefault("object", "[a]")).toEqual({ error: "Enter a mapping, as YAML." });
    expect(parseDefault("boolean", "")).toEqual({ value: undefined });
  });
  it("shows a variable so that it reads back as itself", () => {
    expect(varText("beta")).toBe("beta");
    expect(varText("3")).toBe('"3"');
    expect(varText(3)).toBe("3");
    expect(setVars({ a: 1 }, { from: "a" })).toEqual({ op: "setWorkflow", vars: null });
  });
  it("needs protocol 2.75: main's daemons from before the configuration branch landed are 2.42-2.74", () => {
    expect(launchInputsSupported(undefined)).toBe(true);
    expect(launchInputsSupported("2.22")).toBe(false);
    expect(launchInputsSupported("2.38")).toBe(false);
    expect(launchInputsSupported("2.74")).toBe(false);
    expect(launchInputsSupported("2.75")).toBe(true);
    expect(launchInputsSupported("3.0")).toBe(true);
  });
});
