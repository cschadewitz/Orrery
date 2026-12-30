/**
 * A one-off workflow's approval card in the terminal (#2445, incubating flag `one-off-workflows`),
 * from the same reading as the app's (`readOneOffCard`): the whole graph, every prompt in full, and
 * what Orrery checked.
 *
 * Every line is inert and indented. Text of several lines, such as a prompt, has `| ` before each
 * line, so nothing the agent wrote can pass for a line of Orrery's own. A line that begins
 * `Checked by Orrery` is the daemon's reading; the rest is the coordinator's words.
 */
import {
  ONE_OFF_HOOKS_WORDS,
  ONE_OFF_PUBLISHED_WORDS,
  ONE_OFF_SHELL_WORDS,
  ONE_OFF_SPENDING_WORDS,
  oneOffAgentWords,
  oneOffArrowWords,
  oneOffGraphTitle,
  oneOffLimitWords,
  oneOffQuestionWords,
  oneOffRunWords,
  readOneOffCard,
  type CoordinatorActionDetailView,
  type OneOffCardAgent,
  type OneOffCardStep,
} from "@orrery/protocol";
import { inert, inline } from "../human-input-cli.js";

const CHECKED = "Checked by Orrery";

/** The card's lines, and whether an approval may be offered under them. */
export function oneOffCardLines(action: Pick<CoordinatorActionDetailView, "id" | "args" | "daemon" | "expiresAt">): {
  lines: string[];
  approvable: boolean;
} {
  const lines = [`[orrery] the coordinator asks to run a one-off workflow, ${inline(action.id)}:`];
  /** One fact, `depth` steps in: on its line, or as a block when it has several. */
  const say = (depth: number, label: string, value: string) => {
    const pad = "  ".repeat(depth);
    if (value.includes("\n"))
      lines.push(
        `${pad}${inline(label)}:`,
        ...inert(value)
          .split("\n")
          .map((line) => `${pad}  | ${line}`),
      );
    else lines.push(`${pad}${inline(label)}: ${inline(value)}`);
  };
  const agentWords = (agent: OneOffCardAgent) => `${oneOffAgentWords(agent)}. ${ONE_OFF_SHELL_WORDS[agent.shell]}.`;

  const reading =
    action.daemon === undefined
      ? readOneOffCard(action.args)
      : { ok: false as const, reason: "a one-off workflow cannot run on a linked daemon" };
  if (!reading.ok) {
    lines.push(`  It cannot be shown whole: ${inline(reading.reason)}. Deny it, or let it expire.`);
    return { lines, approvable: false };
  }

  const { card } = reading;
  say(1, "Task", card.task);
  lines.push("  Approving starts this workflow once, as you. It is not saved.");
  lines.push(`  Lines marked "${CHECKED}" are Orrery's. The rest is the coordinator's words.`);
  if (card.revealed) lines.push("  Some of this text holds hidden characters. Each is written out as its code.");
  lines.push(`  ${CHECKED}:`);
  say(2, "Turn limit", `${oneOffLimitWords(card.checked.maxTurns)} ${ONE_OFF_SPENDING_WORDS}`);
  say(2, "Hooks", ONE_OFF_HOOKS_WORDS);
  say(2, "Configuration", card.checked.configGeneration);
  if (card.inputs.length) lines.push("  Inputs:");
  for (const fact of card.inputs) say(2, fact.label, fact.value);
  if (card.settings.length) lines.push("  Workflow settings:");
  for (const fact of card.settings) say(2, fact.label, fact.value);

  const step = (s: OneOffCardStep) => {
    lines.push(`    ${s.name !== undefined ? `${inline(s.name)} ` : ""}[${s.type}, ${s.id}]`);
    if (s.prompt !== undefined) say(3, "Prompt", s.prompt);
    for (const fact of s.facts) say(3, fact.label, fact.value);
    s.arrows.forEach((arrow, index) => say(3, index === 0 ? "Then" : "Or", oneOffArrowWords(arrow)));
    const { agent, question, runs } = s.checked;
    if (agent) say(3, CHECKED, agentWords(agent));
    if (agent?.template) say(3, `${CHECKED}, template ${agent.template.id}`, agent.template.text);
    if (question) say(3, CHECKED, oneOffQuestionWords(question));
    for (const run of runs)
      say(3, CHECKED, `Runs ${oneOffRunWords(run)}${run.slot !== undefined ? `, as ${run.slot}` : ""}.`);
  };
  for (const graph of card.graphs) {
    lines.push(`  ${inline(oneOffGraphTitle(graph))}, starting at ${graph.start}:`);
    graph.steps.forEach(step);
  }
  for (const workflow of card.workflows) {
    lines.push(`  ${CHECKED}, published workflow ${inline(oneOffRunWords(workflow))}. ${ONE_OFF_PUBLISHED_WORDS}`);
    for (const extra of workflow.extras) say(2, "Beyond a one-off", `${extra.words} (${extra.path})`);
    for (const agent of workflow.agents) say(2, "Agent", `${agentWords(agent)} (${agent.path})`);
    for (const question of workflow.questions)
      say(2, "Question", `${oneOffQuestionWords(question)} (${question.path})`);
    if (workflow.runs.length) say(2, "Also runs", workflow.runs.join(", "));
  }
  return { lines, approvable: true };
}
