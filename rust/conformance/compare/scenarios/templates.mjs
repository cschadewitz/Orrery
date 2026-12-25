/** Prompt templates from new to deleted, dry runs of a draft that uses one, and judged rules. */
import { mkdirSync, readFileSync, readdirSync, writeFileSync } from "node:fs";
import { createHash } from "node:crypto";
import { join } from "node:path";

export const about = "authoring, publishing, renaming and deleting templates; dry runs; saved judged rules";

const FILES = {
  "templates/greeting.md": `---
id: greeting
name: Greeting
requires: [topic]
---
{{> tone}}
Hello {{ vars.topic }}.{{#if vars.loud}} Loud!{{/if}}
`,
  "templates/tone.md": '---\nid: tone\nname: Tone\nversion: "2"\n---\nBe plain.\n',
  "templates/unused.md": "---\nid: unused\n---\nNobody asks for this.\n",
  "greet.yaml": `# Greets.
id: greet
name: Greet
version: "1"
start: start
nodes:
  start: { type: start }
  hello:
    type: agent
    agent: { role: builder }
    template: greeting # by its id
  check:
    type: gate
    question: Good?
    options: [yes, no]
  done: { type: end, outcome: success }
edges:
  - { from: start, to: hello }
  - { from: hello, to: check }
  - { from: check, to: done, when: choice == 'yes' }
  - { from: check, to: hello }
`,
};

export function prepare(workspace) {
  mkdirSync(join(workspace, "templates"), { recursive: true });
  for (const [name, text] of Object.entries(FILES)) writeFileSync(join(workspace, name), text);
  const config = join(workspace, "orrery.config.yaml");
  const own = join(workspace, "templates/*.md");
  const text = readFileSync(config, "utf8").replace(
    /^workflows:\n/m,
    `workflows:\n  - ${join(workspace, "greet.yaml")}\n`,
  );
  writeFileSync(
    config,
    /^templates:\n/m.test(text)
      ? text.replace(/^templates:\n/m, `templates:\n  - ${own}\n`)
      : `${text}templates:\n  - ${own}\n`,
  );
}

const NOTHING_YET = createHash("sha256").update("").digest("hex");

