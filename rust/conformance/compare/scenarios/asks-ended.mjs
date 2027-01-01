/**
 * Turns that end while the agent has a question open, or is about to ask, by any way but a login that ends
 * (`runs-cut-off`): somebody cancels the run, the turn takes too long, what the step makes is there, another item of
 * its plan fails, or the agent takes its question back, ends its turn or exits.
 */
import { existsSync, mkdirSync, readFileSync, rmSync, unlinkSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { player } from "./permissions.mjs";
import { later, plays, prepareAgents, startAsking } from "./runs-cut-off.mjs";
import { configure, line, play as playbook, publish } from "./runs-nodes.mjs";

export const about = "an agent's question that is still open when its turn ends, by every way to ask and to end";

const wait = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
const end = { type: "end" };
/** Where an agent says that it waits. */
const waiting = (home) => join(home, "../claudes/waits");

/** What the demo's agent breaks everything down into: one item asks, and one fails as soon as it may begin. */
const BREAKDOWN = {
  items: [
    { slug: "asks", title: "It asks" },
    { slug: "fails", title: "It fails" },
  ],
  decisions: [
    {
      ...{ key: "go", title: "Whether to go on", question: "Go on?", blocks: ["fails"] },
      options: [
        { key: "yes", name: "Yes" },
        { key: "no", name: "No" },
      ],
    },
  ],
};

/** How a turn ends: what its step has for that, and what happens then. An agent that `leaves` does it by itself. */
const ENDS = {
  cancelled: { happens: ({ call }, runId) => call("runs.cancel", { runId, reason: "Never mind." }) },
  // Long enough for a slow machine to start the agent and to be asked twice.
  late: { step: { completion: { timeoutMs: 8_000 } }, happens: () => {} },
  made: {
    step: {
      produces: [{ kind: "made", path: "made/{{ vars.play }}.md" }],
      completion: { mode: "artifact-present" },
    },
    async happens({ must, workspace }, runId, { play }) {
      const { steps } = await must("runs.get", { runId }, { quiet: true });
      const dir = join(workspace, "made/.orrery-attempts", runId, steps.find(({ nodeId }) => nodeId === "asks").id);
      mkdirSync(dir, { recursive: true });
      writeFileSync(join(dir, `${play}.md`), "Made.\n");
    },
  },
  // Another item of the same plan fails, after a decision that it waited for: a second branch that starts with the
  // first would do so before it or after it, by chance.
  decided: {
    steps: (asks, id) => ({
      breakdown: {
        ...{ type: "agent", agent: { role: "decomposer" }, prompt: "Break it down." },
        produces: [{ kind: "decomposition", name: "breakdown", path: ".orrery/plan/{{ request.title }}.md" }],
      },
      register: { type: "custom:plan-register", artifact: "breakdown", plan: "{{ request.title }}" },
      asks: { type: "custom:plan-dispatch", workflow: `item-${id}`, concurrency: 2, failFast: true },
    }),
    async happens({ call, must }, _runId, { play }) {
      const { plans } = await must("plans.list", {}, { quiet: true });
      const { id: planId } = plans.find(({ key }) => key === play);
      await call("decisions.decide", { planId, key: "go", option: "yes" });
    },
  },
  withdrawn: { leaves: "withdraws" },
  over: { leaves: "ends" },
  gone: { leaves: "exits" },
};
const several = ({ actions: [{ together }] }) => together?.length ?? 1;
/** Each agent asks in each way before each end, and those that a daemon brings about it hears of before it asks, too. */
const cases = plays
  .filter(({ name }) => !name.endsWith("twice"))
  .flatMap((play) =>
    Object.entries(ENDS).flatMap(([ending, { leaves }]) => [
      { ...play, ending, play: `${play.name}-${ending}` },
      ...(leaves || several(play) > 1 ? [] : [{ ...play, ending, told: true, play: `${play.name}-${ending}-told` }]),
    ]),
  );

export function prepare(workspace, home) {
  const waits = waiting(home);
  const lists = cases.map(({ play, ending, told, actions }) => {
    const { leaves } = ENDS[ending];
    const asks = actions.flatMap((action) => action.together ?? action).map(later);
    if (told) return [play, [{ told: waits }, ...asks]];
    return [play, [{ together: [...asks, ...(leaves ? [{ wait: waits, leaves }] : [])] }]];
  });
  prepareAgents(workspace, home, Object.fromEntries(lists));

  const inputs = { play: "What the agent asks for." };
  const asker = (id, name) => ({ type: "agent", agent: { id }, prompt: `Please play {{ vars.${name} }}` });
  const workflows = ["acp", "claude"].flatMap((id) => [
    ...Object.entries(ENDS).map(([ending, { step, steps = (asks) => ({ asks }) }]) =>
      line(
        `${ending}-${id}`,
        { ...steps({ ...asker(id, "play"), ...step }, id), end },
        ending === "decided" ? {} : { inputs },
      ),
    ),
    // An item's run knows the plan, which has the name of the play.
    line(
      `item-${id}`,
      { asks: asker(id, "plan"), end, bad: { type: "end", outcome: "failure" } },
      { edges: [{ from: "start", to: "bad", when: "workItem.slug == 'fails'" }] },
    ),
  ]);
  configure(workspace, (config) => config.workflows.push(...workflows.map((one) => publish(workspace, one))));
  playbook(workspace, { kinds: { decomposition: [{ data: BREAKDOWN, body: "Two items." }] } });
}

/**
 * Take what became of a question that nobody answered out of the log of its run: that the step goes on, that the call
 * was not allowed, and that it failed. A daemon does not wait for these when an agent ends its turn or exits by itself,
 * so they are written before the end of the turn, after it, or never if the run has ended first. Of such a run only its
 * end is compared, too: a word that it goes on that comes after the end of the step has the step stand as running.
 */
function withoutLeft(store, runId) {
  const log = join(store, "runs", `${runId}.jsonl`);
  const asked = new Set();
  const isLeft = ({ type, payload }) => {
    if (type === "human.requested") asked.add(payload.requestId);
    if (type === "human.answered") asked.delete(payload.requestId);
    if (asked.size === 0) return false;
    if (type === "step.waiting") return payload.on === "agent-turn";
    if (type === "agent.permission") return /(^|[:-])(expired|turn-ended|unanswered)$/.test(payload.decision);
    return type === "agent.update" && payload.update.kind === "tool_call_update";
  };
  const kept = [];
  for (const line of readFileSync(log, "utf8").split("\n").filter(Boolean)) {
    const event = JSON.parse(line);
    if (isLeft(event)) rmSync(join(store, "private-execution", `${event.executionPayloadRef}.payload.json`));
    else kept.push(`${JSON.stringify({ ...event, seq: kept.length })}\n`);
  }
  writeFileSync(log, kept.join(""));
}

export async function session({ start, home, record, transcript }) {
  const waits = waiting(home);
  const { daemon, questions, answer } = await startAsking({ start, home, record });
  const { call, must, workspace } = daemon;
  const { finish } = player(daemon);
  const left = [];
  const there = async (file) => {
    while (!existsSync(file)) await wait(20);
  };

  for (const { by, name, ending, told, play, ...rest } of cases) {
    record("a turn ends", { play });
    const { happens, leaves } = ENDS[ending];
    const workflowId = `${ending}-${by}`;
    // The items of a plan belong to a request.
    const { runId } =
      ending === "decided"
        ? await must("requests.submit", { title: play, body: "As small as can be.", workflowId })
        : await must("runs.admit", { workflowId, vars: { play }, idempotencyKey: play });
    let open = [];
    if (told) {
      await there(waits);
      unlinkSync(waits);
    } else {
      // The tool that shows a form is asked for first.
      if (name === "claude-form") for (const input of await questions(runId, 1)) await answer(input, must);
      open = await questions(runId, several(rest));
    }
    if (leaves) {
      await there(waits);
      unlinkSync(waits);
    } else await happens(daemon, runId, { play });
    // An ACP agent cannot take back that it asks for permission: that question still waits.
    if (ending === "withdrawn") {
      await wait(1_000);
      for (const input of open.splice(0)) await answer(input);
    }
    await finish(runId, play);
    if (leaves && leaves !== "withdraws") {
      left.push(runId);
      const got = transcript.findLast(({ step }) => step.startsWith("runs.get"));
      const { status, outcome, error } = got.value.result.run;
      got.value = { status, outcome, error };
    }
    // Too late, for each of them.
    for (const input of open) await answer(input);
    await call("inputs.list", { runId });
  }
  await daemon.stop();
  for (const runId of left) withoutLeft(join(workspace, ".orrery"), runId);
}
