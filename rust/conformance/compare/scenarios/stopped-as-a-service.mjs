/**
 * A daemon that is stopped as systemd stops a service (`KillMode=control-group`): every process of it is told in the
 * same moment, so its agents, its hooks and whatever else it has beside it end while it still closes. It is asked
 * what it leaves behind, and the next daemon goes on with that.
 */
import { readFileSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { asking, prepareAgents, step } from "../acp-agents.mjs";
import { wait } from "../agents.mjs";
import { hangs, hooked, hookedEnv, http, program, set, trustHooks, withWeb, writeHooks } from "../hooked.mjs";
import { logsOf, standInClaude, told } from "../stand-in-claude.mjs";
import { needsPosix } from "../systems.mjs";
import { takeUp } from "./plugins-handover.mjs";

export const about = "a daemon at work that is stopped as a service is, with every process that belongs to it";
export const env = hookedEnv;

const PLUGIN = `
import { existsSync } from "node:fs";
const pause = () => new Promise((resolve) => setTimeout(resolve, 50));
export default {
  name: "steps",
  register(api) {
    api.executors.register({
      type: "custom:waits",
      async execute({ node }) {
        while (!existsSync(node.with.file)) await pause();
        return { kind: "completed", result: { artifactIds: [], data: {} } };
      },
    });
  },
};
`;

const go = (workspace) => join(workspace, "acp", "go");
const once = { completion: { maxFollowUps: 0, maxAttempts: 1 } };
const gate = (by) => [{ it: set }, [{ id: "slow", event: "step.pre", match: { node: "it" }, timeout: 60, ...by }]];
const ASKS = `call ${JSON.stringify({ name: "Bash", input: { command: "make install" }, asks: true })}`;
const work = (workspace, home) => [
  hooked("a-turn", { works: step("ends-on-go", once) }, []),
  hooked("a-claude", { works: { ...step("claude", once), prompt: `steerable ${go(workspace)} notool` } }, []),
  hooked("a-claude-asks", { works: step("claude", once) }, []),
  hooked("a-program-hook", ...gate({ command: program(home, "slow") })),
  hooked("a-web-hook", ...gate({ http: http("slow") })),
  hooked("a-question", { asks: { type: "gate", question: "Go on?" } }, []),
];
/** A plugin's step is of one process, and so are all runs beside it: it comes last, with a daemon of its own. */
const plugged = (workspace) =>
  hooked("a-plugin", { works: { type: "custom:waits", with: { file: go(workspace) } } }, []);

export function prepare(workspace, home) {
  needsPosix("Windows has no such signal");
  const { claude } = standInClaude(home);
  prepareAgents(workspace, [
    "ends-on-go",
    { id: "claude", type: "acp", driver: "claude-agent-sdk", command: claude, args: undefined },
  ]);
  const slow = `cat >/dev/null; while [ ! -e '${go(workspace)}' ]; do sleep 0.05; done; echo '{"decision":"continue"}'`;
  writeHooks(workspace, home, { workflows: work(workspace, home), programs: { slow } });
  writeFileSync(join(workspace, "steps.mjs"), PLUGIN);
  writeFileSync(join(workspace, "plugged.yaml"), JSON.stringify(plugged(workspace)));
}

function plugIn(workspace) {
  const config = join(workspace, "orrery.config.yaml");
  writeFileSync(
    config,
    readFileSync(config, "utf8")
      .replace(/^plugins: \[\]\n/m, `plugins: ["./steps.mjs"]\n`)
      .replace(/^workflows:\n/m, "workflows:\n  - ./plugged.yaml\n"),
  );
}

/** Whether the daemon hears of its hook's end before it ends itself, and says so, is a matter of speed. */
function withoutTheHook(said) {
  said.stderr = said.stderr.filter((line) => !/hook gate: a hook failed/.test(line.line));
}

export function session(opened) {
  const { workspace, home, record } = opened;
  const workflows = work(workspace, home);
  const answers = { slow: (answer, asked) => (asked === 1 ? hangs() : answer.end('{"decision":"continue"}')) };
  return withWeb(opened, workflows, answers, async (web) => {
    let daemon = await opened.start();
    await trustHooks(daemon);
    const { talking, question } = asking(() => daemon);
    const begin = async (workflowId) =>
      (await daemon.must("runs.admit", { workflowId, idempotencyKey: workflowId })).runId;
    /** Until a step of it is there and has nothing more to say. */
    const works = async (runId, nodeId) => {
      const begun = ({ steps }) => steps.some((step) => step.nodeId === nodeId);
      while (!begun(await daemon.must("runs.get", { runId }, { quiet: true }))) await wait(50);
      await wait(1_000);
    };
    const runs = {};
    runs.turn = await begin("a-turn");
    await talking(runs.turn, "ends-on-go");
    writeFileSync(join(home, "script"), ASKS);
    runs.asks = await begin("a-claude-asks");
    await question(runs.asks);
    writeFileSync(join(home, "script"), "");
    runs.claude = await begin("a-claude");
    await works(runs.claude, "works");
    runs.program = await begin("a-program-hook");
    await works(runs.program, "it");
    runs.web = await begin("a-web-hook");
    while (web.count("slow") < 1) await wait(50);
    runs.question = await begin("a-question");
    await question(runs.question);
    await daemon.stop("SIGTERM", { everyone: true });
    withoutTheHook(daemon.transcript.at(-1).value);

    writeFileSync(go(workspace), "");
    daemon = await opened.start();
    for (const runId of Object.values(runs)) await daemon.call("runs.events", { runId });
    for (const runId of Object.values(runs)) await takeUp(daemon, runId);
    web.tell("everything");
    await daemon.stop();

    rmSync(go(workspace));
    plugIn(workspace);
    daemon = await opened.start();
    const plugin = await begin("a-plugin");
    await works(plugin, "works");
    await daemon.stop("SIGTERM", { everyone: true });
    daemon = await opened.start();
    await daemon.call("runs.events", { runId: plugin });
    await takeUp(daemon, plugin);
    await daemon.stop();
    for (const lines of logsOf(home)) record("Claude Code was told", told(lines));
    rmSync(join(home, "claude-logs"), { recursive: true });
  });
}
