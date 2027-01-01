/**
 * What a run keeps apart from its log: the values nobody else should see, and the workflow it began with. Both are used
 * again after a restart, and a run that has lost one of them, or finds something else there, goes no further.
 */
import { readFileSync, readdirSync, rmSync, statSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { storedLog } from "../stores.mjs";
import { prepare as revisable } from "./operator.mjs";
import { begin, line, publish, rest, stage, story } from "./runs-nodes.mjs";

export const about = "protected launch values and stored workflows: after a restart, in children, gone and changed";

const WORD = "a-made-up-word-to-be-kept";
const NESTED = "a-made-up-word-inside-another";
const UNUSED = "a-made-up-word-that-was-the-default";
const NUMBER = 7302948165;

const tells = (kind, prompt) => ({
  type: "agent",
  agent: { role: "builder" },
  prompt,
  produces: [{ kind, path: `.orrery/protected/{{ run.workflowId }}/${kind}.md` }],
  completion: { maxFollowUps: 0 },
});
const sensitive = (type, more) => ({ type, sensitive: true, ...more });
const ask = { type: "gate", question: "Go on?", options: ["on", "off"] };
const done = { type: "end", outcome: "success" };

/** Its values are copied, one into a key as well, and are told to an agent only after somebody answered. */
const keeps = (id) =>
  line(
    id,
    {
      copy: { type: "set", vars: { copied: "=vars.token", ordinary: 42, inside: "=vars.config.token" } },
      ask,
      told: tells("told", "Mind {{ vars.token }}, {{ vars.copied }}, {{ vars.inside }} and {{ vars.ordinary }}."),
      done,
    },
    {
      inputSchema: {
        fields: {
          token: sensitive("string", { default: UNUSED }),
          config: {
            type: "object",
            properties: { token: sensitive("string"), visible: { type: "string" } },
            default: { token: NESTED, visible: "visible" },
          },
        },
      },
    },
  );
/** What is hidden may be a number or a truth, which are found in many other places. */
const kind = (id, type, told) =>
  line(
    id,
    {
      copy: { type: "set", vars: { copied: "=vars.token", listed: ["=vars.token", 1, true, false] } },
      ...told,
      ask,
      done,
    },
    { inputSchema: { fields: { token: sensitive(type) } } },
  );
/** The value is only the child's, by its default, until its parent copies it. */
const INNER = line(
  "wire-inner",
  { done },
  { inputSchema: { fields: { token: sensitive("string", { default: WORD }) } } },
);
const outer = (id) =>
  line(id, {
    call: { type: "subworkflow", workflow: "wire-inner" },
    copy: { type: "set", vars: { copied: "=steps.call.result.data.childVars.token" } },
    ask,
    told: tells("told", "Mind {{ vars.copied }}."),
    done,
  });
/** The child says nothing of a value that is to be hidden, and is given one. */
const HOLDS = line(
  "wire-holds",
  { call: { type: "subworkflow", workflow: "wire-takes" }, ask, done },
  { inputSchema: { fields: { token: sensitive("string") } } },
);
const TAKES = line("wire-takes", {
  copy: { type: "set", vars: { seen: "=vars.token" } },
  told: tells("told", "Mind {{ vars.seen }}."),
  done,
});

const WORKFLOWS = [
  keeps("wire-keeps"),
  keeps("wire-pinned"),
  kind("wire-one", "number"),
  kind("wire-number", "number", { seen: tells("seen", "Is it {{ vars.token }}?") }),
  kind("wire-truth", "boolean", { seen: tells("seen", "Is it {{ vars.token }}?") }),
  INNER,
  outer("wire-outer"),
  outer("wire-unmarked"),
  HOLDS,
  TAKES,
];
const PLAYBOOK = {
  kinds: {
    told: [{ extract: "Mind (.*)\\.", say: "I was told {extract}.", body: "It is {extract}." }],
    seen: [{ extract: "Is it (.*)\\?", say: "Not 1, true or false but {extract}.", data: { n: 1 }, body: "{extract}" }],
  },
};

/** A run that hides the number 1 hides it in the ids it was given as well, and no two ids have their ones in one place. */
const withoutOnes = (text) => text.replace(/\b(direct|hi)_(?:[\w-]|\[REDACTED\])+/g, "$1_[one of its own]");

export function prepare(workspace) {
  revisable(workspace);
  stage(workspace, { workflows: WORKFLOWS, playbook: PLAYBOOK });
}

export async function session({ start, workspace, record }) {
  let daemon = await start();
  const store = join(workspace, ".orrery");
  const apart = join(store, "private-execution");
  const pinOf = (id) => join(store, "private-workflows", `${id}@v1.json`);

  const runs = {};
  const told = async (name) => {
    if (name !== "of one") return story(daemon, runs[name], { artifacts: true });
    for (const method of ["runs.get", "runs.events"]) {
      const reply = await daemon.call(method, { runId: runs[name] }, { quiet: true });
      record(`${method} of a run that hides the number 1`, JSON.parse(withoutOnes(JSON.stringify(reply))));
    }
  };
  for (const [name, workflowId, vars] of [
    ["kept", "wire-keeps", { token: WORD }],
    ["spoilt", "wire-keeps", { token: WORD }],
    ["lost", "wire-keeps", { token: WORD }],
    ["without a workflow", "wire-pinned", { token: WORD }],
    ["of one", "wire-one", { token: 1 }],
    ["of many", "wire-number", { token: NUMBER }],
    ["of yes", "wire-truth", { token: true }],
    ["of no", "wire-truth", { token: false }],
    ["outer", "wire-outer", {}],
    ["unmarked", "wire-unmarked", {}],
    ["holder", "wire-holds", { token: WORD }],
    ["to be corrected", "revisable", { who: "nobody" }],
  ]) {
    runs[name] = await begin(daemon, workflowId, vars);
    await told(name);
  }
  const { result: all } = await daemon.call("runs.list", { limit: 50 }, { quiet: true });
  record(
    "the other runs, listed",
    all.runs.filter(({ id }) => id !== runs["of one"]),
  );
  const child = all.runs.find(({ parentRunId }) => parentRunId === runs.holder);
  if (child) await story(daemon, child.id);
  await daemon.stop();
  const modes = (directory) => [
    ...new Set(readdirSync(directory).map((name) => (statSync(join(directory, name)).mode & 0o777).toString(8))),
  ];
  record("who may read what is kept apart", {
    directory: (statSync(apart).mode & 0o777).toString(8),
    values: modes(apart),
    workflows: modes(join(store, "private-workflows")),
  });

  // The workflows are other ones now, under the same version. A run goes on with the one it began with, and with all
  // that it knew.
  for (const id of ["wire-keeps", "wire-pinned", "wire-outer"])
    publish(workspace, line(id, { other: { type: "set", vars: { other: true } }, done }));
  daemon = await start();
  /** The daemon that a run began with is gone, so an answer is kept, and somebody has to say that the run goes on. */
  const goOn = async (runId, optionId = "on", quiet = false) => {
    const { result } = await daemon.call("inputs.list", { runId }, { quiet });
    await daemon.call("inputs.answer", { requestId: result?.inputs[0]?.id ?? "none", runId, optionId }, { quiet });
    return (await daemon.call("runs.resume", { runId }, { quiet })).ok;
  };
  for (const name of ["kept", "of one", "of many", "of no", "outer", "holder"]) {
    if (await goOn(runs[name], "on", name === "of one")) await rest(daemon, runs[name]);
    await told(name);
  }
  await daemon.stop();
  const log = storedLog(workspace, runs["of one"]);
  log.write(log.lines.map(withoutOnes));

  // Somebody was at the files of the others.
  const files = readdirSync(apart).sort();
  const mark = files.filter((name) => name.startsWith(`${runs.unmarked}.sensitivity.`));
  record("there was something to take away", {
    values: files.includes(`${runs.lost}.inputs.json`) && files.includes(`${runs.spoilt}.inputs.json`),
    marks: mark.length,
  });
  writeFileSync(join(apart, `${runs.spoilt}.inputs.json`), `not what it was: ${WORD}`);
  rmSync(join(apart, `${runs.lost}.inputs.json`));
  for (const name of mark) rmSync(join(apart, name));
  rmSync(pinOf("wire-pinned"));
  daemon = await start();
  for (const name of ["spoilt", "lost", "unmarked", "without a workflow"]) {
    const runId = runs[name];
    await story(daemon, runId, { artifacts: true });
    await goOn(runId);
    for (const method of ["runs.recovery", "runs.cancel"]) await daemon.call(method, { runId });
  }
  // One of them is enough for no list at all. Which one is met first is not said to be the same each time.
  for (const method of ["runs.list", "inputs.list"]) {
    const { ok, error } = await daemon.call(method, {}, { quiet: true });
    record(`${method} with such runs in the store`, { ok, code: error?.code });
  }

  // Which answer of a gate asks for a correction is read from the workflow that was kept, or not told at all.
  const pin = pinOf("revisable");
  const good = readFileSync(pin);
  const runId = runs["to be corrected"];
  await daemon.call("inputs.list", { runId });
  writeFileSync(pin, readFileSync(pinOf("wire-outer")));
  await daemon.call("inputs.list", { runId });
  writeFileSync(pin, "not a workflow");
  await daemon.call("inputs.list", { runId });
  rmSync(pin);
  await daemon.call("inputs.list", { runId });
  await goOn(runId, "go");
  writeFileSync(pin, good, { mode: 0o600 });
  await daemon.call("inputs.list", { runId });
  await daemon.stop();
}
