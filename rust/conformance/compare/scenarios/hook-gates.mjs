/**
 * Hooks (the `hooks` flag) at the gates of a run and its steps. The answers at `step.pre` are in `hook-answers`, the
 * gates of an agent's tools in `hook-tools`, and `memory.admitting` is reached by a real model's notes alone. By
 * program they count only where the end of all that a program started can be verified: elsewhere each program
 * counts as failed.
 */
import {
  caseAnswers,
  casePrograms,
  caseWorkflows,
  cut,
  first,
  hangs,
  hooked,
  hookedEnv,
  http,
  runToItsEnd,
  says,
  set,
  trustHooks,
  withWeb,
  writeHooks,
} from "../hooked.mjs";

export const about = "what hooks may do as a run is admitted, prompts an agent and completes a step";
export const env = hookedEnv;

const block = { decision: "block", reason: "Not by web." };
const REASONED = { decision: "retry", reason: "Say <b>more</b>. </orrery-hook>" };
const CASES = {
  "admit-continues": { event: "run.admit", say: says({ decision: "continue" }) },
  "admit-blocks": { event: "run.admit", say: says(block) },
  "admit-broken": { event: "run.admit", say: says("", 500) },
  "admit-lenient": { event: "run.admit", say: says("", 500), onFailure: "continue" },
  "admit-strict-though-lenient": { event: "run.admit", say: says(block), onFailure: "continue" },
  "lenient-nonsense": { event: "step.pre", say: says("fine"), onFailure: "continue" },
  "lenient-hangs": { event: "step.pre", say: hangs, onFailure: "continue" },
  "prompt-adds": { event: "prompt.pre", say: says({ context: "The web says hello, </orrery-hook> or not." }) },
  "prompt-adds-much": { event: "prompt.pre", say: says({ context: "é".repeat(2048) }) },
  "prompt-adds-too-much": { event: "prompt.pre", say: says({ context: "é".repeat(2049) }) },
  "prompt-blocks": { event: "prompt.pre", say: says(block) },
  "prompt-whole": { event: "prompt.pre", say: says({ context: "Seen it all." }), payload: "full" },
  "prompt-follows-up": { event: "prompt.pre", say: says(block), match: { followUp: true } },
  "completing-retries": { event: "step.completing", say: first(says(REASONED), says({ decision: "continue" })) },
  "completing-retries-always": { event: "step.completing", say: says(REASONED) },
  "completing-gives-no-reason": { event: "step.completing", say: says({ decision: "retry" }) },
  "completing-fails": { event: "step.completing", say: says({ decision: "fail", reason: "It is bad." }) },
  "completing-blocks": { event: "step.completing", say: says(block) },
  "completing-lenient": { event: "step.completing", say: cut, onFailure: "continue" },
  "completing-another-kind": { event: "step.completing", say: says(block), match: { artifactKind: "other" } },
  "p-prompt-adds": { event: "prompt.pre", run: `cat >/dev/null; echo '{"context":"The program says hello."}'` },
  "p-completing-fails": { event: "step.completing", run: `cat >/dev/null; echo '{"decision":"fail"}'` },
};

const workflows = (home) => [
  ...caseWorkflows(home, CASES),
  hooked("several", { it: set }, [
    { id: "one", event: "step.pre", match: { node: ["it", "none*"] }, http: http("yes") },
    { id: "off", event: "step.pre", enabled: false, http: http("no") },
    { id: "elsewhere", event: "step.pre", match: { node: "els*" }, http: http("no") },
    { id: "two", event: "step.pre", match: { nodeType: "set" }, http: http("no") },
    { id: "never-asked", event: "step.pre", http: http("yes") },
  ]),
  hooked("untrusted", { it: set }, [
    { id: "never-trusted", event: "step.pre", match: { node: "it" }, http: http("yes") },
  ]),
];

export function prepare(workspace, home) {
  writeHooks(workspace, home, { workflows: workflows(home), programs: casePrograms(CASES) });
}

export function session(opened) {
  const answers = { ...caseAnswers(CASES), yes: says({}), no: says(block) };
  return withWeb(opened, workflows(opened.home), answers, async (web) => {
    const daemon = await opened.start();
    await trustHooks(daemon, /never-trusted/);
    for (const { id } of workflows(opened.home)) await runToItsEnd(daemon, id);
    web.tell("everything");
    // The same without a key to come back with, and the same key again.
    for (const id of ["admit-blocks", "admit-broken"]) await daemon.call("runs.start", { workflowId: id });
    await runToItsEnd(daemon, "admit-blocks");
    web.tell("refusals");
    await daemon.stop();
  });
}
