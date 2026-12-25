/** Makes up workflows for `workflows.rec.mjs`: valid ones, most of which do something and come to an end. */

/** `random` is from 0 to 1. With `agents`, about half of the steps are agents', and there are `turns` for them. */
export function workflows(random, { crash, agents = false }) {
  const below = (count) => Math.floor(random() * count);
  const pick = (list) => list[below(list.length)];
  const chance = (share) => random() < share;
  const some = (most, make) => Array.from({ length: below(most + 1) }, make);
  const maybe = (share, key, make) => (chance(share) ? { [key]: make() } : {});

  const VARS = ["n", "word", "list", "deep", "flag", "gone"];
  const literal = () =>
    pick([
      0,
      1,
      2,
      3.5,
      -1,
      "",
      "a word",
      "é, “ü”",
      true,
      false,
      null,
      [],
      [1, 2, 3],
      ["b", "a"],
      { key: "v", n: 1 },
      { list: [{ id: "x" }] },
    ]);
  const number = () =>
    pick([
      "vars.n",
      "len(vars.list)",
      "1",
      "2",
      "default(vars.gone, 4)",
      "vars.deep.n",
      "index",
      "num('3')",
      "steps.start.attempt",
    ]);
  const value = () =>
    pick([
      () => `vars.${pick(VARS)}`,
      () => `${number()} ${pick(["+", "-", "*", "%", "/"])} ${number()}`,
      () => `${condition()} ? ${pick(["vars.word", "'yes'", number()])} : ${pick(["'no'", "vars.list"])}`,
      () => `default(vars.${pick(VARS)}, 'none')`,
      () => `join(vars.list, '-')`,
      () => `upper(vars.word) + '!'`,
      () => `keys(vars.deep)`,
      () => `range(${1 + below(3)})`,
      () => `{{ vars.word }}`,
      () => "item",
      () =>
        // Never an `undefined` in a list: while the process lives, a var keeps it so in TypeScript and is `null` in Rust.
        "[default(item, 0), default(index, 0), default(iteration, 0)]",
      () => "steps.start.status",
      () => "choice",
      () => `json(vars.${pick(VARS)})`,
      () => "{ a: vars.n, b: [vars.word] }",
      () => "vars.deep.not.there",
    ])();
  const condition = () =>
    pick([
      () => `${number()} ${pick(["<", ">", "==", "!=", ">=", "<="])} ${number()}`,
      () => "vars.flag",
      () => "not vars.flag",
      () => `exists(vars.${pick(VARS)})`,
      () => "vars.word contains 'a'",
      () => "empty(vars.list)",
      () => "'a' in vars.list",
      () => "vars.word matches '^a'",
      () => pick(["true", "false"]),
    ])();
  const settings = (share = 0.6) =>
    Object.fromEntries(some(3, () => [pick([...VARS, "extra"]), chance(share) ? `=${value()}` : literal()]));

  /** Ids of workflows that a step may name. The later ones name none, so that nothing goes round. */
  const OTHERS = ["one", "two", "three"];
  const target = (depth, from) => {
    const names = OTHERS.slice(from);
    return names.length > 0 && chance(0.4) ? { workflow: pick(names) } : { graph: graph(depth + 1, from) };
  };

  const result = () => ({
    data: Object.fromEntries(some(2, () => [pick(["seen", "count", "why"]), literal()])),
    ...maybe(0.2, "choice", () => pick(["yes", "no"])),
    ...maybe(0.06, "outcome", () => pick(["success", "failure", "cancelled"])),
  });
  const reference = () => ({
    ...pick([{ name: "note" }, { kind: "report" }, { kind: "note", name: "note" }, { name: "none" }]),
    required: chance(0.2),
  });
  const writing = (name) => ({
    do: "artifact",
    name,
    kind: pick(["note", "report"]),
    content: pick(["Plain.\n", "---\nchoice: yes\nverdict: no\nn: 3\n---\nWith fields.\n", '{ "choice": "no" }']),
  });
  const action = (depth, from) =>
    pick([
      () => ({ do: "vars", vars: Object.fromEntries(some(2, () => [pick(VARS), literal()])) }),
      () => ({ do: "evaluate", as: "came", expr: value() }),
      () => ({
        do: "render",
        as: "text",
        body: `{{ vars.word }} of {{ vars.${pick(VARS)} }}{{#if vars.flag}}, set{{/if}}`,
      }),
      () => writing(pick(["note", "report"])),
      () => ({ do: "inputs", as: "read", refs: [reference(), ...some(1, reference)] }),
      () =>
        depth < 2
          ? {
              do: "child",
              as: "child",
              target: childTarget(depth, from),
              vars: settings(0),
              ...maybe(0.5, "branch", () => pick(["a", "b"])),
            }
          : { do: "evaluate", as: "came", expr: "run.workflowId" },
    ])();
  const childTarget = (depth, from) => {
    const to = target(depth, from);
    return to.graph ? { ...to, inlineId: pick(["inline", "own"]) } : to;
  };
  const ending = () =>
    chance(0.72)
      ? { do: "finish", result: result() }
      : pick([
          () => ({
            do: "fail",
            code: pick(["BUSY", "NOT_TODAY"]),
            message: "It did not work.",
            retryable: chance(0.7),
            ...maybe(0.8, "effect", () => pick(["none", "repeatable"])),
          }),
          () => ({ do: "throw", message: "It fell over." }),
          () => ({ do: "pause", reason: "Not now." }),
          () => ({ do: "cancel", parent: chance(0.5) }),
        ])();
  const probe = (depth, from) => ({
    type: "custom:probe",
    script: Array.from({ length: 1 + below(3) }, (_, at) => [
      ...some(2, () => action(depth, from)),
      at === 2 ? { do: "finish", result: result() } : ending(),
    ]),
    ...maybe(0.5, "maxAttempts", () => 1 + below(3)),
  });

  const options = () =>
    pick([
      ["yes", "no"],
      [
        { id: "yes", label: "Go on" },
        { id: "no", label: "Stop", consequence: "It ends." },
      ],
      ["yes"],
    ]);
  const decision = () => ({
    type: "decision",
    source: pick([
      () => ({ kind: "expression", expr: pick([`${condition()} ? 'yes' : 'no'`, "'yes'", "'maybe'", value()]) }),
      () => ({ kind: "human", question: "Go on with {{ vars.word }}?" }),
      () => ({
        kind: "artifact",
        artifact: pick(["note", "report"]),
        ...maybe(0.4, "field", () => pick(["verdict", "n"])),
      }),
      ...(agents
        ? [
            () => ({
              kind: "agent",
              agent: agentName(),
              prompt: asked(),
              ...maybe(0.3, "inputs", () => [reference()]),
              ...maybe(0.3, "produces", () => ({ kind: "decision", path: "{{ vars.n }}/choice.md" })),
              ...maybe(0.2, "field", () => "verdict"),
            }),
          ]
        : []),
    ])(),
    options: options(),
    ...maybe(0.5, "defaultOption", () => "yes"),
  });
  const gate = () => ({
    type: "gate",
    question: "Is {{ vars.word }} right?",
    ...maybe(0.5, "options", options),
    ...maybe(0.5, "autoApproveWhen", condition),
    ...maybe(0.3, "autoOption", () => "yes"),
  });
  const FIELDS = "---\nchoice: yes\nverdict: approve\nby:\n  whom: me\n---\nIt is done, all of it.\n";
  const deliverable = () => {
    const kind = pick(["note", "report", "decision"]);
    return {
      kind,
      ...maybe(0.6, "name", () => pick(["note", "report"])),
      path: pick(["note.md", "out/{{ vars.n }}.md", "deep/{{ vars.word }}/report.json", `${kind}.md`]),
      ...maybe(0.2, "required", () => false),
      ...maybe(0.15, "mediaType", () => "application/json"),
      ...maybe(0.4, "validate", () => ({
        ...maybe(0.6, "requiredFields", () => pick([["verdict"], ["verdict", "by.whom"]])),
        ...maybe(0.6, "fieldValues", () => ({ verdict: pick([["approve"], ["approve", "reject"]]) })),
        ...maybe(0.5, "minBodyLength", () => 12),
      })),
    };
  };
  const agentName = () =>
    chance(0.02)
      ? "nobody"
      : pick(["one", "one", "two", "two", { id: "one" }, { id: "two" }, { role: "writer" }, { role: "reviewer" }]);
  /** For what only `two` can do. */
  const able = () => (chance(0.9) ? "two" : "one");
  const asked = () =>
    pick([
      "Write about {{ vars.word }}.",
      "Look at {{ inputs.note.content }} and at {{ vars.deep.key }}.",
      "{{#each deliverables as d}}- {{ d.kind }} {{ d.required }}\n{{/each}}{{ vars.list }}",
      "{{#if vars.flag}}Yes{{else}}No{{/if}}: {{ vars.gone }}{{ vars.extra }}",
      "é, “ü” {{ vars.n }} 😀 " + "and more of it ".repeat(30),
    ]);
  const typed = () => ({
    schema: {
      type: "object",
      required: ["verdict"],
      properties: { verdict: { type: "string", enum: ["approve", "reject"] }, n: { type: "integer" } },
    },
    ...maybe(0.5, "kind", () => "decision"),
    ...maybe(0.5, "name", () => pick(["note", "report"])),
  });
  const agentStep = () => {
    if (chance(0.08)) {
      const run = ["check", pick(["it", "all of it"])];
      return { type: "agent", agent: able(), command: { run, ...maybe(0.5, "name", () => "note") } };
    }
    if (chance(0.08)) {
      const review = pick([
        { target: "uncommitted-changes" },
        { target: "base-branch", branch: "main", name: "report" },
        { target: "commit", sha: "abc1234", title: "One" },
      ]);
      return { type: "agent", agent: able(), review };
    }
    const output = maybe(0.15, "output", typed);
    return {
      type: "agent",
      agent: output.output ? able() : agentName(),
      prompt: asked(),
      ...maybe(0.3, "inputs", () => [{ ...reference(), ...maybe(0.3, "as", () => "note") }]),
      ...maybe(0.8, "produces", () => some(2, deliverable)),
      ...output,
      ...maybe(0.6, "completion", () => ({
        ...maybe(0.15, "mode", () => "artifact-present"),
        ...maybe(0.7, "maxFollowUps", () => below(3)),
        ...maybe(0.5, "maxAttempts", () => 1 + below(3)),
      })),
      ...maybe(0.4, "vars", () => settings()),
    };
  };
  /** What an agent does when it is asked next: mostly what it was asked for. */
  const turn = () => ({
    says: some(2, () =>
      pick([
        { kind: "agent_message_chunk", text: "I am on it. " },
        { kind: "agent_message_chunk", text: "é, “ü” 😀" },
        { kind: "agent_thought_chunk", text: "Hm." },
        { kind: "tool_call", toolCallId: "call-1", title: "Read note.md", toolKind: "read", status: "completed" },
        { kind: "plan", planEntries: [{ content: "Think", status: "pending", priority: "high" }] },
      ]),
    ),
    writes: pick([
      [FIELDS],
      [FIELDS],
      [FIELDS],
      [FIELDS, null],
      [null],
      [
        pick([
          "---\nchoice: no\nverdict: reject\n---\nShort.\n",
          "Plain words only.\n",
          "",
          "---\nchoice: [broken\n---\nx",
          '{ "choice": "no", "verdict": "approve", "by": { "whom": "me" } }',
          "---\nchoice: yes\nverdict: maybe\n---\nIt is done, all of it.\n",
        ]),
      ],
    ]),
    stop: chance(0.85) ? "end_turn" : pick(["max_tokens", "refusal", "max_turn_requests", "cancelled"]),
    waits: chance(0.03),
    leaves: chance(0.04),
    fails: chance(0.92)
      ? null
      : pick([
          { code: "AGENT_TRANSPORT", message: "The agent went away." },
          { code: "AGENT_PROTOCOL", message: "The agent said something else." },
          { message: "It fell over." },
        ]),
    answer: pick([
      null,
      "All is well.",
      '{ "verdict": "approve", "n": 1 }',
      '{ "verdict": "approve" }',
      '{ "verdict": 1 }',
    ]),
    ran: chance(0.7)
      ? { outcome: "ran", exitCode: chance(0.8) ? 0 : 2, stdout: "fine\n", stderr: pick(["", "careful\n"]) }
      : { outcome: "denied", decision: "rejected" },
  });
  const loop = (depth, from) => {
    const mode = pick(["while", "until", "forEach"]);
    return {
      type: "loop",
      mode,
      ...(mode === "forEach"
        ? { items: pick(["vars.list", "[1, 2]", "['x', 'y', 'z']", "range(2)", "vars.word", "[]"]) }
        : { condition: pick([condition(), `iteration ${mode === "while" ? "<" : ">="} 2`]) }),
      ...maybe(0.2, "itemVar", () => "thing"),
      ...maybe(0.2, "indexVar", () => "at"),
      maxIterations: 1 + below(3),
      ...maybe(0.4, "breakOnFailure", () => chance(0.5)),
      body: target(depth, from),
    };
  };
  const parallel = (depth, from) => ({
    type: "parallel",
    // One at a time: what siblings write at once has no order that both languages must share.
    concurrency: 1,
    ...maybe(0.4, "join", () => pick(["all", "any"])),
    ...maybe(0.4, "failFast", () => chance(0.5)),
    ...(chance(0.5)
      ? {
          branches: Object.fromEntries(
            ["left", "right", "b2"].slice(0, 1 + below(3)).map((name) => [name, target(depth, from)]),
          ),
        }
      : {
          forEach: {
            items: pick(["vars.list", "[{ id: 'p', after: ['q'] }, { id: 'q' }]", "[3, 4]", "vars.word"]),
            ...maybe(0.5, "key", () => pick(["item.id", "item", "'k' + index"])),
            ...maybe(0.3, "dependsOn", () => pick(["item.after", "[]", "default(item.after, [])"])),
            ...maybe(0.2, "itemVar", () => "thing"),
            ...(from < 3 && chance(0.2)
              ? { workflow: pick(["'three'", "index == 0 ? 'three' : 'none'"]) }
              : { body: target(depth, from) }),
          },
        }),
  });
  const subworkflow = (from) => ({
    type: "subworkflow",
    workflow: pick(OTHERS.slice(from)),
    ...maybe(0.7, "vars", settings),
  });

  const node = (depth, from) => {
    const kinds = [
      () => ({ type: "set", vars: settings() }),
      () => probe(depth, from),
      () => probe(depth, from),
      decision,
    ];
    if (depth === 0) kinds.push(gate);
    if (depth < 2)
      kinds.push(
        () => loop(depth, from),
        () => parallel(depth, from),
      );
    if (from < OTHERS.length) kinds.push(() => subworkflow(from));
    if (agents) kinds.push(...Array.from({ length: depth === 0 ? 9 : 4 }, () => agentStep));
    return { ...pick(kinds)(), ...maybe(0.05, "maxAttempts", () => 2) };
  };

  /** Forward edges only, but for a way back that a counter closes. */
  function graph(depth, from) {
    const count = 1 + below(depth === 0 ? 5 : 2);
    const ids = Array.from({ length: count }, (_, i) => `${"abcde"[i]}${chance(0.1) ? "-x" : ""}`);
    const nodes = { start: { type: "start" } };
    const edges = [{ from: "start", to: ids[0] }];
    for (const [i, id] of ids.entries()) {
      nodes[id] = node(depth, from);
      // What a decision reads is mostly there.
      const read = nodes[id].source?.artifact;
      if (read && i > 0 && chance(0.8))
        nodes[ids[i - 1]] = { type: "custom:probe", script: [[writing(read), { do: "finish", result: result() }]] };
      const later = [...ids.slice(i + 1), "end", ...(chance(0.15) ? ["bad"] : [])];
      for (const _ of some(2, () => 0))
        edges.push({
          from: id,
          to: pick(later),
          when: pick([condition(), "choice == 'yes'", "choice == 'no'", "outcome == 'success'"]),
        });
      if (chance(0.93)) edges.push({ from: id, to: later[0] });
    }
    if (depth === 0 && chance(0.2)) {
      nodes.round = { type: "set", vars: { round: "=default(vars.round, 0) + 1" } };
      edges.unshift({ from: ids.at(-1), to: "round", when: "default(vars.round, 0) < 2" });
      edges.push({ from: "round", to: ids[0] });
    }
    nodes.end = {
      type: "end",
      ...maybe(0.1, "outcome", () => pick(["success", "failure", "cancelled"])),
      ...maybe(0.2, "message", () => "Done with {{ vars.word }}."),
    };
    if (edges.some(({ to }) => to === "bad"))
      nodes.bad = { type: "end", outcome: "failure", message: "The wrong way." };
    return { start: "start", nodes, edges };
  }

  const definition = (id, from, depth) => ({
    id,
    name: `Made up: ${id}`,
    version: "1",
    ...graph(depth, from),
    vars: {
      n: below(4),
      word: pick(["a word", "wörd", ""]),
      list: pick([[], ["a", "b"], [1, 2, 3]]),
      deep: { n: 2, key: "v" },
      flag: chance(0.5),
    },
  });
  return {
    workflows: [definition("main", 0, 0), definition("one", 1, 1), definition("two", 2, 1), definition("three", 3, 1)],
    vars: settings(0),
    // The number of the option, or a word that may be none.
    answers: Array.from({ length: 8 }, () => (chance(0.9) ? below(2) : pick(["yes", "no", "approve", "maybe"]))),
    ...(agents && { turns: Array.from({ length: 12 }, turn) }),
    ...(crash && { crash: { at: 1 + below(pick([12, 24, 60])), kept: chance(0.5) } }),
  };
}
