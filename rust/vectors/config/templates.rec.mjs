// Template authoring over real files, as scripts (see workspace.mjs). The scripts are those of
// packages/daemon/test/template-authoring-service, -integration and template-rename-1606, and some between
// them.
import { TARGET, play } from "./workspace.mjs";

const CONFIG = "templates: ['templates/**/*.md']\nworkflows: ['workflows/*.yaml']\n";
const REVIEW = "---\n# The review step\nid: sdlc/review\nname: Review\n---\nReview the change.\n";
const EMPTY = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
const HISTORY = ".orrery-template-history.json";
const template = (id, body = "Body\n", more = "") => `---\nid: ${id}\n${more}---\n${body}`;
const FLOW = `# Workflow comment
id: review-work
name: Review work
version: '1'
start: start
nodes:
  start: {type: start}
  review: {type: agent, agent: {role: reviewer}, template: sdlc/review} # which template
  end: {type: end}
edges:
  - {from: start, to: review}
  - {from: review, to: end}
`;
const SHIP = `# Ship it
id: ship
name: Ship
version: '3'
start: start
nodes:
  start: {type: start}
  review: {type: agent, agent: {role: reviewer}, template: sdlc/review} # keep me
  ask:
    type: agent
    agent: {role: builder}
    prompt: |
      Build it.
      {{> sdlc/review }}
      {{!-- {{> sdlc/review}} stays in a comment --}}
  pick:
    type: decision
    source: {kind: agent, agent: {role: judge}, template: sdlc/review}
    options: [ship]
  end: {type: end}
edges:
  - {from: start, to: review}
  - {from: review, to: ask}
  - {from: ask, to: pick}
  - {from: pick, to: end}
`;
/** Every place that a step can be in. */
const DEEP = `id: deep
name: Deep
version: v1.9
start: start
nodes:
  start: {type: start}
  again:
    type: loop
    maxIterations: 2
    until: "true"
    body:
      graph:
        start: in
        nodes:
          in: {type: start}
          fix: {type: agent, agent: {role: builder}, template: sdlc/review}
          nodes: {type: agent, agent: {role: builder}, prompt: "Then {{> sdlc/review}}"}
          out: {type: end}
        edges: [{from: in, to: fix}, {from: fix, to: nodes}, {from: nodes, to: out}]
  split:
    type: parallel
    branches:
      left:
        graph:
          start: in
          nodes: {in: {type: start}, look: {type: agent, agent: {role: judge}, template: other}, out: {type: end}}
          edges: [{from: in, to: look}, {from: look, to: out}]
      right: {workflow: ship}
  each:
    type: parallel
    forEach:
      items: "[1, 2]"
      body:
        graph:
          start: in
          nodes: {in: {type: start}, look: {type: agent, agent: {role: judge}, template: sdlc/review}, out: {type: end}}
          edges: [{from: in, to: look}, {from: look, to: out}]
  end: {type: end}
edges:
  - {from: start, to: again}
  - {from: again, to: split}
  - {from: split, to: each}
  - {from: each, to: end}
`;

const call = (name, params, rest = {}) => ({ call: `templates.${name}`, ...(params ? { params } : {}), ...rest });
const get = (keep) => call("get", undefined, keep ? { keep } : {});
const as = (from = "get") => ({
  target: TARGET,
  expectedCatalogRevision: `<${from}.catalogRevision>`,
  expectedConfigGeneration: `<${from}.generation>`,
});
const source = (id, from = "get") => ({
  key: `<${from}.assets:${id}.key>`,
  expectedSourceRevision: `<${from}.assets:${id}.revision>`,
});
const candidate = (id, text, from) => ({ ...as(from), ...source(id, from), draftSequence: 1, text });
const made = (text, by = "create", from) => ({
  ...as(from),
  key: `<${by}.key>`,
  expectedSourceRevision: EMPTY,
  draftSequence: 1,
  text: text ?? `<${by}.text>`,
});
const validate = (params, rest) => call("validate", params, rest);
const save = (params, rest) =>
  call("save", { candidate: params, candidateRevision: "<validate.candidateRevision>" }, rest);
/** Reads, reviews and saves. */
const saving = (params) => [validate(params), save(params)];
const preview = (id, more = {}, rest) =>
  call("preview", { ...as(), id, fixtures: { values: {}, artifacts: {} }, ...more }, rest);
const variant = (id, pack, more = {}, rest) => call("variant", { ...as(), ...source(id), pack, ...more }, rest);
const create = (id, more = {}, rest) => call("create", { ...as(), id, name: "Security review", ...more }, rest);
const remove = (id, more = {}, rest) => call("delete", { ...as(), ...source(id), ...more }, rest);
const rename = (id, newId, more = {}, rest) => call("rename", { ...as(), ...source(id), newId, ...more }, rest);
const reviewRename = (id, newId, rest) => rename(id, newId, { validateOnly: true }, rest);
const doRename = (id, newId, rest) => rename(id, newId, { reviewToken: "<rename.reviewToken>" }, rest);
const publish = (more = {}, rest) =>
  call("publish", { ...as(), expectedConfigRevision: "<get.configRevision>", ...more }, rest);
const assign = (node, templateId, version, more = {}, rest) =>
  call(
    "assign",
    {
      ...as(),
      key: `<get.assignments:${node}.key>`,
      expectedSourceRevision: `<get.assignments:${node}.revision>`,
      templateId,
      version,
      ...more,
    },
    rest,
  );
const doAssign = (node, templateId, version, rest) =>
  assign(node, templateId, version, { candidateRevision: "<assign.candidateRevision>" }, rest);
const history = (id, from = "get", rest) =>
  call("history", { target: TARGET, key: `<${from}.assets:${id}.key>` }, rest);

const files = (more = {}) => ({
  "orrery.config.yaml": CONFIG,
  "templates/review.md": REVIEW,
  "workflows/review.yaml": FLOW,
  ...more,
});
const shipping = (more = {}) => ({
  "orrery.config.yaml": CONFIG,
  "templates/sdlc/review.md": REVIEW,
  "templates/outer.md": template("outer", "First {{>sdlc/review}} then {{> other}}\n"),
  "templates/other.md": template("other", "Other\n"),
  "workflows/ship.yaml": SHIP,
  ...more,
});
/** A story of its own: how it is told, the files, and the steps. */
const story = (name, given, steps, more = {}) => ({ name, input: { numbered: true, files: given, steps, ...more } });
const refused = (at) => ({ on: { [`authorize:${at}`]: { refuse: "no longer allowed" } } });
/** The same call, refused at each of its checks. */
const refusedAt = (count, step) => Array.from({ length: count }, (_, at) => ({ ...step, ...refused(at + 1) }));

