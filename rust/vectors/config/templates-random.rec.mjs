// Template authoring over real files again (see workspace.mjs), on made-up templates, workflows and calls:
// what the catalog says of them, and every edit that rewrites a text that somebody else wrote.
//
// To look for differences, record many more cases for a while and do not commit them:
//
//   MORE_CASES=20 node --import tsx rust/tools/vectors.mjs record config/templates-random
import { chooser } from "./config-edits.mjs";
import { TARGET, play } from "./workspace.mjs";

// The YAML package tells the terminal of every tag and key that it does not like.
process.removeAllListeners("warning");

const times = (count) => count * Number(process.env.MORE_CASES ?? 1);
const EMPTY = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
const IDS = ["a", "b", "sdlc/review", "sdlc/plan", "pack/a", "pack/sdlc/review", "x.y", "a-b"];
const NEW_IDS = [
  "c",
  "c",
  "sdlc/critique",
  "sdlc/critique",
  "new/one",
  "pack/b",
  "other/a",
  "A",
  "a",
  "x.z",
  "b/",
  "12",
];

const call = (name, params, rest = {}) => ({ call: `templates.${name}`, ...(params ? { params } : {}), ...rest });
const as = {
  target: TARGET,
  expectedCatalogRevision: "<get.catalogRevision>",
  expectedConfigGeneration: "<get.generation>",
};
const source = (id) => ({ key: `<get.assets:${id}.key>`, expectedSourceRevision: `<get.assets:${id}.revision>` });

