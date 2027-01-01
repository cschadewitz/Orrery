/**
 * Suites written over the daemon (#2476): files that people keep, opened, checked and saved, with every way that a save
 * is refused; what a suite here can name; cases made from runs; and who may do any of it.
 */
import {
  mkdirSync,
  readdirSync,
  readFileSync,
  renameSync,
  rmSync,
  statSync,
  symlinkSync,
  writeFileSync,
} from "node:fs";
import { join } from "node:path";
import { everyFeature } from "../features.mjs";
import { configure, publish } from "./runs-nodes.mjs";
import { auditOf, credentialsOf, HELLO, paused } from "./wire-auth.mjs";
import { at, evalsOf, judge, noted, SUITES, withSuites } from "./wire-evals.mjs";

export const about = "evals: suites written over the daemon, refused saves, cases made from runs, and who may do it";
export const env = everyFeature;

const SECRET = "made-up-protected-value-7";
const LARGEST = 512 * 1024;

const start = { type: "start" };
const end = { type: "end" };
const ask = (question, options) => ({ type: "gate", question, options });
/** It asks people in several places, once twice under one id, and takes values that a suite may not hold. */
const TAKES = {
  id: "suites-takes",
  name: "The workflow that takes and asks",
  version: "1",
  start: "start",
  vars: { style: "brief" },
  inputSchema: {
    fields: {
      name: { type: "string", required: true, description: "Who it is for" },
      count: { type: "integer", default: 2, minimum: 1 },
      token: { type: "string", sensitive: true, default: SECRET },
      key: { type: "secret", sensitive: true },
      kind: { type: "string", enum: ["a", "b"] },
    },
  },
  nodes: {
    start,
    go: ask("Go on?", ["yes", "no", "later"]),
    round: {
      type: "loop",
      mode: "until",
      condition: "true",
      body: {
        graph: {
          start: "s",
          nodes: { s: start, go: ask("Again?", ["later", "yes"]), e: end },
          edges: [
            { from: "s", to: "go" },
            { from: "go", to: "e" },
          ],
        },
      },
    },
    which: {
      type: "decision",
      source: { kind: "expression", expr: "vars.name" },
      options: ["Ada", "Bob"],
      defaultOption: "Bob",
    },
    child: { type: "subworkflow", workflow: "suites-short" },
    done: end,
    not: { type: "end", outcome: "failure" },
  },
  edges: [
    { from: "start", to: "go" },
    { from: "go", to: "not", when: "choice == 'no'" },
    { from: "go", to: "round", when: "choice == 'later'" },
    { from: "go", to: "which" },
    { from: "round", to: "which" },
    { from: "which", to: "child" },
    { from: "child", to: "done" },
  ],
};
/** It decides, asks nobody, and is over at once. */
const SHORT = {
  id: "suites-short",
  name: "The short workflow",
  version: "1",
  start: "start",
  inputSchema: { unknown: "allow", fields: { name: { type: "string", default: "nobody" } } },
  nodes: { start, done: end },
  edges: [{ from: "start", to: "done" }],
};