const reading = [
  story("a catalog and what uses each template", shipping({ "workflows/deep.yaml": DEEP }), [get()]),
  story(
    "what is wrong with templates",
    {
      "orrery.config.yaml": CONFIG,
      "templates/a-blank.md": template("'   '"),
      "templates/b-none.md": "---\nname: Missing ID\n---\nMalformed instruction\n",
      "templates/c-text.md": "Only text\n",
      "templates/d-broken.md": "---\nid: [unterminated\n---\n{{> sdlc/review}}\n",
      "templates/e-number.md": template("7"),
      "templates/f-tag.md": template("tag", "{{#if open}} never closed\n"),
      "templates/g-expression.md": template("expression", "{{ workItem..bad }}\n"),
      "templates/h-first.md": template("twice", "{{> gone}}\n"),
      "templates/i-second.md": template("twice", "{{> twice}}\n"),
      "templates/j-loop.md": template("loop", "{{> back}}\n"),
      "templates/k-back.md": template("back", "{{> loop}} {{> loop}} {{> gone}}\n"),
      "templates/l-list.md": "---\n- id\n---\nBody\n",
      "templates/m-empty.md": "",
    },
    [get()],
  ),
  story(
    "an inline prompt, and a template without an id that it is not given to",
    files({
      "templates/review.md": "---\nname: Missing ID\n---\nMalformed instruction\n",
      "workflows/review.yaml": FLOW.replace("template: sdlc/review", "prompt: Inline"),
    }),
    [get()],
  ),
  story(
    "packs that ask for more than the template they override",
    {
      "orrery.config.yaml": CONFIG,
      "templates/base.md": template("base", "Body\n", "requires: [spec, plan]\nproduces: report\n"),
      "templates/fewer.md": template("fewer/base", "Body\n", "requires: [plan]\nproduces: report\n"),
      "templates/more.md": template("more/base", "Body\n", "requires: [spec, extra]\nproduces: report\n"),
      "templates/other.md": template("other/base", "Body\n", "requires: [spec]\nproduces: plan\n"),
      "templates/nothing.md": template("nothing/base"),
      "templates/deep.md": template("deep/more/base", "Body\n", "requires: [spec, extra, more]\n"),
      "templates/alone.md": template("alone/none", "Body\n", "requires: [anything]\n"),
    },
    [get()],
  ),
  story(
    "a partial's users, and those of the same name in a pack",
    files({
      "templates/review.md": REVIEW + "{{> partials/context}}\n{{> partials/context}}\n",
      "templates/context.md": template("partials/context"),
      "templates/strict.md": template("strict/partials/context"),
    }),
    [get()],
  ),
  story(
    "workflows that do not parse, and one that names a template that is not there",
    files({
      "workflows/broken.yaml": "id: broken\nnodes: [template: sdlc/review\n",
      "workflows/lost.yaml": FLOW.replace("id: review-work", "id: lost").replace("sdlc/review", "gone"),
      "workflows/z.yaml": FLOW.replace("id: review-work", "id: inline").replace(
        "template: sdlc/review",
        "prompt: Inline",
      ),
    }),
    [get()],
  ),
  story(
    "a workflow in JSON",
    files({
      "orrery.config.yaml": "templates: ['templates/*.md']\nworkflows: ['workflows/*.json']\n",
      "workflows/ship.json": JSON.stringify({
        id: "json",
        name: "JSON",
        version: "1",
        start: "start",
        nodes: {
          start: { type: "start" },
          2: { type: "agent", agent: { role: "a" }, template: "sdlc/review" },
          end: { type: "end" },
        },
        edges: [
          { from: "start", to: "2" },
          { from: "2", to: "end" },
        ],
      }),
    }),
    [get(), assign("2", "sdlc/review", "2", { validateOnly: true })],
  ),
  ...[
    ["none", "templates: []\n"],
    ["not said", "roles: {}\n"],
    ["flat", "templates: ['templates/*.md']\n"],
    ["a file", "templates: [templates/review.md]\n"],
    ["everything here", "templates: ['**/*.md']\n"],
    ["another folder", "templates: ['prompts/team/**/*.md', 'templates/**/*.md']\n"],
    ["another ending", "templates: ['templates/**/*.txt']\n"],
    ["absolute", "templates: ['<dir>/templates/**/*.md']\n"],
    ["outside", "templates: ['<outside>/**/*.md']\n"],
    ["above", "templates: ['../outside/*.md']\n"],
    ["a release", "templates: ['${ORRERY_RELEASE}/templates/**/*.md']\n"],
    ["another variable", "templates: ['${HOME}/templates/**/*.md']\n"],
    ["a workflow of another variable", "templates: []\nworkflows: ['${ORRERY_RELEASE}/${OTHER}/*.yaml']\n"],
    ["no list", "templates: 3\n"],
    ["no YAML", "templates: [\n"],
  ].map(([name, config]) =>
    story(
      `where templates are: ${name}`,
      files({ "orrery.config.yaml": config, "prompts/team/one.md": template("one") }),
      [get(), create("fresh"), create("deep/er"), validate(candidate("sdlc/review", REVIEW)), publish()],
      { outside: { "far.md": template("far") } },
    ),
  ),
  story("no configuration file", { "templates/review.md": REVIEW }, [get(), create("fresh")]),
  story("no generations", files(), [get(), create("fresh"), history("sdlc/review")], { host: { generation: null } }),
  ...[
    ["a link to a file", { "templates/link.md": { link: "<dir>/templates/review.md" } }],
    ["a link to a folder", { "templates/link": { link: "<outside>" } }],
    ["a folder with a file's name", { "templates/folder.md": { folder: true } }],
    ["a workflow that is a link", { "workflows/link.yaml": { link: "<dir>/workflows/review.yaml" } }],
    ["a long template", { "templates/long.md": { join: [template("long"), { repeat: "x", times: 262_144 }] } }],
    ["a long workflow", { "workflows/long.yaml": { repeat: "#", times: 262_145 } }],
  ].map(([name, more]) =>
    story(`not a source: ${name}`, files(more), [get()], { outside: { "far.md": template("far") } }),
  ),
  story(
    "too many sources",
    files(Object.fromEntries(Array.from({ length: 499 }, (_, at) => [`templates/many/${at}.md`, "x"]))),
    [get()],
  ),
  story("asked for authority before and after", files(), [
    ...refusedAt(2, get()),
    call("get", undefined, { on: { "authorize:2": { files: { "templates/review.md": template("changed") } } } }),
    get(),
  ]),
];

