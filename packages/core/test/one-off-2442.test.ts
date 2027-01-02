// What a one-off workflow graph may hold (#2442), and what a run records of one (#2440).
import { describe, expect, it } from "vitest";
import {
  AgentNodeSchema,
  checkOneOffWorkflow,
  ONE_OFF_MAX_ISSUES,
  oneOffDefinition,
  oneOffParts,
  oneOffReach,
  oneOffRevision,
  oneOffWorkflowsEnabled,
  RunOneOffWorkflowArgsSchema,
  reduceRun,
  reduceRunSummary,
  runSummary,
  WorkflowDefinitionSchema,
  type OneOffCheckContext,
  type OrreryEvent,
  type WorkflowDefinition,
} from "@orrery/core";

/** Published workflows, which may hold what a one-off graph may not. */
const publish = (id: string, nodes: Record<string, unknown>, more: Record<string, unknown> = {}) =>
  WorkflowDefinitionSchema.parse({
    ...{ id, name: id, start: "start", edges: [], ...more },
    nodes: { start: { type: "start" }, ...nodes },
  });
const command = { type: "agent", agent: "claude", command: { run: ["ls"] } };
const published: Record<string, WorkflowDefinition> = Object.fromEntries(
  [
    publish("test-suite", {}),
    publish("outer", { next: { type: "loop", mode: "until", condition: "true", body: { workflow: "inner" } } }),
    publish(
      "inner",
      {
        build: { type: "parallel", branches: { b: { graph: { start: "run", nodes: { run: command }, edges: [] } } } },
        deploy: { type: "custom:deploy" },
        secret: { type: "agent", agent: "claude", prompt: "x", secretEnv: { TOKEN: "token" }, meta: { x: 1 } },
        ask: { type: "gate", question: "Go on?", autoApproveWhen: "vars.quick" },
        again: { type: "subworkflow", workflow: "outer" },
      },
      { inputSchema: { fields: { token: { type: "secret" } } } },
    ),
    publish("chooser", {
      each: { type: "parallel", forEach: { items: "[1]", workflow: "vars.next", body: { workflow: "test-suite" } } },
    }),
    publish("to-chooser", { go: { type: "subworkflow", workflow: "chooser" } }),
    publish("literal", { each: { type: "parallel", forEach: { items: "[1]", workflow: "'inner'" } } }),
    publish("broken", { go: { type: "subworkflow", workflow: "gone" } }),
  ].map((w) => [w.id, w]),
);
// Set here because the schema refuses hooks while their flag is off, as it is in this run.
Object.assign(published.inner!, { hooks: [], capabilities: { hooks: true } });

const context: OneOffCheckContext = {
  workflow: (id) => published[id],
  hasTemplate: (id) => id === "sdlc/review",
  hasAgent: (selector) =>
    ["claude", "implementer"].includes(
      typeof selector === "string" ? selector : "id" in selector ? selector.id : selector.role,
    ),
};

type Steps = Record<string, unknown>;
const agent = { type: "agent", agent: "claude", prompt: "Do the work" };

/** A graph that runs `steps` one after the other. */
const line = (steps: Steps, more: Record<string, unknown> = {}) => {
  const ids = ["start", ...Object.keys(steps), "end"];
  return {
    start: "start",
    nodes: { start: { type: "start" }, ...steps, end: { type: "end" } },
    edges: ids.slice(1).map((to, i) => ({ from: ids[i], to })),
    ...more,
  };
};
const check = (graph: Record<string, unknown>, inputs: Record<string, unknown> = {}) =>
  checkOneOffWorkflow({ graph, inputs }, context);
const errors = (graph: Record<string, unknown>, inputs?: Record<string, unknown>) =>
  check(graph, inputs).validation.errors;
const paths = (graph: Record<string, unknown>) => errors(graph).map((e) => e.path);

