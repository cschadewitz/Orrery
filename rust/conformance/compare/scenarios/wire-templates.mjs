/**
 * Prompt templates by right, and what is refused of them: sources that would break a prompt, previews that would tell a
 * secret or never end, places outside the workspace, and files that somebody else changed in the meantime.
 */
import { createHash } from "node:crypto";
import { existsSync, mkdirSync, readFileSync, readdirSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { everyFeature } from "../features.mjs";
import { configure, publish } from "./runs-nodes.mjs";
import { HELLO, auditOf, credentialsOf } from "./wire-auth.mjs";

export const about = "templates by right, refused sources, previews without secrets, places and files that moved";
const SECRET = "wire-template-secret";
export const env = { ...everyFeature, WIRE_TEMPLATE_KEY: SECRET, WIRE_TEMPLATE_ENV: "from the environment" };

const REVIEW = `---
# Kept as it is.
id: wire/review
name: Review
requires: [spec]
other: kept
---
Look at {{ vars.topic }}.
{{> partials/context}}
`;
const FILES = {
  "review.md": REVIEW,
  "context.md": "---\nid: partials/context\n---\nWhat it is about.\n",
  "windows.md": "---\r\nid: wire/windows\r\nname: Windows\r\n---\r\nBy lines.\r\n",
};
/** An agent decides here, by a template, once a person let the run go on. */
const DECIDING = {
  id: "wire-deciding",
  name: "Wire deciding",
  version: "1",
  start: "start",
  nodes: {
    start: { type: "start" },
    ask: { type: "gate", question: "Go on?" },
    review: {
      type: "decision",
      source: { kind: "agent", agent: { role: "builder" }, template: "wire/review" },
      options: ["ship"],
    },
    done: { type: "end" },
  },
  edges: [
    { from: "start", to: "ask" },
    { from: "ask", to: "review" },
    { from: "review", to: "done" },
  ],
};

export function prepare(workspace) {
  const directory = join(workspace, "wire-templates");
  mkdirSync(directory, { recursive: true });
  for (const [name, text] of Object.entries(FILES)) writeFileSync(join(directory, name), text);
  configure(workspace, (config) => {
    config.templates = [join(directory, "**/*.md"), ...(config.templates ?? [])];
    config.workflows.unshift(publish(workspace, DECIDING));
    config.humanInput = { mode: "pause" };
    config.secrets = { ...config.secrets, wire: { host: "local", provider: "env", name: "WIRE_TEMPLATE_KEY" } };
  });
}

const EMPTY = createHash("sha256").update("").digest("hex");

export async function session({ start, workspace, record }) {
  let daemon = await start();
  const { issue } = credentialsOf(daemon, env);
  const audit = auditOf(daemon);
  const directory = join(workspace, "wire-templates");
  const place = (name) => join(directory, name);
  const all = { workflows: "*", runs: "all" };
  const people = {};
  for (const [name, options] of [
    ["owner", { preset: "owner" }],
    ["viewer", { preset: "viewer" }],
    ["editor", { permissions: ["config.read", "config.write"], scope: all }],
    ["reader", { permissions: ["config.read"], scope: all }],
  ])
    people[name] = await issue(name, options);
  const as = (name, method, params = {}, more = {}) => daemon.call(method, params, { as: people[name].token, ...more });
  const offered = async (step) => {
    for (const name of Object.keys(people)) {
      const { result } = await as(name, "hello", HELLO, { quiet: true });
      record(
        `what ${name} may ask of templates${step}`,
        result.methods.filter((method) => method.startsWith("templates.")),
      );
    }
  };
  await offered("");

  let catalog;
  /** What each question must name: the catalog and the configuration that were seen. */
  const fence = async () => {
    ({ result: catalog } = await as("owner", "templates.get", {}, { quiet: true }));
    return {
      target: catalog.target,
      expectedCatalogRevision: catalog.catalogRevision,
      expectedConfigGeneration: catalog.generation,
    };
  };
  const source = (id) => {
    const asset = catalog.assets.find((one) => one.id === id);
    return { key: asset?.key ?? "none", expectedSourceRevision: asset?.revision ?? EMPTY };
  };
  const files = (step) =>
    record(
      step,
      readdirSync(directory)
        .filter((name) => name.endsWith(".md"))
        .sort()
        .map((name) => [name, readFileSync(place(name), "utf8")]),
    );
  let now = await fence();
  await as("owner", "templates.get");

  // Nothing is told to who may not look, before anything else is looked at.
  const made = { ...now, id: "wire/new", name: "New" };
  const mine = { ...now, ...source("wire/review"), draftSequence: 1, text: `${REVIEW}More.\n` };
  for (const name of ["viewer", "reader"])
    for (const [method, params] of [
      ["templates.get", { rejected: SECRET }],
      ["templates.create", made],
      ["templates.validate", mine],
      ["templates.save", { candidate: mine, candidateRevision: "none" }],
      ["templates.preview", { ...now, id: "wire/review", fixtures: { values: {}, artifacts: {} } }],
    ])
      await as(name, method, params);

  // A source that would break a prompt is said to, and is not saved however it is insisted on.
  const check = async (text, more = {}) => {
    const candidate = { ...now, ...source("wire/review"), draftSequence: 1, text, ...more };
    const { result } = await as("owner", "templates.validate", candidate);
    return { candidate, candidateRevision: result?.candidateRevision ?? "none" };
  };
  for (const text of [
    "---\nname: Nameless\n---\nBody",
    "---\nid: partials/context\n---\nBody",
    `${REVIEW}{{> nonexistent}}`,
    `${REVIEW}{{> wire/review}}`,
    `${REVIEW}{{ vars..bad }}`,
    `${REVIEW}{{#if vars.topic}}Never closed.`,
    "---\nid: [\n---\nBody",
    "No head at all.",
    REVIEW.replace("requires: [spec]", "requires: spec: x"),
    `${REVIEW}${"x".repeat(300_000)}`,
  ]) {
    const { result, error } = await as(
      "owner",
      "templates.validate",
      { ...now, ...source("wire/review"), draftSequence: 1, text },
      { quiet: true },
    );
    record(`a source of ${text.length} characters`, result ?? error);
    await as(
      "owner",
      "templates.save",
      {
        candidate: { ...now, ...source("wire/review"), draftSequence: 1, text },
        candidateRevision: result?.candidateRevision ?? "none",
      },
      text.length > 10_000 ? { quiet: true } : {},
    );
  }
  files("the files after what was refused");

  // Seen before it is saved. A preview knows neither the environment nor a secret, and it ends.
  const preview = (text, values = {}, artifacts = {}) =>
    as("owner", "templates.preview", {
      ...now,
      id: "wire/review",
      candidate: { ...now, ...source("wire/review"), draftSequence: 1, text },
      fixtures: { values, artifacts },
    });
  await preview(REVIEW, { vars: { topic: "a lamp" } });
  await preview(REVIEW);
  await preview(`${REVIEW}{{ env.WIRE_TEMPLATE_ENV }} ${SECRET} sk-abcdefghijklmnopqrstuvwxyz012345\n`, {
    vars: { topic: SECRET },
  });
  await preview(`${REVIEW}{{ shout(told) }}\n`, { told: "a value that is not repeated" });
  await preview(`${REVIEW}{{ missing.at.all }}\n`);
  const head = "---\nid: wire/review\n---\n";
  for (const [step, body, values] of [
    ["much text", "{{#each items as item}}{{text}}{{/each}}", { items: Array(20).fill(1), text: SECRET.repeat(1200) }],
    [
      "much work",
      "{{#each items as item}}{{#each items as inner}}{{/each}}{{/each}}",
      { items: Array(400).fill(1), text: SECRET },
    ],
  ]) {
    const candidate = { ...now, ...source("wire/review"), draftSequence: 1, text: `${head}${body}` };
    const params = { ...now, id: "wire/review", candidate, fixtures: { values, artifacts: {} } };
    const { result, error } = await as("owner", "templates.preview", params, { quiet: true });
    record(`a preview of ${step}`, result ?? error);
  }

  // One of two that save at once is first; what it was before is kept by its digest alone.
  const good = await check(`${REVIEW}Say it kindly, not ${SECRET}.\n`);
  await as("owner", "templates.save", { ...good, candidateRevision: "changed" });
  const both = await Promise.all([1, 2].map(() => as("owner", "templates.save", good, { quiet: true })));
  record(
    "two that save at once",
    both.map(({ result, error }) => error ?? { saved: result !== undefined }).sort((a) => (a.saved ? -1 : 1)),
  );
  now = await fence();
  await as("owner", "templates.history", { target: now.target, key: source("wire/review").key });
  await as("viewer", "templates.history", { target: now.target, key: source("wire/review").key });
  await as("owner", "templates.history", { target: now.target, key: "none" });
  const lines = await check(FILES["windows.md"].replace("By lines", "Line by line"), source("wire/windows"));
  await as("editor", "templates.save", lines);
  now = await fence();
  const strict = { ...now, ...source("wire/review"), pack: "strict" };
  const { result: variant } = await as("editor", "templates.variant", strict);
  if (variant) {
    const own = { key: variant.key, expectedSourceRevision: EMPTY };
    const needs = (text) => text.replace(/requires: .*/, "requires: [extra]");
    await as("owner", "templates.save", await check(needs(variant.text), own));
    await as("owner", "templates.save", await check(variant.text, own));
  }
  files("the files after what was saved");

  // Somebody else wrote it while it was open, or names what is not a template's place at all.
  now = await fence();
  const late = await check(`${REVIEW}Too late.\n`);
  writeFileSync(place("review.md"), `${REVIEW}By another hand.\n`);
  await as("owner", "templates.save", late);
  now = await fence();
  for (const more of [
    { key: "../../outside.md" },
    { key: "/etc/hostname" },
    { expectedConfigGeneration: "older" },
    { expectedCatalogRevision: EMPTY },
    { target: { ...now.target, instanceId: "00000000-0000-4000-8000-000000000001" } },
  ])
    await check(`${REVIEW}Elsewhere.\n`, more);
  writeFileSync(place("formal.review.md"), "---\nid: unrelated\n---\nLeft as it is.\n");
  now = await fence();
  await as("owner", "templates.variant", { ...now, ...source("wire/review"), pack: "formal" });

  // A new one keeps the name it was made for, in a real folder, and never replaces a file.
  const create = (id, more = {}) => as("owner", "templates.create", { ...now, id, name: "New", ...more });
  const saving = async ({ result: fresh }, text = fresh?.text ?? "") =>
    check(text, { key: fresh?.key ?? "none", expectedSourceRevision: EMPTY });
  for (const id of ["../escape", "/etc/new", "", "with space/one", "deep/inner/one"]) await create(id);
  const kept = await create("kept");
  await as("owner", "templates.save", await saving(kept, kept.result?.text.replace(/^id: .*$/m, "id: renamed")));
  const appears = await saving(await create("fresh"));
  writeFileSync(place("fresh.md"), "---\nid: someone-else\n---\nTheirs.\n");
  await as("owner", "templates.save", appears);
  now = await fence();
  await saving(kept);
  await create("fresh");
  mkdirSync(join(workspace, "outside"));
  symlinkSync(join(workspace, "outside"), place("linked"));
  writeFileSync(place("blocker"), "A file, not a folder.\n");
  await create("linked/escape");
  await create("blocker/inside");
  mkdirSync(place("team"));
  const moved = await saving(await create("team/one"));
  rmSync(place("team"), { recursive: true });
  symlinkSync(join(workspace, "outside"), place("team"));
  await as("owner", "templates.save", moved);
  record("written through the link", existsSync(join(workspace, "outside", "one.md")));
  for (const name of ["linked", "team", "blocker"]) rmSync(place(name));
  symlinkSync(place("review.md"), place("link.md"));
  await as("owner", "templates.get");
  rmSync(place("link.md"));
  files("the files at the end");

  // What a run is told of the template that an agent decides by.
  now = await fence();
  record(
    "where templates are used",
    catalog.assignments.filter(({ workflowId }) => workflowId === "wire-deciding"),
  );
  await as("editor", "templates.publish", { ...now, expectedConfigRevision: catalog.configRevision });
  const { result: started } = await as("owner", "runs.start", { workflowId: "wire-deciding" });
  await as("owner", "runs.get", { runId: started?.runId ?? "none" });
  await as("owner", "runs.cancel", { runId: started?.runId ?? "none" });
  await audit("templates");
  await daemon.stop();

  daemon = await start({ args: ["--read-only"] });
  await offered(" of a daemon that only reads");
  now = await fence();
  await as("owner", "templates.create", { ...now, id: "never", name: "Never" });
  await as("owner", "templates.preview", {
    ...now,
    id: "wire/review",
    fixtures: { values: { vars: { topic: "a lamp" } }, artifacts: {} },
  });
  await daemon.stop();
}