const reviewing = [
  ...[
    ["nothing", REVIEW],
    ["the body", REVIEW + "More.\n"],
    ["the version", REVIEW.replace("name: Review", "name: Review\nversion: '2'")],
    ["what it needs", REVIEW.replace("name: Review", "name: Review\nrequires: [spec]")],
    ["what it makes", REVIEW.replace("name: Review", "name: Review\nproduces: report")],
    ["other metadata", REVIEW.replace("name: Review", "name: Review\ncustom: {nested: kept}")],
    ["the name", REVIEW.replace("name: Review", "name: Other")],
    ["the id", REVIEW.replace("sdlc/review", "sdlc/other")],
    ["no id", "---\nname: Missing\n---\nBody"],
    ["a blank id", "---\nid: '   '\n---\nRejected instruction\n"],
    ["an id that is taken", template("other")],
    ["a partial that is missing", REVIEW + "{{> nonexistent}}"],
    ["itself", REVIEW + "{{> sdlc/review}}"],
    ["a broken expression", REVIEW + "{{ workItem..bad }}"],
    ["no front matter", "Body"],
    ["nothing at all", ""],
  ].map(([name, text]) =>
    story(`a source that changes ${name}`, files({ "templates/other.md": template("other") }), [
      get(),
      ...saving(candidate("sdlc/review", text)),
      get(),
      history("sdlc/review"),
    ]),
  ),
  story(
    "a pack that needs more context than its base",
    files({
      "templates/base.md": template("base", "Body\n", "requires: [spec]\n"),
      "templates/own.md": template("own"),
    }),
    [get(), ...saving(candidate("own", template("strict/base", "Body\n", "requires: [extra]\n")))],
  ),
  story(
    "errors of the catalog that a source does not mend, and one that it does",
    files({ "workflows/broken.yaml": "nodes: [\n", "templates/own.md": template("own", "{{> gone}}\n") }),
    [get(), validate(candidate("sdlc/review", REVIEW)), ...saving(candidate("own", template("own")))],
  ),
  story(
    "a source with a blank id, saved as it is and then mended",
    files({ "templates/review.md": template("'   '") }),
    [get(), ...saving(candidate("", template("'   '"))), ...saving(candidate("", template("sdlc/review"))), get()],
  ),
  story("what a review is held to", files(), [
    get(),
    validate({ ...candidate("sdlc/review", REVIEW), key: "../../outside.md" }),
    validate({ ...candidate("sdlc/review", REVIEW), expectedConfigGeneration: "old-generation" }),
    validate({ ...candidate("sdlc/review", REVIEW), expectedCatalogRevision: EMPTY }),
    validate({ ...candidate("sdlc/review", REVIEW), expectedSourceRevision: EMPTY }),
    validate({ ...candidate("sdlc/review", REVIEW), target: { ...TARGET, workspaceId: "another" } }),
    validate({ ...candidate("sdlc/review", REVIEW), target: { ...TARGET, instanceId: "another" } }),
    ...refusedAt(2, validate(candidate("sdlc/review", REVIEW + "More\n"))),
    validate(candidate("sdlc/review", REVIEW + "More\n"), {
      on: { "authorize:2": { files: { "templates/review.md": REVIEW + "Other\n" } } },
    }),
    validate(candidate("sdlc/review", REVIEW + "More\n")),
  ]),
  story("a save of something that was not reviewed", files(), [
    get(),
    validate(candidate("sdlc/review", REVIEW + "One\n")),
    save(candidate("sdlc/review", REVIEW + "Two\n")),
    call("save", { candidate: candidate("sdlc/review", REVIEW), candidateRevision: "changed-review" }),
    { files: { "templates/review.md": REVIEW + "\nOther writer\n" } },
    save(candidate("sdlc/review", REVIEW + "One\n")),
  ]),
  story("a save, refused at each check and raced at each", files(), [
    get(),
    validate(candidate("sdlc/review", REVIEW + "One\n")),
    ...refusedAt(3, save(candidate("sdlc/review", REVIEW + "One\n"))),
    get(),
    validate(candidate("sdlc/review", REVIEW + "Two\n")),
    save(candidate("sdlc/review", REVIEW + "Two\n"), {
      on: { "authorize:2": { files: { "templates/review.md": REVIEW + "Theirs\n" } } },
    }),
    get(),
    validate(candidate("sdlc/review", REVIEW + "Two\n")),
    save(candidate("sdlc/review", REVIEW + "Two\n"), {
      on: { "authorize:2": { files: { "templates/another.md": template("another") } } },
    }),
  ]),
  story("a save that another writer replaces before it is told of", files(), [
    { host: { on: { "config:3": { files: { "templates/review.md": REVIEW + "Theirs\n" } } } } },
    get(),
    validate(candidate("sdlc/review", REVIEW + "One\n")),
    save(candidate("sdlc/review", REVIEW + "One\n")),
  ]),
  story("two saves, one after the other", files({ "templates/other.md": template("other") }), [
    get(),
    ...saving(candidate("sdlc/review", REVIEW + "One\n")),
    ...saving(candidate("sdlc/review", REVIEW + "Two\n", "save.snapshot")),
    call("save", {
      candidate: candidate("sdlc/review", REVIEW + "Two\n"),
      candidateRevision: "<validate.candidateRevision>",
    }),
    get(),
    ...saving(candidate("sdlc/review", REVIEW + "One\n")),
    get(),
    history("sdlc/review"),
    history("other"),
  ]),
];

const values = { workItem: { title: "Synthetic request", acceptanceCriteria: ["one", "two"] }, count: 3, none: null };
const SHOWING =
  REVIEW + "{{workItem.title}} {{count}} [{{none}}] {{artifacts.spec.content}}\n{{> other}}\n{{> other}}\n";