describe("a graph a one-off workflow may run", () => {
  const graphs: Record<string, Record<string, unknown>> = {
    "a straight run": line({ build: agent, review: { type: "agent", agent: "claude", template: "sdlc/review" } }),
    "variables and a loop": line({
      setup: { type: "set", vars: { tries: 0 } },
      fix: {
        type: "loop",
        mode: "until",
        condition: "vars.done",
        maxIterations: 3,
        body: { graph: line({ a: agent }) },
      },
    }),
    "parallel branches, one a published workflow": line({
      both: { type: "parallel", branches: { a: { graph: line({ a: agent }) }, b: { workflow: "test-suite" } } },
    }),
    "a branch for each item": line({
      each: { type: "parallel", forEach: { items: "vars.files", key: "item", body: { graph: line({ a: agent }) } } },
    }),
    "a gate": line({ ask: { type: "gate", question: "Go on?", options: ["yes", { id: "no", label: "No" }] } }),
    "a decision an agent makes": line({
      pick: { type: "decision", source: { kind: "agent", agent: "claude", prompt: "Which?" }, options: ["a", "b"] },
    }),
    "a published workflow": line({ tests: { type: "subworkflow", workflow: "test-suite", vars: { x: "=vars.y" } } }),
  };
  it.each(Object.entries(graphs))("%s", (_, graph) => {
    const result = check(graph);
    expect(result.validation.errors).toEqual([]);
    expect(result).toMatchObject({ ok: true, revision: expect.stringMatching(/^sha256:[0-9a-f]{64}$/) });
  });

  it("answers the vars a run starts with, the inputs over the graph's own", () => {
    const graph = line(
      { build: agent },
      {
        vars: { area: "app", keep: 1 },
        inputSchema: { fields: { area: { type: "string" }, count: { type: "integer", default: 2 } } },
      },
    );
    expect(check(graph, { area: "cli" })).toMatchObject({ ok: true, vars: { area: "cli", keep: 1, count: 2 } });
  });

  it("becomes a workflow under the id it is given, unchanged by being stored and read back", () => {
    const result = check(line({ build: agent }));
    if (!result.ok) throw new Error("expected a valid graph");
    const definition = oneOffDefinition(result.graph, { id: "orrery-one-off-1", task: "Tidy up" });
    expect(definition).toMatchObject({ id: "orrery-one-off-1", name: "Tidy up", version: "1" });
    const { start, nodes, edges, vars } = WorkflowDefinitionSchema.parse(JSON.parse(JSON.stringify(definition)));
    expect(oneOffRevision({ start, nodes, edges, vars })).toBe(result.revision);
  });

  it("has one revision however it is written, and another when a prompt changes", () => {
    const revision = (graph: Record<string, unknown>) => {
      const result = check(graph);
      return result.ok ? result.revision : undefined;
    };
    const graph = line({ build: agent });
    const reordered = Object.fromEntries(Object.entries(graph).reverse());
    const spelledOut = line({ build: AgentNodeSchema.parse(agent) });
    expect(revision(reordered)).toBe(revision(graph));
    expect(revision(spelledOut)).toBe(revision(graph));
    expect(revision(line({ build: { ...agent, prompt: "Other work" } }))).not.toBe(revision(graph));
  });
});

describe("what a one-off graph may not hold", () => {
  const nestings: [string, string, (step: unknown) => Record<string, unknown>][] = [
    ["at the top", "graph.nodes.x", (x) => line({ x })],
    [
      "in a loop's body",
      "graph.nodes.l.body.graph.nodes.x",
      (x) => line({ l: { type: "loop", mode: "until", condition: "true", body: { graph: line({ x }) } } }),
    ],
    [
      "in a parallel branch",
      "graph.nodes.p.branches.b.graph.nodes.x",
      (x) => line({ p: { type: "parallel", branches: { b: { graph: line({ x }) } } } }),
    ],
    [
      "in a forEach body inside a loop",
      "graph.nodes.l.body.graph.nodes.p.forEach.body.graph.nodes.x",
      (x) =>
        line({
          l: {
            type: "loop",
            mode: "until",
            condition: "true",
            body: { graph: line({ p: { type: "parallel", forEach: { items: "[1]", body: { graph: line({ x }) } } } }) },
          },
        }),
    ],
  ];
  const refusals: [string, string, unknown][] = [
    ["a plugin step", ".type", { type: "custom:deploy" }],
    ["a command step", ".command", { type: "agent", agent: "claude", command: { run: ["ls"] } }],
    ["hooks", ".hooks", { ...agent, hooks: [] }],
    ["secrets", ".secretEnv", { ...agent, secretEnv: { TOKEN: "token" } }],
    ["peer collaboration", ".collaboration", { ...agent, collaboration: { groups: ["g"] } }],
    ["a capability change", ".capabilities", { ...agent, capabilities: { skills: { disable: ["s"] } } }],
    ["a session fork", ".fork", { ...agent, fork: { from: "start" } }],
    ["subagents", ".subagents", { ...agent, subagents: [] }],
    ["a code review step", ".review", { type: "agent", agent: "claude", review: { target: "uncommitted-changes" } }],
    [
      "a capability change on a deciding agent",
      ".source.capabilities",
      {
        type: "decision",
        options: ["a"],
        source: { kind: "agent", agent: "claude", prompt: "?", capabilities: { skills: { disable: ["s"] } } },
      },
    ],
    [
      "a workflow chosen while it runs",
      ".forEach.workflow",
      { type: "parallel", forEach: { items: "[1]", workflow: "item", body: { workflow: "test-suite" } } },
    ],
    ["an expression as a workflow id", ".workflow", { type: "subworkflow", workflow: "=vars.next" }],
  ];
  for (const [where, at, graph] of nestings)
    it.each(refusals)(`refuses %s ${where}`, (_, sub, step) => {
      expect(paths(graph(step))).toContain(at + sub);
    });

  it("says why, in words an agent can act on", () => {
    expect(errors(line({ x: { type: "custom:deploy" } }))).toEqual([
      { path: "graph.nodes.x.type", message: "a one-off workflow cannot have plugin steps" },
    ]);
  });

  it("refuses workflow-wide settings, and only warns about the labels Orrery sets itself", () => {
    const settings = { hooks: [], capabilities: {}, usageLimits: {}, inputs: {}, meta: {} };
    expect(paths(line({ build: agent }, settings))).toEqual(Object.keys(settings).map((field) => `graph.${field}`));

    const plain = check(line({ build: agent }));
    const labelled = check(line({ build: agent }, { id: "Not An Id", version: 2, name: "", description: "d" }));
    expect(labelled.validation.warnings.map((w) => w.path)).toEqual(
      ["id", "version", "name", "description"].map((field) => `graph.${field}`),
    );
    expect(labelled.ok && plain.ok && labelled.revision === plain.revision).toBe(true);
  });

  it("refuses a field it does not know instead of dropping it, at any depth", () => {
    const graph = line({
      build: {
        ...agent,
        maxTurns: 3,
        completion: { timeout: 5 },
        produces: [{ kind: "spec", path: "s.md", must: true }],
      },
    });
    expect(paths(graph)).toEqual([
      "graph.nodes.build.maxTurns",
      "graph.nodes.build.completion.timeout",
      "graph.nodes.build.produces[0].must",
    ]);
  });

  it("refuses secret and sensitive inputs", () => {
    const inputSchema = {
      fields: {
        key: { type: "secret" },
        o: { type: "object", properties: { p: { type: "string", sensitive: true } } },
      },
    };
    expect(paths(line({ build: agent }, { inputSchema }))).toEqual([
      "graph.inputSchema.fields.key.type",
      "graph.inputSchema.fields.o.properties.p.sensitive",
    ]);
  });
});

