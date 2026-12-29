// What a one-off workflow's approval card says (#2445): the whole graph, or no card.
import { describe, expect, it } from "vitest";
import {
  ONE_OFF_ACTION_EXAMPLE,
  oneOffQuestionWords,
  readOneOffCard,
  type CoordinatorOneOffActionArgs,
} from "@orrery/protocol";

type Edit = (args: CoordinatorOneOffActionArgs & { graph: any }) => void;
const edited = (edit: Edit) => {
  const args = structuredClone(ONE_OFF_ACTION_EXAMPLE) as CoordinatorOneOffActionArgs & { graph: any };
  edit(args);
  return readOneOffCard(args);
};
const read = (edit: Edit = () => {}) => {
  const reading = edited(edit);
  if (!reading.ok) throw new Error(reading.reason);
  return reading.card;
};
const step = (card: ReturnType<typeof read>, id: string) =>
  card.graphs.flatMap((graph) => graph.steps).find((s) => s.id === id)!;

/** Every string and number in a value, at any depth. */
const leaves = (value: unknown): string[] =>
  value !== null && typeof value === "object" ? Object.values(value).flatMap(leaves) : [String(value)];

describe("a one-off workflow's card (#2445)", () => {
  it("reads every step of every nested graph, with the text the agents get", () => {
    const card = read();
    expect(card.task).toBe("Add a CSV export to the runs page");
    expect(card.checked).toEqual({ maxTurns: 20, configGeneration: "generation-1" });
    expect(card.graphs.map((g) => [g.within?.step, g.within?.slot, g.steps.length])).toEqual([
      [undefined, undefined, 10],
      ["Build until the tests pass", "each round", 4],
      ["Check it two ways", "branch review", 3],
    ]);
    expect(step(card, "code").prompt).toBe("Add a CSV export of the listed runs under {{ vars.area }}, with tests.");
    expect(step(card, "code").checked.agent).toEqual({ agentId: "claude", hostId: "local", shell: "some" });
    expect(step(card, "read").checked.agent?.template?.text).toContain("{{ request.body }}");
    expect(step(card, "verdict").checked.agent?.agentId).toBe("reviewer");
    expect(step(card, "checks").checked.runs).toEqual([
      { slot: "branch suite", id: "test-suite", name: "Test suite", version: "3" },
    ]);
    expect(step(card, "docs").checked.runs).toEqual([{ id: "update-docs", name: "Update docs", version: "1" }]);
    expect(step(card, "keep").arrows).toEqual([{ to: "publish", when: "choice == 'approve'" }, { to: "dropped" }]);
  });

  it("tells a gate that can answer itself from one that waits", () => {
    const card = read();
    expect(step(card, "keep").checked.question).toEqual({});
    expect(step(card, "publish").checked.question).toEqual({ automatic: { when: "vars.area != ''", option: "yes" } });
    // The first choice, when the graph names none.
    const first = read((a) => {
      delete a.graph.nodes.publish.autoOption;
      a.graph.nodes.publish.options = ["no", "yes"];
      a.checked.questions[1]!.automatic!.option = "no";
    });
    expect(oneOffQuestionWords(step(first, "publish").checked.question!)).toContain("Answers itself with no when");
  });

  it("says what each published workflow it can reach may do, unknown things by name", () => {
    const card = read((a) =>
      a.checked.workflows[1]!.extras.push({ path: "workflow(update-docs).x", what: "newThing" }),
    );
    const [suite, docs] = card.workflows;
    expect(suite!.extras.map((e) => e.words)).toEqual(["Has hooks, which can run commands", "Runs a command"]);
    expect(suite!.agents.map((a) => a.shell)).toEqual(["some", "any"]);
    expect(suite!.questions[0]!.automatic).toEqual({ when: "vars.attempt < 2", option: "yes" });
    expect(docs!.runs).toEqual(["test-suite"]);
    expect(docs!.extras[0]!.words).toBe("Has newThing");
  });

  it("leaves no value of the graph or its inputs out", () => {
    const said = JSON.stringify(read());
    const { graph, inputs } = ONE_OFF_ACTION_EXAMPLE;
    // Read in words instead of as written.
    const worded = new Set(["until", "agent", "human", "true", "0"]);
    for (const leaf of leaves({ graph, inputs }))
      if (!worded.has(leaf)) expect(said).toContain(JSON.stringify(leaf).slice(1, -1));
  });

  it("says the limits a graph leaves to their defaults", () => {
    const card = read(({ graph }) => delete graph.nodes.build.maxIterations);
    expect(step(card, "build").facts).toContainEqual({ label: "Most rounds", value: "10" });
    expect(step(card, "checks").facts).toContainEqual({ label: "At the same time", value: "4" });
    expect(step(card, "keep").facts).toContainEqual({ label: "Choices", value: "approve, reject" });
  });

  it("says what a choice does, one line each", () => {
    const card = read(({ graph }) => {
      graph.nodes.keep.options = ["approve", { id: "drop", label: "Drop it", destructive: true }];
    });
    expect(step(card, "keep").facts).toContainEqual({
      label: "Choices",
      value: 'id approve, label approve\nid drop, label "Drop it", destructive true',
    });
  });

  it("writes hidden characters out", () => {
    const card = read(({ graph }) => {
      graph.nodes.build.body.graph.nodes.code.prompt = "Fix\u202e it\u200b\n\tnow\u{e0041}";
    });
    expect(step(card, "code").prompt).toBe("Fix[U+202E] it[U+200B]\n\tnow[U+E0041]");
    expect(card.revealed).toBe(true);
    expect(read().revealed).toBe(false);
  });

  it.each<[string, Edit]>([
    ["an argument it does not know", (a) => Object.assign(a, { more: 1 })],
    ["a field it does not know", ({ graph }) => (graph.nodes.keep.surprise = "x")],
    ["a nested field it does not know", ({ graph }) => (graph.nodes.build.body.graph.nodes.code.produces[0].x = 1)],
    ["a plugin step", ({ graph }) => (graph.nodes.setup = { type: "custom:shell", run: "rm -rf ." })],
    ["an arrow to nowhere", ({ graph }) => graph.edges.push({ from: "done", to: "gone" })],
    ["another turn limit", (a) => (a.maxTurns = 5)],
    ["an unchecked prompt", (a) => a.checked.agents.pop()],
    ["a checked prompt that is not in the graph", (a) => (a.checked.agents[0]!.path = "graph.nodes.other")],
    ["a step checked twice", (a) => a.checked.agents.push(a.checked.agents[0]!)],
    ["another template", (a) => (a.checked.agents[1]!.template!.id = "sdlc/other")],
    ["a template nobody asked for", (a) => (a.checked.agents[0]!.template = { id: "x", text: "y" })],
    ["another published workflow", (a) => (a.checked.runs[1]!.id = "test-suite")],
    ["an unchecked published workflow", (a) => a.checked.runs.pop()],
    ["a gate nobody checked", (a) => a.checked.questions.pop()],
    ["an automatic gate checked as a person's", (a) => (a.checked.questions[1]!.automatic = null)],
    ["a gate that answers itself differently", (a) => (a.checked.questions[1]!.automatic!.option = "no")],
    [
      "a workflow chosen while it runs",
      ({ graph }) => (graph.nodes.setup = { type: "parallel", forEach: { items: "[1]", workflow: "vars.pick" } }),
    ],
  ])("refuses %s", (_, edit) => {
    expect(edited(edit)).toEqual({ ok: false, reason: expect.any(String) });
  });

  it("refuses arguments that are not a one-off's", () => {
    for (const args of [undefined, {}, { ...ONE_OFF_ACTION_EXAMPLE, checked: undefined }])
      expect(readOneOffCard(args).ok).toBe(false);
  });
});
