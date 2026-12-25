/** The small workspace that every case of runs-takeover.mjs begins with, and what its stand-in agents do. */
import { execFileSync, spawnSync } from "node:child_process";
import { chmodSync, cpSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { everyFeature } from "../compare/features.mjs";

const repository = (path) => fileURLToPath(new URL(`../../../${path}`, import.meta.url));

const CLI = repository("packages/cli/dist/main.js");

/** An agent step that writes one deliverable of `kind`. What the stand-in does for a kind is in the playbook. */
const agent = (kind, more = {}) => ({
  type: "agent",
  agent: { role: "builder" },
  prompt: `Write the ${kind} about {{ vars.topic }}.`,
  produces: [{ kind, name: kind, path: `.orrery/written/{{ vars.item.key }}{{ run.id }}/${kind}.md` }],
  ...more,
});
const gate = (question) => ({
  type: "gate",
  question,
  options: [
    { id: "approve", label: "Accept" },
    { id: "reject", label: "Refuse", destructive: true },
  ],
});
const start = { type: "start" };
const done = { type: "end", outcome: "success" };
const refused = { type: "end", outcome: "failure", message: "Refused." };

/** Steps one after another, from the start to the end; a gate that is refused ends the run. */
const inLine = (steps) => {
  const names = ["start", ...Object.keys(steps), "done"];
  const gates = names.filter((name) => steps[name]?.type === "gate");
  return {
    start: "start",
    nodes: { start, ...steps, done, ...(gates.length > 0 && { refused }) },
    edges: names.slice(1).flatMap((to, i) => {
      const from = names[i];
      return gates.includes(from)
        ? [
            { from, to, when: "choice == 'approve'" },
            { from, to: "refused" },
          ]
        : [{ from, to }];
    }),
  };
};
const workflow = (id, steps, more = {}) => ({
  id,
  name: id,
  version: "1",
  vars: { topic: "nothing much" },
  ...inLine(steps),
  ...more,
});

const WORKFLOWS = [
  workflow("quick", { write: agent("note") }),
  workflow("turn", { first: agent("note"), long: agent("report"), last: agent("note") }),
  workflow("asking", { first: agent("note"), ask: gate("Accept {{ vars.topic }}?"), last: agent("note") }),
  workflow("answered", { ask: gate("Accept {{ vars.topic }}?"), long: agent("report") }),
  workflow("item", { ask: gate("Accept {{ vars.topic }}?") }),
  workflow("piece", { ask: gate("Accept {{ workItem.title }}?") }),
  workflow("stubborn", { long: agent("stubborn") }),
  workflow("narrow", { long: agent("report", { agent: { role: "narrow" } }) }),
  workflow("follow-up", { write: agent("missing", { completion: { maxFollowUps: 2 } }) }),
  workflow("failing", {
    first: agent("note"),
    broken: agent("broken", { completion: { maxFollowUps: 0 } }),
    ask: gate("Accept {{ vars.topic }}?"),
  }),
  workflow("nested", {
    child: { type: "subworkflow", workflow: "turn", vars: { topic: "=vars.topic" } },
    last: agent("note"),
  }),
  workflow("each", {
    all: {
      type: "parallel",
      forEach: { items: "vars.items", itemVar: "item", key: "item.key", workflow: "item.workflow" },
      concurrency: 2,
    },
    last: agent("note"),
  }),
  workflow("loop", {
    all: { type: "loop", mode: "forEach", items: "vars.items", itemVar: "topic", body: { workflow: "item" } },
    last: agent("note"),
  }),
  workflow("gates", {
    one: gate("One?"),
    two: gate("Two?"),
    write: agent("note"),
    three: gate("Three?"),
    four: gate("Four?"),
    last: agent("note"),
  }),
  workflow(
    "sealed",
    {
      ask: gate("Accept {{ vars.topic }}?"),
      use: agent("note", { prompt: "Use {{ vars.word }} and {{ vars.nested.word }}." }),
    },
    {
      inputSchema: {
        fields: {
          topic: { type: "string", required: true },
          word: { type: "string", required: true, sensitive: true },
          nested: { type: "object", properties: { word: { type: "string", sensitive: true } } },
        },
      },
    },
  ),
];

/** What the stand-in agent does for each kind. `report` hangs until `letFinish`; `stubborn` ignores a cancel too. */
const SLOW_MS = 600_000;
const note = { data: { status: "done" }, body: "As asked." };
const playbook = (finishing) => ({
  greeting: "Reading what is asked.",
  kinds: {
    note: [note],
    report: [finishing ? { ...note, say: "Going on." } : { ...note, say: "One moment.", delayMs: SLOW_MS }],
    broken: [finishing ? note : { skip: true }],
    stubborn: [finishing ? note : { ...note, hang: true }],
    missing: finishing ? [{ skip: true }, note] : [{ skip: true }, { ...note, delayMs: SLOW_MS }],
    decomposition: [
      {
        data: {
          items: ["first", "second", "third"].map((slug, i) => ({
            slug,
            title: `The ${slug}`,
            kind: "task",
            // Which of two that are ready is first, that are otherwise alike, is a matter of their random ids.
            priority: i === 0 ? "high" : "normal",
            description: `Do the ${slug}.`,
            dependsOn: i === 2 ? ["first"] : [],
          })),
          risks: [],
          decisions: [],
          rationale: "Two at once, then the third.",
        },
        body: "Three pieces.",
      },
    ],
    "risk-register": [{ data: { status: "done", risks: [], summary: "None." }, body: "No risks." }],
  },
});

const agentSpec = (workspace, id, roles, more = {}) => ({
  id,
  type: "acp",
  command: process.execPath,
  args: [
    repository("packages/testing/dist/scripted-agent/main.js"),
    "--playbook",
    join(workspace, "playbook.json"),
    "--log",
    join(workspace, "agent", `${id}.jsonl`),
  ],
  roles,
  // A turn that ignores a cancel is given this long, in which a daemon can be killed.
  cancelGraceMs: 5_000,
  ...more,
});

/** Agents that are in the middle of a turn stay there; those that start from now on finish. */
export const letFinish = (workspace) =>
  writeFileSync(join(workspace, "playbook.json"), JSON.stringify(playbook(true), undefined, 2));

/** Write the workspace's files. The store comes from the first daemon that serves it. */
export function writeWorkspace(workspace) {
  mkdirSync(join(workspace, "workflows"), { recursive: true });
  mkdirSync(join(workspace, "agent"));
  for (const one of WORKFLOWS)
    writeFileSync(join(workspace, "workflows", `${one.id}.yaml`), JSON.stringify(one, undefined, 2));
  cpSync(repository("workflows/program.yaml"), join(workspace, "workflows/program.yaml"));
  cpSync(repository("templates/program"), join(workspace, "templates/program"), { recursive: true });
  writeFileSync(join(workspace, "playbook.json"), JSON.stringify(playbook(false), undefined, 2));
  writeFileSync(
    join(workspace, "orrery.config.yaml"),
    JSON.stringify(
      {
        version: 1,
        storeDir: join(workspace, ".orrery"),
        agents: [
          agentSpec(workspace, "scripted", ["builder", "planner", "decomposer"]),
          agentSpec(workspace, "one-at-a-time", ["narrow"], { maxSessions: 1 }),
        ],
        workflows: [join(workspace, "workflows/*.yaml")],
        templates: [join(workspace, "templates/**/*.md")],
        program: { workflow: "program", itemWorkflow: "piece" },
        planning: { plan: "demo", planName: "Demo plan" },
        workspace: { provider: "local", root: workspace },
        humanInput: { mode: "pause" },
      },
      undefined,
      2,
    ),
  );
}

/** Change the configuration, which JSON is too: `change` gets the parsed file. */
export function configure(workspace, change) {
  const path = join(workspace, "orrery.config.yaml");
  const config = JSON.parse(readFileSync(path, "utf8"));
  change(config);
  writeFileSync(path, JSON.stringify(config, undefined, 2));
}

/** A git repository with one commit that is the same each time it is made. */
export function repositoryAt(dir) {
  mkdirSync(dir, { recursive: true });
  writeFileSync(join(dir, "README.md"), "# A repository\n");
  const at = "2026-12-01T00:00:00Z";
  const env = {
    PATH: process.env.PATH,
    HOME: dir,
    GIT_CONFIG_NOSYSTEM: "1",
    ...{ GIT_AUTHOR_NAME: "A", GIT_AUTHOR_EMAIL: "a@example.com", GIT_AUTHOR_DATE: at },
    ...{ GIT_COMMITTER_NAME: "A", GIT_COMMITTER_EMAIL: "a@example.com", GIT_COMMITTER_DATE: at },
  };
  const git = (...args) => execFileSync("git", ["-C", dir, ...args], { env, stdio: "ignore" });
  git("init", "--initial-branch=main", "--template=");
  git("add", "README.md");
  git("commit", "--message=The first commit");
}

/** A program for a hook, outside the workspace, where an agent could change it. */
export function hookProgram(home, text) {
  const dir = join(home, "hooks");
  mkdirSync(dir, { recursive: true });
  const path = join(dir, "observer.sh");
  writeFileSync(path, `#!/bin/sh\n${text}\n`);
  chmodSync(path, 0o755);
  return path;
}

/** Trust a hook as its owner does at a terminal, before any daemon serves: the review, then exactly that. */
export function trustHook(workspace, home, ref) {
  const hooks = (...args) => {
    const { stdout, stderr } = spawnSync(process.execPath, [CLI, "hooks", ...args, "--json"], {
      cwd: workspace,
      env: { PATH: process.env.PATH, LANG: "C.UTF-8", HOME: home, ...everyFeature },
      encoding: "utf8",
    });
    if (!stdout.startsWith("{")) throw new Error(`orrery hooks ${args.join(" ")} said ${stdout}${stderr}`);
    return JSON.parse(stdout);
  };
  const { definitionDigest, programDigest, interpreterPath } = hooks("trust", ref).review;
  const reviewed = ["--definition", definitionDigest, "--program", programDigest, "--interpreter", interpreterPath];
  if (!hooks("trust", ref, ...reviewed).trusted) throw new Error(`${ref} is not trusted`);
}