describe("what a check reports", () => {
  it("reports an unknown agent, role, template and published workflow, and an invalid input, together", () => {
    const graph = line(
      {
        a: { ...agent, agent: "nobody" },
        b: { ...agent, agent: { role: "nobody" } },
        c: { type: "agent", agent: "claude", template: "nothing" },
        d: { type: "subworkflow", workflow: "nothing" },
      },
      { inputSchema: { fields: { count: { type: "integer", required: true } } } },
    );
    expect(errors(graph, { count: "three" }).map((e) => e.path)).toEqual([
      "graph.nodes.a.agent",
      "graph.nodes.b.agent",
      "graph.nodes.c.template",
      "graph.nodes.d.workflow",
      "inputs.count",
    ]);
  });

  it("names the place of a wrong value, and what was wanted", () => {
    const graph = line({ x: { type: "agent", agent: 5, prompt: "p" }, y: { type: "loop", mode: "often" } });
    const found = errors(graph);
    expect(found.map((e) => e.path)).toEqual(["graph.nodes.x.agent", "graph.nodes.y.body", "graph.nodes.y.mode"]);
    expect(found[0]!.message).toMatch(/^must name an agent/);
  });

  it("says how to name an agent, for a step and for a decision an agent makes", () => {
    const message = `must name an agent: "<agent id>", { id: "..." } or { role: "..." }`;
    expect(errors(line({ build: { type: "agent", prompt: "x" } }))).toEqual([
      { path: "graph.nodes.build.agent", message },
    ]);
    const source = { kind: "agent", agent: 5, prompt: "x" };
    expect(errors(line({ pick: { type: "decision", options: ["a", "b"], source } }))).toContainEqual({
      path: "graph.nodes.pick.source.agent",
      message,
    });
  });

  it("answers something for arguments that are no graph at all", () => {
    expect(paths({})).toEqual(["graph.start", "graph.nodes"]);
    expect(paths({ start: "s", nodes: { s: null }, edges: {} })).toEqual(["graph.nodes.s", "graph.edges"]);
    expect(paths(JSON.parse('{"start":"s","nodes":{"s":{"type":"start"},"__proto__":{"type":"end"}}}'))).toContain(
      "graph.nodes.__proto__",
    );
    expect(paths(line({ x: { type: "constructor" } }))).toEqual(["graph.nodes.x.type"]);
  });

  it("finds what is wrong with the graph's routes too", () => {
    const graph = { ...line({ build: agent }), edges: [{ from: "start", to: "nowhere" }] };
    expect(errors(graph)).toContainEqual({ path: "graph.edges[0]", message: "edge target 'nowhere' does not exist" });
  });

  describe("a file the agent does not get (#2770)", () => {
    const verdict = { kind: "decision", name: "verdict", path: ".orrery/work/verdict.md" };
    const look = { ...agent, produces: [verdict] };
    const inputs = [{ name: "verdict" }];
    const use = (prompt: string, more: Steps = {}) => line({ look, use: { ...agent, prompt, ...more } });
    const unseen = [
      {
        path: "graph.nodes.use.inputs[0]",
        message: "the agent does not see this file: put {{ inputs['verdict'].content }} in the prompt",
      },
    ];
    const clean = { ok: true, errors: [], warnings: [] };
    const byPath = (path: string, more = "") => [
      {
        path: "graph.nodes.use.prompt",
        message: `names '${path}', where Orrery does not keep the file 'verdict': ${more}list it under 'inputs' and put {{ inputs['verdict'].content }} in the prompt`,
      },
    ];

    // Both are what Claude Haiku 5.5 wrote in run 53231885298.
    it("is told when it is listed and not in the prompt, or only named by its path", () => {
      expect(errors(use("Fix what the verdict found.", { inputs }))).toEqual(unseen);
      expect(errors(use("Read the verdict file at .orrery/work/verdict.md for the evidence."))).toEqual(
        byPath(".orrery/work/verdict.md"),
      );
    });

    const shows = (shown: string[], more: Steps = { inputs }) => {
      for (const prompt of shown) expect(check(use(prompt, more)).validation, prompt).toEqual(clean);
    };

    it("is not told when the prompt shows it, however it is written", () => {
      shows([
        "{{ inputs.verdict.content }}\nIt was at .orrery/work/verdict.md.",
        "{{ inputs['verdict'].content }}",
        "{{ inputs.verdict }}",
        "{{ inputs }}",
        "{{ artifacts.verdict.data.cause }}",
        "{{ artifactsByKind.decision.content }}",
        "{{#if inputs.verdict}}Found: {{ inputs.verdict.content }}{{/if}}",
        "{{#if exists(inputs.verdict.content)}}{{ inputs.verdict.content }}{{else}}Nothing.{{/if}}",
        "{{#if !empty(inputs.verdict)}}{{ inputs.verdict.content }}{{/if}}",
        "{{#each inputs as file}}{{ file[1].content }}{{/each}}",
        "{{#each values(inputs) as file}}{{#if file.content}}{{ file.name }}: {{ file.content }}{{/if}}{{/each}}",
        "{{#each inputs.verdict.data.causes as cause}}- {{ cause }}{{/each}}",
        "{{ default(inputs.verdict.content, 'nothing') }}",
        "{{ inputs.verdict && inputs.verdict.content }}",
        "{{ inputs.verdict ? 'Found: ' + trim(inputs.verdict.content) : 'Nothing.' }}",
        "{{ join(pluck(values(inputs), 'content'), '') }}{{ inputs.verdict.content }}",
      ]);
      // Shown without being listed, by a step that is given it all the same.
      shows(["{{ artifacts.verdict.content }}"], {});
      shows(["{{ inputs.why.content }}"], { inputs: [{ name: "verdict", as: "why" }] });
      shows(["{{ inputs.verdict.content }}"], { inputs: [{ kind: "decision" }] });
      shows(["{{ inputs.verdict.content }}"], { inputs: [{ fromNode: "look" }] });
    });

    it("is told when the prompt only says something about it", () => {
      for (const prompt of [
        "Fix the finding at {{ inputs.verdict.path }}",
        "{{ inputs.verdict != null }}",
        "{{ exists(inputs.verdict) }} {{ len(inputs.verdict.content) }} {{ inputs.verdict.content.length }}",
        "{{ inputs.verdict.content contains 'bug' }} {{ !inputs.verdict.content }}",
        "{{#if inputs.verdict}}Fix what it found.{{/if}}",
        "{{#each inputs as file}}ignored{{/each}}",
        // A loop over `inputs` gives pairs of a name and a file.
        "{{#each inputs as file}}{{ file.content }}{{/each}}",
        "{{#each inputs as file}}{{ file[0] }}{{/each}}",
        "{{#each vars.xs as inputs}}{{ inputs.verdict.content }}{{/each}}",
        "{{ 'See ' + inputs.verdict }}",
        "{{ inputs.verdict.body }} {{ inputs.verdict.path || 'x' }} {{ keys(inputs) }}",
        "{{ pluck(values(inputs), 'path') }}",
      ])
        expect(check(use(prompt, { inputs })).validation, prompt).toMatchObject({ errors: unseen, warnings: [] });
    });

    it("only warns when the text cannot tell", () => {
      const warning = {
        path: "graph.nodes.use.inputs[0]",
        message:
          "this check cannot tell whether the agent sees this file: if it always needs it, put {{ inputs['verdict'].content }} in the prompt, outside any condition",
      };
      for (const prompt of [
        "{{#if vars.x}}{{ inputs.verdict.content }}{{/if}}",
        "{{#if inputs.verdict.data.blocked}}{{ inputs.verdict.content }}{{/if}}",
        "{{#if inputs.verdict}}{{else}}{{ inputs.verdict.content }}{{/if}}",
        "{{#each vars.xs as x}}{{ inputs.verdict.content }}{{/each}}",
        "{{#each values(inputs) as file}}{{#if vars.x}}{{ file.content }}{{/if}}{{/each}}",
        "{{#each [inputs.verdict] as file}}{{ file.content }}{{/each}}",
        "{{ inputs[vars.which].content }}",
        "{{ inputs.verdict[vars.which] }}",
        "{{ vars.x ? inputs.verdict.content : '' }}",
        "{{ vars.x || inputs.verdict.content }}",
        "{{ default(vars.x, inputs.verdict.content) }}",
        "{{ inputs.verdict.data.score * 100 }}",
        "{{ first(values(inputs)).content }}",
        "{{> shared/findings }}",
      ])
        expect(check(use(prompt, { inputs })).validation, prompt).toEqual({ ...clean, warnings: [warning] });
    });

    it("tells the latest of a kind from the others of that kind", () => {
      const second = { ...agent, produces: [{ ...verdict, name: "second", path: ".orrery/work/second.md" }] };
      const both = { inputs: [{ name: "verdict" }, { name: "second" }] };
      const graph = (prompt: string, more: Steps = both) =>
        check(line({ look, second, use: { ...agent, prompt, ...more } })).validation;
      const at = (issues: { path: string }[]) => issues.map((issue) => issue.path);
      const latest = graph("{{ artifactsByKind.decision.content }}");
      expect([latest.errors, at(latest.warnings)]).toEqual([
        [],
        ["graph.nodes.use.inputs[0]", "graph.nodes.use.inputs[1]"],
      ]);
      const one = graph("{{ artifactsByKind.decision.content }}{{ inputs.second.content }}");
      expect([one.errors, at(one.warnings)]).toEqual([[], ["graph.nodes.use.inputs[0]"]]);
      // An input by its kind is the latest one too.
      expect(graph("{{ artifactsByKind.decision.content }}", { inputs: [{ kind: "decision" }] })).toEqual(clean);
    });

    it("is read in a bounded time, however the prompt is written", () => {
      const nest = (open: string, close: string) => `${open.repeat(300)}{{ i }}${close.repeat(300)}`;
      for (const prompt of [
        `{{#each values(inputs) as i}}${nest("{{#each [i, i] as i}}", "{{/each}}")}{{/each}}`,
        nest("{{#if inputs.verdict}}", "{{/if}}"),
        `{{ 1${" + 1".repeat(3_000)} + inputs.verdict.content }}`,
      ])
        expect(errors(use(prompt, { inputs })), prompt.slice(0, 50)).toEqual([]);
    });

    it("is told when the prompt shows one the step does not list", () => {
      const empty = (name: string) => [
        {
          path: "graph.nodes.use.prompt",
          message: `inputs['${name}'] is empty here: list the file under 'inputs' of this step`,
        },
      ];
      expect(errors(use("{{ inputs.verdict.content }}"))).toEqual(empty("verdict"));
      const as = { inputs: [{ name: "verdict", as: "why" }] };
      expect(errors(use("{{ inputs.verdict.content }}{{ inputs.why.content }}", as))).toEqual(empty("verdict"));
    });

    it("is told for a decision an agent makes, and in a nested graph", () => {
      const ask = { kind: "agent", agent: "claude", prompt: "Which?", inputs };
      const body = { graph: line({ use: { ...agent, inputs } }) };
      const graph = line({
        look,
        ask: { type: "decision", options: ["a", "b"], source: ask },
        again: { type: "loop", mode: "until", condition: "true", body },
      });
      expect(paths(graph)).toEqual([
        "graph.nodes.ask.source.inputs[0]",
        "graph.nodes.again.body.graph.nodes.use.inputs[0]",
      ]);
    });

    it("tells a path from a longer one, and from a file of the step's own", () => {
      const at = (path: string, prompt: string, more: Steps = {}) =>
        errors(line({ look: { ...agent, produces: [{ ...verdict, path }] }, use: { ...agent, prompt, ...more } }));
      // The workspace may have a file of its own there, so this only warns.
      const warned = (path: string, prompt: string) =>
        check(line({ look: { ...agent, produces: [{ ...verdict, path }] }, use: { ...agent, prompt } })).validation;
      const other = (path: string) => ({ ...clean, warnings: byPath(path, "if the prompt means that file, ") });
      expect(warned("out/verdict.md", "See out/verdict.md.")).toEqual(other("out/verdict.md"));
      expect(warned("./verdict.md", "See `verdict.md`")).toEqual(other("verdict.md"));
      const shown = ".orrery/work/verdict.md";
      for (const prompt of [`See /home/me/app/${shown}`, `(${shown})`, `a${shown} ${shown}, then`])
        expect(at(shown, prompt), prompt).toEqual(byPath(shown));
      for (const [path, prompt] of [
        [shown, `See a${shown}, ${shown}x and ${shown}.bak and ${shown}/x`],
        ["verdict.md", "See docs/verdict.md and my-verdict.md"],
        ["verdict", "Give your verdict"],
      ] as const)
        expect(warned(path, prompt), prompt).toEqual(clean);
      // Told where to write its own, as a second round of the same work is.
      const own = { produces: [{ ...verdict, name: "second" }] };
      expect(at(shown, `Write ${shown}`, own)).toEqual([]);
    });

    it("is told in few words, and not for a template, whose text is not read", () => {
      const long = "é😀".repeat(5_000);
      const name = { produces: [{ ...verdict, name: long, path: `.orrery/${long}` }] };
      const found = errors(line({ a: { ...agent, ...name }, b: { ...agent, inputs: [{ name: long }] } }));
      expect(found.map((issue) => issue.message.length < 200)).toEqual([true]);
      const { prompt: _, ...rest } = agent;
      expect(errors(line({ look, use: { ...rest, template: "sdlc/review", inputs } }))).toEqual([]);
    });
  });

  describe("a file no step makes", () => {
    const file = (name?: string) => ({ kind: "generic", ...(name ? { name } : {}), path: "out/x.md" });
    const show = (name: string) => `Use this:\n{{ inputs['${name}'].content }}`;
    const needs = (name: string, more: Steps = {}) => ({ ...agent, prompt: show(name), inputs: [{ name, ...more }] });

    // What Claude Haiku 5.5 wrote for the #2447 request: the run stopped at `check`.
    it("is told with the names there are", () => {
      const graph = line({ summarize: { ...agent, produces: [file("summary")] }, check: needs("summary.md") });
      expect(errors(graph)).toEqual([
        {
          path: "graph.nodes.check.inputs[0]",
          message: "needs a file named 'summary.md', but the files this graph's steps make are named 'summary'",
        },
      ]);
      expect(errors(line({ check: needs("notes") }))[0]!.message).toBe(
        "needs a file named 'notes', but no step of this graph makes a file",
      );
    });

    it("is told for a decision, and inside a nested graph", () => {
      const pick = (source: Steps) => ({ type: "decision", options: ["a", "b"], source });
      const body = { graph: line({ a: needs("x") }) };
      const graph = line({
        read: pick({ kind: "artifact", artifact: "verdict", field: "ok" }),
        ask: pick({ kind: "agent", agent: "claude", prompt: "Which?", inputs: [{ name: "y" }] }),
        again: { type: "loop", mode: "until", condition: "true", body },
      });
      expect(paths(graph)).toEqual([
        "graph.nodes.read.source.artifact",
        "graph.nodes.ask.source.inputs[0]",
        "graph.nodes.again.body.graph.nodes.a.inputs[0]",
      ]);
    });

    it("is told for an input by kind, and for a decision matrix", () => {
      const matrix = (artifact?: string) => ({
        type: "decision",
        options: ["a", "b"],
        source: { kind: "matrix", ...(artifact ? { artifact } : {}) },
      });
      const review = { ...agent, prompt: "{{ artifactsByKind.review.content }}", inputs: [{ kind: "review" }] };
      const make = { ...agent, produces: [file("summary")] };
      expect(errors(line({ make, review, scores: matrix("scores"), pick: matrix() }))).toEqual([
        {
          path: "graph.nodes.review.inputs[0]",
          message: "needs a file of kind 'review', but the files this graph's steps make are of kind 'generic'",
        },
        {
          path: "graph.nodes.scores.source.artifact",
          message: "needs a file named 'scores', but the files this graph's steps make are named 'summary'",
        },
        {
          path: "graph.nodes.pick.source.artifact",
          message:
            "needs a file named 'decisionMatrix' or of kind 'decision-matrix', but the files this graph's steps make are named 'summary'",
        },
      ]);
      const made = (kind: string, name?: string) => ({ ...agent, produces: [{ ...file(name), kind }] });
      for (const steps of [
        { a: made("review", "verdict"), review },
        { a: made("generic", "scores"), b: matrix("scores") },
        { a: made("scores", "x"), b: matrix("scores") },
        { a: made("decision-matrix", "x"), b: matrix() },
        { a: made("generic", "decisionMatrix"), b: matrix() },
      ])
        expect(errors(line(steps))).toEqual([]);
    });

    it("is told in few words, however long and many the names are", () => {
      const long = "é😀".repeat(5_000);
      const produces = [long, ...Array.from({ length: 11 }, (_, i) => `f${i}`)].map(file);
      const inputs = Array.from({ length: 49 }, (_, i) => ({ name: i ? `n${i}` : `${long}!` }));
      const found = errors(line({ make: { ...agent, produces }, use: { ...agent, inputs } }));
      expect(found).toHaveLength(49);
      const short = `'${"é😀".repeat(20)}…'`;
      expect(found[0]!.message).toBe(
        `needs a file named ${short}, but the files this graph's steps make are named ${short}, 'f0', 'f1', 'f2', 'f3', 'f4', 'f5', 'f6' and 4 more`,
      );
      expect(JSON.stringify(found).length).toBeLessThan(20_000);
    });

    it("is not told where the run can find one, or can do without", () => {
      const verdict = { type: "decision", options: ["a", "b"], source: { kind: "artifact", field: "ok" } };
      const fine: Steps[] = [
        { a: { ...agent, produces: [file("x")] }, b: needs("x") },
        // Without a name, a file is named after its kind; an output, after its step.
        { a: { ...agent, produces: [file()] }, b: needs("generic") },
        { a: { ...agent, output: { schema: { type: "object" } } }, b: needs("a") },
        {
          a: { ...agent, produces: [file("x")] },
          b: { ...verdict, source: { ...verdict.source, artifact: "generic" } },
        },
        // The review a loop's first round does not have yet.
        { a: needs("x", { required: false }) },
        // A published workflow may make it.
        { a: { type: "subworkflow", workflow: "test-suite" }, b: needs("x") },
      ];
      for (const steps of fine) expect(errors(line(steps))).toEqual([]);
    });
  });

  it("gives a problem inside nested graphs the path it has in the arguments", () => {
    const inner = { ...line({ body: { ...agent, agent: "nobody" } }), edges: [{ from: "start", to: "gone" }] };
    const graph = line({
      nodes: {
        type: "loop",
        mode: "until",
        condition: "true",
        body: { graph: line({ p: { type: "parallel", branches: { a: { graph: inner } } } }) },
      },
    });
    const at = "graph.nodes.nodes.body.graph.nodes.p.branches.a.graph";
    expect(paths(graph)).toEqual(expect.arrayContaining([`${at}.edges[0]`, `${at}.nodes.body.agent`]));
  });

  it("lists no more than its limit, and says how many it left out", () => {
    const steps = Object.fromEntries(Array.from({ length: 60 }, (_, i) => [`s${i}`, { ...agent, agent: "nobody" }]));
    const found = errors(line(steps));
    expect(found).toHaveLength(ONE_OFF_MAX_ISSUES);
    expect(found.at(-1)).toEqual({ path: "graph", message: "11 more issues are not listed" });
  });

  it("refuses arguments too large or too deep to approve", () => {
    expect(errors(line({ build: { ...agent, prompt: "é".repeat(40_000) } }))[0]!.message).toMatch(/over the 65536/);
    let deep: unknown = 1;
    for (let i = 0; i < 20_000; i++) deep = [deep];
    expect(errors(line({ s: { type: "set", vars: { deep } } }))[0]!.message).toMatch(/nests deeper/);
  });

  it("does not change what it was given", () => {
    const graph = line({ l: { type: "loop", mode: "until", condition: "true", body: { graph: line({ a: agent }) } } });
    const before = structuredClone(graph);
    check(graph);
    expect(graph).toEqual(before);
  });
});

