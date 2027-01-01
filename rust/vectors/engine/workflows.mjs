/** Makes up workflows for `workflows.rec.mjs`: valid ones, most of which do something and come to an end. */

/** Schemas of a typed result, some of which no placeholder fits (#1809). */
const SHAPES = [
  { type: "object", properties: { verdict: { enum: [null, "reject"] }, by: { type: ["null", "string"] } } },
  { type: "object", properties: { n: { type: "integer", minimum: 3 }, verdict: { pattern: "^z", type: "string" } } },
  { type: "object", properties: { verdict: { type: "string", pattern: "^z" } }, required: ["verdict"] },
  { type: "object", properties: { verdict: { type: "string", default: "approve" } }, additionalProperties: false },
];
/** What a command's fixture may not say. */
const ODD_RESULTS = ["fine", '{ "exitCode": "1" }', '{ "exitCode": 1.5, "out": "x", "stderr": null }', "[]", "null"];

/**
 * `random` is from 0 to 1. With `agents`, about half of the steps are agents', and there are `turns` for them.
 * With `wide` there is also what is rarer: declared inputs, templates, matrices, overrides, a second crash, a
 * recovery from a checkpoint. With `given`, agents get servers, skills, secrets, limits and models, and lose them.
 * With `binary`, much of what the steps produce is not text. With `dry`, the first workflow is for a dry run, which
 * does nothing that a probe does, and comes with `fixtures`. With `limited`, the run has a limit on its agent turns.
 */