/** As people write them. */
const FILES = {
  "hand.yaml": `# Why this suite is here.
name: Refunds # shown in the list
id: hand

target: { workflow: suites-takes }   # the live one
graders:
  # The run has to end well.
  - id: ended
    type: outcome
  - id: polite
    type: judge
    agent: { role: critic }
    rubric: |
      Is it polite?
      Is it short?
    artifacts: [note]
cases:
  # From the March complaint.
  - id: late
    vars:
      name: 'Ada'   # their words
      count: 40
  - id: gift
    vars: { name: Bob, more: "é 字 🎉" }
answers: { go: yes }
repeats: 4
`,
  // The lists flush with their names, no line break at the end, and old values of several lines.
  "flush.yml": `id: flush
description: >-
  Folded over
  two lines.
target:
  workflow: suites-takes
  version: "1"
cases:
- id: a
  # Of the case.
  vars: {name: Ada}
- id: b

  vars: {name: Bob}


# Of the end.
graders: [{id: ended, type: outcome}] # one line`,
  "windows.yaml":
    "# From Windows.\r\nid: windows\r\ntarget: { workflow: suites-short }\r\ncases:\r\n  - id: a # one\r\n  - id: b\r\ngraders:\r\n  - { id: ended, type: outcome }\r\n",
  "marked.yaml":
    "\ufeffid: marked\ntarget: { workflow: suites-short }\ncases: [{ id: a }]\ngraders: [{ id: ended, type: outcome }]\n",
  "shared.yaml": `id: shared
target: { workflow: suites-short }
cases:
  - id: x
    vars: &given { name: Ada }
  - id: y
    vars: *given
graders: &checks
  - { id: ended, type: outcome }
`,
  "tabs.json":
    '{\n\t"name": "Tabs",\n\t"id": "tabs",\n\t"cases": [{ "vars": { "name": "Ada" }, "id": "x" }],\n\t"target": { "workflow": "suites-short" },\n\t"graders": [{ "id": "ended", "type": "outcome" }]\n}\n',
  "line.json":
    '{"id":"line","target":{"workflow":"suites-short"},"cases":[{"id":"x"}],"graders":[{"id":"ended","type":"outcome"}]}',
  "A name with spaces, é.yaml": "id: spaces\ntarget: { workflow: suites-short }\ncases: [{ id: a }]\n",
  "holds.yaml": `id: holds\ntarget: { workflow: suites-takes }\ncases:\n  - { id: a, vars: { name: Ada, token: ${SECRET} } }\n  - { id: b, vars: { name: Ada, key: npm } }\n`,
  "holds-as-variant.yaml": `id: holds-as-variant\ntarget: { workflow: suites-short }\ncases: [{ id: a, vars: { token: ${SECRET} } }]\nvariants: [{ id: a }, { id: b, workflow: { id: suites-takes } }]\n`,
  // Files that are no suite, or none that can be opened.
  "broken.yaml": `id: broken\ncases: [${SECRET}`,
  "broken.json": `{ "id": "broken", ${SECRET}`,
  "list.yaml": "- id: a\n",
  "number.json": "7",
  "empty.yaml": "",
  "two.yaml": "id: two\n---\nid: more\n",
  "large.yaml": `id: large\n# ${"x".repeat(LARGEST)}\n`,
  "other.yaml": "id: elsewhere\ntarget: { workflow: evals-note }\ncases: [{ id: a, vars: { play: good } }]\n",
  "half.yaml": "id: half # not a suite yet\ncases:\n",
  "notes.txt": "Not a suite.\n",
};

export function prepare(workspace) {
  const { works, prompt, given } = SUITES;
  withSuites(workspace, { works, prompt, given }, (config) => {
    for (const workflow of [TAKES, SHORT]) config.workflows.unshift(publish(workspace, workflow));
  });
  const suites = join(workspace, "evals");
  for (const [name, text] of Object.entries(FILES)) writeFileSync(join(suites, name), text);
  mkdirSync(join(suites, "folder.yaml"));
}

const rename = (from, to) => (d) => void (d.cases.find(({ id }) => id === from).id = to);
/** What a person does to an open suite, a save each. */
const EDITS = [
  ["hand.yaml", () => {}],
  ["hand.yaml", (d) => void (d.cases[0].vars.count = 41)],
  ["hand.yaml", (d) => void d.cases.push({ id: "new", vars: { name: "one\ntwo\n", more: null } })],
  ["hand.yaml", (d) => void d.cases.reverse()],
  ["hand.yaml", rename("late", "very-late")],
  ["hand.yaml", (d) => void (d.graders[1].rubric = "Is it polite?\nIs it true?\n\nIs it kind?\n")],
  ["hand.yaml", (d) => void (d.graders[1].rubric = "Is it polite?")],
  ["hand.yaml", (d) => void (d.name = "Is it\npolite?")],
  ["hand.yaml", (d) => void d.cases.splice(1, 1)],
  ["hand.yaml", (d) => ((d.variants = [{ id: "now" }, { id: "b", workflow: { id: "suites-short" } }]), delete d.repeats)],
  ["hand.yaml", (d) => ((d.target = { workflow: "suites-takes", version: "1" }), (d.limits = { maxCostUsd: 2.5 }))],
  ["hand.yaml", (d) => ((d.cases = [{ id: "z", vars: { name: "é 🎉" } }, ...d.cases]), (d.graders = [d.graders[1], d.graders[0]]))],
  ["hand.yaml", (d) => void (d.graders[0].id = "kind")],
  ["flush.yml", (d) => ((d.description = "Now\nin lines.\n"), d.cases.shift())],
  ["flush.yml", (d) => void (d.graders = [{ id: "made", type: "text", artifact: "note", contains: ["a", "b"] }])],
  ["windows.yaml", (d) => ((d.cases[0].description = "More."), d.cases.push({ id: "c" }))],
  ["windows.yaml", (d) => void (d.description = "one\r\ntwo")],
  ["marked.yaml", (d) => void (d.repeats = 2)],
  ["shared.yaml", (d) => void (d.cases[0].vars.name = "Bob")],
  ["shared.yaml", (d) => ((d.repeats = 2), (d.answers = {}))],
  ["tabs.json", (d) => ((d.repeats = 2), d.cases.unshift({ id: "w", vars: { b: 1, 2: 2, a: [] } }))],
  ["line.json", (d) => void (d.name = 'In "one" line')],
  ["works.yaml", (d) => ((d.cases[1].graders[0].contains = "poor"), d.variants.pop())],
  ["prompt.yaml", (d) => void (d.cases = d.cases.map(({ id }) => ({ id })))],
  ["given.yaml", (d) => void delete d.cases[0].artifacts.testReport],
  ["other.yaml", (d) => void (d.id = "other")],
]; // prettier-ignore