it("lists every prompt and published workflow in a graph, by the paths its issues use", () => {
  const result = check(
    line({
      l: { type: "loop", mode: "until", condition: "true", body: { graph: line({ a: agent }) } },
      p: { type: "parallel", branches: { b: { workflow: "test-suite" } } },
      d: { type: "decision", source: { kind: "agent", agent: "claude", prompt: "?" }, options: ["a"] },
      s: { type: "subworkflow", workflow: "test-suite" },
    }),
  );
  if (!result.ok) throw new Error("expected a valid graph");
  expect(oneOffParts(result.graph).map((part) => [part.kind, part.path])).toEqual([
    ["agent", "graph.nodes.l.body.graph.nodes.a"],
    ["workflow", "graph.nodes.p.branches.b"],
    ["agent", "graph.nodes.d.source"],
    ["workflow", "graph.nodes.s.workflow"],
  ]);
});

describe("the questions in a graph", () => {
  const questions = (steps: Steps) => {
    const result = check(line(steps));
    if (!result.ok) throw new Error(JSON.stringify(result.validation.errors));
    return oneOffParts(result.graph).filter((part) => part.kind === "question");
  };

  it("says which only a person answers, and when a gate answers itself and with what", () => {
    const gate = { type: "gate", question: "Go on?" };
    const found = questions({
      person: gate,
      first: { ...gate, autoApproveWhen: "vars.quick" },
      named: { ...gate, autoApproveWhen: "vars.quick", autoOption: "reject" },
      human: { type: "decision", source: { kind: "human", question: "Which?" }, options: ["a"] },
      computed: { type: "decision", source: { kind: "expression", expr: "'a'" }, options: ["a"] },
    });
    expect(found.map((q) => [q.nodeId, q.kind === "question" && q.automatic])).toEqual([
      ["person", null],
      ["first", { when: "vars.quick", option: "approve" }],
      ["named", { when: "vars.quick", option: "reject" }],
      ["human", null],
    ]);
  });

  it("finds a gate that answers itself inside a nested graph", () => {
    const body = { graph: line({ ask: { type: "gate", question: "?", autoApproveWhen: "true" } }) };
    expect(questions({ l: { type: "loop", mode: "until", condition: "true", body } })).toMatchObject([
      { path: "graph.nodes.l.body.graph.nodes.ask", automatic: { when: "true", option: "approve" } },
    ]);
  });
});

