/** Steps that fail before any agent has its turn: something is missing, or this kind of agent cannot do it. */
import { begin, choose, hello, stage, story } from "./runs-nodes.mjs";

export const about = "steps that cannot start: missing inputs, absent agents, and what another kind of agent could do";

const builder = { role: "builder" };
const agent = (prompt, more) => ({ type: "agent", agent: builder, prompt, ...more });

const CASES = {
  absent: agent("Read {{ inputs.gone.data.title }}.", { inputs: [{ kind: "gone" }] }),
  render: agent("Read {{ vars.nothing | nofilter }}."),
  noArtifact: { type: "decision", source: { kind: "artifact", artifact: "gone" }, options: ["a", "b"] },
  noMatrix: { type: "decision", source: { kind: "matrix" }, options: ["a", "b"] },

  // What only another kind of agent can do.
  output: agent("Answer in a shape.", {
    output: { schema: { type: "object", properties: { a: { type: "string" } } } },
  }),
  limits: agent("Within limits.", { limits: { maxTurns: 2, maxBudgetUsd: 1 } }),
  review: { type: "agent", agent: builder, review: { target: "uncommitted-changes" } },
  command: { type: "agent", agent: builder, command: { run: ["true"] } },
  subagents: agent("With help.", { subagents: [{ role: "tester", description: "Tests.", prompt: "Test." }] }),

  // An agent that is not there is tried again, as it was never asked. One that leaves was started once.
  ghost: agent("Never started.", { agent: "ghost", completion: { maxFollowUps: 0, maxAttempts: 2 } }),
  leaver: agent("Started, and gone.", { agent: "leaver" }),
};

const REFUSED = choose("refused", CASES, { done: { type: "end", outcome: "success" } });

export function prepare(workspace) {
  stage(workspace, {
    workflows: [REFUSED],
    edit(config) {
      const [scripted] = config.agents;
      config.agents.push(
        { ...scripted, id: "ghost", name: "Ghost", command: `${workspace}/no-such-agent`, args: [], roles: [] },
        { ...scripted, id: "leaver", name: "Leaver", args: ["-e", "process.exit(3)"], roles: [] },
      );
    },
  });
}

export async function run(daemon) {
  await hello(daemon);
  for (const name of Object.keys(CASES)) await story(daemon, await begin(daemon, "refused", { case: name }));
}