const previewing = [
  story(
    "a preview with fixtures",
    files({
      "templates/review.md": SHOWING,
      "templates/other.md": template(
        "other",
        "{{#each workItem.acceptanceCriteria as item}}- {{item}}\n{{/each}}{{> last}}",
      ),
      "templates/last.md": template("last", "Last"),
      "templates/strict.md": template("strict/sdlc/review", "Strict {{artifacts.spec.content}} {{> last}}\n"),
    }),
    [
      get(),
      preview("sdlc/review", { fixtures: { values, artifacts: { spec: "Synthetic spec" } } }),
      preview("sdlc/review", { pack: "strict", fixtures: { values, artifacts: { spec: "Synthetic spec" } } }),
      preview("sdlc/review", { pack: "missing", fixtures: { values, artifacts: {} } }),
      preview("strict/sdlc/review"),
      preview("last", { pack: "strict" }),
      preview("gone"),
      preview("gone", { pack: "strict" }),
      preview("sdlc/review", {
        fixtures: {
          values: { ...values, artifacts: { spec: { content: "not this one" } } },
          artifacts: { spec: "this" },
        },
      }),
      preview("sdlc/review", {
        candidate: candidate("sdlc/review", REVIEW + "Only a candidate. {{> last}}"),
      }),
      preview("other", { candidate: candidate("sdlc/review", REVIEW) }),
      preview("sdlc/review", { candidate: candidate("sdlc/review", REVIEW + "{{> gone}}") }),
      preview("sdlc/review", { candidate: { ...candidate("sdlc/review", REVIEW), key: "unknown" } }),
      ...refusedAt(2, preview("last")),
      preview("last", {}, { on: { "authorize:2": { files: { "templates/last.md": template("last", "Later") } } } }),
      preview("last"),
    ],
  ),
  story("a preview the renderer refuses says why", files(), [
    get(),
    ...[
      "{{ shout(secretValue) }}",
      "{{ secretValue.missing.deeper }}",
      "{{ 1 / 0 }}",
      "{{#each secretValue as item}}x{{/each}}",
      "{{ artifacts.spec }}",
    ].map((body) =>
      preview("sdlc/review", {
        candidate: candidate("sdlc/review", `${REVIEW}\n${body}\n`),
        fixtures: { values: { secretValue: "fixture-canary" }, artifacts: { spec: "Spec" } },
      }),
    ),
  ]),
  story("a preview with a catalog that has errors", files({ "templates/bad.md": "x" }), [
    get(),
    preview("sdlc/review"),
    preview("sdlc/review", { candidate: candidate("sdlc/review", REVIEW) }),
  ]),
  story("a preview that is too long, and takes too long", files(), [
    get(),
    ...[
      ["{{#each items as item}}{{text}}{{/each}}", 20],
      ["{{#each items as item}}{{#each items as inner}}{{/each}}{{/each}}", 400],
      ["{{text}}", 1],
    ].map(([body, count]) =>
      preview("sdlc/review", {
        candidate: candidate("sdlc/review", template("sdlc/review", body)),
        fixtures: {
          values: { items: Array(count).fill(1), text: { repeat: "configured-secret-canary", times: 1000 } },
          artifacts: {},
        },
      }),
    ),
    preview("sdlc/review", { fixtures: { values: { text: { repeat: "x", times: 262_144 } }, artifacts: {} } }),
    preview("sdlc/review", { fixtures: { values: {}, artifacts: { spec: { repeat: "é", times: 262_110 } } } }),
  ]),
  story(
    "what a preview withholds",
    files({
      "orrery.config.yaml": `${CONFIG}agents:
  - id: worker
    command: synthetic
    env: {API_TOKEN: configured-secret-canary, OTHER: visible-value, Api_Key: configured-secret, PASSWORDS: ''}
hosts:
  - {id: local, type: local}
`,
    }),
    [
      get(),
      preview("sdlc/review", {
        candidate: candidate(
          "sdlc/review",
          `${REVIEW}{{ env.ORRERY_TEMPLATE_TEST }} configured-secret-canary configured-secret visible-value
sk-abcdefghijklmnopqrstuvwxyz012345 sk-proj-abcdefghijklmnopqrstuv sk-short
ghp_abcdefghijklmnopqrstuv github_pat_abcdefghijklmnop xoxb-1234567890-abc
eyJhbGciOi.eyJzdWIiOi.c2lnbmF0dXJl eyJhbGciOi.other
`,
        ),
      }),
      preview("sdlc/review", {
        candidate: candidate("sdlc/review", `${REVIEW}{{ configuredXsecret() }} {{ f("configured-secret") }}`),
      }),
    ],
  ),
];

const varying = [
  story(
    "a variant with comments, unknown metadata and CRLF",
    files({
      "templates/review.md":
        "---\r\nid: sdlc/review # retain comment\r\nrequires: [spec]\r\ncustom: {nested: preserved}\r\n---\r\nBody unchanged\r\n",
    }),
    [
      get(),
      variant("sdlc/review", "strict"),
      get(),
      ...saving(made(undefined, "variant")),
      get(),
      variant("sdlc/review", "strict"),
      history("strict/sdlc/review"),
    ],
  ),
  ...[
    ["quoted", '---\nname: Review\nid: "sdlc/review"\n---\nBody'],
    ["single quotes", "---\nid: 'sdlc/review'   \n---\n"],
    ["a block", "---\nid: |-\n  sdlc/review\nname: Review\n---\nBody\n"],
    ["an anchor", "---\nid: &id sdlc/review\nname: *id\n---\nBody\n"],
    ["an alias", "---\nname: &id sdlc/review\nid: *id\n---\nBody\n"],
    ["a number", "---\nid: 42\n---\nBody\n"],
    ["a tag", "---\nid: !!str sdlc/review\n---\nBody\n"],
    ["no end", "---\nid: sdlc/review\n---"],
    ["other text before", "---\n# sdlc/review — ünï 😀\nid: sdlc/review\n---\nBody\n"],
    ["a list", "---\n- id\n---\nBody\n"],
    ["a mark in the middle", "---\nid: sdlc/review\ntext: |\n  a\n  ---\n  b\n---\nBody\n"],
  ].map(([name, text]) =>
    story(`a variant and a copy of an id with ${name}`, { "orrery.config.yaml": CONFIG, "templates/one.md": text }, [
      get(),
      call("variant", {
        ...as(),
        key: "<get.assets:sdlc/review.key>",
        expectedSourceRevision: "<get.assets:sdlc/review.revision>",
        pack: "strict",
      }),
      call("variant", {
        ...as(),
        key: "<get.assets:42.key>",
        expectedSourceRevision: "<get.assets:42.revision>",
        pack: "strict",
      }),
      create("copy", { from: source("sdlc/review") }),
      reviewRename("sdlc/review", "renamed"),
      doRename("sdlc/review", "renamed"),
    ]),
  ),
  story(
    "variants that are refused",
    files({
      "templates/strict.review.md": template("unrelated", "Retain existing file\n"),
      "templates/loose.md": template("loose/sdlc/review"),
      "templates/deep/one.txt": template("one"),
      "orrery.config.yaml": "templates: ['templates/*.md', 'templates/deep/one.txt', '<outside>/*.md']\n",
    }),
    [
      get(),
      variant("sdlc/review", "strict"),
      variant("sdlc/review", "loose"),
      variant("one", "strict"),
      variant("far", "strict"),
      variant("sdlc/review", "fresh", { expectedSourceRevision: EMPTY }),
      variant("sdlc/review", "fresh", { key: "unknown" }),
      variant("sdlc/review", "../up"),
      ...refusedAt(2, variant("sdlc/review", "fresh")),
      variant("sdlc/review", "fresh"),
      validate(made(undefined, "variant")),
    ],
    { outside: { "far.md": template("far") } },
  ),
  story("a variant whose id is changed, and whose origin changes", files(), [
    get(),
    variant("sdlc/review", "strict"),
    ...saving(made(REVIEW.replace("sdlc/review", "strict/other"), "variant")),
    ...saving(made(REVIEW, "variant")),
    { files: { "templates/review.md": REVIEW + "Later\n" } },
    validate(made(undefined, "variant")),
    get(),
    validate(made(undefined, "variant")),
    variant("sdlc/review", "strict"),
    ...saving(made(undefined, "variant")),
  ]),
];