const suite = (id, more) => ({
  ...{ id, target: { workflow: "suites-takes" }, cases: [{ id: "a", vars: { name: "Ada" } }] },
  ...{ graders: [{ id: "ended", type: "outcome" }], answers: { go: "yes" }, ...more },
});
const holding = (vars) => ({
  cases: [
    { id: "a", vars: { name: "Ada" } },
    { id: "b", vars },
  ],
});
/** New files, and whether they may be. */
const NEW = [
  ["new.yaml", suite("new")],
  ["new.yaml", suite("new")],
  ["new.yaml", suite("unused")],
  ["new.yml", suite("new")],
  ["new.json", suite("new")],
  ["fresh.json", suite("fresh", { name: "é 🎉 \u2028 <b>" })],
  ["another.yaml", suite("one")],
  ["dotted.name.yaml", suite("dotted.name")],
  ["wait.yaml", suite("wait", { cases: [], graders: [] })],
  ["wait.yaml", { id: "wait" }],
  ["wait.yaml", {}],
  ["gone.yaml", suite("gone", { target: { workflow: "gone" } })],
  ["shows.yaml", suite("shows", holding({ name: "Ada", token: SECRET }))],
  ["shows.yaml", suite("shows", holding({ token: "x", key: "not an id" }))],
  ["keyed.yaml", suite("keyed", holding({ name: "Ada", key: "npm" }))],
  ["spaces in.yaml", suite("spaces in")],
  ["folder.yaml", suite("folder")],
  ["large-new.yaml", suite("large-new", { description: "x".repeat(LARGEST) })],
  // Under the most as JSON, and past it as the file has it.
  ["wide.yaml", suite("wide", { cases: Array.from({ length: 15_000 }, (_, i) => ({ id: `c${i}`, vars: { a: [1, 2, 3] } })) })],
]; // prettier-ignore

/** Drafts, and what is wrong with them. */
const DRAFTS = [
  { id: "n", target: { workflow: "suites-takes" }, cases: [{ id: "" }], graders: [{ id: "t", type: "text" }] },
  {},
  { id: "", name: "", target: {}, cases: "none", graders: null, variants: [null, 1, { id: "a", workflow: { id: "suites-short" } }] },
  { target: { workflow: "", template: "evals/review" }, cases: [{}], graders: [{}] },
  { target: { workflow: 7 }, variants: { id: "x" } },
  suite("hand"),
  suite("draft", { cases: [{ id: "a" }], answers: { go: "no" } }),
  suite("draft", { answers: { go: "perhaps", gone: "yes" }, repeats: 0 }),
  suite("draft", holding({ name: 1, count: 0, kind: "c", token: SECRET, unknown: 1 })),
  suite("draft", { target: { workflow: "suites-takes", version: "7" } }),
  suite("draft", { variants: [{ id: "a" }, { id: "b", workflow: { id: "suites-short" } }, { id: "c", workflow: { id: "gone" } }] }),
  suite("draft", { target: { workflow: "evals-note" }, answers: {}, cases: [at("good")] }),
  suite("draft", { target: { template: "evals/review", agent: { role: "builder" } }, answers: {}, cases: [at("good"), { id: "b" }] }),
  suite("draft", { variants: [{ id: "a", overrides: { model: { first: "" } } }, { id: "b", overrides: { model: "" } }] }),
  suite("draft", { graders: [{ id: "j", ...judge }, { id: "k", ...judge, agent: { role: "gone" } }] }),
  suite("draft", { cases: Array.from({ length: 120 }, (_, i) => ({ id: `c${i % 60}` })) }),
  suite("draft", { cases: Array.from({ length: 5_001 }, (_, i) => ({ id: `c${i}` })) }),
]; // prettier-ignore

