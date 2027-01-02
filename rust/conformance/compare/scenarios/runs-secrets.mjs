/** Secrets a workflow asks for, there and not there, and that nothing a client or a file shows ever holds one. */
import { mkdirSync, readFileSync, readdirSync, writeFileSync } from "node:fs";
import { join, relative } from "node:path";
import { begin, hello, launch, line, stage, story } from "./runs-nodes.mjs";

export const about = "secrets handed to agents from the environment and from files, missing ones, and where they show";

/** Made up, and told apart from every other word of the store. */
const VALUES = {
  env: "made-up-value-of-the-environment-1",
  file: "made-up-value-of-a-file-2",
  typed: "made-up-value-somebody-typed-3",
  kept: "made-up-value-to-be-kept-4",
};
export const env = { COMPARE_SECRET: VALUES.env, COMPARE_EMPTY: "" };

const writes = (kind, agent, more) => ({
  type: "agent",
  agent,
  prompt: `Write ${kind}.`,
  produces: [{ kind, path: `.orrery/secrets/${kind}.md` }],
  completion: { maxFollowUps: 0 },
  ...more,
});

/** The agent is configured with its secrets, and tells them wherever it can. */
const TOLD = line("told", {
  tell: writes("told", "knower"),
  // The next step is given what the first one wrote.
  repeat: writes(
    "repeated",
    { role: "builder" },
    {
      prompt: "Repeat {{ inputs.told.data.title }} and {{ artifacts.told.data.other }}.",
      inputs: [{ kind: "told" }],
    },
  ),
  kept: { type: "set", vars: { title: "=artifacts.told.data.title" } },
  done: { type: "end" },
});
/** Whoever starts it says which secret its agent gets. */
const GIVEN = line(
  "given",
  {
    use: writes("given", { role: "builder" }, { prompt: "Use {{ vars.which }}.", secretEnv: { GIVEN: "which" } }),
    done: { type: "end" },
  },
  { inputSchema: { fields: { which: { type: "secret", required: true } } } },
);
/** A value that is typed in and marked as one nobody else should see. */
const TYPED = line(
  "typed",
  {
    use: writes("typed", { role: "builder" }, { prompt: "Mind {{ vars.word }} and {{ vars.open }}." }),
    kept: { type: "set", vars: { copy: "=vars.word" } },
    ask: { type: "gate", question: "Was it {{ vars.word }}?" },
    done: { type: "end" },
  },
  { inputSchema: { fields: { word: { type: "string", sensitive: true }, open: { type: "string" } } } },
);
const MISSING = line("missing", { use: writes("never", "guesser"), done: { type: "end" } });

const PLAYBOOK = {
  kinds: {
    told: [
      {
        say: "It is {env:FROM_ENV}, and {env:FROM_FILE}.",
        data: { title: "Plain" },
        content: "---\ntitle: a {env:FROM_ENV} b\nother: {env:FROM_FILE}\n---\n{env:FROM_ENV}{env:FROM_FILE}\n",
      },
    ],
    repeated: [{ extract: "Repeat (.*)\\.", body: "It said {extract}." }],
    given: [{ body: "It is {env:GIVEN}." }],
    typed: [{ extract: "Mind (.*)\\.", say: "I was told {extract}.", body: "It is {extract}." }],
  },
};

export function prepare(workspace) {
  const secrets = join(workspace, "secrets");
  mkdirSync(join(secrets, "folder"), { recursive: true });
  // One newline at the end is not part of it.
  writeFileSync(join(secrets, "one"), `${VALUES.file}\n`);
  writeFileSync(join(secrets, "empty"), "");
  writeFileSync(join(secrets, "bytes"), Buffer.from([0x66, 0xff, 0xfe, 0x00]));
  const file = (name) => ({ host: "local", provider: "file", path: join(secrets, name) });
  const variable = (name) => ({ host: "local", provider: "env", name });
  stage(workspace, {
    workflows: [TOLD, GIVEN, TYPED, MISSING],
    playbook: PLAYBOOK,
    edit(config) {
      config.secrets = {
        "from-env": { ...variable("COMPARE_SECRET"), description: "From the environment." },
        "from-file": file("one"),
        "not-set": variable("COMPARE_NOT_SET"),
        "set-empty": variable("COMPARE_EMPTY"),
        "no-file": file("none"),
        "empty-file": file("empty"),
        folder: file("folder"),
        bytes: file("bytes"),
      };
      const [scripted] = config.agents;
      const own = (id, env) => ({ ...scripted, id, name: id, roles: [], env });
      config.agents.push(
        own("knower", { FROM_ENV: { secret: "from-env" }, FROM_FILE: { secret: "from-file" }, PLAIN: "plain" }),
        own("guesser", { NOT_THERE: { secret: "not-set" } }),
      );
    },
  });
}