describe("the published workflows a graph can reach", () => {
  const runs = (workflow: string) => line({ go: { type: "subworkflow", workflow } });
  const reach = (workflow: string) => {
    const result = check(runs(workflow));
    if (!result.ok) throw new Error(JSON.stringify(result.validation.errors));
    return oneOffReach(result.graph, context.workflow).reached;
  };

  it("lists them once each, through one another and round a circle", () => {
    expect(reach("outer").map((w) => w.definition.id)).toEqual(["outer", "inner"]);
    expect(reach("inner").map((w) => w.definition.id)).toEqual(["inner", "outer"]);
    expect(reach("literal").map((w) => w.definition.id)).toEqual(["literal", "inner", "outer"]);
  });

  it("says what each may do that a one-off graph may not, at any depth", () => {
    const [outer, inner] = reach("outer");
    expect(outer!.extras).toEqual([]);
    expect(inner!.extras).toEqual([
      { path: "workflow(inner).hooks", what: "hooks" },
      { path: "workflow(inner).inputSchema.fields.token.type", what: "secretInput" },
      { path: "workflow(inner).nodes.build.branches.b.graph.nodes.run.command", what: "command" },
      { path: "workflow(inner).nodes.deploy", what: "plugin" },
      { path: "workflow(inner).nodes.secret.secretEnv", what: "secretEnv" },
    ]);
  });

  it("says which of their gates answer themselves", () => {
    expect(reach("outer")[1]!.parts.filter((part) => part.kind === "question")).toEqual([
      {
        kind: "question",
        path: "workflow(inner).nodes.ask",
        nodeId: "ask",
        automatic: { when: "vars.quick", option: "approve" },
      },
    ]);
  });

  it("refuses a graph whose published workflows cannot all be listed, however far down", () => {
    const why = "workflow(chooser).nodes.each.forEach.workflow chooses a workflow while it runs";
    for (const id of ["chooser", "to-chooser"])
      expect(errors(runs(id))).toEqual([
        { path: "graph.nodes.go.workflow", message: expect.stringContaining(why) as string },
      ]);
    expect(errors(runs("broken"))).toEqual([
      { path: "graph.nodes.go.workflow", message: "workflow(broken).nodes.go.workflow names unknown workflow 'gone'" },
    ]);
  });
});