function writer(choose) {
  const { pick, chance, many, int } = choose;
  // Said once for a folder, so that most folders have few of the rarer things.
  const odd = pick([0, 0, 0.08, 0.25]);
  const quoted = (text) => pick([text, text, text, `"${text}"`, `'${text}'`]);
  const comment = () => (chance(0.15) ? pick([" # why", "  # a: b", " # {{> a}}"]) : "");

  const include = (ids) => {
    if (!ids.length) return "Nothing to include.";
    const id = pick(ids);
    return pick([
      `{{> ${id}}}`,
      `{{> ${id}}}`,
      `{{>${id}}}`,
      `{{>  ${id}  }}`,
      ...(chance(odd)
        ? [
            `{{!-- {{> ${id}}} --}}`,
            `{{! ${id} }}`,
            `{{ > ${id}}}`,
            `{{> ${id}\n}}`,
            `\\{{> ${id}}}`,
            `{{> ${id}x}}`,
            `{{{> ${id}}}}`,
          ]
        : []),
    ]);
  };
  const piece = (ids) =>
    pick([
      () => "Do the work.",
      () => include(ids),
      () => include(ids),
      () => pick(["{{ intent }}", "{{vars.name}}", "{{ artifacts.spec }}", "{{context.a.b}}", "{{ 1 + 2 }}"]),
      () => `{{#if ${pick(["vars.name", "intent", "true"])}}}yes ${chance(0.4) ? include(ids) : ""}{{else}}no{{/if}}`,
      () =>
        `{{#each ${pick(["vars.list as x", "[1, 2] as x, i"])}}}- {{x}} ${chance(0.3) ? include(ids) : ""}{{/each}}`,
      () => pick(["é 😀", "- [ ] item", "    indented", "# Heading", "a\tb", "---", "\u2028"]),
      () => (chance(odd) ? pick(["{{#if", "{{/if}}", "{{ nope( }}", "{{}}", "{{#each x}}"]) : "Plain."),
    ])();
  const body = (ids) => many(5, () => piece(ids)).join(pick(["\n", "\n", " ", "\n\n"]));

  /** The text of a template. */
  const template = (id, ids) => {
    const eol = chance(0.12) ? "\r\n" : "\n";
    const head = [
      `id: ${quoted(id)}${comment()}`,
      ...(chance(0.6)
        ? [`name: ${pick(["Review", '"The: name"', "'it''s'", chance(odd) ? "12" : "Plan b"])}${comment()}`]
        : []),
      ...(chance(0.3) ? [`version: ${pick(["'2'", '"1.0"', chance(odd) ? "2" : "'3'", "v1"])}`] : []),
      ...(chance(0.3)
        ? [`requires: ${pick(["[]", "[intent]", "[spec, plan]", "\n  - spec\n  - intent", "[ intent, intent ]"])}`]
        : []),
      ...(chance(0.2) ? ["# a comment of its own"] : []),
      ...(chance(0.2) ? [`owner: {team: ${pick(["a", id])}, since: 2020-01-02}`] : []),
      ...(chance(0.1) ? ["description: >-\n  folded\n  text"] : []),
      ...(chance(odd) ? [pick(["id: twice", "a: [", "&x k: *x", "? b", "x: !local y", "produces: [1]"])] : []),
    ];
    if (chance(0.3)) head.push(head.shift());
    const made = ["---", ...head, "---", body(ids)].join("\n") + pick(["", "\n", "\n\n"]);
    const text = chance(odd / 2) ? pick([made.slice(4), `\ufeff${made}`, ` ${made}`, body(ids)]) : made;
    return text.replaceAll("\n", eol);
  };

  /** A step of a workflow, in one of the ways that a person may write it. */
  const step = (ids, pad) => {
    const id = quoted(pick(ids));
    const words = () =>
      body(ids)
        .split("\n")
        .map((line) => `${pad}  ${line}`)
        .join("\n");
    return pick([
      () => `{type: agent, agent: {role: reviewer}, template: ${id}}${comment()}`,
      () => `\n${pad}type: agent${comment()}\n${pad}agent: {role: builder}\n${pad}template: ${id}${comment()}`,
      () =>
        `\n${pad}type: agent\n${pad}agent:\n${pad}  role: builder\n${pad}prompt: ${pick(["|", "|-", ">", ">-"])}\n${words()}`,
      () => `{ type: agent, agent: {role: judge}, prompt: ${JSON.stringify(body(ids))} }`,
      () =>
        `\n${pad}type: decision\n${pad}source: {kind: agent, agent: {role: judge}, template: ${id}}\n${pad}options: [go, "stop"]`,
      () =>
        `\n${pad}type: loop\n${pad}maxIterations: 2\n${pad}until: "true"\n${pad}body:\n${pad}  graph:\n${pad}    start: in\n${pad}    nodes:\n${pad}      in: {type: start}\n${pad}      do: {type: agent, agent: {role: judge}, template: ${id}}\n${pad}      out: {type: end}\n${pad}    edges: [{from: in, to: do}, {from: do, to: out}]`,
    ])();
  };
  const workflow = (id, ids) => {
    const names = ["one", "two", "three"].slice(0, 1 + int(3));
    const order = ["start", ...names, "end"];
    const pad = pick(["    ", "    ", "      "]);
    const anchored = chance(odd);
    const nodes = names.map((name, at) => {
      const text = step(ids, pad);
      if (!anchored) return `  ${name}: ${text}`;
      return at === 0 ? `  ${name}: &shared ${text}` : `  ${name}: *shared`;
    });
    return (
      [
        ...(chance(0.3) ? ["# About this one"] : []),
        `id: ${id}`,
        `name: ${pick(["Ship", "'A: b'", '"{{> a}}"'])}${comment()}`,
        `version: ${pick(["'1'", "'3'", '"1.0"', "v1.9", "'2024-01'", "final", "'09'", "'9007199254740993'"])}${comment()}`,
        "start: start",
        ...(chance(0.15) ? [""] : []),
        "nodes:",
        "  start: {type: start}",
        ...nodes,
        "  end: {type: end}",
        ...(chance(0.15) ? ["", "# and then"] : []),
        "edges:",
        ...order.slice(1).map((to, at) => `  - {from: ${order[at]}, to: ${to}}${comment()}`),
        ...(chance(odd / 3) ? [pick(["nodes: 1", "x: [", "  bad"])] : []),
      ].join("\n") + "\n"
    );
  };
  return { template, workflow, body, odd };
}