const creating = [
  story(
    "a workspace with no template paths, and then a template that a step uses",
    files({ "orrery.config.yaml": "workflows: ['workflows/*.yaml']\ntemplates: []\n" }),
    [
      get(),
      create("review/security"),
      { files: { "orrery.config.yaml": CONFIG, "templates/review": { folder: true } } },
      get(),
      create("review/security"),
      get(),
      ...saving(made({ join: ["<create.text>", "Check {{ workItem.title }} for injection and secrets.\n"] })),
      get(),
      assign("review", "review/security", "2", { validateOnly: true }),
      doAssign("review", "review/security", "2"),
      get(),
      publish(),
      history("review/security"),
    ],
  ),
  story("ids and files that are taken", files({ "templates/taken.md": template("other", "Keep me\n") }), [
    get(),
    create("sdlc/review"),
    create("other"),
    create("taken"),
    { files: { "orrery.config.yaml": "templates: ['templates/*.md']\n" } },
    get(),
    create("flat"),
    create("nested/one"),
    create("taken"),
    create("../escape"),
    create("flat", { name: "" }),
  ]),
  story("a file that appears after the create", files(), [
    get(),
    create("fresh"),
    validate(made()),
    { files: { "templates/fresh.md": template("someone-else", "Theirs\n") } },
    save(made()),
    get(),
    create("fresh"),
    save(made()),
  ]),
  story("a file that appears as it is saved", files(), [
    get(),
    create("fresh"),
    validate(made()),
    save(made(), { on: { "authorize:2": { files: { "templates/fresh.md": { folder: true } } } } }),
    { files: { "templates/fresh.md": null } },
    save(made(), { on: { "authorize:2": { files: { "templates/fresh.md": template("x") } } } }),
  ]),
  story(
    "a copy keeps comments, metadata and body",
    files({
      "templates/review.md":
        "---\nid: sdlc/review # keep this comment\nrequires: [spec]\ncustom: {nested: kept}\n---\nReview the spec.\n",
      "templates/crlf.md": "---\r\nname: Old # why\r\nid: crlf\r\ntext: |\r\n  a\r\n  b\r\n---\r\nBody\r\n",
      "templates/team": { folder: true },
      "templates/plain.md": "No front matter\n",
    }),
    [
      get(),
      create("team/review", { name: "Team review", from: source("sdlc/review") }),
      create("team/crlf", { name: 'Quote " and: colon', from: source("crlf") }),
      { files: { "templates/plain.md": null } },
      get(),
      create("team/review", { name: "Team review", from: source("sdlc/review") }),
      ...saving(made()),
      get(),
      create("again", { from: { ...source("sdlc/review"), expectedSourceRevision: EMPTY } }),
      create("again", { from: { ...source("sdlc/review"), key: "unknown" } }),
    ],
  ),
  story("the id that it was created with, and a catalog that moves", files(), [
    get(),
    create("kept", { name: 'Named: "so" — é' }),
    ...saving(made(template("renamed"))),
    ...saving(made("no front matter")),
    ...refusedAt(2, create("other")),
    { files: { "templates/other.md": template("other", "Moves the catalog\n") } },
    get(),
    validate(made()),
  ]),
  story(
    "the folder that a new template needs",
    files({ "templates/linked": { link: "<outside>" }, "templates/blocker": "a file, not a folder\n" }),
    [
      { host: {} },
      get(),
      create("deep/inner/one"),
      create("linked/escape"),
      create("blocker/inside"),
      create("blocker/inside/more"),
      { files: { "orrery.config.yaml": "templates: ['templates/*.md', 'templates/*/*.md']\n" } },
      get(),
      create("linked/escape"),
    ],
    { outside: {} },
  ),
  story(
    "a folder that becomes a link after the create",
    files({ "templates/team": { folder: true } }),
    [
      get(),
      create("team/one"),
      validate(made()),
      { files: { "templates/team": null } },
      { files: { "templates/team": { link: "<outside>" } } },
      save(made()),
    ],
    { outside: {} },
  ),
  story("more sources pending than are held", files(), [
    get(),
    create("first"),
    { ...create("second"), keep: "second" },
    create("more-<count>", {}, { keep: "more", times: 499 }),
    validate({ ...made(), key: "<create.key>" }),
    validate({ ...made(undefined, "second") }),
  ]),
];

const deleting = [
  story("a template that nothing uses", files({ "templates/lone.md": template("lone") }), [
    get(),
    remove("lone", { validateOnly: true }),
    ...refusedAt(3, remove("lone")),
    { files: { "templates/lone.md": template("lone") } },
    get(),
    remove("lone"),
    remove("lone"),
    get(),
  ]),
  story("templates that are used", shipping(), [
    get(),
    ...["sdlc/review", "other", "outer"].flatMap((id) => [remove(id, { validateOnly: true }), remove(id)]),
  ]),
  story(
    "sources that cannot be read for uses",
    { ...files({ "templates/lone.md": template("lone") }), "workflows/broken.yaml": "id: broken\nnodes: [\n" },
    [
      get(),
      remove("lone", { validateOnly: true }),
      remove("lone"),
      { files: { "templates/broken.md": "---\nid: [\n---\n", "templates/more.md": "x" } },
      get(),
      remove("lone"),
      { files: { "workflows/broken.yaml": null, "templates/broken.md": null } },
      get(),
      remove("lone"),
      remove("", { validateOnly: true }),
      remove(""),
    ],
  ),
  story(
    "another template that cannot be read for uses",
    files({
      "templates/lone.md": template("lone"),
      "templates/broken.md": "---\nid: [unterminated\n---\n{{> lone}}\n",
    }),
    [get(), remove("lone", { validateOnly: true }), remove("lone"), get()],
  ),
  story(
    "a delete that is raced",
    files({ "templates/lone.md": template("lone"), "templates/two.md": template("two") }),
    [
      get(),
      { files: { "templates/lone.md": template("lone", "Edited since\n") } },
      remove("lone"),
      get(),
      remove(
        "lone",
        {},
        { on: { "authorize:2": { files: { "templates/lone.md": template("lone", "Edited as it is deleted\n") } } } },
      ),
      get(),
      remove("lone", {}, { on: { "authorize:2": { files: { "templates/user.md": template("user", "{{> lone}}") } } } }),
      get(),
      remove("lone", { expectedSourceRevision: EMPTY }),
      remove("lone", { key: "unknown" }),
      { host: { on: { "config:3": { files: { "templates/two.md": template("two") } } } } },
      remove("two"),
    ],
  ),
  story(
    "a template whose folder is not in the workspace",
    { "orrery.config.yaml": "templates: ['<outside>/*.md']\n" },
    [
      get(),
      remove("far", { validateOnly: true }),
      remove("far"),
      ...saving(candidate("far", template("far", "Changed\n"))),
      reviewRename("far", "near"),
      doRename("far", "near"),
    ],
    { outside: { "far.md": template("far") } },
  ),
];