export function workflows(random, { crash, agents, wide, given, binary, dry, limited }) {
  const below = (count) => Math.floor(random() * count);
  const pick = (list) => list[below(list.length)];
  const chance = (share) => random() < share;
  const some = (most, make) => Array.from({ length: below(most + 1) }, make);
  const maybe = (share, key, make) => (chance(share) ? { [key]: make() } : {});
  /** Draws nothing without `wide`, so that the other stories stay as they are. */
  const rarely = (share, make, otherwise) => (wide && chance(share) ? make() : otherwise());
  /** The same without `binary`. */
  const inBytes = (share, make, otherwise) => (binary && chance(share) ? make() : otherwise());

  // What a declaration calls sensitive is taken out of everything that is kept, inside the words too. So no value here
  // may be something that an id holds by chance: ids have no "i", "l", "o" or "u", and the numbers are long there.
  const NUMBERS = wide ? [102030, 405060, 708090, 504030] : [0, 1, 2, 3];
  const VARS = ["n", "word", "list", "deep", "flag", "gone"];
  const literal = () =>
    pick([
      ...NUMBERS.slice(0, 3),
      3.5,
      -1,
      "",
      "a word",
      "é, “ü”",
      true,
      false,
      null,
      [],
      [102030, 405060, 708090],
      ["io", "lo"],
      { code: "vol", no: 706050 },
      { list: [{ id: "ox" }] },
    ]);
  const number = () =>
    pick([
      "vars.n",
      "len(vars.list)",
      "1",
      "2",
      "default(vars.gone, 4)",
      "vars.deep.no",
      "index",
      "num('3')",
      "steps.start.attempt",
    ]);
  const value = () =>
    inBytes(
      0.25,
      () =>
        pick([
          "artifacts.note.content",
          "artifacts.report.size",
          "artifactsByKind.report.mediaType",
          "[artifacts.report.name, artifacts.note.data]",
        ]),
      plainValue,
    );
  const plainValue = () =>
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
      () => "'lo' in vars.list",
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
    ...rarely(
      0.3,
      () => ({
        ...maybe(0.3, "kind", () => pick(["note", "report"])),
        ...maybe(0.3, "name", () => pick(["note", "report"])),
        fromNode: pick(["a", "b", "c"]),
      }),
      () => pick([{ name: "note" }, { kind: "report" }, { kind: "note", name: "note" }, { name: "none" }]),
    ),
    required: chance(0.2),
  });
  const writing = (name) => ({
    do: "artifact",
    name,
    kind: pick(["note", "report"]),
    content: pick(["Plain.\n", "---\nchoice: yes\nverdict: no\nn: 3\n---\nWith fields.\n", '{ "choice": "no" }']),
  });
  const PICTURE = "\x89PNG\r\n\x1a\n\0\xff\xfe\xed\xa0\x80 \xc3";
  /** A file that is not text, or looks as if it were: a byte for each character. */
  const bytes = () =>
    Buffer.from(
      pick([
        PICTURE,
        PICTURE,
        "%PDF-1.7\n\xe2\xe3\xcf\xd3\nvalue-of-gh\0",
        "\xffvalue-of-npm",
        "v\0a\0l\0u\0e\0-\0o\0f\0-\0g\0h\0",
        "",
        "---\nchoice: yes\nverdict: approve\n---\nIt is done, all of it.\n",
        "\xef\xbb\xbfPlain words only.\n\xf0\x9f\x98",
      ]),
      "latin1",
    ).toString("base64");
  const BINARY = ["image/png", "application/pdf; a=b", "application/octet-stream", "x/y"];
  const recording = () => ({
    do: "bytes",
    name: pick(["note", "report"]),
    kind: pick(["note", "report"]),
    mediaType: pick(BINARY),
    base64: bytes(),
    ...maybe(0.5, "path", () => "/work/pic.png"),
  });
  /** A decision matrix, mostly a valid one. */
  const matrix = () => {
    const criteria = ["cost", "speed", "risk"].slice(0, 1 + below(3));
    const score = () => (chance(0.95) ? below(11) / 2 : pick([9, -1, "high"]));
    return {
      do: "artifact",
      name: pick(["decisionMatrix", "decisionMatrix", "matrix"]),
      kind: "decision-matrix",
      content: JSON.stringify({
        ...maybe(0.95, "key", () => "stack"),
        ...maybe(0.95, "title", () => "What to build it on"),
        ...maybe(0.95, "criteria", () =>
          criteria.map((key) => ({
            key,
            ...maybe(0.97, "name", () => `The ${key}`),
            weight: chance(0.95) ? 1 + below(3) : 0,
            ...maybe(0.5, "direction", () => pick(["maximize", "minimize"])),
          })),
        ),
        options: ["yes", "no", "later"].slice(0, 1 + below(3)).map((key) => ({
          key,
          ...maybe(0.97, "name", () => key.toUpperCase()),
          scores: Object.fromEntries(criteria.filter(() => chance(0.95)).map((name) => [name, score()])),
        })),
        ...maybe(0.4, "scale", () => pick([5, 10])),
        ...maybe(0.3, "chosen", () => pick(["yes", "no", "never"])),
        ...maybe(0.3, "rationale", () => "It is what we know."),
      }),
    };
  };
  const action = (depth, from) =>
    pick([
      () => ({ do: "vars", vars: Object.fromEntries(some(2, () => [pick(VARS), literal()])) }),
      () => ({ do: "evaluate", as: "came", expr: value() }),
      () => ({
        do: "render",
        as: "text",
        body: `{{ vars.word }} of {{ vars.${pick(VARS)} }}{{#if vars.flag}}, set{{/if}}`,
      }),
      () => inBytes(0.6, recording, () => writing(pick(["note", "report"]))),
      () => ({ do: "inputs", as: "read", refs: [reference(), ...some(1, reference)], ...(binary && { whole: true }) }),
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
  const set = () => ({ type: "set", vars: settings() });
  const probe = (depth, from) => (dry && chance(0.95) ? set() : acting(depth, from));
  const acting = (depth, from) => ({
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
    source: rarely(
      0.3,
      () => ({
        kind: "matrix",
        ...maybe(0.3, "artifact", () => pick(["matrix", "note"])),
        ...maybe(0.3, "decision", () => "other"),
      }),
      pick([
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
                ...(given && maybe(0.35, "capabilities", scope)),
              }),
            ]
          : []),
      ]),
    ),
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
  /** Names of what is not text, or nearly so, and what may be said of a file that is text all the same. */
  const PICTURES = ["pic.png", "pic.png", "out/{{ vars.n }}.PDF", "deep/{{ vars.word }}/all.tar.gz", "pic.svg", ".png"];
  const TEXT = ["image/svg+xml", "TEXT/html; charset=utf-8", "markdown", "application/json"];
  const deliverable = () => {
    const picture = binary && chance(0.6);
    const kind = pick(["note", "report", "decision"]);
    return {
      kind,
      ...maybe(0.6, "name", () => pick(["note", "report"])),
      path: pick(
        picture ? PICTURES : ["note.md", "out/{{ vars.n }}.md", "deep/{{ vars.word }}/report.json", `${kind}.md`],
      ),
      ...maybe(0.2, "required", () => false),
      ...(picture
        ? maybe(0.4, "mediaType", () => pick([...BINARY, ...TEXT]))
        : maybe(0.15, "mediaType", () => "application/json")),
      ...maybe(picture ? 0.1 : 0.4, "validate", () => ({
        ...maybe(0.6, "requiredFields", () => pick([["verdict"], ["verdict", "by.whom"]])),
        ...maybe(0.6, "fieldValues", () => ({ verdict: pick([["approve"], ["approve", "reject"]]) })),
        ...maybe(0.5, "minBodyLength", () => 12),
      })),
    };
  };
  const answering = (kind) => ({
    kind,
    path: "note.md",
    validate: { fieldValues: { choice: ["yes"], verdict: ["no"] } },
  });
  const agentName = () =>
    given && chance(0.25)
      ? "three"
      : chance(0.02)
        ? "nobody"
        : pick(["one", "one", "two", "two", { id: "one" }, { id: "two" }, { role: "writer" }, { role: "reviewer" }]);
  /** For what only `two` can do. */
  const able = () => (chance(0.9) ? "two" : "one");
  const asked = () =>
    pick([
      "Write about {{ vars.word }}.",
      "Look at {{ inputs.note.content }} and at {{ vars.deep.code }}.",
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
  /** What a step's agent gets beside, or instead of, what it always has. */
  const selection = (ids, rarer) => {
    const id = () => (chance(0.04) ? pick(rarer) : pick(ids));
    return chance(0.3)
      ? { replace: [...new Set(some(3, id))] }
      : { ...maybe(0.7, "enable", () => [id()]), ...maybe(0.3, "disable", () => [id()]) };
  };
  const scope = () => ({
    ...maybe(0.7, "mcpServers", () => selection(["git", "web"], ["gone", "mute", "none"])),
    ...maybe(0.4, "skills", () => selection(["style", "house"], ["none"])),
  });
  /** A step that writes files, mostly some that are not text, and is shown what others wrote. */
  const drawing = (from) => ({
    type: "agent",
    agent: pick(["one", "two", ...(given ? ["three"] : [])]),
    prompt: pick([
      "Draw {{ vars.word }}.",
      "Like {{ artifacts.note.content }}, in {{ artifacts.note.size }} bytes.",
      "{{#each inputs as input}}{{ input.name }}: {{ input.content }}\n{{/each}}",
      "{{#each artifacts as a}}{{ a.mediaType }} {{ a.content }}\n{{/each}}",
    ]),
    ...maybe(0.6, "inputs", () => [{ ...pick([{ name: "note" }, { name: "report" }]), required: false }]),
    produces: [deliverable(), ...some(1, deliverable)],
    ...maybe(0.5, "completion", () => ({ maxFollowUps: below(3), maxAttempts: 1 + below(3) })),
    ...(given && from === 0 && maybe(0.5, "secretEnv", () => ({ TOKEN: "key" }))),
  });
  /** Its result is what Orrery itself records of it: typed, a code review's or a command's (#1809). */
  const recorded = () =>
    pick([
      commandStep,
      reviewStep,
      () => ({
        ...agentStep(),
        // Neither of the two has a typed result.
        command: undefined,
        review: undefined,
        ...(chance(0.5) ? { prompt: asked(), template: undefined } : { template: "ask", prompt: undefined }),
        agent: able(),
        output: { ...typed(), ...maybe(0.5, "schema", () => pick(SHAPES)) },
      }),
    ])();
  const rehearsed = () => pick([drawing, agentStep, recorded, recorded])();
  /** What a step's agent is given beside its task. The secrets are inputs of the first workflow alone. */
  const givenStep = (from) => {
    if (binary && chance(0.7)) return drawing(from);
    const step = agentStep();
    if (chance(0.12))
      Object.assign(step, { agent: chance(0.9) ? "three" : "two", limits: { maxTurns: 1 + below(12) } });
    if (chance(0.05)) Object.assign(step, { agent: "three", limits: { maxBudgetUsd: 1.5 } });
    return {
      ...step,
      ...maybe(0.35, "capabilities", scope),
      ...(from === 0 && maybe(0.4, "secretEnv", () => ({ TOKEN: "key", ...maybe(0.1, "ANOTHER", () => "other") }))),
    };
  };
  const commandStep = () => {
    const run = ["check", pick(["it", "all of it"])];
    return { type: "agent", agent: able(), command: { run, ...maybe(0.5, "name", () => "note") } };
  };
  const reviewStep = () => {
    const review = pick([
      { target: "uncommitted-changes" },
      { target: "base-branch", branch: "main", name: "report" },
      { target: "commit", sha: "abc1234", title: "One" },
    ]);
    return { type: "agent", agent: able(), review };
  };
  const agentStep = () => {
    if (chance(0.08)) return commandStep();
    if (chance(0.08)) return reviewStep();
    const output = maybe(0.15, "output", typed);
    return {
      type: "agent",
      agent: output.output ? able() : agentName(),
      ...rarely(
        0.35,
        () => ({ template: pick(["ask", "ask", "look", "tail", "nothing"]) }),
        () => ({ prompt: asked() }),
      ),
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
  /** A file as an agent leaves it: whole, larger than is said here, out of reach, or read when a person cancels. */
  const file = () => ({
    base64: bytes(),
    ...(chance(0.25) &&
      pick([
        { size: 268435457 },
        { size: 314572800 },
        { size: null },
        { breaks: { message: "The line is dead." } },
        { breaks: { code: "AGENT_TRANSPORT", message: "The host went away." } },
        { cancels: "main" },
        { cancels: "run" },
      ])),
  });
  const words = () =>
    pick([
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
    ]);
  const files = () => pick([[file()], [file()], [file(), FIELDS], [FIELDS, file()], [file(), null]]);
  /** What an agent does when it is asked next: mostly what it was asked for. */
  const turn = () => ({
    says: some(2, () =>
      pick([
        { kind: "agent_message_chunk", text: "I am on it. " },
        { kind: "agent_message_chunk", text: "é, “ü” 😀" },
        { kind: "agent_thought_chunk", text: "Hm." },
        { kind: "tool_call", toolCallId: "call-1", title: "Read note.md", toolKind: "read", status: "completed" },
        { kind: "plan", planEntries: [{ content: "Think", status: "pending", priority: "high" }] },
        ...(given ? [{ kind: "agent_message_chunk", text: "It is value-of-gh, or value-of-npm." }] : []),
      ]),
    ),
    writes: inBytes(0.6, files, words),
    stop: chance(0.85) ? "end_turn" : pick(["max_tokens", "refusal", "max_turn_requests", "cancelled"]),
    waits: chance(0.03),
    ...(wide && maybe(0.04, "cancels", () => pick(["main", "run"]))),
    ...(given && {
      ...maybe(0.3, "moves", () => pick(["m1", "m2", "m3"])),
      ...maybe(0.08, "asks", () => true),
    }),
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
        ? { items: pick(["vars.list", "[1, 2]", "['ox', 'oy', 'oz']", "range(2)", "vars.word", "[]"]) }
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
    const kinds = [set, () => probe(depth, from), () => probe(depth, from), decision];
    if (depth === 0) kinds.push(gate);
    if (depth < 2)
      kinds.push(
        () => loop(depth, from),
        () => parallel(depth, from),
      );
    if (from < OTHERS.length) kinds.push(() => subworkflow(from));
    const share = (depth === 0 ? 9 : 4) * (given ? 2 : 1) * (binary || limited ? 2 : 1);
    if (agents)
      kinds.push(...Array.from({ length: share }, () => (given ? () => givenStep(from) : dry ? rehearsed : agentStep)));
    return { ...pick(kinds)(), ...maybe(0.05, "maxAttempts", () => 2) };
  };

  /** Forward edges only, but for a way back that a counter closes. */
  function graph(depth, from) {
    const count = ((binary || limited) && depth === 0 ? 2 : 1) + below(depth === 0 ? 4 + !binary : 2);
    const ids = Array.from({ length: count }, (_, i) => `${"abcde"[i]}${chance(0.1) ? "-x" : ""}`);
    const nodes = { start: { type: "start" } };
    const edges = [{ from: "start", to: ids[0] }];
    for (const [i, id] of ids.entries()) {
      nodes[id] = node(depth, from);
      // What a decision reads is mostly there.
      const { kind, artifact: read } = nodes[id].source ?? {};
      if (kind === "matrix" && i > 0 && chance(0.85)) {
        nodes[ids[i - 1]] = { type: "custom:probe", script: [[matrix(), { do: "finish", result: result() }]] };
        continue;
      }
      if (read && i > 0 && chance(0.8))
        nodes[ids[i - 1]] = (dry && {
          type: "agent",
          agent: "one",
          prompt: "Decide.",
          produces: [answering(read)],
        }) || {
          type: "custom:probe",
          script: [[inBytes(0.3, recording, () => writing(read)), { do: "finish", result: result() }]],
        };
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

  /** What each var may be declared as, with a value that fits. */
  const declared = {
    n: () => ({
      type: pick(["integer", "number"]),
      ...maybe(0.6, "default", () => pick(NUMBERS)),
      ...maybe(0.3, "minimum", () => 0),
      ...maybe(0.3, "maximum", () => 750000),
    }),
    word: () => ({
      type: "string",
      ...maybe(0.6, "default", () => "a word"),
      ...maybe(0.3, "enum", () => ["a word", "wörd", "secret"]),
      ...maybe(0.3, "minLength", () => 3),
      ...maybe(0.3, "pattern", () => "^[a-w]"),
    }),
    list: () => ({
      type: "array",
      ...maybe(0.6, "default", () => ["ö", "ü"]),
      ...maybe(0.6, "items", () => ({ type: "string", ...maybe(0.5, "maxLength", () => 1) })),
      ...maybe(0.4, "maxItems", () => 2),
    }),
    deep: () => ({
      type: "object",
      ...maybe(0.6, "default", () => ({ no: 908070, code: "vol" })),
      ...maybe(0.6, "properties", () => ({
        no: { type: "integer", required: chance(0.5) },
        code: { type: "string", ...maybe(0.3, "sensitive", () => true) },
      })),
      ...maybe(0.3, "additionalProperties", () => true),
    }),
    flag: () => ({ type: "boolean", ...maybe(0.6, "default", () => true) }),
    extra: () => ({ type: "string" }),
  };
  const FIT = {
    n: [...NUMBERS, 908070],
    word: ["a word", "wörd", "secret"],
    list: [["ä"], ["ö", "ä"], []],
    flag: [true, false],
  };
  FIT.deep = [
    { no: 706050, code: "vol" },
    { no: 504030, code: "hidden" },
  ];
  FIT.extra = ["more", "hidden words"];
  const inputSchema = () => ({
    fields: Object.fromEntries(
      Object.keys(declared)
        .filter(() => chance(0.6))
        .map((name) => [
          name,
          {
            ...declared[name](),
            ...maybe(0.25, "required", () => true),
            ...maybe(0.15, "nullable", () => true),
            ...maybe(0.3, "sensitive", () => true),
          },
        ]),
    ),
    ...maybe(0.5, "unknown", () => pick(["allow", "warn", "reject"])),
  });

  /** The other declared inputs have their own stories. */
  const withSecrets = () => {
    const { fields, unknown } = chance(0.1) ? inputSchema() : { fields: {} };
    const key = { type: "secret", ...maybe(0.5, "required", () => true) };
    return { fields: { ...fields, key, other: { type: "secret" } }, ...(unknown && { unknown }) };
  };
  const secrets = () => ({
    ...maybe(0.98, "key", () => (chance(0.95) ? pick(["gh", "gh", "npm"]) : pick(["far", "none", 3]))),
    ...maybe(0.5, "other", () => "npm"),
  });

  const definition = (id, from, depth) => ({
    id,
    name: `Made up: ${id}`,
    version: "1",
    ...(given && id === "main"
      ? { inputSchema: withSecrets() }
      : wide && maybe(id === "main" ? 0.6 : 0.2, "inputSchema", inputSchema)),
    ...(given && maybe(0.25, "capabilities", scope)),
    ...graph(depth, from),
    vars: {
      n: pick(NUMBERS),
      word: pick(["a word", "wörd", ""]),
      list: pick([[], ["lo", "io"], [102030, 405060, 708090]]),
      deep: { no: 908070, code: "vol" },
      flag: chance(0.5),
    },
  });
  /** Every node of a graph and of those inside it, by the way there. */
  const nodesOf = ({ nodes }, way = "") =>
    Object.entries(nodes).flatMap(([id, node]) => {
      const { body, branches = {}, forEach } = node;
      const inside = [["", body ?? forEach?.body], ...Object.entries(branches).map(([name, to]) => [`${name}::`, to])];
      const deeper = inside.flatMap(([name, to]) => (to?.graph ? nodesOf(to.graph, `${way}${id}::${name}`) : []));
      return [[`${way}${id}`, node], ...deeper];
    });
  /** What a fixture says Orrery itself recorded of a step, or nothing. */
  const recordedText = ({ output, review, command }, id) => {
    const own = output ?? review ?? command;
    if (!own || chance(0.4)) return {};
    const text = command
      ? pick(["{}", '{ "exitCode": 0, "stdout": "fine\\n" }', '{ "stderr": "é" }', '{ "exitCode": 2 }', ...ODD_RESULTS])
      : review
        ? pick(["One finding.", "---\nverdict: reject\n---\nTwo.", "Fine.\n", " \n"])
        : pick([
            '{ "verdict": "approve", "n": 1 }',
            '{ "verdict": "reject", "2": [] }',
            '{ "verdict": 1 }',
            "Yes.",
            "",
          ]);
    return { [chance(0.97) ? (own.name ?? id) : id]: text };
  };
  /** What the agents of a dry run write, and what is chosen in it. */
  const fixturesFor = (definition) => {
    const fixtures = { agents: {}, choices: {} };
    const often = (make) => (chance(0.4) ? Array.from({ length: 1 + below(3) }, make) : make());
    const named = (way) => (chance(0.7) ? way : way.split("::").at(-1));
    for (const [way, node] of nodesOf(definition)) {
      const { type, source, options = ["yes", "no"], produces = [] } = node;
      const written = () => ({
        ...Object.fromEntries(
          produces
            .filter(() => chance(0.7))
            .map(({ kind, name = kind }) => [chance(0.995) ? name : "other", chance(0.8) ? FIELDS : words()[0]])
            .filter(([, content]) => content !== null),
        ),
        ...recordedText(node, way.split("::").at(-1)),
      });
      if (type === "agent" && chance(0.5))
        fixtures.agents[named(way)] = often(() => ({
          ...maybe(0.8, "artifacts", written),
          ...maybe(0.08, "fail", () => "It is a bad day."),
        }));
      if (["human", "agent", "matrix"].includes(source?.kind) || type === "gate" ? chance(0.7) : chance(0.002))
        fixtures.choices[named(way)] = often(() => (chance(0.98) ? (pick(options).id ?? pick(options)) : "never"));
    }
    return fixtures;
  };
  const main = definition("main", 0, 0);
  return {
    workflows: [main, definition("one", 1, 1), definition("two", 2, 1), definition("three", 3, 1)],
    vars: {
      ...rarely(
        given ? 0.97 : 0.8,
        () => Object.fromEntries(some(4, () => pick(Object.keys(FIT))).map((name) => [name, pick(FIT[name])])),
        () => settings(0),
      ),
      ...(given && secrets()),
    },
    ...(wide && {
      ...maybe(given ? 0.6 : 0.3, "overrides", () => ({
        ...maybe(0.7, "roles", () => ({ writer: pick(["one", "two", "two", given ? "three" : "nobody"]) })),
        ...maybe(0.7, "templatePack", () => (given ? "brisk" : pick(["brisk", "brisk", "missing"]))),
        ...(given &&
          maybe(0.7, "model", () => pick(["m1", { two: "m2" }, { two: "m3", three: "m2" }, { three: "m4" }]))),
      })),
      // The number of the step it starts from, if there are as many; or the latest that will do.
      ...maybe(0.5, "recover", () => (chance(0.5) ? below(8) : "latest")),
      ...maybe(0.5, "note", () => "As {{ vars.word }} has it.\nYes."),
      ...maybe(0.5, "actor", () => ({ principalId: "prn_someone", credentialId: "cred_theirs" })),
    }),
    ...(given && {
      given: {
        grants: Array.from({ length: 60 }, () => chance(binary ? 0.995 : 0.98)),
        opens: Array.from({ length: 15 }, () =>
          chance(binary ? 0.99 : 0.95)
            ? null
            : { code: pick(["AGENT_TRANSPORT", "AGENT_PROTOCOL"]), message: "It does not start." },
        ),
      },
    }),
    // The number of the option, or a word that may be none.
    answers: Array.from({ length: dry ? 0 : limited ? 12 : 8 }, () =>
      // The first of the two at a limit lets the run go on.
      limited && chance(0.5) ? 0 : chance(0.9) ? below(2) : pick(["yes", "no", "approve", "maybe"]),
    ),
    ...(limited && { limit: { max: pick([1, 1, 1, 2, 2, 3]) } }),
    ...(agents && { turns: Array.from({ length: dry ? 0 : 12 }, turn) }),
    ...(binary && { bodies: true }),
    ...(dry && {
      dry: {
        ...maybe(0.9, "fixtures", () => fixturesFor(main)),
        ...maybe(0.15, "maxSteps", () => (chance(0.9) ? pick([1, 3, 8, 5000]) : pick([0, 5001]))),
        ...maybe(0.3, "draftRevision", () => below(4)),
        ...maybe(0.05, "refused", () => true),
      },
    }),
    ...(crash && { crash: { at: 1 + below(pick([12, 24, 60])), kept: chance(0.5) } }),
    ...(crash && wide && maybe(0.6, "crashAgain", () => ({ at: 1 + below(pick([6, 12, 24])), kept: chance(0.5) }))),
  };
}