function* stories({ random }) {
  const choose = chooser(random);
  const { pick, chance, many, int } = choose;
  for (let at = 0; at < times(70); at++) {
    const { template, workflow, body } = writer(choose);
    const ids = [...new Set(["a", ...many(4, () => pick(IDS))])];
    const named = [...ids, ...(chance(0.06) ? ["missing"] : [])];
    const files = {
      "orrery.config.yaml": `templates: ['templates/**/*.md']\nworkflows: ['workflows/*.yaml']\n`,
      ...(chance(0.8) ? { "templates/sdlc": { folder: true } } : {}),
    };
    // Each includes only those before it, so that there is a circle only now and then.
    const before = (id) => (chance(0.05) ? named : ids.slice(0, Math.max(0, ids.indexOf(id))));
    for (const id of ids)
      files[`templates/${chance(0.85) ? id : id.replaceAll("/", "-")}.md`] = template(id, before(id));
    for (const id of ["ship", "work"].slice(0, int(3))) files[`workflows/${id}.yaml`] = workflow(id, named);

    const fixtures = () => ({
      values: { intent: "Ship it", ...(chance(0.6) ? { vars: { name: "n", list: [1, "two", { a: 1 }] } } : {}) },
      artifacts: chance(0.5) ? { spec: "The spec", intent: "The intent" } : {},
    });
    const steps = () => {
      const id = pick(ids);
      const made = { ...as, ...source(id) };
      return pick([
        () => {
          const newId = pick(NEW_IDS);
          return [
            call("rename", { ...made, newId, validateOnly: true }),
            call("rename", { ...made, newId, reviewToken: "<rename.reviewToken>" }),
          ];
        },
        () => {
          const newId = pick(NEW_IDS);
          return [
            call("rename", { ...made, newId, validateOnly: true }),
            call("rename", { ...made, newId, reviewToken: "<rename.reviewToken>" }),
          ];
        },
        () => {
          const candidate = {
            ...made,
            draftSequence: int(3),
            text: template(chance(0.9) ? id : pick(IDS), before(id)),
          };
          return [
            call("validate", candidate),
            call("save", { candidate, candidateRevision: "<validate.candidateRevision>" }),
            ...(chance(0.5) ? [call("history", { target: TARGET, key: made.key })] : []),
          ];
        },
        () => {
          const wanted = { ...as, id: pick(NEW_IDS), name: pick(["New", " a: b ", 'it\'s "so"', "~", "é # x"]) };
          const candidate = {
            ...as,
            key: "<create.key>",
            expectedSourceRevision: EMPTY,
            draftSequence: 0,
            text: "<create.text>",
          };
          return [
            call("create", chance(0.6) ? { ...wanted, from: source(id) } : wanted),
            call("validate", candidate),
            call("save", { candidate, candidateRevision: "<validate.candidateRevision>" }),
          ];
        },
        () => {
          const candidate = {
            ...as,
            key: "<variant.key>",
            expectedSourceRevision: EMPTY,
            draftSequence: 0,
            text: "<variant.text>",
          };
          return [
            call("variant", { ...made, pack: pick(["pack", "strict"]) }),
            call("validate", candidate),
            call("save", { candidate, candidateRevision: "<validate.candidateRevision>" }),
          ];
        },
        () => [
          call("preview", { ...as, id, fixtures: fixtures() }),
          call("preview", { ...as, id: pick(named), pack: "pack", fixtures: fixtures() }),
        ],
        () => [call("delete", { ...made, validateOnly: true }), call("delete", made)],
        () => [{ files: { [`templates/${pick(["late", "a"])}.md`]: chance(0.8) ? template("late", ids) : body(ids) } }],
      ])();
    };
    const input = {
      files,
      numbered: true,
      steps: [call("get"), ...Array.from({ length: 1 + int(3) }, () => [...steps(), call("get")]).flat()],
    };
    yield { input };
  }
}

export default { stories: { run: play, cases: stories } };