const isFile = (path) => statSync(path, { throwIfNoEntry: false })?.isFile() ?? false;

const PEOPLE = {
  ada: { preset: "owner" },
  operator: { preset: "operator" },
  viewer: { preset: "viewer" },
  bot: { preset: "client" },
  editor: { permissions: ["config.read", "config.write"], scope: { workflows: "*", runs: "all" } },
  writer: { permissions: ["config.write"], scope: { workflows: "*", runs: "all" } },
  reader: { permissions: ["config.read", "runs.read"], scope: { workflows: "*", runs: "all" } },
  "sees runs": { permissions: ["runs.read", "artifacts.read"], scope: { workflows: ["evals-note"], runs: "all" } },
  "sees own runs": { permissions: ["runs.read", "artifacts.read"], scope: { workflows: "*", runs: "owned" } },
};

export async function session(session) {
  const { workspace, record } = session;
  const suites = join(workspace, "evals");
  let daemon = await session.start();
  const { issue } = credentialsOf(daemon, env);
  const people = {};
  for (const [name, options] of Object.entries(PEOPLE)) people[name] = await issue(name.replaceAll(" ", "-"), options);
  const as = (name) => evalsOf(daemon, people[name].token);
  let audit = auditOf(daemon);
  const written = (step, file) => {
    const path = join(suites, file);
    record(`${file} ${step}`, isFile(path) ? readFileSync(path, "utf8").split("\n") : "is no file");
  };
  const open = (file, more) => as("ada").call("suites.get", { file }, more);
  const save = (file, expectedRevision, document, more) =>
    as("ada").call("suites.save", { file, expectedRevision, document }, more);
  /** Large documents are not for the transcript: how the answer was is. */
  const outcome = ({ ok, error, result }) => ({ ok, error, problems: result?.view?.problems.length });

  await daemon.call("hello", HELLO);
  const socket = await daemon.socket("ada opens a socket", {
    headers: { authorization: `Bearer ${people.ada.token}` },
  });
  await socket.request("told", "subscribe", {});

  // --------------------------------------------------------------------------- what there is to open
  await as("ada").call("suites.choices");
  await as("ada").call("suites.choices", { more: 1 });
  if (process.platform !== "win32") {
    writeFileSync(join(workspace, "outside.yaml"), FILES["hand.yaml"]);
    symlinkSync(join(workspace, "outside.yaml"), join(suites, "link.yaml"));
    symlinkSync(join(workspace, "nowhere.yaml"), join(suites, "nowhere.yaml"));
  }
  const names = [...Object.keys(FILES), "works.yaml", "prompt.yaml", "given.yaml", "folder.yaml", "gone.yaml"];
  for (const file of [...names, ...(process.platform === "win32" ? [] : ["link.yaml", "nowhere.yaml"])]) {
    const { result } = await open(file);
    // Its order is the file's own.
    if (result) record(`the order of ${file}`, JSON.stringify(result.document));
  }
  for (const file of [
    "../x.yaml",
    "a/b.yaml",
    ".x.yaml",
    "..\\x.yaml",
    "",
    "x\n.yaml",
    "x\u0085.yaml",
    `${"x".repeat(200)}.yaml`,
    7,
  ])
    await open(file);
  await as("ada").call("suites.get", {});

  // ------------------------------------------------------------------------------ what a person changes
  for (const [index, [file, edit]] of EDITS.entries()) {
    const { result } = await open(file, { quiet: true });
    if (!result) throw new Error(`${file} cannot be opened`);
    edit(result.document);
    const saved = await save(file, result.revision, result.document);
    written(`after save ${index + 1}`, file);
    if (saved.result) record(`the order in ${file}`, JSON.stringify(saved.result.document));
  }
  for (const [file, document] of NEW) {
    const large = JSON.stringify(document).length > 10_000;
    const saved = await save(file, null, document, { quiet: large });
    if (large) record(`${file}, a large one`, outcome(saved));
    else written("as it was made", file);
  }

  // Somebody else was first, with an editor or over the daemon.
  const { result: read } = await open("hand.yaml");
  const mine = { ...read.document, repeats: 7 };
  for (const [wrong, document] of [
    [`sha256:${"0".repeat(64)}`, mine],
    [`sha256:${"0".repeat(64)}`, read.document],
    [read.revision.toUpperCase(), mine],
    [undefined, mine],
    [read.revision, { ...mine, id: "other" }],
    [read.revision, { ...mine, target: { workflow: "gone" }, variants: undefined }],
    [read.revision, []],
    [read.revision, null],
  ])
    await save("hand.yaml", wrong, document);
  writeFileSync(join(suites, "hand.yaml"), `${readFileSync(join(suites, "hand.yaml"), "utf8")}# later\n`);
  await save("hand.yaml", read.revision, mine);
  await save("gone.yaml", read.revision, mine);
  rmSync(join(suites, "hand.yaml"));
  await save("hand.yaml", read.revision, mine);
  written("once it had gone", "hand.yaml");
  await save("hand.yaml", null, mine);
  written("made again", "hand.yaml");
  const { result: now } = await open("hand.yaml", { quiet: true });
  const race = await Promise.all(
    [2, 3, 4, 5].map((repeats) => save("hand.yaml", now.revision, { ...mine, repeats }, { quiet: true })),
  );
  record(
    "several people save at once",
    race.map(({ error }) => error ?? "saved").sort((a, b) => (JSON.stringify(a) < JSON.stringify(b) ? -1 : 1)),
  );
  // Whoever it was that won, it goes on from the same.
  await save("hand.yaml", (await open("hand.yaml", { quiet: true })).result.revision, mine, { quiet: true });
  await as("ada").call("suites.save", { file: "x.yaml", expectedRevision: null, document: suite("x"), more: 1 });
  for (const file of ["broken.yaml", "list.yaml", "half.yaml", "large.yaml", "holds.yaml", "holds-as-variant.yaml"])
    await save(file, `sha256:${"0".repeat(64)}`, suite(file.split(".")[0], { answers: {} }));
  record("the files there are", readdirSync(suites).sort());

  // ------------------------------------------------------------------------------------------- drafts
  for (const document of DRAFTS) await as("ada").call("suites.check", { document });
  for (const file of ["hand.yaml", "hand.yml", "none.yaml", "../hand.yaml"])
    await as("ada").call("suites.check", { document: suite("hand"), file });
  await as("ada").call("suites.check", {});
  const large = { document: { description: "x".repeat(LARGEST) } };
  record("a large draft", outcome(await as("ada").call("suites.check", large, { quiet: true })));
  await as("ada").call("suites.list", { limit: 100 });
  await as("ada").call("plan", { suiteId: "hand" });

  // ----------------------------------------------------------------------------- cases made from runs
  const started = {};
  const ended = (runId) =>
    daemon.until("runs.get", { runId }, ({ run }) => ["succeeded", "failed"].includes(run.status));
  const begin = async (name, params) => {
    const { runId } = await daemon.must("runs.start", params);
    started[name] = runId;
    return runId;
  };
  await ended(await begin("short", { workflowId: "suites-short", vars: { name: "Ada", more: ["x", { y: 1 }] } }));
  await ended(await begin("own", { workflowId: "suites-short" }));
  await ended(await begin("good", { workflowId: "evals-note", vars: { play: "good" } }));
  await ended(await begin("nothing", { workflowId: "evals-note", vars: { play: "nothing" } }));
  await paused(
    daemon,
    await begin("asks", { workflowId: "suites-takes", vars: { name: "Ada", token: SECRET, count: 3 } }),
  );
  /** A case is named after the end of its run's id, which is another each time. */
  const fromRun = async (name, runId, document, called = runId) => {
    const answer = await as(name).call("cases.fromRun", { runId, ...(document && { document }) }, { quiet: true });
    const own = `run-${String(runId).slice(-6).toLowerCase()}`;
    record(`${name}: a case of ${called}`, JSON.parse(JSON.stringify(answer).replaceAll(own, "run-<its id>")));
    return answer.result;
  };
  const draftFor = (runId) => ({
    cases: [{ id: `run-${runId.slice(-6).toLowerCase()}` }, { id: "Not a case" }, null, 7],
    graders: [{ id: "o", type: "outcome", required: false }, { type: "none" }],
    workspace: "shared",
  });
  for (const [name, runId] of Object.entries(started)) {
    await fromRun("ada", runId, undefined, name);
    await fromRun("ada", runId, draftFor(runId), `${name}, for a suite`);
    await fromRun("ada", runId, { cases: "none", graders: {}, workspace: 1 }, `${name}, for no suite`);
  }
  for (const runId of ["run_none", "", "run_00000000000000000000000000", 7]) await fromRun("ada", runId);
  await as("ada").call("cases.fromRun", { runId: started.short, more: 1 });
  // It goes into the suite as it is.
  const { result: target } = await open("windows.yaml", { quiet: true });
  const made = await as("ada").call(
    "cases.fromRun",
    { runId: started.short, document: target.document },
    { quiet: true },
  );
  made.result.case.id = "from-a-run";
  await save("windows.yaml", target.revision, {
    ...target.document,
    cases: [...target.document.cases, made.result.case],
  });
  written("with a case of a run", "windows.yaml");

  // ------------------------------------------------------------------------------------------ who may
  await audit("what ada did", { counted: true });
  for (const name of Object.keys(PEOPLE)) {
    const one = as(name);
    await one.call("suites.choices");
    for (const file of ["prompt.yaml", "works.yaml", "gone.yaml"]) await one.call("suites.get", { file });
    await one.call("suites.check", { document: suite("draft") });
    const mine = suite(name.replaceAll(" ", "-"));
    await one.call("suites.save", { file: `${mine.id}.yaml`, expectedRevision: null, document: mine });
    for (const run of ["short", "good", "asks"]) await fromRun(name, started[run], undefined, run);
  }
  await audit("who did what");
  await socket.request("done", "hello", HELLO);
  socket.drain("what ada was told");
  socket.close();
  await daemon.stop();

  // ------------------------------------------------------------------ another version, and other folders
  configure(workspace, (config) => {
    publish(workspace, { ...SHORT, version: "2", inputSchema: undefined });
    publish(workspace, noted("evals-note", { version: "3" }));
    config.agents[0].defaultModel = "small-1";
    config.roles = { ...config.roles, extra: "second" };
  });
  daemon = await session.start();
  await as("ada").call("suites.choices");
  for (const document of [
    suite("draft", { target: { workflow: "suites-short" }, answers: {} }),
    suite("draft", { target: { workflow: "suites-short", version: "1" }, answers: {} }),
    suite("draft", {
      target: { workflow: "evals-note" },
      answers: {},
      variants: [{ id: "a" }, { id: "b", workflow: { id: "evals-note", version: "1" } }],
    }),
  ])
    await as("ada").call("suites.check", { document });
  await fromRun("ada", started.short, undefined, "a version that has gone");
  await daemon.stop();

  daemon = await session.start({ args: ["--read-only"] });
  await daemon.call("hello", HELLO);
  await as("ada").call("suites.get", { file: "hand.yaml" });
  await as("ada").call("suites.choices");
  await as("ada").call("suites.list", { limit: 2 });
  await daemon.stop();

  renameSync(suites, join(workspace, "kept"));
  daemon = await session.start();
  audit = auditOf(daemon);
  await open("hand.yaml");
  await as("ada").call("suites.check", { document: suite("first") });
  await save("first.yaml", `sha256:${"0".repeat(64)}`, suite("first"));
  await save("first.yaml", null, suite("first"));
  record("the folder that a save made", readdirSync(suites));
  if (process.platform !== "win32") {
    rmSync(suites, { recursive: true });
    symlinkSync(join(workspace, "kept"), suites);
    await open("hand.yaml");
    await as("ada").call("suites.check", { document: suite("second") });
    await save("second.yaml", null, suite("second"));
    rmSync(suites);
    writeFileSync(suites, "A file.");
    await open("hand.yaml");
    await save("second.yaml", null, suite("second"));
    rmSync(suites);
    renameSync(join(workspace, "kept"), suites);
  }
  await audit("other folders");
  await daemon.stop();
}
