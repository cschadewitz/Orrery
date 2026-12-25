/** Hooks that are asked before something happens in a run (the `hooks` flag), and what each answer stops or adds. */
import { chmodSync, mkdirSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { everyFeature } from "../features.mjs";
import { needsPosix } from "../systems.mjs";
import { begin, choose, hello, launch, rest, stage, story } from "./runs-nodes.mjs";

export const about = "hooks at the gates of a run: admission, a step, a prompt, a tool call, an ask and a step's end";
export const env = everyFeature;
/** Without it no hook's end is verified, and what it says does not count. */
export const programs = ["/usr/bin/bwrap"];

const step = (kind, more) => ({
  type: "agent",
  agent: { role: "builder" },
  prompt: `Write ${kind}.`,
  produces: [{ kind, path: `.orrery/hooked/${kind}.md` }],
  ...more,
});
const CASES = {
  added: step("added"),
  again: step("again", { completion: { maxFollowUps: 1 } }),
  blocked: step("blocked"),
  unsent: step("unsent"),
  failed: step("failed"),
  broken: { type: "set", vars: { broken: true } },
  forgiven: { type: "set", vars: { forgiven: true } },
  asked: step("asked"),
  denied: step("denied", { completion: { maxFollowUps: 0 } }),
};
/** The steps whose agent asks something, with what it is told. */
const ANSWERS = { asked: "allow", denied: JSON.stringify({ action: "decline" }) };
const form = {
  message: "Shall it be tried?",
  requestedSchema: { type: "object", properties: { it: { type: "string" } } },
};
const GATED = choose("gated", CASES, { done: { type: "end" } });
const BARRED = choose("barred", { broken: CASES.broken }, { done: { type: "end" } });

/** With printf, because some shells' echo would make a new line of the `\n` in the JSON. */
const answers = (value) => `cat >/dev/null; printf '%s\\n' '${JSON.stringify(value)}'`;
/** Each hook with the step it is for and what it says. */
const HOOKS = [
  ["bar", "run.admit", { workflow: "barred" }, answers({ decision: "block", reason: "Not this workflow." })],
  ["add", "prompt.pre", { node: "added" }, answers({ context: "Mind the *rules*.\nBoth of them." })],
  [
    "again",
    "step.completing",
    { node: "again" },
    // Only while there is a next time.
    `case "$(cat)" in *'"followUpsLeft":0'*) echo '{}';; *) echo '{"decision":"retry","reason":"Say it again."}';; esac`,
  ],
  ["block", "step.pre", { node: "blocked" }, "cat >/dev/null; echo 'Not this step.' >&2; exit 2"],
  ["unsent", "prompt.pre", { node: "unsent" }, answers({ decision: "block", reason: "Not this prompt." })],
  ["fail", "step.completing", { node: "failed" }, answers({ decision: "fail", reason: "Not good enough." })],
  ["broken", "step.pre", { node: "broken" }, "cat >/dev/null; exit 3"],
  ["loose", "step.pre", { node: "forgiven" }, "cat >/dev/null; exit 3", { onFailure: "continue" }],
  ["ask", "tool.pre", { node: "asked" }, answers({ decision: "ask", reason: "Somebody should look." })],
  ["note", "permission.request", { node: "asked" }, answers({ note: "It is asked because of a hook." })],
  ["deny", "permission.request", { node: "denied" }, answers({ decision: "deny", reason: "Never there." })],
];

export function prepare(workspace, home) {
  needsPosix("its hooks are shell scripts");
  // Outside the workspace, where an agent could change them.
  const dir = join(home, "hooks");
  mkdirSync(dir);
  const list = HOOKS.map(([id, event, match, text, more]) => {
    const program = join(dir, `${id}.sh`);
    writeFileSync(program, `#!/bin/sh\n${text}\n`);
    chmodSync(program, 0o755);
    return { id, event, match, command: { program, interpreter: "/bin/sh" }, ...more };
  });
  stage(workspace, {
    workflows: [GATED, BARRED],
    playbook: {
      kinds: {
        added: [{ body: "The prompt was:\n\n{prompt}\n" }],
        again: [{ body: "Occurrence {n}." }],
        // Inside the workspace and nothing of Orrery's own, so that nobody would be asked without the hook.
        asked: [{ askPermission: true, permissionPath: join(workspace, "notes", "asked.md"), body: "Allowed." }],
        // A question first: by its answer all is noted of what the agent does, and only then a hook decides.
        denied: [{ elicit: form, askPermission: true, permissionPath: "/elsewhere/denied.md", body: "Never." }],
      },
    },
    edit(config) {
      config.version = 3;
      config.hooks = { list };
    },
  });
}

export async function run(daemon) {
  const { call, must } = daemon;
  await hello(daemon);
  // Not trusted yet, a hook counts as one that failed.
  for (const name of ["broken", "forgiven"]) await story(daemon, await begin(daemon, "gated", { case: name }));
  const { hooks } = await must("hooks.list", {});
  for (const { hookRef } of hooks) {
    const { review } = await must("hooks.trust", { hookRef });
    const { definitionDigest, programDigest, interpreterPath } = review;
    await must("hooks.trust", { hookRef, reviewed: { definitionDigest, programDigest, interpreterPath } });
  }

  await launch(daemon, "runs.start", { workflowId: "barred", vars: { case: "broken" } });
  await launch(daemon, "runs.admit", { workflowId: "barred", vars: { case: "broken" }, idempotencyKey: "barred" });
  await launch(daemon, "runs.admit", { workflowId: "barred", vars: { case: "broken" }, idempotencyKey: "barred" });
  for (const name of Object.keys(CASES).filter((name) => !(name in ANSWERS)))
    await story(daemon, await begin(daemon, "gated", { case: name }), { artifacts: true });

  // One hook made an ask of what was allowed, and a person answers it. The other lets nobody be asked.
  for (const [name, optionId] of Object.entries(ANSWERS)) {
    const { result } = await launch(daemon, "runs.admit", { workflowId: "gated", vars: { case: name } });
    if (!result?.runId) continue;
    const { runId } = result;
    const { result: open } = await daemon.until("inputs.list", { runId }, ({ inputs }) => inputs.length > 0);
    const [input] = open.inputs;
    await call("inputs.answer", { requestId: input.id, optionId, live: input.live?.target });
    await rest(daemon, runId);
    await story(daemon, runId);
  }
}