/** Every file of the workspace that holds one of the values, other than the one it comes from. */
function* holders(workspace, directory = workspace) {
  for (const entry of readdirSync(directory, { withFileTypes: true })) {
    const path = join(directory, entry.name);
    if (entry.isDirectory()) yield* holders(workspace, path);
    else if (entry.isFile() && path !== join(workspace, "secrets", "one")) {
      const text = readFileSync(path, "latin1");
      const held = Object.keys(VALUES).filter((name) => text.includes(VALUES[name]));
      if (held.length) yield { path: relative(workspace, path), held };
    }
  }
}

export async function run(plain) {
  // Every answer is looked through as well as compared: two daemons may both be wrong.
  const shown = [];
  const daemon = {
    ...plain,
    async call(method, params, more) {
      const answer = await plain.call(method, params, more);
      const text = JSON.stringify(answer);
      for (const name of Object.keys(VALUES)) if (text.includes(VALUES[name])) shown.push(`${method}: ${name}`);
      return answer;
    },
  };
  const { call } = daemon;
  await hello(daemon);
  await call("secrets.list", {});

  await story(daemon, await begin(daemon, "told"), { artifacts: true });

  for (const which of ["from-env", "from-file", "not-set", "set-empty", "no-file", "empty-file", "folder", "bytes"]) {
    await call("secrets.check", { id: which });
    const runId = await begin(daemon, "given", { which });
    if (runId) await story(daemon, runId, { artifacts: true });
  }
  for (const vars of [{}, { which: "none" }, { which: "" }, { which: 7 }, { which: { secret: "from-env" } }]) {
    await call("workflows.validateInputs", { workflowId: "given", vars });
    await launch(daemon, "runs.start", { workflowId: "given", vars });
  }
  await story(daemon, await begin(daemon, "missing"));

  // Marked by the workflow, and by whoever starts it.
  const word = VALUES.typed;
  const open = `not ${VALUES.kept} at all`;
  const typed = await begin(
    daemon,
    "typed",
    { word, open },
    { sensitiveVars: ["open"], protectedValues: [VALUES.kept] },
  );
  await story(daemon, typed, { artifacts: true });
  const { result } = await call("inputs.list", { runId: typed });
  await call("inputs.answer", {
    requestId: result?.inputs[0]?.id ?? "none",
    optionId: "approve",
    note: `Yes, ${word}.`,
  });
  await call("runs.events", { runId: typed, types: ["human.answered", "run.completed"] });

  // A single letter stands in ids and fixed words as well, and an event's own fields keep them whole. No
  // random id has this one.
  const short = await begin(daemon, "typed", { word: "u", open: "nothing" });
  await story(daemon, short, { artifacts: true });
  const waits = await call("inputs.list", { runId: short });
  await call("inputs.answer", { requestId: waits.result?.inputs[0]?.id ?? "none", optionId: "approve", note: "sure" });
  await call("runs.events", { runId: short });

  plain.record("answers that show a value", shown);
  // Without the ids of runs and steps, which are random and would decide the order.
  const nameless = (path) => path.replaceAll(/\b(run|step)_[\w-]+/g, "$1");
  const files = [...holders(plain.workspace)].map(({ path, held }) => `${nameless(path)}: ${held.join(", ")}`);
  plain.record("files that hold a value", files.sort());
}
