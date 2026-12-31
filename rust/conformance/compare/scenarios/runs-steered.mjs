/** Words to an agent while it works, with the flags that let a person send them. */
import { everyFeature } from "../features.mjs";
import { hello, launch, line, rest, stage, story } from "./runs-nodes.mjs";

export const about = "the session of a working step, and guidance that waits for its next prompt or is dropped";
export const env = everyFeature;

const step = (kind, ...more) => ({
  type: "agent",
  agent: { role: "builder" },
  prompt: `Write ${kind}.`,
  produces: [{ kind, path: `.orrery/steered/${kind}.md` }, ...more],
  completion: { maxFollowUps: 1 },
});
const HELD = line("held", {
  guided: step("guided", { kind: "idle", path: ".orrery/steered/idle.md", required: false }),
  unheard: step("unheard"),
  ask: { type: "gate", question: "Was that all?" },
  done: { type: "end" },
});

export function prepare(workspace) {
  const asks = { askPermission: true, permissionPath: "/elsewhere/held.md" };
  stage(workspace, {
    workflows: [HELD],
    playbook: {
      kinds: {
        // Refused once, so that there is a next prompt for the guidance to go with.
        guided: [asks, { body: "The prompt was:\n\n{prompt}\n" }],
        // Nothing for a while, then the end of the turn: by then all is noted of what the agent did, and what became
        // of the guidance comes after it.
        idle: [{ delayMs: 2_000, skip: true }],
        unheard: [{ ...asks, body: "Written at once." }],
      },
    },
  });
}

export async function run(daemon) {
  const { call, until } = daemon;
  await hello(daemon);
  const { result } = await launch(daemon, "runs.admit", { workflowId: "held", vars: {} });
  if (!result?.runId) return;
  const { runId } = result;
  /** The next question of the run, and the session whose agent asks it. */
  const held = async (last) => {
    const { result: open } = await until("inputs.list", { runId }, ({ inputs: [first] }) => first && first.id !== last);
    const [input] = open.inputs;
    const { stepRunId } = input;
    const { result: live } = await call("runs.liveSession", { runId, stepRunId });
    const control = (control, more) =>
      call("runs.controlSession", {
        runId,
        stepRunId,
        sessionId: live?.session?.sessionId ?? "none",
        control,
        ...more,
      });
    return { input, control, steer: (text, more) => control({ kind: "steer", text }, more) };
  };
  const answer = ({ input }, optionId) =>
    call("inputs.answer", { requestId: input.id, optionId, live: input.live?.target });

  const guided = await held();
  await call("runs.liveSession", { runId, stepRunId: "none" });
  await call("runs.liveSession", { runId: "none", stepRunId: "none" });
  for (const control of [
    { kind: "model", model: "another" },
    { kind: "permission-mode", mode: "plan" },
    { kind: "stop-task", taskId: "none" },
    { kind: "mcp-reconnect", server: "none" },
    { kind: "mcp-enabled", server: "none", enabled: true },
    { kind: "effort", effort: "high" },
    { kind: "steer", text: "" },
    { kind: "steer", text: "x".repeat(16_385) },
    { kind: "stop" },
  ])
    await guided.control(control);
  await guided.steer("To another session.", { sessionId: "none" });
  await guided.steer("To another step.", { stepRunId: "none" });
  await guided.steer("Mind the *first* thing.\nIt has two lines.");
  await guided.steer("And the second.");
  await call("runs.liveSession", { runId, stepRunId: guided.input.stepRunId });
  await answer(guided, "deny");

  // Nothing comes after this one, so what was said is not heard.
  const unheard = await held(guided.input.id);
  await guided.steer("To a step that has ended.");
  await unheard.steer("Too late for this step.");
  await answer(unheard, "allow");
  await rest(daemon, runId);

  // A gate has no session at all.
  const gate = await held(unheard.input.id);
  await gate.steer("To nobody.");
  await answer(gate, "approve");
  await gate.steer("To a run that has ended.");
  await story(daemon, runId, { artifacts: true });
}