const TOUCHED = { "templates/outer.md": template("outer", "Their edit {{> sdlc/review}}\n") };
const renaming = [
  story("a template and every use of it", shipping({ "workflows/deep.yaml": DEEP }), [
    get(),
    reviewRename("sdlc/review", "sdlc/critique"),
    doRename("sdlc/review", "sdlc/critique"),
    get(),
    history("sdlc/critique"),
  ]),
  ...[
    ["another folder that is not there", "qa/review", {}],
    ["another folder", "qa/review", { "templates/qa": { folder: true } }],
    ["a folder that is a link", "qa/review", { "templates/qa": { link: "<dir>/templates/sdlc" } }],
    ["no folder", "review", {}],
    ["a file that is there", "sdlc/taken", { "templates/sdlc/taken.md": template("another") }],
    ["a folder that is there", "sdlc/taken", { "templates/sdlc/taken.md/x": "x" }],
  ].map(([name, newId, more]) =>
    story(`the file's new place: ${name}`, shipping(more), [
      get(),
      reviewRename("sdlc/review", newId),
      doRename("sdlc/review", newId),
    ]),
  ),
  story(
    "a file that is not named for its id, and one of a pattern that does not take the new one",
    {
      "orrery.config.yaml": "templates: ['templates/*.md', 'templates/sdlc/review.md', 'more/**/*.prompt.md']\n",
      "templates/one.md": template("first"),
      "templates/sdlc/review.md": REVIEW,
      "more/a.b.prompt.md": template("a.b"),
      "more/plain.prompt.md": template("plain.prompt"),
      "more/dir/plain.md": template("dir/plain"),
    },
    [
      get(),
      reviewRename("first", "second"),
      doRename("first", "second"),
      get(),
      reviewRename("sdlc/review", "sdlc/other"),
      doRename("sdlc/review", "sdlc/other"),
    ],
  ),
  story(
    "ids that are refused",
    shipping({
      "templates/strict.md": template("strict/other"),
      "templates/loose.md": template("strict/fresh"),
      "templates/looser.md": template("loose/fresh"),
    }),
    [
      get(),
      reviewRename("sdlc/review", "other"),
      reviewRename("sdlc/review", "sdlc/review"),
      reviewRename("other", "other2"),
      reviewRename("sdlc/review", "fresh"),
      reviewRename("strict/other", "other3"),
      reviewRename("sdlc/review", "../up"),
      { files: { "templates/looser.md": null } },
      get(),
      reviewRename("sdlc/review", "fresh"),
    ],
  ),
  story("a review that is stale", shipping(), [
    get(),
    rename("sdlc/review", "sdlc/critique"),
    reviewRename("sdlc/review", "sdlc/critique"),
    rename("sdlc/review", "sdlc/critique", { reviewToken: "0".repeat(64) }),
    rename("sdlc/review", "sdlc/another", { reviewToken: "<rename.reviewToken>" }),
    { files: { "workflows/ship.yaml": SHIP.replace("Build it.", "Build it now.") } },
    doRename("sdlc/review", "sdlc/critique"),
  ]),
  story(
    "sources that do not parse",
    shipping({ "workflows/broken.yaml": "id: broken\nnodes: [template: sdlc/review\n", "templates/bad.md": "x" }),
    [
      get(),
      reviewRename("sdlc/review", "sdlc/critique"),
      doRename("sdlc/review", "sdlc/critique"),
      reviewRename("", "named"),
      { files: { "templates/bad.md": null } },
      get(),
      reviewRename("sdlc/review", "sdlc/critique"),
      doRename("sdlc/review", "sdlc/critique"),
    ],
  ),
  ...[
    [
      "a use shared with other text",
      SHIP.replace("template: sdlc/review} # keep me", "template: &t sdlc/review}").replace(
        "    agent: {role: builder}\n",
        "    agent: {role: builder}\n    vars: {who: *t}\n",
      ),
    ],
    [
      "a use that is an alias",
      SHIP.replace("template: sdlc/review} # keep me", "template: &t sdlc/review}").replace(
        "template: sdlc/review}\n",
        "template: *t}\n",
      ),
    ],
    [
      "a step that is an alias",
      SHIP.replace("review: {type", "review: &r {type")
        .replace("  pick:\n", "  copy: *r\n  pick:\n")
        .replace("  - {from: ask, to: pick}", "  - {from: ask, to: copy}\n  - {from: copy, to: pick}"),
    ],
    [
      "an include in a shared text",
      SHIP.replace("prompt: |", "prompt: &p |").replace(
        "    options: [ship]\n",
        "    options: [ship]\n    prompt: *p\n",
      ),
    ],
    [
      "an include in names",
      SHIP.replace(
        "name: Ship\n",
        "name: 'Ship {{> sdlc/review}}'\ndescription: '{{> sdlc/review}} {{>sdlc/review}}'\n",
      ),
    ],
    ["a version of its own kind", SHIP.replace("version: '3'", 'version: "beta"')],
    ["a version that is long", SHIP.replace("version: '3'", 'version: "2026.09"')],
    ["CRLF", SHIP.replaceAll("\n", "\r\n")],
    ["quotes", SHIP.replace("template: sdlc/review} # keep me", "'template': \"sdlc/review\"} # keep me")],
    ...["!!timestamp 2020-01-01", "!!binary aGk=", "!!set {a, b}", "!!omap [a: 1]"].map((value) => [
      `a value of ${value}`,
      SHIP.replace("start: start\n", `start: start\nvars: {when: ${value}}\n`),
    ]),
    [
      "a date of YAML 1.1",
      `%YAML 1.1\n---\n${SHIP.replace("start: start\n", "start: start\nvars: {when: 2020-01-01}\n")}`,
    ],
    [
      "an include under a key that is an alias",
      SHIP.replace("start: start\n", "start: start\nmeta:\n  &k one: x\n  *k : 'say {{> sdlc/review}}'\n"),
    ],
    ["a workflow that is not valid", SHIP.replace("  - {from: pick, to: end}\n", "")],
  ].map(([name, text]) =>
    story(`rewriting a workflow with ${name}`, shipping({ "workflows/ship.yaml": text }), [
      get(),
      reviewRename("sdlc/review", "sdlc/critique"),
      doRename("sdlc/review", "sdlc/critique"),
    ]),
  ),
  ...[
    ["spaces", "{{>   sdlc/review   }} {{> sdlc/review}}"],
    ["a comment", "{{!-- {{> sdlc/review}} --}} {{> sdlc/review}}"],
    ["a block", "{{#if a}}{{> sdlc/review}}{{else}}{{> other}}{{/if}}"],
    ["another of the same start", "{{> sdlc/review}} {{> sdlc/reviewer}}"],
  ].map(([name, body]) =>
    story(
      `rewriting an include with ${name}`,
      shipping({
        "templates/outer.md": template("outer", body, "text: '{{> sdlc/review}}'\n"),
        "templates/er.md": template("sdlc/reviewer"),
      }),
      [get(), reviewRename("sdlc/review", "sdlc/critique"), doRename("sdlc/review", "sdlc/critique")],
    ),
  ),
  ...[
    ["a set", "seen: !!set {? *x}"],
    ["an ordered map", "seen: !!omap [{a: *x}]"],
    ["a list", "seen: [*x]"],
    ["a set of its own", "seen: !!set {a, b}\nsince: !!timestamp 2020-01-01"],
  ].map(([name, more]) =>
    story(
      `rewriting an ID that is also in ${name}`,
      files({ "templates/a.md": `---\nid: &x a\n${more}\n---\nBody\n` }),
      [get(), reviewRename("a", "b"), doRename("a", "b")],
    ),
  ),
  story(
    "metadata that is a date, bytes, a set or an ordered map",
    files({ "templates/a.md": template("a", "Body\n", "since: !!timestamp 2026-01-01\n") }),
    [
      get(),
      ...[
        "!!timestamp 2026-01-01",
        "!!timestamp 2027-01-01",
        "!!binary aGk=",
        "!!set {a}",
        "!!omap [a: 1]",
        ".nan",
      ].map((value) => validate(candidate("a", template("a", "Body\n", `since: ${value}\n`)))),
    ],
  ),
  story(
    "a preview beside credentials that are no text",
    files({
      "orrery.config.yaml": `${CONFIG}notes: {tokens: .inf, password: !!timestamp 2026-01-01, secret: .nan, apiKey: !!set {hidden}}\n`,
      "templates/a.md": template("a", "Infinity NaN #Date #Set hidden 2026-01-01T00:00:00.000Z\n"),
    }),
    [get(), preview("a")],
  ),
  story(
    "drafts that name it, and drafts that cannot be read",
    shipping({
      "workflows/.drafts/ship@0123456789abcdef.json": JSON.stringify({ v: 1, workflowId: "ship", text: SHIP }),
      "workflows/.drafts/odd@0123456789abcdef.json": "{not json",
      "workflows/.drafts/null@1.json": "null",
      "workflows/.drafts/@only.json": JSON.stringify({ text: "nodes: [" }),
      "workflows/.drafts/plain.json": JSON.stringify({ text: SHIP.replaceAll("sdlc/review", "other") }),
      "workflows/.drafts/include@1.json": JSON.stringify({
        text: FLOW.replace("template: sdlc/review", "prompt: 'Do {{> sdlc/review}}'"),
      }),
      "workflows/.drafts/starter@1.json": JSON.stringify({
        text: FLOW.replace("sdlc/review", "other"),
        templates: [null, "sdlc/review", { id: "x" }, { id: "sdlc/review" }],
      }),
      "workflows/.drafts/strange@1.json": JSON.stringify({ text: FLOW.replace("sdlc/review", "other"), templates: {} }),
      "workflows/.drafts/numbered@1.json": JSON.stringify({ text: 3 }),
      "workflows/.drafts/folder@1.json": { folder: true },
      "workflows/.drafts/notes.txt": "x",
      ".drafts/new/fresh@1.json": JSON.stringify({ text: FLOW }),
      ".drafts/new/ship@2.json": "x",
      ".drafts/else@1.json": JSON.stringify({ text: FLOW }),
    }),
    [get(), reviewRename("sdlc/review", "sdlc/critique"), doRename("sdlc/review", "sdlc/critique")],
  ),
  story(
    "too many drafts",
    shipping(Object.fromEntries(Array.from({ length: 501 }, (_, at) => [`workflows/.drafts/${at}@1.json`, "x"]))),
    [get(), reviewRename("sdlc/review", "sdlc/critique")],
  ),
  story(
    "an activation that is refused, and what is put back",
    shipping({ [HISTORY]: "[]\n" }),
    [get(), reviewRename("sdlc/review", "sdlc/critique"), doRename("sdlc/review", "sdlc/critique"), get()],
    { host: { activation: "invalid" } },
  ),
  ...[
    ["an edit", { "templates/outer.md": template("outer", "Their edit after the rename\n") }],
    ["the old file again", { "templates/sdlc/review.md": template("again") }],
    ["the old file as it was", { "templates/sdlc/review.md": REVIEW }],
    ["the new file gone", { "templates/sdlc/critique.md": null }],
    ["two edits", { "templates/outer.md": "x", "workflows/ship.yaml": "y" }],
    ["a folder in a file's place", { "templates/outer.md": null, "templates/outer.md/x": "x" }],
  ].flatMap(([name, changed]) =>
    ["activate", "authorize"].map((when) =>
      story(
        `another writer's change is kept: ${name}, at ${when}`,
        shipping(),
        [
          get(),
          reviewRename("sdlc/review", "sdlc/critique"),
          when === "activate"
            ? doRename("sdlc/review", "sdlc/critique")
            : doRename("sdlc/review", "sdlc/critique", { on: { "authorize:3": { files: changed } } }),
        ],
        when === "activate" ? { host: { activation: "invalid", on: { activate: { files: changed } } } } : {},
      ),
    ),
  ),
  story("a rename, refused at each check", shipping(), [
    get(),
    reviewRename("sdlc/review", "sdlc/critique"),
    ...refusedAt(3, doRename("sdlc/review", "sdlc/critique")),
    ...refusedAt(2, reviewRename("sdlc/review", "sdlc/critique")),
    reviewRename("sdlc/review", "sdlc/critique"),
    doRename("sdlc/review", "sdlc/critique", { on: { "authorize:2": { files: TOUCHED } } }),
    get(),
    reviewRename("sdlc/review", "sdlc/critique"),
    doRename("sdlc/review", "sdlc/critique", refused(4)),
  ]),
  story("history that moves with the template", shipping(), [
    get(),
    ...saving(candidate("sdlc/review", REVIEW + "One\n")),
    get(),
    publish(),
    reviewRename("sdlc/review", "sdlc/critique"),
    doRename("sdlc/review", "sdlc/critique"),
    get(),
    history("sdlc/critique"),
    reviewRename("sdlc/critique", "elsewhere"),
    doRename("sdlc/critique", "elsewhere"),
    get(),
    history("elsewhere"),
  ]),
];

