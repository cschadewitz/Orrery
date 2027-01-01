/** A daemon asks a person even where `humanInput` would let `orrery run` answer by itself or ask at a terminal. */
import { begin, configure, hello, line, rest, stage, story } from "./runs-nodes.mjs";

export const about = "`humanInput` modes other than pause, which a daemon does not follow";

const WATCHED = line("watched", {
  ask: { type: "gate", question: "Go on?" },
  choose: {
    type: "decision",
    source: { kind: "human", question: "Which one?" },
    options: ["one", "two"],
    defaultOption: "two",
  },
  write: {
    type: "agent",
    agent: { role: "builder" },
    prompt: "Write.",
    produces: [{ kind: "watched", path: ".orrery/watched.md" }],
    completion: { maxFollowUps: 0 },
  },
  done: { type: "end" },
});

export function prepare(workspace) {
  stage(workspace, {
    workflows: [WATCHED],
    playbook: {
      kinds: { watched: [{ askPermission: true, permissionPath: "/elsewhere/watched.md", body: "Allowed." }] },
    },
  });
}

export async function session({ start, workspace }) {
  for (const humanInput of [{ mode: "auto", option: "allow" }, { mode: "cli" }]) {
    configure(workspace, (config) => {
      config.humanInput = humanInput;
    });
    const daemon = await start();
    const { call } = daemon;
    await hello(daemon);
    const runId = await begin(daemon, "watched");
    const answer = async (optionId) => {
      const { result } = await call("inputs.list", { runId });
      await call("inputs.answer", { requestId: result?.inputs[0]?.id ?? "none", optionId, resume: false });
      void call("runs.resume", { runId }, { quiet: true });
    };
    await answer("approve");
    await daemon.until("inputs.list", { runId }, ({ inputs: [input] }) => input?.question === "Which one?");
    await rest(daemon, runId);
    await answer("two");
    const { result } = await daemon.until("inputs.list", { runId }, ({ inputs: [input] }) => input?.live);
    const [asked] = result?.inputs ?? [];
    await call("inputs.answer", { requestId: asked?.id ?? "none", optionId: "allow", live: asked?.live?.target });
    await rest(daemon, runId);
    await story(daemon, runId, { artifacts: true });
    await daemon.stop();
  }
}