describe("the contract", () => {
  it("is on only with both flags", () => {
    const on = (incubating: string, experimental: string) =>
      oneOffWorkflowsEnabled({
        env: { ORRERY_INCUBATING: incubating, ORRERY_EXPERIMENTAL: experimental },
        optIns: {},
      });
    expect(on("one-off-workflows", "coordinator")).toBe(true);
    expect(on("one-off-workflows", "")).toBe(false);
    expect(on("", "coordinator")).toBe(false);
  });

  it("takes a task of one visible line and a bounded turn limit", () => {
    const parse = (more: object) => RunOneOffWorkflowArgsSchema.safeParse({ task: "Tidy", graph: {}, ...more }).success;
    expect(parse({})).toBe(true);
    for (const more of [{ task: "a\nb" }, { task: "a\u202eb" }, { maxTurns: 0 }, { maxTurns: 1001 }, { id: "x" }])
      expect(parse(more), JSON.stringify(more)).toBe(false);
  });

  it("keeps the marker and the turn limit on a run and its summary", () => {
    const oneOff = { task: "Tidy up", graphRevision: `sha256:${"0".repeat(64)}` };
    const events = [
      {
        id: "evt_1",
        seq: 0,
        at: "2026-12-25T00:00:00.000Z",
        runId: "run_1",
        type: "run.created",
        payload: {
          workflowId: "orrery-one-off-1",
          workflowVersion: "1",
          workspace: { hostId: "local", cwd: "/w" },
          vars: {},
          oneOff,
          turnLimit: { max: 30 },
        },
      },
    ] as unknown as OrreryEvent[];
    const state = reduceRun(events);
    expect(state.run).toMatchObject({ oneOff, turnLimit: { max: 30 } });
    expect(runSummary(state)).toMatchObject({ oneOff, turnLimit: { max: 30 } });
    expect(reduceRunSummary(events)).toEqual(runSummary(state));
  });
});