const applying = [
  story("a publication", shipping(), [
    get(),
    publish({ validateOnly: true }),
    publish(),
    history("sdlc/review"),
    publish(),
    history("sdlc/review"),
    { host: { generation: "22222222-2222-4222-8222-222222222222" } },
    publish(),
    get(),
    publish(),
    history("sdlc/review"),
    history("gone"),
  ]),
  story("a publication that is held to what was read", shipping(), [
    get(),
    publish({ expectedConfigRevision: EMPTY }),
    publish({ expectedCatalogRevision: EMPTY }),
    publish({ expectedConfigGeneration: "old" }),
    ...refusedAt(2, publish()),
    publish({}, { on: { "authorize:2": { files: TOUCHED } } }),
    get(),
    { files: { "templates/bad.md": "x" } },
    get(),
    publish(),
    publish({ validateOnly: true }),
  ]),
  story("history is of what was reviewed, not of what is there later", files(), [
    { host: { on: { activate: { files: { "templates/review.md": REVIEW + "Later disk instruction\n" } } } } },
    get(),
    publish(),
    history("sdlc/review"),
    get(),
  ]),
  story("an activation that is refused", files(), [get(), publish(), history("sdlc/review")], {
    host: { activation: "invalid" },
  }),
  story("an activation that fails", files(), [get(), publish(), history("sdlc/review")], {
    host: { on: { activate: { refuse: "activation failed" } } },
  }),
  story("a step's template", shipping({ "workflows/deep.yaml": DEEP }), [
    get(),
    assign("pick", "other", "4", { validateOnly: true }),
    assign("pick", "other", "4"),
    doAssign("pick", "other", "5"),
    ...refusedAt(3, doAssign("pick", "other", "4")),
    { files: { "workflows/ship.yaml": SHIP } },
    get(),
    assign("ask", "other", "4", { validateOnly: true }),
    doAssign("ask", "other", "4"),
    get(),
    ...["again::body::fix", "again::body::nodes", "split::branches::left::look", "each::forEach::body::look"].flatMap(
      (node) => [assign(node, "outer", "w", { validateOnly: true }), doAssign(node, "outer", "w"), get()],
    ),
  ]),
  story("a step's template that is refused", shipping(), [
    get(),
    assign("pick", "gone", "4", { validateOnly: true }),
    assign("pick", "other", "3", { validateOnly: true }),
    assign("pick", "other", "4", { validateOnly: true, expectedSourceRevision: EMPTY }),
    assign("pick", "other", "4", { validateOnly: true, key: "unknown" }),
    assign("pick", "other", "4", { validateOnly: true }),
    doAssign("pick", "other", "4", { on: { "authorize:2": { files: TOUCHED } } }),
    { files: { "workflows/ship.yaml": SHIP.replace("template: sdlc/review}\n", "template: gone}\n") } },
    get(),
    assign("review", "other", "4", { validateOnly: true }),
    {
      files: {
        "workflows/ship.yaml": SHIP.replace("source: {", "source: &s {").replace(
          "    options: [ship]\n",
          "    options: [ship]\n  copy: {type: decision, source: *s, options: [ship]}\n",
        ),
      },
    },
    get(),
    assign("pick", "other", "4", { validateOnly: true }),
    assign("copy", "other", "4", { validateOnly: true }),
  ]),
  story("a step's template that another writer replaces", shipping(), [
    get(),
    assign("pick", "other", "4", { validateOnly: true }),
    { host: { on: { "config:3": { files: { "workflows/ship.yaml": SHIP } } } } },
    doAssign("pick", "other", "4"),
  ]),
];

