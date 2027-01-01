/** Agents over ACP in a turn that comes to an end by itself: what a run, its log and its files say of each. */
import { asking, line, prepareAgents, step } from "../acp-agents.mjs";

export const about = "agents that send every kind of update, junk, requests and stop reasons, or die in a turn";

const PLAYED = [
  ...["stops-max-tokens", "stops-max-requests", "stops-refusal", "stops-cancelled", "stops-oddly"],
  ...["stops-without-a-reason", "stops-with-null", "stops-with-usage", "fails-a-turn", "fails-with-a-code"],
  ...["dies", "is-killed", "stops-talking", "updates", "prints-junk", "asks-for-files", "asks-odd-questions"],
];
const AGENTS = [
  ...PLAYED,
  { id: "has-options", name: "With options", defaultModel: "large", roles: ["chooser"] },
  { id: "has-options-it-keeps", defaultModel: "large" },
  { id: "has-options-but-not-this", defaultModel: "huge" },
  { id: "declares-its-models", models: [{ id: "m1", name: "One" }], defaultModel: "m1" },
  { id: "runs-out-of-time", does: "stops-when-told", turnTimeoutMs: 700 },
  // What it answers then is too late, whatever it is (#2671).
  { id: "ends-too-late", does: "ends-when-told", turnTimeoutMs: 700 },
  { id: "fails-too-late", does: "fails-when-told", turnTimeoutMs: 700 },
  { id: "answers-nothing-too-late", does: "answers-nothing-when-told", turnTimeoutMs: 700 },
  { id: "stays", sessionMode: "per-run" },
];
const TWO_STEPS = {
  id: "acp-two-steps",
  name: "Two steps in one session",
  version: "1",
  ...line({ first: step("stays"), second: step("stays", { prompt: "And again." }), other: step("stops-refusal") }),
};

export const prepare = (workspace) => prepareAgents(workspace, AGENTS, [TWO_STEPS]);

export async function run(daemon) {
  const { begin, story } = asking(() => daemon);
  // Where the note of a decision falls among the files that Orrery opens is not fixed.
  for (const agent of AGENTS) await story(await begin(agent.id ?? agent), { log: agent !== "asks-for-files" });
  await story(await begin("two-steps"));
  await daemon.call("agents.list");
}
