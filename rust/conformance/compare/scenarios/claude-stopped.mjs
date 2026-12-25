/**
 * Claude Code at work when its daemon is told to stop. The stand-in goes on when its input ends, as the real one does
 * until its model has answered, and ends when it is told to. It notes that, so how each one ended is compared as well.
 */
import { rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { alive, checkout, configure, runs, step, wait, workflowOf } from "../agents.mjs";
import { everyFeature } from "../features.mjs";
import { logsOf, standInClaude, told } from "../stand-in-claude.mjs";

export const about = "what a daemon that stops does with the Claude Code that is still at work";
export const env = everyFeature;

const AGENTS = ["works", "asks", "spared"];
/** Longer than it takes to end one, and less than one that nobody ends stays. */
const GONE_MS = 3_000;

export function prepare(workspace, home) {
  const { claude: command } = standInClaude(home);
  const agents = AGENTS.map((id) => ({
    ...{ id, name: `Claude ${id}`, type: "acp", driver: "claude-agent-sdk", command },
    env: { STAND_IN_STUBBORN: "term" },
    ...(id === "spared" && { claudeCode: { prewarm: 1 } }),
  }));
  configure(
    workspace,
    agents,
    AGENTS.map((id) => workflowOf(id, { work: step(id) })),
  );
  checkout(workspace, home);
}

export async function session({ start, workspace, home, record }) {
  let daemon = await start();
  const { begin, asked, play } = runs({
    daemon: () => daemon,
    record,
    admission: (workflowId, script) => {
      writeFileSync(join(home, "script"), script);
      return { workflowId };
    },
  });
  const started = () => logsOf(home).map((lines) => JSON.parse(lines[0]).pid);
  /** Until so many of them have been started, and those have heard what there is to hear. */
  const settled = async (count) => {
    for (let left = 300; started().length < count && left > 0; left--) await wait(100);
    await wait(1_000);
  };

  // It leaves the next one ready, which nobody has asked anything.
  await play("spared", "hello");
  await settled(2);
  const call = { name: "Bash", input: { command: "make install" }, asks: true };
  const asking = await begin("asks", `call ${JSON.stringify(call)}`);
  await asked(asking);
  const working = await begin("works", "wedge");
  await settled(4);
  await daemon.stop();
  for (const end = Date.now() + GONE_MS; started().some(alive) && Date.now() < end;) await wait(50);
  record("Claude Code that outlived its daemon", started().filter(alive).length);

  daemon = await start();
  for (const runId of [asking, working]) await daemon.call("runs.recovery", { runId });
  await daemon.stop();
  // The spare one starts side by side with the first, and is told to end and killed in the same moment: whether its
  // log is the older one, and whether it still notes what it was told, is a matter of speed.
  const isSpare = (lines) => JSON.parse(lines[0]).argv.includes("--await-claim");
  const logs = logsOf(home);
  logs.filter((lines) => !isSpare(lines)).forEach((lines, i) => record(`Claude Code ${i + 1}`, told(lines)));
  for (const lines of logs.filter(isSpare))
    record(
      "the spare one",
      told(lines).filter(({ sigterm }) => !sigterm),
    );
  rmSync(join(home, "claude-logs"), { recursive: true });
  // Git notes the second in which it made each branch.
  rmSync(join(workspace, ".git"), { recursive: true });
}