const row = (key, revision, more = {}) => ({ key, revision, at: "1970-01-01T00:00:00.000Z", ...more });
const remembering = [
  ...[
    ["no JSON", "{"],
    ["no list", "{}"],
    ["no row", "[null]"],
    ["a row that is a list", "[[]]"],
    ["a row without a key", JSON.stringify([{ revision: EMPTY, at: "x" }])],
    ["a key that is a number", JSON.stringify([row(3, EMPTY)])],
    ["no revision", JSON.stringify([{ key: "a", at: "1970-01-01T00:00:00.000Z" }])],
    ["a long revision", JSON.stringify([row("a", "x".repeat(300))])],
    ["no time", JSON.stringify([{ key: "a", revision: EMPTY }])],
    ["a time that is none", JSON.stringify([{ ...row("a", EMPTY), at: "yesterday" }])],
    ["an odd generation", JSON.stringify([row("a", EMPTY, { generation: 3 })])],
    ["more than it needs", JSON.stringify([row("a", EMPTY, { generation: "g", more: true })])],
    ["the same twice", JSON.stringify([row("a", EMPTY), row("a", EMPTY), row("a", EMPTY, { generation: "g" })])],
    ["nothing", ""],
    ["an empty list", "[]"],
    ["a folder", { folder: true }],
    ["a link", { link: "<dir>/workflows/review.yaml" }],
  ].map(([name, content]) =>
    story(`a history file with ${name}`, files({ [HISTORY]: content }), [
      get(),
      history("sdlc/review"),
      ...saving(candidate("sdlc/review", REVIEW + "More\n")),
      get(),
      history("sdlc/review"),
      publish(),
      reviewRename("sdlc/review", "renamed"),
      doRename("sdlc/review", "renamed"),
    ]),
  ),
  story("the history's name from before the rename", files({ ".orca-template-history.json": "[]\n" }), [
    get(),
    ...saving(candidate("sdlc/review", REVIEW + "More\n")),
    get(),
    history("sdlc/review"),
    { files: { [HISTORY]: "[]\n" } },
    history("sdlc/review"),
  ]),
  story(
    "a history that is full",
    files({
      [HISTORY]: {
        join: [
          '[{"key":"',
          { repeat: "k", times: 262_000 },
          `","revision":"${EMPTY}","at":"1970-01-01T00:00:00.000Z"}]`,
        ],
      },
    }),
    [get(), ...saving(candidate("sdlc/review", REVIEW + "More\n")), get(), history("sdlc/review")],
  ),
  story("history that is asked for without authority", files(), [
    get(),
    ...refusedAt(2, history("sdlc/review")),
    call("history", { target: TARGET, key: "unknown" }),
    call("history", { target: { ...TARGET, instanceId: "another" }, key: "<get.assets:sdlc/review.key>" }),
  ]),
];

export default {
  scripts: {
    run: play,
    cases: [
      ...reading,
      ...reviewing,
      ...previewing,
      ...varying,
      ...creating,
      ...deleting,
      ...renaming,
      ...applying,
      ...remembering,
    ],
  },
};