export async function run(daemon) {
  const { call, workspace, until } = daemon;
  await call("hello", { protocol: { major: 2, minor: 0 }, client: "compare/1.0.0" });
  const files = (step) =>
    daemon.record(step, [
      ...readdirSync(join(workspace, "templates"))
        .sort()
        .map((name) => [name, readFileSync(join(workspace, "templates", name), "utf8").split("\n")]),
      ["greet.yaml", readFileSync(join(workspace, "greet.yaml"), "utf8").split("\n")],
    ]);

  let catalog;
  /** What every write must name: the catalog and the configuration it saw. */
  const fence = async () => {
    catalog = await daemon.must("templates.get", {});
    return {
      target: catalog.target,
      expectedCatalogRevision: catalog.catalogRevision,
      expectedConfigGeneration: catalog.generation,
    };
  };
  const source = (id) => {
    const asset = catalog.assets.find((one) => one.id === id);
    return { key: asset?.key ?? "none", expectedSourceRevision: asset?.revision ?? NOTHING_YET };
  };
  /** Check a text and save it, as the editor does. */
  const save = async (of, text, more = {}) => {
    const candidate = { ...(await fence()), ...of, draftSequence: 1, text, ...more };
    const review = await call("templates.validate", candidate);
    return call("templates.save", { candidate, candidateRevision: review.result?.candidateRevision ?? "none" });
  };
  const publish = async (more = {}) => {
    const now = await fence();
    return call("templates.publish", { ...now, expectedConfigRevision: catalog.configRevision, ...more });
  };

  // New ones: from nothing, from another, one that is there and one the configuration does not take.
  let now = await fence();
  const fresh = (await call("templates.create", { ...now, id: "farewell", name: "Farewell: “bye”" })).result;
  const copy = (await call("templates.create", { ...now, id: "greeting-2", name: "Copy", from: source("greeting") }))
    .result;
  await call("templates.create", { ...now, id: "greeting", name: "Taken" });
  await call("templates.create", { ...now, id: "deep/er", name: "Nested" });
  await call("templates.create", { ...now, id: "x", name: "Stale", from: { ...source("tone"), key: "none" } });
  await call("templates.create", { ...now, expectedCatalogRevision: NOTHING_YET, id: "x", name: "Stale" });
  await save(
    { key: fresh?.key ?? "none", expectedSourceRevision: NOTHING_YET },
    `${fresh?.text}\nBye, {{ vars.topic }}.\n`,
  );
  // The first one saved moved the catalog on, so the copy is made again.
  await save({ key: copy?.key ?? "none", expectedSourceRevision: NOTHING_YET }, copy?.text ?? "");
  now = await fence();
  await call("templates.create", { ...now, id: "greeting-2", name: "Copy", from: source("greeting") });
  await save({ key: copy?.key ?? "none", expectedSourceRevision: NOTHING_YET }, copy?.text ?? "");
  files("the templates after two new ones");

  // Changes: a good one, one that breaks a reference, one on a stale source, one that nobody checked.
  await save(source("tone"), '---\nid: tone\nname: Tone\nversion: "3"\n---\nBe plain, and kind.\n');
  now = await fence();
  await save(source("tone"), "---\nid: tones\n---\nGone.\n");
  await save({ ...source("tone"), expectedSourceRevision: NOTHING_YET }, "Stale.\n");
  await call("templates.save", {
    candidate: { ...now, ...source("tone"), draftSequence: 2, text: "Unchecked.\n" },
    candidateRevision: "none",
  });
  await publish({ validateOnly: true });
  await publish({ expectedConfigRevision: NOTHING_YET });
  await publish();
  await publish();
  files("the templates after publishing");

  now = await fence();
  const variant = await call("templates.variant", { ...now, ...source("greeting"), pack: "formal" });
  await call("templates.variant", {
    ...now,
    ...source("greeting"),
    pack: "formal",
    expectedSourceRevision: NOTHING_YET,
  });
  if (variant.result) await save({ key: variant.result.key, expectedSourceRevision: NOTHING_YET }, variant.result.text);

  // Which template a workflow's step uses.
  now = await fence();
  const step = catalog.assignments.find(({ workflowId }) => workflowId === "greet");
  const assignment = {
    ...now,
    key: step?.key ?? "none",
    expectedSourceRevision: step?.revision ?? NOTHING_YET,
    templateId: "farewell",
    version: "2",
  };
  const assigned = await call("templates.assign", { ...assignment, validateOnly: true });
  await call("templates.assign", { ...assignment, candidateRevision: "none" });
  await call("templates.assign", { ...assignment, templateId: "none", validateOnly: true });
  await call("templates.assign", { ...assignment, candidateRevision: assigned.result?.candidateRevision ?? "none" });
  files("the files after an assignment");

  now = await fence();
  const renaming = { ...now, ...source("tone"), newId: "voice" };
  const review = await call("templates.rename", { ...renaming, validateOnly: true });
  await call("templates.rename", { ...renaming, newId: "greeting", validateOnly: true });
  await call("templates.rename", { ...renaming, reviewToken: NOTHING_YET });
  await call("templates.rename", { ...renaming, reviewToken: review.result?.reviewToken ?? NOTHING_YET });
  files("the files after a rename");

  now = await fence();
  for (const id of ["voice", "greeting", "unused", "none"]) {
    await call("templates.delete", { ...now, ...source(id), validateOnly: true });
    await call("templates.delete", { ...now, ...source(id) });
    now = await fence();
  }
  files("the files after deleting");
  await publish();
  await call("templates.history", { target: catalog.target, key: source("greeting").key });
  await call("workflows.get", { id: "greet" });

  // A dry run asks no agent. It is a run of its own, marked as one.
  const workflowId = "greet";
  const { result: draft } = await call("workflowDrafts.open", { workflowId });
  const expectedRevision = draft?.revision ?? 0;
  await call("workflowDrafts.dryRun", { workflowId, expectedRevision: 9 });
  await call("workflowDrafts.dryRun", { workflowId, expectedRevision });
  await call("workflowDrafts.dryRun", { workflowId, expectedRevision, maxSteps: 1 });
  const { result: dry } = await call("workflowDrafts.dryRun", {
    workflowId,
    expectedRevision,
    vars: { topic: "dry runs", loud: true },
    fixtures: { agents: { hello: [{}, { fail: "It gave up." }] }, choices: { check: ["no", "yes"] } },
  });
  if (dry) {
    await call("runs.dryRunReport", { runId: dry.runId });
    await call("runs.get", { runId: dry.runId });
    await call("runs.events", { runId: dry.runId });
    await until("runs.get", { runId: dry.runId }, ({ run }) => run.status !== "running");
  }

  const judged = { agentId: "scripted", match: { kind: "read", pathPrefix: "docs/" }, criterion: "Only public pages." };
  for (const params of [
    judged,
    judged,
    { ...judged, durationMs: 60_000 },
    { ...judged, criterion: "Only drafts.", durationMs: 60_000 },
    { ...judged, criterion: "Only drafts.", durationMs: 600_000 },
    { ...judged, criterion: "Only drafts." },
    { ...judged, match: { kind: "search", titlePattern: "(" } },
    { ...judged, match: { kind: "read", path: "/etc/hosts" } },
    { ...judged, match: { kind: "command" } },
    { ...judged, agentId: "none" },
  ])
    await call("permissions.saveJudgedRule", params);
  await call("config.get", { flatSchema: false });
}
